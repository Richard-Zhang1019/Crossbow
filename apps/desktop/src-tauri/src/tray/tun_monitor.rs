//! TUN 健康探测、自愈与网络恢复监控。

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use super::{
    probe_tun_targets, refresh_tray, sysproxy_recovery_failure_notice, SYS_PROXY_RECOVERY_SOURCE,
    TUN_PROBE_TARGETS,
};
use crate::app_state::AppState;
use crate::engine::manager::CoreStatus;
use crate::engine::timing;
use crate::notifications;

#[cfg(any(target_os = "macos", windows))]
const TUN_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Probe actual traffic through the default route. A node-delay benchmark can
/// fail even while normal websites work, so it must not disable a healthy TUN.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn probe_tun_network() -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(TUN_PROBE_TIMEOUT))
        .max_redirects(0)
        .build()
        .into();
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
pub(super) const BASELINE_NOTICE_SOURCE: &str = "tray-baseline";

#[cfg(target_os = "macos")]
pub(super) fn all_nodes_timed_out(total: usize, timeouts: usize) -> bool {
    total != 0 && timeouts == total
}

#[cfg(target_os = "macos")]
pub(super) fn baseline_verdict(reachable: Option<bool>) -> (&'static str, notifications::Kind) {
    match reachable {
        Some(false) => ("tray.baselineUnreachable", notifications::Kind::Warning),
        Some(true) => ("tray.baselineReachable", notifications::Kind::Info),
        None => ("tray.baselineTunActive", notifications::Kind::Info),
    }
}

#[cfg(target_os = "macos")]
pub(super) fn baseline_probe_one(agent: &ureq::Agent, url: &str) -> bool {
    // Any authenticated HTTPS response establishes reachability of this
    // endpoint. A redirect doesn't require probing an unrelated destination.
    matches!(
        agent.head(url).call(),
        Ok(_) | Err(ureq::Error::StatusCode(_))
    )
}

#[cfg(target_os = "macos")]
pub(super) fn report_speed_test_baseline(handle: &AppHandle, generation: u64, core_pid: u32) {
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
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .proxy(None)
                .timeout_connect(Some(TUN_PROBE_TIMEOUT))
                .timeout_global(Some(TUN_PROBE_TIMEOUT))
                .max_redirects(0)
                .build()
                .into();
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
    state.core().controller().is_some_and(|handle| {
        crate::engine::api::probe_controller_version(
            &handle.endpoint,
            &handle.secret,
            handle.expected_pid,
            CORE_ANSWER_TIMEOUT,
        )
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
pub(super) fn probe_failure_class(error: &str) -> &'static str {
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
pub(super) fn node_unstable_notice() -> notifications::Notice {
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
pub(super) fn tun_restart_notice(core_unresponsive: bool) -> notifications::Notice {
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
