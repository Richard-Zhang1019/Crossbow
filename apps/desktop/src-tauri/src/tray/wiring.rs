// 托盘接线与页面通道（#423 Stage B 从 lib.rs 提取）。
use crate::engine::timing;
use crate::*;
use tauri::{AppHandle, Emitter, Manager};

/// 系统代理端口恢复重试间隔（等待端口释放）。
const SYS_PROXY_RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(200);
const SYS_PROXY_RECOVERY_SOURCE: &str = "sysproxy-core-recovery";
/// 日志清扫器：尚无应用状态时的空转等待。
const LOGS_SWEEP_IDLE_WAIT: std::time::Duration = std::time::Duration::from_secs(600);
/// 日志清扫器：常规清扫周期。
const LOGS_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 3600);
/// TUN 真实连通性探测超时（gstatic/github 204 探测）。
#[cfg(any(target_os = "macos", windows))]
const TUN_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// 托盘批量测速并发上限，也是看门狗计算每批节点数的依据。
#[cfg(any(target_os = "macos", test))]
const SPEED_TEST_CONCURRENCY: usize = 10;
/// 托盘测速等待全局并发许可的轮询间隔：取消/换代时最多多等 25ms。
#[cfg(any(target_os = "macos", test))]
const SPEED_TEST_SLOT_POLL: Duration = Duration::from_millis(25);
/// 等待测速主循环结束：收到信号或 sender 被 drop 都会立即返回 false，
/// 只有真的等到 timeout 才返回 true（需要恢复可点态）。把等待拆成纯
/// 逻辑，看门狗线程不再每轮残留睡满 120s。
#[cfg(any(target_os = "macos", test))]
fn wait_for_speed_test_completion(
    done_rx: &std::sync::mpsc::Receiver<()>,
    timeout: Duration,
) -> bool {
    matches!(
        done_rx.recv_timeout(timeout),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    )
}

/// 两个目标各自预留内核响应时间，总预算不超过可见测速生命周期。
#[cfg(any(target_os = "macos", test))]
fn speed_test_timeout(total: usize) -> Duration {
    let batches = total.div_ceil(SPEED_TEST_CONCURRENCY) as u64;
    Duration::from_secs(
        batches
            .saturating_mul(crate::engine::api::NODE_DELAY_REQUEST_BUDGET.as_secs() * 2)
            .saturating_add(20)
            .min(crate::tray::state::TESTING_VISIBLE_SECS),
    )
}

#[cfg(target_os = "macos")]
fn delay_test_current(state: &AppState, generation: u64, pid: Option<u32>) -> bool {
    state.node_delay_session_current(pid)
        && state
            .node_menu
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .accepts_results(generation)
}

fn sysproxy_recovery_failure_notice(error: String) -> notifications::Notice {
    let mut notice = notifications::Notice::new(
        notifications::Kind::Error,
        "sysproxy.restoreFailed",
        SYS_PROXY_RECOVERY_SOURCE,
    );
    notice.details = error;
    notice.actions = vec![
        notifications::Action::RetrySystemProxy,
        notifications::Action::Diagnostics,
    ];
    notice
}

pub(crate) fn core_status_callback(handle: AppHandle) -> crate::engine::manager::Callback {
    std::sync::Arc::new(move |status| {
        if matches!(status, CoreStatus::Crashed(_)) {
            if let Some(state) = handle.try_state::<AppState>() {
                if state.core().status() != *status {
                    return;
                }
            }
        }
        // The configuration transaction owns rollback while core_op is held.
        // A synchronous safe-mode start here would wait for that same lock,
        // while rollback waits for this callback to return.
        if matches!(status, CoreStatus::Crashed(_)) {
            if let Some(state) = handle.try_state::<AppState>() {
                if state
                    .config_transition
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return;
                }
            }
        }
        let _ = handle.emit("core://status", status.clone());
        // 托盘实时速率：Running 订阅更新，停止/崩溃退订清空
        sync_tray_traffic(&handle);
        // 本地流量统计采样（#567）：Running 常驻订阅，停止退订并强制落盘
        sync_traffic_stats(&handle);
        // 最近日志缓存始终跟随内核；落盘另由保存开关控制。
        update_logs_persistence(&handle);
        // 托盘节点菜单数据：Running 时后台拉取组与延迟
        if *status == CoreStatus::Running {
            notifications::resolve_core_failure(&handle);
            notifications::resolve(&handle, "core-auto-start");
            #[cfg(target_os = "macos")]
            refresh_tray_nodes(&handle, false);
        }
        // 状态一致性守护：内核崩溃时若系统代理还开着，立即还原，
        // 避免系统流量指向已死的代理端口导致用户断网。
        if let CoreStatus::Crashed(msg) = status {
            notifications::result(&handle, "core-failure", "core.crashed", Err(msg.clone()));
            let Some(state) = handle.try_state::<AppState>() else {
                return;
            };
            #[cfg(target_os = "linux")]
            if crate::network::linux_service::status()
                .is_ok_and(|session| session.is_none_or(|s| !s.active))
            {
                let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                if store.data().engine.tun_enable {
                    store.data_mut().engine.tun_enable = false;
                    if let Err(error) = store.save() {
                        eprintln!("persist disabled Linux TUN: {error}");
                    }
                    let _ = handle.emit("tun://status", false);
                }
            }
            // 状态一致性守护：内核崩溃时还原系统代理，避免断网。
            let proxy_was_on = state.sysproxy.status().enabled;
            if proxy_was_on {
                match state.sysproxy.disable() {
                    Ok(()) => notifications::resolve(&handle, SYS_PROXY_RECOVERY_SOURCE),
                    Err(error) => {
                        eprintln!("core crash system proxy recovery failed: {error}");
                        notifications::publish(&handle, sysproxy_recovery_failure_notice(error));
                    }
                }
                let _ = handle.emit("sysproxy://status", state.sysproxy.status());
                refresh_tray(&handle);
            }
            // 安全模式：覆写引发的配置解析错误 → 禁用全部覆写并重启一次。
            // 这个回调可能在持有 core_op 的线程上被同步调用，重启必须交给后台
            // 线程；抢占成功的那一次负责，之后的重复崩溃不再派发。
            let config_err = msg.contains("Parse config error");
            if config_err
                && state
                    .safe_mode
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::SeqCst,
                        std::sync::atomic::Ordering::SeqCst,
                    )
                    .is_ok()
            {
                // 原配置已知无法解析：按原配置的崩溃自动重启让位给安全模式的重启。
                state.core().suspend_auto_restart();
                let handle = handle.clone();
                let expected_failure = (*status).clone();
                crate::lifecycle::authorization::spawn_background(move || {
                    enter_safe_mode(&handle, proxy_was_on, expected_failure);
                });
            }
        }
    })
}

/// 覆写导致内核配置解析错误后的安全模式恢复，在后台线程执行。
///
/// 禁用覆写、落盘和重启放在同一个 `core_op` 临界区里：进行中的配置事务先
/// 结束，它的回滚不会把刚禁用的覆写重新打开，这里也不会把事务尚未确认的
/// 改动写进磁盘。
fn enter_safe_mode(handle: &AppHandle, proxy_was_on: bool, expected_failure: CoreStatus) {
    let state = handle.state::<AppState>();
    let (port, tun_enabled) = {
        let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
        if state.core().status() != expected_failure {
            return;
        }
        {
            let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            for o in store.data_mut().overrides.iter_mut() {
                o.enabled = false;
            }
            let _ = store.save();
        }
        let (port, tun_enabled) = {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            (
                store.data().engine.mixed_port,
                store.data().engine.tun_enable,
            )
        };
        let _ = crate::engine::flow::start_core_holding_op(&state);
        (port, tun_enabled)
    };
    // 安全模式重启成功后，恢复崩溃前由 Crossbow 控制的代理。
    if proxy_was_on {
        for _ in 0..100 {
            if state.core().status() == CoreStatus::Running {
                let _ = if tun_enabled {
                    state.sysproxy.enable_during_tun(port)
                } else {
                    state.sysproxy.enable(port)
                };
                let _ = handle.emit("sysproxy://status", state.sysproxy.status());
                break;
            }
            std::thread::sleep(SYS_PROXY_RETRY_WAIT);
        }
    }
    let mut notice = notifications::Notice::new(
        notifications::Kind::Warning,
        "core.safeMode",
        "core-safe-mode",
    );
    notice.duration = Some(0);
    notice.actions = vec![notifications::Action::Profiles];
    notifications::publish(handle, notice);
    refresh_tray(handle);
}

pub(crate) fn sync_tray_traffic(handle: &AppHandle) {
    let Some(state) = handle.try_state::<AppState>() else {
        return;
    };
    if state.core().status() == CoreStatus::Running {
        if let Some((port, secret)) = state.core().controller() {
            let h = handle.clone();
            let _ = state
                .ws
                .subscribe_traffic_tray(port, &secret, move |up, down| {
                    // 速率历史环形缓冲（#181）：托盘通道常驻每秒必推，与页面
                    // 存亡无关，切页期间也持续采样
                    if let Some(state) = h.try_state::<AppState>() {
                        state.traffic_history_push(up, down);
                    }
                    // macOS：富文本双行速率（借道底层 NSStatusItem）；其余平台无操作
                    #[cfg(target_os = "macos")]
                    crate::tray::speed::set_speed(&h, up, down);
                });
            #[cfg(target_os = "macos")]
            ensure_tray_speed_watchdog(handle);
            resubscribe_page_channels(handle);
            return;
        }
    }
    state.ws.unsubscribe_tray_traffic();
    state.traffic_history_clear();
    #[cfg(target_os = "macos")]
    crate::tray::speed::clear(handle);
}

/// 本地流量统计采样（#567）：与托盘速率同生命周期——Running 常驻订阅
/// /connections 低频采样，停止/崩溃退订并强制落盘（关代理后统计停增）。
pub(crate) fn sync_traffic_stats(handle: &AppHandle) {
    let Some(state) = handle.try_state::<AppState>() else {
        return;
    };
    if state.core().status() == CoreStatus::Running {
        if let Some((port, secret)) = state.core().controller() {
            let h = handle.clone();
            let _ = state
                .ws
                .subscribe_stats_connections(port, &secret, move |txt| {
                    if let Some(state) = h.try_state::<AppState>() {
                        state.traffic_stats_ingest(txt);
                    }
                });
        }
        return;
    }
    state.ws.unsubscribe_stats();
    state.traffic_stats_stop();
}

