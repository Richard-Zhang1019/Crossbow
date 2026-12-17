use super::*;

fn is_valid_geoip_payload(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_valid_geosite_payload(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'!' | b'@'))
}

/// MetaCubeX/meta-rules-dat `sing` 分支的受控多镜像源定义（与桌面端 `GEO_FILES` 顺序对齐）：
/// 1. `gh-proxy.com`（CN 网络优先代理镜像）
/// 2. `cdn.jsdelivr.net`（独立公共 CDN 备源）
/// 3. `raw.githubusercontent.com`（GitHub 官方直连源）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SrsMirror {
    pub name: &'static str,
    pub is_official: bool,
    proxy_host: Option<&'static str>,
    origin_host: &'static str,
    path_prefix: &'static str,
}

impl SrsMirror {
    pub fn url_for(&self, relative_path: &str) -> String {
        let origin = format!(
            "https://{}/{}/{relative_path}",
            self.origin_host, self.path_prefix
        );
        match self.proxy_host {
            Some(proxy) => format!("https://{proxy}/{origin}"),
            None => origin,
        }
    }
}

pub const SRS_MIRRORS: &[SrsMirror] = &[
    SrsMirror {
        name: "gh-proxy",
        is_official: false,
        proxy_host: Some("gh-proxy.com"),
        origin_host: "raw.githubusercontent.com",
        path_prefix: "MetaCubeX/meta-rules-dat/sing",
    },
    SrsMirror {
        name: "jsdelivr",
        is_official: false,
        proxy_host: None,
        origin_host: "cdn.jsdelivr.net",
        path_prefix: "gh/MetaCubeX/meta-rules-dat@sing",
    },
    SrsMirror {
        name: "github-raw",
        is_official: true,
        proxy_host: None,
        origin_host: "raw.githubusercontent.com",
        path_prefix: "MetaCubeX/meta-rules-dat/sing",
    },
];

/// 受控的 `geoip-*` / `geosite-*` 二进制规则集元数据（供桌面端多镜像预下载与完整性校验使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedSrsRuleSet {
    pub tag: String,
    pub relative_path: String,
    pub sources: Vec<(SrsMirror, String)>,
}

/// 将 `geoip-*` / `geosite-*` 规则集 tag 映射为 `meta-rules-dat@sing` 相对路径，
/// 并强制执行白名单字符与长度校验；其余 tag 返回 `Ok(None)`。
pub fn srs_relative_path(tag: &str) -> Result<Option<String>, ConvertError> {
    if let Some(c) = tag.strip_prefix("geoip-") {
        if !is_valid_geoip_payload(c) {
            return Err(ConvertError::Parse(
                tr(
                    "规则集 GEOIP 参数包含非法字符",
                    "Invalid GEOIP rule-set payload",
                )
                .into(),
            ));
        }
        Ok(Some(format!("geo/geoip/{c}.srs")))
    } else if let Some(n) = tag.strip_prefix("geosite-") {
        if !is_valid_geosite_payload(n) {
            return Err(ConvertError::Parse(
                tr(
                    "规则集 GEOSITE 参数包含非法字符",
                    "Invalid GEOSITE rule-set payload",
                )
                .into(),
            ));
        }
        Ok(Some(format!("geo/geosite/{n}.srs")))
    } else {
        Ok(None)
    }
}

/// 为合法的 `geoip-*` / `geosite-*` tag 生成受控多镜像下载 URL 列表。
pub fn srs_mirror_urls(tag: &str) -> Result<Option<Vec<(SrsMirror, String)>>, ConvertError> {
    let Some(rel) = srs_relative_path(tag)? else {
        return Ok(None);
    };
    Ok(Some(
        SRS_MIRRORS
            .iter()
            .copied()
            .map(|mirror| (mirror, mirror.url_for(&rel)))
            .collect(),
    ))
}

fn is_managed_srs_url(url: &str, relative_path: &str) -> bool {
    SRS_MIRRORS
        .iter()
        .any(|mirror| url == mirror.url_for(relative_path))
}

