// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use tauri::AppHandle;

const MAX_OVERRIDE_NAME_CHARS: usize = 128;
const MAX_OVERRIDE_CONTENT_BYTES: usize = 1024 * 1024;

fn validate_override_name(name: &str) -> Result<(), String> {
    if name.chars().count() > MAX_OVERRIDE_NAME_CHARS {
        return Err(trf!(
            "覆写名称过长，最多支持 {} 个字符",
            "Override name exceeds {} character limit",
            MAX_OVERRIDE_NAME_CHARS
        ));
    }
    Ok(())
}

fn validate_override_content(content: &str) -> Result<(), String> {
    if content.len() > MAX_OVERRIDE_CONTENT_BYTES {
        return Err(trf!(
            "覆写内容过大，超过 1 MiB 上限",
            "Override content exceeds 1 MiB limit"
        ));
    }
    Ok(())
}

/// 切换覆写启用态。
#[tauri::command]
pub(crate) async fn set_override_enabled(
    app: AppHandle,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_override_enabled_blocking(&app.state::<AppState>(), id, enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_override_enabled_blocking(
    state: &AppState,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    let edit = |data: &mut crossbow_core::StoreSchema| {
        let override_def = data
            .overrides
            .iter_mut()
            .find(|o| o.id == id)
            .ok_or("override not found")?;
        override_def.enabled = enabled;
        Ok(())
    };
    commit_config_edit(state, |data| override_affects_active(data, &id), edit)
}

/// 绑定/解绑覆写到 Profile。
#[tauri::command]
pub(crate) async fn toggle_override_binding(
    app: AppHandle,
    profile_id: String,
    override_id: String,
    enabled: bool,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        toggle_override_binding_blocking(&app.state::<AppState>(), profile_id, override_id, enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn toggle_override_binding_blocking(
    state: &AppState,
    profile_id: String,
    override_id: String,
    enabled: bool,
) -> Result<(), String> {
    let edit = |data: &mut crossbow_core::StoreSchema| {
        let profile = data
            .profiles
            .iter_mut()
            .find(|p| p.id == profile_id)
            .ok_or("profile not found")?;
        if enabled {
            if !profile.override_ids.contains(&override_id) {
                profile.override_ids.push(override_id.clone());
            }
        } else {
            profile.override_ids.retain(|oid| oid != &override_id);
        }
        Ok(())
    };
    // 挂在当前档案上才影响正在运行的配置。
    commit_config_edit(
        state,
        |data| data.active_profile.as_deref() == Some(profile_id.as_str()),
        edit,
    )
}

/// 删除覆写（并从所有 Profile 摘除引用）。
#[tauri::command]
pub(crate) async fn remove_override(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        remove_override_blocking(&app, &app.state::<AppState>(), id)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn remove_override_blocking(app: &AppHandle, state: &AppState, id: String) -> Result<(), String> {
    let edit = |data: &mut crossbow_core::StoreSchema| {
        data.overrides.retain(|o| o.id != id);
        for profile in data.profiles.iter_mut() {
            profile.override_ids.retain(|oid| oid != &id);
        }
        Ok(())
    };
    commit_config_edit(state, |data| override_affects_active(data, &id), edit)?;
    refresh_tray(app);
    Ok(())
}

#[tauri::command]
pub(crate) async fn update_override(
    app: AppHandle,
    id: String,
    content: Option<String>,
    name: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        update_override_blocking(&app.state::<AppState>(), id, content, name)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn update_override_blocking(
    state: &AppState,
    id: String,
    content: Option<String>,
    name: Option<String>,
) -> Result<(), String> {
    if let Some(n) = &name {
        validate_override_name(n)?;
    }
    if let Some(c) = &content {
        validate_override_content(c)?;
    }
    // 只改名字不影响内核。
    let edit = |data: &mut crossbow_core::StoreSchema| {
        let o = data
            .overrides
            .iter_mut()
            .find(|o| o.id == id)
            .ok_or("override not found")?;
        if let Some(c) = &content {
            o.content = c.clone();
        }
        if let Some(n) = &name {
            o.name = n.clone();
        }
        Ok(())
    };
    commit_config_edit(
        state,
        |data| content.is_some() && override_affects_active(data, &id),
        edit,
    )
}

/// 校验通过后应用覆写：复位安全模式，运行中则热重启。
#[tauri::command]
pub(crate) async fn apply_overrides(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || apply_overrides_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())?
}

fn apply_overrides_blocking(state: &AppState) -> Result<(), String> {
    commit_config_change_inner(state, |_| Ok(()), true)
}

/// 更新覆写内容/名称。
/// 校验当前覆写链（渲染一遍，错误记录到对应覆写）。
#[tauri::command]
pub(crate) async fn validate_overrides(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_overrides_blocking(&app.state::<AppState>())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValidationOverrideStamp {
    id: String,
    kind: crossbow_core::OverrideKind,
    enabled: bool,
    content: String,
    last_error: Option<String>,
}

impl ValidationOverrideStamp {
    fn capture(over: &crossbow_core::OverrideDef) -> Self {
        Self {
            id: over.id.clone(),
            kind: over.kind,
            enabled: over.enabled,
            content: over.content.clone(),
            last_error: over.last_error.clone(),
        }
    }

    fn matches_unchanged(&self, current: &crossbow_core::OverrideDef) -> bool {
        current.kind == self.kind
            && current.enabled == self.enabled
            && current.content == self.content
            && current.last_error == self.last_error
    }
}

fn active_profile_content(data: &crossbow_core::StoreSchema) -> Option<String> {
    data.active_profile
        .as_deref()
        .and_then(|id| data.profiles.iter().find(|p| p.id == id))
        .map(|p| p.content.clone())
}

fn validation_inputs_unchanged(
    current: &crossbow_core::StoreSchema,
    active_profile: &Option<String>,
    active_content: &Option<String>,
    before: &[ValidationOverrideStamp],
) -> bool {
    if current.active_profile != *active_profile
        || active_profile_content(current) != *active_content
    {
        return false;
    }
    if current.overrides.len() != before.len() {
        return false;
    }
    before.iter().all(|stamp| {
        current.overrides.iter().any(|existing| {
            existing.id == stamp.id
                && existing.kind == stamp.kind
                && existing.enabled == stamp.enabled
                && existing.content == stamp.content
        })
    })
}

fn validate_overrides_with(
    store_mutex: &std::sync::Mutex<Store>,
    mut run_validation: impl FnMut(&crossbow_core::StoreSchema) -> Vec<(String, String)>,
) -> Result<(), String> {
    const MAX_ATTEMPTS: usize = 3;
    for _ in 0..MAX_ATTEMPTS {
        let snapshot = {
            let store = store_mutex.lock().unwrap_or_else(|e| e.into_inner());
            store.data().clone()
        };
        let active_profile = snapshot.active_profile.clone();
        let active_content = active_profile_content(&snapshot);
        let before: Vec<ValidationOverrideStamp> = snapshot
            .overrides
            .iter()
            .map(ValidationOverrideStamp::capture)
            .collect();

        let failures = run_validation(&snapshot);

        let mut store = store_mutex.lock().unwrap_or_else(|e| e.into_inner());
        if !validation_inputs_unchanged(store.data(), &active_profile, &active_content, &before) {
            continue;
        }
        let current = store.data();
        let mut updates: Vec<(String, Option<String>)> = Vec::new();
        for stamp in &before {
            if !stamp.enabled {
                continue;
            }
            let Some(existing) = current.overrides.iter().find(|o| o.id == stamp.id) else {
                continue;
            };
            if !stamp.matches_unchanged(existing) {
                continue;
            }
            let next_error = failures
                .iter()
                .find(|(id, _)| id == &stamp.id)
                .map(|(_, err)| err.clone());
            if existing.last_error != next_error {
                updates.push((stamp.id.clone(), next_error));
            }
        }
        if !updates.is_empty() {
            store.transaction(|data| {
                for (id, err) in updates {
                    data.set_override_error(&id, err);
                }
                Ok(())
            })?;
        }
        return if failures.is_empty() {
            Ok(())
        } else {
            Err(trf!(
                "{} 个覆写校验失败",
                "{} override(s) failed validation",
                failures.len()
            ))
        };
    }

    Err(tr_msg(
        "校验期间配置已变化，请重试",
        "Configuration changed during validation; please retry",
    )
    .into())
}

fn validate_overrides_blocking(state: &AppState) -> Result<(), String> {
    validate_overrides_with(&state.store, crossbow_core::validate_enabled_overrides)
}

#[tauri::command]
pub(crate) async fn create_override(
    app: AppHandle,
    name: String,
    kind: String,
) -> Result<crossbow_core::OverrideDef, String> {
    tauri::async_runtime::spawn_blocking(move || {
        create_override_blocking(&app, &app.state::<AppState>(), name, kind)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn create_override_blocking(
    app: &AppHandle,
    state: &AppState,
    name: String,
    kind: String,
) -> Result<crossbow_core::OverrideDef, String> {
    validate_override_name(&name)?;
    let kind = match kind.as_str() {
        "script" => crossbow_core::OverrideKind::Script,
        "merge" => crossbow_core::OverrideKind::Merge,
        _ => return Err(format!("unknown kind: {kind}")),
    };
    let def = crossbow_core::OverrideDef {
        id: gen_id(),
        name,
        kind,
        last_error: None,
        enabled: true,
        content: if kind == crossbow_core::OverrideKind::Script {
            "function main(config) {
  // 在此编辑覆写脚本
  return config;
}"
            .into()
        } else {
            "# merge 补丁示例：覆盖端口
# mixed-port: 7897
"
            .into()
        },
    };
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.transaction(|data| {
            data.overrides.push(def.clone());
            Ok(())
        })?;
    }
    refresh_tray(app);
    Ok(def)
}

/// 创建覆写（默认 Script 或 Merge）。
/// 列出全部覆写。
#[tauri::command]
pub(crate) async fn list_overrides(
    app: AppHandle,
) -> Result<Vec<crossbow_core::OverrideDef>, String> {
    tauri::async_runtime::spawn_blocking(move || list_overrides_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())?
}

fn list_overrides_blocking(state: &AppState) -> Result<Vec<crossbow_core::OverrideDef>, String> {
    Ok(state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .overrides
        .clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    fn make_override(
        id: &str,
        enabled: bool,
        content: &str,
        last_error: Option<&str>,
    ) -> crossbow_core::OverrideDef {
        crossbow_core::OverrideDef {
            id: id.into(),
            name: id.into(),
            kind: crossbow_core::OverrideKind::Script,
            enabled,
            content: content.into(),
            last_error: last_error.map(str::to_string),
        }
    }

    fn make_profile(id: &str, content: &str) -> crossbow_core::Profile {
        crossbow_core::Profile {
            id: id.into(),
            name: id.into(),
            kind: crossbow_core::ProfileKind::Local,
            content: content.into(),
            url: None,
            override_ids: vec![],
            update_interval_min: 0,
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        }
    }

    #[test]
    fn validate_overrides_releases_store_lock_during_execution() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store
            .transaction(|data| {
                data.profiles.push(make_profile("p1", "proxies: []"));
                data.active_profile = Some("p1".into());
                data.overrides.push(make_override(
                    "ov1",
                    true,
                    "function main(c){return c;}",
                    None,
                ));
                Ok(())
            })
            .unwrap();
        let store_mutex = Arc::new(Mutex::new(store));

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let store_for_validator = Arc::clone(&store_mutex);
        let validator = std::thread::spawn(move || {
            validate_overrides_with(&store_for_validator, |_snapshot| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                vec![("ov1".into(), "boom".into())]
            })
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Validation is paused mid-flight; store lock must be immediately acquirable.
        let guard = store_mutex
            .try_lock()
            .expect("store lock must not be held during override validation");
        assert_eq!(guard.data().overrides[0].id, "ov1");
        drop(guard);

        release_tx.send(()).unwrap();
        assert!(validator.join().unwrap().is_err());
        assert_eq!(
            store_mutex.lock().unwrap().data().overrides[0]
                .last_error
                .as_deref(),
            Some("boom")
        );
    }

    #[test]
    fn validate_overrides_preserves_concurrent_edits_and_profile_switches() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store
            .transaction(|data| {
                data.profiles.push(make_profile("p1", "proxies: []"));
                data.profiles.push(make_profile("p2", "proxies: []"));
                data.active_profile = Some("p1".into());
                data.overrides
                    .push(make_override("edited", true, "old", None));
                data.overrides
                    .push(make_override("failed", true, "bad", None));
                data.overrides
                    .push(make_override("passed", true, "good", Some("stale")));
                data.overrides
                    .push(make_override("disabled", false, "off", Some("keep")));
                Ok(())
            })
            .unwrap();
        let store_mutex = Mutex::new(store);

        let mut attempts = 0;
        let err = validate_overrides_with(&store_mutex, |snapshot| {
            attempts += 1;
            if attempts == 1 {
                // Simulate concurrent edits while JS validation runs outside the lock.
                store_mutex
                    .lock()
                    .unwrap()
                    .transaction(|data| {
                        data.overrides[0].content = "new".into();
                        Ok(())
                    })
                    .unwrap();
                return vec![
                    ("edited".into(), "old error".into()),
                    ("failed".into(), "new error".into()),
                ];
            }
            assert_eq!(snapshot.overrides[0].content, "new");
            vec![("failed".into(), "new error".into())]
        });
        assert!(err.is_err());
        assert_eq!(attempts, 2);
        {
            let guard = store_mutex.lock().unwrap();
            let overrides = &guard.data().overrides;
            assert_eq!(overrides[0].last_error, None);
            assert_eq!(overrides[1].last_error.as_deref(), Some("new error"));
            assert_eq!(overrides[2].last_error, None);
            assert_eq!(overrides[3].last_error.as_deref(), Some("keep"));
        }

        // Switching active profile during validation must not surface the stale result.
        let mut attempts = 0;
        validate_overrides_with(&store_mutex, |snapshot| {
            attempts += 1;
            if attempts == 1 {
                store_mutex
                    .lock()
                    .unwrap()
                    .transaction(|data| {
                        data.active_profile = Some("p2".into());
                        Ok(())
                    })
                    .unwrap();
                return vec![("failed".into(), "stale-profile-error".into())];
            }
            assert_eq!(snapshot.active_profile.as_deref(), Some("p2"));
            Vec::new()
        })
        .expect("retry against the new profile must succeed");
        assert_eq!(attempts, 2);
        assert_eq!(
            store_mutex.lock().unwrap().data().overrides[1]
                .last_error
                .as_deref(),
            None
        );
    }

    #[test]
    fn override_name_limit_counts_unicode_chars() {
        assert!(validate_override_name(&"a".repeat(MAX_OVERRIDE_NAME_CHARS)).is_ok());
        assert!(validate_override_name(&"中".repeat(MAX_OVERRIDE_NAME_CHARS)).is_ok());
        assert!(validate_override_name(&"a".repeat(MAX_OVERRIDE_NAME_CHARS + 1)).is_err());
        assert!(validate_override_name(&"中".repeat(MAX_OVERRIDE_NAME_CHARS + 1)).is_err());
    }

    #[test]
    fn override_content_limit_enforces_one_mib() {
        assert!(validate_override_content(&"x".repeat(MAX_OVERRIDE_CONTENT_BYTES)).is_ok());
        assert!(validate_override_content(&"x".repeat(MAX_OVERRIDE_CONTENT_BYTES + 1)).is_err());
    }
}