/// 内核（重）启后重订仍被页面需要的通道（traffic/connections/logs）。
/// 页面订阅绑定挂载时的控制器地址——内核一重启端口/密钥全换，旧读线程
/// 会在死端口上无限重连，日志页空、首页图表与连接页停摆都是这个缺口。
/// 借 subscribe 的替换语义，这里用新地址顶替旧通道；意图集（页面挂载
/// 即登记、卸载即移除）保证 Starting 期间挂载失败的页面 Running 后补上。
pub(crate) fn resubscribe_page_channels(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if state.core().status() != CoreStatus::Running {
        return;
    }
    if !state.ws.any_page_channel_wanted() {
        return;
    }
    let Some((port, secret)) = state.core().controller() else {
        return;
    };
    ensure_page_channel_watchdog(app);
    let h = app.clone();
    let emit = move |ev: &'static str, payload: serde_json::Value| {
        let _ = h.emit(ev, payload);
    };
    let _ = state.ws.subscribe_traffic(port, &secret, emit.clone());
    let _ = state.ws.subscribe_connections(port, &secret, emit.clone());
    let _ = state.ws.subscribe_logs(port, &secret, emit);
}

/// 页面通道冻结看门狗：内核 Running 但页面 traffic/connections 通道静默
/// 超阈值——典型成因是重启竞态绕过了 Running 补订，旧读线程在换掉的
/// port/secret（死端口）上无限重连——此时用当前控制器地址强制重订。
/// 与托盘通道看门狗同构（ensure_tray_speed_watchdog）；判定逻辑见
/// WsHub::any_page_channel_stale（logs 事件驱动不参与）。#111
pub(crate) fn ensure_page_channel_watchdog(handle: &AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SPAWNED: AtomicBool = AtomicBool::new(false);
    if SPAWNED.swap(true, Ordering::SeqCst) {
        return;
    }
    let h = handle.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(timing::WATCHDOG_TICK);
        let Some(state) = h.try_state::<AppState>() else {
            continue;
        };
        if state.core().status() != CoreStatus::Running {
            continue;
        }
        if state.ws.any_page_channel_stale(timing::PAGE_CHANNEL_STALE) {
            eprintln!(
                "page watchdog: traffic/connections silent >={}s, resubscribing",
                timing::PAGE_CHANNEL_STALE.as_secs()
            );
            resubscribe_page_channels(&h);
        }
    });
}

/// 内存最近日志始终跟随内核；落盘通道另由保存开关控制（#29）。
/// 设置开关变化与状态回调都会调用，缓存 reader 对同一控制器保持幂等。
pub(crate) fn update_logs_persistence(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if state.core().status() == CoreStatus::Running {
        if let Some((port, secret)) = state.core().controller() {
            let h = app.clone();
            let _ = state
                .ws
                .subscribe_logs(port, &secret, move |event, payload| {
                    let _ = h.emit(event, payload);
                });
        }
    } else {
        state.ws.stop_logs();
    }
    let enabled = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().logs.save_enabled
    };
    if !(enabled && state.core().status() == CoreStatus::Running) {
        state.ws.unsubscribe("logs-file");
        return;
    }
    let Some((port, secret)) = state.core().controller() else {
        return;
    };
    let mut writer = crate::diagnostics::log_files::DailyWriter::new(
        crate::diagnostics::log_files::logs_dir(&state.data_dir),
    );
    let _ = state
        .ws
        .subscribe_logs_file(port, &secret, move |level, payload| {
            writer.write(level, payload);
        });
}

/// 保留期清理：启动时与每 6 小时各跑一次（按当前设置的天数）。
/// 一次性迁移（#28 标识符切换 com.crossbow.app → com.richard.crossbow）：
/// 新数据目录不存在时整体改名（原子、保留 setuid 与全部内容）；
/// 已存在（Tauri 先建了空目录）则把旧目录里缺的条目逐个移入。
pub(crate) fn migrate_legacy_data_dir(new_dir: &std::path::Path) {
    let Some(parent) = new_dir.parent() else {
        return;
    };
    let legacy = parent.join("com.crossbow.app");
    if !legacy.is_dir() || new_dir == legacy {
        return;
    }
    if !new_dir.exists() && std::fs::rename(&legacy, new_dir).is_ok() {
        eprintln!("migrated legacy data dir -> {}", new_dir.display());
        return;
    }
    let Ok(entries) = std::fs::read_dir(&legacy) else {
        return;
    };
    for entry in entries.flatten() {
        let target = new_dir.join(entry.file_name());
        if !target.exists() {
            let _ = std::fs::rename(entry.path(), &target);
        }
    }
}

pub(crate) fn spawn_logs_sweeper(app: &AppHandle) {
    let h = app.clone();
    std::thread::spawn(move || loop {
        let Some(state) = h.try_state::<AppState>() else {
            std::thread::sleep(LOGS_SWEEP_IDLE_WAIT);
            continue;
        };
        let days = state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .logs
            .retention_days;
        let dir = crate::diagnostics::log_files::logs_dir(&state.data_dir);
        crate::diagnostics::log_files::sweep(&dir, days);
        std::thread::sleep(LOGS_SWEEP_INTERVAL);
    });
}

/// TUN 路径探测目标（#719）：优先探经 TUN 走 DIRECT 出站的国内 204 目标，
/// 避免规则/直连模式下出口节点抖动误触发 TUN 看门狗；仅当国内目标均不可
/// 达时再回退海外 204 目标（兼容屏蔽国内 HTTP 的海外网络）。严格要求
/// HTTP 204，防止 captive portal 或中间页返回 200/302 造成假绿。
#[cfg(any(target_os = "macos", target_os = "windows"))]
const TUN_PROBE_TARGETS: [&str; 3] = [
    "http://connect.rom.miui.com/generate_204",
    "http://wifi.vivo.com.cn/generate_204",
    "https://cp.cloudflare.com/generate_204",
];

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn probe_tun_targets(agent: &ureq::Agent, targets: &[&str]) -> Result<(), String> {
    let mut last_error = String::new();
    for url in targets {
        match agent.head(url).call() {
            Ok(response) if response.status() == 204 => return Ok(()),
            Ok(response) => {
                last_error = format!("{url}: unexpected status {}", response.status());
            }
            Err(ureq::Error::Status(code, _)) => {
                last_error = format!("{url}: HTTP {code}");
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(last_error)
}

/// Probe actual traffic through the default route. A node-delay benchmark can
/// fail even while normal websites work, so it must not disable a healthy TUN.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn probe_tun_network() -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .timeout(TUN_PROBE_TIMEOUT)
        .redirects(0)
        .build();
    probe_tun_targets(&agent, &TUN_PROBE_TARGETS)
}

// The only caller is the macOS tray. Keep the TUN watchdog's probes separate:
// they intentionally test the tunnel rather than the path without an HTTP proxy.
#[cfg(target_os = "macos")]
const BASELINE_TARGETS: [&str; 2] = [
    "https://connect.rom.miui.com/generate_204",
    "https://www.baidu.com/",
];
#[cfg(target_os = "macos")]
const BASELINE_REPORT_INTERVAL: Duration = Duration::from_secs(10 * 60);
#[cfg(target_os = "macos")]
const BASELINE_NOTICE_SOURCE: &str = "tray-baseline";

#[cfg(target_os = "macos")]
fn all_nodes_timed_out(total: usize, timeouts: usize) -> bool {
    total != 0 && timeouts == total
}

#[cfg(target_os = "macos")]
fn baseline_verdict(reachable: Option<bool>) -> (&'static str, notifications::Kind) {
    match reachable {
        Some(false) => ("tray.baselineUnreachable", notifications::Kind::Warning),
        Some(true) => ("tray.baselineReachable", notifications::Kind::Info),
        None => ("tray.baselineTunActive", notifications::Kind::Info),
    }
}

#[cfg(target_os = "macos")]
fn baseline_probe_one(agent: &ureq::Agent, url: &str) -> bool {
    // Any authenticated HTTPS response establishes reachability of this
    // endpoint. A redirect doesn't require probing an unrelated destination.
    matches!(
        agent.head(url).call(),
        Ok(_) | Err(ureq::Error::Status(_, _))
    )
}

#[cfg(target_os = "macos")]
fn report_speed_test_baseline(handle: &AppHandle, generation: u64, core_pid: u32) {
    use std::sync::Mutex;
    use std::time::Instant;
    static LAST_REPORT: Mutex<Option<Instant>> = Mutex::new(None);

    let app = handle.clone();
    std::thread::spawn(move || {
        // A concurrent run leaves the existing probe in charge. Check the
        // cooldown before making requests and count only published results.
        let Ok(mut last_report) = LAST_REPORT.try_lock() else {
            return;
        };
        if last_report.is_some_and(|last| last.elapsed() < BASELINE_REPORT_INTERVAL) {
            return;
        }
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let current_tun = || {
            if state
                .config_transition
                .load(std::sync::atomic::Ordering::Acquire)
                || state.exit.ensure_open().is_err()
            {
                return None;
            }
            let core = state.core();
            if core.status() != CoreStatus::Running || core.pid() != Some(core_pid) {
                return None;
            }
            Some(state.store.lock().ok()?.data().engine.tun_enable)
        };
        let Some(tun_enabled) = current_tun() else {
            return;
        };
        let reachable = if tun_enabled {
            // Disabling HTTP proxy discovery does not bypass the OS tunnel.
            None
        } else {
            let agent = ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .timeout_connect(TUN_PROBE_TIMEOUT)
                .timeout(TUN_PROBE_TIMEOUT)
                .redirects(0)
                .build();
            Some(
                BASELINE_TARGETS
                    .iter()
                    .any(|url| baseline_probe_one(&agent, url)),
            )
        };
        // Do not publish through a concurrent takeover/core transaction.
        let Ok(_core_operation) = state.core_op.try_lock() else {
            return;
        };
        if current_tun() != Some(tun_enabled) {
            return;
        }
        let tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
        if tray.generation() != generation {
            return;
        }
        let (code, kind) = baseline_verdict(reachable);
        let mut notice = notifications::Notice::new(kind, code, BASELINE_NOTICE_SOURCE);
        notice.actions = vec![notifications::Action::Diagnostics];
        notifications::publish(&app, notice);
        *last_report = Some(Instant::now());
    });
}

/// 健康检查重建立。与手动开关共用 core_op，进锁后再读 TUN 标志。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn reestablish_tun_if_enabled(state: &AppState) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        crate::network::tun::reestablish_if_enabled(state)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = state;
        Ok(())
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) enum HealthRecovery {
    Superseded,
    Restarted,
    Disabled,
    #[cfg(target_os = "macos")]
    UnableToRestart,
}

/// 判定内核是否仍在响应控制接口的超时（#661/#662）。
#[cfg(target_os = "macos")]
const CORE_ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// 内核控制接口是否应答。控制接口走 127.0.0.1，不需要系统网络，因此
/// 能区分「系统没有网络」（内核仍应答）与「内核僵死或监听线程失效」
/// （不应答）——两者在混合端口上都表现为拨不出去。
#[cfg(target_os = "macos")]
fn core_answers(state: &AppState) -> bool {
    state.core().controller().is_some_and(|(port, secret)| {
        ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .redirects(0)
            .timeout(CORE_ANSWER_TIMEOUT)
            .build()
            .get(&format!("http://127.0.0.1:{port}/version"))
            .set("Authorization", &format!("Bearer {secret}"))
            .call()
            .is_ok_and(|response| response.status() == 200)
    })
}

/// 决策日志里的进程标识（看门狗只在 macOS / Windows 构建，见
/// `spawn_tun_health_monitor`；Linux 没有这条循环，避免 dead_code）。
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pid_label(pid: Option<u32>) -> String {
    pid.map(|pid| pid.to_string()).unwrap_or_else(|| "-".into())
}

/// TUN 探测错误的粗分类（#663）：日志不只要记录失败，还要能区分超时、
/// 连接被拒与 DNS 失败。保持纯函数，便于单测。
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn probe_failure_class(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") {
        "timeout"
    } else if lower.contains("refused") {
        "refused"
    } else if lower.contains("dns") || lower.contains("resolve") || lower.contains("lookup") {
        "dns"
    } else {
        "other"
    }
}

