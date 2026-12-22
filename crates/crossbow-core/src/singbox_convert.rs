//! Clash YAML → sing-box JSON 配置转换器（M1.3）。
//!
//! 覆盖日常订阅的核心子集：
//! - inbound：mixed 监听（127.0.0.1:port / 0.0.0.0:port）
//! - outbound：ss / vmess / trojan / vless / hysteria2 / http / socks
//! - outbound group：selector / urltest，保留成员、默认选择和测速间隔
//! - route rules：DOMAIN/SUFFIX/KEYWORD、IP-CIDR(-6)、GEOIP、GEOSITE、
//!   DST-PORT、PROCESS-NAME + MATCH → final
//! - dns：国内域名走本地解析，其余经代理解析（防泄漏）
//! - experimental：缓存文件（store-selected 等价）
//!
//! 未覆盖的类型会报错并标明类型名——宁缺勿错，避免静默生成坏配置。

use crate::diagnostics::{push_diagnostic, ConfigDiagnostic, DiagnosticSeverity};
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Structured output from `convert_to_singbox_with_report`.
pub struct SingboxConversion {
    pub config: String,
    pub diagnostics: Vec<ConfigDiagnostic>,
    pub skipped_proxies: usize,
}

const BENIGN_TOP_LEVEL_KEYS: &[&str] = &[
    "log-level",
    "external-controller",
    "external-ui",
    "secret",
    "mode",
    "ipv6",
    "tcp-concurrent",
    "unified-delay",
    "find-process-mode",
    "global-client-fingerprint",
    "geodata-mode",
    "geodata-loader",
    "geo-auto-update",
    "geo-update-interval",
    "geox-url",
    "profile",
    "keep-alive-idle",
    "keep-alive-interval",
    "port",
    "socks-port",
    "redir-port",
    "tproxy-port",
];

#[derive(Debug)]
pub enum ConvertError {
    UnsupportedProxy(String),
    UnsupportedProxyOption {
        field: &'static str,
        detail: String,
    },
    InvalidGroup(String),
    UnsupportedGroup(String),
    UnsupportedRule(String),
    NoProxies,
    Parse(String),
    /// #593：顶层字段无法等价转换——明确拒绝，不静默丢语义。
    UnsupportedFields {
        fields: String,
        hint: String,
    },
}

impl std::fmt::Display for ConvertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedProxy(kind) => write!(
                f,
                "{}",
                crate::trf!("不支持的代理类型：{kind}", "Unsupported proxy type: {kind}")
            ),
            Self::UnsupportedProxyOption { detail, .. } => write!(
                f,
                "{}",
                crate::trf!("解析失败：{detail}", "Parse failed: {detail}")
            ),
            Self::InvalidGroup(msg) | Self::UnsupportedGroup(msg) => f.write_str(msg),
            Self::UnsupportedRule(rule) => write!(
                f,
                "{}",
                crate::trf!("不支持的规则类型：{rule}", "Unsupported rule type: {rule}")
            ),
            Self::NoProxies => f.write_str(tr(
                "配置缺少 proxies 段",
                "Configuration is missing `proxies`",
            )),
            Self::Parse(msg) => write!(
                f,
                "{}",
                crate::trf!("解析失败：{msg}", "Parse failed: {msg}")
            ),
            Self::UnsupportedFields { fields, hint } => write!(
                f,
                "{}",
                crate::trf!(
                    "切换到 sing-box 会丢失以下配置的解析语义：{fields}。{hint}",
                    "Switching to sing-box would drop resolution semantics for: {fields}. {hint}"
                )
            ),
        }
    }
}

impl std::error::Error for ConvertError {}

impl From<serde_yaml::Error> for ConvertError {
    fn from(e: serde_yaml::Error) -> Self {
        Self::Parse(e.to_string())
    }
}

impl From<serde_json::Error> for ConvertError {
    fn from(e: serde_json::Error) -> Self {
        Self::Parse(format!("json: {e}"))
    }
}

