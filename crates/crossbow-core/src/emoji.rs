//! 节点旗帜补全：按节点名中的地区关键词补国旗前缀。
//!
//! 机场订阅常自带旗帜（如 `🇭🇰|香港-中转 01`），本地手写配置一般没有。
//! 本模块把两类配置统一：已有旗帜（区域指示符 emoji）的节点跳过，
//! 其余按关键词匹配并前缀 `国旗|`；同时同步改写 proxy-groups、dialer-proxy
//! 与直引节点名的 rules，并在重名时跳过改名以保证配置语义不变。

use std::collections::HashSet;

use serde_yaml::{Mapping, Value};

/// 地区关键词 → 国旗。顺序即优先级，靠前的更具体。
const REGIONS: &[(&str, &[&str], &str)] = &[
    ("香港", &["HK", "Hong Kong", "港"], "🇭🇰"),
    ("台湾", &["TW", "Taiwan", "台"], "🇹🇼"),
    ("日本", &["JP", "Japan", "日"], "🇯🇵"),
    ("韩国", &["KR", "Korea", "韩"], "🇰🇷"),
    ("新加坡", &["SG", "Singapore", "狮城"], "🇸🇬"),
    (
        "美国",
        &["US", "USA", "United States", "洛杉矶", "美"],
        "🇺🇸",
    ),
    ("英国", &["UK", "United Kingdom", "英"], "🇬🇧"),
    ("德国", &["DE", "Germany", "德"], "🇩🇪"),
    ("法国", &["FR", "France", "法"], "🇫🇷"),
    ("加拿大", &["CA", "Canada", "加"], "🇨🇦"),
    ("澳大利亚", &["AU", "Australia", "澳"], "🇦🇺"),
    ("俄罗斯", &["RU", "Russia", "俄"], "🇷🇺"),
    ("印度", &["IN", "India", "印"], "🇮🇳"),
    ("泰国", &["TH", "Thailand", "泰"], "🇹🇭"),
    ("越南", &["VN", "Vietnam", "越"], "🇻🇳"),
    ("菲律宾", &["PH", "Philippines", "菲"], "🇵🇭"),
    ("马来西亚", &["MY", "Malaysia", "马"], "🇲🇾"),
    ("土耳其", &["TR", "Turkey", "土"], "🇹🇷"),
    ("巴西", &["BR", "Brazil", "巴"], "🇧🇷"),
    ("阿根廷", &["AR", "Argentina", "阿"], "🇦🇷"),
    ("荷兰", &["NL", "Netherlands", "荷"], "🇳🇱"),
];

/// 判断字符串是否已含国旗（一对区域指示符 U+1F1E6..U+1F1FF）。
fn has_flag(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    chars.windows(2).any(|w| {
        ('\u{1F1E6}'..='\u{1F1FF}').contains(&w[0]) && ('\u{1F1E6}'..='\u{1F1FF}').contains(&w[1])
    })
}

