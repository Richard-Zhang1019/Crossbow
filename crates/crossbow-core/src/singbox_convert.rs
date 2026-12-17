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

use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug)]
pub enum ConvertError {
    UnsupportedProxy(String),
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
    let doc: Value = crate::yaml_util::parse_yaml_as_json(clash_yaml)
        .map_err(|e| ConvertError::Parse(format!("yaml: {e}")))?;

    check_unsupported_top_level(&doc)?;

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
    let mut declared: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    declared.insert("DIRECT".into());
    for p in &proxies {
        if p.name.is_empty() || p.name == "REJECT" {
            return Err(ConvertError::Parse(crate::trf!(
                "节点名「{}」保留或为空，不能作为出站标识",
                "Proxy name \"{}\" is empty or reserved",
                p.name
            )));
        }
        if !declared.insert(p.name.clone()) {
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
        if !declared.insert(g.name.clone()) {
            return Err(ConvertError::InvalidGroup(crate::trf!(
                "重复的策略组名「{}」",
                "Duplicate policy group name \"{}\"",
                g.name
            )));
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
    let (route_rules, final_out, match_is_reject) = rules::convert_rules(rules, &declared)?;

    // ---- outbounds ----
    let mut outbounds: Vec<Value> = Vec::new();
    for p in &proxies {
        outbounds.push(proxies::convert_proxy(p)?);
    }
    // mihomo v1.19.32 sorts the declared proxy names before expanding group members.
    let mut all_proxy_names: Vec<_> = proxies.iter().map(|p| p.name.clone()).collect();
    all_proxy_names.sort_unstable();
    for g in &groups {
        outbounds.push(groups::convert_group(g, &declared, &all_proxy_names)?);
    }
    outbounds.push(json!({
        "type": "direct", "tag": "DIRECT"
    }));
    // sing-box 1.13+ 已移除 legacy block 出站；所有 REJECT 改为路由规则的 `"action": "reject"`。
    // 当 MATCH,REJECT 时，DNS 代理上游与远程规则集下载不得绕行到 REJECT，回落首选策略组或 DIRECT。
    let detour_out = if match_is_reject {
        groups.first().map(|g| g.name.as_str()).unwrap_or("DIRECT")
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
    Ok(serde_json::to_string_pretty(&cfg)?)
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
