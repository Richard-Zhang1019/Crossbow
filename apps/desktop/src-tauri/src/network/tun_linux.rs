//! Linux TUN transitions share CoreManager; the service owns network resources.
use crate::{AppState, CoreStatus};

pub fn toggle_tun(state: &AppState, enable: bool) -> Result<(), String> {
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let _recovery = state.begin_config_transition();
    let was_running = matches!(
        state.core().status(),
        CoreStatus::Running | CoreStatus::Starting
    );
    let actual = match crate::network::linux_service::status() {
        Ok(session) => Some(session.is_some_and(|s| s.active)),
        Err(error) if enable => return Err(error),
        Err(_) => None, // Closing must still retry a disconnected service's cleanup.
    };
    if actual == Some(enable)
        && enable
            == state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data()
                .engine
                .tun_enable
    {
        return Ok(());
    }
    if enable {
        let (engine, wireguard_coexist) = {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            let engine = &store.data().engine;
            (engine.engine, engine.linux_wireguard_coexist)
        };
        if engine != crossbow_core::Engine::Mihomo {
            return Err(crate::tr_msg(
                "Linux TUN 当前仅支持 mihomo，请先切换内核",
                "Linux TUN currently only supports mihomo; switch core first",
            )
            .into());
        }
        let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
        crate::render_current(state, use_overrides)?;
        let own = state.core().pid().into_iter().collect::<Vec<_>>();
        crossbow_service::linux_network::ensure_available_with_wireguard(
            None,
            &own,
            wireguard_coexist,
        )?;
        // Authorization and conflict checks precede stopping the user's proxy.
        crate::network::linux_service::authorize(wireguard_coexist)?;
    }
    if !state.core().stop() {
        return Err(crate::tr_msg(
            "内核或网络资源未完全释放，TUN 状态未改变；请重试停止",
            "Core or network resources were not fully released; TUN state unchanged; retry stopping",
        )
        .into());
    }
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data_mut()
        .engine
        .tun_enable = enable;
    if enable || was_running {
        let started = crate::start_core_locked(state)
            .and_then(|()| crate::wait_core_running(state))
            .and_then(|()| {
                if enable && !crate::network::linux_service::status()?.is_some_and(|s| s.active) {
                    return Err(crate::tr_msg(
                        "内核已启动，但服务未确认网络接管",
                        "Core started, but the Linux service did not confirm network takeover",
                    )
                    .into());
                }
                Ok(())
            });
        if let Err(error) = started {
            if !state.core().stop() {
                return Err(crate::trf!(
                    "TUN 切换失败：{error}；资源清理未确认，请重试关闭 TUN",
                    "TUN switch failed: {error}; resource cleanup unconfirmed, retry turning off TUN"
                ));
            }
            state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data_mut()
                .engine
                .tun_enable = false;
            let recovery = if enable && was_running {
                crate::start_core_locked(state).and_then(|()| crate::wait_core_running(state))
            } else {
                Ok(())
            };
            let saved = state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .save()
                .map_err(|e| e.to_string());
            return Err(crate::trf!(
                "TUN 切换失败：{error}{}{}",
                "TUN switch failed: {error}{}{}",
                recovery
                    .err()
                    .map(|e| crate::trf!(
                        "；显式代理恢复失败：{e}",
                        "; explicit proxy restore failed: {e}"
                    ))
                    .unwrap_or_default(),
                saved
                    .err()
                    .map(|e| crate::trf!("；状态保存失败：{e}", "; failed to save settings: {e}"))
                    .unwrap_or_default()
            ));
        }
    }
    // Persist only after the service confirmed the requested network state.
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .save()
        .map_err(|e| e.to_string())
}

pub fn set_wireguard_coexist(state: &AppState, enabled: bool) -> Result<(), String> {
    let _operation = state.core_op.try_lock().map_err(|_| {
        crate::tr_msg(
            "请等待当前内核操作完成后重试",
            "Wait for the current core operation to finish and retry",
        )
    })?;
    if crate::network::linux_service::status()?.is_some() {
        return Err(crate::tr_msg(
            "请关闭 TUN 并确认网络已恢复后再更改 WireGuard 共存设置",
            "Turn off TUN and confirm network recovery before changing WireGuard coexistence",
        )
        .into());
    }
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    let previous = store.data().engine.linux_wireguard_coexist;
    let tun_enabled = store.data().engine.tun_enable;
    if previous != enabled || tun_enabled {
        store.data_mut().engine.linux_wireguard_coexist = enabled;
        store.data_mut().engine.tun_enable = false;
        if let Err(error) = store.save() {
            store.data_mut().engine.linux_wireguard_coexist = previous;
            store.data_mut().engine.tun_enable = tun_enabled;
            return Err(error.to_string());
        }
    }
    Ok(())
}
