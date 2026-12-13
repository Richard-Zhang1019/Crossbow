// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use std::{collections::BTreeSet, net::IpAddr};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(serde::Serialize)]
pub(crate) struct LanAddress {
    interface: String,
    address: String,
}

#[tauri::command]
pub(crate) fn lan_addresses() -> Result<Vec<LanAddress>, String> {
    let interfaces = if_addrs::get_if_addrs().map_err(|error| error.to_string())?;
    Ok(interfaces
        .into_iter()
        .filter(if_addrs::Interface::is_oper_up)
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(address)
                if !address.is_unspecified()
                    && !address.is_loopback()
                    && !address.is_link_local()
                    && !address.is_multicast()
                    && !address.is_broadcast() =>
            {
                Some((interface.name, address))
            }
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|(interface, address)| LanAddress {
            interface,
            address: address.to_string(),
        })
        .collect())
}

#[tauri::command]
pub(crate) async fn autostart_set(app: AppHandle, enable: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || autostart_set_blocking(&app, enable))
        .await
        .map_err(|e| e.to_string())?
}

const AUTOSTART_ARG_MIGRATED_MARKER: &str = "autostart-arg-migrated";

pub(crate) fn autostart_arg_migrated(data_dir: &std::path::Path) -> bool {
    data_dir.join(AUTOSTART_ARG_MIGRATED_MARKER).exists()
}

pub(crate) fn mark_autostart_arg_migrated(data_dir: &std::path::Path) {
    if let Err(error) = crate::platform::fs_perms::write_private(
        &data_dir.join(AUTOSTART_ARG_MIGRATED_MARKER),
        b"1",
    ) {
        eprintln!("[crossbow] write autostart migration marker: {error}");
    }
}

pub(crate) fn refresh_autostart_if_enabled(
    is_enabled: impl FnOnce() -> Result<bool, String>,
    enable: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    let registered =
        is_enabled().map_err(|error| format!("failed to query autostart registration: {error}"))?;
    if registered {
        enable().map_err(|error| format!("failed to refresh autostart registration: {error}"))?;
    }
    Ok(registered)
}

fn autostart_set_blocking(app: &AppHandle, enable: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _autostart = state.autostart_op.lock().unwrap_or_else(|e| e.into_inner());
    let mgr = app.autolaunch();
    if enable {
        mgr.enable().map_err(|e| e.to_string())?;
        mark_autostart_arg_migrated(&state.data_dir);
        Ok(())
    } else {
        mgr.disable().map_err(|e| e.to_string())
    }
}

#[tauri::command]
pub(crate) async fn autostart_status(app: AppHandle) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || autostart_status_blocking(&app))
        .await
        .map_err(|e| e.to_string())?
}

