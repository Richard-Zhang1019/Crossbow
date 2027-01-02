//! 运行时配置注入：渲染后的订阅配置 + 壳层运行时参数 → 交给内核的最终文件。
//!
//! 运行时参数（端口/控制器/日志级别）始终覆盖订阅内容，避免机场配置里的
//! 端口/控制器设置干扰本地控制。普通 mihomo 使用私有 IPC（Unix socket /
//! Named Pipe）；`sing-box`（`clash_api` 仅支持 TCP）与特权服务托管内核保留
//! `127.0.0.1` TCP + 强制 secret。
//!
//! 两个引擎两种格式：mihomo 走 YAML 合并；sing-box 输入输出都是 JSON，
//! 控制器经 experimental.clash_api（Clash 兼容 API）注入。

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_yaml::{Mapping, Value};

use crate::model::Engine;
use crate::override_patch::apply_merge;

/// 外部控制器端点。三种形态无条件编译，便于各平台单测 YAML 注入逻辑。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ControllerEndpoint {
    Unix { path: String },
    NamedPipe { name: String },
    Tcp { port: u16 },
}

impl ControllerEndpoint {
    pub fn tcp_port(&self) -> Option<u16> {
        match self {
            Self::Tcp { port } => Some(*port),
            Self::Unix { .. } | Self::NamedPipe { .. } => None,
        }
    }

    pub fn unix_path(&self) -> Option<&Path> {
        match self {
            Self::Unix { path } => Some(Path::new(path)),
            Self::NamedPipe { .. } | Self::Tcp { .. } => None,
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::Unix { path } => format!("unix:{path}"),
            Self::NamedPipe { name } => format!("pipe:{name}"),
            Self::Tcp { port } => format!("tcp:127.0.0.1:{port}"),
        }
    }
}

/// 局域网代理鉴权凭据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanAuth {
    pub username: String,
    pub password: String,
}

/// 壳层决定并传给内核的运行时参数。
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    /// 引擎（决定注入格式与键名）。
    pub engine: Engine,
    /// HTTP + SOCKS5 混合监听端口。
    pub mixed_port: u16,
    /// 是否允许局域网（false 时绑定 127.0.0.1）。
    pub allow_lan: bool,
    /// 开启局域网时注入的代理鉴权凭据；`None` 表示用户已显式关闭鉴权。
    pub lan_auth: Option<LanAuth>,
    /// 开启局域网时允许的来源网段（空时使用默认私网段；始终自动包含本机回环）。
    pub lan_allowed_ips: Vec<String>,
    /// 显式控制器端点（优先于 `controller_port`）。
    pub controller: Option<ControllerEndpoint>,
    /// External Controller 监听端口（仅 127.0.0.1，向后兼容旧调用方/测试）。
    pub controller_port: u16,
    /// External Controller 访问密钥。
    pub controller_secret: String,
    /// 内核日志级别：debug / info / warning / error / silent。
    pub log_level: String,
    /// TUN 模式（内核创建 utun 接管全局流量）。
    pub tun_enable: bool,
    /// 物理网络存在原生 IPv6 默认路由。false 时 TUN 不注入 inet6 地址/
    /// 分流路由，dns.ipv6 同步关闭（AAAA 过滤）——DIRECT 的 v6 目的地在
    /// v4-only 网络上必然 no route to host（#136 实测）。未探测的平台
    /// 保持 true（现双栈行为）。
    pub native_ipv6: bool,
    /// #532：unified-delay 测延迟去握手；由设置页控制，可关闭。
    pub unified_delay: bool,
}

impl RuntimeConfig {
    /// 解析最终生效的控制器端点；`controller` 优先，其次回退 `controller_port`。
    pub fn effective_controller(&self) -> Option<ControllerEndpoint> {
        self.controller.clone().or_else(|| {
            (self.controller_port != 0).then_some(ControllerEndpoint::Tcp {
                port: self.controller_port,
            })
        })
    }

    /// 局域网设备实际连接的代理端口：`sing-box` 鉴权开启时使用独立 `lan-in` 端口以保持本机回环免认证。
    pub fn effective_lan_port(&self) -> u16 {
        if self.engine == Engine::SingBox && self.allow_lan && self.lan_auth.is_some() {
            crate::model::singbox_lan_port(self.mixed_port)
        } else {
            self.mixed_port
        }
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            engine: Engine::Mihomo,
            mixed_port: 7897,
            allow_lan: false,
            lan_auth: None,
            lan_allowed_ips: Vec::new(),
            controller: None,
            controller_port: 0, // 0 = 由调用方分配空闲端口
            controller_secret: String::new(),
            log_level: "info".into(),
            tun_enable: false,
            native_ipv6: true,
            unified_delay: true,
        }
    }
}

/// 注入运行时参数，返回最终配置字符串。无有效控制器端点时跳过控制器注入。
pub fn apply_runtime(base: &str, rt: &RuntimeConfig) -> Result<String, String> {
    match rt.engine {
        Engine::SingBox => apply_runtime_singbox(base, rt),
        Engine::Mihomo => apply_runtime_mihomo(base, rt),
    }
}