/// 隧道探测连续失败达到预算、内核仍在运行时的故障分层与恢复决策（#661/#662/#719）。
/// 先确认内核控制接口是否应答：不应答说明内核僵死，立即走 `RestartCore`；
/// 应答后用两条绕过 TUN 的对照通道定位，并按连续确认与重启防循环状态机
/// 返回动作。
#[cfg(target_os = "macos")]
fn classify_tun_failure(
    state: &AppState,
    tun_failures: &mut crate::network::tun_health::FailureState,
    core_pid: Option<u32>,
) -> crate::network::tun_health::RecoveryAction {
    use crate::network::tun_health::{FailureLayer, RecoveryAction};
    let mixed_port = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .mixed_port;
    let core_alive = core_answers(state);
    let compared = if core_alive {
        crate::network::tun_health::compare_via_mixed_port(mixed_port)
    } else {
        // 控制接口不应答时不必再走代理探测：两条通道都拨不出去。
        crate::network::tun_health::Comparison {
            physical: false,
            node: false,
        }
    };
    let layer = crate::network::tun_health::classify_with_core(
        core_alive,
        compared.physical,
        compared.node,
    );
    let required = timing::TUN_RECOVERY_CONFIRMATIONS;
    let (changed, action, streak) = tun_failures.decide(layer, required);
    let should_log = changed
        || matches!(
            action,
            RecoveryAction::NotifyNodeUnstable
                | RecoveryAction::RestartCore
                | RecoveryAction::RestartTunnel
        );
    if should_log {
        let verdict = match (layer, action) {
            (FailureLayer::Upstream, _) => "system has no network; holding".to_string(),
            (FailureLayer::Node, RecoveryAction::NotifyNodeUnstable) => {
                format!("node unreachable persisted ({streak}/{required}); notifying user to switch node")
            }
            (FailureLayer::Node, _) => "node unreachable; holding".to_string(),
            (FailureLayer::Core, _) => "core not answering; restarting".to_string(),
            (FailureLayer::Tunnel, RecoveryAction::RestartTunnel) => {
                format!("only the tunnel path failed (confirmed {streak}/{required}); restarting")
            }
            (FailureLayer::Tunnel, RecoveryAction::NotifyNodeUnstable) => {
                "tunnel-only failure recurred after restart; suppressing further restart and notifying user to switch node".to_string()
            }
            (FailureLayer::Tunnel, _) => {
                format!("only the tunnel path failed; confirming ({streak}/{required})")
            }
        };
        state.core().log_decision(&format!(
            "tun health: layer={} physical={} node={} pid={}: {verdict}",
            layer.label(),
            compared.physical,
            compared.node,
            pid_label(core_pid)
        ));
    }
    action
}

#[cfg(target_os = "macos")]
fn node_unstable_notice() -> notifications::Notice {
    let mut notice = notifications::Notice::new(
        notifications::Kind::Warning,
        "tun.nodeUnstable",
        "tun-health",
    );
    notice.duration = Some(0);
    notice.actions = vec![
        notifications::Action::Nodes,
        notifications::Action::Diagnostics,
    ];
    notice
}

#[cfg(any(target_os = "macos", windows))]
fn tun_restart_notice(core_unresponsive: bool) -> notifications::Notice {
    let code = if cfg!(windows) {
        let _ = core_unresponsive;
        "tun.wedgeRecovered"
    } else if core_unresponsive {
        "tun.coreUnresponsive"
    } else {
        "tun.wedgeRestart"
    };
    let mut notice = notifications::Notice::new(notifications::Kind::Warning, code, "tun-health");
    notice.duration = Some(0);
    notice.actions = vec![notifications::Action::Diagnostics];
    notice
}

#[cfg(target_os = "macos")]
fn recover_for_health(
    state: &AppState,
    expected_pid: Option<u32>,
    expected_status: &CoreStatus,
    may_restart: bool,
    allow_disable: bool,
) -> Result<HealthRecovery, String> {
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    if !state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable
        || state.core().pid() != expected_pid
        || &state.core().status() != expected_status
    {
        return Ok(HealthRecovery::Superseded);
    }
    if may_restart
        && *expected_status == CoreStatus::Running
        && expected_pid.is_some()
        && state.core().signal_graceful_restart()
    {
        return Ok(HealthRecovery::Restarted);
    }
    if !allow_disable {
        return Ok(HealthRecovery::UnableToRestart);
    }
    crate::network::tun::disable_for_health_locked(state)?;
    Ok(HealthRecovery::Disabled)
}

#[cfg(windows)]
use crate::network::tun_windows::recover_for_health;

#[cfg(any(target_os = "macos", windows))]
fn emit_tun_recovery_status(app: &AppHandle, state: &AppState) {
    let enabled = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let _ = app.emit("tun://status", enabled);
    let _ = app.emit("sysproxy://status", state.sysproxy.status());
    refresh_tray(app);
}

