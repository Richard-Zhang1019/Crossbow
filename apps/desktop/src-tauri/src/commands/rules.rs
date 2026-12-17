//! 按进程分流规则的查询与增删改（#570）。
//!
//! 规则变更一律走 `commit_config_change`（验证 + 渲染 + 内核热重载），
//! 与覆写编辑同链路；失效目标（组名消失）由渲染层防御性丢弃。

use serde::Serialize;

// 自动生成自 lib.rs 的 command 分域提取（#423）惯例：use crate::* 引入根模块项。
use crate::*;

use crate::engine::flow::commit_config_change;
use crossbow_core::ProcessRule;

#[derive(Serialize)]
pub(crate) struct ProcessRuleStatus {
    pub rules: Vec<ProcessRule>,
    /// 当前订阅可用的策略目标（DIRECT/REJECT + proxy-groups 名），
    /// 供编辑器下拉选择。
    pub targets: Vec<String>,
}

/// Resolve policy names from the effective configuration, including overrides
/// and native sing-box outbound tags. A stale raw subscription is insufficient.
fn group_targets(state: &crate::AppState) -> Vec<String> {
    let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
    let snapshot = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().clone()
    };
    // 渲染可能执行外部覆写脚本：锁外进行，避免阻塞其他 store 读写。
    let content = crossbow_core::render_config_with(&snapshot, use_overrides)
        .map(|r| r.config)
        .unwrap_or_default();
    let Ok(document) = serde_yaml::from_str::<serde_yaml::Value>(&content) else {
        return Vec::new();
    };
    policy_names(&document)
}

fn policy_names(document: &serde_yaml::Value) -> Vec<String> {
    let mut names = Vec::new();
    for (section, key) in [("proxy-groups", "name"), ("outbounds", "tag")] {
        if let Some(items) = document.get(section).and_then(|v| v.as_sequence()) {
            for item in items {
                if let Some(name) = item.get(key).and_then(|v| v.as_str()) {
                    if !matches!(name, "DIRECT" | "REJECT") && !names.iter().any(|n| n == name) {
                        names.push(name.to_owned());
                    }
                }
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    #[test]
    fn policy_choices_cover_native_singbox_and_mihomo_without_duplicate_builtins() {
        let yaml = serde_yaml::from_str("proxy-groups: [{name: auto}, {name: auto}]\n").unwrap();
        assert_eq!(super::policy_names(&yaml), vec!["auto"]);
        let native = serde_yaml::from_str(
            r#"{"outbounds":[{"tag":"DIRECT"},{"tag":"REJECT"},{"tag":"work"}]}"#,
        )
        .unwrap();
        assert_eq!(super::policy_names(&native), vec!["work"]);
    }
}

#[tauri::command]
pub(crate) async fn process_rules_get(app: AppHandle) -> Result<ProcessRuleStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        process_rules_get_blocking(&app.state::<AppState>())
    })
    .await
    .map_err(|e| e.to_string())
}

fn process_rules_get_blocking(state: &AppState) -> ProcessRuleStatus {
    let mut names = vec!["DIRECT".to_string(), "REJECT".to_string()];
    names.extend(group_targets(state));
    let rules = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .process_rules
        .clone();
    ProcessRuleStatus {
        rules,
        targets: names,
    }
}