fn autostart_status_blocking(app: &AppHandle) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let _autostart = state.autostart_op.lock().unwrap_or_else(|e| e.into_inner());
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) async fn set_lang(app: AppHandle, lang: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_lang_blocking(&app, &app.state::<AppState>(), lang)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_lang_blocking(app: &AppHandle, state: &AppState, lang: String) -> Result<(), String> {
    if !["zh", "en"].contains(&lang.as_str()) {
        return Err(format!("invalid lang: {lang}"));
    }
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.transaction(|data| {
            data.ui.lang = lang.clone();
            Ok(())
        })?;
    }
    crossbow_core::i18n::set_lang(&lang);
    let _ = app.emit("ui://lang", lang);
    refresh_tray(app);
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_lightweight_close(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_lightweight_close_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_lightweight_close_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    store.transaction(|data| {
        data.ui.lightweight_close = enabled;
        Ok(())
    })?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_auto_start_core(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_auto_start_core_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_auto_start_core_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    persist_auto_start_core(&mut store, enabled)
}

fn persist_auto_start_core(store: &mut Store, enabled: bool) -> Result<(), String> {
    if store.data().ui.auto_start_core == enabled {
        return Ok(());
    }
    store.transaction(|data| {
        data.ui.auto_start_core = enabled;
        Ok(())
    })
}

#[tauri::command]
pub(crate) async fn set_auto_enable_sysproxy(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_auto_enable_sysproxy_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_auto_enable_sysproxy_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    persist_auto_enable_sysproxy_checked(&mut store, enabled, platform::capabilities().system_proxy)
}

/// 平台不支持系统代理时拒绝「开启」，但允许关闭，便于清理旧配置。
fn persist_auto_enable_sysproxy_checked(
    store: &mut Store,
    enabled: bool,
    system_proxy_supported: bool,
) -> Result<(), String> {
    if enabled && !system_proxy_supported {
        return Err(tr_msg(
            "当前平台仅支持显式 HTTP/SOCKS 代理，尚未支持系统代理接管",
            "Only explicit HTTP/SOCKS proxy is supported on this platform; system proxy takeover is unavailable",
        )
        .into());
    }
    persist_auto_enable_sysproxy(store, enabled)
}

fn persist_auto_enable_sysproxy(store: &mut Store, enabled: bool) -> Result<(), String> {
    if store.data().ui.auto_enable_sysproxy == enabled {
        return Ok(());
    }
    store.transaction(|data| {
        data.ui.auto_enable_sysproxy = enabled;
        Ok(())
    })
}

#[tauri::command]
pub(crate) async fn set_silent_start(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || set_silent_start_blocking(&app, enabled))
        .await
        .map_err(|e| e.to_string())?
}

fn set_silent_start_blocking(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let autolaunch = app.autolaunch();
    set_silent_start_with(
        &state.autostart_op,
        &state.store,
        &state.data_dir,
        enabled,
        || autolaunch.is_enabled().map_err(|e| e.to_string()),
        || autolaunch.enable().map_err(|e| e.to_string()),
    )
}

fn set_silent_start_with(
    autostart_op: &std::sync::Mutex<()>,
    store_mutex: &std::sync::Mutex<Store>,
    data_dir: &std::path::Path,
    enabled: bool,
    is_enabled: impl FnOnce() -> Result<bool, String>,
    enable: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    // 静默启动依赖系统自启注册项带 --autostart（#793）：旧版本注册的
    // 启动项没有该参数。开启静默启动时先查询并幂等重注册，任一步失败
    // 直接返回错误且不落盘，避免「设置显示已开启、开机却仍弹出主窗口」。
    let _autostart = autostart_op.lock().unwrap_or_else(|e| e.into_inner());
    if enabled {
        refresh_autostart_if_enabled(is_enabled, enable)?;
        mark_autostart_arg_migrated(data_dir);
    }
    let mut store = store_mutex.lock().unwrap_or_else(|e| e.into_inner());
    persist_silent_start(&mut store, enabled)
}

fn persist_silent_start(store: &mut Store, enabled: bool) -> Result<(), String> {
    if store.data().ui.silent_start == enabled {
        return Ok(());
    }
    store.transaction(|data| {
        data.ui.silent_start = enabled;
        Ok(())
    })
}

#[tauri::command]
pub(crate) async fn set_deep_link_import_confirm(
    app: AppHandle,
    enabled: bool,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_deep_link_import_confirm_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_deep_link_import_confirm_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    let mut store = state.store.lock().map_err(|e| e.to_string())?;
    persist_deep_link_import_confirm(&mut store, enabled)
}

fn persist_deep_link_import_confirm(store: &mut Store, enabled: bool) -> Result<(), String> {
    if store.data().ui.deep_link_import_confirm == enabled {
        return Ok(());
    }
    store.transaction(|data| {
        data.ui.deep_link_import_confirm = enabled;
        Ok(())
    })
}

#[tauri::command]
pub(crate) async fn set_theme(app: AppHandle, theme: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_theme_blocking(&app, &app.state::<AppState>(), theme)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_theme_blocking(app: &AppHandle, state: &AppState, theme: String) -> Result<(), String> {
    if !["system", "light", "dark"].contains(&theme.as_str()) {
        return Err(format!("invalid theme: {theme}"));
    }
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.transaction(|data| {
            data.ui.theme = theme.clone();
            Ok(())
        })?;
    }
    // 窗口外观只能在主线程上设置，而这里运行在阻塞线程池上。
    if let Some(win) = app.get_webview_window("main") {
        let appearance = theme.clone();
        let _ = app.run_on_main_thread(move || apply_window_appearance(&win, &appearance));
    }
    let _ = app.emit("ui://theme", theme);
    Ok(())
}

#[tauri::command]
pub(crate) async fn get_engine_config(app: AppHandle) -> Result<EngineView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        get_engine_config_blocking(&app.state::<AppState>())
    })
    .await
    .map_err(|e| e.to_string())
}

fn get_engine_config_blocking(state: &AppState) -> EngineView {
    let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    let need = match store.data().engine.engine {
        crossbow_core::Engine::SingBox => "sing-box",
        crossbow_core::Engine::Mihomo => "mihomo",
    };
    let core_installed = crate::engine::download::resolve_core_for(&state.data_dir, Some(need))
        .map(|p| crate::engine::download::is_core_bin(&p, need))
        .unwrap_or(false);
    EngineView {
        engine: format!("{:?}", store.data().engine.engine).to_lowercase(),
        mixed_port: store.data().engine.mixed_port,
        allow_lan: store.data().engine.allow_lan,
        flag_emoji: store.data().engine.flag_emoji,
        unified_delay: store.data().engine.unified_delay,
        linux_wireguard_coexist: store.data().engine.linux_wireguard_coexist,
        proxy_bypass: store.data().engine.proxy_bypass.clone(),
        core_installed,
    }
}

