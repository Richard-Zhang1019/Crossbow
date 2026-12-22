// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use tauri::{AppHandle, Emitter, Manager, State};

/// 切换运行模式（经控制器 PATCH，运行时生效）。
#[tauri::command]
pub(crate) async fn set_core_mode(app: AppHandle, mode: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_core_mode_blocking(&app, &app.state::<AppState>(), mode)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn validate_core_mode(mode: &str) -> Result<(), String> {
    if crate::engine::api::MODES.contains(&mode) {
        return Ok(());
    }
    Err(trf!(
        "不支持的运行模式: {mode}",
        "Unsupported core mode: {mode}"
    ))
}

pub(crate) fn set_core_mode_blocking(
    app: &AppHandle,
    state: &AppState,
    mode: String,
) -> Result<(), String> {
    validate_core_mode(&mode)?;
    if let Some(handle) = state.core().controller() {
        crate::engine::api::Controller::from_handle(&handle).patch_mode(&mode)?;
    }
    *state.mode.lock().unwrap_or_else(|e| e.into_inner()) = mode.clone();
    if mode == "direct" {
        crate::engine::flow::clear_profile_switch_outbound_notice(app);
    }
    let _ = app.emit("core://mode", mode);
    refresh_tray(app);
    Ok(())
}

#[tauri::command]
pub(crate) fn core_mode(state: State<AppState>) -> String {
    state.mode.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
/// 下载安装内核（前端用 invoke 阻塞调用，期间显示进度提示）。
#[tauri::command]
pub(crate) async fn core_install(
    app: AppHandle,
    state: State<'_, AppState>,
    engine: Option<String>,
) -> Result<CoreBinaryInfo, String> {
    let _request = state
        .core_install_op
        .try_lock()
        .map_err(|_| tr_msg("内核正在下载", "Core download is already in progress"))?;
    let mut notice = notifications::Notice::new(
        notifications::Kind::Progress,
        "core.install",
        "core-download",
    );
    notice.description = "preparing".into();
    notifications::publish(&app, notice);
    let handle = app.clone();
    let downloaded_engine = if engine.as_deref() == Some("singbox") {
        crossbow_core::Engine::SingBox
    } else {
        crossbow_core::Engine::Mihomo
    };
    let result = tauri::async_runtime::spawn_blocking(move || core_install_inner(handle, engine))
        .await
        .map_err(|e| e.to_string())
        .and_then(|result| result);
    if let Err(error) = &result {
        let mut notice = notifications::Notice::new(
            notifications::Kind::Error,
            "core.installFailed",
            "core-download",
        );
        notice.details = error.clone();
        notice.actions = vec![notifications::Action::Settings];
        notifications::publish(&app, notice);
    } else {
        let selected_engine = state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .engine
            .engine;
        let mut notice = notifications::Notice::new(
            notifications::Kind::Success,
            "core.installReady",
            "core-download",
        );
        if selected_engine == downloaded_engine
            && !matches!(state.core().status(), CoreStatus::Running)
        {
            notice.actions = vec![notifications::Action::ContinueSetup];
        }
        notifications::publish(&app, notice);
    }
    result
}
/// 按引擎查询内核安装状态。
#[tauri::command]
pub(crate) async fn core_binary_info_for(
    app: AppHandle,
    engine: String,
) -> Result<CoreBinaryInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_binary_info_for_blocking(&app.state::<AppState>(), engine)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn core_binary_info_for_blocking(
    state: &AppState,
    engine: String,
) -> Result<CoreBinaryInfo, String> {
    let resolved = crate::engine::download::resolve_core_for(&state.data_dir, Some(&engine));
    let path = resolved
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let source = match &resolved {
        None => "missing",
        Some(p) if p.starts_with(&state.data_dir) => "data",
        Some(_) => "builtin",
    };
    let version = resolved
        .as_ref()
        .and_then(core_version_of)
        .unwrap_or_default();
    Ok(CoreBinaryInfo {
        path,
        source: source.into(),
        version,
    })
}

#[tauri::command]
pub(crate) fn core_status(state: State<AppState>) -> CoreStatus {
    state.core().status()
}
#[tauri::command]
pub(crate) async fn core_stop(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || core_stop_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())?
}

fn core_stop_blocking(state: &AppState) -> Result<(), String> {
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    if state.core().stop() {
        crate::engine::flow::clear_profile_switch_outbound_notice(&state.app);
        Ok(())
    } else {
        Err(tr_msg(
            "内核未退出，请重试停止",
            "Core did not exit; retry stopping",
        )
        .into())
    }
}

#[tauri::command]
pub(crate) async fn core_restart(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let _request = state
        .core_restart_op
        .try_lock()
        .map_err(|_| tr_msg("内核正在重启", "Core restart is already in progress"))?;
    notifications::publish(
        &app,
        notifications::Notice::new(
            notifications::Kind::Progress,
            "core.restarting",
            "core-restart",
        ),
    );
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
        state.exit.ensure_open()?;
        if !state.core().stop() {
            return Err(tr_msg(
                "旧内核未退出，已中止重启",
                "Previous core did not exit; restart aborted",
            )
            .into());
        }
        start_core_locked(&state).and_then(|()| wait_core_running(&state))
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|result| result);
    let code = if result.is_ok() {
        "core.restarted"
    } else {
        "core.restartFailed"
    };
    notifications::result(&app, "core-restart", code, result.clone());
    result
}
#[tauri::command]
pub(crate) async fn core_start(
    app: AppHandle,
) -> Result<(), crate::engine::manager::CoreStartError> {
    tauri::async_runtime::spawn_blocking(move || core_start_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())?
}

