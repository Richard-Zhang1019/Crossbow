//! 覆写补丁：YAML 顶层 merge 与 JS 脚本，按 OverrideKind 分派。
//!
//! 语义：补丁中的顶层键覆盖基础配置；`rules`/`proxy-groups` 等列表键支持
//! `+key` 前缀表示「前置插入」。

use serde_yaml::Value;

use crate::i18n::tr;
use crate::model::OverrideKind;

/// 按覆写类型执行单个覆写。
pub fn run_override_kind(
    kind: OverrideKind,
    content: &str,
    base_yaml: &str,
) -> Result<String, String> {
    run_override_before(
        kind,
        content,
        base_yaml,
        std::time::Instant::now() + crate::script_override::WORKER_TIMEOUT,
    )
}

pub(crate) fn run_override_before(
    kind: OverrideKind,
    content: &str,
    base_yaml: &str,
    deadline: std::time::Instant,
) -> Result<String, String> {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        return Err(crate::script_override::ScriptError::Timeout.to_string());
    }
    match kind {
        OverrideKind::Merge => {
            let patch: Value = crate::yaml_util::parse_yaml(content).map_err(|e| e.to_string())?;
            if !matches!(patch, Value::Null | Value::Mapping(_)) {
                return Err(tr(
                    "merge 覆写顶层必须是 YAML 键值映射",
                    "Top level of a merge override must be a YAML mapping",
                )
                .into());
            }
            apply_merge_value(base_yaml, &patch).map_err(|e| e.to_string())
        }
        // #592：脚本经独立工作进程执行（墙钟 5s 强制 kill + Boa 预算），
        // 校验/启动/编辑共用此入口，坏脚本不拖住配置操作
        OverrideKind::Script => {
            crate::script_override::run_script_with_timeout(content, base_yaml, remaining)
                .map_err(|e| e.to_string())
        }
    }
}

/// 应用一个 merge 补丁，返回合并后的 YAML 字符串。
pub fn apply_merge(base_yaml: &str, patch_yaml: &str) -> Result<String, serde_yaml::Error> {
    let patch: Value = crate::yaml_util::parse_yaml(patch_yaml)?;
    apply_merge_value(base_yaml, &patch)
}

fn apply_merge_value(base_yaml: &str, patch: &Value) -> Result<String, serde_yaml::Error> {
    let mut base: Value = crate::yaml_util::parse_yaml(base_yaml)?;
    if matches!(patch, Value::Null) {
        return serde_yaml::to_string(&base);
    }
    merge_into(&mut base, patch);
    serde_yaml::to_string(&base)
}

/// 应用覆写链（按序）。
pub fn apply_chain(base_yaml: &str, patches: &[String]) -> Result<String, serde_yaml::Error> {
    let mut cur = base_yaml.to_string();
    for p in patches {
        cur = apply_merge(&cur, p)?;
    }
    Ok(cur)
}

fn merge_into(base: &mut Value, patch: &Value) {
    match patch {
        Value::Mapping(map) => {
            if !matches!(base, Value::Mapping(_)) {
                *base = Value::Mapping(Default::default());
            }
            if let Value::Mapping(bmap) = base {
                for (k, v) in map {
                    let key_str = k.as_str().unwrap_or_default();
                    if let Some(list_key) = key_str.strip_prefix('+') {
                        // `+rules`：补丁列表前置插入到基础列表前。
                        let real = Value::String(list_key.to_string());
                        let prepend = to_list(v);
                        let existing = bmap.get(&real).map(to_list).unwrap_or_default();
                        let mut merged = prepend;
                        merged.extend(existing);
                        bmap.insert(real, Value::Sequence(merged));
                    } else if v.is_mapping() {
                        let child = bmap
                            .entry(k.clone())
                            .or_insert(Value::Mapping(Default::default()));
                        merge_into(child, v);
                    } else {
                        bmap.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        _ => *base = patch.clone(),
    }
}

fn to_list(v: &Value) -> Vec<Value> {
    match v {
        Value::Sequence(s) => s.clone(),
        Value::Null => Vec::new(),
        other => vec![other.clone()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_top_level_scalar() {
        let out = apply_merge("port: 7890\nmode: rule\n", "port: 7897\n").unwrap();
        assert!(out.contains("port: 7897"));
        assert!(out.contains("mode: rule"));
    }

    #[test]
    fn plus_key_prepends_rules() {
        let base = "rules:\n  - MATCH,DIRECT\n";
        let patch = "+rules:\n  - DOMAIN,ads.example.com,REJECT\n";
        let out = apply_merge(base, patch).unwrap();
        let ads_pos = out.find("ads.example.com").unwrap();
        let match_pos = out.find("MATCH,DIRECT").unwrap();
        assert!(ads_pos < match_pos, "prepended rule should come first");
    }

    #[test]
    fn chain_applies_in_order() {
        let out = apply_chain("port: 1\n", &["port: 2\n".into(), "port: 3\n".into()]).unwrap();
        assert!(out.contains("port: 3"));
    }

    #[test]
    fn empty_and_comment_only_patch_preserves_base() {
        let base = "port: 7890\nmode: rule\n";
        for patch in [
            "",
            "   \n",
            "# merge 补丁示例：覆盖端口\n# mixed-port: 7897\n",
        ] {
            let out = apply_merge(base, patch).unwrap();
            assert!(out.contains("port: 7890"), "patch `{patch}` wiped base");
            assert!(out.contains("mode: rule"), "patch `{patch}` wiped base");
        }
    }

    #[test]
    fn non_mapping_merge_override_is_rejected() {
        for bad in ["just-a-string", "- a\n- b\n"] {
            let err = run_override_kind(OverrideKind::Merge, bad, "port: 7890\n").unwrap_err();
            assert!(err.contains("映射"), "unexpected error for `{bad}`: {err}");
        }
        let via_script_entry = crate::script_override::run_override(
            OverrideKind::Merge,
            "just-a-string",
            "port: 7890\n",
        )
        .unwrap_err();
        assert!(via_script_entry.contains("映射"));
    }
}
