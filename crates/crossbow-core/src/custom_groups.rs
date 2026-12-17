//! Persisted group intent for one profile's inline concrete proxies. No downloads.
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Select,
    UrlTest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Membership {
    Explicit,
    Filter,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub profile_id: String,
    pub name: String,
    pub kind: Kind,
    pub membership: Membership,
    pub members: Vec<String>,
    pub filter: String,
    pub url: String,
    pub interval: u32,
    pub tolerance: u16,
}
#[derive(Debug, Clone, Serialize)]
pub struct Resolution {
    pub members: Vec<String>,
    pub missing: Vec<String>,
    pub error: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InjectWarning {
    pub group_id: String,
    pub group_name: String,
    pub missing: Vec<String>,
    pub skipped: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectReport {
    pub config: String,
    pub injected_names: BTreeSet<String>,
    pub warnings: Vec<InjectWarning>,
}
pub fn validate(groups: &[Group]) -> Result<(), String> {
    if groups.len() > 32 {
        return Err(tr("自定义组最多 32 个", "At most 32 custom groups").into());
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for g in groups {
        if g.id.is_empty()
            || g.id.len() > 128
            || !ids.insert(&g.id)
            || g.profile_id.is_empty()
            || g.name.trim() != g.name
            || g.name.is_empty()
            || g.name.chars().count() > 80
            || g.name.chars().any(|c| c == ',' || c.is_control())
            || matches!(
                g.name.as_str(),
                "DIRECT" | "REJECT" | "GLOBAL" | "COMPATIBLE"
            )
            || !names.insert((&g.profile_id, &g.name))
        {
            return Err(tr("组名无效或重复", "Invalid or duplicate group identity/name").into());
        }
        if g.members.len() > 4096 || g.filter.len() > 256 {
            return Err(tr("成员选择过大", "Group selection too large").into());
        }
        match g.membership {
            Membership::Explicit
                if g.members.is_empty()
                    || g.members.iter().collect::<BTreeSet<_>>().len() != g.members.len() =>
            {
                return Err(tr("请选择不重复的具体节点", "Select distinct concrete nodes").into())
            }
            Membership::Filter if g.filter.trim().is_empty() => {
                return Err(tr("请输入名称过滤条件", "Name filter is required").into())
            }
            _ => {}
        }
        if matches!(g.kind, Kind::UrlTest) {
            let u = url::Url::parse(&g.url).map_err(|_| tr("测试地址无效", "Invalid test URL"))?;
            if !matches!(u.scheme(), "http" | "https")
                || u.host_str().is_none()
                || !u.username().is_empty()
                || u.password().is_some()
                || u.fragment().is_some()
                || g.url.len() > 2048
                || !(30..=86400).contains(&g.interval)
                || g.tolerance == 0
            {
                return Err(tr(
                    "自动测试参数超出双内核共同范围",
                    "URL-test requires HTTP(S), interval 30..86400s, tolerance 1..65535ms",
                )
                .into());
            }
        }
    }
    Ok(())
}
pub fn candidates(doc: &Value) -> Result<Vec<String>, String> {
    let list = doc["proxies"].as_array().ok_or_else(|| {
        tr(
            "首版仅支持 Clash 格式内联节点",
            "Only Clash-format inline proxies are supported",
        )
    })?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for node in list {
        let name = node["name"]
            .as_str()
            .ok_or_else(|| tr("节点缺少名称", "Node has no name"))?;
        if !seen.insert(name) || name.is_empty() {
            return Err(tr("来源节点名称重复", "Duplicate node names").into());
        }
        if !matches!(name, "DIRECT" | "REJECT" | "COMPATIBLE" | "GLOBAL")
            && !matches!(
                node["type"].as_str(),
                Some("direct" | "reject" | "dns" | "compatible")
            )
        {
            out.push(name.into());
        }
    }
    Ok(out)
}
fn name_collision_error(doc: &Value, group_name: &str) -> Option<String> {
    if doc["proxy-groups"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|v| v["name"] == group_name)
    {
        return Some(crate::trf!(
            "自定义组「{group_name}」与订阅分组重名，请修改自定义组名称后重新更新",
            "Custom group \"{group_name}\" conflicts with a subscription group of the same name; rename the custom group and update again"
        ));
    }
    if doc["proxies"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|node| node["name"] == group_name)
    {
        return Some(crate::trf!(
            "自定义组「{group_name}」与订阅节点重名，请修改自定义组名称后重新更新",
            "Custom group \"{group_name}\" conflicts with a subscription node of the same name; rename the custom group and update again"
        ));
    }
    None
}
fn is_forbidden_member(doc: &Value, group_name: &str, member: &str) -> bool {
    member == group_name
        || matches!(member, "DIRECT" | "REJECT" | "COMPATIBLE" | "GLOBAL")
        || doc["proxy-groups"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|v| v["name"] == member)
        || doc["proxies"].as_array().into_iter().flatten().any(|node| {
            node["name"] == member
                && matches!(
                    node["type"].as_str(),
                    Some("direct" | "reject" | "dns" | "compatible")
                )
        })
}
pub fn resolve(doc: &Value, g: &Group) -> Resolution {
    let fail = |message: String, missing: Vec<String>| Resolution {
        members: vec![],
        missing,
        error: Some(message),
    };
    let available = match candidates(doc) {
        Ok(v) => v,
        Err(e) => return fail(e, vec![]),
    };
    if let Some(err) = name_collision_error(doc, &g.name) {
        return fail(err, vec![]);
    }
    let name = &g.name;
    let available_set = available.iter().collect::<BTreeSet<_>>();
    match g.membership {
        Membership::Explicit => {
            let present = g
                .members
                .iter()
                .filter(|m| available_set.contains(m))
                .cloned()
                .collect::<Vec<_>>();
            let missing = g
                .members
                .iter()
                .filter(|m| !available_set.contains(m))
                .cloned()
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                let count = missing.len();
                let error = if missing.iter().any(|m| is_forbidden_member(doc, name, m)) {
                    crate::trf!(
                        "自定义组「{name}」包含不支持的成员（不支持嵌套组或 DIRECT 候选）",
                        "Custom group \"{name}\" contains unsupported members (nested groups and DIRECT are not supported)"
                    )
                } else {
                    crate::trf!(
                        "自定义组「{name}」有 {count} 个节点已不在当前订阅中",
                        "{count} node(s) in custom group \"{name}\" are missing from the current subscription"
                    )
                };
                return Resolution {
                    members: present,
                    missing,
                    error: Some(error),
                };
            }
            if present.is_empty() {
                return fail(
                    crate::trf!(
                        "自定义组「{name}」解析后没有候选节点",
                        "Custom group \"{name}\" has no candidate nodes"
                    ),
                    vec![],
                );
            }
            Resolution {
                members: present,
                missing,
                error: None,
            }
        }
        Membership::Filter => {
            let filter = g.filter.to_lowercase();
            let members = available
                .iter()
                .filter(|v| v.to_lowercase().contains(&filter))
                .cloned()
                .collect::<Vec<_>>();
            if members.is_empty() {
                return fail(
                    crate::trf!(
                        "自定义组「{name}」按当前过滤条件未匹配到可用节点",
                        "Custom group \"{name}\" matched no available nodes with the current filter"
                    ),
                    vec![],
                );
            }
            Resolution {
                members,
                missing: vec![],
                error: None,
            }
        }
    }
}
pub fn is_native_singbox_doc(doc: &Value) -> bool {
    doc.get("proxies").is_none() && doc["outbounds"].is_array()
}
pub fn is_native_singbox(config: &str) -> bool {
    crate::yaml_util::parse_yaml_as_json(config).is_ok_and(|doc| is_native_singbox_doc(&doc))
}
pub fn inject(config: &str, profile_id: &str, groups: &[Group]) -> Result<String, String> {
    inject_with_report(config, profile_id, groups).map(|report| report.config)
}

/// Inject custom groups into a native sing-box profile. Native profiles keep
/// outbounds/route structure and must not pass through the Clash-only injector.
pub fn inject_native_singbox_with_report(
    config: &str,
    profile_id: &str,
    groups: &[Group],
) -> Result<InjectReport, String> {
    let selected = groups
        .iter()
        .filter(|g| g.profile_id == profile_id)
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Ok(InjectReport {
            config: config.into(),
            injected_names: BTreeSet::new(),
            warnings: vec![],
        });
    }
    validate(groups)?;
    let mut doc: Value = crate::yaml_util::parse_yaml_as_json(config)
        .map_err(|_| tr("来源配置无效", "Invalid source configuration"))?;
    if !doc.is_object()
        || !doc["outbounds"].is_array()
        || doc.get("route").is_some_and(|v| !v.is_object())
    {
        return Err(tr(
            "原生 sing-box 配置缺少 outbounds 数组或 route 对象",
            "Native sing-box config has no outbounds array or route object",
        )
        .into());
    }
    let mut seen = BTreeSet::new();
    let mut available = Vec::new();
    for outbound in doc["outbounds"].as_array().into_iter().flatten() {
        let Some(name) = outbound["tag"].as_str() else {
            continue;
        };
        if name.is_empty()
            || matches!(name, "DIRECT" | "REJECT" | "GLOBAL" | "COMPATIBLE")
            || matches!(
                outbound["type"].as_str(),
                None | Some("direct" | "block" | "dns" | "selector" | "urltest" | "compatible")
            )
        {
            continue;
        }
        if seen.insert(name.to_string()) {
            available.push(name.to_string());
        }
    }
    let available_set: BTreeSet<&str> = available.iter().map(String::as_str).collect();
    let mut added = Vec::new();
    let mut warnings = Vec::new();
    let mut injected_names = BTreeSet::new();
    for group in selected {
        if doc["outbounds"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|item| item["tag"] == group.name)
        {
            let name = &group.name;
            return Err(crate::trf!(
                "自定义组「{name}」与原生 sing-box 出站重名，请修改自定义组名称后重新更新",
                "Custom group \"{name}\" conflicts with a native sing-box outbound; rename the custom group and update again"
            ));
        }
        let members = match group.membership {
            Membership::Explicit => {
                let present = group
                    .members
                    .iter()
                    .filter(|m| available_set.contains(m.as_str()))
                    .cloned()
                    .collect::<Vec<_>>();
                let missing = group
                    .members
                    .iter()
                    .filter(|m| !available_set.contains(m.as_str()))
                    .cloned()
                    .collect::<Vec<_>>();
                if present.is_empty() {
                    warnings.push(InjectWarning {
                        group_id: group.id.clone(),
                        group_name: group.name.clone(),
                        missing,
                        skipped: true,
                    });
                    continue;
                }
                if !missing.is_empty() {
                    warnings.push(InjectWarning {
                        group_id: group.id.clone(),
                        group_name: group.name.clone(),
                        missing,
                        skipped: false,
                    });
                }
                present
            }
            Membership::Filter => {
                let filter = group.filter.to_lowercase();
                let present = available
                    .iter()
                    .filter(|name| name.to_lowercase().contains(&filter))
                    .cloned()
                    .collect::<Vec<_>>();
                if present.is_empty() {
                    warnings.push(InjectWarning {
                        group_id: group.id.clone(),
                        group_name: group.name.clone(),
                        missing: vec![],
                        skipped: true,
                    });
                    continue;
                }
                present
            }
        };
        let outbound_type = if matches!(group.kind, Kind::UrlTest) {
            "urltest"
        } else {
            "selector"
        };
        let mut outbound = json!({
            "type": outbound_type,
            "tag": group.name,
            "outbounds": members,
        });
        if matches!(group.kind, Kind::UrlTest) {
            outbound["url"] = json!(group.url);
            outbound["interval"] = json!(format!("{}s", group.interval));
            outbound["tolerance"] = json!(group.tolerance);
        }
        injected_names.insert(group.name.clone());
        added.push(outbound);
    }
    if added.is_empty() {
        return Ok(InjectReport {
            config: config.into(),
            injected_names,
            warnings,
        });
    }
    doc["outbounds"]
        .as_array_mut()
        .ok_or_else(|| tr("outbounds 格式无效", "Invalid outbounds"))?
        .extend(added);
    let config = serde_json::to_string(&doc)
        .map_err(|_| tr("策略组编码失败", "Group serialization failed").to_string())?;
    Ok(InjectReport {
        config,
        injected_names,
        warnings,
    })
}
pub fn inject_with_report(
    config: &str,
    profile_id: &str,
    groups: &[Group],
) -> Result<InjectReport, String> {
    let selected = groups
        .iter()
        .filter(|g| g.profile_id == profile_id)
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Ok(InjectReport {
            config: config.into(),
            injected_names: BTreeSet::new(),
            warnings: vec![],
        });
    }
    validate(groups)?;
    let mut doc: Value = crate::yaml_util::parse_yaml_as_json(config)
        .map_err(|_| tr("来源配置无效", "Invalid source configuration"))?;
    let available = candidates(&doc)?;
    let available_set = available.iter().collect::<BTreeSet<_>>();
    let mut added = Vec::new();
    let mut injected_names = BTreeSet::new();
    let mut warnings = Vec::new();
    for group in selected {
        if let Some(err) = name_collision_error(&doc, &group.name) {
            return Err(err);
        }
        let members = match group.membership {
            Membership::Explicit => {
                let present = group
                    .members
                    .iter()
                    .filter(|m| available_set.contains(m))
                    .cloned()
                    .collect::<Vec<_>>();
                let missing = group
                    .members
                    .iter()
                    .filter(|m| !available_set.contains(m))
                    .cloned()
                    .collect::<Vec<_>>();
                if present.is_empty() {
                    warnings.push(InjectWarning {
                        group_id: group.id.clone(),
                        group_name: group.name.clone(),
                        missing,
                        skipped: true,
                    });
                    continue;
                }
                if !missing.is_empty() {
                    warnings.push(InjectWarning {
                        group_id: group.id.clone(),
                        group_name: group.name.clone(),
                        missing,
                        skipped: false,
                    });
                }
                present
            }
            Membership::Filter => {
                let filter = group.filter.to_lowercase();
                let present = available
                    .iter()
                    .filter(|v| v.to_lowercase().contains(&filter))
                    .cloned()
                    .collect::<Vec<_>>();
                if present.is_empty() {
                    warnings.push(InjectWarning {
                        group_id: group.id.clone(),
                        group_name: group.name.clone(),
                        missing: vec![],
                        skipped: true,
                    });
                    continue;
                }
                present
            }
        };
        let mut entry = json!({"name":group.name,"type":if matches!(group.kind,Kind::Select){"select"}else{"url-test"},"proxies":members});
        if matches!(group.kind, Kind::UrlTest) {
            entry["url"] = json!(group.url);
            entry["interval"] = json!(group.interval);
            entry["tolerance"] = json!(group.tolerance);
        }
        injected_names.insert(group.name.clone());
        added.push(entry);
    }
    if added.is_empty() {
        return Ok(InjectReport {
            config: config.into(),
            injected_names,
            warnings,
        });
    }
    if doc.get("proxy-groups").is_none() {
        doc["proxy-groups"] = json!([]);
    }
    doc["proxy-groups"]
        .as_array_mut()
        .ok_or_else(|| tr("来源策略组格式无效", "Invalid source groups"))?
        .extend(added);
    let config = serde_yaml::to_string(&doc)
        .map_err(|_| tr("策略组编码失败", "Group serialization failed").to_string())?;
    Ok(InjectReport {
        config,
        injected_names,
        warnings,
    })
}
/// Flag enrichment may rename a node into a custom group's name. Check after
/// enrichment too, so a stopped core cannot persist a configuration it cannot start.
pub fn validate_effective_names(
    config: &str,
    profile_id: &str,
    groups: &[Group],
) -> Result<(), String> {
    let injected_names = groups
        .iter()
        .filter(|g| g.profile_id == profile_id)
        .map(|g| g.name.clone())
        .collect();
    validate_effective_names_with_injected(config, profile_id, groups, &injected_names)
}
pub fn validate_effective_names_with_injected(
    config: &str,
    profile_id: &str,
    groups: &[Group],
    injected_names: &BTreeSet<String>,
) -> Result<(), String> {
    let selected = groups
        .iter()
        .filter(|g| g.profile_id == profile_id)
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Ok(());
    }
    let doc: Value = serde_json::from_str(config)
        .or_else(|_| crate::yaml_util::parse_yaml_as_json(config))
        .map_err(|_| tr("渲染后配置无效", "Invalid rendered source").to_string())?;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let native = is_native_singbox_doc(&doc);
    if native {
        for item in doc["outbounds"].as_array().into_iter().flatten() {
            if let Some(name) = item["tag"].as_str() {
                *counts.entry(name).or_insert(0) += 1;
            }
        }
    } else {
        for item in doc["proxies"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(doc["proxy-groups"].as_array().into_iter().flatten())
        {
            if let Some(name) = item["name"].as_str() {
                *counts.entry(name).or_insert(0) += 1;
            }
        }
    }
    for group in selected {
        let limit = usize::from(injected_names.contains(&group.name));
        if counts.get(group.name.as_str()).copied().unwrap_or(0) > limit {
            let name = &group.name;
            return Err(crate::trf!(
                "旗帜补全后自定义组「{name}」与订阅节点或分组重名，请修改自定义组名称后重新更新",
                "Custom group \"{name}\" conflicts with a subscription node or group after flag enrichment; rename the custom group and update again"
            ));
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn group() -> Group {
        Group {
            id: "id".into(),
            profile_id: "p".into(),
            name: "Personal".into(),
            kind: Kind::Select,
            membership: Membership::Explicit,
            members: vec!["A".into()],
            filter: "".into(),
            url: "https://www.gstatic.com/generate_204".into(),
            interval: 300,
            tolerance: 50,
        }
    }
    const SOURCE:&str="proxies: [{name: A, type: http, server: 127.0.0.1, port: 1}, {name: B, type: http, server: 127.0.0.1, port: 2}]\nproxy-groups: [{name: Existing, type: select, proxies: [A]}]\nrules: ['MATCH,Existing']";
    #[test]
    fn injects_without_mutating_original_and_converts_both_kinds() {
        for kind in [Kind::Select, Kind::UrlTest] {
            let mut g = group();
            g.kind = kind;
            let result = inject(SOURCE, "p", &[g]).unwrap();
            assert!(result.contains("Personal"));
            assert!(result.contains("MATCH,Existing"));
            let sb = crate::convert_to_singbox(&result, 7897, false, None).unwrap();
            assert!(sb.contains("Personal"));
        }
        assert_eq!(inject(SOURCE, "other", &[group()]).unwrap(), SOURCE);
    }
    #[test]
    fn flag_enrichment_cannot_create_a_duplicate_custom_group() {
        let source = SOURCE
            .replace("name: A", "name: 香港")
            .replace("[A]", "[香港]");
        let mut g = group();
        g.name = "🇭🇰|香港".into();
        g.members = vec!["香港".into()];
        let injected = inject(&source, "p", &[g.clone()]).unwrap();
        assert!(validate_effective_names(&injected, "p", &[g.clone()]).is_ok());
        let enriched = crate::emoji::enrich_flags(&injected).unwrap();
        assert!(validate_effective_names(&enriched, "p", &[g]).is_err());
    }
    #[test]
    fn native_singbox_partial_missing_nodes_warn_and_empty_group_skips() {
        let source = r#"{"outbounds":[{"tag":"Z-node","type":"http","server":"127.0.0.1","port":1},{"tag":"A-node","type":"socks","server":"127.0.0.1","port":2},{"tag":"direct","type":"direct"},{"tag":"block","type":"block"},{"tag":"dns-out","type":"dns"},{"tag":"Auto","type":"urltest","outbounds":["Z-node"]},{"tag":"Proxy","type":"selector","outbounds":["Auto","Z-node"]}],"route":{"rules":[],"final":"Proxy"}}"#;
        let mut partial = group();
        partial.members = vec![
            "Z-node".into(),
            "direct".into(),
            "Proxy".into(),
            "Gone".into(),
        ];
        let report = inject_native_singbox_with_report(source, "p", &[partial]).unwrap();
        assert_eq!(report.warnings.len(), 1);
        assert_eq!(report.warnings[0].missing, ["direct", "Proxy", "Gone"]);
        assert!(!report.warnings[0].skipped);
        assert!(report.injected_names.contains("Personal"));
        let doc: Value = serde_json::from_str(&report.config).unwrap();
        let added = doc["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["tag"] == "Personal")
            .unwrap();
        assert_eq!(added["outbounds"], json!(["Z-node"]));

        // Filter must keep outbound order and exclude direct/block/dns/selector/urltest.
        let mut filtered = group();
        filtered.name = "FilteredNative".into();
        filtered.membership = Membership::Filter;
        filtered.filter = "o".into();
        let filtered_report = inject_native_singbox_with_report(source, "p", &[filtered]).unwrap();
        let filtered_doc: Value = serde_json::from_str(&filtered_report.config).unwrap();
        let added_filtered = filtered_doc["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["tag"] == "FilteredNative")
            .unwrap();
        assert_eq!(added_filtered["outbounds"], json!(["Z-node", "A-node"]));

        // Zero injected groups should leave source config untouched.
        let mut empty = group();
        empty.name = "EmptyNative".into();
        empty.members = vec!["Gone".into(), "direct".into()];
        let report = inject_native_singbox_with_report(source, "p", &[empty]).unwrap();
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].skipped);
        assert!(report.injected_names.is_empty());
        assert_eq!(report.config, source);

        // YAML-round-tripped native config (e.g. after overrides) is also supported.
        let yaml_source = "outbounds:\n  - {tag: Z-node, type: http, server: 127.0.0.1, port: 1}\n  - {tag: direct, type: direct}\nroute:\n  rules: []\n  final: direct\n";
        let mut yaml_group = group();
        yaml_group.members = vec!["Z-node".into()];
        let yaml_report =
            inject_native_singbox_with_report(yaml_source, "p", &[yaml_group]).unwrap();
        assert!(yaml_report.injected_names.contains("Personal"));

        // Outbound name collision rejects and names the custom group.
        let mut collide = group();
        collide.name = "Proxy".into();
        let err = inject_native_singbox_with_report(source, "p", &[collide]).unwrap_err();
        assert!(err.contains("Proxy"));
    }

    #[test]
    fn invalid_references_names_and_empty_filters_fail() {
        let d: Value = serde_yaml::from_str(SOURCE).unwrap();
        for name in ["DIRECT", "Personal", "Existing", "missing"] {
            let mut g = group();
            g.members = vec![name.into()];
            assert!(resolve(&d, &g).error.is_some());
        }
        let mut non_concrete = d.clone();
        non_concrete["proxies"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"Personal","type":"direct"}));
        assert!(resolve(&non_concrete, &group()).error.is_some());
        let mut g = group();
        g.name = "Existing".into();
        assert!(resolve(&d, &g).error.is_some());
        g = group();
        g.membership = Membership::Filter;
        g.filter = "none".into();
        assert!(resolve(&d, &g).error.is_some());
    }
    #[test]
    fn filters_track_source_updates_and_zero_tolerance_rejected() {
        let d: Value = serde_yaml::from_str(SOURCE).unwrap();
        let mut g = group();
        g.membership = Membership::Filter;
        g.filter = "a".into();
        assert_eq!(resolve(&d, &g).members, ["A"]);
        let mut updated = d.clone();
        updated["proxies"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"a-new","type":"http"}));
        assert_eq!(resolve(&updated, &g).members, ["A", "a-new"]);
        updated["proxies"].as_array_mut().unwrap().remove(0);
        assert_eq!(resolve(&updated, &g).members, ["a-new"]);
        let mut explicit = group();
        explicit.members = vec!["A".into()];
        let unavailable = resolve(&updated, &explicit);
        assert_eq!(unavailable.missing, ["A"]);
        assert!(unavailable.members.is_empty());
        assert!(unavailable.error.is_some());
        let report =
            inject_with_report(&serde_yaml::to_string(&updated).unwrap(), "p", &[explicit])
                .unwrap();
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].skipped);
        assert_eq!(report.warnings[0].missing, ["A"]);
        assert!(report.injected_names.is_empty());
        g.kind = Kind::UrlTest;
        g.tolerance = 0;
        assert!(validate(&[g]).is_err());
        let g = group();
        assert!(validate(&[g.clone(), g]).is_err());
    }
    #[test]
    fn subscription_update_degrades_missing_nodes_and_rejects_name_collisions() {
        let mut partial = group();
        partial.members = vec!["A".into(), "Gone".into()];
        let d: Value = serde_yaml::from_str(SOURCE).unwrap();
        let resolved = resolve(&d, &partial);
        assert_eq!(resolved.members, ["A"]);
        assert_eq!(resolved.missing, ["Gone"]);
        assert!(resolved.error.as_deref().unwrap().contains("Personal"));

        let report = inject_with_report(SOURCE, "p", &[partial]).unwrap();
        assert_eq!(report.warnings.len(), 1);
        assert!(!report.warnings[0].skipped);
        assert_eq!(report.warnings[0].missing, ["Gone"]);
        assert!(report.injected_names.contains("Personal"));
        let doc: Value = serde_yaml::from_str(&report.config).unwrap();
        let added = doc["proxy-groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == "Personal")
            .unwrap();
        assert_eq!(added["proxies"], json!(["A"]));

        let mut empty_filter = group();
        empty_filter.membership = Membership::Filter;
        empty_filter.filter = "MissingFilter".into();
        let empty_report = inject_with_report(SOURCE, "p", &[empty_filter]).unwrap();
        assert_eq!(empty_report.warnings.len(), 1);
        assert!(empty_report.warnings[0].skipped);
        assert!(empty_report.warnings[0].missing.is_empty());
        assert!(empty_report.injected_names.is_empty());

        let mut collide_group = group();
        collide_group.name = "Existing".into();
        let err = inject_with_report(SOURCE, "p", &[collide_group]).unwrap_err();
        assert!(err.contains("Existing"));
        assert!(err.contains("订阅分组") || err.contains("subscription group"));

        let mut collide_node = group();
        collide_node.name = "B".into();
        let err = inject_with_report(SOURCE, "p", &[collide_node]).unwrap_err();
        assert!(err.contains('B'));
        assert!(err.contains("订阅节点") || err.contains("subscription node"));

        let mut forbidden = group();
        forbidden.members = vec!["DIRECT".into(), "Existing".into()];
        let forbidden_res = resolve(&d, &forbidden);
        assert!(forbidden_res.error.as_deref().unwrap().contains("DIRECT"));
    }
    #[test]
    fn skipped_group_still_rejects_flag_enrichment_name_collision() {
        let source = SOURCE
            .replace("name: A", "name: 香港")
            .replace("[A]", "[香港]");
        let mut g = group();
        g.name = "🇭🇰|香港".into();
        g.members = vec!["Gone".into()];
        let injected = inject_with_report(&source, "p", &[g.clone()]).unwrap();
        assert!(injected.injected_names.is_empty());
        let enriched = crate::emoji::enrich_flags(&injected.config).unwrap();
        let err =
            validate_effective_names_with_injected(&enriched, "p", &[g], &injected.injected_names)
                .unwrap_err();
        assert!(err.contains("🇭🇰|香港"));
    }
}

