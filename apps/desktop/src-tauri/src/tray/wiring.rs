// 托盘接线与页面通道（#423 Stage B 从 lib.rs 提取）。
#[cfg_attr(not(any(target_os = "macos", test)), allow(unused_imports))]
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::app_state::AppState;
#[cfg_attr(not(target_os = "macos"), allow(unused_imports))]
use crate::engine::flow::controller_client;
use crate::engine::manager::CoreStatus;
use crate::engine::timing;
#[cfg_attr(not(target_os = "macos"), allow(unused_imports))]
use crate::profile_group_order;
#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows")),
    allow(unused_imports)
)]
use crate::update_check;
use crate::{notifications, platform, tr};

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[path = "tun_monitor.rs"]
mod tun_monitor;
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[allow(unused_imports)]
use tun_monitor::*;
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[allow(unused_imports)]
pub(crate) use tun_monitor::{
    probe_tun_network, reestablish_tun_if_enabled, spawn_tun_health_monitor, HealthRecovery,
};

/// 系统代理端口恢复重试间隔（等待端口释放）。
const SYS_PROXY_RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(200);
pub(super) const SYS_PROXY_RECOVERY_SOURCE: &str = "sysproxy-core-recovery";
/// 日志清扫器：尚无应用状态时的空转等待。
const LOGS_SWEEP_IDLE_WAIT: std::time::Duration = std::time::Duration::from_secs(600);
/// 日志清扫器：常规清扫周期。
const LOGS_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 3600);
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

pub(super) fn sysproxy_recovery_failure_notice(error: String) -> notifications::Notice {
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
            #[cfg(not(target_os = "macos"))]
            refresh_tray(&handle);
        } else if *status == CoreStatus::Stopped {
            refresh_tray(&handle);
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
            }
            refresh_tray(&handle);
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
    state.ws.set_generation(state.core().current_generation());
    if state.core().status() == CoreStatus::Running {
        if let Some(ctrl) = state.core().controller() {
            let h = handle.clone();
            let _ = state.ws.subscribe_traffic_tray(&ctrl, move |up, down| {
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
    state.ws.set_generation(state.core().current_generation());
    if state.core().status() == CoreStatus::Running {
        if let Some(ctrl) = state.core().controller() {
            let h = handle.clone();
            let _ = state.ws.subscribe_stats_connections(&ctrl, move |txt| {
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
    state.ws.set_generation(state.core().current_generation());
    if state.core().status() != CoreStatus::Running {
        return;
    }
    if !state.ws.any_page_channel_wanted() {
        return;
    }
    let Some(ctrl) = state.core().controller() else {
        return;
    };
    ensure_page_channel_watchdog(app);
    let h = app.clone();
    let emit = move |ev: &'static str, payload: serde_json::Value| {
        let _ = h.emit(ev, payload);
    };
    let _ = state.ws.subscribe_traffic(&ctrl, emit.clone());
    let _ = state.ws.subscribe_connections(&ctrl, emit.clone());
    let _ = state.ws.subscribe_logs(&ctrl, emit);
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
    state.ws.set_generation(state.core().current_generation());
    if state.core().status() == CoreStatus::Running {
        if let Some(ctrl) = state.core().controller() {
            let h = app.clone();
            let _ = state.ws.subscribe_logs(&ctrl, move |event, payload| {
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
    let Some(ctrl) = state.core().controller() else {
        return;
    };
    let mut writer = crate::diagnostics::log_files::DailyWriter::new(
        crate::diagnostics::log_files::logs_dir(&state.data_dir),
    );
    let _ = state.ws.subscribe_logs_file(&ctrl, move |level, payload| {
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
pub(super) const TUN_PROBE_TARGETS: [&str; 3] = [
    "http://connect.rom.miui.com/generate_204",
    "http://wifi.vivo.com.cn/generate_204",
    "https://cp.cloudflare.com/generate_204",
];

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn probe_tun_targets(agent: &ureq::Agent, targets: &[&str]) -> Result<(), String> {
    let mut last_error = String::new();
    for url in targets {
        match agent.head(*url).call() {
            Ok(response) if response.status() == 204 => return Ok(()),
            Ok(response) => {
                last_error = format!("{url}: unexpected status {}", response.status());
            }
            Err(ureq::Error::StatusCode(code)) => {
                last_error = format!("{url}: HTTP {code}");
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(last_error)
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

/// 托盘各平台真正提供的入口（#789 / #949）：更新行 macOS/Windows，TUN 行与
/// `platform::capabilities().tun` 对齐（macOS/Windows/Linux）。独立成纯函数，
/// 便于在任意宿主上验证跨平台组合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrayPlatformFeatures {
    update_row: bool,
    tun_row: bool,
}

fn tray_platform_features(os: &str) -> TrayPlatformFeatures {
    TrayPlatformFeatures {
        update_row: matches!(os, "macos" | "windows"),
        tun_row: matches!(os, "macos" | "windows" | "linux"),
    }
}

fn tun_menu_state(enabled: bool, core_status: &CoreStatus) -> TunMenuState {
    if !enabled {
        TunMenuState::Off
    } else if *core_status == CoreStatus::Running {
        TunMenuState::On
    } else {
        TunMenuState::OnCoreStopped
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
    let (lang, profiles, active_profile) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let data = store.data();
        (
            data.ui.lang.clone(),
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
        let tun_enable = crate::commands::takeover::effective_tun_enabled(&state);
        tun_menu_state(tun_enable, &state.core().status())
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
#[path = "wiring_tests.rs"]
mod tests;
