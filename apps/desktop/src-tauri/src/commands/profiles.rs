// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use tauri::{AppHandle, Emitter, State};

#[tauri::command]
pub(crate) fn active_profile_id(state: State<AppState>) -> Option<String> {
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .active_profile
        .clone()
}
#[tauri::command]
pub(crate) fn list_profiles(state: State<AppState>) -> Vec<Profile> {
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .profiles
        .clone()
}
#[derive(Debug, PartialEq, Eq)]
enum RemovePlan {
    Inactive,
    SwitchToNext,
    StopAndClear,
}

fn plan_profile_removal(data: &crossbow_core::StoreSchema, id: &str) -> Result<RemovePlan, String> {
    if !data.profiles.iter().any(|p| p.id == id) {
        return Err(format!("profile {id} not found"));
    }
    if data.active_profile.as_deref() != Some(id) {
        return Ok(RemovePlan::Inactive);
    }
    if data.profiles.len() > 1 {
        Ok(RemovePlan::SwitchToNext)
    } else {
        Ok(RemovePlan::StopAndClear)
    }
}

#[tauri::command]
pub(crate) async fn remove_profile(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        remove_profile_blocking(&app, &app.state::<AppState>(), id)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn remove_profile_blocking(app: &AppHandle, state: &AppState, id: String) -> Result<(), String> {
    loop {
        let needs_switch = {
            let _op = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
            state.exit.ensure_open()?;
            let plan = {
                let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                plan_profile_removal(store.data(), &id)?
            };
            match plan {
                RemovePlan::Inactive => {
                    {
                        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                        store.transaction(|data| data.remove_profile(&id))?;
                    }
                    drop(_op);
                    scheduler::clear_retry(&id);
                    refresh_tray(app);
                    return Ok(());
                }
                RemovePlan::StopAndClear => {
                    let _transition = state.begin_config_transition();
                    let was_running = matches!(
                        state.core().status(),
                        CoreStatus::Running | CoreStatus::Starting
                    );
                    if was_running && !state.core().stop() {
                        return Err(tr_msg(
                            "旧内核未退出，已中止删除当前配置",
                            "Previous core did not exit; profile removal aborted",
                        )
                        .into());
                    }
                    let persist = {
                        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                        store.transaction(|data| data.remove_profile(&id))
                    };
                    if let Err(error) = persist {
                        if was_running {
                            let restart_ok = start_core_locked(state)
                                .and_then(|()| wait_core_running(state))
                                .is_ok();
                            if !restart_ok {
                                let _ = recover_config_network(state);
                                let _ = app.emit("sysproxy://status", state.sysproxy.status());
                            }
                            let _ = app.emit("core://status", state.core().status());
                            refresh_tray(app);
                        }
                        return Err(error);
                    }
                    let recovery = if was_running || state.sysproxy.status().enabled {
                        let res = recover_config_network(state);
                        let _ = app.emit("sysproxy://status", state.sysproxy.status());
                        res
                    } else {
                        Ok(())
                    };
                    drop(_transition);
                    drop(_op);
                    scheduler::clear_retry(&id);
                    refresh_tray(app);
                    let _ = app.emit("profile://switched", "");
                    if let Err(error) = recovery {
                        return Err(trf!(
                            "配置已删除，但网络代理恢复失败：{error}",
                            "Profile removed, but restoring network proxy failed: {error}"
                        ));
                    }
                    return Ok(());
                }
                RemovePlan::SwitchToNext => true,
            }
        };
        if needs_switch {
            let mut next_active = String::new();
            let mut plan_changed = false;
            let result = commit_config_change(state, |data| {
                if plan_profile_removal(data, &id)? != RemovePlan::SwitchToNext {
                    plan_changed = true;
                    return Err(String::new());
                }
                data.remove_profile(&id)?;
                next_active = data.active_profile.clone().unwrap_or_default();
                Ok(())
            });
            if plan_changed {
                continue;
            }
            result?;
            scheduler::clear_retry(&id);
            refresh_tray(app);
            let _ = app.emit("profile://switched", next_active.as_str());
            return Ok(());
        }
    }
}

#[tauri::command]
pub(crate) async fn set_active_profile(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_active_profile_blocking(&app, &app.state::<AppState>(), id)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn set_active_profile_blocking(
    app: &AppHandle,
    state: &AppState,
    id: String,
) -> Result<(), String> {
    commit_config_change(state, |data| data.set_active_profile(&id))?;
    refresh_tray(app);
    // 托盘/前端切换共用此命令：发事件让前端各处（页头配置名、概览卡片等）
    // 同步刷新——切换器自己的 DOM 事件只有页面内组件收得到（#357）。
    let _ = app.emit("profile://switched", id.as_str());
    Ok(())
}

/// 设置订阅自动更新间隔（分钟，0 = 关闭）。
#[tauri::command]
pub(crate) async fn set_profile_interval(
    app: AppHandle,
    id: String,
    interval_min: u32,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_profile_interval_blocking(&app.state::<AppState>(), id, interval_min)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_profile_interval_blocking(
    state: &AppState,
    id: String,
    interval_min: u32,
) -> Result<(), String> {
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    store.transaction(|data| {
        let p = data
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("profile not found")?;
        p.update_interval_min = interval_min;
        Ok(())
    })?;
    scheduler::clear_retry(&id);
    Ok(())
}

/// 重命名 Profile。
#[tauri::command]
pub(crate) async fn rename_profile(app: AppHandle, id: String, name: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        rename_profile_blocking(&app, &app.state::<AppState>(), id, name)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn rename_profile_blocking(
    app: &AppHandle,
    state: &AppState,
    id: String,
    name: String,
) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(tr_msg("名称不能为空", "Name cannot be empty").into());
    }
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.transaction(|data| {
            let p = data
                .profiles
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or("profile not found")?;
            p.name = name.to_string();
            Ok(())
        })?;
    }
    refresh_tray(app);
    Ok(())
}

/// 刷新订阅并落库；正在运行则热重启应用新配置。
#[tauri::command]
pub(crate) async fn update_profile(app: AppHandle, id: String) -> Result<Profile, String> {
    tauri::async_runtime::spawn_blocking(move || {
        update_profile_blocking(&app, &app.state::<AppState>(), id)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn update_profile_blocking(
    app: &AppHandle,
    state: &AppState,
    id: String,
) -> Result<Profile, String> {
    let profile = refresh_profile_blocking(state, &id)?;
    scheduler::clear_retry(&id);
    notifications::resolve(app, &format!("profile-auto-update-{id}"));
    refresh_tray(app);
    Ok(profile)
}

/// 导入本地配置文件（文件选择器与拖拽导入共用）。
#[tauri::command]
pub(crate) async fn import_profile_file(app: AppHandle, path: String) -> Result<Profile, String> {
    tauri::async_runtime::spawn_blocking(move || {
        import_profile_file_blocking(&app, &app.state::<AppState>(), path)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn import_profile_file_blocking(
    app: &AppHandle,
    state: &AppState,
    path: String,
) -> Result<Profile, String> {
    let content = std::fs::read_to_string(&path).map_err(|e| {
        trf!(
            "读取文件失败 {path}: {e}",
            "Failed to read file {path}: {e}"
        )
    })?;
    let profile = import_content_blocking(state, profile_name_from_path(&path), content)
        .map_err(|e| format!("{path}: {e}"))?;
    refresh_tray(app);
    Ok(profile)
}

/// 导入本地/粘贴的配置内容。
#[tauri::command]
pub(crate) async fn import_profile_content(
    app: AppHandle,
    name: String,
    content: String,
) -> Result<Profile, String> {
    tauri::async_runtime::spawn_blocking(move || {
        import_profile_content_blocking(&app, &app.state::<AppState>(), name, content)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn import_profile_content_blocking(
    app: &AppHandle,
    state: &AppState,
    name: String,
    content: String,
) -> Result<Profile, String> {
    let profile = import_content_blocking(state, name, content)?;
    refresh_tray(app);
    Ok(profile)
}

/// 导入 URL 订阅：拉取 → 校验 → 落库。
#[tauri::command]
pub(crate) async fn import_profile_url(
    app: AppHandle,
    url: String,
    name: Option<String>,
) -> Result<Profile, String> {
    tauri::async_runtime::spawn_blocking(move || {
        import_profile_url_blocking(&app, &app.state::<AppState>(), url, name)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn import_profile_url_blocking(
    app: &AppHandle,
    state: &AppState,
    url: String,
    name: Option<String>,
) -> Result<Profile, String> {
    let profile = import_url_blocking(state, &url, name.as_deref())?;
    refresh_tray(app);
    Ok(profile)
}

/// Read-only, local inspection. Never returns input, nodes, hosts or credentials.
#[derive(serde::Serialize)]
pub(crate) struct ImportInspection {
    engine: crossbow_core::Engine,
    tested_version: String,
    status: &'static str,
    node_count: usize,
    protocols: Vec<String>,
    capabilities: Vec<ImportCapability>,
}
#[derive(serde::Serialize)]
pub(crate) struct ImportCapability {
    protocol: &'static str,
    mihomo: &'static str,
    singbox: &'static str,
}
#[tauri::command]
pub(crate) async fn inspect_profile_import(
    state: State<'_, AppState>,
    content: String,
) -> Result<ImportInspection, String> {
    let data = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .clone();
    let version = format!(
        "mihomo v1.19.32 / sing-box v{}",
        crossbow_core::singbox_convert::SINGBOX_VERSION
    );
    tauri::async_runtime::spawn_blocking(move || inspect_import(&data, &content, version))
        .await
        .map_err(|_| tr_msg("导入检查任务失败", "Import inspection task failed").to_string())
}
fn inspect_import(
    data: &crossbow_core::StoreSchema,
    content: &str,
    version: String,
) -> ImportInspection {
    let mut report = ImportInspection {
        engine: data.engine.engine,
        tested_version: version,
        status: "empty",
        node_count: 0,
        protocols: vec![],
        capabilities: vec![
            ImportCapability {
                protocol: "hy2",
                mihomo: "subset",
                singbox: "limited",
            },
            ImportCapability {
                protocol: "tuic",
                mihomo: "subset",
                singbox: "subset",
            },
            ImportCapability {
                protocol: "reality",
                mihomo: "subset",
                singbox: "unsupported",
            },
        ],
    };
    let input = content.trim();
    if input.len() > 8 * 1024 * 1024 {
        report.status = "invalid";
        return report;
    }
    if input.is_empty() {
        return report;
    }
    if input.lines().count() == 1 && (input.starts_with("https://") || input.starts_with("http://"))
    {
        report.status = "remote";
        return report;
    }
    let Ok(normalized) = crossbow_core::subscription::normalize_profile_content(input) else {
        report.status = "invalid";
        return report;
    };
    let document: serde_json::Value = serde_yaml::from_str(&normalized).unwrap_or_default();
    if let Some(nodes) = document
        .get("proxies")
        .or_else(|| document.get("outbounds"))
        .and_then(serde_json::Value::as_array)
    {
        report.node_count = nodes.len();
        for node in nodes {
            let protocol = node
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("other");
            let protocol = match protocol {
                "hysteria2" => "hy2",
                "vless" if node.get("reality-opts").is_some() => "reality",
                "ss" | "vmess" | "trojan" | "vless" | "tuic" => protocol,
                _ => "other",
            };
            if !report.protocols.iter().any(|p| p == protocol) {
                report.protocols.push(protocol.into());
            }
        }
    }
    let mut profile = make_profile(
        gen_id(),
        "Compatibility preview".into(),
        ProfileKind::Local,
        None,
    );
    profile.content = normalized;
    report.status = if validate_import_candidate(data, &profile).is_ok() {
        "compatible"
    } else {
        "unsupported"
    };
    report
}

#[cfg(test)]
mod import_inspection_tests {
    use super::*;
    #[test]
    fn capability_rows_agree_with_actual_conversion_and_do_not_return_secrets() {
        for (uri, protocol, singbox) in [
            ("hy2://PRIVATE_AUTH@node.test:443", "hy2", true),
            ("hy2://PRIVATE_AUTH@node.test:443?obfs=salamander&obfs-password=PRIVATE_OBFS", "hy2", false),
            ("tuic://00000000-0000-4000-8000-000000000001:PRIVATE_AUTH@node.test:443", "tuic", true),
            ("tuic://00000000-0000-4000-8000-000000000001:PRIVATE_AUTH@node.test:443?sni=node.test&congestion_control=bbr&udp_relay_mode=native&alpn=h3", "tuic", true),
            ("vless://00000000-0000-4000-8000-000000000001@node.test:443?security=reality&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "reality", false),
        ] {
            for engine in [crossbow_core::Engine::Mihomo,crossbow_core::Engine::SingBox] {
                let mut data=crossbow_core::StoreSchema::default();data.engine.engine=engine;
                let report=inspect_import(&data,uri,"test baseline".into());
                assert_eq!(report.status,if engine==crossbow_core::Engine::Mihomo||singbox {"compatible"}else{"unsupported"});
                assert_eq!(report.node_count,1);assert_eq!(report.protocols,[protocol]);
                let serialized=serde_json::to_string(&report).unwrap();
                for secret in ["PRIVATE_AUTH","PRIVATE_OBFS","node.test","hy2://"] {assert!(!serialized.contains(secret));}
            }
        }
    }
    #[test]
    fn native_singbox_format_is_not_reported_compatible_with_mihomo() {
        let content = r#"{"outbounds":[{"type":"trojan","tag":"private-node","server":"node.test","server_port":443,"password":"PRIVATE_AUTH","tls":{"enabled":true}}]}"#;
        let mut data = crossbow_core::StoreSchema::default();
        assert_eq!(
            inspect_import(&data, content, String::new()).status,
            "unsupported"
        );
        data.engine.engine = crossbow_core::Engine::SingBox;
        let report = inspect_import(&data, content, String::new());
        assert_eq!(report.status, "compatible");
        assert!(!serde_json::to_string(&report)
            .unwrap()
            .contains("PRIVATE_AUTH"));
    }
    #[test]
    fn malformed_mixed_and_remote_inputs_are_inspection_only() {
        let data = crossbow_core::StoreSchema::default();
        assert_eq!(
            inspect_import(&data, "https://subscription.test/token", String::new()).status,
            "remote"
        );
        assert_eq!(
            inspect_import(&data, "hy2://secret@host:443\nbad", String::new()).status,
            "invalid"
        );
        assert_eq!(
            inspect_import(&data, "https://host\nhy2://secret@host", String::new()).status,
            "invalid"
        );
        assert_eq!(inspect_import(&data, "", String::new()).status, "empty");
    }

    #[test]
    fn plan_profile_removal_distinguishes_inactive_fallback_and_last() {
        let mut data = crossbow_core::StoreSchema::default();
        assert!(plan_profile_removal(&data, "missing").is_err());

        let first = make_profile("p1".into(), "One".into(), ProfileKind::Local, None);
        let second = make_profile("p2".into(), "Two".into(), ProfileKind::Local, None);
        data.profiles = vec![first];
        data.active_profile = Some("p1".into());
        assert_eq!(
            plan_profile_removal(&data, "p1").unwrap(),
            RemovePlan::StopAndClear
        );

        data.profiles.push(second);
        assert_eq!(
            plan_profile_removal(&data, "p1").unwrap(),
            RemovePlan::SwitchToNext
        );
        assert_eq!(
            plan_profile_removal(&data, "p2").unwrap(),
            RemovePlan::Inactive
        );
    }
}