/// 从 sing-box JSON 配置中提取由 Crossbow 管理的 `geoip-*` / `geosite-*` 远程二进制规则集。
/// 仅匹配 URL 严格属于 `SRS_MIRRORS` 集合的条目，不触碰用户原生配置里的自定义远程规则集。
pub fn extract_managed_srs_rule_sets(singbox_json: &str) -> Result<Vec<ManagedSrsRuleSet>, String> {
    let doc: Value = serde_json::from_str(singbox_json).map_err(|e| {
        crate::trf!(
            "sing-box 配置非法 JSON: {e}",
            "Invalid sing-box config JSON: {e}"
        )
    })?;
    let Some(defs) = doc
        .get("route")
        .and_then(|route| route.get("rule_set"))
        .and_then(Value::as_array)
    else {
        return Ok(Vec::new());
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for def in defs {
        if def.get("type").and_then(Value::as_str) != Some("remote")
            || def.get("format").and_then(Value::as_str) != Some("binary")
        {
            continue;
        }
        let Some(tag) = def.get("tag").and_then(Value::as_str) else {
            continue;
        };
        let Some(url) = def.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Ok(Some(relative_path)) = srs_relative_path(tag) else {
            continue;
        };
        if !is_managed_srs_url(url, &relative_path) || !seen.insert(tag.to_string()) {
            continue;
        }
        let sources = SRS_MIRRORS
            .iter()
            .copied()
            .map(|mirror| (mirror, mirror.url_for(&relative_path)))
            .collect();
        out.push(ManagedSrsRuleSet {
            tag: tag.to_string(),
            relative_path,
            sources,
        });
    }
    Ok(out)
}

/// 将已通过本地预下载与完整性校验的受控规则集改写为 `type: "local"`，
/// 移除远程拉取字段（`url` / `update_interval` / `download_detour`）。
pub fn localize_srs_rule_sets(
    singbox_json: &str,
    localized_paths: &BTreeMap<String, String>,
) -> Result<String, String> {
    if localized_paths.is_empty() {
        return Ok(singbox_json.to_string());
    }
    let mut doc: Value = serde_json::from_str(singbox_json).map_err(|e| {
        crate::trf!(
            "sing-box 配置非法 JSON: {e}",
            "Invalid sing-box config JSON: {e}"
        )
    })?;
    if let Some(defs) = doc
        .get_mut("route")
        .and_then(|route| route.get_mut("rule_set"))
        .and_then(Value::as_array_mut)
    {
        for def in defs.iter_mut() {
            if def.get("type").and_then(Value::as_str) != Some("remote")
                || def.get("format").and_then(Value::as_str) != Some("binary")
            {
                continue;
            }
            let Some(tag) = def.get("tag").and_then(Value::as_str).map(String::from) else {
                continue;
            };
            let Some(url) = def.get("url").and_then(Value::as_str) else {
                continue;
            };
            let Ok(Some(relative_path)) = srs_relative_path(&tag) else {
                continue;
            };
            if !is_managed_srs_url(url, &relative_path) {
                continue;
            }
            if let Some(local_path) = localized_paths.get(&tag) {
                *def = json!({
                    "type": "local",
                    "tag": tag,
                    "format": "binary",
                    "path": local_path,
                });
            }
        }
    }
    serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())
}

/// 规则集 tag → sing-box 规则集定义；`geoip-*`/`geosite-*` 映射到
/// `meta-rules-dat` 的 `sing` 分支，其余 tag 保持 local（不代下载）。
/// 桌面端启动 `sing-box` 前会通过 `extract_managed_srs_rule_sets` 执行受控
/// 多镜像预下载与完整性校验，再用 `localize_srs_rule_sets` 改写为 `type: "local"`（#766）。
pub(super) fn srs_def(tag: &str, detour: &str) -> Result<Value, ConvertError> {
    let Some(rel) = srs_relative_path(tag)? else {
        return Ok(
            json!({"type": "local", "tag": tag, "format": "binary", "path": format!("{tag}.srs")}),
        );
    };
    let mut def = json!({
        "type": "remote",
        "tag": tag,
        "format": "binary",
        "url": SRS_MIRRORS[0].url_for(&rel),
        "update_interval": "24h"
    });
    if detour != "DIRECT" {
        def["download_detour"] = json!(detour);
    }
    Ok(def)
}