/// ASCII 关键词按字母词边界匹配，避免 `"Node-01"` 命中 `de`、`"Local"` 命中 `ca` 等误伤。
fn contains_ascii_word(haystack_lower: &str, needle_lower: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    let needle = needle_lower.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack_lower[start..].find(needle_lower) {
        let abs = start + pos;
        let end = abs + needle.len();
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphabetic();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphabetic();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
        while start < bytes.len() && !haystack_lower.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

fn keyword_matches(name: &str, lower: &str, kw: &str) -> bool {
    if kw.is_ascii() {
        contains_ascii_word(lower, &kw.to_ascii_lowercase())
    } else {
        name.contains(kw)
    }
}

/// 匹配节点名的地区旗帜；无匹配返回 None。
/// 第一轮优先匹配完整中文地区名与多字符关键词（ASCII 词边界），
/// 第二轮再回退单字中文简称，避免「新加坡」被「加」误伤。
pub fn flag_for(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    for (cn_name, keywords, flag) in REGIONS {
        if name.contains(cn_name) {
            return Some(flag);
        }
        for kw in *keywords {
            if kw.chars().count() > 1 && keyword_matches(name, &lower, kw) {
                return Some(flag);
            }
        }
    }
    for (_, keywords, flag) in REGIONS {
        for kw in *keywords {
            if kw.chars().count() == 1 && !kw.is_ascii() && name.contains(kw) {
                return Some(flag);
            }
        }
    }
    None
}

/// 单个名字的补全结果。
pub fn enrich_name(name: &str) -> Option<String> {
    if has_flag(name) {
        return None;
    }
    flag_for(name).map(|f| format!("{f}|{name}"))
}

/// 更新 Clash/mihomo 规则行中直引节点名的 target 字段（保留末尾 `no-resolve`/`src` 选项）。
fn rewrite_rule_target(rule: &str, renames: &[(String, String)]) -> Option<String> {
    if rule
        .split(',')
        .next()
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("SUB-RULE"))
    {
        return None;
    }
    let mut head = rule;
    let mut suffix = "";
    while let Some((left, right)) = head.rsplit_once(',') {
        let opt = right.trim();
        if opt.eq_ignore_ascii_case("no-resolve") || opt.eq_ignore_ascii_case("src") {
            let split_at = left.len();
            suffix = &rule[split_at..];
            head = left;
        } else {
            break;
        }
    }
    let (prefix, target) = head.rsplit_once(',')?;
    let trimmed = target.trim();
    let (_, new_name) = renames.iter().find(|(old, _)| old == trimmed)?;
    Some(format!("{prefix},{new_name}{suffix}"))
}

/// 对整个配置做旗帜补全：重命名 proxies 节点并同步 proxy-groups、dialer-proxy 与 rules 引用。
pub fn enrich_flags(config_yaml: &str) -> Result<String, serde_yaml::Error> {
    let mut doc: Value = crate::yaml_util::parse_yaml(config_yaml)?;
    let Some(proxies) = doc.get_mut("proxies") else {
        return serde_yaml::to_string(&doc);
    };
    let Some(proxy_list) = proxies.as_sequence_mut() else {
        return serde_yaml::to_string(&doc);
    };

    let mut used_names: HashSet<String> = proxy_list
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str).map(String::from))
        .collect();

    // 旧名 → 新名（加旗后若与已有节点重名，跳过重命名避免产生重复节点名）
    let mut renames: Vec<(String, String)> = Vec::new();
    for p in proxy_list.iter_mut() {
        let Some(name) = p.get("name").and_then(|v| v.as_str()).map(String::from) else {
            continue;
        };
        if let Some(new) = enrich_name(&name) {
            if used_names.contains(&new) {
                continue;
            }
            used_names.remove(&name);
            used_names.insert(new.clone());
            if let Some(pm) = p.as_mapping_mut() {
                pm.insert(Value::from("name"), Value::from(new.clone()));
            }
            renames.push((name, new));
        }
    }
    if renames.is_empty() {
        return serde_yaml::to_string(&doc);
    }

    let rename_reference = |value: &mut Value| {
        if let Some(name) = value.as_str() {
            if let Some((_, new)) = renames.iter().find(|(old, _)| old == name) {
                *value = Value::from(new.clone());
            }
        }
    };

    // 同步 proxies[*].dialer-proxy
    if let Some(proxy_list) = doc.get_mut("proxies").and_then(Value::as_sequence_mut) {
        for p in proxy_list.iter_mut() {
            if let Some(dialer) = p.get_mut("dialer-proxy") {
                rename_reference(dialer);
            }
        }
    }

    // 同步 proxy-groups 的成员列表和默认节点引用。
    if let Some(groups) = doc
        .get_mut("proxy-groups")
        .and_then(|g| g.as_sequence_mut())
    {
        for g in groups.iter_mut() {
            if let Some(members) = g.get_mut("proxies").and_then(Value::as_sequence_mut) {
                members.iter_mut().for_each(&rename_reference);
            }
            if let Some(default) = g.get_mut("default-selected") {
                rename_reference(default);
            }
        }
    }

    // 同步 rules 中直接引用节点名的规则目标。
    if let Some(rules) = doc.get_mut("rules").and_then(Value::as_sequence_mut) {
        for rule in rules.iter_mut() {
            if let Some(text) = rule.as_str() {
                if let Some(updated) = rewrite_rule_target(text, &renames) {
                    *rule = Value::from(updated);
                }
            }
        }
    }

    // 同步 sub-rules 中直接引用节点名的规则目标。
    if let Some(sub_rules) = doc.get_mut("sub-rules").and_then(Value::as_mapping_mut) {
        for (_, entries) in sub_rules.iter_mut() {
            if let Some(list) = entries.as_sequence_mut() {
                for rule in list.iter_mut() {
                    if let Some(text) = rule.as_str() {
                        if let Some(updated) = rewrite_rule_target(text, &renames) {
                            *rule = Value::from(updated);
                        }
                    }
                }
            }
        }
    }

    serde_yaml::to_string(&doc)
}

/// EngineConfig 的 flag_emoji 字段缺省值。
pub fn default_flag_emoji() -> bool {
    true
}