#[tauri::command]
pub(crate) fn get_ui_settings(state: State<AppState>) -> UiSettings {
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .ui
        .clone()
}
#[tauri::command]
pub(crate) fn platform_capabilities() -> platform::Capabilities {
    platform::capabilities()
}
#[tauri::command]
pub(crate) async fn set_flag_emoji(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_flag_emoji_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_flag_emoji_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    store.transaction(|data| {
        data.engine.flag_emoji = enabled;
        Ok(())
    })?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_unified_delay(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_unified_delay_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_unified_delay_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    let op = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let (current, engine) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        (
            store.data().engine.unified_delay,
            store.data().engine.engine,
        )
    };
    if current == enabled {
        return Ok(());
    }
    if engine == crossbow_core::Engine::Mihomo {
        commit_config_change_locked(
            state,
            &op,
            |data| {
                data.engine.unified_delay = enabled;
                Ok(())
            },
            false,
        )
    } else {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        persist_unified_delay(&mut store, enabled)
    }
}

fn persist_unified_delay(store: &mut Store, enabled: bool) -> Result<(), String> {
    if store.data().engine.unified_delay == enabled {
        return Ok(());
    }
    store.transaction(|data| {
        data.engine.unified_delay = enabled;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_deep_link_opt_out_preserves_confirmation() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();
        let _inject =
            crossbow_core::secure_write::inject_path_at(&directory.path().join("store.json"), 2);
        assert!(persist_deep_link_import_confirm(&mut store, false).is_err());
        assert!(store.data().ui.deep_link_import_confirm);
        assert!(
            Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .deep_link_import_confirm
        );
    }

    #[test]
    fn failed_auto_start_core_save_preserves_previous_setting() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();
        let _inject =
            crossbow_core::secure_write::inject_path_at(&directory.path().join("store.json"), 2);

        assert!(persist_auto_start_core(&mut store, true).is_err());
        assert!(!store.data().ui.auto_start_core);
        assert!(
            !Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .auto_start_core
        );
    }

    #[test]
    fn auto_enable_sysproxy_rejected_on_unsupported_platform_and_disable_still_saves() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();

        // 平台不支持系统代理：开启被拒且不落盘。
        assert!(persist_auto_enable_sysproxy_checked(&mut store, true, false).is_err());
        assert!(!store.data().ui.auto_enable_sysproxy);
        assert!(
            !Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .auto_enable_sysproxy
        );

        // 已保存的旧配置仍可关闭（关闭不需要平台能力）。
        persist_auto_enable_sysproxy_checked(&mut store, true, true).unwrap();
        assert!(store.data().ui.auto_enable_sysproxy);
        persist_auto_enable_sysproxy_checked(&mut store, false, false).unwrap();
        assert!(!store.data().ui.auto_enable_sysproxy);
        assert!(
            !Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .auto_enable_sysproxy
        );
    }

    #[test]
    fn failed_auto_enable_sysproxy_save_preserves_previous_setting() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();
        let _inject =
            crossbow_core::secure_write::inject_path_at(&directory.path().join("store.json"), 2);

        assert!(persist_auto_enable_sysproxy(&mut store, true).is_err());
        assert!(!store.data().ui.auto_enable_sysproxy);
        assert!(
            !Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .auto_enable_sysproxy
        );
    }

    #[test]
    fn failed_silent_start_save_preserves_previous_setting() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();
        let _inject =
            crossbow_core::secure_write::inject_path_at(&directory.path().join("store.json"), 2);

        assert!(persist_silent_start(&mut store, true).is_err());
        assert!(!store.data().ui.silent_start);
        assert!(
            !Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .silent_start
        );
    }

    #[test]
    fn silent_start_refresh_propagates_query_error_without_enabling_or_persisting() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();
        let store_mutex = std::sync::Mutex::new(store);
        let autostart_op = std::sync::Mutex::new(());
        let mut enabled_called = false;

        let err = set_silent_start_with(
            &autostart_op,
            &store_mutex,
            directory.path(),
            true,
            || Err("registry unavailable".into()),
            || {
                enabled_called = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(err.contains("query autostart registration"));
        assert!(!enabled_called);
        assert!(!autostart_arg_migrated(directory.path()));
        assert!(!store_mutex.lock().unwrap().data().ui.silent_start);
        assert!(
            !Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .silent_start
        );
    }

    #[test]
    fn silent_start_refresh_propagates_enable_error_when_autostart_enabled() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();
        let store_mutex = std::sync::Mutex::new(store);
        let autostart_op = std::sync::Mutex::new(());

        let err = set_silent_start_with(
            &autostart_op,
            &store_mutex,
            directory.path(),
            true,
            || Ok(true),
            || Err("permission denied".into()),
        )
        .unwrap_err();
        assert!(err.contains("refresh autostart registration"));
        assert!(!autostart_arg_migrated(directory.path()));
        assert!(!store_mutex.lock().unwrap().data().ui.silent_start);
        assert!(
            !Store::open(directory.path())
                .unwrap()
                .data()
                .ui
                .silent_start
        );
    }

    #[test]
    fn silent_start_refresh_skips_enable_when_autostart_disabled() {
        let mut enabled_called = false;
        let registered = refresh_autostart_if_enabled(
            || Ok(false),
            || {
                enabled_called = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(!registered);
        assert!(!enabled_called);
    }

    #[test]
    fn silent_start_refresh_re_registers_when_autostart_enabled() {
        let mut enabled_called = false;
        let registered = refresh_autostart_if_enabled(
            || Ok(true),
            || {
                enabled_called = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(registered);
        assert!(enabled_called);
    }

    #[test]
    fn autostart_arg_migration_marker_roundtrip() {
        let directory = tempfile::tempdir().unwrap();
        assert!(!autostart_arg_migrated(directory.path()));
        mark_autostart_arg_migrated(directory.path());
        assert!(autostart_arg_migrated(directory.path()));
    }

    #[test]
    fn failed_unified_delay_save_preserves_previous_setting() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        store.save().unwrap();
        let _inject =
            crossbow_core::secure_write::inject_path_at(&directory.path().join("store.json"), 2);

        assert!(persist_unified_delay(&mut store, false).is_err());
        assert!(store.data().engine.unified_delay);
        assert!(
            Store::open(directory.path())
                .unwrap()
                .data()
                .engine
                .unified_delay
        );
    }
}

/// #598：读取 DNS 设置。
#[tauri::command]
pub(crate) fn get_dns_settings(state: State<'_, AppState>) -> DnsSettings {
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .dns
        .clone()
}

/// Validate, apply and persist once, so rollback owns the previous DNS snapshot.
#[tauri::command]
pub(crate) async fn set_dns_settings(app: AppHandle, settings: DnsSettings) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_dns_settings_blocking(&app.state::<AppState>(), settings)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_dns_settings_blocking(state: &AppState, settings: DnsSettings) -> Result<(), String> {
    commit_config_change_inner(
        state,
        |data| {
            let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::SeqCst);
            stage_dns_settings(data, settings.clone(), use_overrides)
        },
        false,
    )
}

fn stage_dns_settings(
    data: &mut crossbow_core::StoreSchema,
    settings: DnsSettings,
    use_overrides: bool,
) -> Result<(), String> {
    crossbow_core::dns_settings::validate_for_engine(&settings, data.engine.engine)?;
    let mut candidate = data.clone();
    candidate.dns = settings;
    // PersistOnly transitions also need preflight: invalid settings must not
    // break the next launch. No active profile is a valid initial setup state.
    if candidate.active_profile.is_some() {
        crossbow_core::render_config_with(&candidate, use_overrides)
            .map_err(|error| error.to_string())?;
    }
    data.dns = candidate.dns;
    Ok(())
}

#[cfg(test)]
mod dns_tests {
    use super::*;
    use crossbow_core::dns_settings::DnsMode;

    #[test]
    fn dns_preflight_rejects_native_json_without_mutating_saved_state() {
        let mut data = crossbow_core::StoreSchema::default();
        data.engine.engine = crossbow_core::Engine::SingBox;
        data.active_profile = Some("native".into());
        data.profiles.push(crossbow_core::Profile {
            id: "native".into(),
            name: "native".into(),
            kind: crossbow_core::ProfileKind::Local,
            url: None,
            content: r#"{"outbounds":[{"type":"direct","tag":"DIRECT"}]}"#.into(),
            update_interval_min: 0,
            override_ids: vec![],
            last_updated: None,
            traffic: None,
            last_update: None,
        });
        let before = serde_json::to_value(&data).unwrap();
        let settings = DnsSettings {
            mode: DnsMode::Custom,
            proxy_nameservers: vec!["1.1.1.1".into()],
            direct_nameservers: vec!["8.8.8.8".into()],
            bootstrap_nameservers: vec![],
        };
        assert!(stage_dns_settings(&mut data, settings, true).is_err());
        assert_eq!(serde_json::to_value(&data).unwrap(), before);
    }

    #[test]
    fn unsupported_dns_is_rejected_even_before_importing_a_profile() {
        let mut data = crossbow_core::StoreSchema::default();
        data.engine.engine = crossbow_core::Engine::SingBox;
        let before = data.dns.clone();
        let invalid = DnsSettings {
            mode: DnsMode::Custom,
            proxy_nameservers: vec!["1.1.1.1".into()],
            direct_nameservers: vec!["8.8.8.8".into()],
            bootstrap_nameservers: vec!["9.9.9.9".into()],
        };
        assert!(stage_dns_settings(&mut data, invalid, true).is_err());
        assert_eq!(data.dns, before);
    }
}