/// sing-box 版本锁定（升级走 PR 审查）。
pub const SINGBOX_VERSION: &str = "1.14.2";
const MIHOMO_DEFAULT_TEST_URL: &str = "https://www.gstatic.com/generate_204";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClashProxy {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    server: String,
    port: u16,
    #[serde(default)]
    cipher: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    alter_id: Option<i64>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default, rename = "tls")]
    tls: Option<bool>,
    #[serde(default)]
    network: Option<String>,
    #[serde(default)]
    udp: Option<bool>,
    #[serde(default, rename = "sni")]
    server_name: Option<String>,
    #[serde(default, rename = "skip-cert-verify")]
    skip_cert_verify: Option<bool>,
    #[serde(default, rename = "ws-opts")]
    ws_opts: Option<Value>,
    #[serde(default, rename = "servername")]
    ws_server_name: Option<String>,
    #[serde(default, rename = "alterId")]
    clash_alter_id: Option<i64>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClashGroup {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    proxies: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    interval: Option<Value>,
    /// 保留原值，在 url-test 转换时连同组名校验类型、范围和零值语义（#489）。
    #[serde(default)]
    tolerance: Option<Value>,
    /// #500：以下行为字段必须等价映射或显式拒绝，禁止静默丢弃。
    #[serde(default, rename = "include-all-proxies")]
    include_all_proxies: bool,
    /// include-all 含提供者节点，转换器无法等价展开成员集合。
    #[serde(default, rename = "include-all")]
    include_all: bool,
    #[serde(default, rename = "use")]
    use_providers: Vec<String>,
    #[serde(default)]
    filter: Option<String>,
    #[serde(default, rename = "disable-udp")]
    disable_udp: Option<bool>,
    #[serde(default, rename = "expected-status")]
    expected_status: Option<Value>,
    #[serde(default)]
    lazy: Option<bool>,
    #[serde(default, rename = "default-selected")]
    default_selected: Option<Value>,
    #[serde(flatten)]
    other_fields: BTreeMap<String, Value>,
}

/// #593：顶层语义兼容门禁。转换器当前只等价处理节点/组/规则/规则集；
/// 以下顶层字段携带解析语义（DNS 出口、内网域名映射、嗅探、TUN），
/// 静默丢弃会让「切换成功」改变解析行为（DNS 泄漏/内网解析失败）——
/// 明确拒绝并保持旧配置/运行内核，错误只报字段名，不回显值
/// （内网地址可能敏感）。后续逐项扩充等价子集时放宽。
fn check_unsupported_top_level(doc: &Value) -> Result<(), ConvertError> {
    let mut unsupported: Vec<&'static str> = Vec::new();

    // DNS 段整体拒绝：nameserver/默认上游/fake-ip/ipv6 语义均无法证明等价
    // （转换器生成固定 8.8.8.8/223.5.5.5——企业/家庭内网 DNS 会被绕开）。
    let dns = doc.get("dns");
    if dns.is_some_and(|v| !v.is_null()) {
        unsupported.push(tr(
            "dns（自定义 DNS 上游与分域名解析）",
            "dns (custom DNS upstreams & domain routing)",
        ));
    }
    // 空 hosts 不携带映射；其余类型必须拒绝，避免把损坏配置当成空映射。
    if let Some(hosts) = doc.get("hosts").filter(|value| !value.is_null()) {
        if !hosts.as_object().is_some_and(|mapping| mapping.is_empty()) {
            unsupported.push(tr("hosts（本地域名映射）", "hosts (local host mappings)"));
        }
    }
    for (key, zh, en) in [
        (
            "sniffer",
            "sniffer（域名嗅探）",
            "sniffer (domain sniffing)",
        ),
        (
            "tun",
            "tun（内核自带 TUN 配置）",
            "tun (inline core TUN config)",
        ),
    ] {
        let inactive = match doc.get(key) {
            None | Some(Value::Null) => true,
            Some(Value::Object(section)) => {
                matches!(section.get("enable"), None | Some(Value::Bool(false)))
            }
            _ => false,
        };
        if !inactive {
            unsupported.push(tr(zh, en));
        }
    }

    if unsupported.is_empty() {
        return Ok(());
    }
    Err(ConvertError::UnsupportedFields {
        fields: unsupported.join(tr("、", ", ")),
        hint: tr(
            "请保持 mihomo 内核，或在订阅中移除这些段后重试",
            "Keep using mihomo, or remove these sections from the profile and retry",
        )
        .to_string(),
    })
}

/// Clash YAML → sing-box JSON（pretty）。
/// `dns`：DNS 设置（#598）——Custom 模式下用户上游替换内置默认
/// （proxy-dns 经主出站 / local-dns 直连拨号）；None 或 Inherit 保持现状。
pub fn convert_to_singbox(
    clash_yaml: &str,
    mixed_port: u16,
    allow_lan: bool,
    dns: Option<&crate::dns_settings::DnsSettings>,
) -> Result<String, ConvertError> {
    convert_to_singbox_with_report(clash_yaml, mixed_port, allow_lan, dns).map(|r| r.config)
}