#[cfg(test)]
mod native_fixture {
    use super::*;
    #[test]
    #[ignore = "explicit isolated fixture exporter for controlled native checks"]
    fn export() {
        let input = std::env::var("CB_GROUP_INPUT").unwrap();
        let output = std::env::var("CB_GROUP_OUTPUT").unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(input).unwrap()).unwrap();
        let mut data = crate::StoreSchema::default();
        data.engine.engine = serde_json::from_value(v["engine"].clone()).unwrap();
        data.engine.flag_emoji = false;
        data.engine.mixed_port = v["port"].as_u64().unwrap() as u16;
        data.profiles.push(
            serde_json::from_value(
                json!({"id":"p","name":"Synthetic source","kind":"local","content":v["config"]}),
            )
            .unwrap(),
        );
        data.active_profile = Some("p".into());
        data.custom_groups = serde_json::from_value(v["groups"].clone()).unwrap();
        data.user_rules.push(crate::user_rules::UserRule {
            id: "routing".into(),
            kind: crate::user_rules::Kind::IpCidr,
            value: "127.0.0.1/32".into(),
            target: "Personal".into(),
            enabled: true,
        });
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::Store::open(dir.path()).unwrap();
        *store.data_mut() = data;
        store.save().unwrap();
        drop(store);
        let store = crate::Store::open(dir.path()).unwrap();
        let rendered = crate::render_config(store.data()).unwrap();
        let mut doc: Value = serde_yaml::from_str(&rendered.config).unwrap();
        if store.data().engine.engine == crate::Engine::Mihomo {
            doc["mixed-port"] = v["port"].clone();
            doc["bind-address"] = json!("127.0.0.1");
            doc["external-controller"] =
                json!(format!("127.0.0.1:{}", v["control"].as_u64().unwrap()));
            doc["secret"] = json!("synthetic");
        } else {
            doc["experimental"]["cache_file"]["enabled"] = json!(false);
            doc["experimental"]["clash_api"] = json!({"external_controller":format!("127.0.0.1:{}",v["control"].as_u64().unwrap()),"secret":"synthetic"});
        }
        std::fs::write(output, serde_json::to_vec(&doc).unwrap()).unwrap();
    }
}
