// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use tauri::{AppHandle, Emitter, State};

#[tauri::command]
pub(crate) async fn active_profile_id(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        active_profile_id_blocking(&app.state::<AppState>())
    })
    .await
    .map_err(|e| e.to_string())
}

fn active_profile_id_blocking(state: &AppState) -> Option<String> {
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .active_profile
        .clone()
}

#[tauri::command]
pub(crate) async fn list_profiles(app: AppHandle) -> Result<Vec<Profile>, String> {
    tauri::async_runtime::spawn_blocking(move || list_profiles_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())
}

fn list_profiles_blocking(state: &AppState) -> Vec<Profile> {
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

/// 删除当前档案并切到下一个。配置事务会把修改作用两次：草稿那次定下切到
/// 哪个配置，内核按它启动；提交那次照此设置。所以事务期间新增或删除的配置
/// 不会改变切换结果，内核运行的与存储记录的始终是同一份。
///
/// 删除方案在两次调用之间变了（不再是「切到下一个」）时置 `plan_changed`。
fn switch_after_removal(
    data: &mut crossbow_core::StoreSchema,
    id: &str,
    switched_to: &std::cell::Cell<Option<String>>,
    plan_changed: &std::cell::Cell<bool>,
) -> Result<(), String> {
    if plan_profile_removal(data, id)? != RemovePlan::SwitchToNext {
        plan_changed.set(true);
        return Err(String::new());
    }
    data.remove_profile(id)?;
    match switched_to.take() {
        Some(next) if data.profile(&next).is_some() => {
            data.active_profile = Some(next);
            Ok(())
        }
        Some(_) => Err(tr_msg(
            "原定切换到的配置已不存在，未删除，请重试",
            "The profile to switch to no longer exists; nothing was deleted, please retry",
        )
        .into()),
        None => {
            switched_to.set(data.active_profile.clone());
            Ok(())
        }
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
            let switched_to = std::cell::Cell::new(None::<String>);
            let plan_changed = std::cell::Cell::new(false);
            let result = commit_config_change(state, |data| {
                switch_after_removal(data, &id, &switched_to, &plan_changed)
            });
            if plan_changed.get() {
                continue;
            }
            result?;
            scheduler::clear_retry(&id);
            refresh_tray(app);
            let next_active = state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data()
                .active_profile
                .clone()
                .unwrap_or_default();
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

/// 切换远程订阅的额外入站信任开关；若为当前激活配置则触发配置事务（失败自动回滚）。
#[tauri::command]
pub(crate) async fn set_profile_trust_inbounds(
    app: AppHandle,
    id: String,
    trust_inbounds: bool,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_profile_trust_inbounds_blocking(&app.state::<AppState>(), id, trust_inbounds)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn mutate_profile_trust_inbounds(
    data: &mut crossbow_core::StoreSchema,
    id: &str,
    trust_inbounds: bool,
) -> Result<(), String> {
    let p = data
        .profiles
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or("profile not found")?;
    if p.kind != ProfileKind::Remote {
        return Err(tr_msg(
            "仅远程订阅支持此选项",
            "Only remote subscriptions support this option",
        )
        .into());
    }
    p.trust_inbounds = trust_inbounds;
    Ok(())
}

fn set_profile_trust_inbounds_blocking(
    state: &AppState,
    id: String,
    trust_inbounds: bool,
) -> Result<(), String> {
    commit_config_edit(
        state,
        |data| data.active_profile.as_deref() == Some(id.as_str()),
        |data| mutate_profile_trust_inbounds(data, &id, trust_inbounds),
    )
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
    // 页头配置名与切换器读的是配置列表：重命名后通知它们重读（#753）。
    let _ = app.emit("profile://updated", id);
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

const MAX_PENDING_IMPORTS: usize = 64;
const PENDING_IMPORT_TTL: std::time::Duration = std::time::Duration::from_secs(300);

struct PendingImportEntry {
    path: PathBuf,
    issued_at: std::time::Instant,
    seq: u64,
}

#[derive(Default)]
pub(crate) struct PendingProfileImports {
    entries: std::collections::HashMap<String, PendingImportEntry>,
    next_seq: u64,
}

impl PendingProfileImports {
    fn purge_expired(&mut self, now: std::time::Instant) {
        self.entries
            .retain(|_, entry| now.duration_since(entry.issued_at) < PENDING_IMPORT_TTL);
    }

    pub(crate) fn issue(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf, IntoIter: ExactSizeIterator>,
    ) -> Result<Vec<String>, String> {
        let paths = paths.into_iter();
        if paths.len() > MAX_PENDING_IMPORTS {
            return Err(trf!(
                "每次最多导入 {} 个配置文件，请分批导入",
                "You can import up to {} profile files at a time; import them in smaller batches",
                MAX_PENDING_IMPORTS
            ));
        }
        let now = std::time::Instant::now();
        self.purge_expired(now);
        let mut tokens = Vec::with_capacity(paths.len());
        for path in paths {
            while self.entries.len() >= MAX_PENDING_IMPORTS {
                if let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| (e.issued_at, e.seq))
                    .map(|(k, _)| k.clone())
                {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            let token = uuid::Uuid::new_v4().to_string();
            self.entries.insert(
                token.clone(),
                PendingImportEntry {
                    path,
                    issued_at: now,
                    seq,
                },
            );
            tokens.push(token);
        }
        Ok(tokens)
    }

    pub(crate) fn take(&mut self, token: &str) -> Option<PathBuf> {
        self.purge_expired(std::time::Instant::now());
        self.entries.remove(token).map(|entry| entry.path)
    }
}

/// 通过系统文件选择器挑选配置文件并签发一次性导入令牌（前端不接触路径）。
#[tauri::command]
pub(crate) async fn pick_profile_files(app: AppHandle) -> Result<Vec<String>, String> {
    let Some(files) = rfd::AsyncFileDialog::new()
        .add_filter("Profile", &["yaml", "yml", "json", "txt", "conf"])
        .pick_files()
        .await
    else {
        return Ok(Vec::new());
    };
    let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path().to_owned()).collect();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let tokens = state
            .pending_profile_imports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .issue(paths);
        tokens
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 消费 Rust 侧签发的一次性令牌并导入对应本地配置文件。
#[tauri::command]
pub(crate) async fn import_profile_token(app: AppHandle, token: String) -> Result<Profile, String> {
    tauri::async_runtime::spawn_blocking(move || {
        import_profile_token_blocking(&app, &app.state::<AppState>(), token)
    })
    .await
    .map_err(|e| e.to_string())?
}

const MAX_PROFILE_FILE_BYTES: usize = crossbow_core::subscription::MAX_SUBSCRIPTION_BYTES;

fn display_file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tr_msg("本地文件", "local file").into())
}

fn read_profile_file(path: &std::path::Path) -> Result<String, String> {
    use crate::platform::fs_perms::{read_bounded_regular_file, BoundedReadError};
    let label = display_file_name(path);
    let bytes =
        read_bounded_regular_file(path, MAX_PROFILE_FILE_BYTES).map_err(|err| match err {
            BoundedReadError::TooLarge => trf!(
                "配置文件过大，超过 8 MiB 上限：{}",
                "Profile file exceeds 8 MiB limit: {}",
                label
            ),
            BoundedReadError::Read => trf!(
                "读取文件失败 {}：请确认目标是普通文件",
                "Failed to read file {}: target must be a readable regular file",
                label
            ),
        })?;
    String::from_utf8(bytes).map_err(|_| {
        trf!(
            "配置文件不是有效的 UTF-8 文本：{}",
            "Profile file is not valid UTF-8 text: {}",
            label
        )
    })
}

fn emit_import_profile_events(app: &AppHandle, state: &AppState, id: &str) {
    let _ = app.emit("profile://updated", id);
    let is_active = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .active_profile
        .as_deref()
        == Some(id);
    if is_active {
        let _ = app.emit("profile://switched", id);
    }
}

fn import_profile_token_blocking(
    app: &AppHandle,
    state: &AppState,
    token: String,
) -> Result<Profile, String> {
    let path = state
        .pending_profile_imports
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(&token)
        .ok_or_else(|| {
            tr_msg(
                "导入令牌无效或已过期，请重新选择或拖入文件",
                "Import token is invalid or expired; please select or drop the file again",
            )
            .to_string()
        })?;
    let label = display_file_name(&path);
    let content = read_profile_file(&path)?;
    let profile = import_content_blocking(state, profile_name_from_path(&label), content)
        .map_err(|e| format!("{label}: {e}"))?;
    refresh_tray(app);
    emit_import_profile_events(app, state, &profile.id);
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
    emit_import_profile_events(app, state, &profile.id);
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
    emit_import_profile_events(app, state, &profile.id);
    Ok(profile)
}

/// Read-only, local inspection. Never returns input, nodes, hosts or credentials.
#[derive(serde::Serialize)]
pub(crate) struct ImportInspection {
    engine: crossbow_core::Engine,
    tested_version: String,
    status: &'static str,
    node_count: usize,
    skipped_node_count: usize,
    protocols: Vec<String>,
    capabilities: Vec<ImportCapability>,
    diagnostics: Vec<crossbow_core::ConfigDiagnostic>,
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
        "mihomo {} / sing-box v{}",
        crate::engine::download::CORE_VERSION,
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
        skipped_node_count: 0,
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
        diagnostics: vec![],
    };
    let input = content.trim();
    if input.len() > MAX_PROFILE_FILE_BYTES {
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
    match validate_import_candidate_report(data, &profile) {
        Ok(rendered) => {
            let skipped = rendered
                .diagnostics
                .iter()
                .filter(|d| d.code == "singbox.proxy_skipped")
                .map(|d| d.count)
                .sum();
            let has_warning = rendered
                .diagnostics
                .iter()
                .any(|d| d.severity == crossbow_core::DiagnosticSeverity::Warning);
            report.skipped_node_count = skipped;
            report.diagnostics = rendered.diagnostics;
            report.status = if has_warning {
                "compatible_with_warnings"
            } else {
                "compatible"
            };
        }
        Err(_) => {
            report.status = "unsupported";
        }
    }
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
    fn mixed_subscription_reports_compatible_with_warnings_without_leaks() {
        let content = r#"
proxies:
  - { name: "KEEP-SS", type: ss, server: keep.secret.test, port: 8388, cipher: aes-128-gcm, password: SECRET_KEEP }
  - { name: "DROP-SNELL", type: snell, server: drop.secret.test, port: 443, psk: SECRET_DROP }
proxy-groups:
  - { name: Main, type: select, proxies: [KEEP-SS, DROP-SNELL] }
rules:
  - MATCH,Main
"#;
        let mut data = crossbow_core::StoreSchema::default();
        data.engine.engine = crossbow_core::Engine::SingBox;
        let report = inspect_import(&data, content, "test baseline".into());
        assert_eq!(report.status, "compatible_with_warnings");
        assert_eq!(report.node_count, 2);
        assert_eq!(report.skipped_node_count, 1);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "singbox.proxy_skipped" && d.subject == "snell"));
        let serialized = serde_json::to_string(&report).unwrap();
        for leak in [
            "DROP-SNELL",
            "KEEP-SS",
            "drop.secret.test",
            "SECRET_DROP",
            "SECRET_KEEP",
        ] {
            assert!(!serialized.contains(leak), "leaked {leak}: {serialized}");
        }
    }

    #[test]
    fn mutate_profile_trust_inbounds_rejects_local_profile() {
        let mut data = crossbow_core::StoreSchema::default();
        data.profiles.push(make_profile(
            "local".into(),
            "Local".into(),
            ProfileKind::Local,
            None,
        ));
        data.profiles.push(make_profile(
            "remote".into(),
            "Remote".into(),
            ProfileKind::Remote,
            Some("https://example.test/sub".into()),
        ));
        assert!(mutate_profile_trust_inbounds(&mut data, "local", true).is_err());
        assert!(mutate_profile_trust_inbounds(&mut data, "missing", true).is_err());
        mutate_profile_trust_inbounds(&mut data, "remote", true).unwrap();
        assert!(data.profile("remote").unwrap().trust_inbounds);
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

#[cfg(test)]
mod removal_switch_tests {
    use super::*;
    use std::cell::Cell;

    fn profile(id: &str) -> Profile {
        make_profile(id.into(), id.into(), ProfileKind::Local, None)
    }

    fn ids(data: &crossbow_core::StoreSchema) -> Vec<&str> {
        data.profiles
            .iter()
            .map(|profile| profile.id.as_str())
            .collect()
    }

    fn removing_active_a() -> crossbow_core::StoreSchema {
        crossbow_core::StoreSchema {
            profiles: ["a", "b", "c"].map(profile).to_vec(),
            active_profile: Some("a".into()),
            ..crossbow_core::StoreSchema::default()
        }
    }

    /// 草稿和存储各前进一次，得到同一个切换结果。
    #[test]
    fn draft_and_commit_switch_to_the_same_profile() {
        let committed = removing_active_a();
        let switched_to = Cell::new(None);
        let plan_changed = Cell::new(false);

        let mut draft = committed.clone();
        switch_after_removal(&mut draft, "a", &switched_to, &plan_changed).unwrap();
        assert_eq!(ids(&draft), ["b", "c"]);
        assert_eq!(draft.active_profile.as_deref(), Some("b"));

        let mut latest = committed.clone();
        switch_after_removal(&mut latest, "a", &switched_to, &plan_changed).unwrap();
        assert_eq!(ids(&latest), ["b", "c"]);
        assert_eq!(latest.active_profile.as_deref(), Some("b"));
        assert!(!plan_changed.get());
    }

    /// 事务期间排在前面的配置变了：提交仍沿用内核按草稿启动的那个配置。
    #[test]
    fn commit_keeps_the_profile_the_core_was_started_with() {
        let mut committed = removing_active_a();
        let switched_to = Cell::new(None);
        let plan_changed = Cell::new(false);
        let mut draft = committed.clone();
        switch_after_removal(&mut draft, "a", &switched_to, &plan_changed).unwrap();

        committed.profiles.insert(0, profile("new"));
        let mut latest = committed.clone();
        switch_after_removal(&mut latest, "a", &switched_to, &plan_changed).unwrap();

        assert_eq!(ids(&latest), ["new", "b", "c"]);
        assert_eq!(latest.active_profile.as_deref(), Some("b"));
    }

    /// 草稿定下的配置在提交前没了：提交失败，由事务回退内核。
    #[test]
    fn commit_refuses_when_the_chosen_profile_is_gone() {
        let mut committed = removing_active_a();
        let switched_to = Cell::new(None);
        let plan_changed = Cell::new(false);
        let mut draft = committed.clone();
        switch_after_removal(&mut draft, "a", &switched_to, &plan_changed).unwrap();

        committed.profiles.retain(|profile| profile.id != "b");
        let mut candidate = committed.clone();
        let error =
            switch_after_removal(&mut candidate, "a", &switched_to, &plan_changed).unwrap_err();
        assert!(error.contains("已不存在"), "{error}");
        assert!(!plan_changed.get());
    }

    /// 删除方案在两次调用之间变了：不删除，告诉调用方重新规划。
    #[test]
    fn a_changed_removal_plan_is_reported_instead_of_applied() {
        let mut committed = removing_active_a();
        let switched_to = Cell::new(None);
        let plan_changed = Cell::new(false);
        let mut draft = committed.clone();
        switch_after_removal(&mut draft, "a", &switched_to, &plan_changed).unwrap();

        committed.active_profile = Some("b".into());
        let mut candidate = committed.clone();
        assert!(switch_after_removal(&mut candidate, "a", &switched_to, &plan_changed).is_err());
        assert!(plan_changed.get());
        assert_eq!(ids(&candidate), ["a", "b", "c"]);
    }

    #[test]
    fn read_profile_file_enforces_regular_utf8_and_size_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("ok.yaml");
        std::fs::write(&ok, b"proxies: []\n").unwrap();
        assert_eq!(read_profile_file(&ok).unwrap(), "proxies: []\n");

        let large = dir.path().join("too-big.yaml");
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&large)
            .unwrap()
            .set_len(MAX_PROFILE_FILE_BYTES as u64 + 1)
            .unwrap();
        let err = read_profile_file(&large).unwrap_err();
        assert!(!err.contains(&dir.path().to_string_lossy().to_string()));
        assert!(err.contains("too-big.yaml"));

        let non_utf8 = dir.path().join("bin.yaml");
        std::fs::write(&non_utf8, [0xff, 0xfe, 0xfd]).unwrap();
        let err = read_profile_file(&non_utf8).unwrap_err();
        assert!(!err.contains(&dir.path().to_string_lossy().to_string()));
        assert!(err.contains("bin.yaml"));

        assert!(read_profile_file(dir.path()).is_err());
    }

    #[test]
    fn pending_profile_imports_are_single_use_expiring_and_bounded() {
        let mut store = PendingProfileImports::default();
        assert!(store.take("/etc/passwd").is_none());

        let tokens = store.issue([PathBuf::from("/secret/dir/a.yaml")]).unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(
            store.take(&tokens[0]),
            Some(PathBuf::from("/secret/dir/a.yaml"))
        );
        assert!(store.take(&tokens[0]).is_none(), "token must be single-use");

        // Expired token is rejected.
        let expired = store.issue([PathBuf::from("/secret/old.yaml")]).unwrap()[0].clone();
        store.entries.get_mut(&expired).unwrap().issued_at =
            std::time::Instant::now() - PENDING_IMPORT_TTL - std::time::Duration::from_secs(1);
        assert!(store.take(&expired).is_none());

        // An oversized request must not issue already-invalid tokens or
        // affect a previously issued token.
        let first = store.issue([PathBuf::from("first.yaml")]).unwrap();
        assert!(store
            .issue((0..MAX_PENDING_IMPORTS + 1).map(|i| PathBuf::from(format!("{i}.yaml"))))
            .is_err());
        assert_eq!(store.entries.len(), 1);
        assert!(store.entries.contains_key(&first[0]));

        // A batch within the limit can evict older entries, never its own.
        let batch = store
            .issue((0..MAX_PENDING_IMPORTS).map(|i| PathBuf::from(format!("{i}.yaml"))))
            .unwrap();
        assert_eq!(store.entries.len(), MAX_PENDING_IMPORTS);
        assert!(store.take(&first[0]).is_none());
        for token in batch {
            assert!(store.take(&token).is_some());
        }
    }

    #[test]
    fn import_profile_content_rejects_oversized_payload() {
        assert!(validate_profile_content_size("proxies: []\n").is_ok());
        let err = validate_profile_content_size(&"a".repeat(MAX_PROFILE_FILE_BYTES + 1))
            .expect_err("oversized pasted content must be rejected");
        assert!(err.contains("8 MiB"), "unexpected error: {err}");
    }
}