fn apply_runtime_mihomo(base_yaml: &str, rt: &RuntimeConfig) -> Result<String, String> {
    let mut patch = Mapping::new();
    patch.insert(Value::from("mixed-port"), Value::from(rt.mixed_port));
    patch.insert(Value::from("allow-lan"), Value::from(rt.allow_lan));
    // #532：统一延迟（unified-delay）——测延迟发两次请求取差值，扣除
    // TLS/协议握手开销，让 SS 与 VMess+TLS、Hysteria2 等不同协议节点的
    // 延迟数字横向可比（订阅是否自带该字段不再影响测速语义）。
    // tcp-concurrent 同为测速体验补齐（并发握手取最优路径）。
    patch.insert(Value::from("unified-delay"), Value::from(rt.unified_delay));
    patch.insert(Value::from("tcp-concurrent"), Value::from(true));
    patch.insert(
        Value::from("bind-address"),
        Value::from(if rt.allow_lan { "*" } else { "127.0.0.1" }),
    );
    patch.insert(Value::from("mode"), Value::from("rule"));
    patch.insert(Value::from("log-level"), Value::from(rt.log_level.as_str()));
    if rt.tun_enable {
        // mihomo 内置 sing-tun：gVisor 网栈 + 自动路由；TUN 必须配 DNS（fake-ip）。
        // 覆盖默认路由时保留本机物理网关，睡眠唤醒或出口断开时可继续管理路由。
        let mut tun = Mapping::new();
        tun.insert(Value::from("enable"), Value::from(true));
        tun.insert(Value::from("stack"), Value::from("gvisor"));
        // Windows：固定 wintun 设备名，共存检测以 Crossbow 排除自家适配器（#81/#82）
        #[cfg(target_os = "windows")]
        tun.insert(Value::from("device"), Value::from("Crossbow"));
        tun.insert(Value::from("auto-route"), Value::from(true));
        tun.insert(Value::from("auto-redirect"), Value::from(true));
        tun.insert(Value::from("auto-detect-interface"), Value::from(true));
        // 显式双栈：mihomo 默认的 inet6 地址存在但 macOS 上 auto-route 不会
        // 自动装 v6 路由（实测 IPv6 被阻断）——补 inet6 地址 + 分流路由，
        // 对齐 sing-box inbound 的双栈行为（#21 实测 / #59）。
        // 仅在物理网络有原生 v6 时注入（#136）：v4-only 网络上 DIRECT 的
        // v6 目的地从物理网卡发不出去（no route to host），吸进隧道只会
        // 白等一轮 + warning 刷屏；走代理的 v6 由远端节点出口，不受影响。
        if rt.native_ipv6 {
            tun.insert(
                Value::from("inet6-address"),
                Value::Sequence(vec![Value::from("fdfe:dcba:9876::1/126")]),
            );
            tun.insert(
                Value::from("inet6-route-address"),
                Value::Sequence(vec![Value::from("::/1"), Value::from("8000::/1")]),
            );
            // v6 侧排除本地段（对齐 v4 的 route-exclude-address）：::/1+8000::/1
            // 覆盖全部 v6 空间，不排除会把链路本地/ULA/组播吸进隧道，
            // 路由器管理页、NAS 等 v6 本地访问会断。
            tun.insert(
                Value::from("inet6-route-exclude-address"),
                Value::Sequence(vec![
                    Value::from("fe80::/10"),
                    Value::from("fc00::/7"),
                    Value::from("ff00::/8"),
                ]),
            );
        }
        // 私网全段豁免（#145）：100.64/10 是 CGNAT/Tailscale tailnet 段，
        // 不排除会被吸进隧道后落到兜底规则走代理，tailnet/内网全部不可达
        tun.insert(
            Value::from("route-exclude-address"),
            Value::Sequence(vec![
                Value::from("192.168.0.0/16"),
                Value::from("100.64.0.0/10"),
                Value::from("10.0.0.0/8"),
                Value::from("172.16.0.0/12"),
                Value::from("169.254.0.0/16"),
            ]),
        );
        // Mihomo defaults macOS dns-mode to disabled, so hijacking port 53
        // alone does not make the system resolver use the TUN. Native mode
        // points system DNS at the TUN address; dns-hijack also catches
        // standard DNS requests arriving from other interfaces.
        tun.insert(Value::from("dns-mode"), Value::from("native"));
        tun.insert(
            Value::from("dns-hijack"),
            Value::Sequence(vec![Value::from("any:53"), Value::from("tcp://any:53")]),
        );
        let mut dns = Mapping::new();
        dns.insert(Value::from("enable"), Value::from(true));
        dns.insert(Value::from("enhanced-mode"), Value::from("fake-ip"));
        // AAAA 记录默认被过滤（ipv6: false）——浏览器拿不到 v6 地址，
        // 双栈隧道形同虚设；打开后 AAAA 经 fake-ip/tun 走节点。
        // 与 inet6 路由同门控：无原生 v6 时过滤 AAAA，应用拿不到 v6 地址
        // 连试都不会试（#136）。
        dns.insert(Value::from("ipv6"), Value::from(rt.native_ipv6));
        patch.insert(Value::from("tun"), Value::Mapping(tun));
        patch.insert(Value::from("dns"), Value::Mapping(dns));
        // 域名嗅探（#331 后续）：客户端可能拿到被污染的真实解析（内核 DNS
        // 卡死期间 fallback、或应用自带解析），连接会按污染 IP 直连——证书
        // 不匹配/超时。SNI/Host 嗅探 + override-destination 让 mihomo 从
        // 握手恢复真实域名，按域名走规则并在节点侧干净解析，污染 IP 无害化。
        let mut sniff = Mapping::new();
        sniff.insert(Value::from("enable"), Value::from(true));
        sniff.insert(Value::from("override-destination"), Value::from(true));
        sniff.insert(Value::from("force-dns-mapping"), Value::from(true));
        sniff.insert(Value::from("parse-pure-ip"), Value::from(true));
        let mut sniff_tls = Mapping::new();
        sniff_tls.insert(
            Value::from("ports"),
            Value::Sequence(vec![Value::from(443), Value::from(8443)]),
        );
        let mut sniff_http = Mapping::new();
        sniff_http.insert(
            Value::from("ports"),
            Value::Sequence(vec![Value::from(80), Value::from("8080-8880")]),
        );
        sniff_http.insert(Value::from("override-destination"), Value::from(true));
        let mut sniff_protocols = Mapping::new();
        sniff_protocols.insert(Value::from("TLS"), Value::Mapping(sniff_tls));
        sniff_protocols.insert(Value::from("HTTP"), Value::Mapping(sniff_http));
        sniff.insert(Value::from("sniff"), Value::Mapping(sniff_protocols));
        patch.insert(Value::from("sniffer"), Value::Mapping(sniff));
    }
    // 节点选择持久化：内核侧记住手工选择（等价「固定节点」），重启不丢。
    let mut profile = Mapping::new();
    profile.insert(Value::from("store-selected"), Value::from(true));
    patch.insert(Value::from("profile"), Value::from(profile));
    let controller = rt.effective_controller();
    if let Some(ControllerEndpoint::NamedPipe { name }) = &controller {
        if !name.starts_with(r"\\.\pipe\") {
            return Err(format!(
                "invalid Windows named pipe controller path: {name}"
            ));
        }
    }
    let patch_yaml = serde_yaml::to_string(&Value::Mapping(patch)).map_err(|e| e.to_string())?;
    let merged = apply_merge(base_yaml, &patch_yaml).map_err(|e| e.to_string())?;
    let merged = if rt.tun_enable {
        crate::privileged_policy::sanitize_privileged_mihomo(&merged)?
    } else {
        merged
    };
    let merged = apply_mihomo_controller(merged, controller.as_ref(), &rt.controller_secret)?;
    let merged = apply_mihomo_lan_security(merged, rt)?;
    if rt.tun_enable {
        inject_private_direct_rules(merged)
    } else {
        Ok(merged)
    }
}

fn lan_allowed_cidrs_with_loopback(custom: &[String]) -> Result<Vec<String>, String> {
    let base = if custom.is_empty() {
        crate::model::effective_lan_allowed_ips(&[])
    } else {
        crate::model::normalize_lan_allowed_ips(custom)?
    };
    let mut out = vec!["127.0.0.1/32".to_string(), "::1/128".to_string()];
    for cidr in base {
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&cidr))
        {
            out.push(cidr);
        }
    }
    Ok(out)
}

fn apply_mihomo_lan_security(merged: String, rt: &RuntimeConfig) -> Result<String, String> {
    let mut root: Value = crate::yaml_util::parse_yaml(&merged).map_err(|e| e.to_string())?;
    let Some(map) = root.as_mapping_mut() else {
        return Err("mihomo config must be a YAML mapping".into());
    };
    for key in [
        "authentication",
        "skip-auth-prefixes",
        "lan-allowed-ips",
        "lan-disallowed-ips",
    ] {
        map.remove(Value::from(key));
    }
    if rt.allow_lan {
        let allowed = lan_allowed_cidrs_with_loopback(&rt.lan_allowed_ips)?;
        map.insert(
            Value::from("lan-allowed-ips"),
            Value::Sequence(allowed.into_iter().map(Value::from).collect()),
        );
        if let Some(auth) = &rt.lan_auth {
            crate::model::validate_lan_credentials(&auth.username, &auth.password)?;
            map.insert(
                Value::from("authentication"),
                Value::Sequence(vec![Value::from(format!(
                    "{}:{}",
                    auth.username, auth.password
                ))]),
            );
            map.insert(
                Value::from("skip-auth-prefixes"),
                Value::Sequence(vec![Value::from("127.0.0.1/32"), Value::from("::1/128")]),
            );
        }
    }
    serde_yaml::to_string(&root).map_err(|e| e.to_string())
}

fn validate_tcp_controller(port: u16, secret: &str) -> Result<(), String> {
    if port < 1024 {
        return Err("TCP controller port must be >= 1024".into());
    }
    if secret.is_empty() || secret.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err("TCP controller requires a non-empty ASCII secret without whitespace".into());
    }
    Ok(())
}

