// 配置热重载事务与回滚（拆分自 engine/flow.rs）。
use super::outbound_probe::{
    spawn_profile_switch_outbound_check, CONFIG_OUTBOUND_PROBE_TARGETS,
    PROFILE_SWITCH_OUTBOUND_SOURCE, PROFILE_SWITCH_PROBE_GEN,
};
use super::render::render_schema;
use super::start::start_core_locked_checked;
use crate::*;

/// 改存储里的配置，并让正在跑的内核跟上。
///
/// 修改先落在草稿上，内核用草稿渲染、启动（见 `StagedConfig`）。渲染失败、
/// 热重载失败、重启失败，或者新配置破坏了原本可用的出口，就把内核和系统
/// 代理退回改之前；已提交的存储从头到尾没动过。新状态只有在内核确认就绪
/// 且出口没有变差，或内核本来没在跑时，才写进存储。
///
/// `mutate` 会被调用两次：一次作用在草稿上，一次在提交时作用到当时最新的
/// 已提交状态上。它只改自己关心的字段，才能保住事务期间别的修改。
///
/// TUN 开关不走这里。它要换特权进程，仍由各平台 `toggle_tun` 处理。
pub(crate) fn commit_config_change(
    state: &AppState,
    mutate: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
) -> Result<(), String> {
    commit_config_change_inner(state, mutate, false)
}

pub(crate) fn commit_config_change_inner(
    state: &AppState,
    mutate: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
    exit_safe_mode: bool,
) -> Result<(), String> {
    let op = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    commit_config_change_locked(state, &op, mutate, exit_safe_mode)
}

/// 改动只写存储，但「要不要让内核跟上」取决于当前配置的命令走这里：
/// 判断和写入都在 core_op 里完成，当前配置不会在两者之间被别的事务换掉。
/// 影响正在运行的配置就走完整的配置事务，否则只写存储。
pub(crate) fn commit_config_edit(
    state: &AppState,
    affects_running: impl Fn(&crossbow_core::StoreSchema) -> bool,
    edit: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
) -> Result<(), String> {
    let op = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    let affects = affects_running(state.store.lock().unwrap_or_else(|e| e.into_inner()).data());
    if affects {
        commit_config_change_locked(state, &op, edit, false)
    } else {
        state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transaction(edit)
    }
}

