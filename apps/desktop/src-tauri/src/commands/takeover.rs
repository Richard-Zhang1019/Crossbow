// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use tauri::{AppHandle, Emitter, Manager, State};

#[tauri::command]
pub(crate) async fn sysproxy_toggle(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        sysproxy_toggle_blocking(&app, &app.state::<AppState>())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn sysproxy_toggle_blocking(app: &AppHandle, state: &AppState) -> Result<(), String> {
    notifications::publish(
        app,
        notifications::Notice::new(notifications::Kind::Progress, "tray.proxy", "system-proxy"),
    );
    let result = toggle_sysproxy_state(state);
    let _ = app.emit("sysproxy://status", state.sysproxy.status());
    refresh_tray(app);
    publish_proxy_toggle_result(app, "system-proxy", result.clone());
    result
}

#[tauri::command]
pub(crate) async fn diagnosis_enable_sysproxy(app: AppHandle) -> Result<(), String> {
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
        state.exit.ensure_open()?;
        if !platform::capabilities().system_proxy {
            return Err(tr_msg(
                "当前平台不支持系统代理接管",
                "System proxy takeover is not supported on this platform",
            )
            .into());
        }
        let (port, tun) = {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            (
                store.data().engine.mixed_port,
                store.data().engine.tun_enable,
            )
        };
        if tun || state.core().status() != CoreStatus::Running {
            return Err(tr_msg(
                "接管状态已变化，请重新诊断",
                "Takeover state has changed; re-run diagnostics",
            )
            .into());
        }
        let was_enabled = state.sysproxy.status().enabled;
        state.sysproxy.enable_from_diagnosis(port)?;
        if !was_enabled
            && state.sysproxy.status().enabled
            && state.core().status() != CoreStatus::Running
        {
            state.sysproxy.disable().map_err(|e| {
                trf!(
                    "内核已停止，代理恢复失败：{e}",
                    "Core stopped; failed to restore proxy: {e}"
                )
            })?;
            return Err(tr_msg(
                "内核已停止，系统代理已恢复",
                "Core stopped; system proxy restored",
            )
            .into());
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result);
    let state = app.state::<AppState>();
    let _ = app.emit("sysproxy://status", state.sysproxy.status());
    refresh_tray(&app);
    notifications::result(&app, "diagnostics-proxy", "tray.proxy", result.clone());
    if result.is_ok() {
        notifications::resolve(&app, "sysproxy-auto-enable");
    }
    result
}

#[tauri::command]
pub(crate) async fn diagnosis_disable_sysproxy(app: AppHandle) -> Result<(), String> {
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
        state.exit.ensure_open()?;
        if !platform::capabilities().system_proxy {
            return Err(tr_msg(
                "当前平台不支持系统代理接管",
                "System proxy takeover is not supported on this platform",
            )
            .into());
        }
        let (port, tun) = {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            (
                store.data().engine.mixed_port,
                store.data().engine.tun_enable,
            )
        };
        let running = state.core().status() == CoreStatus::Running;
        let allowed = if tun {
            running && crate::diagnostics::diagnose::inspect_tun(&state, true) == "ready"
        } else {
            !running
        };
        if !allowed {
            return Err(tr_msg(
                "接管状态已变化，请重新诊断",
                "Takeover state has changed; re-run diagnostics",
            )
            .into());
        }
        state.sysproxy.disable_from_diagnosis(port, tun)
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result);
    let state = app.state::<AppState>();
    let _ = app.emit("sysproxy://status", state.sysproxy.status());
    refresh_tray(&app);
    notifications::result(&app, "diagnostics-proxy", "tray.proxy", result.clone());
    result
}

#[tauri::command]
pub(crate) fn sysproxy_status(state: State<AppState>) -> SysProxyStatus {
    state.sysproxy.status()
}
#[tauri::command]
pub(crate) async fn set_allow_lan(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_allow_lan_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_allow_lan_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    commit_config_change(state, |data| {
        data.engine.allow_lan = enabled;
        Ok(())
    })?;
    Ok(())
}