/// 显式清除订阅自带的所有控制器键，再按运行策略写入唯一端点，
/// 避免远程订阅的 `external-controller` 在 Unix/Pipe 模式下继续暴露 TCP 端口。
fn apply_mihomo_controller(
    merged: String,
    controller: Option<&ControllerEndpoint>,
    secret: &str,
) -> Result<String, String> {
    let mut root: Value = crate::yaml_util::parse_yaml(&merged).map_err(|e| e.to_string())?;
    let Some(map) = root.as_mapping_mut() else {
        return Err("mihomo config must be a YAML mapping".into());
    };
    for key in [
        "external-controller",
        "external-controller-unix",
        "external-controller-pipe",
        "external-controller-tls",
        "secret",
    ] {
        map.remove(Value::from(key));
    }
    match controller {
        Some(ControllerEndpoint::Unix { path }) => {
            map.insert(
                Value::from("external-controller-unix"),
                Value::from(path.as_str()),
            );
        }
        Some(ControllerEndpoint::NamedPipe { name }) => {
            map.insert(
                Value::from("external-controller-pipe"),
                Value::from(name.as_str()),
            );
        }
        Some(ControllerEndpoint::Tcp { port }) => {
            validate_tcp_controller(*port, secret)?;
            map.insert(
                Value::from("external-controller"),
                Value::from(format!("127.0.0.1:{port}")),
            );
            map.insert(Value::from("secret"), Value::from(secret));
        }
        None => {}
    }
    serde_yaml::to_string(&root).map_err(|e| e.to_string())
}

/// 私网直连兜底规则（#145 / #757）：仅在 TUN 启用时注入，并插在首个 `MATCH`/`FINAL`
/// 兜底规则之前，避免 tailnet/内网流量落入订阅兜底代理，同时不越权覆盖用户显式配置
/// 的进程规则、用户规则、规则集或覆写规则。
const PRIVATE_DIRECT_RULES: [&str; 4] = [
    "IP-CIDR,100.64.0.0/10,DIRECT,no-resolve",
    "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
    "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
    "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
];

fn is_catch_all_rule(rule: &Value) -> bool {
    let Some(text) = rule.as_str() else {
        return false;
    };
    let kind = text.split(',').next().unwrap_or("").trim();
    kind.eq_ignore_ascii_case("MATCH") || kind.eq_ignore_ascii_case("FINAL")
}

fn inject_private_direct_rules(merged: String) -> Result<String, String> {
    let mut root: Value = crate::yaml_util::parse_yaml(&merged).map_err(|e| e.to_string())?;
    let Some(rules) = root
        .as_mapping_mut()
        .and_then(|m| m.get_mut(Value::from("rules")))
        .and_then(Value::as_sequence_mut)
    else {
        return Ok(merged); // 订阅没有 rules 段则不注入
    };
    let mut insert_at = rules
        .iter()
        .position(is_catch_all_rule)
        .unwrap_or(rules.len());
    for rule in PRIVATE_DIRECT_RULES {
        if !rules.iter().any(|existing| existing.as_str() == Some(rule)) {
            rules.insert(insert_at, Value::from(rule));
            insert_at += 1;
        }
    }
    serde_yaml::to_string(&root).map_err(|e| e.to_string())
}

fn apply_runtime_singbox(base_json: &str, rt: &RuntimeConfig) -> Result<String, String> {
    let mut v: serde_json::Value = serde_json::from_str(base_json).map_err(|e| {
        crate::trf!(
            "sing-box 配置非法 JSON: {e}",
            "Invalid sing-box config JSON: {e}"
        )
    })?;
    if !v.is_object() {
        return Err(crate::i18n::tr(
            "sing-box 配置必须是 JSON 对象",
            "sing-box config must be a JSON object",
        )
        .to_string());
    }

    let local_only = !rt.allow_lan || rt.lan_auth.is_some();
    let bind = if local_only { "127.0.0.1" } else { "::" };
    if let Some(inbounds) = v
        .get_mut("inbounds")
        .and_then(serde_json::Value::as_array_mut)
    {
        inbounds
            .retain(|item| item.get("tag").and_then(serde_json::Value::as_str) != Some("lan-in"));
        for inb in inbounds.iter_mut() {
            if inb.get("type").and_then(serde_json::Value::as_str) == Some("mixed") {
                inb["listen"] = json!(bind);
                inb["listen_port"] = json!(rt.mixed_port);
                if let Some(obj) = inb.as_object_mut() {
                    obj.remove("users");
                }
            }
        }
    }
    // Strip any previously injected LAN allowlist guard rule before re-applying.
    if let Some(rules) = v
        .get_mut("route")
        .and_then(|r| r.get_mut("rules"))
        .and_then(serde_json::Value::as_array_mut)
    {
        rules.retain(|rule| !is_lan_allowlist_guard_rule(rule));
    }
    if rt.allow_lan {
        let allowed = lan_allowed_cidrs_with_loopback(&rt.lan_allowed_ips)?;
        let guarded_inbound = if let Some(auth) = &rt.lan_auth {
            crate::model::validate_lan_credentials(&auth.username, &auth.password)?;
            if !v.get("inbounds").is_some_and(serde_json::Value::is_array) {
                v["inbounds"] = json!([]);
            }
            if let Some(inbounds) = v
                .get_mut("inbounds")
                .and_then(serde_json::Value::as_array_mut)
            {
                inbounds.push(json!({
                    "type": "mixed",
                    "tag": "lan-in",
                    "listen": "::",
                    "listen_port": rt.effective_lan_port(),
                    "users": [
                        {
                            "username": auth.username,
                            "password": auth.password,
                        }
                    ]
                }));
            }
            "lan-in"
        } else {
            "mixed-in"
        };
        if !v.get("route").is_some_and(serde_json::Value::is_object) {
            v["route"] = json!({"rules": []});
        }
        if !v["route"]["rules"].is_array() {
            v["route"]["rules"] = json!([]);
        }
        if let Some(rules) = v["route"]["rules"].as_array_mut() {
            let insert_at = usize::from(
                rules
                    .first()
                    .and_then(|rule| rule.get("action"))
                    .and_then(serde_json::Value::as_str)
                    == Some("sniff"),
            );
            rules.insert(
                insert_at,
                json!({
                    "type": "logical",
                    "mode": "and",
                    "rules": [
                        { "inbound": [guarded_inbound] },
                        { "source_ip_cidr": allowed, "invert": true }
                    ],
                    "action": "reject"
                }),
            );
        }
    }
    if let Some(log) = v.get_mut("log").filter(|l| serde_json::Value::is_object(l)) {
        log["level"] = json!(sb_log_level(&rt.log_level));
    }
    match rt.effective_controller() {
        Some(ControllerEndpoint::Tcp { port }) => {
            validate_tcp_controller(port, &rt.controller_secret)?;
            if !v
                .get("experimental")
                .map(serde_json::Value::is_object)
                .unwrap_or(false)
            {
                v["experimental"] = json!({});
            }
            v["experimental"]["clash_api"] = json!({
                "external_controller": format!("127.0.0.1:{port}"),
                "secret": rt.controller_secret,
            });
        }
        Some(ControllerEndpoint::Unix { .. } | ControllerEndpoint::NamedPipe { .. }) => {
            return Err("sing-box clash_api only supports TCP loopback controller".into());
        }
        None => {
            if let Some(exp) = v
                .get_mut("experimental")
                .and_then(serde_json::Value::as_object_mut)
            {
                exp.remove("clash_api");
            }
        }
    }
    if rt.tun_enable {
        // sing-box 原生 tun inbound：auto_route 接管全局路由（按 native_ipv6 门控与幂等替换）
        if !v.get("inbounds").is_some_and(serde_json::Value::is_array) {
            v["inbounds"] = json!([]);
        }
        if let Some(inbounds) = v
            .get_mut("inbounds")
            .and_then(serde_json::Value::as_array_mut)
        {
            inbounds.retain(|item| {
                item.get("tag").and_then(serde_json::Value::as_str) != Some("tun-in")
                    && item.get("type").and_then(serde_json::Value::as_str) != Some("tun")
            });
            let addresses = if rt.native_ipv6 {
                json!(["172.19.0.1/30", "fdfe:dcba:9876::1/126"])
            } else {
                json!(["172.19.0.1/30"])
            };
            let excludes = if rt.native_ipv6 {
                json!([
                    "192.168.0.0/16",
                    "100.64.0.0/10",
                    "10.0.0.0/8",
                    "172.16.0.0/12",
                    "169.254.0.0/16",
                    "fe80::/10",
                    "fc00::/7",
                    "ff00::/8",
                ])
            } else {
                json!([
                    "192.168.0.0/16",
                    "100.64.0.0/10",
                    "10.0.0.0/8",
                    "172.16.0.0/12",
                    "169.254.0.0/16",
                ])
            };
            inbounds.push(json!({
                "type": "tun",
                "tag": "tun-in",
                "address": addresses,
                "auto_route": true,
                "strict_route": true,
                "route_exclude_address": excludes,
            }));
        }
        if let Some(dns) = v.get_mut("dns").and_then(serde_json::Value::as_object_mut) {
            if !rt.native_ipv6 {
                dns.insert("strategy".into(), json!("ipv4_only"));
            } else if dns.get("strategy").and_then(serde_json::Value::as_str) == Some("ipv4_only") {
                dns.remove("strategy");
            }
        }
        // 域名嗅探（同 mihomo sniffer，#331 后续）：污染解析无害化——
        // sniff action 放规则最前，恢复域名后后续规则按域名匹配。
        // route/rules 缺失时自动创建，保证任何配置都注入，并完整保留已有字段。
        if !v.get("route").is_some_and(serde_json::Value::is_object) {
            v["route"] = json!({"rules": []});
        }
        if !v["route"]["rules"].is_array() {
            v["route"]["rules"] = json!([]);
        }
        if let Some(rules) = v["route"]["rules"].as_array_mut() {
            let has_leading_sniff = rules
                .first()
                .and_then(|rule| rule.get("action"))
                .and_then(serde_json::Value::as_str)
                == Some("sniff");
            if !has_leading_sniff {
                rules.insert(0, json!({"action": "sniff"}));
            }
        }
    }
    let rendered = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    if rt.tun_enable {
        crate::privileged_policy::sanitize_privileged_singbox(&rendered)
    } else {
        Ok(rendered)
    }
}