/// TUN 健康检查：每 5 秒检查真实网络连通性；连续 3 次失败时关闭 TUN
/// 并通知界面，避免流量持续被送入失效的隧道。
/// macOS 额外检查捕获路由，漂移时走与开关同一把锁的重建立；失败达到
/// 预算且内核仍在运行时先定位故障层，只有隧道自身的问题才恢复
/// （#661/#662，见 `network::tun_health`）。
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn spawn_tun_health_monitor(app: &AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SPAWNED: AtomicBool = AtomicBool::new(false);
    if SPAWNED.swap(true, Ordering::SeqCst) {
        return;
    }

    let handle = app.clone();
    std::thread::spawn(move || {
        let _background = crate::lifecycle::authorization::BackgroundGuard::enter();
        let mut failures = 0u8;
        let mut drift_strikes = 0u8;
        let mut reestablish_count = 0u8;
        let mut reestablish_cooldown_until = std::time::Instant::now();
        let mut reported_giveup = false;
        let mut reported_recovery_failure = false;
        let mut external_proxy_notice = crate::network::sysproxy::ExternalProxyNotice::default();
        // TUN 栈楔死（#350）：保留重启预算与冷却，以及系统代理死亡看门狗。
        let mut wedge_restarts = 0u8;
        let mut wedge_cooldown_until = std::time::Instant::now();
        let mut sysproxy_dead_ticks = 0u8;
        let mut last_probe_pid = None;
        let mut evidence_ticks: u32 = 0;
        // TUN 进入开启状态后的稳定期，以及隧道失败时最近定位到的故障层。
        #[cfg(target_os = "macos")]
        let mut tun_failures = crate::network::tun_health::FailureState::default();
        loop {
            let cycle_started = std::time::Instant::now();
            if let Some(state) = handle.try_state::<AppState>() {
                let tun_enabled = state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .engine
                    .tun_enable;
                let core_status = state.core().status();
                let core_pid = state.core().pid();
                if last_probe_pid != core_pid {
                    failures = 0;
                    last_probe_pid = core_pid;
                }
                // TUN 刚打开，或 TUN 开启期间内核换了进程：路由与 DNS 尚在
                // 建立，重新开始一个稳定期，期间探测失败不累计（#662）。
                #[cfg(target_os = "macos")]
                if tun_failures.observe(tun_enabled, core_pid, cycle_started) {
                    failures = 0;
                    state.core().log_decision(&format!(
                        "tun health: startup grace {}s (pid={})",
                        timing::TUN_STARTUP_GRACE.as_secs(),
                        pid_label(core_pid)
                    ));
                }
                if !tun_enabled
                    || core_status == CoreStatus::Starting
                    || state.exit.ensure_open().is_err()
                {
                    if !tun_enabled {
                        wedge_restarts = 0;
                        wedge_cooldown_until = cycle_started;
                    }
                    if !tun_enabled && external_proxy_notice.update(false) == Some(false) {
                        notifications::resolve(&handle, "tun-external-proxy");
                    }
                    // 系统代理模式（无 TUN）的兜底：Crossbow 开着系统代理而内核
                    // 死亡 → 代理指向死端口，走代理的应用整机断网。连续 3 个周期
                    // （15s）核心未恢复 → 关闭系统代理（还原快照），直连流量立即
                    // 恢复，避免黑洞。仅清 Crossbow 自己开的代理（status() 读
                    // 内存状态，不碰其他客户端设置的代理）。
                    let sysproxy_mode = state.exit.ensure_open().is_ok()
                        && !tun_enabled
                        && state.sysproxy.status().enabled
                        && matches!(core_status, CoreStatus::Crashed(_) | CoreStatus::Stopped);
                    if sysproxy_mode {
                        sysproxy_dead_ticks = sysproxy_dead_ticks.saturating_add(1);
                        if sysproxy_dead_ticks >= timing::FAILURE_BUDGET {
                            sysproxy_dead_ticks = 0;
                            let _operation =
                                state.core_op.lock().unwrap_or_else(|e| e.into_inner());
                            if state.exit.ensure_open().is_ok()
                                && !state
                                    .store
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .data()
                                    .engine
                                    .tun_enable
                                && matches!(
                                    state.core().status(),
                                    CoreStatus::Crashed(_) | CoreStatus::Stopped
                                )
                            {
                                match state.sysproxy.disable() {
                                    Ok(()) => {
                                        state.core().log_decision(&format!(
                                            "sysproxy health: core dead {} cycles; system proxy disabled (core={core_status:?}, pid={})",
                                            timing::FAILURE_BUDGET,
                                            pid_label(core_pid)
                                        ));
                                        let _ = handle
                                            .emit("sysproxy://status", state.sysproxy.status());
                                        refresh_tray(&handle);
                                        let mut notice = notifications::Notice::new(
                                            notifications::Kind::Warning,
                                            "sysproxy.coreDead",
                                            "tun-health",
                                        );
                                        notice.duration = Some(0);
                                        notifications::publish(&handle, notice);
                                        notifications::resolve(&handle, SYS_PROXY_RECOVERY_SOURCE);
                                    }
                                    Err(error) => {
                                        eprintln!("sysproxy stale-off failed: {error}");
                                        state.core().log_decision(&format!(
                                            "sysproxy health: system proxy disable failed: {}",
                                            error.chars().take(200).collect::<String>()
                                        ));
                                        let _ = handle
                                            .emit("sysproxy://status", state.sysproxy.status());
                                        notifications::publish(
                                            &handle,
                                            sysproxy_recovery_failure_notice(error),
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        sysproxy_dead_ticks = 0;
                    }
                    failures = 0;
                    drift_strikes = 0;
                    reestablish_count = 0;
                    reported_giveup = false;
                    reported_recovery_failure = false;
                } else {
                    // 接管漂移（#154）：捕获路由丢失后，连通性探测可能假绿
                    // （gstatic 存在国内可达地址），显式检查接管本体。漂移
                    // 持续即关开重建立（2 分钟冷却、连续 3 次后停止自动恢复
                    // 并一次性通知），重建立周期跳过连通性探测。
                    let mut skip_probe = false;
                    let wedge_cooling = std::time::Instant::now() < wedge_cooldown_until;
                    if wedge_cooling {
                        // 重启内核后的稳定期：跳过探测与漂移检测，失败计数清零
                        skip_probe = true;
                        failures = 0;
                        drift_strikes = 0;
                    }
                    let cooling = std::time::Instant::now() < reestablish_cooldown_until;
                    #[cfg(target_os = "macos")]
                    let drifted =
                        !wedge_cooling && !cooling && crate::network::tun::takeover_drift();
                    #[cfg(not(target_os = "macos"))]
                    let drifted = false;
                    if !cooling {
                        if drifted {
                            drift_strikes = drift_strikes.saturating_add(1);
                        } else {
                            drift_strikes = 0;
                            reestablish_count = 0;
                            reported_giveup = false;
                        }
                    }
                    if drifted && drift_strikes >= 2 {
                        if reestablish_count >= 3 {
                            if !reported_giveup {
                                reported_giveup = true;
                                skip_probe = true;
                                state.core().log_decision(&format!(
                                    "tun drift: give up after {reestablish_count} re-establishes; manual recovery required (pid={})",
                                    pid_label(core_pid)
                                ));
                                let mut notice = notifications::Notice::new(
                                    notifications::Kind::Warning,
                                    "tun.takeoverGiveUp",
                                    "tun-health",
                                );
                                notice.duration = Some(0);
                                notice.actions = vec![notifications::Action::Diagnostics];
                                notifications::publish(&handle, notice);
                            }
                        } else {
                            eprintln!("tun takeover drift persists, re-establishing TUN");
                            drift_strikes = 0;
                            reestablish_count = reestablish_count.saturating_add(1);
                            reestablish_cooldown_until =
                                std::time::Instant::now() + timing::REESTABLISH_COOLDOWN;
                            state.core().log_decision(&format!(
                                "tun drift: drift persists; re-establishing TUN (attempt {reestablish_count}/3, pid={})",
                                pid_label(core_pid)
                            ));
                            match reestablish_tun_if_enabled(&state) {
                                Ok(()) => {
                                    let still_on = state
                                        .store
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .data()
                                        .engine
                                        .tun_enable;
                                    // 用户在重建立拿到锁之前已经关掉，不要报「已重新建立」。
                                    if still_on {
                                        state.core().log_decision(&format!(
                                            "tun drift: re-established (attempt {reestablish_count}/3, pid={})",
                                            pid_label(core_pid)
                                        ));
                                        let _ = handle.emit("tun://status", true);
                                        let _ = handle
                                            .emit("sysproxy://status", state.sysproxy.status());
                                        refresh_tray(&handle);
                                        if reestablish_count == 1 {
                                            let notice = notifications::Notice::new(
                                                notifications::Kind::Info,
                                                "tun.reestablished",
                                                "tun-health",
                                            );
                                            notifications::publish(&handle, notice);
                                        }
                                    } else {
                                        state.core().log_decision(&format!(
                                            "tun drift: re-established but TUN already disabled by user; leaving off (pid={})",
                                            pid_label(core_pid)
                                        ));
                                    }
                                }
                                Err(error) => {
                                    eprintln!("tun takeover re-establish failed: {error}");
                                    state.core().log_decision(&format!(
                                        "tun drift: re-establish failed: {}",
                                        error.chars().take(200).collect::<String>()
                                    ));
                                    failures = failures.saturating_add(1);
                                    if !reported_recovery_failure {
                                        reported_recovery_failure = true;
                                        let mut notice = notifications::Notice::new(
                                            notifications::Kind::Warning,
                                            "tun.manualRecovery",
                                            "tun-health",
                                        );
                                        notice.details = error;
                                        notice.duration = Some(0);
                                        notice.actions = vec![
                                            notifications::Action::ContinueSetup,
                                            notifications::Action::Diagnostics,
                                        ];
                                        notifications::publish(&handle, notice);
                                    }
                                }
                            }
                            skip_probe = true;
                        }
                    }

                    // 本轮是否真的探测了隧道：冷却期与重建立周期的 Ok(()) 不是
                    // 探测结果，不能据此报告恢复。
                    #[cfg(target_os = "macos")]
                    let mut probed = true;
                    let probe = if wedge_cooling {
                        #[cfg(target_os = "macos")]
                        {
                            probed = false;
                        }
                        Ok(())
                    } else if core_status == CoreStatus::Running {
                        // A second proxy client may re-enable a stale macOS
                        // proxy after Crossbow has established its route.
                        let conflict = crate::network::sysproxy::check_external_proxy_for_tun(
                            &state.core_op,
                            || {
                                state.exit.ensure_open().is_ok()
                                    && state
                                        .store
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .data()
                                        .engine
                                        .tun_enable
                            },
                            || state.sysproxy.external_proxy_conflict_for_tun(),
                        );
                        match external_proxy_notice.update(conflict) {
                            Some(true) => {
                                let mut notice = notifications::Notice::new(
                                    notifications::Kind::Warning,
                                    "tun.externalProxy",
                                    "tun-external-proxy",
                                );
                                notice.duration = Some(0);
                                notice.actions = vec![
                                    notifications::Action::Settings,
                                    notifications::Action::Diagnostics,
                                ];
                                notifications::publish(&handle, notice);
                            }
                            Some(false) => notifications::resolve(&handle, "tun-external-proxy"),
                            None => {}
                        }
                        if skip_probe {
                            // 重建立/放弃周期跳过连通性探测
                            #[cfg(target_os = "macos")]
                            {
                                probed = false;
                            }
                            Ok(())
                        } else {
                            probe_tun_network()
                        }
                    } else {
                        // Give the core's automatic restart time to recover.
                        // A persistent Crashed/Stopped state is a dead TUN.
                        Err(crate::trf!(
                            "TUN 内核未运行：{core_status:?}",
                            "TUN core is not running: {core_status:?}"
                        ))
                    };

                    match probe {
                        Ok(_) => {
                            if !skip_probe && !drifted && !cooling {
                                notifications::resolve(&handle, "tun-health");
                                reported_recovery_failure = false;
                                #[cfg(not(target_os = "macos"))]
                                {
                                    wedge_restarts = 0;
                                }
                            }
                            failures = 0;
                            #[cfg(target_os = "macos")]
                            if probed && !drifted && !cooling {
                                let (prev_layer, sustained) = tun_failures
                                    .record_healthy(cycle_started, timing::TUN_HEALTHY_RESET);
                                if sustained {
                                    wedge_restarts = 0;
                                }
                                if let Some(layer) = prev_layer {
                                    state.core().log_decision(&format!(
                                        "tun health: recovered from layer={}",
                                        layer.label()
                                    ));
                                }
                            }
                        }
                        Err(error) => {
                            // 稳定期内的失败不累计。内核未运行时没有稳定期，仍按
                            // 原节奏处理：内核已死的 TUN 是黑洞。
                            #[cfg(target_os = "macos")]
                            let in_grace = core_status == CoreStatus::Running
                                && tun_failures.in_grace(cycle_started, timing::TUN_STARTUP_GRACE);
                            #[cfg(not(target_os = "macos"))]
                            let in_grace = false;
                            failures = if in_grace {
                                0
                            } else {
                                failures.saturating_add(1)
                            };
                            eprintln!(
                                "tun health check failed ({failures}/{}): {error}",
                                timing::FAILURE_BUDGET
                            );
                            // #663：每次失败都写入决策日志（分类 + 截断错误）；
                            // 稳定期内的预期失败不写，避免热开 TUN 时刷屏。
                            if !in_grace {
                                #[cfg(target_os = "macos")]
                                tun_failures.note_probe_failure();
                                state.core().log_decision(&format!(
                                    "tun health: probe failed ({failures}/{}): class={} {}",
                                    timing::FAILURE_BUDGET,
                                    probe_failure_class(&error),
                                    error.chars().take(200).collect::<String>()
                                ));
                            }
                            if failures >= timing::FAILURE_BUDGET {
                                failures = 0;
                                // 内核仍在运行时先定位故障层（#661/#662/#719）：
                                // - 上游断网或待二次确认：按住不动；
                                // - 节点持续不可达或重启后同类失败再现：仅发切节点提示，不重启不关 TUN；
                                // - 连续确认的仅隧道失败：重启内核一次（不自动关 TUN）；
                                // - 内核无响应或未运行：走既有重启预算与兜底关闭 TUN。
                                #[cfg(target_os = "macos")]
                                let recovery_plan = if core_status == CoreStatus::Running {
                                    classify_tun_failure(&state, &mut tun_failures, core_pid)
                                } else {
                                    crate::network::tun_health::RecoveryAction::RestartCore
                                };
                                #[cfg(target_os = "macos")]
                                let execute_recovery = match recovery_plan {
                                    crate::network::tun_health::RecoveryAction::Hold => None,
                                    crate::network::tun_health::RecoveryAction::NotifyNodeUnstable => {
                                        notifications::publish(&handle, node_unstable_notice());
                                        None
                                    }
                                    crate::network::tun_health::RecoveryAction::RestartTunnel => {
                                        Some((true, false, false))
                                    }
                                    crate::network::tun_health::RecoveryAction::RestartCore => Some((
                                        wedge_restarts < timing::WEDGE_RESTART_BUDGET,
                                        true,
                                        true,
                                    )),
                                };
                                #[cfg(not(target_os = "macos"))]
                                let execute_recovery = Some((
                                    wedge_restarts < timing::WEDGE_RESTART_BUDGET,
                                    true,
                                    false,
                                ));

                                if let Some((may_restart, allow_disable, core_unresponsive)) =
                                    execute_recovery
                                {
                                    #[cfg(target_os = "macos")]
                                    let outcome = recover_for_health(
                                        &state,
                                        core_pid,
                                        &core_status,
                                        may_restart,
                                        allow_disable,
                                    );
                                    #[cfg(windows)]
                                    let outcome = {
                                        let _ = allow_disable;
                                        recover_for_health(
                                            &state,
                                            core_pid,
                                            &core_status,
                                            may_restart,
                                        )
                                    };
                                    match outcome {
                                        Ok(HealthRecovery::Superseded) => {}
                                        #[cfg(target_os = "macos")]
                                        Ok(HealthRecovery::UnableToRestart) => {
                                            state.core().log_decision(&format!(
                                                "tun health: tunnel restart unavailable (pid={}); keeping TUN enabled",
                                                pid_label(core_pid)
                                            ));
                                            if tun_failures.claim_node_unstable_notice() {
                                                notifications::publish(
                                                    &handle,
                                                    node_unstable_notice(),
                                                );
                                            }
                                        }
                                        Ok(HealthRecovery::Restarted) => {
                                            wedge_cooldown_until =
                                                std::time::Instant::now() + timing::WEDGE_COOLDOWN;
                                            #[cfg(target_os = "macos")]
                                            {
                                                if core_unresponsive {
                                                    wedge_restarts =
                                                        wedge_restarts.saturating_add(1);
                                                    state.core().log_decision(&format!(
                                                        "tun health: core unresponsive; core restart signalled (used {}/{}, pid={})",
                                                        wedge_restarts,
                                                        timing::WEDGE_RESTART_BUDGET,
                                                        pid_label(core_pid)
                                                    ));
                                                } else {
                                                    tun_failures.mark_tunnel_restarted(
                                                        std::time::Instant::now(),
                                                    );
                                                    state.core().log_decision(&format!(
                                                        "tun health: tunnel-only failure (confirmed); core restart signalled (pid={})",
                                                        pid_label(core_pid)
                                                    ));
                                                }
                                            }
                                            #[cfg(not(target_os = "macos"))]
                                            {
                                                wedge_restarts = wedge_restarts.saturating_add(1);
                                            }
                                            reported_recovery_failure = false;
                                            notifications::publish(
                                                &handle,
                                                tun_restart_notice(core_unresponsive),
                                            );
                                        }
                                        Ok(HealthRecovery::Disabled) => {
                                            reported_recovery_failure = false;
                                            #[cfg(target_os = "macos")]
                                            {
                                                state.core().log_decision(&format!(
                                                    "tun health: TUN disabled (core={core_status:?}, restarts used {}/{}, pid={})",
                                                    wedge_restarts,
                                                    timing::WEDGE_RESTART_BUDGET,
                                                    pid_label(core_pid)
                                                ));
                                            }
                                            emit_tun_recovery_status(&handle, &state);
                                            let mut notice = notifications::Notice::new(
                                                notifications::Kind::Warning,
                                                "tun.disabled",
                                                "tun-health",
                                            );
                                            notice.duration = Some(0);
                                            notice.actions =
                                                vec![notifications::Action::Diagnostics];
                                            notifications::publish(&handle, notice);
                                        }
                                        Err(disable_error) => {
                                            eprintln!(
                                                "tun health recovery failed: {disable_error}"
                                            );
                                            #[cfg(target_os = "macos")]
                                            {
                                                state.core().log_decision(&format!(
                                                    "tun health: recovery failed: {}",
                                                    disable_error
                                                        .chars()
                                                        .take(200)
                                                        .collect::<String>()
                                                ));
                                            }
                                            emit_tun_recovery_status(&handle, &state);
                                            if !reported_recovery_failure {
                                                notifications::tun_result(
                                                    &handle,
                                                    &state,
                                                    "tun-health",
                                                    "tun.disableFailed",
                                                    Err(disable_error),
                                                );
                                                reported_recovery_failure = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            evidence_ticks = evidence_ticks.saturating_add(1);
            // #488：系统代理模式（TUN 关闭）的故障取证金丝雀，macOS 第一版。
            #[cfg(target_os = "macos")]
            crate::diagnostics::fault_evidence::tick(&handle, evidence_ticks);
            std::thread::sleep(timing::WATCHDOG_TICK.saturating_sub(cycle_started.elapsed()));
        }
    });
}

/// 托盘速率看门狗（进程级单例）：内核 Running 期间 /traffic 静默超过阈值
/// 即强制重订。mihomo/sing-box 的 /traffic 即使零流量也每秒推帧，因此
/// 「订阅还在但静默」必然意味着读线程死亡、socket 半开或内核假活——
/// subscribe 的替换语义让重订直接顶替坏通道，冻结在数十秒内自愈。
#[cfg(target_os = "macos")]
pub(crate) fn ensure_tray_speed_watchdog(handle: &AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SPAWNED: AtomicBool = AtomicBool::new(false);
    if SPAWNED.swap(true, Ordering::SeqCst) {
        return;
    }
    let h = handle.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(timing::WATCHDOG_TICK);
        let Some(state) = h.try_state::<AppState>() else {
            continue;
        };
        if state.core().status() != CoreStatus::Running {
            continue;
        }
        match state.ws.last_message_ago("traffic-tray") {
            Some(silent) if silent >= timing::TRAY_SPEED_CHANNEL_STALE => {
                eprintln!(
                    "tray watchdog: traffic-tray silent {}s, resubscribing",
                    silent.as_secs()
                );
                sync_tray_traffic(&h);
            }
            _ => {}
        }
    });
}

/// 后台拉取托盘节点菜单数据：探测主选择组 + 各节点延迟，完成后刷新托盘。
#[cfg(target_os = "macos")]
pub(crate) fn refresh_tray_nodes(handle: &AppHandle, keep_menu_open: bool) {
    let Some(state) = handle.try_state::<AppState>() else {
        return;
    };
    if state.core().status() != CoreStatus::Running {
        return;
    }
    let generation = handle
        .state::<AppState>()
        .node_menu
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .generation();
    let h = handle.clone();
    std::thread::spawn(move || {
        let Some(state) = h.try_state::<AppState>() else {
            return;
        };
        let Ok(c) = controller_client(&state) else {
            return;
        };
        let groups = match c.groups() {
            Ok(groups) => groups,
            Err(_) => return,
        };
        let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
        if tray.generation() != generation {
            return;
        }
        // 主组：已有缓存沿用；否则按订阅声明顺序找第一个有成员的组
        if !tray.has_group() {
            let order = profile_group_order(&h);
            tray.init_group(&|| {
                order
                    .iter()
                    .find(|n| groups.iter().any(|g| g.name == **n && !g.nodes.is_empty()))
                    .cloned()
            });
        }
        let group = tray.group().to_string();
        drop(tray);
        if group.is_empty() {
            return;
        }
        let Some(root) = groups.iter().find(|candidate| candidate.name == group) else {
            return;
        };
        let automatic = root
            .nodes
            .iter()
            .find(|node| node.kind.eq_ignore_ascii_case("URLTest"))
            .and_then(|node| {
                groups
                    .iter()
                    .find(|candidate| candidate.name == node.name)
                    .map(|automatic| {
                        (
                            automatic.name.clone(),
                            automatic.now.clone(),
                            automatic
                                .nodes
                                .iter()
                                .map(|member| (member.name.clone(), member.delay_ms))
                                .collect(),
                        )
                    })
            });
        let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
        if tray.generation() != generation {
            return;
        }
        tray.apply_group_data(
            root.now.clone(),
            root.nodes
                .iter()
                .map(|node| (node.name.clone(), node.delay_ms))
                .collect(),
            automatic,
        );
        drop(tray);
        let data = tray_menu_data(&state);
        let menu_updated = keep_menu_open
            && crate::tray::speed::update_node_menu(&h, &data.title, &data.rows, data.testing);
        if !menu_updated {
            refresh_tray(&h);
        }
        // 已分类的控制器失败、取消和跳过均不是缺测，不自动循环重测。
        let missing = state
            .node_menu
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_missing_results();
        #[cfg(target_os = "macos")]
        if missing {
            run_tray_delay_test(&h);
        }
    });
}

/// 后台执行延迟测速：完成后更新缓存并刷新托盘菜单显示结果。
#[cfg(target_os = "macos")]
pub(crate) fn run_tray_delay_test(handle: &AppHandle) {
    let Some(state) = handle.try_state::<AppState>() else {
        return;
    };
    let generation = {
        let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
        if tray.cancel_test() {
            drop(tray);
            update_tray_node_menu(handle, false);
            return;
        }
        tray.begin_test();
        tray.generation()
    };
    let started = std::time::Instant::now();
    update_tray_node_menu(handle, true);
    let core_pid = state.core().pid();

    // 并发池测速：每个节点独立请求，完成一个就立即原地刷新菜单——
    // 不再等全组返回（组延迟接口是一次请求测全部，节点多时末尾节点
    // 要等很久才能看到任何结果）。
    let h = handle.clone();
    std::thread::spawn(move || {
        let Some(state) = h.try_state::<AppState>() else {
            return;
        };
        let mut targets: Vec<String> = {
            let tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
            tray.test_target_names()
        };
        let client = controller_client(&state);
        // 自动选择组（URLTest）的成员并入待测集合（去重）
        if let Ok(client) = &client {
            let root_targets = targets.clone();
            if let Ok(groups) = client.groups() {
                for g in groups.iter().filter(|g| {
                    g.kind.eq_ignore_ascii_case("URLTest") && root_targets.contains(&g.name)
                }) {
                    for node in &g.nodes {
                        if !targets.contains(&node.name) {
                            targets.push(node.name.clone());
                        }
                    }
                }
            }
        }
        if client.is_err() {
            let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
            if tray.accepts_results(generation) {
                for node in &targets {
                    tray.apply_single_result(node, Err("controller".into()));
                }
                tray.end_test();
            }
            drop(tray);
            let data = tray_menu_data(&state);
            crate::tray::speed::update_node_menu(&h, &data.title, &data.rows, data.testing);
            return;
        }
        let total = targets.len();
        if total == 0 {
            let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
            if tray.generation() == generation {
                tray.end_test();
            }
            drop(tray);
            let data = tray_menu_data(&state);
            crate::tray::speed::update_node_menu(&h, &data.title, &data.rows, data.testing);
            return;
        }

        {
            let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
            if !tray.set_test_targets(generation, &targets) {
                return;
            }
        }

        // 看门狗按并发批次估算等待上限，超时恢复可点态。主循环结束（含
        // 提前 return）时 done_tx 被 drop，看门狗立即退出，不再每轮残留
        // 一个睡满超时的孤儿线程。
        let watchdog_handle = h.clone();
        let deadline = started + speed_test_timeout(total);
        let watchdog_timeout = deadline.saturating_duration_since(std::time::Instant::now());
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if !wait_for_speed_test_completion(&done_rx, watchdog_timeout) {
                return;
            }
            let Some(state) = watchdog_handle.try_state::<AppState>() else {
                return;
            };
            let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
            if !tray.expire_test(generation) {
                return; // 已完成或新一轮测速已接管
            }
            drop(tray);
            let data = tray_menu_data(&state);
            crate::tray::speed::update_node_menu(
                &watchdog_handle,
                &data.title,
                &data.rows,
                data.testing,
            );
        });

        // 主循环在本闭包返回时 drop，含所有提前 return 路径。
        let _done_tx = done_tx;
        let queue = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
            targets,
        )));
        let (tx, rx) =
            std::sync::mpsc::channel::<(String, Result<crate::engine::api::DelaySample, String>)>();
        for _ in 0..total.min(SPEED_TEST_CONCURRENCY) {
            let queue = queue.clone();
            let tx = tx.clone();
            let h_worker = h.clone();
            std::thread::spawn(move || {
                let Some(state) = h_worker.try_state::<AppState>() else {
                    return;
                };
                let client = controller_client(&state);
                let url_scoped_history = state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .engine
                    .engine
                    == crossbow_core::Engine::Mihomo;
                let current = || delay_test_current(&state, generation, core_pid);
                loop {
                    if !current() || std::time::Instant::now() >= deadline {
                        break;
                    }
                    let Some(node) = queue.lock().ok().and_then(|mut q| q.pop_front()) else {
                        break;
                    };
                    // 与首页测速共用全局并发上限：已领到节点后再等许可，拿不到
                    // 就 25ms 后重试，取消/换代/超时立即退出；队列空则立刻结束。
                    let slot = loop {
                        if !current() || std::time::Instant::now() >= deadline {
                            break None;
                        }
                        match state.node_delay_slots.try_acquire() {
                            Ok(permit) => break Some(permit),
                            Err(_) => std::thread::sleep(SPEED_TEST_SLOT_POLL),
                        }
                    };
                    let Some(_slot) = slot else {
                        break;
                    };
                    let result = match &client {
                        Ok(c) => c
                            .measure_node_delay_with_review(
                                &node,
                                &current,
                                deadline,
                                url_scoped_history,
                            )
                            .map_err(|error| {
                                match error {
                                    crate::engine::api::NodeDelayError::Timeout(_) => "timeout",
                                    crate::engine::api::NodeDelayError::Controller(_) => {
                                        "controller"
                                    }
                                    crate::engine::api::NodeDelayError::Failed(_) => "failed",
                                    crate::engine::api::NodeDelayError::Cancelled(_) => "cancelled",
                                    crate::engine::api::NodeDelayError::Skipped(_) => "skipped",
                                }
                                .to_string()
                            }),
                        Err(_) => Err("controller".to_string()),
                    };
                    if tx.send((node, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);

        // 收集器：每条结果立即落库 + 原地刷新（菜单开着时实时可见）
        let mut done = 0usize;
        let mut timeouts = 0usize;
        let mut successes = 0usize;
        for (node, result) in rx {
            let Some(state) = h.try_state::<AppState>() else {
                return;
            };
            if !delay_test_current(&state, generation, core_pid) {
                let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
                if tray.accepts_results(generation) {
                    tray.cancel_test();
                }
                drop(tray);
                update_tray_node_menu(&h, false);
                return;
            }
            {
                let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
                if !tray.accepts_results(generation) {
                    return;
                }
                if result
                    .as_ref()
                    .err()
                    .is_some_and(|reason| reason == "timeout")
                {
                    timeouts += 1;
                }
                if result.is_ok() {
                    successes += 1;
                }
                match result {
                    Ok(sample) => tray.apply_delay_sample(&node, sample),
                    Err(reason) => tray.apply_single_result(&node, Err(reason)),
                }
            }
            let data = tray_menu_data(&state);
            crate::tray::speed::update_node_menu(&h, &data.title, &data.rows, data.testing);
            done += 1;
            if done >= total {
                break;
            }
        }
        // 全部完成：恢复可点态（与看门狗竞争安全）
        let Some(state) = h.try_state::<AppState>() else {
            return;
        };
        let mut tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
        if tray.generation() != generation {
            return;
        }
        tray.skip_pending(if state.node_delay_session_current(core_pid) {
            "skipped"
        } else {
            "cancelled"
        });
        tray.end_test();
        let finished_generation = tray.generation();
        if successes == total {
            notifications::resolve(&h, BASELINE_NOTICE_SOURCE);
        }
        drop(tray);
        let data = tray_menu_data(&state);
        crate::tray::speed::update_node_menu(&h, &data.title, &data.rows, data.testing);
        if all_nodes_timed_out(total, timeouts) {
            if let Some(pid) = core_pid {
                report_speed_test_baseline(&h, finished_generation, pid);
            }
        }
        // URLTest may pick a different member during testing. Re-read the
        // controller selection instead of deriving it from measured delays.
        refresh_tray_nodes(&h, true);
    });
}

#[cfg(target_os = "macos")]
pub(crate) fn update_tray_node_menu(handle: &AppHandle, testing: bool) {
    let Some(state) = handle.try_state::<AppState>() else {
        return;
    };
    let lang = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .ui
        .lang
        .clone();
    let data = state
        .node_menu
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot(&tr(&lang, "节点", "Node"), &tr(&lang, "当前", "Current"));
    crate::tray::speed::update_node_menu(handle, &data.title, &data.rows, testing);
}

#[cfg(target_os = "macos")]
pub(crate) fn tray_menu_data(state: &AppState) -> crate::tray::state::TrayMenuData {
    let lang = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .ui
        .lang
        .clone();
    let node_label = tr(&lang, "节点", "Node");
    let current_label = tr(&lang, "当前", "Current");
    let tray = state.node_menu.lock().unwrap_or_else(|e| e.into_inner());
    tray.snapshot(&node_label, &current_label)
}

/// 托盘各平台真正提供的入口（#789）：更新行 macOS/Windows，TUN 行仅
/// macOS。独立成纯函数，便于在任意宿主上验证跨平台组合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrayPlatformFeatures {
    update_row: bool,
    tun_row: bool,
}

fn tray_platform_features(os: &str) -> TrayPlatformFeatures {
    TrayPlatformFeatures {
        update_row: matches!(os, "macos" | "windows"),
        tun_row: os == "macos",
    }
}

/// 更新行只在支持应用更新的托盘平台取标题，避免把未编译的函数带进来。
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn update_row_label(app: &AppHandle) -> Option<String> {
    update_check::tray_label(app)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn update_row_label(_app: &AppHandle) -> Option<String> {
    None
}

/// 托盘一级菜单所需的状态快照。与 `AppState` 解耦，行结构可以不依赖应用直接测试。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrayMenuSpec {
    pub lang: String,
    /// 平台支持系统代理。不支持时整行不出现，而不是放一行灰色占位。
    pub system_proxy_supported: bool,
    pub system_proxy_on: bool,
    /// `None`：该平台的托盘不提供 TUN 开关。
    pub tun: Option<TunMenuState>,
    /// `rule` | `global` | `direct`
    pub mode: String,
    pub profiles: Vec<TrayMenuProfile>,
    pub active_profile: Option<String>,
    /// 有新版本时多出的那一行；没有更新时为 `None`。
    pub update_label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TunMenuState {
    Off,
    On,
    /// TUN 已开启，但内核没在运行，接管并未生效。
    OnCoreStopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrayMenuProfile {
    pub id: String,
    pub name: String,
}

/// 节点子菜单的只读数据；只有 macOS 的托盘提供这个子菜单。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrayMenuNodes {
    pub title: String,
    pub testing: bool,
    pub rows: Vec<TrayMenuNode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrayMenuNode {
    pub name: String,
    pub label: String,
    pub selected: bool,
}

impl TrayMenuSpec {
    fn active_profile_name(&self) -> Option<&str> {
        let active = self.active_profile.as_deref()?;
        self.profiles
            .iter()
            .find(|profile| profile.id == active)
            .map(|profile| profile.name.as_str())
    }
}

/// 一级菜单里「配置」行配置名的上限（显示列）。配置名来自订阅方，可能很长；
/// 超出部分在子菜单里看完整名称。
const PROFILE_TITLE_COLUMNS: usize = 22;

/// 托盘一级菜单的行结构（#789）：接管 → 选择 → 操作 → 退出。
///
/// 每一行只有三种身份：勾选式开关、带当前值的选择、命令。状态写在各自那一行上，
/// 不放禁用的占位行；同一个事实只出现一次（端口只在复制出的命令里，分流模式只在「模式」行）。
pub(crate) fn build_menu_entries(
    spec: &TrayMenuSpec,
    nodes: Option<&TrayMenuNodes>,
) -> Vec<crate::tray::menu::Entry> {
    use crate::tray::menu::{clip_columns, Entry};
    let lang = spec.lang.as_str();

    // 接管：勾选 = 开启
    let mut entries = Vec::new();
    if spec.system_proxy_supported {
        entries.push(Entry::check(
            "toggle-proxy",
            tr(lang, "系统代理", "System Proxy"),
            spec.system_proxy_on,
        ));
    }
    if let Some(tun) = spec.tun {
        let title = match tun {
            TunMenuState::OnCoreStopped => {
                tr(lang, "TUN 模式（内核未运行）", "TUN Mode (Core Stopped)")
            }
            TunMenuState::Off | TunMenuState::On => tr(lang, "TUN 模式", "TUN Mode"),
        };
        entries.push(Entry::check("toggle-tun", title, tun != TunMenuState::Off));
    }
    if !entries.is_empty() {
        entries.push(Entry::Separator);
    }

    // 选择：标题带当前值
    let (mode_zh, mode_en) = match spec.mode.as_str() {
        "direct" => ("直连", "Direct"),
        "global" => ("全局", "Global"),
        _ => ("规则", "Rule"),
    };
    let mode_text = tr(lang, mode_zh, mode_en);
    entries.push(Entry::Submenu(
        value_title(lang, "模式", "Mode", &mode_text),
        vec![
            Entry::check(
                "mode-direct",
                tr(lang, "直连", "Direct"),
                spec.mode == "direct",
            ),
            Entry::check("mode-rule", tr(lang, "规则", "Rule"), spec.mode == "rule"),
            Entry::check(
                "mode-global",
                tr(lang, "全局", "Global"),
                spec.mode == "global",
            ),
        ],
    ));
    if let Some(nodes) = nodes {
        let label = if nodes.testing {
            tr(lang, "取消测速", "Cancel latency test")
        } else {
            tr(lang, "延迟测速", "Test latency")
        };
        let mut rows = vec![
            Entry::action("tray-delay-test", label, true),
            Entry::Separator,
        ];
        rows.extend(nodes.rows.iter().map(|row| {
            Entry::check(
                format!("node-{}", row.name),
                row.label.clone(),
                row.selected,
            )
        }));
        entries.push(Entry::Submenu(nodes.title.clone(), rows));
    }
    if !spec.profiles.is_empty() {
        let title = match spec.active_profile_name() {
            Some(name) => value_title(
                lang,
                "配置",
                "Profile",
                &clip_columns(name, PROFILE_TITLE_COLUMNS),
            ),
            None => tr(lang, "配置", "Profile"),
        };
        entries.push(Entry::Submenu(
            title,
            spec.profiles
                .iter()
                .map(|profile| {
                    Entry::check(
                        format!("profile-{}", profile.id),
                        profile.name.clone(),
                        Some(profile.id.as_str()) == spec.active_profile.as_deref(),
                    )
                })
                .collect(),
        ));
    }
    entries.push(Entry::Separator);

    // 操作
    if let Some(label) = &spec.update_label {
        entries.push(Entry::action("tray-update", label.clone(), true));
    }
    entries.extend([
        Entry::action(
            "tray-copy-terminal",
            tr(lang, "复制终端代理命令", "Copy Terminal Proxy Command"),
            true,
        ),
        Entry::action("open", tr(lang, "打开主界面", "Open Main Window"), true),
        Entry::Separator,
    ]);

    // 退出：默认一行；「保留代理运行」是它的变体（macOS 按住 ⌥ 才出现）
    entries.push(Entry::action("quit", tr(lang, "退出", "Quit"), true));
    entries.push(Entry::alternate(
        "quit-light",
        tr(lang, "退出（保留代理运行）", "Quit (Keep Proxy Running)"),
    ));
    entries
}

/// 「标签：当前值」。中文用全角冒号，英文用半角冒号加空格。
fn value_title(lang: &str, label_zh: &str, label_en: &str, value: &str) -> String {
    format!(
        "{}{}{}",
        tr(lang, label_zh, label_en),
        tr(lang, "：", ": "),
        value
    )
}

/// 从应用状态取出一级菜单的快照。
fn tray_menu_spec(app: &AppHandle) -> TrayMenuSpec {
    let state = app.state::<AppState>();
    let system_proxy_supported = platform::capabilities().system_proxy;
    let system_proxy_on = state.sysproxy.status().enabled;
    let (lang, tun_enable, profiles, active_profile) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let data = store.data();
        (
            data.ui.lang.clone(),
            data.engine.tun_enable,
            data.profiles
                .iter()
                .map(|profile| TrayMenuProfile {
                    id: profile.id.clone(),
                    name: profile.name.clone(),
                })
                .collect(),
            data.active_profile.clone(),
        )
    };
    let features = tray_platform_features(std::env::consts::OS);
    let tun = features.tun_row.then(|| {
        if !tun_enable {
            TunMenuState::Off
        } else if state.core().status() == CoreStatus::Running {
            TunMenuState::On
        } else {
            TunMenuState::OnCoreStopped
        }
    });
    let update_label = if features.update_row {
        update_row_label(app)
    } else {
        None
    };
    let mode = state.mode.lock().unwrap_or_else(|e| e.into_inner()).clone();
    TrayMenuSpec {
        lang,
        system_proxy_supported,
        system_proxy_on,
        tun,
        mode,
        profiles,
        active_profile,
        update_label,
    }
}

pub(crate) fn tray_menu_entries(
    app: &AppHandle,
    #[cfg(target_os = "macos")] data: &crate::tray::state::TrayMenuData,
) -> Vec<crate::tray::menu::Entry> {
    let spec = tray_menu_spec(app);
    #[cfg(target_os = "macos")]
    let nodes = (!data.rows.is_empty()).then(|| TrayMenuNodes {
        title: crate::tray::speed::format_flag_spacing(&data.title),
        testing: data.testing,
        rows: data
            .rows
            .iter()
            .map(|row| TrayMenuNode {
                name: row.name.clone(),
                label: row.label.clone(),
                selected: row.selected,
            })
            .collect(),
    });
    #[cfg(not(target_os = "macos"))]
    let nodes = None;
    build_menu_entries(&spec, nodes.as_ref())
}

pub(crate) fn terminal_proxy_command(port: u16) -> String {
    #[cfg(windows)]
    {
        format!(
            "$env:HTTPS_PROXY=\"http://127.0.0.1:{port}\"; $env:HTTP_PROXY=\"http://127.0.0.1:{port}\"; $env:ALL_PROXY=\"socks5://127.0.0.1:{port}\""
        )
    }
    #[cfg(not(windows))]
    {
        format!(
            "export https_proxy=http://127.0.0.1:{port} http_proxy=http://127.0.0.1:{port} all_proxy=socks5://127.0.0.1:{port}"
        )
    }
}

pub(crate) fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;

    let write_to = |mut cmd: std::process::Command| -> Result<(), String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(error) = stdin.write_all(text.as_bytes()) {
                drop(stdin);
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
        let status = child.wait().map_err(|error| error.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(crate::trf!(
                "剪贴板命令退出状态异常：{status}",
                "Clipboard command exited abnormally: {status}"
            ))
        }
    };

    #[cfg(target_os = "macos")]
    {
        write_to(std::process::Command::new("/usr/bin/pbcopy"))
    }
    #[cfg(windows)]
    {
        write_to(crate::process::command("clip"))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        write_to(crate::process::command("wl-copy"))
            .or_else(|_| {
                let mut cmd = crate::process::command("xclip");
                cmd.args(["-selection", "clipboard"]);
                write_to(cmd)
            })
            .or_else(|_| {
                let mut cmd = crate::process::command("xsel");
                cmd.args(["--clipboard", "--input"]);
                write_to(cmd)
            })
    }
}

pub(crate) fn refresh_tray(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    crate::tray::speed::refresh_menu(app);

    #[cfg(not(target_os = "macos"))]
    {
        // Release the tray lock before menu operations dispatch to the main thread.
        let tray = app
            .state::<AppState>()
            .tray
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(tray) = tray else { return };
        match crate::tray::menu::build(app, &tray_menu_entries(app)) {
            Ok(menu) => {
                let _ = tray.set_menu(Some(menu));
            }
            Err(e) => eprintln!("rebuild tray menu: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn probe_tun_targets_requires_204_and_falls_back_on_failure() {
        use std::io::{Read, Write};

        let spawn_status = |status_line: &'static str| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/generate_204", listener.local_addr().unwrap());
            let handle = std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            });
            (url, handle)
        };

        let agent = ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .timeout(Duration::from_secs(2))
            .redirects(0)
            .build();

        // 200 / 302 门户劫持均不算通过，直到命中真正的 204 回退目标
        let (u200, h1) = spawn_status("200 OK");
        let (u302, h2) = spawn_status("302 Found\r\nLocation: http://127.0.0.1:1/");
        let (u204, h3) = spawn_status("204 No Content");
        assert!(probe_tun_targets(&agent, &[&u200, &u302, &u204]).is_ok());
        h1.join().unwrap();
        h2.join().unwrap();
        h3.join().unwrap();

        // 全部非 204 时必须判失败，防 captive portal 假绿
        let (u200b, h4) = spawn_status("200 OK");
        let (u502, h5) = spawn_status("502 Bad Gateway");
        let err = probe_tun_targets(&agent, &[&u200b, &u502]).unwrap_err();
        assert!(err.contains("502"), "got: {err}");
        h4.join().unwrap();
        h5.join().unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn tun_notices_distinguish_node_unstable_and_core_unresponsive() {
        let node = node_unstable_notice();
        assert_eq!(node.kind, notifications::Kind::Warning);
        assert_eq!(node.code, "tun.nodeUnstable");
        assert_eq!(node.source, "tun-health");
        assert_eq!(node.duration, Some(0));
        assert!(node
            .actions
            .iter()
            .any(|a| matches!(a, notifications::Action::Nodes)));
        assert!(node
            .actions
            .iter()
            .any(|a| matches!(a, notifications::Action::Diagnostics)));

        let core = tun_restart_notice(true);
        assert_eq!(core.code, "tun.coreUnresponsive");
        let tunnel = tun_restart_notice(false);
        assert_eq!(tunnel.code, "tun.wedgeRestart");
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn probe_failures_are_classified_for_the_decision_log() {
        assert_eq!(probe_failure_class("Network Error: timed out"), "timeout");
        assert_eq!(
            probe_failure_class("Connection refused (os error 61)"),
            "refused"
        );
        assert_eq!(probe_failure_class("failed to resolve dns name"), "dns");
        assert_eq!(probe_failure_class("unexpected"), "other");
    }

    #[test]
    fn batch_budget_covers_two_requests_but_stays_inside_visible_lifetime() {
        assert_eq!(speed_test_timeout(40), Duration::from_secs(76));
        assert_eq!(speed_test_timeout(70), Duration::from_secs(118));
        assert_eq!(speed_test_timeout(10000), Duration::from_secs(120));
    }

    /// 主测速循环结束（sender drop）或显式 send 时，看门狗必须在 200ms 内
    /// 退出，而不是继续睡满整个 120s 预算。
    #[test]
    fn watchdog_exits_within_200ms_when_the_speed_test_finishes() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let start = std::time::Instant::now();
        drop(tx);
        assert!(!wait_for_speed_test_completion(
            &rx,
            Duration::from_secs(120)
        ));
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "sender drop 后看门狗应立即退出，实际 {:?}",
            start.elapsed()
        );

        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let _ = tx.send(());
        });
        let start = std::time::Instant::now();
        assert!(!wait_for_speed_test_completion(
            &rx,
            Duration::from_secs(120)
        ));
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "显式信号后看门狗应立即退出，实际 {:?}",
            start.elapsed()
        );
        sender.join().unwrap();
    }

    /// 没有结束时看门狗仍按预算超时，恢复可点态的既有语义不变。
    #[test]
    fn watchdog_times_out_when_the_speed_test_is_still_running() {
        let (_tx, rx) = std::sync::mpsc::channel::<()>();
        let start = std::time::Instant::now();
        assert!(wait_for_speed_test_completion(
            &rx,
            Duration::from_millis(40)
        ));
        assert!(start.elapsed() >= Duration::from_millis(40));
    }

    #[test]
    fn proxy_recovery_failure_notice_offers_retry_with_error_details() {
        let notice = sysproxy_recovery_failure_notice("authorization was cancelled".into());

        assert_eq!(notice.kind, notifications::Kind::Error);
        assert_eq!(notice.code, "sysproxy.restoreFailed");
        assert_eq!(notice.source, SYS_PROXY_RECOVERY_SOURCE);
        assert_eq!(notice.details, "authorization was cancelled");
        assert!(notice
            .actions
            .iter()
            .any(|action| { matches!(action, notifications::Action::RetrySystemProxy) }));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_complete_batch_of_timeouts_triggers_a_probe() {
        assert!(all_nodes_timed_out(3, 3));
        assert!(!all_nodes_timed_out(3, 2));
        assert!(!all_nodes_timed_out(3, 0));
        assert!(!all_nodes_timed_out(0, 0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn baseline_messages_describe_evidence_or_tun_skip() {
        for (reachable, expected_code) in [
            (Some(false), "tray.baselineUnreachable"),
            (Some(true), "tray.baselineReachable"),
            (None, "tray.baselineTunActive"),
        ] {
            let (code, kind) = baseline_verdict(reachable);
            assert_eq!(code, expected_code);
            assert_eq!(
                matches!(kind, notifications::Kind::Warning),
                reachable == Some(false)
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn baseline_accepts_a_response_without_following_redirects() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0; 1024];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        let agent = ureq::builder()
            .try_proxy_from_env(false)
            .timeout_connect(Duration::from_secs(2))
            .timeout(Duration::from_secs(2))
            .redirects(0)
            .build();
        assert!(baseline_probe_one(&agent, &url));
        server.join().unwrap();
        assert!(!baseline_probe_one(&agent, &url));
    }

    #[test]
    fn terminal_proxy_command_uses_configured_mixed_port() {
        let cmd = terminal_proxy_command(7897);
        assert!(cmd.contains("127.0.0.1:7897"));
        assert!(cmd.contains("socks5://127.0.0.1:7897"));
    }

    // ---- 托盘一级菜单的行结构（#789）----

    fn menu_spec() -> TrayMenuSpec {
        TrayMenuSpec {
            lang: "zh".into(),
            system_proxy_supported: true,
            system_proxy_on: true,
            tun: Some(TunMenuState::Off),
            mode: "rule".into(),
            profiles: vec![
                TrayMenuProfile {
                    id: "local".into(),
                    name: "本地配置".into(),
                },
                TrayMenuProfile {
                    id: "sub".into(),
                    name: "示例订阅 A".into(),
                },
            ],
            active_profile: Some("sub".into()),
            update_label: None,
        }
    }

    fn menu_nodes() -> TrayMenuNodes {
        TrayMenuNodes {
            title: "节点：🇯🇵 | 日本 01".into(),
            testing: false,
            rows: vec![
                TrayMenuNode {
                    name: "🇯🇵 | 日本 01".into(),
                    label: "🇯🇵 | 日本 01".into(),
                    selected: true,
                },
                TrayMenuNode {
                    name: "🇭🇰 | 香港 01".into(),
                    label: "🇭🇰 | 香港 01".into(),
                    selected: false,
                },
            ],
        }
    }

    /// 一级菜单的小结：分隔线记 `None`，其余记 `(是否可点, 是否勾选, 标题)`。
    type Row = Option<(bool, Option<bool>, String)>;

    fn outline(entries: &[crate::tray::menu::Entry]) -> Vec<Row> {
        use crate::tray::menu::Entry;
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Separator => None,
                Entry::Action {
                    title,
                    enabled,
                    checked,
                    ..
                } => Some((*enabled, *checked, title.clone())),
                Entry::Alternate { title, .. } | Entry::Submenu(title, _) => {
                    Some((true, None, title.clone()))
                }
            })
            .collect()
    }

    #[test]
    fn menu_rows_follow_takeover_choose_act_quit_without_a_disabled_placeholder() {
        use crate::tray::menu::Entry;
        let entries = build_menu_entries(&menu_spec(), Some(&menu_nodes()));
        let rows = outline(&entries);
        assert_eq!(
            rows,
            vec![
                Some((true, Some(true), "系统代理".into())),
                Some((true, Some(false), "TUN 模式".into())),
                None,
                Some((true, None, "模式：规则".into())),
                Some((true, None, "节点：🇯🇵 | 日本 01".into())),
                Some((true, None, "配置：示例订阅 A".into())),
                None,
                Some((true, None, "复制终端代理命令".into())),
                Some((true, None, "打开主界面".into())),
                None,
                Some((true, None, "退出".into())),
                Some((true, None, "退出（保留代理运行）".into())),
            ]
        );
        // 不再用禁用的菜单项充当标签。
        assert!(rows.iter().flatten().all(|row| row.0));
        // 默认退出是普通命令行；「保留代理运行」是它的变体，不是并列的第二条退出命令。
        assert!(matches!(
            &entries[10],
            Entry::Action {
                id,
                enabled: true,
                ..
            } if id == "quit"
        ));
        assert!(matches!(&entries[11], Entry::Alternate { id, .. } if id == "quit-light"));
    }

    #[test]
    fn rows_that_do_not_apply_are_left_out_instead_of_shown_disabled() {
        let mut spec = menu_spec();
        // 系统代理不支持的平台上没有这一行；Windows / Linux 的托盘没有 TUN 开关。
        spec.system_proxy_supported = false;
        spec.tun = None;
        // 没有导入配置、没有新版本，也没有节点可列。
        spec.profiles.clear();
        spec.active_profile = None;
        assert_eq!(
            outline(&build_menu_entries(&spec, None)),
            vec![
                Some((true, None, "模式：规则".into())),
                None,
                Some((true, None, "复制终端代理命令".into())),
                Some((true, None, "打开主界面".into())),
                None,
                Some((true, None, "退出".into())),
                Some((true, None, "退出（保留代理运行）".into())),
            ]
        );
    }

    #[test]
    fn update_row_is_available_on_macos_and_windows_while_tun_stays_macos_only() {
        let macos = tray_platform_features("macos");
        assert!(macos.update_row);
        assert!(macos.tun_row);
        let windows = tray_platform_features("windows");
        assert!(windows.update_row, "Windows tray must expose tray-update");
        assert!(!windows.tun_row, "Windows tray has no TUN row");
        for os in ["linux", "freebsd"] {
            let features = tray_platform_features(os);
            assert!(!features.update_row, "{os}");
            assert!(!features.tun_row, "{os}");
        }

        // Windows 形态：没有 TUN 行，但更新行仍在操作组首位。
        let mut spec = menu_spec();
        spec.tun = None;
        spec.update_label = Some("发现新版本 v0.15.8".into());
        let rows = outline(&build_menu_entries(&spec, None));
        assert!(!rows
            .iter()
            .flatten()
            .any(|row| row.2.starts_with("TUN 模式")));
        assert_eq!(
            rows.iter()
                .flatten()
                .filter(|row| row.2.starts_with("发现新版本"))
                .count(),
            1
        );
    }

    #[test]
    fn tun_row_stays_checked_and_says_when_the_core_is_not_running() {
        for (state, title, checked) in [
            (TunMenuState::Off, "TUN 模式", false),
            (TunMenuState::On, "TUN 模式", true),
            (TunMenuState::OnCoreStopped, "TUN 模式（内核未运行）", true),
        ] {
            let mut spec = menu_spec();
            spec.tun = Some(state);
            let rows = outline(&build_menu_entries(&spec, None));
            assert_eq!(rows[1], Some((true, Some(checked), title.into())));
        }
    }

    #[test]
    fn mode_submenu_marks_only_the_current_mode() {
        use crate::tray::menu::Entry;
        for (mode, title, marked) in [
            ("rule", "模式：规则", 1),
            ("global", "模式：全局", 2),
            ("direct", "模式：直连", 0),
        ] {
            let mut spec = menu_spec();
            spec.mode = mode.into();
            let entries = build_menu_entries(&spec, None);
            assert_eq!(outline(&entries)[3], Some((true, None, title.into())));
            let Entry::Submenu(_, rows) = &entries[3] else {
                panic!("模式行应为子菜单");
            };
            let checked: Vec<bool> = outline(rows)
                .iter()
                .flatten()
                .map(|row| row.1 == Some(true))
                .collect();
            assert_eq!(checked, [marked == 0, marked == 1, marked == 2]);
        }
    }

    #[test]
    fn update_row_leads_the_action_group_and_the_node_submenu_keeps_its_test_row() {
        use crate::tray::menu::Entry;
        let mut spec = menu_spec();
        spec.update_label = Some("发现新版本 v0.15.8".into());
        let mut nodes = menu_nodes();
        nodes.testing = true;
        let entries = build_menu_entries(&spec, Some(&nodes));
        assert_eq!(
            &outline(&entries)[7..10],
            &[
                Some((true, None, "发现新版本 v0.15.8".into())),
                Some((true, None, "复制终端代理命令".into())),
                Some((true, None, "打开主界面".into())),
            ]
        );
        let Entry::Submenu(_, rows) = &entries[4] else {
            panic!("节点行应为子菜单");
        };
        assert_eq!(
            outline(rows),
            vec![
                Some((true, None, "取消测速".into())),
                None,
                Some((true, Some(true), "🇯🇵 | 日本 01".into())),
                Some((true, Some(false), "🇭🇰 | 香港 01".into())),
            ]
        );
    }

    #[test]
    fn english_rows_use_title_case_and_an_ascii_colon() {
        let mut spec = menu_spec();
        spec.lang = "en".into();
        spec.mode = "global".into();
        spec.tun = Some(TunMenuState::OnCoreStopped);
        let titles = outline(&build_menu_entries(&spec, None))
            .into_iter()
            .flatten()
            .map(|row| row.2)
            .collect::<Vec<_>>();
        // 配置名是数据，不翻译。
        assert_eq!(
            titles,
            [
                "System Proxy",
                "TUN Mode (Core Stopped)",
                "Mode: Global",
                "Profile: 示例订阅 A",
                "Copy Terminal Proxy Command",
                "Open Main Window",
                "Quit",
                "Quit (Keep Proxy Running)",
            ]
        );
    }

    #[test]
    fn long_profile_name_is_clipped_in_the_root_row_and_kept_in_the_submenu() {
        use crate::tray::menu::Entry;
        let mut spec = menu_spec();
        let long = "很长的订阅名称".repeat(8);
        spec.profiles[1].name = long.clone();
        let entries = build_menu_entries(&spec, None);
        assert_eq!(
            outline(&entries)[4],
            Some((true, None, "配置：很长的订阅名称很长的…".into()))
        );
        let Entry::Submenu(_, rows) = &entries[4] else {
            panic!("配置行应为子菜单");
        };
        assert_eq!(outline(rows)[1], Some((true, Some(true), long)));
        // 当前配置指向不存在的配置时，标题退回光杆「配置」。
        spec.active_profile = Some("missing".into());
        assert_eq!(
            outline(&build_menu_entries(&spec, None))[4],
            Some((true, None, "配置".into()))
        );
    }
}
