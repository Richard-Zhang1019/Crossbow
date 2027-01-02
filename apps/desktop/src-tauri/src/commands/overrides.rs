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

fn validate_overrides_blocking(state: &AppState) -> Result<(), String> {
    let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    let failures = crossbow_core::validate_enabled_overrides(store.data());
    store.transaction(|data| {
        for (id, err) in &failures {
            data.set_override_error(id, Some(err.clone()));
        }
        // 清除本次校验通过的启用覆写的错误；停用的保留原状
        for o in data.overrides.iter_mut() {
            if o.enabled && !failures.iter().any(|(id, _)| id == &o.id) {
                o.last_error = None;
            }
        }
        Ok(())
    })?;
    if failures.is_empty() {
        Ok(())
    } else {
        Err(trf!(
            "{} 个覆写校验失败",
            "{} override(s) failed validation",
            failures.len()
        ))
    }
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