/// mihomo 日志级别 → sing-box（warning→warn，silent→disable）。
fn is_lan_allowlist_guard_rule(rule: &serde_json::Value) -> bool {
    if rule.get("type").and_then(serde_json::Value::as_str) != Some("logical")
        || rule.get("mode").and_then(serde_json::Value::as_str) != Some("and")
        || rule.get("action").and_then(serde_json::Value::as_str) != Some("reject")
    {
        return false;
    }
    let Some(sub) = rule.get("rules").and_then(serde_json::Value::as_array) else {
        return false;
    };
    if sub.len() != 2 {
        return false;
    }
    let has_inbound = sub.iter().any(|item| {
        item.get("inbound")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|arr| {
                arr.len() == 1 && matches!(arr[0].as_str(), Some("lan-in" | "mixed-in"))
            })
    });
    let has_inverted_source = sub.iter().any(|item| {
        item.get("invert").and_then(serde_json::Value::as_bool) == Some(true)
            && item
                .get("source_ip_cidr")
                .is_some_and(serde_json::Value::is_array)
    });
    has_inbound && has_inverted_source
}

fn sb_log_level(level: &str) -> &str {
    match level {
        "warning" => "warn",
        "silent" => "disable",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #136：无原生 v6 时 TUN 不注入 inet6 地址/分流路由，dns.ipv6 关闭；
    /// 有原生 v6（默认）时维持 #59 双栈注入。
    #[test]
    fn tun_inet6_injection_gates_on_native_ipv6() {
        let base = "mixed-port: 7897\nproxies: []\n";
        let rt = |native_ipv6| RuntimeConfig {
            tun_enable: true,
            native_ipv6,
            controller_port: 19090,
            controller_secret: "s3cret".into(),
            ..RuntimeConfig::default()
        };
        let with_v6 = apply_runtime(base, &rt(true)).unwrap();
        assert!(with_v6.contains("inet6-address"));
        assert!(with_v6.contains("inet6-route-address"));
        assert!(with_v6.contains("inet6-route-exclude-address"));
        assert!(with_v6.contains("ipv6: true"));
        let without_v6 = apply_runtime(base, &rt(false)).unwrap();
        assert!(!without_v6.contains("inet6-address"));
        assert!(!without_v6.contains("inet6-route-address"));
        assert!(!without_v6.contains("inet6-route-exclude-address"));
        assert!(without_v6.contains("ipv6: false"));
    }

    /// #532：unified-delay 注入 mihomo（跨协议测速公平），覆盖订阅值。
    /// sing-box 无此配置项，不受影响。
    #[test]
    fn unified_delay_injection_gates_on_field() {
        let base_enabled = "mixed-port: 7897\nproxies: []\nunified-delay: false\n";
        let base_disabled = "mixed-port: 7897\nproxies: []\nunified-delay: true\n";
        let rt = |unified_delay| RuntimeConfig {
            unified_delay,
            ..RuntimeConfig::default()
        };
        let with = apply_runtime(base_enabled, &rt(true)).unwrap();
        assert!(with.contains("unified-delay: true"));
        assert!(with.contains("tcp-concurrent: true"));
        let without = apply_runtime(base_disabled, &rt(false)).unwrap();
        // 关闭态显式写入 false：测速语义由 Crossbow 统一决定，
        // 不被订阅自带的 unified-delay: true 左右。
        assert!(without.contains("unified-delay: false"));
        assert!(!without.contains("unified-delay: true"));
        // tcp-concurrent 是独立特性，不随 unified-delay 关闭
        assert!(without.contains("tcp-concurrent: true"));
        // sing-box 路径不注入该字段（配置项为 mihomo 专属）
        let sb = apply_runtime(
            "{\"inbounds\": [], \"outbounds\": []}",
            &RuntimeConfig {
                engine: Engine::SingBox,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        assert!(!sb.contains("unified-delay"));
    }

    #[test]
    fn preserves_explicit_process_lookup_mode() {
        for mode in ["always", "off"] {
            let base = format!("find-process-mode: {mode}\nproxies: []\n");
            let rendered = apply_runtime(&base, &RuntimeConfig::default()).unwrap();
            let config: Value = serde_yaml::from_str(&rendered).unwrap();
            assert_eq!(config["find-process-mode"].as_str(), Some(mode));
        }
    }

    /// #145：私网豁免与 DIRECT 规则前置——tailnet/内网目的地不走代理
    #[test]
    fn private_network_exemptions() {
        let base = "mixed-port: 7897\nproxies: []\nrules:\n  - MATCH,DIRECT\n";
        let out = apply_runtime(
            base,
            &RuntimeConfig {
                tun_enable: true,
                controller_port: 19090,
                controller_secret: "s3cret".into(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        assert!(out.contains("100.64.0.0/10"));
        assert!(out.contains("10.0.0.0/8"));
        assert!(out.contains("172.16.0.0/12"));
        // 私网 DIRECT 前置：先于订阅的 MATCH 兜底
        let rules_start = out.find("rules:").unwrap();
        let head = &out[rules_start..];
        let first = head.lines().nth(1).unwrap();
        assert!(
            first.contains("100.64.0.0/10"),
            "首条应为 tailnet DIRECT: {first}"
        );
        assert!(first.ends_with("DIRECT,no-resolve"));
        assert!(head.contains("MATCH,DIRECT"), "订阅规则必须保留");
    }

    #[test]
    fn private_direct_rules_skip_non_tun_and_preserve_explicit_user_rules() {
        let base = "mixed-port: 7897\nproxies: []\nrules:\n  - PROCESS-NAME,ssh,CorpProxy\n  - IP-CIDR,10.20.0.0/16,CorpProxy,no-resolve\n  - MATCH,Proxy\n";
        let non_tun = apply_runtime(
            base,
            &RuntimeConfig {
                tun_enable: false,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        assert!(!non_tun.contains("100.64.0.0/10"));
        assert!(!non_tun.contains("192.168.0.0/16"));

        let tun = apply_runtime(
            base,
            &RuntimeConfig {
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let doc: Value = serde_yaml::from_str(&tun).unwrap();
        let rules: Vec<&str> = doc["rules"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(rules[0], "PROCESS-NAME,ssh,CorpProxy");
        assert_eq!(rules[1], "IP-CIDR,10.20.0.0/16,CorpProxy,no-resolve");
        assert_eq!(rules[2], "IP-CIDR,100.64.0.0/10,DIRECT,no-resolve");
        assert_eq!(rules.last().copied(), Some("MATCH,Proxy"));
    }

    #[test]
    fn runtime_overrides_subscription_ports() {
        let base = "mixed-port: 12345\nproxies: []\n";
        let out = apply_runtime(
            base,
            &RuntimeConfig {
                mixed_port: 7897,
                allow_lan: false,
                controller_port: 19090,
                controller_secret: "s3cret".into(),
                log_level: "info".into(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        assert!(out.contains("mixed-port: 7897"));
        assert!(out.contains("bind-address: 127.0.0.1"));
        assert!(out.contains("127.0.0.1:19090"));
        assert!(out.contains("s3cret"));
        assert!(out.contains("proxies: []"), "订阅内容必须保留");
    }

    #[test]
    fn allow_lan_binds_all() {
        let out = apply_runtime(
            "proxies: []",
            &RuntimeConfig {
                allow_lan: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        assert!(out.contains("bind-address: '*'"));
        assert!(out.contains("allow-lan: true"));
    }

    #[test]
    fn controller_port_zero_skips_controller() {
        let out = apply_runtime("proxies: []", &RuntimeConfig::default()).unwrap();
        assert!(!out.contains("external-controller"));
        assert!(!out.contains("secret:"));
    }

    // ---- sing-box：JSON in / JSON out，clash_api 注入 ----

    fn sb_base() -> String {
        // 与 singbox_convert 输出同构的最小 JSON
        r#"{
  "log": { "level": "info", "timestamp": true },
  "dns": { "final": "proxy-dns" },
  "inbounds": [
    { "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }
  ],
  "outbounds": [{ "type": "direct", "tag": "DIRECT" }],
  "route": { "final": "DIRECT" },
  "experimental": { "cache_file": { "enabled": true } }
}"#
        .into()
    }

    #[test]
    fn singbox_runtime_stays_json_and_injects_clash_api() {
        let out = apply_runtime(
            &sb_base(),
            &RuntimeConfig {
                engine: Engine::SingBox,
                mixed_port: 7899,
                allow_lan: true,
                controller: None,
                controller_port: 19090,
                controller_secret: "sb-secret".into(),
                unified_delay: true,
                log_level: "warning".into(),
                tun_enable: false,
                native_ipv6: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&out).expect("sing-box 最终配置必须是合法 JSON");
        let inb = &v["inbounds"][0];
        assert_eq!(inb["listen_port"], 7899);
        assert_eq!(inb["listen"], "::");
        assert_eq!(v["log"]["level"], "warn");
        assert_eq!(
            v["experimental"]["clash_api"]["external_controller"],
            "127.0.0.1:19090"
        );
        assert_eq!(v["experimental"]["clash_api"]["secret"], "sb-secret");
        // 已有 experimental 键不被覆盖
        assert_eq!(v["experimental"]["cache_file"]["enabled"], true);
    }

    #[test]
    fn singbox_controller_zero_skips_clash_api() {
        let out = apply_runtime(
            &sb_base(),
            &RuntimeConfig {
                engine: Engine::SingBox,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v["experimental"].get("clash_api").is_none());
        assert_eq!(v["inbounds"][0]["listen_port"], 7897);
    }

    #[test]
    fn singbox_rejects_non_json_base() {
        let err = apply_runtime(
            "mixed-port: 7897\nproxies: []\n",
            &RuntimeConfig {
                engine: Engine::SingBox,
                ..RuntimeConfig::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("JSON"));
    }
}

#[cfg(test)]
mod tun_tests {
    use super::*;

    #[test]
    fn mihomo_tun_injection() {
        let out = apply_runtime(
            "proxies: []",
            &RuntimeConfig {
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        assert!(out.contains("tun:"), "应注入 tun 段");
        assert!(out.contains("stack: gvisor"));
        assert!(out.contains("auto-route: true"));
        assert!(out.contains("auto-redirect: true"));
        assert!(out.contains("route-exclude-address:"));
        assert!(out.contains("192.168.0.0/16"));
        assert!(out.contains("169.254.0.0/16"));
        assert!(out.contains("dns-mode: native"));
        assert!(out.contains("dns-hijack:"));
        assert!(out.contains("tcp://any:53"));
        assert!(out.contains("enhanced-mode: fake-ip"), "TUN 需 DNS 劫持");
        // 域名嗅探（#331 后续）：污染解析无害化
        assert!(out.contains("sniffer:"), "TUN 需注入 sniffer 段");
        assert!(out.contains("parse-pure-ip: true"));
        assert!(out.contains("override-destination: true"));
        // 双栈（#59）：inet6 地址 + v6 分流路由 + DNS 放行 AAAA
        assert!(out.contains("fdfe:dcba:9876::1/126"));
        assert!(out.contains("inet6-route-address:"));
        assert!(out.contains("::/1"));
        assert!(out.contains("8000::/1"));
        assert!(out.contains("inet6-route-exclude-address:"));
        assert!(out.contains("fe80::/10"));
        assert!(out.contains("ipv6: true"));
    }

    #[test]
    fn mihomo_no_tun_by_default() {
        let out = apply_runtime("proxies: []", &RuntimeConfig::default()).unwrap();
        assert!(!out.contains("tun:"));
    }

    #[test]
    fn singbox_tun_injection() {
        let base = r#"{
            "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }],
            "outbounds": [{ "type": "direct", "tag": "DIRECT" }]
        }"#;
        let out = apply_runtime(
            base,
            &RuntimeConfig {
                engine: crate::Engine::SingBox,
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let inb = v["inbounds"].as_array().unwrap();
        assert!(
            inb.iter()
                .any(|i| i["type"] == "tun" && i["auto_route"] == true),
            "应追加 tun inbound"
        );
        let tun_in = inb.iter().find(|i| i["type"] == "tun").unwrap();
        let excludes = tun_in["route_exclude_address"].as_array().unwrap();
        assert!(excludes.iter().any(|v| v == "169.254.0.0/16"));
        assert!(excludes.iter().any(|v| v == "fe80::/10"));
        // 域名嗅探（#331 后续）：sniff action 在规则最前
        let rules = v["route"]["rules"].as_array().unwrap();
        assert_eq!(rules[0], serde_json::json!({"action": "sniff"}));
    }

    #[test]
    fn singbox_tun_injection_preserves_existing_route_and_rules() {
        let base = r#"{
            "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }],
            "outbounds": [{ "type": "direct", "tag": "DIRECT" }],
            "route": {
                "final": "PROXY",
                "auto_detect_interface": true,
                "default_domain_resolver": "dns_direct",
                "rule_set": [{ "tag": "geosite-cn", "type": "local", "format": "binary", "path": "cn.srs" }],
                "rules": [{ "domain_suffix": ["cn"], "outbound": "DIRECT" }]
            }
        }"#;
        let rt = RuntimeConfig {
            engine: crate::Engine::SingBox,
            tun_enable: true,
            ..RuntimeConfig::default()
        };
        let out = apply_runtime(base, &rt).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["route"]["final"], "PROXY");
        assert_eq!(v["route"]["auto_detect_interface"], true);
        assert_eq!(v["route"]["default_domain_resolver"], "dns_direct");
        assert_eq!(v["route"]["rule_set"].as_array().unwrap().len(), 1);
        let rules = v["route"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0], serde_json::json!({"action": "sniff"}));
        assert_eq!(
            rules[1],
            serde_json::json!({"domain_suffix": ["cn"], "outbound": "DIRECT"})
        );

        // Idempotent: re-applying when rules[0] is already sniff does not duplicate it.
        let out_again = apply_runtime(&out, &rt).unwrap();
        let v_again: serde_json::Value = serde_json::from_str(&out_again).unwrap();
        let rules_again = v_again["route"]["rules"].as_array().unwrap();
        assert_eq!(rules_again.len(), 2);
        assert_eq!(rules_again[0], serde_json::json!({"action": "sniff"}));
        assert_eq!(rules_again[1], rules[1]);
    }

    #[test]
    fn singbox_tun_injection_replaces_non_object_route() {
        let base = r#"{
            "inbounds": [],
            "outbounds": [],
            "route": null
        }"#;
        let out = apply_runtime(
            base,
            &RuntimeConfig {
                engine: crate::Engine::SingBox,
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let rules = v["route"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0], serde_json::json!({"action": "sniff"}));
    }

    #[test]
    fn singbox_tun_gates_ipv6_on_native_ipv6_and_excludes_local_v6() {
        let base = r#"{
            "dns": {"servers": [{"type": "udp", "tag": "local-dns", "server": "223.5.5.5"}], "strategy": "prefer_ipv4"},
            "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }],
            "outbounds": [{ "type": "direct", "tag": "DIRECT" }]
        }"#;
        let with_v6: serde_json::Value = serde_json::from_str(
            &apply_runtime(
                base,
                &RuntimeConfig {
                    engine: crate::Engine::SingBox,
                    tun_enable: true,
                    native_ipv6: true,
                    ..RuntimeConfig::default()
                },
            )
            .unwrap(),
        )
        .unwrap();
        let tun_v6 = &with_v6["inbounds"][1];
        assert_eq!(
            tun_v6["address"],
            serde_json::json!(["172.19.0.1/30", "fdfe:dcba:9876::1/126"])
        );
        let excludes = tun_v6["route_exclude_address"].as_array().unwrap();
        assert!(excludes.contains(&serde_json::json!("fe80::/10")));
        assert!(excludes.contains(&serde_json::json!("fc00::/7")));
        assert!(excludes.contains(&serde_json::json!("ff00::/8")));
        assert_eq!(with_v6["dns"]["strategy"], "prefer_ipv4");

        let without_v6: serde_json::Value = serde_json::from_str(
            &apply_runtime(
                base,
                &RuntimeConfig {
                    engine: crate::Engine::SingBox,
                    tun_enable: true,
                    native_ipv6: false,
                    ..RuntimeConfig::default()
                },
            )
            .unwrap(),
        )
        .unwrap();
        let tun_v4 = &without_v6["inbounds"][1];
        assert_eq!(tun_v4["address"], serde_json::json!(["172.19.0.1/30"]));
        let excludes_v4 = tun_v4["route_exclude_address"].as_array().unwrap();
        assert!(!excludes_v4.contains(&serde_json::json!("fe80::/10")));
        assert_eq!(without_v6["dns"]["strategy"], "ipv4_only");
    }

    #[test]
    fn singbox_tun_injection_is_idempotent_and_creates_missing_inbounds() {
        let existing_tun = r#"{
            "inbounds": [
                { "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 },
                { "type": "tun", "tag": "legacy-tun", "address": ["10.0.0.1/30"] }
            ],
            "outbounds": [{ "type": "direct", "tag": "DIRECT" }]
        }"#;
        let rt = RuntimeConfig {
            engine: crate::Engine::SingBox,
            tun_enable: true,
            native_ipv6: true,
            ..RuntimeConfig::default()
        };
        let once = apply_runtime(existing_tun, &rt).unwrap();
        let twice = apply_runtime(&once, &rt).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&twice).unwrap();
        let inbounds = parsed["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 2);
        assert_eq!(inbounds.iter().filter(|i| i["type"] == "tun").count(), 1);
        assert_eq!(inbounds[1]["tag"], "tun-in");
        assert_eq!(parsed["route"]["rules"].as_array().unwrap().len(), 1);

        let no_inbounds = r#"{"outbounds": [{"type": "direct", "tag": "DIRECT"}]}"#;
        let created: serde_json::Value =
            serde_json::from_str(&apply_runtime(no_inbounds, &rt).unwrap()).unwrap();
        assert_eq!(created["inbounds"].as_array().unwrap().len(), 1);
        assert_eq!(created["inbounds"][0]["tag"], "tun-in");
    }

    #[test]
    fn singbox_tun_clears_ipv4_only_strategy_when_native_ipv6_re_enabled() {
        let stale_v4 = r#"{
            "dns": {"servers": [{"type": "udp", "tag": "local-dns", "server": "223.5.5.5"}], "strategy": "ipv4_only"},
            "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }],
            "outbounds": [{ "type": "direct", "tag": "DIRECT" }]
        }"#;
        let rt_v6 = RuntimeConfig {
            engine: crate::Engine::SingBox,
            tun_enable: true,
            native_ipv6: true,
            ..RuntimeConfig::default()
        };
        let cleared: serde_json::Value =
            serde_json::from_str(&apply_runtime(stale_v4, &rt_v6).unwrap()).unwrap();
        assert!(cleared["dns"].get("strategy").is_none());

        let prefer_v4 = r#"{
            "dns": {"servers": [{"type": "udp", "tag": "local-dns", "server": "223.5.5.5"}], "strategy": "prefer_ipv4"},
            "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }],
            "outbounds": [{ "type": "direct", "tag": "DIRECT" }]
        }"#;
        let rt_v4 = RuntimeConfig {
            native_ipv6: false,
            ..rt_v6.clone()
        };
        let after_v4 = apply_runtime(prefer_v4, &rt_v4).unwrap();
        let after_v6: serde_json::Value =
            serde_json::from_str(&apply_runtime(&after_v4, &rt_v6).unwrap()).unwrap();
        assert!(after_v6["dns"].get("strategy").is_none());

        let direct_v6: serde_json::Value =
            serde_json::from_str(&apply_runtime(prefer_v4, &rt_v6).unwrap()).unwrap();
        assert_eq!(direct_v6["dns"]["strategy"], "prefer_ipv4");
    }

    #[test]
    fn mihomo_unix_controller_strips_existing_controller_keys() {
        let base = concat!(
            "mixed-port: 7897\n",
            "external-controller: 0.0.0.0:9090\n",
            "external-controller-pipe: '\\\\.\\pipe\\old'\n",
            "external-controller-tls: 0.0.0.0:9443\n",
            "secret: leaked-secret\n",
            "proxies: []\n",
        );
        let rt = RuntimeConfig {
            controller: Some(ControllerEndpoint::Unix {
                path: "/tmp/cb-1000/c-abcdef123456.sock".into(),
            }),
            controller_port: 19090,
            controller_secret: "unused-secret".into(),
            ..RuntimeConfig::default()
        };
        let out = apply_runtime(base, &rt).unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        assert_eq!(
            doc["external-controller-unix"].as_str(),
            Some("/tmp/cb-1000/c-abcdef123456.sock")
        );
        assert!(doc.get("external-controller").is_none());
        assert!(doc.get("external-controller-pipe").is_none());
        assert!(doc.get("external-controller-tls").is_none());
        assert!(doc.get("secret").is_none());
    }

    #[test]
    fn mihomo_named_pipe_controller_validates_prefix_and_strips_other_keys() {
        let base = "mixed-port: 7897\nexternal-controller: 127.0.0.1:9090\nexternal-controller-unix: /tmp/old.sock\nproxies: []\n";
        let ok = apply_runtime(
            base,
            &RuntimeConfig {
                controller: Some(ControllerEndpoint::NamedPipe {
                    name: r"\\.\pipe\crossbow-ctrl-1234".into(),
                }),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let doc: Value = serde_yaml::from_str(&ok).unwrap();
        assert_eq!(
            doc["external-controller-pipe"].as_str(),
            Some(r"\\.\pipe\crossbow-ctrl-1234")
        );
        assert!(doc.get("external-controller").is_none());
        assert!(doc.get("external-controller-unix").is_none());

        let err = apply_runtime(
            base,
            &RuntimeConfig {
                controller: Some(ControllerEndpoint::NamedPipe {
                    name: "invalid-pipe".into(),
                }),
                ..RuntimeConfig::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("named pipe"), "{err}");
    }

    #[test]
    fn mihomo_tcp_controller_strips_unix_and_pipe_keys() {
        let base = "mixed-port: 7897\nexternal-controller-unix: /tmp/old.sock\nexternal-controller-pipe: '\\\\.\\pipe\\old'\nproxies: []\n";
        let out = apply_runtime(
            base,
            &RuntimeConfig {
                controller: Some(ControllerEndpoint::Tcp { port: 19091 }),
                controller_secret: "tcp-secret".into(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        assert_eq!(doc["external-controller"].as_str(), Some("127.0.0.1:19091"));
        assert_eq!(doc["secret"].as_str(), Some("tcp-secret"));
        assert!(doc.get("external-controller-unix").is_none());
        assert!(doc.get("external-controller-pipe").is_none());
    }

    #[test]
    fn singbox_accepts_tcp_and_rejects_unix_or_pipe_controller() {
        let base = r#"{"inbounds":[],"outbounds":[]}"#;
        let tcp = apply_runtime(
            base,
            &RuntimeConfig {
                engine: Engine::SingBox,
                controller: Some(ControllerEndpoint::Tcp { port: 19092 }),
                controller_secret: "sb-secret".into(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&tcp).unwrap();
        assert_eq!(
            parsed["experimental"]["clash_api"]["external_controller"],
            "127.0.0.1:19092"
        );
        assert_eq!(parsed["experimental"]["clash_api"]["secret"], "sb-secret");

        for endpoint in [
            ControllerEndpoint::Unix {
                path: "/tmp/cb.sock".into(),
            },
            ControllerEndpoint::NamedPipe {
                name: r"\\.\pipe\cb".into(),
            },
        ] {
            let err = apply_runtime(
                base,
                &RuntimeConfig {
                    engine: Engine::SingBox,
                    controller: Some(endpoint),
                    ..RuntimeConfig::default()
                },
            )
            .unwrap_err();
            assert!(err.contains("TCP"), "{err}");
        }
    }

    #[test]
    fn tcp_controller_requires_non_empty_secret_for_mihomo_and_singbox() {
        for bad_secret in ["", "   ", "bad secret", "a\nb"] {
            let mihomo_err = apply_runtime(
                "proxies: []\n",
                &RuntimeConfig {
                    engine: Engine::Mihomo,
                    controller: Some(ControllerEndpoint::Tcp { port: 19092 }),
                    controller_secret: bad_secret.into(),
                    ..RuntimeConfig::default()
                },
            )
            .unwrap_err();
            assert!(mihomo_err.contains("secret"), "{mihomo_err}");

            let sb_err = apply_runtime(
                r#"{"inbounds":[],"outbounds":[]}"#,
                &RuntimeConfig {
                    engine: Engine::SingBox,
                    controller: Some(ControllerEndpoint::Tcp { port: 19092 }),
                    controller_secret: bad_secret.into(),
                    ..RuntimeConfig::default()
                },
            )
            .unwrap_err();
            assert!(sb_err.contains("secret"), "{sb_err}");

            let sb_port_err = apply_runtime(
                r#"{"inbounds":[],"outbounds":[]}"#,
                &RuntimeConfig {
                    engine: Engine::SingBox,
                    controller: None,
                    controller_port: 19092,
                    controller_secret: bad_secret.into(),
                    ..RuntimeConfig::default()
                },
            )
            .unwrap_err();
            assert!(sb_port_err.contains("secret"), "{sb_port_err}");
        }

        // Even with allow_lan=true, sing-box clash_api remains loopback-only.
        let sb_lan = apply_runtime(
            r#"{"inbounds":[{"type":"mixed","listen":"127.0.0.1","listen_port":7897}],"outbounds":[]}"#,
            &RuntimeConfig {
                engine: Engine::SingBox,
                allow_lan: true,
                controller: Some(ControllerEndpoint::Tcp { port: 19092 }),
                controller_secret: "sb-secret".into(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&sb_lan).unwrap();
        assert_eq!(parsed["inbounds"][0]["listen"], "::");
        assert_eq!(
            parsed["experimental"]["clash_api"]["external_controller"],
            "127.0.0.1:19092"
        );
    }

    #[test]
    fn singbox_without_controller_strips_existing_clash_api() {
        let base = r#"{
            "inbounds": [],
            "outbounds": [],
            "experimental": {
                "cache_file": { "enabled": true },
                "clash_api": { "external_controller": "0.0.0.0:9090", "secret": "" }
            }
        }"#;
        let out = apply_runtime(
            base,
            &RuntimeConfig {
                engine: Engine::SingBox,
                controller: None,
                controller_port: 0,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(parsed["experimental"].get("clash_api").is_none());
        assert_eq!(parsed["experimental"]["cache_file"]["enabled"], true);
    }

    #[test]
    fn tcp_controller_rejects_privileged_or_zero_port_for_mihomo_and_singbox() {
        for bad_port in [0, 80, 1023] {
            let mihomo_err = apply_runtime(
                "proxies: []\n",
                &RuntimeConfig {
                    engine: Engine::Mihomo,
                    controller: Some(ControllerEndpoint::Tcp { port: bad_port }),
                    controller_secret: "valid-secret".into(),
                    ..RuntimeConfig::default()
                },
            )
            .unwrap_err();
            assert!(mihomo_err.contains("1024"), "{mihomo_err}");

            let sb_err = apply_runtime(
                r#"{"inbounds":[],"outbounds":[]}"#,
                &RuntimeConfig {
                    engine: Engine::SingBox,
                    controller: Some(ControllerEndpoint::Tcp { port: bad_port }),
                    controller_secret: "valid-secret".into(),
                    ..RuntimeConfig::default()
                },
            )
            .unwrap_err();
            assert!(sb_err.contains("1024"), "{sb_err}");
        }

        let mihomo_port_err = apply_runtime(
            "proxies: []\n",
            &RuntimeConfig {
                engine: Engine::Mihomo,
                controller: None,
                controller_port: 80,
                controller_secret: "valid-secret".into(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap_err();
        assert!(mihomo_port_err.contains("1024"), "{mihomo_port_err}");

        let sb_port_err = apply_runtime(
            r#"{"inbounds":[],"outbounds":[]}"#,
            &RuntimeConfig {
                engine: Engine::SingBox,
                controller: None,
                controller_port: 80,
                controller_secret: "valid-secret".into(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap_err();
        assert!(sb_port_err.contains("1024"), "{sb_port_err}");
    }

    #[test]
    fn mihomo_lan_auth_and_allowlist_render_and_fail_closed() {
        let out = apply_runtime(
            "authentication:\n  - stale:oldpass123\nproxies: []\n",
            &RuntimeConfig {
                allow_lan: true,
                lan_auth: Some(LanAuth {
                    username: "crossbow".into(),
                    password: "StrongPassword123456".into(),
                }),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        assert_eq!(doc["bind-address"].as_str(), Some("*"));
        assert_eq!(
            doc["authentication"],
            Value::Sequence(vec![Value::from("crossbow:StrongPassword123456")])
        );
        assert_eq!(
            doc["skip-auth-prefixes"],
            Value::Sequence(vec![Value::from("127.0.0.1/32"), Value::from("::1/128")])
        );
        let allowed: Vec<&str> = doc["lan-allowed-ips"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(allowed.contains(&"127.0.0.1/32"));
        assert!(allowed.contains(&"::1/128"));
        assert!(allowed.contains(&"192.168.0.0/16"));

        let custom = apply_runtime(
            "proxies: []\n",
            &RuntimeConfig {
                allow_lan: true,
                lan_auth: Some(LanAuth {
                    username: "crossbow".into(),
                    password: "StrongPassword123456".into(),
                }),
                lan_allowed_ips: vec!["192.168.50.0/24".into()],
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let custom_doc: Value = serde_yaml::from_str(&custom).unwrap();
        let custom_allowed: Vec<&str> = custom_doc["lan-allowed-ips"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            custom_allowed,
            vec!["127.0.0.1/32", "::1/128", "192.168.50.0/24"]
        );

        assert!(apply_runtime(
            "proxies: []\n",
            &RuntimeConfig {
                allow_lan: true,
                lan_auth: Some(LanAuth {
                    username: "crossbow".into(),
                    password: "".into(),
                }),
                ..RuntimeConfig::default()
            },
        )
        .is_err());

        let off = apply_runtime(
            "authentication:\n  - stale:oldpass123\nskip-auth-prefixes:\n  - 0.0.0.0/0\nlan-allowed-ips:\n  - 0.0.0.0/0\nproxies: []\n",
            &RuntimeConfig {
                allow_lan: false,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let off_doc: Value = serde_yaml::from_str(&off).unwrap();
        assert!(off_doc.get("authentication").is_none());
        assert!(off_doc.get("skip-auth-prefixes").is_none());
        assert!(off_doc.get("lan-allowed-ips").is_none());
    }

    #[test]
    fn singbox_lan_auth_splits_dual_inbound_and_guards_with_logical_reject() {
        let base = r#"{
  "log": { "level": "info", "timestamp": true },
  "dns": { "final": "proxy-dns" },
  "inbounds": [
    { "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }
  ],
  "outbounds": [{ "type": "direct", "tag": "DIRECT" }],
  "route": { "final": "DIRECT" },
  "experimental": { "cache_file": { "enabled": true } }
}"#;
        let rt_auth = RuntimeConfig {
            engine: Engine::SingBox,
            mixed_port: 7897,
            allow_lan: true,
            lan_auth: Some(LanAuth {
                username: "crossbow".into(),
                password: "StrongPassword123456".into(),
            }),
            ..RuntimeConfig::default()
        };
        assert_eq!(rt_auth.effective_lan_port(), 7898);
        let once = apply_runtime(base, &rt_auth).unwrap();
        let twice = apply_runtime(&once, &rt_auth).unwrap();
        let v: serde_json::Value = serde_json::from_str(&twice).unwrap();
        let inbounds = v["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 2);
        assert_eq!(inbounds[0]["tag"], "mixed-in");
        assert_eq!(inbounds[0]["listen"], "127.0.0.1");
        assert_eq!(inbounds[0]["listen_port"], 7897);
        assert!(inbounds[0].get("users").is_none());
        assert_eq!(inbounds[1]["tag"], "lan-in");
        assert_eq!(inbounds[1]["listen"], "::");
        assert_eq!(inbounds[1]["listen_port"], 7898);
        assert_eq!(
            inbounds[1]["users"],
            serde_json::json!([{ "username": "crossbow", "password": "StrongPassword123456" }])
        );
        let rules = v["route"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0]["type"], "logical");
        assert_eq!(rules[0]["mode"], "and");
        assert_eq!(rules[0]["action"], "reject");
        assert_eq!(
            rules[0]["rules"][0]["inbound"],
            serde_json::json!(["lan-in"])
        );
        assert_eq!(rules[0]["rules"][1]["invert"], true);

        let no_auth = apply_runtime(
            &twice,
            &RuntimeConfig {
                engine: Engine::SingBox,
                mixed_port: 7897,
                allow_lan: true,
                lan_auth: None,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let na: serde_json::Value = serde_json::from_str(&no_auth).unwrap();
        assert_eq!(na["inbounds"].as_array().unwrap().len(), 1);
        assert_eq!(na["inbounds"][0]["listen"], "::");
        assert!(na["inbounds"][0].get("users").is_none());
        assert_eq!(
            na["route"]["rules"][0]["rules"][0]["inbound"],
            serde_json::json!(["mixed-in"])
        );

        let off = apply_runtime(
            &twice,
            &RuntimeConfig {
                engine: Engine::SingBox,
                mixed_port: 7897,
                allow_lan: false,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let off_v: serde_json::Value = serde_json::from_str(&off).unwrap();
        assert_eq!(off_v["inbounds"].as_array().unwrap().len(), 1);
        assert_eq!(off_v["inbounds"][0]["listen"], "127.0.0.1");
        assert_eq!(off_v["route"]["rules"].as_array().unwrap().len(), 0);

        assert!(apply_runtime(
            base,
            &RuntimeConfig {
                engine: Engine::SingBox,
                allow_lan: true,
                lan_auth: Some(LanAuth {
                    username: "crossbow".into(),
                    password: "bad".into(),
                }),
                ..RuntimeConfig::default()
            },
        )
        .is_err());
    }

    #[test]
    fn tun_enable_applies_privileged_whitelist_to_mihomo_and_singbox() {
        let mihomo_out = apply_runtime(
            "dns:\n  enable: true\n  listen: 0.0.0.0:53\ntls:\n  certificate: /etc/x.pem\nlisteners:\n  - name: bad\nproxies:\n  - name: t\n    type: trojan\n    ca: /etc/ssl/ca.pem\n    private-key: /etc/ssl/k.pem\nproxy-providers:\n  sub:\n    type: http\n    url: https://example.com/sub.yaml\n    path: /etc/passwd\nrules:\n  - MATCH,DIRECT\n",
            &RuntimeConfig {
                engine: Engine::Mihomo,
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let doc: Value = serde_yaml::from_str(&mihomo_out).unwrap();
        assert!(doc["dns"].get("listen").is_none());
        assert!(doc.get("tls").is_none());
        assert!(doc.get("listeners").is_none());
        assert!(doc["proxies"][0].get("ca").is_none());
        assert!(doc["proxies"][0].get("private-key").is_none());
        assert!(doc["proxy-providers"]["sub"].get("path").is_none());

        assert!(apply_runtime(
            "rule-providers:\n  evil:\n    type: file\n    path: /etc/passwd\nrules:\n  - MATCH,DIRECT\n",
            &RuntimeConfig {
                engine: Engine::Mihomo,
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .is_err());

        let sb_base = r#"{
  "inbounds": [
    { "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 },
    { "type": "http", "tag": "extra", "listen": "0.0.0.0", "listen_port": 9999 }
  ],
  "outbounds": [{ "type": "vless", "tag": "v", "tls": { "certificate_path": "/etc/cert.pem" } }]
}"#;
        let sb_out = apply_runtime(
            sb_base,
            &RuntimeConfig {
                engine: Engine::SingBox,
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
        let sb_doc: serde_json::Value = serde_json::from_str(&sb_out).unwrap();
        assert!(sb_doc["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["type"] != "http"));
        assert!(sb_doc["outbounds"][0]["tls"]
            .get("certificate_path")
            .is_none());

        let sb_bad = r#"{
  "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 }],
  "route": { "rule_set": [{ "type": "local", "tag": "evil", "path": "/etc/passwd" }] }
}"#;
        assert!(apply_runtime(
            sb_bad,
            &RuntimeConfig {
                engine: Engine::SingBox,
                tun_enable: true,
                ..RuntimeConfig::default()
            },
        )
        .is_err());
    }
}