/// Clash YAML → sing-box JSON（pretty）与分层脱敏诊断。
///
/// - 顶层 `dns`/`hosts`/`sniffer`/`tun` 仍维持 #593 硬门禁。
/// - 遇到单个不支持的节点/选项时，**绝不剥离安全字段保留节点**，而是整节点隔离并记录
///   `Warning`，随后从策略组中裁剪成员并级联移除空组；若所有节点均不可用，或有规则/`MATCH`
///   仍引用被移除的节点/空组，则硬失败。
/// - 对无语义风险的 mihomo 顶层键记录 `Info`。
pub fn convert_to_singbox_with_report(
    clash_yaml: &str,
    mixed_port: u16,
    allow_lan: bool,
    dns: Option<&crate::dns_settings::DnsSettings>,
) -> Result<SingboxConversion, ConvertError> {
    let doc: Value = crate::yaml_util::parse_yaml_as_json(clash_yaml)
        .map_err(|e| ConvertError::Parse(format!("yaml: {e}")))?;

    check_unsupported_top_level(&doc)?;

    let mut diagnostics = Vec::new();
    for &key in BENIGN_TOP_LEVEL_KEYS {
        if doc.get(key).is_some_and(|v| !v.is_null()) {
            push_diagnostic(
                &mut diagnostics,
                DiagnosticSeverity::Info,
                "singbox.benign_field_ignored",
                key,
            );
        }
    }

    let proxies: Vec<ClashProxy> =
        serde_json::from_value(doc.get("proxies").cloned().ok_or(ConvertError::NoProxies)?)
            .map_err(|e| ConvertError::Parse(format!("proxies: {e}")))?;

    // 组解析必须严格：过去 unwrap_or_default 会把整段解析失败静默成
    // 「没有组」，生成丢组的配置（#489 同源的静默降级问题）。
    let groups: Vec<ClashGroup> = match doc.get("proxy-groups") {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| ConvertError::Parse(format!("proxy-groups: {e}")))?,
        None => vec![],
    };

    // 已声明的出站 tag = 内建 DIRECT + 不重复的节点 + 不重复的组；
    // 禁止空名、重复名或占用保留名 DIRECT/REJECT（避免 sing-box 重复 tag 启动失败）。
    let mut original_declared: BTreeSet<String> = BTreeSet::new();
    original_declared.insert("DIRECT".into());
    for p in &proxies {
        if p.name.is_empty() || p.name == "REJECT" {
            return Err(ConvertError::Parse(crate::trf!(
                "节点名「{}」保留或为空，不能作为出站标识",
                "Proxy name \"{}\" is empty or reserved",
                p.name
            )));
        }
        if !original_declared.insert(p.name.clone()) {
            return Err(ConvertError::Parse(crate::trf!(
                "重复的节点名称或与保留出站重名「{}」",
                "Duplicate or reserved proxy name \"{}\"",
                p.name
            )));
        }
    }
    for g in &groups {
        if g.name.is_empty() || g.name == "REJECT" {
            return Err(ConvertError::InvalidGroup(crate::trf!(
                "策略组名「{}」保留或为空",
                "Policy group name \"{}\" is empty or reserved",
                g.name
            )));
        }
        if !original_declared.insert(g.name.clone()) {
            return Err(ConvertError::InvalidGroup(crate::trf!(
                "重复的策略组名「{}」",
                "Duplicate policy group name \"{}\"",
                g.name
            )));
        }
    }

    // 在裁剪前先校验原始组定义不存在空组或拼写错误/未知成员。
    let original_proxy_count = proxies.len();
    for g in &groups {
        if g.proxies.is_empty() && !g.include_all_proxies {
            return Err(ConvertError::InvalidGroup(crate::trf!(
                "策略组「{}」没有成员",
                "Policy group \"{}\" has no members",
                g.name
            )));
        }
        for member in &g.proxies {
            if !original_declared.contains(member) {
                return Err(ConvertError::InvalidGroup(crate::trf!(
                    "策略组「{}」引用了不存在的成员「{}」",
                    "Policy group \"{}\" references unknown member \"{}\"",
                    g.name,
                    member
                )));
            }
        }
    }

    let rules = match doc.get("rules") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(other) => {
            return Err(ConvertError::Parse(crate::trf!(
                "rules 段类型错误：期望列表，实际 {}",
                "Invalid `rules` section type: expected list, got {}",
                value_type(other)
            )));
        }
    };

    // ---- proxies（单节点隔离：不剥离安全字段保留节点） ----
    let mut outbounds: Vec<Value> = Vec::new();
    let mut usable_proxy_names: Vec<String> = Vec::new();
    let mut usable_proxy_set: BTreeSet<String> = BTreeSet::new();
    let mut skipped_proxy_names: BTreeSet<String> = BTreeSet::new();
    let mut first_proxy_error: Option<ConvertError> = None;
    for p in &proxies {
        match proxies::convert_proxy(p) {
            Ok(outbound) => {
                usable_proxy_names.push(p.name.clone());
                usable_proxy_set.insert(p.name.clone());
                outbounds.push(outbound);
            }
            Err(err) => {
                let subject = match &err {
                    ConvertError::UnsupportedProxy(kind) => kind.as_str(),
                    ConvertError::UnsupportedProxyOption { field, .. } => *field,
                    _ => p.kind.as_str(),
                };
                push_diagnostic(
                    &mut diagnostics,
                    DiagnosticSeverity::Warning,
                    "singbox.proxy_skipped",
                    subject,
                );
                skipped_proxy_names.insert(p.name.clone());
                if first_proxy_error.is_none() {
                    first_proxy_error = Some(err);
                }
            }
        }
    }
    let skipped_proxies = skipped_proxy_names.len();
    if !proxies.is_empty() && usable_proxy_names.is_empty() {
        return Err(first_proxy_error.unwrap_or(ConvertError::NoProxies));
    }

    // mihomo v1.19.32 sorts the declared proxy names before expanding group members.
    usable_proxy_names.sort_unstable();

    // ---- groups（裁剪失效节点并级联移除被掏空的策略组） ----
    let mut emptied_groups: BTreeSet<String> = BTreeSet::new();
    let mut active_indices: Vec<usize> = (0..groups.len()).collect();
    loop {
        let mut changed = false;
        let mut still_active = Vec::with_capacity(active_indices.len());
        for idx in active_indices {
            let g = &groups[idx];
            let explicit_kept = g
                .proxies
                .iter()
                .filter(|m| !skipped_proxy_names.contains(*m) && !emptied_groups.contains(*m))
                .count();
            let effective_count = explicit_kept
                + if g.include_all_proxies {
                    usable_proxy_names.len()
                } else {
                    0
                };
            // 若原配置本身就是空的 include-all-proxies 组，保留给 convert_group 报原错。
            let originally_empty_include_all =
                g.include_all_proxies && g.proxies.is_empty() && original_proxy_count == 0;
            if effective_count == 0 && !originally_empty_include_all {
                emptied_groups.insert(g.name.clone());
                push_diagnostic(
                    &mut diagnostics,
                    DiagnosticSeverity::Warning,
                    "singbox.group_emptied",
                    "proxy-group",
                );
                changed = true;
            } else {
                still_active.push(idx);
            }
        }
        active_indices = still_active;
        if !changed {
            break;
        }
    }

    let mut live_declared: BTreeSet<String> = BTreeSet::new();
    live_declared.insert("DIRECT".into());
    live_declared.extend(usable_proxy_set.iter().cloned());
    for &idx in &active_indices {
        live_declared.insert(groups[idx].name.clone());
    }

    // 规则在裁剪后校验：指向已跳过节点或已掏空组的规则/MATCH 必须硬失败。
    let (route_rules, final_out, match_is_reject) = rules::convert_rules(rules, &live_declared)?;

    let mut first_active_group: Option<&str> = None;
    for &idx in &active_indices {
        let g = &groups[idx];
        let mut pruned = g.clone();
        pruned.proxies = g
            .proxies
            .iter()
            .filter(|m| !skipped_proxy_names.contains(*m) && !emptied_groups.contains(*m))
            .cloned()
            .collect();
        let was_pruned = pruned.proxies.len() < g.proxies.len()
            || (g.include_all_proxies && usable_proxy_names.len() < original_proxy_count);
        if was_pruned {
            push_diagnostic(
                &mut diagnostics,
                DiagnosticSeverity::Warning,
                "singbox.group_pruned",
                "proxy-group",
            );
        }
        outbounds.push(groups::convert_group(
            &pruned,
            &live_declared,
            &usable_proxy_names,
        )?);
        if first_active_group.is_none() {
            first_active_group = Some(g.name.as_str());
        }
    }
    outbounds.push(json!({
        "type": "direct", "tag": "DIRECT"
    }));
    // sing-box 1.13+ 已移除 legacy block 出站；所有 REJECT 改为路由规则的 `"action": "reject"`。
    // 当 MATCH,REJECT 时，DNS 代理上游与远程规则集下载不得绕行到 REJECT，回落首选策略组或 DIRECT。
    let detour_out = if match_is_reject {
        first_active_group.unwrap_or("DIRECT")
    } else {
        final_out.as_str()
    };

    // 引用到的规则集 → remote 定义：sing-box 自行下载、缓存进 cache.db 并周期更新。
    // URL 走 gh-proxy 镜像（CN 直连 raw.githubusercontent 不可达）；下载绕行
    // 跟随 MATCH 主出站（DIRECT 时省略 = 直连）。
    let mut seen_sets = std::collections::BTreeSet::new();
    let rule_set_defs: Vec<Value> = route_rules
        .iter()
        .flat_map(|r| {
            r.get("rule_set")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|t| t.as_str().map(String::from))
        .filter(|t| seen_sets.insert(t.clone()))
        .map(|tag| rules::srs_def(&tag, detour_out))
        .collect::<Result<Vec<_>, _>>()?;

    // ---- 组装 ----
    let bind = if allow_lan { "::" } else { "127.0.0.1" };
    // 代理解析的 DNS 出口跟随可用主出站；指向 DIRECT 或省略 detour 都等于
    // 直连解析（sing-box 拒绝「detour 到空 direct 出站」）。
    // #598：自定义 DNS 时用户上游替换内置默认（代理业务带 detour、
    // 直连业务直连拨号）；沿用订阅/缺省保持内置（订阅自带 DNS 已被
    // 顶层守卫拒绝，无法证明等价）。
    if let Some(dns) = dns {
        crate::dns_settings::validate_for_engine(dns, crate::Engine::SingBox)
            .map_err(ConvertError::Parse)?;
    }
    let custom = dns.filter(|d| d.mode == crate::dns_settings::DnsMode::Custom);
    let mut dns_servers = if let Some(d) = custom {
        let proxy = crate::dns_settings::parse_upstream(&d.proxy_nameservers[0])
            .map_err(ConvertError::Parse)?;
        let direct = crate::dns_settings::parse_upstream(&d.direct_nameservers[0])
            .map_err(ConvertError::Parse)?;
        let mut proxy_server =
            crate::dns_settings::upstream_singbox_json(&proxy, "proxy-dns", None);
        // Resolve a DoH/DoT hostname via the IP-based direct resolver, never itself.
        if proxy.server.parse::<std::net::IpAddr>().is_err() {
            proxy_server["domain_resolver"] = json!("local-dns");
        }
        vec![
            proxy_server,
            crate::dns_settings::upstream_singbox_json(&direct, "local-dns", None),
        ]
    } else {
        vec![
            json!({ "type": "https", "tag": "proxy-dns", "server": "8.8.8.8" }),
            json!({ "type": "udp", "tag": "local-dns", "server": "223.5.5.5" }),
        ]
    };
    if detour_out != "DIRECT" {
        dns_servers[0]["detour"] = json!(detour_out);
    }
    let mut cfg = json!({
        "log": { "level": "info", "timestamp": true },
        "dns": {
            "servers": dns_servers,
            "final": "proxy-dns",
            "strategy": "prefer_ipv4"
        },
        "inbounds": [
            {
                "type": "mixed",
                "tag": "mixed-in",
                "listen": bind,
                "listen_port": mixed_port
            }
        ],
        "outbounds": outbounds,
        "route": {
            "rules": route_rules,
            "final": final_out,
            "auto_detect_interface": true,
            // 1.12+ 域名解析出口：替代已移除的 DNS 规则 outbound 匹配项
            "default_domain_resolver": "local-dns"
        },
        "experimental": {
            "cache_file": { "enabled": true, "store_fakeip": false }
        }
    });
    if !rule_set_defs.is_empty() {
        cfg["route"]["rule_set"] = json!(rule_set_defs);
    }
    Ok(SingboxConversion {
        config: serde_json::to_string_pretty(&cfg)?,
        diagnostics,
        skipped_proxies,
    })
}

fn value_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[path = "singbox_convert_groups.rs"]
mod groups;
#[path = "singbox_convert_proxies.rs"]
mod proxies;
#[path = "singbox_convert_rules.rs"]
mod rules;

pub use rules::{
    extract_managed_srs_rule_sets, localize_srs_rule_sets, srs_mirror_urls, srs_relative_path,
    ManagedSrsRuleSet, SrsMirror, SRS_MIRRORS,
};

#[cfg(test)]
#[path = "singbox_convert_tests.rs"]
mod tests;