/// 便于测试/复用的 Mapping 访问。
#[allow(dead_code)]
fn as_mapping(v: &Value) -> Option<&Mapping> {
    v.as_mapping()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_regions() {
        assert_eq!(flag_for("香港-中转 01"), Some("🇭🇰"));
        assert_eq!(flag_for("jp-iepl-02"), Some("🇯🇵"));
        assert_eq!(flag_for("新加坡-01"), Some("🇸🇬"));
        assert_eq!(flag_for("狮城-直连"), Some("🇸🇬"));
        assert_eq!(flag_for("US-01"), Some("🇺🇸"));
        assert_eq!(flag_for("洛杉矶 01"), Some("🇺🇸"));
        assert_eq!(flag_for("剩余流量：1.89 GB"), None);
        assert_eq!(flag_for("套餐到期：长期有效"), None);
    }

    #[test]
    fn avoids_two_letter_substring_false_positives() {
        for name in [
            "Node-01", "Local", "Main", "Online", "Line", "Plus", "Custom", "Auto", "Stream",
            "Direct", "Free",
        ] {
            assert_eq!(flag_for(name), None, "{name} should not match a country");
        }
        assert_eq!(flag_for("DE-01"), Some("🇩🇪"));
        assert_eq!(flag_for("CA01"), Some("🇨🇦"));
        assert_eq!(flag_for("FR_Paris"), Some("🇫🇷"));
    }

    #[test]
    fn skips_existing_flags() {
        assert!(enrich_name("🇭🇰|香港-01").is_none());
        assert_eq!(enrich_name("香港-01").as_deref(), Some("🇭🇰|香港-01"));
    }

    #[test]
    fn enriches_and_rewrites_group_dialer_and_rule_refs_without_duplicates() {
        let cfg = r#"
proxies:
  - name: 香港-01
    type: ss
    server: a
    port: 1
  - name: 🇭🇰|香港-02
    type: ss
    server: a2
    port: 1
  - name: 香港-02
    type: ss
    server: a3
    port: 1
  - name: 美国-01
    type: ss
    server: b
    port: 2
    dialer-proxy: 香港-01
proxy-groups:
  - name: 节点选择
    type: select
    proxies:
      - 香港-01
      - 美国-01
      - DIRECT
rules:
  - DOMAIN,direct-node.example,香港-01
  - IP-CIDR,1.1.1.1/32,美国-01,no-resolve
  - MATCH,DIRECT
"#;
        let out = enrich_flags(cfg).unwrap();
        let v: Value = serde_yaml::from_str(&out).unwrap();
        let proxies = v["proxies"].as_sequence().unwrap();
        assert_eq!(proxies[0]["name"].as_str(), Some("🇭🇰|香港-01"));
        // 已有 🇭🇰|香港-02 时，香港-02 跳过重命名，避免重名冲突
        assert_eq!(proxies[1]["name"].as_str(), Some("🇭🇰|香港-02"));
        assert_eq!(proxies[2]["name"].as_str(), Some("香港-02"));
        assert_eq!(proxies[3]["name"].as_str(), Some("🇺🇸|美国-01"));
        assert_eq!(proxies[3]["dialer-proxy"].as_str(), Some("🇭🇰|香港-01"));
        let members: Vec<&str> = v["proxy-groups"][0]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(members, vec!["🇭🇰|香港-01", "🇺🇸|美国-01", "DIRECT"]);
        let rules: Vec<&str> = v["rules"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            rules,
            vec![
                "DOMAIN,direct-node.example,🇭🇰|香港-01",
                "IP-CIDR,1.1.1.1/32,🇺🇸|美国-01,no-resolve",
                "MATCH,DIRECT",
            ]
        );
    }

    #[test]
    fn config_without_proxies_passes_through() {
        let out = enrich_flags("port: 7890\n").unwrap();
        assert!(out.contains("port: 7890"));
    }

    #[test]
    fn preserves_sub_rule_targets_and_rewrites_sub_rules_entries() {
        let cfg = r#"
proxies:
  - name: 美国-01
    type: ss
    server: b
    port: 2
sub-rules:
  美国-01:
    - DOMAIN,inner.example,美国-01
rules:
  - SUB-RULE,(NETWORK,tcp),美国-01
  - DOMAIN,outer.example,美国-01
  - MATCH,DIRECT
"#;
        let out = enrich_flags(cfg).unwrap();
        let v: Value = serde_yaml::from_str(&out).unwrap();
        let proxies = v["proxies"].as_sequence().unwrap();
        assert_eq!(proxies[0]["name"].as_str(), Some("🇺🇸|美国-01"));
        let sub_rules: Vec<&str> = v["sub-rules"]["美国-01"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(sub_rules, vec!["DOMAIN,inner.example,🇺🇸|美国-01"]);
        let rules: Vec<&str> = v["rules"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            rules,
            vec![
                "SUB-RULE,(NETWORK,tcp),美国-01",
                "DOMAIN,outer.example,🇺🇸|美国-01",
                "MATCH,DIRECT",
            ]
        );
    }
}