pub(crate) fn commit_config_change_locked(
    state: &AppState,
    _op: &std::sync::MutexGuard<'_, ()>,
    mutate: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
    exit_safe_mode: bool,
) -> Result<(), String> {
    state.exit.ensure_open()?;
    crate::diagnostics::fault_evidence::invalidate();
    let _recovery = state.begin_config_transition();
    let before = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .clone();
    // 修改落在草稿上。确认之前存储不动，期间别的命令保存的仍是已提交的状态。
    let staged = crate::engine::config_transition::StagedConfig::stage(&before, &mutate)?;
    if staged.after.engine.tun_enable != before.engine.tun_enable {
        return Err(tr_msg(
            "TUN 开关不走配置切换",
            "TUN switch does not use configuration transactions",
        )
        .into());
    }
    let previous_safe = state.safe_mode.load(std::sync::atomic::Ordering::SeqCst);
    let proxy = state.sysproxy.status();
    if exit_safe_mode {
        state
            .safe_mode
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    let old_config = state.core().current_config();
    let status = state.core().status();
    let running = matches!(status, CoreStatus::Running | CoreStatus::Starting);
    let live = crate::engine::config_transition::LiveCore {
        running,
        mihomo: before.engine.engine == crossbow_core::Engine::Mihomo
            && status == CoreStatus::Running,
        controller: state.core().controller().is_some(),
        cached_config: old_config.is_some(),
        service_managed: cfg!(any(windows, target_os = "linux")) && before.engine.tun_enable,
    };
    let after = &staged.after;
    let lan_security_changed = before.engine.lan_auth_enabled != after.engine.lan_auth_enabled
        || before.engine.lan_auth_username != after.engine.lan_auth_username
        || before.engine.lan_auth_password != after.engine.lan_auth_password
        || before.engine.lan_allowed_ips != after.engine.lan_allowed_ips;
    // Older macOS releases could leave a privileged core running after turning
    // TUN off. Never reload regular-mode config into such an adopted process.
    #[cfg(target_os = "macos")]
    let leaving_privileged_core = !after.engine.tun_enable
        && crate::network::tun::is_tun_binary_path(&state.data_dir, &state.core().binary_path());
    #[cfg(not(target_os = "macos"))]
    let leaving_privileged_core = false;
    let plan = if leaving_privileged_core
        || crate::engine::config_transition::needs_new_process(
            before.engine.engine,
            after.engine.engine,
            before.engine.mixed_port,
            after.engine.mixed_port,
            before.engine.allow_lan,
            after.engine.allow_lan,
            lan_security_changed,
            before.engine.tun_enable,
            after.engine.tun_enable,
        ) {
        crate::engine::config_transition::plan_identity(live)
    } else {
        crate::engine::config_transition::plan_content(live)
    };
    state
        .core()
        .log_decision(&format!("config change: {plan:?}"));
    let verify_outbound = should_verify_outbound(live.mihomo, &before, after);
    let warn_switched_outbound = should_warn_switched_outbound(live.mihomo, &before, after);
    let switched_profile_id = after.active_profile.clone();
    let profile_changed = before.active_profile != after.active_profile;
    let engine_changed = before.engine.engine != after.engine.engine;
    let mut transaction = ConfigChange {
        state,
        before,
        staged,
        previous_safe,
        proxy,
        old_config,
        plan,
        verify_outbound,
        rendered: false,
        diagnostics: Vec::new(),
        touched_core: false,
        restarted: false,
        stopped: false,
    };
    let result = {
        // Serialize manual node selections with the pre/post measurements.
        let _selection =
            verify_outbound.then(|| state.proxy_op.lock().unwrap_or_else(|e| e.into_inner()));
        crate::engine::config_transition::execute(&mut transaction)
    };
    // Rollback may have changed the actual proxy state, even when it failed.
    let _ = state.app.emit("sysproxy://status", state.sysproxy.status());
    if result.is_ok() {
        if transaction.rendered {
            publish_render_diagnostics(&state.app, &transaction.diagnostics);
        }
        if running {
            // A successful reload does not produce a CoreManager Running callback.
            // Invalidate the old group's cache before fetching the new group order.
            state
                .node_menu
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .invalidate_config();
            #[cfg(target_os = "macos")]
            refresh_tray_nodes(&state.app, false);
        }
        if warn_switched_outbound && running {
            let probe_gen =
                PROFILE_SWITCH_PROBE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            notifications::resolve(&state.app, PROFILE_SWITCH_OUTBOUND_SOURCE);
            let expected_rev = state
                .node_delay_revision
                .load(std::sync::atomic::Ordering::SeqCst);
            let expected_pid = state.core().pid();
            spawn_profile_switch_outbound_check(
                state.app.clone(),
                switched_profile_id,
                probe_gen,
                expected_rev,
                expected_pid,
            );
        } else if profile_changed || engine_changed || verify_outbound {
            clear_profile_switch_outbound_notice(&state.app);
        }
    }
    let _ = state.app.emit("core://status", state.core().status());
    sync_tray_traffic(&state.app);
    sync_traffic_stats(&state.app);
    update_logs_persistence(&state.app);
    refresh_tray(&state.app);
    result
}

pub(crate) struct ConfigChange<'a> {
    state: &'a AppState,
    before: crossbow_core::StoreSchema,
    /// 本次修改和内核将要运行的草稿。提交时重新作用到最新的已提交状态上。
    staged: crate::engine::config_transition::StagedConfig<'a>,
    previous_safe: bool,
    proxy: SysProxyStatus,
    old_config: Option<String>,
    plan: crate::engine::config_transition::Plan,
    verify_outbound: bool,
    /// 草稿已渲染通过。内核本来没在跑的事务不渲染。
    rendered: bool,
    diagnostics: Vec<crossbow_core::ConfigDiagnostic>,
    touched_core: bool,
    restarted: bool,
    stopped: bool,
}