fn core_start_blocking(state: &AppState) -> Result<(), crate::engine::manager::CoreStartError> {
    start_core_checked(state).and_then(|()| wait_core_running(state).map_err(Into::into))
}

/// 只读预检：与 `set_engine` 同一套兼容性校验（#664）。
/// 在 `spawn_blocking` 中基于存储快照校验，不写存储、不发通知、不触碰内核，也不阻塞 UI 线程。
#[tauri::command]
pub(crate) async fn engine_preflight(app: AppHandle, engine: String) -> Result<(), String> {
    let target = engine_target(&engine)?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let data = state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .clone();
        let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::SeqCst);
        preflight_engine(&data, target, use_overrides)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn engine_target(engine: &str) -> Result<crossbow_core::Engine, String> {
    match engine {
        "mihomo" => Ok(crossbow_core::Engine::Mihomo),
        "singbox" => Ok(crossbow_core::Engine::SingBox),
        _ => Err(format!("unknown engine: {engine}")),
    }
}

fn validate_engine_selection(
    data: &crossbow_core::StoreSchema,
    target: crossbow_core::Engine,
    use_overrides: bool,
) -> Result<(), String> {
    crossbow_core::dns_settings::validate_for_engine(&data.dns, target)?;
    if data.active_profile.is_some() {
        let mut candidate = data.clone();
        candidate.engine.engine = target;
        crossbow_core::render_config_with(&candidate, use_overrides)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn preflight_engine(
    data: &crossbow_core::StoreSchema,
    target: crossbow_core::Engine,
    use_overrides: bool,
) -> Result<(), String> {
    validate_engine_selection(data, target, use_overrides)
}

/// 切换内核引擎（mihomo / singbox）。运行中则热重启；切换目标未安装则报错。
#[tauri::command]
pub(crate) async fn set_engine(app: AppHandle, engine: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_engine_blocking(&app, &app.state::<AppState>(), engine)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_engine_blocking(app: &AppHandle, state: &AppState, engine: String) -> Result<(), String> {
    let target = engine_target(&engine)?;
    let need_bin = match target {
        crossbow_core::Engine::SingBox => "sing-box",
        crossbow_core::Engine::Mihomo => "mihomo",
    };
    if !crate::engine::download::resolve_core_for(&state.data_dir, Some(&engine)).is_some() {
        return Err(trf!(
            "内核 {need_bin} 未安装，请先在设置页下载",
            "Core {need_bin} is not installed; download it in Settings first"
        ));
    }
    // 新引擎写进存储的时机在内核确认就绪之后。失败会退回旧引擎并拉起旧核。
    commit_config_change(state, |data| {
        select_engine(
            data,
            target,
            !state.safe_mode.load(std::sync::atomic::Ordering::SeqCst),
        )
    })?;
    state.core().log_decision(&format!(
        "set_engine: -> {engine} status={:?}",
        state.core().status()
    ));
    refresh_tray(app);
    // 通知侧栏 footer 等跟随引擎的 UI 重新取标识
    let _ = app.emit("engine://changed", engine.clone());
    Ok(())
}

// Validate before persisting even when no core is running. A failed selection
// must preserve the previous engine so the next launch can still use it.
fn select_engine(
    data: &mut crossbow_core::StoreSchema,
    target: crossbow_core::Engine,
    use_overrides: bool,
) -> Result<(), String> {
    validate_engine_selection(data, target, use_overrides)?;
    data.engine.engine = target;
    Ok(())
}

#[cfg(test)]
mod engine_selection_tests {
    use super::*;

    #[test]
    fn native_singbox_rejects_mihomo_selection_before_engine_changes() {
        let mut data = crossbow_core::StoreSchema::default();
        data.engine.engine = crossbow_core::Engine::SingBox;
        data.active_profile = Some("native".into());
        data.profiles.push(crossbow_core::Profile {
            id: "native".into(),
            name: "native".into(),
            kind: crossbow_core::ProfileKind::Local,
            url: None,
            content: r#"{"outbounds":[{"type":"direct","tag":"direct"}]}"#.into(),
            update_interval_min: 0,
            override_ids: vec![],
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        });
        let before = serde_json::to_value(&data).unwrap();
        let error = select_engine(&mut data, crossbow_core::Engine::Mihomo, true).unwrap_err();
        assert!(error.contains("mihomo"));
        assert_eq!(serde_json::to_value(&data).unwrap(), before);
        select_engine(&mut data, crossbow_core::Engine::SingBox, true).unwrap();
    }
    #[test]
    fn preflight_reports_incompatibility_without_touching_the_store() {
        let mut data = crossbow_core::StoreSchema {
            active_profile: Some("clash".into()),
            ..Default::default()
        };
        data.profiles.push(crossbow_core::Profile {
            id: "clash".into(),
            name: "clash".into(),
            kind: crossbow_core::ProfileKind::Local,
            url: None,
            content: "dns: {nameserver: [10.0.0.1]}
proxies: []
"
            .into(),
            update_interval_min: 0,
            override_ids: Vec::new(),
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        });
        let before = serde_json::to_value(&data).unwrap();
        let error = preflight_engine(&data, crossbow_core::Engine::SingBox, true).unwrap_err();
        assert!(error.contains("dns"), "{error}");
        assert_eq!(serde_json::to_value(&data).unwrap(), before);
        assert!(preflight_engine(&data, crossbow_core::Engine::Mihomo, true).is_ok());
    }

    #[test]
    fn preflight_reports_custom_dns_settings_incompatibility_without_mutating_store() {
        let mut data = crossbow_core::StoreSchema::default();
        data.dns.mode = crossbow_core::dns_settings::DnsMode::Custom;
        data.dns.proxy_nameservers = vec!["https://dns.google/dns-query".into()];
        data.dns.direct_nameservers = vec!["223.5.5.5".into()];
        data.dns.bootstrap_nameservers = vec!["119.29.29.29".into()];
        let before = serde_json::to_value(&data).unwrap();
        let error = preflight_engine(&data, crossbow_core::Engine::SingBox, true).unwrap_err();
        assert!(error.contains("sing-box"), "{error}");
        assert_eq!(serde_json::to_value(&data).unwrap(), before);
        assert!(preflight_engine(&data, crossbow_core::Engine::Mihomo, true).is_ok());
    }

    #[test]
    fn incompatible_dns_rejects_selection_before_engine_changes() {
        let mut data = crossbow_core::StoreSchema {
            active_profile: Some("clash".into()),
            ..Default::default()
        };
        data.profiles.push(crossbow_core::Profile {
            id: "clash".into(),
            name: "clash".into(),
            kind: crossbow_core::ProfileKind::Local,
            url: None,
            content: "dns: {nameserver: [10.0.0.1]}\nproxies: []\n".into(),
            update_interval_min: 0,
            override_ids: Vec::new(),
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        });
        let before = serde_json::to_value(&data).unwrap();
        let error = select_engine(&mut data, crossbow_core::Engine::SingBox, true).unwrap_err();
        assert!(error.contains("dns"));
        assert!(!error.contains("10.0.0.1"));
        assert_eq!(serde_json::to_value(&data).unwrap(), before);
    }

    #[test]
    fn engine_switch_cannot_silently_discard_bootstrap_dns_without_a_profile() {
        let mut data = crossbow_core::StoreSchema {
            dns: crossbow_core::dns_settings::DnsSettings {
                mode: crossbow_core::dns_settings::DnsMode::Custom,
                proxy_nameservers: vec!["1.1.1.1".into()],
                direct_nameservers: vec!["8.8.8.8".into()],
                bootstrap_nameservers: vec!["9.9.9.9".into()],
            },
            ..Default::default()
        };
        assert!(select_engine(&mut data, crossbow_core::Engine::SingBox, true).is_err());
        assert_eq!(data.engine.engine, crossbow_core::Engine::Mihomo);
    }

    #[test]
    fn engine_can_be_selected_before_importing_a_profile() {
        let mut data = crossbow_core::StoreSchema::default();
        select_engine(&mut data, crossbow_core::Engine::SingBox, true).unwrap();
        assert_eq!(data.engine.engine, crossbow_core::Engine::SingBox);
    }

    #[test]
    fn core_mode_validation_rejects_arbitrary_modes() {
        for valid in ["direct", "rule", "global"] {
            assert!(validate_core_mode(valid).is_ok(), "{valid} must succeed");
        }
        for invalid in ["", "RULE", "tun", "invalid-mode", "rule\n"] {
            assert!(
                validate_core_mode(invalid).is_err(),
                "{invalid:?} must be rejected"
            );
        }
    }
}