/// 修改混合端口：持久化 → 运行中则热重启 → 系统代理开启则跟随换端口。
#[tauri::command]
pub(crate) async fn set_mixed_port(app: AppHandle, port: u16) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_mixed_port_blocking(&app, &app.state::<AppState>(), port)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_mixed_port_blocking(app: &AppHandle, state: &AppState, port: u16) -> Result<(), String> {
    if port < 1024 {
        return Err(tr_msg("端口不能小于 1024", "Port must be at least 1024").into());
    }
    commit_config_change(state, |data| {
        data.engine.mixed_port = port;
        Ok(())
    })?;
    let _ = app.emit("sysproxy://status", state.sysproxy.status());
    // 页脚端口、概览卡片等随 engine 配置展示：改端口后必须重新取引擎配置（#753）。
    let engine = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        match store.data().engine.engine {
            crossbow_core::Engine::SingBox => "singbox",
            crossbow_core::Engine::Mihomo => "mihomo",
        }
    };
    let _ = app.emit("engine://changed", engine);
    Ok(())
}

/// 更新系统代理绕过规则：校验规范化 → 若系统代理已开启则热更新 → 持久化 store（失败回滚）。
#[tauri::command]
pub(crate) async fn set_proxy_bypass(
    app: AppHandle,
    entries: Vec<String>,
) -> Result<Vec<String>, String> {
    let normalized = crossbow_core::model::normalize_proxy_bypass(&entries)?;
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
        state.exit.ensure_open()?;
        if !platform::capabilities().system_proxy {
            return Err(crate::tr_msg(
                "当前平台仅支持显式 HTTP/SOCKS 代理，尚未支持系统代理接管",
                "This platform only supports explicit HTTP/SOCKS proxy; system proxy takeover is not supported yet",
            )
            .into());
        }
        let previous = state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .engine
            .proxy_bypass
            .clone();
        if previous == normalized {
            return Ok(normalized);
        }
        state.sysproxy.update_bypass(normalized.clone())?;
        let save_result = {
            let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            store.transaction(|data| {
                data.engine.proxy_bypass = normalized.clone();
                Ok(())
            })
        };
        if let Err(error) = save_result {
            if let Err(rollback) = state.sysproxy.update_bypass(previous) {
                return Err(crate::trf!(
                    "{error}；回滚系统代理绕过列表失败：{rollback}",
                    "{error}; failed to roll back system proxy bypass list: {rollback}"
                ));
            }
            return Err(error);
        }
        Ok(normalized)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(result)
}
#[tauri::command]
pub(crate) async fn coexist_detect(app: AppHandle) -> Vec<crate::network::coexist::CoexistFinding> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::network::coexist::detect(&app.state::<AppState>())
    })
    .await
    .unwrap_or_default()
}
#[tauri::command]
pub(crate) async fn test_site(
    app: AppHandle,
    id: String,
) -> Result<crate::network::site_tests::SiteResult, String> {
    let (port, running) = {
        let state = app.state::<AppState>();
        let port = state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .engine
            .mixed_port;
        (port, state.core().status() == CoreStatus::Running)
    };
    tauri::async_runtime::spawn_blocking(move || {
        crate::network::site_tests::probe(&id, port, running)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub(crate) async fn set_linux_wireguard_coexist(
    app: AppHandle,
    enabled: bool,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_linux_wireguard_coexist_blocking(&app, &app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_linux_wireguard_coexist_blocking(
    app: &AppHandle,
    state: &AppState,
    enabled: bool,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let result = crate::network::tun_linux::set_wireguard_coexist(state, enabled);
    #[cfg(not(target_os = "linux"))]
    let result: Result<(), String> = {
        let _ = (state, enabled);
        Err(tr_msg(
            "当前平台不支持 Linux WireGuard 共存设置",
            "Linux WireGuard coexistence is not supported on this platform",
        )
        .into())
    };
    const OPERATION: &str = "linux-wireguard-coexist";
    match &result {
        Ok(()) => notifications::resolve(app, OPERATION),
        Err(error) => {
            notifications::result(app, OPERATION, "linux.wireguardCoexist", Err(error.clone()))
        }
    }
    result
}

#[tauri::command]
pub(crate) async fn tun_status(app: AppHandle) -> Result<TunStatus, String> {
    tauri::async_runtime::spawn_blocking(move || tun_status_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())
}

pub(crate) fn effective_tun_enabled(state: &AppState) -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .engine
            .tun_enable
    }
    #[cfg(target_os = "linux")]
    {
        crate::network::linux_service::status()
            .map(|s| s.is_some_and(|s| s.active))
            .unwrap_or_else(|_| {
                state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .engine
                    .tun_enable
            })
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = state;
        false
    }
}

/// Non-blocking TUN state snapshot for tray menu rebuilds.
pub(crate) fn cached_tun_enabled(state: &AppState) -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .engine
            .tun_enable
    }
    #[cfg(target_os = "linux")]
    {
        crate::network::linux_service::cached_active().unwrap_or_else(|| {
            state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data()
                .engine
                .tun_enable
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = state;
        false
    }
}

fn tun_status_blocking(state: &AppState) -> TunStatus {
    #[cfg(target_os = "macos")]
    {
        let enabled = effective_tun_enabled(state);
        let is_singbox = {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            store.data().engine.engine == crossbow_core::Engine::SingBox
        };
        let need = if is_singbox { "sing-box" } else { "mihomo" };
        // 授权副本在 tun-binaries/<版本>/ 下（PR13），检查它的 setuid 位
        let ready = crate::network::tun::authorized_copy_exists(&state.data_dir, need);
        TunStatus {
            enabled,
            ready,
            core_running: state.core().status() == CoreStatus::Running,
        }
    }
    #[cfg(target_os = "windows")]
    {
        TunStatus {
            enabled: effective_tun_enabled(state),
            // 服务随安装器注册即视为就绪（GUI 无需再授权）
            ready: crate::service_client::installed(),
            core_running: state.core().status() == CoreStatus::Running,
        }
    }
    #[cfg(target_os = "linux")]
    {
        TunStatus {
            enabled: effective_tun_enabled(state),
            ready: crate::network::linux_service::installed(),
            core_running: state.core().status() == CoreStatus::Running,
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        TunStatus {
            enabled: false,
            ready: false,
            core_running: false,
        }
    }
}

/// TUN 开关（macOS / Windows / Linux）；系统代理有独立开关，可共用同一个内核。
#[tauri::command]
pub(crate) async fn set_tun(app: AppHandle, enable: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_tun_blocking(&app, &app.state::<AppState>(), enable)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_tun_blocking(app: &AppHandle, state: &AppState, enable: bool) -> Result<(), String> {
    set_tun_with_source(app, state, enable, "tun-switch")
}

pub(crate) fn set_tun_with_source(
    app: &AppHandle,
    state: &AppState,
    enable: bool,
    source: &str,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        notifications::publish(
            app,
            notifications::Notice::new(notifications::Kind::Progress, "tray.tun", source),
        );
        let result = crate::network::tun::toggle_tun(state, enable);
        notifications::tun_result(app, state, source, "tray.tun", result.clone());
        let actual = effective_tun_enabled(state);
        let _ = app.emit("tun://status", actual);
        let _ = app.emit("sysproxy://status", state.sysproxy.status());
        refresh_tray(app);
        result
    }
    #[cfg(target_os = "windows")]
    {
        notifications::publish(
            app,
            notifications::Notice::new(notifications::Kind::Progress, "tray.tun", source),
        );
        let result = crate::network::tun_windows::toggle_tun(state, enable);
        notifications::tun_result(app, state, source, "tray.tun", result.clone());
        let actual = effective_tun_enabled(state);
        let _ = app.emit("tun://status", actual);
        let _ = app.emit("sysproxy://status", state.sysproxy.status());
        refresh_tray(app);
        result
    }
    #[cfg(target_os = "linux")]
    {
        notifications::publish(
            app,
            notifications::Notice::new(notifications::Kind::Progress, "tray.tun", source),
        );
        let result = crate::network::tun_linux::toggle_tun(state, enable);
        notifications::result(app, source, "tray.tun", result.clone());
        let actual = effective_tun_enabled(state);
        let _ = app.emit("tun://status", actual);
        refresh_tray(app);
        result
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (state, enable);
        let result = Err(tr_msg(
            "当前平台暂不支持 TUN，请使用显式 HTTP/SOCKS 代理",
            "TUN is not yet supported on this platform; use explicit HTTP/SOCKS proxy",
        )
        .into());
        notifications::result(app, source, "tray.tun", result.clone());
        result
    }
}

/// #488 / #499：最近两次系统代理模式故障的分层取证（观察模式，可能为空）。
#[tauri::command]
pub(crate) async fn sysproxy_fault_evidence(
    app: AppHandle,
) -> Result<Option<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        match crate::diagnostics::fault_evidence::load(&state) {
            Some(evidence) => serde_json::to_value(evidence)
                .map(Some)
                .map_err(|e| e.to_string()),
            None => Ok(None),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
