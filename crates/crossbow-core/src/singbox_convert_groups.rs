use super::*;

fn unsupported_field(g: &ClashGroup, field: &str, value: &str, why: &str) -> ConvertError {
    ConvertError::UnsupportedGroup(crate::trf!(
        "策略组「{}」字段 {field} = {value}：sing-box 无等价表达（{why}）；请继续使用 mihomo 或修改源配置",
        "Policy group \"{}\" field `{field} = {value}` has no sing-box equivalent ({why}); keep using mihomo or edit the profile",
        g.name
    ))
}

pub(super) fn convert_group(
    g: &ClashGroup,
    declared: &std::collections::BTreeSet<String>,
    all_proxy_names: &[String],
) -> Result<Value, ConvertError> {
    // #500：成员来源与行为字段先行审计——无法等价表达即拒绝，禁止
    // 静默丢弃后改变可选节点、UDP 策略或健康判定。
    if !g.use_providers.is_empty() {
        return Err(unsupported_field(
            g,
            "use",
            &g.use_providers.join(","),
            tr(
                "节点提供者不在转换模型内，成员集合无法等价展开",
                "proxy providers are outside the conversion model; member set cannot be expanded equivalently",
            ),
        ));
    }
    if g.include_all {
        return Err(unsupported_field(
            g,
            "include-all",
            "true",
            tr(
                "成员来源含提供者节点，转换器无法等价展开",
                "member list includes provider proxies that cannot be expanded equivalently",
            ),
        ));
    }
    if let Some(filter) = g
        .filter
        .as_deref()
        .filter(|filter| g.include_all_proxies && !filter.is_empty())
    {
        return Err(unsupported_field(
            g,
            "filter",
            filter,
            tr(
                "成员过滤规则不在转换模型内",
                "member filter rules are outside the conversion model",
            ),
        ));
    }
    if g.disable_udp == Some(true) {
        return Err(unsupported_field(
            g,
            "disable-udp",
            "true",
            tr(
                "sing-box 策略组无逐组 UDP 开关",
                "sing-box policy groups have no per-group UDP toggle",
            ),
        ));
    }
    if let Some(expected) = g
        .expected_status
        .as_ref()
        .filter(|value| !matches!(value.as_str().map(str::trim), Some("" | "*")))
    {
        return Err(unsupported_field(
            g,
            "expected-status",
            &expected.to_string(),
            tr(
                "sing-box urltest 无健康状态码判定字段",
                "sing-box urltest has no expected-status health check field",
            ),
        ));
    }
    if g.lazy == Some(false) {
        return Err(unsupported_field(
            g,
            "lazy",
            "false",
            tr(
                "sing-box urltest 无按需测速开关",
                "sing-box urltest has no lazy probing toggle",
            ),
        ));
    }
    // These fields affect provider membership, fallback or health checks in mihomo.
    // Keep the original value for diagnostics and accept explicit no-op defaults.
    for (field, value) in &g.other_fields {
        if value.is_null() {
            continue;
        }
        let reason = match field.as_str() {
            "include-all-providers"
                if value.as_bool() != Some(false) && value.as_u64() != Some(0) =>
            {
                tr(
                    "转换器无法展开节点提供者",
                    "converter cannot expand proxy providers",
                )
            }
            "exclude-filter" | "exclude-type" if value.as_str() != Some("") => tr(
                "转换器无法保留成员排除规则",
                "converter cannot preserve member exclusion filters",
            ),
            "empty-fallback" if !matches!(value.as_str(), Some("" | "COMPATIBLE")) => tr(
                "sing-box 策略组无空组回退字段",
                "sing-box policy groups have no empty-fallback field",
            ),
            "timeout" if value.as_u64() != Some(0) => tr(
                "sing-box 策略组无逐组测速超时字段",
                "sing-box policy groups have no per-group test timeout field",
            ),
            "max-failed-times" if value.as_u64() != Some(0) => tr(
                "sing-box 策略组无失败次数触发重测字段",
                "sing-box policy groups have no max-failed-times field",
            ),
            _ => continue,
        };
        return Err(unsupported_field(g, field, &value.to_string(), reason));
    }
    // #489：保留原组成员与顺序。DIRECT 仅在原组显式引用时保留——
    // 自动选路组（url-test）被并入直连候选后，测速合适时实际流量会
    // 从直连出站，属于未经用户同意的出口变更。
    let mut members = g.proxies.clone();
    if g.include_all_proxies {
        // The mihomo parser appends the sorted list after explicit members, including repeats.
        members.extend_from_slice(all_proxy_names);
        if members.is_empty() {
            return Err(unsupported_field(
                g,
                "include-all-proxies",
                "true",
                tr(
                    "没有已声明节点时 mihomo 使用空组回退",
                    "mihomo falls back on empty groups when no proxies are declared",
                ),
            ));
        }
    }
    if members.is_empty() {
        return Err(ConvertError::InvalidGroup(crate::trf!(
            "策略组「{}」没有成员",
            "Policy group \"{}\" has no members",
            g.name
        )));
    }
    for member in &members {
        if !declared.contains(member) {
            return Err(ConvertError::InvalidGroup(crate::trf!(
                "策略组「{}」引用了不存在的成员「{}」",
                "Policy group \"{}\" references unknown member \"{}\"",
                g.name,
                member
            )));
        }
    }
    match g.kind.as_str() {
        "select" => {
            // selector 无健康检查字段：显式 url/interval 会静默丢失。
            if let Some(url) = g
                .url
                .as_deref()
                .filter(|url| !url.is_empty() && *url != MIHOMO_DEFAULT_TEST_URL)
            {
                return Err(unsupported_field(
                    g,
                    "url",
                    url,
                    tr(
                        "sing-box selector 无健康检查字段",
                        "sing-box selector has no health-check fields",
                    ),
                ));
            }
            if let Some(interval) = g.interval.as_ref().filter(|interval| interval.as_u64() != Some(0)) {
                return Err(unsupported_field(
                    g,
                    "interval",
                    &interval.to_string(),
                    tr(
                        "sing-box selector 无健康检查字段",
                        "sing-box selector has no health-check fields",
                    ),
                ));
            }
            let default = match &g.default_selected {
                Some(raw) => raw.as_str().ok_or_else(|| {
                    ConvertError::InvalidGroup(crate::trf!(
                        "策略组「{}」的 default-selected={raw} 非法：必须是成员名称",
                        "Policy group \"{}\" has invalid default-selected={raw}: must be a member name",
                        g.name
                    ))
                })?,
                None => "",
            };
            // Resolve stale defaults before handing the selector to sing-box.
            let default = members.iter().find(|member| member.as_str() == default).unwrap_or(&members[0]);
            Ok(json!({
                "type": "selector", "tag": g.name,
                "outbounds": members,
                "default": default
            }))
        }
        "url-test" => {
            let tolerance = convert_urltest_tolerance(g)?;
            const MAX_INTERVAL_SECONDS: u64 = i64::MAX as u64 / 1_000_000_000;
            let seconds = match &g.interval {
                None => 0,
                Some(raw) => raw
                    .as_u64()
                    .filter(|seconds| *seconds <= MAX_INTERVAL_SECONDS)
                    .ok_or_else(|| {
                        ConvertError::InvalidGroup(crate::trf!(
                            "策略组「{}」的 interval={raw} 非法：必须是 0..{MAX_INTERVAL_SECONDS} 的整数（秒）",
                            "Policy group \"{}\" has invalid interval={raw}: must be an integer in 0..{MAX_INTERVAL_SECONDS} seconds",
                            g.name
                        ))
                    })?,
            };
            // mihomo uses 300s for a missing or zero interval on static URLTest groups.
            let seconds = if seconds == 0 { 300 } else { seconds };
            let mut outbound = json!({
                "type": "urltest", "tag": g.name,
                "outbounds": members,
                "url": g.url.as_deref().filter(|url| !url.is_empty()).unwrap_or(MIHOMO_DEFAULT_TEST_URL),
                "interval": format!("{seconds}s"),
                "tolerance": tolerance
            });
            // sing-box requires idle_timeout >= interval and defaults it to 30 minutes.
            if seconds > 30 * 60 {
                outbound["idle_timeout"] = json!(format!("{seconds}s"));
            }
            Ok(outbound)
        }
        // fallback / load-balance 在 sing-box 无等价类型：降级 selector 会
        // 静默失去故障转移/负载分配语义（#489）。宁可拒绝转换——用户可以
        // 继续使用 mihomo 或修改源配置，而不是在切换内核时丢语义。
        "fallback" | "load-balance" => Err(ConvertError::UnsupportedGroup(crate::trf!(
            "策略组「{}」类型 {}：sing-box 无等价转换，降级会失去自动选路语义；请继续使用 mihomo 或修改源配置",
            "Policy group \"{}\" type `{}` has no sing-box equivalent; fallback would drop automatic selection semantics — keep using mihomo or update the profile",
            g.name,
            g.kind
        ))),
        other => Err(ConvertError::UnsupportedProxy(crate::trf!(
            "组类型 {other}",
            "group type {other}"
        ))),
    }
}