pub(super) fn convert_rules(
    items: &[Value],
    declared: &std::collections::BTreeSet<String>,
) -> Result<(Vec<Value>, String, bool), ConvertError> {
    let rules: Vec<&str> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            item.as_str().ok_or_else(|| {
                ConvertError::Parse(crate::trf!(
                    "rules 第 {} 条：期望字符串规则，实际 {}",
                    "rules entry {}: expected string rule, got {}",
                    index + 1,
                    value_type(item)
                ))
            })
        })
        .collect::<Result<_, _>>()?;
    let mut route = Vec::new();
    let mut final_out = "DIRECT";
    let mut match_is_reject = false;
    for (index, text) in rules.into_iter().enumerate() {
        let error = |detail: &str| {
            ConvertError::Parse(crate::trf!(
                "rules 第 {} 条：{detail}",
                "rules entry {}: {detail}",
                index + 1
            ))
        };
        let mut parts = text.split(',').map(str::trim);
        let kind = parts.next().unwrap_or_default();
        if kind.is_empty() {
            return Err(error(tr("缺少规则类型", "missing rule type")));
        }
        let (payload, target) = if kind == "MATCH" {
            ("", parts.next().unwrap_or_default())
        } else {
            (
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
            )
        };
        if target.is_empty() {
            return Err(error(tr("缺少目标出站", "missing target outbound")));
        }
        // mihomo 内置出站（DIRECT/REJECT）由转换器处理，不要求订阅显式声明。
        if !declared.contains(target) && !matches!(target, "DIRECT" | "REJECT") {
            return Err(error(tr(
                "目标出站未定义",
                "target outbound is not defined",
            )));
        }
        if parts.next().is_some() {
            return Err(error(tr(
                "包含当前无法等价转换的额外参数（例如 no-resolve）",
                "contains unsupported extra parameters (such as no-resolve)",
            )));
        }
        if kind == "MATCH" {
            // mihomo 按顺序匹配且可能因出站不支持 UDP 继续匹配。将提前出现的
            // MATCH 移到 sing-box final 会改变优先级，因此这里明确拒绝。
            if index + 1 != items.len() {
                return Err(error(tr(
                    "MATCH 必须位于最后，且只能出现一次",
                    "MATCH must appear only once and at the end",
                )));
            }
            if target == "REJECT" {
                route.push(json!({ "action": "reject" }));
                final_out = "DIRECT";
                match_is_reject = true;
            } else {
                final_out = target;
            }
        } else {
            if payload.is_empty() {
                return Err(error(tr("缺少匹配参数", "missing rule payload")));
            }
            route.push(convert_rule(kind, payload, target, index + 1)?);
        }
    }
    Ok((route, final_out.to_string(), match_is_reject))
}

fn convert_rule(
    kind: &str,
    payload: &str,
    target: &str,
    line: usize,
) -> Result<Value, ConvertError> {
    let mut rule = match kind {
        "DOMAIN-SUFFIX" => json!({ "domain_suffix": [payload] }),
        "DOMAIN" => json!({ "domain": [payload] }),
        "DOMAIN-KEYWORD" => json!({ "domain_keyword": [payload] }),
        "IP-CIDR" | "IP-CIDR6" => json!({ "ip_cidr": [payload] }),
        "GEOIP" => {
            if !is_valid_geoip_payload(payload) {
                return Err(ConvertError::Parse(crate::trf!(
                    "rules 第 {line} 条：GEOIP 参数无效",
                    "rules entry {line}: invalid GEOIP payload"
                )));
            }
            json!({ "rule_set": [format!("geoip-{}", payload.to_lowercase())] })
        }
        "GEOSITE" => {
            if !is_valid_geosite_payload(payload) {
                return Err(ConvertError::Parse(crate::trf!(
                    "rules 第 {line} 条：GEOSITE 参数无效",
                    "rules entry {line}: invalid GEOSITE payload"
                )));
            }
            json!({ "rule_set": [format!("geosite-{}", payload.to_lowercase())] })
        }
        "DST-PORT" => {
            let port: u16 = payload.parse().map_err(|_| {
                ConvertError::Parse(crate::trf!(
                    "rules 第 {line} 条：DST-PORT 端口无效",
                    "rules entry {line}: invalid DST-PORT port"
                ))
            })?;
            json!({ "port": [port] })
        }
        "PROCESS-NAME" => json!({ "process_name": [payload] }),
        _ => {
            return Err(ConvertError::UnsupportedRule(crate::trf!(
                "rules 第 {line} 条",
                "rules entry {line}"
            )))
        }
    };
    if target == "REJECT" {
        rule["action"] = json!("reject");
    } else {
        rule["outbound"] = json!(target);
    }
    Ok(rule)
}
