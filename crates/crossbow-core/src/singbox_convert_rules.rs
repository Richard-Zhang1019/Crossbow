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

/// 规则集 tag → sing-box remote 规则集定义；geoip-*/geosite-* 映射到
/// meta-rules-dat 的 sing 分支，其余 tag 保持 local（不代下载）。
/// 说明：第三方镜像回退与 `.srs` 完整性校验跟踪在 Issue #766。
pub(super) fn srs_def(tag: &str, detour: &str) -> Result<Value, ConvertError> {
    let rel = if let Some(c) = tag.strip_prefix("geoip-") {
        if !is_valid_geoip_payload(c) {
            return Err(ConvertError::Parse(
                tr(
                    "规则集 GEOIP 参数包含非法字符",
                    "Invalid GEOIP rule-set payload",
                )
                .into(),
            ));
        }
        Some(format!("geo/geoip/{c}.srs"))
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
        Some(format!("geo/geosite/{n}.srs"))
    } else {
        None
    };
    let Some(rel) = rel else {
        return Ok(
            json!({"type": "local", "tag": tag, "format": "binary", "path": format!("{tag}.srs")}),
        );
    };
    let mut def = json!({
        "type": "remote",
        "tag": tag,
        "format": "binary",
        "url": format!("https://gh-proxy.com/https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/{rel}"),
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