impl ConfigChange<'_> {
    /// `staged`：应用新配置，内核按草稿启动；否则是回退，内核按已提交的存储启动。
    fn restart(&mut self, staged: bool) -> Result<(), String> {
        self.restarted = true;
        if !self.state.core().stop() {
            return Err(tr_msg(
                "旧内核未退出，已中止切换",
                "Previous core did not exit; switch aborted",
            )
            .into());
        }
        self.stopped = true;
        self.touched_core = true;
        let candidate = staged.then_some(&mut self.staged.after);
        start_core_locked_checked(self.state, candidate)
            .map_err(|error| error.message)
            .and_then(|()| wait_core_running(self.state))
    }

    fn restore_runtime(&mut self) -> Result<(), String> {
        if self.restarted && !self.stopped {
            return Err(tr_msg(
                "无法确认旧内核已停止，保留现场供重试",
                "Could not confirm previous core stopped; preserving state for retry",
            )
            .into());
        }
        if !self.touched_core {
            return Ok(());
        }
        let mut reload_error = None;
        if !self.restarted {
            if let Some(old) = &self.old_config {
                match reload_final_config(self.state, old) {
                    Ok(()) => return Ok(()),
                    Err(error) => reload_error = Some(error),
                }
            }
        }
        // Stop failed candidates and their restart watchers before restoring.
        self.restart(false).map_err(|error| match reload_error {
            Some(reload) => trf!(
                "旧配置重载失败：{reload}；重启失败：{error}",
                "Reloading previous config failed: {reload}; restart failed: {error}"
            ),
            None => error,
        })
    }
}

impl crate::engine::config_transition::Transaction for ConfigChange<'_> {
    fn probe_outbound(&mut self) -> Option<bool> {
        if !self.verify_outbound {
            return None;
        }
        controller_client(self.state)
            .ok()?
            .probe_config_outbound(CONFIG_OUTBOUND_PROBE_TARGETS)
    }

    fn apply(&mut self) -> Result<(), String> {
        if self.plan == crate::engine::config_transition::Plan::PersistOnly {
            return Ok(());
        }
        // Render/validate before stopping a healthy core. A broken override must
        // not interrupt the current network merely to discover it cannot render.
        let use_overrides = !self
            .state
            .safe_mode
            .load(std::sync::atomic::Ordering::SeqCst);
        let rendered = render_schema(&mut self.staged.after, use_overrides)?;
        self.rendered = true;
        self.diagnostics = rendered.diagnostics.clone();
        // Only a hot reload keeps the current controller session. A restart
        // stops the old core and start_checked allocates a fresh endpoint;
        // carrying e.g. an old mihomo UDS/pipe endpoint into a sing-box
        // runtime would make apply_runtime_singbox reject the switch.
        let controller = controller_for_plan(self.plan, self.state.core().controller());
        let (endpoint, secret) = match controller {
            Some(handle) => (Some(handle.endpoint), handle.secret),
            None => (None, String::new()),
        };
        let mut rt = runtime_from(
            &self.staged.after.engine,
            endpoint.as_ref().and_then(|ep| ep.tcp_port()).unwrap_or(0),
            secret,
        );
        rt.controller = endpoint;
        let final_config = crossbow_core::apply_runtime(&rendered.config, &rt)?;
        if self.plan == crate::engine::config_transition::Plan::HotReload {
            self.touched_core = true;
            if let Err(error) = reload_final_config(self.state, &final_config) {
                self.state
                    .core()
                    .log_decision(&format!("hot reload failed, restarting: {error}"));
                self.restart(true).map_err(|restart| {
                    trf!(
                        "热重载失败：{error}；重启失败：{restart}",
                        "Hot reload failed: {error}; restart failed: {restart}"
                    )
                })?;
            }
        } else {
            self.restart(true)?;
        }
        // Proxy retargeting is part of the transaction, before persistence.
        if self.proxy.enabled {
            restore_config_proxy(
                self.state,
                SysProxyStatus {
                    enabled: true,
                    port: self.staged.after.engine.mixed_port,
                },
                self.staged.after.engine.tun_enable,
            )?;
        }
        Ok(())
    }

    fn persist(&mut self) -> Result<(), String> {
        self.staged.commit(&self.state.store, self.rendered)
    }

    fn rollback(&mut self) -> Result<(), String> {
        self.state
            .safe_mode
            .store(self.previous_safe, std::sync::atomic::Ordering::SeqCst);
        let mut errors = Vec::new();
        // The committed store was never modified; only the runtime needs restoring.
        let runtime_ok = match self.restore_runtime() {
            Ok(()) => true,
            Err(error) => {
                errors.push(trf!(
                    "旧内核恢复失败：{error}",
                    "Failed to restore previous core: {error}"
                ));
                false
            }
        };
        if runtime_ok {
            if let Err(error) =
                restore_config_proxy(self.state, self.proxy, self.before.engine.tun_enable)
            {
                errors.push(trf!(
                    "系统代理恢复失败：{error}",
                    "Failed to restore system proxy: {error}"
                ));
            }
        } else if self.stopped && self.state.core().stop() {
            // Only restore third-party TUN proxy settings once our routes are gone.
            if let Err(error) = recover_config_network(self.state) {
                errors.push(error);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(tr_msg("；", "; ")))
        }
    }
}