fn convert_urltest_tolerance(g: &ClashGroup) -> Result<u16, ConvertError> {
    // mihomo 缺省值为 0；sing-box 1.14.2 会把 0/缺省改成 50ms，不能
    // 通过透传或省略保留零容差。按不支持等价转换处理，禁止静默改选路。
    let tolerance = match &g.tolerance {
        None => 0,
        Some(raw) => raw
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .ok_or_else(|| {
                ConvertError::InvalidGroup(crate::trf!(
                    "策略组「{}」的 tolerance={raw} 非法：必须是 0..65535 的整数（毫秒）",
                    "Policy group \"{}\" has invalid tolerance={raw}: must be an integer in 0..65535 ms",
                    g.name
                ))
            })?,
    };
    if tolerance == 0 {
        let source = if g.tolerance.is_some() {
            "tolerance=0"
        } else {
            tr(
                "tolerance 未配置（mihomo 默认 0ms）",
                "unset tolerance (mihomo defaults to 0ms)",
            )
        };
        return Err(ConvertError::UnsupportedGroup(crate::trf!(
            "策略组「{}」的 {source}：sing-box {SINGBOX_VERSION} 会改用 50ms，无法等价保留零容差；请继续使用 mihomo，或在源配置中显式设置 1..65535ms 的正 tolerance",
            "Policy group \"{}\" uses {source}, which sing-box {SINGBOX_VERSION} coerces to 50ms; keep using mihomo or set an explicit positive tolerance (1..65535ms)",
            g.name
        )));
    }
    Ok(tolerance)
}

