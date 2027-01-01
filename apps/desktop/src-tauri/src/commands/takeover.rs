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
    // Pre-generate any needed random password ONCE before commit_config_change,
    // because StagedConfig re-runs the edit closure for both staging and commit.
    let generated_password = if enabled {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let needs_pwd = store.data().engine.lan_auth_enabled
            && store.data().engine.lan_auth_password.is_empty();
        drop(store);
        if needs_pwd {
            Some(crossbow_core::model::generate_lan_password()?)
        } else {
            None
        }
    } else {
        None
    };
    commit_config_change(state, |data| {
        data.engine.allow_lan = enabled;
        if enabled {
            if data.engine.lan_auth_username.trim().is_empty() {
                data.engine.lan_auth_username =
                    crossbow_core::model::DEFAULT_LAN_AUTH_USERNAME.to_string();
            }
            if data.engine.lan_auth_enabled && data.engine.lan_auth_password.is_empty() {
                if let Some(pwd) = &generated_password {
                    data.engine.lan_auth_password = pwd.clone();
                }
            }
        }
        Ok(())
    })?;
    Ok(())
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct LanSecurityPatch {
    pub(crate) auth_enabled: Option<bool>,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<String>,
    pub(crate) regenerate_password: Option<bool>,
    pub(crate) allowed_ips: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
struct PreparedLanSecurity {
    auth_enabled: bool,
    username: String,
    password: String,
    allowed_ips: Option<Vec<String>>,
}

fn prepare_lan_security_patch(
    current: &crossbow_core::EngineConfig,
    patch: LanSecurityPatch,
) -> Result<PreparedLanSecurity, String> {
    let auth_enabled = patch.auth_enabled.unwrap_or(current.lan_auth_enabled);
    let username = match patch.username {
        Some(value) => value.trim().to_string(),
        None if current.lan_auth_username.trim().is_empty() => {
            crossbow_core::model::DEFAULT_LAN_AUTH_USERNAME.to_string()
        }
        None => current.lan_auth_username.clone(),
    };
    let mut password = if patch.regenerate_password.unwrap_or(false) {
        crossbow_core::model::generate_lan_password()?
    } else {
        patch
            .password
            .unwrap_or_else(|| current.lan_auth_password.clone())
    };
    if auth_enabled && password.is_empty() {
        password = crossbow_core::model::generate_lan_password()?;
    }
    if auth_enabled || !password.is_empty() {
        crossbow_core::model::validate_lan_credentials(&username, &password)?;
    }
    let allowed_ips = patch
        .allowed_ips
        .map(|entries| crossbow_core::model::normalize_lan_allowed_ips(&entries))
        .transpose()?;
    Ok(PreparedLanSecurity {
        auth_enabled,
        username,
        password,
        allowed_ips,
    })
}

fn apply_prepared_lan_security(
    data: &mut crossbow_core::StoreSchema,
    prepared: &PreparedLanSecurity,
) {
    data.engine.lan_auth_enabled = prepared.auth_enabled;
    data.engine.lan_auth_username = prepared.username.clone();
    data.engine.lan_auth_password = prepared.password.clone();
    if let Some(allowed) = &prepared.allowed_ips {
        data.engine.lan_allowed_ips = allowed.clone();
    }
}

#[tauri::command]
pub(crate) async fn set_lan_security(
    app: AppHandle,
    patch: LanSecurityPatch,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_lan_security_blocking(&app.state::<AppState>(), patch)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_lan_security_blocking(state: &AppState, patch: LanSecurityPatch) -> Result<(), String> {
    let prepared = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        prepare_lan_security_patch(&store.data().engine, patch)?
    };
    commit_config_change(state, |data| {
        apply_prepared_lan_security(data, &prepared);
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
        // 就绪状态只针对当前引擎；撤销针对这个账号的所有授权副本。
        let ready = crate::network::tun::authorized_copy_exists(&state.data_dir, need);
        TunStatus {
            enabled,
            ready,
            can_revoke: crate::network::tun::has_authorization_files(&state.data_dir),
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

/// 撤销 macOS TUN 授权并清理系统级与遗留用户目录 setuid 副本（#983）。
#[tauri::command]
pub(crate) async fn revoke_tun_authorization(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        #[cfg(target_os = "macos")]
        {
            let result = crate::network::tun::revoke_authorization(&state);
            let actual = effective_tun_enabled(&state);
            let _ = app.emit("tun://status", actual);
            refresh_tray(&app);
            notifications::result(&app, "tun-revoke", "tray.tun", result.clone());
            result
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = state;
            Err("TUN authorization revocation is only used on macOS".into())
        }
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

#[cfg(test)]
mod lan_security_tests {
    use super::*;

    #[test]
    fn lan_security_patch_validates_regenerates_and_rolls_back_on_save_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.data_mut().engine.allow_lan = true;
        let pwd = crossbow_core::model::generate_lan_password().unwrap();
        store.data_mut().engine.lan_auth_password = pwd.clone();
        store.save().unwrap();

        // Invalid CIDR is rejected before mutating the store.
        assert!(prepare_lan_security_patch(
            &store.data().engine,
            LanSecurityPatch {
                auth_enabled: None,
                username: None,
                password: None,
                regenerate_password: None,
                allowed_ips: Some(vec!["not-a-cidr".into()]),
            },
        )
        .is_err());

        // Invalid credentials are rejected when auth is enabled.
        assert!(prepare_lan_security_patch(
            &store.data().engine,
            LanSecurityPatch {
                auth_enabled: Some(true),
                username: Some("bad:user".into()),
                password: None,
                regenerate_password: None,
                allowed_ips: None,
            },
        )
        .is_err());

        // Regenerating password produces a new valid secret; save failure keeps old state.
        let prepared = prepare_lan_security_patch(
            &store.data().engine,
            LanSecurityPatch {
                auth_enabled: Some(true),
                username: None,
                password: None,
                regenerate_password: Some(true),
                allowed_ips: Some(vec!["192.168.10.0/24".into()]),
            },
        )
        .unwrap();
        assert_ne!(prepared.password, pwd);
        assert_eq!(
            prepared.allowed_ips.as_deref(),
            Some(&["192.168.10.0/24".to_string()][..])
        );

        let _inject =
            crossbow_core::secure_write::inject_path_at(&dir.path().join("store.json"), 2);
        assert!(store
            .transaction(|data| {
                apply_prepared_lan_security(data, &prepared);
                Ok(())
            })
            .is_err());
        assert_eq!(store.data().engine.lan_auth_password, pwd);
        assert!(store.data().engine.lan_allowed_ips.is_empty());
        assert_eq!(
            Store::open(dir.path())
                .unwrap()
                .data()
                .engine
                .lan_auth_password,
            pwd
        );
    }
}