/// 新增或更新一条规则：`id` 为空即新增（生成 id），否则更新匹配项。
#[tauri::command]
pub(crate) async fn process_rule_set(
    app: AppHandle,
    id: Option<String>,
    process: String,
    target: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        process_rule_set_blocking(&app.state::<AppState>(), id, process, target)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn process_rule_set_blocking(
    state: &AppState,
    id: Option<String>,
    process: String,
    target: String,
) -> Result<(), String> {
    let process = process.trim().to_string();
    let target = target.trim().to_string();
    if !crossbow_core::process_rules::valid_process_name(&process) {
        return Err("进程名需为 1–128 个字符，不能包含逗号或控制字符".into());
    }
    if target.is_empty() || target.chars().any(|c| c == ',' || c.is_control()) {
        return Err("策略目标不能为空".into());
    }
    let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
    commit_config_change(state, |data| {
        // Validate against the same effective render used by the transaction;
        // the active subscription may have changed while the editor was open.
        if !matches!(target.as_str(), "DIRECT" | "REJECT") {
            let rendered = crossbow_core::render_config_with(data, use_overrides)
                .map_err(|e| e.to_string())?;
            let document: serde_yaml::Value =
                serde_yaml::from_str(&rendered.config).map_err(|e| e.to_string())?;
            let groups = document.get("proxy-groups").and_then(|v| v.as_sequence());
            let outbounds = document.get("outbounds").and_then(|v| v.as_sequence());
            let present = groups
                .into_iter()
                .flatten()
                .any(|g| g.get("name").and_then(|v| v.as_str()) == Some(target.as_str()))
                || outbounds
                    .into_iter()
                    .flatten()
                    .any(|g| g.get("tag").and_then(|v| v.as_str()) == Some(target.as_str()));
            if !present {
                return Err("所选策略目标已失效，请刷新后重新选择".into());
            }
        }
        match id.as_deref().unwrap_or_default() {
            "" => data.process_rules.push(ProcessRule {
                id: gen_id(),
                process: process.clone(),
                target: target.clone(),
            }),
            existing => data
                .process_rules
                .iter_mut()
                .find(|r| r.id == existing)
                .ok_or_else(|| "rule not found".to_string())
                .map(|rule| {
                    rule.process = process.clone();
                    rule.target = target.clone();
                })?,
        }
        Ok(())
    })
}

#[tauri::command]
pub(crate) async fn process_rule_remove(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        process_rule_remove_blocking(&app.state::<AppState>(), id)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn process_rule_remove_blocking(state: &AppState, id: String) -> Result<(), String> {
    commit_config_change(state, |data| {
        let before = data.process_rules.len();
        data.process_rules.retain(|r| r.id != id);
        if data.process_rules.len() == before {
            return Err("rule not found".to_string());
        }
        Ok(())
    })
}

#[derive(Serialize)]
pub(crate) struct UserRuleStatus {
    overlaps: Vec<(usize, usize)>,
    rules: Vec<crossbow_core::user_rules::UserRule>,
    targets: Vec<String>,
}
#[tauri::command]
pub(crate) async fn user_rules_get(app: AppHandle) -> Result<UserRuleStatus, String> {
    tauri::async_runtime::spawn_blocking(move || user_rules_get_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())
}

fn user_rules_get_blocking(state: &AppState) -> UserRuleStatus {
    let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
    let snapshot = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().clone()
    };
    // 覆写渲染在锁外执行；overlaps/rules 都基于同一份快照。
    let targets = crossbow_core::render_config_with(&snapshot, use_overrides)
        .ok()
        .and_then(|r| serde_yaml::from_str::<serde_json::Value>(&r.config).ok())
        .map(|d| crossbow_core::user_rules::targets(&d))
        .unwrap_or_else(|| vec!["DIRECT".into(), "REJECT".into()]);
    UserRuleStatus {
        overlaps: crossbow_core::user_rules::overlaps(&snapshot.user_rules, &targets),
        rules: snapshot.user_rules,
        targets,
    }
}

#[tauri::command]
pub(crate) async fn user_rules_set(
    app: AppHandle,
    expected: Vec<crossbow_core::user_rules::UserRule>,
    rules: Vec<crossbow_core::user_rules::UserRule>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        user_rules_set_blocking(&app.state::<AppState>(), expected, rules)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn user_rules_set_blocking(
    state: &AppState,
    expected: Vec<crossbow_core::user_rules::UserRule>,
    mut rules: Vec<crossbow_core::user_rules::UserRule>,
) -> Result<(), String> {
    crossbow_core::user_rules::validate(&mut rules)?;
    let use_overrides = !state.safe_mode.load(std::sync::atomic::Ordering::Acquire);
    commit_config_change(state, |data| {
        replace_user_rules(data, &expected, rules.clone(), use_overrides)
    })
}

fn replace_user_rules(
    data: &mut crossbow_core::StoreSchema,
    expected: &[crossbow_core::user_rules::UserRule],
    rules: Vec<crossbow_core::user_rules::UserRule>,
    use_overrides: bool,
) -> Result<(), String> {
    if data.user_rules != expected {
        return Err("Rules changed; reload before saving / 规则已变化，请刷新后重试".into());
    }
    let targets = crossbow_core::render_config_with(data, use_overrides)
        .ok()
        .and_then(|r| serde_yaml::from_str::<serde_json::Value>(&r.config).ok())
        .map(|d| crossbow_core::user_rules::targets(&d))
        .unwrap_or_else(|| vec!["DIRECT".into(), "REJECT".into()]);
    for rule in &rules {
        if rule.enabled && !targets.contains(&rule.target) && !data.user_rules.contains(rule) {
            return Err("Policy unavailable / 策略已失效".into());
        }
    }
    data.user_rules = rules;
    Ok(())
}

#[cfg(test)]
mod user_rule_tests {
    #[test]
    fn stale_edit_and_unavailable_policy_preserve_existing_rules() {
        use crossbow_core::user_rules::{Kind, UserRule};
        let mut data = crossbow_core::StoreSchema::default();
        let rule = UserRule {
            id: "one".into(),
            kind: Kind::Domain,
            value: "example.com".into(),
            target: "missing".into(),
            enabled: true,
        };
        assert!(super::replace_user_rules(&mut data, &[], vec![rule.clone()], true).is_err());
        assert!(data.user_rules.is_empty());
        data.user_rules = vec![rule];
        assert!(super::replace_user_rules(&mut data, &[], vec![], true).is_err());
        assert_eq!(data.user_rules.len(), 1);
    }
}
