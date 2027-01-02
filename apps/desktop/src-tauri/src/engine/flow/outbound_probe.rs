// 切换配置后的异步出口探测与提示合并工作线程（拆分自 engine/flow.rs）。
use crate::*;

pub(super) const CONFIG_OUTBOUND_PROBE_TARGETS: [&str; 2] = [
    "https://www.gstatic.com/generate_204",
    "https://cp.cloudflare.com/generate_204",
];

pub(super) const PROFILE_SWITCH_OUTBOUND_SOURCE: &str = "profile-switch-outbound";
pub(super) static PROFILE_SWITCH_PROBE_GEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(crate) fn clear_profile_switch_outbound_notice(app: &AppHandle) {
    PROFILE_SWITCH_PROBE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    notifications::resolve(app, PROFILE_SWITCH_OUTBOUND_SOURCE);
}

pub(super) fn profile_switch_probe_is_current(
    expected_gen: u64,
    current_gen: u64,
    session_current: bool,
    expected_rev: u64,
    current_rev: u64,
    expected_profile: &Option<String>,
    current_profile: &Option<String>,
) -> bool {
    expected_gen == current_gen
        && session_current
        && expected_rev == current_rev
        && expected_profile == current_profile
}

/// #451 的出口连通性回滚门控仅用于「同配置内容更新 / DNS 变更」，
/// 用户主动切换 `active_profile` 时不因新配置默认出口不可达而阻断并回滚（#836）。
pub(crate) fn should_verify_outbound(
    live_mihomo: bool,
    before: &crossbow_core::StoreSchema,
    after: &crossbow_core::StoreSchema,
) -> bool {
    if !live_mihomo || after.engine.engine != crossbow_core::Engine::Mihomo {
        return false;
    }
    if before.active_profile != after.active_profile {
        return false;
    }
    if before.dns != after.dns {
        return true;
    }
    let old_content = before
        .active_profile
        .as_deref()
        .and_then(|id| before.profile(id))
        .map(|p| p.content.as_str());
    let new_content = after
        .active_profile
        .as_deref()
        .and_then(|id| after.profile(id))
        .map(|p| p.content.as_str());
    old_content != new_content
}

/// 切换配置成功后若在运行 mihomo，后台异步复核默认出口并发非阻断告警（#836）。
pub(crate) fn should_warn_switched_outbound(
    live_mihomo: bool,
    before: &crossbow_core::StoreSchema,
    after: &crossbow_core::StoreSchema,
) -> bool {
    live_mihomo
        && after.engine.engine == crossbow_core::Engine::Mihomo
        && before.active_profile != after.active_profile
        && after.active_profile.is_some()
}

pub(super) fn format_outbound_unreachable_details(
    outcome: &crate::engine::api::OutboundProbeOutcome,
) -> String {
    let mut route_parts = Vec::new();
    if let Some(group) = &outcome.target_group {
        route_parts.push(group.as_str());
    }
    if let Some(auto) = &outcome.auto_group {
        if outcome.target_group.as_deref() != Some(auto.as_str()) {
            route_parts.push(auto.as_str());
        }
    }
    if let Some(node) = &outcome.node {
        if route_parts.last().copied() != Some(node.as_str()) {
            route_parts.push(node.as_str());
        }
    }
    let route = if route_parts.is_empty() {
        "unknown".to_string()
    } else {
        route_parts.join(" -> ")
    };
    match outcome.last_error.as_deref() {
        Some(reason) if !reason.is_empty() => format!("{route} ({reason})"),
        _ => route,
    }
}

pub(super) struct ProbeWorkerState<J> {
    pub(super) running: bool,
    pending: Option<J>,
}

pub(super) struct CoalescingProbeWorker<J> {
    pub(super) state: std::sync::Mutex<ProbeWorkerState<J>>,
}

struct ProbeWorkerGuard<'a, J> {
    worker: &'a CoalescingProbeWorker<J>,
    armed: bool,
}

impl<J> Drop for ProbeWorkerGuard<'_, J> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.worker.state.lock().unwrap_or_else(|e| e.into_inner());
            state.running = false;
        }
    }
}

impl<J: Send + 'static> CoalescingProbeWorker<J> {
    pub(super) const fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(ProbeWorkerState {
                running: false,
                pending: None,
            }),
        }
    }

    pub(super) fn submit(&'static self, job: J, mut run_job: impl FnMut(J) + Send + 'static) {
        let should_spawn = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = Some(job);
            if state.running {
                false
            } else {
                state.running = true;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("outbound-probe".into())
            .spawn(move || {
                let mut guard = ProbeWorkerGuard {
                    worker: self,
                    armed: true,
                };
                loop {
                    let next = {
                        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        match state.pending.take() {
                            Some(job) => Some(job),
                            None => {
                                state.running = false;
                                guard.armed = false;
                                None
                            }
                        }
                    };
                    let Some(job) = next else {
                        break;
                    };
                    run_job(job);
                }
            });
        if spawned.is_err() {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.running = false;
        }
    }
}

struct ProfileSwitchProbeJob {
    app: AppHandle,
    expected_profile: Option<String>,
    probe_gen: u64,
    expected_rev: u64,
    expected_pid: Option<u32>,
}

fn profile_switch_probe_worker() -> &'static CoalescingProbeWorker<ProfileSwitchProbeJob> {
    static WORKER: std::sync::OnceLock<CoalescingProbeWorker<ProfileSwitchProbeJob>> =
        std::sync::OnceLock::new();
    WORKER.get_or_init(CoalescingProbeWorker::new)
}

fn run_profile_switch_outbound_check(job: ProfileSwitchProbeJob) {
    let ProfileSwitchProbeJob {
        app,
        expected_profile,
        probe_gen,
        expected_rev,
        expected_pid,
    } = job;
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let still_current = |state: &AppState| -> bool {
        let current_profile = state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .active_profile
            .clone();
        profile_switch_probe_is_current(
            probe_gen,
            PROFILE_SWITCH_PROBE_GEN.load(std::sync::atomic::Ordering::SeqCst),
            state.node_delay_session_current(expected_pid),
            expected_rev,
            state
                .node_delay_revision
                .load(std::sync::atomic::Ordering::SeqCst),
            &expected_profile,
            &current_profile,
        )
    };
    if !still_current(&state) {
        return;
    }
    let Ok(client) = controller_client(&state) else {
        return;
    };
    let outcome = client.probe_config_outbound_detailed(CONFIG_OUTBOUND_PROBE_TARGETS);
    if !still_current(&state) {
        return;
    }
    match outcome.reachable {
        Some(true) => notifications::resolve(&app, PROFILE_SWITCH_OUTBOUND_SOURCE),
        Some(false) => {
            let mut notice = notifications::Notice::new(
                notifications::Kind::Warning,
                "profile.outboundUnreachable",
                PROFILE_SWITCH_OUTBOUND_SOURCE,
            );
            notice.details = format_outbound_unreachable_details(&outcome);
            notice.actions = vec![
                notifications::Action::Nodes,
                notifications::Action::Diagnostics,
            ];
            notifications::publish(&app, notice);
        }
        None => {}
    }
}

pub(super) fn spawn_profile_switch_outbound_check(
    app: AppHandle,
    expected_profile: Option<String>,
    probe_gen: u64,
    expected_rev: u64,
    expected_pid: Option<u32>,
) {
    profile_switch_probe_worker().submit(
        ProfileSwitchProbeJob {
            app,
            expected_profile,
            probe_gen,
            expected_rev,
            expected_pid,
        },
        run_profile_switch_outbound_check,
    );
}