pub(super) fn controller_for_plan(
    plan: crate::engine::config_transition::Plan,
    controller: Option<crate::engine::api::ControllerHandle>,
) -> Option<crate::engine::api::ControllerHandle> {
    if plan == crate::engine::config_transition::Plan::HotReload {
        controller
    } else {
        None
    }
}

pub(crate) fn reload_final_config(state: &AppState, config: &str) -> Result<(), String> {
    let handle = state.core().controller().ok_or_else(|| {
        tr_msg(
            "控制器不可用，无法热重载",
            "Controller unavailable; cannot hot-reload",
        )
    })?;
    let core = state.core();
    core.write_config_file(config)?;
    crate::engine::api::Controller::from_handle(&handle).reload_config(&core.config_path())?;
    if !core.is_current_generation(handle.generation) {
        return Err(tr_msg(
            "热重载期间内核会话已切换，已放弃写入旧配置缓存",
            "Core session changed during hot reload; skipped stale config cache update",
        )
        .into());
    }
    core.replace_cached_config(config.to_string());
    Ok(())
}

pub(crate) fn restore_config_proxy(
    state: &AppState,
    expected: SysProxyStatus,
    tun: bool,
) -> Result<(), String> {
    let actual = state.sysproxy.status();
    if actual.enabled == expected.enabled && (!expected.enabled || actual.port == expected.port) {
        return Ok(());
    }
    if expected.enabled {
        if tun {
            state.sysproxy.enable_during_tun(expected.port)
        } else {
            state.sysproxy.enable(expected.port)
        }
    } else if tun {
        state.sysproxy.disable_during_tun()
    } else {
        state.sysproxy.disable()
    }
}

/// 内核这次启动要用的运行参数。`engine` 取自内核将要运行的那份配置：配置
/// 事务应用草稿时，存储里还是旧状态。
pub(super) fn runtime_from(
    engine: &crossbow_core::EngineConfig,
    controller_port: u16,
    controller_secret: String,
) -> RuntimeConfig {
    // v6 双栈注入与原生 v6 可达性联动（#136）：v4-only 网络上 DIRECT
    // 的 v6 目的地发不出去，只会在日志里刷 no route to host。
    #[cfg(target_os = "macos")]
    let native_ipv6 = !engine.tun_enable || crate::network::tun::has_native_ipv6();
    #[cfg(not(target_os = "macos"))]
    let native_ipv6 = true;
    runtime_from_engine(engine, controller_port, controller_secret, native_ipv6)
}

pub(super) fn runtime_from_engine(
    engine: &crossbow_core::EngineConfig,
    controller_port: u16,
    controller_secret: String,
    native_ipv6: bool,
) -> RuntimeConfig {
    let lan_auth =
        (engine.allow_lan && engine.lan_auth_enabled).then(|| crossbow_core::runtime::LanAuth {
            username: engine.lan_auth_username.clone(),
            password: engine.lan_auth_password.clone(),
        });
    RuntimeConfig {
        engine: engine.engine,
        mixed_port: engine.mixed_port,
        allow_lan: engine.allow_lan,
        lan_auth,
        lan_allowed_ips: engine.lan_allowed_ips.clone(),
        controller: None,
        controller_port,
        controller_secret,
        log_level: "info".into(),
        tun_enable: engine.tun_enable,
        native_ipv6,
        unified_delay: engine.unified_delay,
    }
}

pub(crate) fn recover_config_network(state: &AppState) -> Result<(), String> {
    let tun = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let proxy = state.sysproxy.disable();
    let tun_proxy = if tun {
        state.sysproxy.recover_tun_without_core()
    } else {
        Ok(())
    };
    #[cfg(target_os = "macos")]
    if tun {
        state.core().log_decision(&format!(
            "tun cleanup: system_proxy_restored={} {}",
            proxy.is_ok() && tun_proxy.is_ok(),
            crate::engine::manager::tun_route_diagnostics(),
        ));
    }
    match (proxy, tun_proxy) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(a), Err(b)) => Err(trf!(
            "系统代理恢复失败：{a}；TUN 代理恢复失败：{b}",
            "System proxy restore failed: {a}; TUN proxy restore failed: {b}"
        )),
        (Err(error), _) | (_, Err(error)) => Err(error),
    }
}
