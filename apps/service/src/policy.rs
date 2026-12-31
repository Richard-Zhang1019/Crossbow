//! Privileged-core policy, independent of Win32 so CI can test it on both OSes.
use serde_yaml::{Mapping, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use url::{Host, Url};

pub const MAX_CONFIG: u64 = 8 * 1024 * 1024;
pub const MAX_ASSET: u64 = 64 * 1024 * 1024;
const MAX_PROVIDER_FILES: usize = 128;
const ALLOWED_PROVIDER_EXTENSIONS: &[&str] = &["yaml", "yml", "txt", "list", "mrs"];
// 资产上限必须大于配置上限（编译期锁定的不变量，也防常量被独立改漂）。
const _: () = assert!(MAX_ASSET > MAX_CONFIG);

/// 顶层键白名单（#850）：配置以特权身份运行，只放行已审计的 mihomo 键。
/// 未列入的键（含上游未来新增的键）一律丢弃，默认拒绝。
/// 不放行：端口/监听类（port、socks-port、listeners、tunnels…）、controller 的
/// unix/pipe/tls/cors 与 external-ui*、tls（证书路径）、experimental、ntp、iptables、
/// ebpf、interface-name、routing-mark 等入站/系统级键；局域网鉴权相关三键
/// （authentication、skip-auth-prefixes、lan-allowed-ips）在 sanitize_nested_fields
/// 中强制校验格式与回环边界。
const ALLOWED_TOP_LEVEL_KEYS: &[&str] = &[
    "mixed-port",
    "external-controller",
    "secret",
    "allow-lan",
    "bind-address",
    "authentication",
    "skip-auth-prefixes",
    "lan-allowed-ips",
    "mode",
    "unified-delay",
    "log-level",
    "ipv6",
    "tcp-concurrent",
    "find-process-mode",
    "global-client-fingerprint",
    "global-ua",
    "etag-support",
    "keep-alive-idle",
    "keep-alive-interval",
    "disable-keep-alive",
    "profile",
    "geodata-mode",
    "geodata-loader",
    "geosite-matcher",
    "geo-auto-update",
    "geo-update-interval",
    "geox-url",
    "dns",
    "hosts",
    "tun",
    "sniffer",
    "proxies",
    "proxy-groups",
    "proxy-providers",
    "rule-providers",
    "rules",
    "sub-rules",
];
/// 订阅 tun 段只放行桌面端 `runtime.rs` 会渲染的键；路由范围、uid/接口包含、
/// `file-descriptor` 等能让订阅改写 SYSTEM 路由或接管描述符的键一律丢弃。
const TUN_ALLOWED_KEYS: &[&str] = &[
    "enable",
    "stack",
    "device",
    "auto-route",
    "auto-redirect",
    "auto-detect-interface",
    "dns-mode",
    "dns-hijack",
    "inet6-address",
    "inet6-route-address",
    "inet6-route-exclude-address",
    "route-exclude-address",
];
const TUN_STACKS: &[&str] = &["gvisor", "system", "mixed"];
const TUN_DNS_MODES: &[&str] = &["native", "disabled"];
/// WireGuard / MASQUE 节点的 `private-key` 是密钥本身，不是文件路径。
const KEY_MATERIAL_PROXY_TYPES: &[&str] = &["wireguard", "masque"];
const MAX_TUN_LIST: usize = 64;

pub struct SanitizedConfig {
    pub document: Value,
    pub provider_paths: Vec<String>,
    pub client_controller: SocketAddr,
    pub client_secret: String,
    pub mixed_port: u16,
}

impl SanitizedConfig {
    pub fn into_yaml_with_controller(
        mut self,
        internal_controller: SocketAddr,
        internal_secret: &str,
    ) -> Result<String, String> {
        if !internal_controller.ip().is_loopback() || internal_controller.port() < 1024 {
            return Err("internal controller must be loopback on port >= 1024".into());
        }
        validate_secret(internal_secret)?;
        let root = self
            .document
            .as_mapping_mut()
            .ok_or("config must be a mapping")?;
        root.insert(
            Value::from("external-controller"),
            Value::from(internal_controller.to_string()),
        );
        root.insert(Value::from("secret"), Value::from(internal_secret));
        reject_merge_and_tags(&self.document)?;
        serde_yaml::to_string(&self.document).map_err(|_| "cannot serialize config".into())
    }
}

pub fn validate_secret(secret: &str) -> Result<(), String> {
    if !(16..=128).contains(&secret.len())
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("invalid controller secret".into());
    }
    Ok(())
}

pub fn relative_path(path: &str) -> Result<String, String> {
    let replaced = path.replace('\\', "/");
    let normalized = replaced.strip_prefix("./").unwrap_or(&replaced);
    let segments: Vec<&str> = normalized.split('/').collect();
    if normalized.is_empty()
        || normalized.contains(':')
        || normalized.starts_with('/')
        || segments.len() < 2
        || segments[0] != "providers"
        || segments.iter().any(|p| {
            let stem = p.split('.').next().unwrap_or("").to_ascii_uppercase();
            p.is_empty()
                || *p == "."
                || *p == ".."
                || p.ends_with(['.', ' '])
                || p.chars().any(|c| c.is_control() || "<>|?*".contains(c))
                || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        })
    {
        return Err("provider paths must stay inside providers/ in service runtime".into());
    }
    let filename = *segments
        .last()
        .ok_or("provider paths must include a filename")?;
    let (file_stem, ext) = filename
        .rsplit_once('.')
        .ok_or("provider files must use an allowed extension")?;
    if file_stem.is_empty()
        || !ALLOWED_PROVIDER_EXTENSIONS
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    {
        return Err("provider file extension is not allowed".into());
    }
    Ok(normalized.to_string())
}

fn reject_tagged(value: &Value) -> Result<(), String> {
    match value {
        Value::Tagged(_) => Err("YAML custom tags are not allowed".into()),
        Value::Sequence(items) => {
            for item in items {
                reject_tagged(item)?;
            }
            Ok(())
        }
        Value::Mapping(map) => {
            for (k, v) in map {
                reject_tagged(k)?;
                reject_tagged(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn reject_merge_and_tags(value: &Value) -> Result<(), String> {
    match value {
        Value::Tagged(_) => Err("YAML custom tags are not allowed".into()),
        Value::Sequence(items) => {
            for item in items {
                reject_merge_and_tags(item)?;
            }
            Ok(())
        }
        Value::Mapping(map) => {
            for (k, v) in map {
                if k.as_str().is_some_and(|s| s.trim() == "<<") {
                    return Err("unexpanded YAML merge keys are not allowed".into());
                }
                reject_merge_and_tags(k)?;
                reject_merge_and_tags(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn apply_top_level_allowlist(root: &mut Mapping) -> Vec<String> {
    let mut dropped: Vec<String> = root
        .keys()
        .filter(|key| {
            !key.as_str()
                .is_some_and(|k| ALLOWED_TOP_LEVEL_KEYS.contains(&k))
        })
        .map(|key| key.as_str().unwrap_or("<non-string key>").to_owned())
        .collect();
    root.retain(|key, _| {
        key.as_str()
            .is_some_and(|k| ALLOWED_TOP_LEVEL_KEYS.contains(&k))
    });
    dropped.sort();
    dropped.dedup();
    dropped
}

/// 白名单内仍含路径/URL 的字段：以特权运行时收紧取值。
fn sanitize_nested_fields(root: &mut Mapping) -> Result<(), String> {
    // geox-url 在 SYSTEM 下载，只允许 https 且 host 必须是公网，其余条目丢弃。
    if let Some(geox) = root.get_mut(Value::from("geox-url")) {
        match geox.as_mapping_mut() {
            Some(map) => map.retain(|_, v| v.as_str().is_some_and(|u| public_url(u, false))),
            None => {
                root.remove(Value::from("geox-url"));
            }
        }
    }
    if let Some(tun) = root.get_mut(Value::from("tun")) {
        if !tun.is_null() {
            sanitize_tun(tun.as_mapping_mut().ok_or("tun must be a mapping")?);
        }
    }
    if let Some(proxies) = root.get_mut(Value::from("proxies")) {
        if let Some(items) = proxies.as_sequence_mut() {
            items
                .iter_mut()
                .filter_map(Value::as_mapping_mut)
                .for_each(sanitize_proxy_files);
        }
    }
    // 代理组测速 URL 非法时丢弃该键（mihomo 回落默认值）。
    if let Some(groups) = root.get_mut(Value::from("proxy-groups")) {
        if let Some(items) = groups.as_sequence_mut() {
            for group in items.iter_mut().filter_map(Value::as_mapping_mut) {
                drop_invalid_url(group, "url");
            }
        }
    }
    sanitize_lan_security(root)?;
    Ok(())
}

fn parse_cidr(value: &str) -> Option<(IpAddr, u8)> {
    let (addr_str, prefix_str) = value.split_once('/')?;
    if prefix_str.is_empty() || prefix_str.contains('/') {
        return None;
    }
    let addr: IpAddr = addr_str.parse().ok()?;
    let prefix: u8 = prefix_str.parse().ok()?;
    let max_prefix = if addr.is_ipv4() { 32 } else { 128 };
    (prefix <= max_prefix).then_some((addr, prefix))
}

fn sanitize_lan_security(root: &Mapping) -> Result<(), String> {
    if let Some(auth) = root.get(Value::from("authentication")) {
        let items = auth
            .as_sequence()
            .filter(|seq| seq.len() <= 16)
            .ok_or("invalid authentication list")?;
        for item in items {
            let entry = item.as_str().ok_or("invalid authentication entry")?;
            let (user, pass) = entry
                .split_once(':')
                .ok_or("invalid authentication entry")?;
            if !(1..=64).contains(&user.len())
                || !(8..=128).contains(&pass.len())
                || !user.bytes().all(|b| b.is_ascii_graphic() && b != b':')
                || !pass.bytes().all(|b| b.is_ascii_graphic() && b != b':')
            {
                return Err("invalid authentication entry".into());
            }
        }
    }
    if let Some(skip) = root.get(Value::from("skip-auth-prefixes")) {
        let items = skip
            .as_sequence()
            .filter(|seq| seq.len() <= 16)
            .ok_or("skip-auth-prefixes only permits loopback CIDRs")?;
        for item in items {
            let entry = item
                .as_str()
                .ok_or("skip-auth-prefixes only permits loopback CIDRs")?;
            let (addr, prefix) =
                parse_cidr(entry).ok_or("skip-auth-prefixes only permits loopback CIDRs")?;
            let loopback_ok = match addr {
                IpAddr::V4(v4) => v4.is_loopback() && (8..=32).contains(&prefix),
                IpAddr::V6(v6) => v6.is_loopback() && prefix == 128,
            };
            if !loopback_ok {
                return Err("skip-auth-prefixes only permits loopback CIDRs".into());
            }
        }
    }
    if let Some(allowed) = root.get(Value::from("lan-allowed-ips")) {
        let items = allowed
            .as_sequence()
            .filter(|seq| seq.len() <= 64)
            .ok_or("invalid lan-allowed-ips entry")?;
        for item in items {
            let entry = item.as_str().ok_or("invalid lan-allowed-ips entry")?;
            if parse_cidr(entry).is_none() {
                return Err("invalid lan-allowed-ips entry".into());
            }
        }
    }
    Ok(())
}

fn drop_invalid_url(map: &mut Mapping, key: &str) {
    let bad = map
        .get(Value::from(key))
        .is_some_and(|v| !v.as_str().is_some_and(|u| public_url(u, true)));
    if bad {
        map.remove(Value::from(key));
    }
}

/// tun 段按字段白名单 + 类型/取值校验；不合法的单个键丢弃，其余保留。
fn sanitize_tun(tun: &mut Mapping) {
    tun.retain(|key, _| key.as_str().is_some_and(|k| TUN_ALLOWED_KEYS.contains(&k)));
    let valid = |key: &str, value: &Value| -> bool {
        match key {
            "enable" | "auto-route" | "auto-redirect" | "auto-detect-interface" => value.is_bool(),
            "stack" => value
                .as_str()
                .is_some_and(|v| TUN_STACKS.contains(&v.to_ascii_lowercase().as_str())),
            "dns-mode" => value
                .as_str()
                .is_some_and(|v| TUN_DNS_MODES.contains(&v.to_ascii_lowercase().as_str())),
            "device" => value.as_str().is_some_and(|v| {
                (1..=15).contains(&v.len())
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }),
            "dns-hijack" => string_list(value, |v| {
                v.len() <= 64
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".:/[]-".contains(&b))
            }),
            _ => string_list(value, is_cidr),
        }
    };
    tun.retain(|key, value| key.as_str().is_some_and(|k| valid(k, value)));
}

fn string_list(value: &Value, item_ok: impl Fn(&str) -> bool) -> bool {
    value.as_sequence().is_some_and(|items| {
        items.len() <= MAX_TUN_LIST && items.iter().all(|i| i.as_str().is_some_and(&item_ok))
    })
}

fn is_cidr(value: &str) -> bool {
    let (addr, prefix) = match value.split_once('/') {
        Some((addr, prefix)) => (addr, Some(prefix)),
        None => (value, None),
    };
    let Ok(ip) = addr.parse::<IpAddr>() else {
        return false;
    };
    let max = if ip.is_ipv4() { 32 } else { 128 };
    prefix.is_none_or(|p| p.parse::<u8>().is_ok_and(|p| p <= max))
}

/// 节点的本地证书/私钥路径不允许由订阅指定。内联 PEM 和 WireGuard/MASQUE 的
/// 密钥（并非路径）保留。
fn sanitize_proxy_files(proxy: &mut Mapping) {
    let key_material = proxy
        .get(Value::from("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| KEY_MATERIAL_PROXY_TYPES.contains(&t.to_ascii_lowercase().as_str()));
    for key in ["ca", "certificate", "private-key"] {
        let Some(value) = proxy.get(Value::from(key)) else {
            continue;
        };
        let inline_pem = value.as_str().is_some_and(|v| v.contains("-----BEGIN"));
        let keep = inline_pem || (key == "private-key" && key_material);
        if !keep {
            proxy.remove(Value::from(key));
        }
    }
}

/// 解析并校验订阅给出的 URL：仅 https（`allow_http` 时含 http），host 必须是公网。
/// 注意：只能识别 IP 字面量和明显的内网域名；域名运行时解析到内网地址无法在此拦截。
fn public_url(value: &str, allow_http: bool) -> bool {
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    match url.scheme() {
        "https" => {}
        "http" if allow_http => {}
        _ => return false,
    }
    match url.host() {
        Some(Host::Domain(domain)) => is_public_domain(domain),
        Some(Host::Ipv4(ip)) => is_public_v4(ip),
        Some(Host::Ipv6(ip)) => is_public_v6(ip),
        None => false,
    }
}

fn is_public_domain(domain: &str) -> bool {
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    domain.contains('.')
        && domain != "localhost"
        && ![
            ".localhost",
            ".local",
            ".internal",
            ".lan",
            ".localdomain",
            ".home.arpa",
        ]
        .iter()
        .any(|suffix| domain.ends_with(suffix))
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..=19).contains(&b))
        || a >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let first = ip.segments()[0];
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || (first == 0x2001 && ip.segments()[1] == 0x0db8))
}

pub fn parse_and_sanitize(bytes: &[u8]) -> Result<SanitizedConfig, String> {
    if bytes.len() as u64 > MAX_CONFIG {
        return Err("config too large".into());
    }
    let mut yaml: Value = serde_yaml::from_slice(bytes).map_err(|_| "invalid config YAML")?;
    reject_tagged(&yaml)?;
    yaml.apply_merge().map_err(|_| "invalid YAML merge")?;
    reject_merge_and_tags(&yaml)?;
    let root = yaml.as_mapping_mut().ok_or("config must be a mapping")?;

    let controller = root
        .get(Value::from("external-controller"))
        .and_then(Value::as_str)
        .ok_or("missing loopback controller")?;
    let client_controller: SocketAddr = controller.parse().map_err(|_| "invalid controller")?;
    if !client_controller.ip().is_loopback() || client_controller.port() < 1024 {
        return Err("controller must be loopback on port >= 1024".into());
    }

    let client_secret = root
        .get(Value::from("secret"))
        .and_then(Value::as_str)
        .ok_or("controller secret missing")?
        .to_owned();
    validate_secret(&client_secret)?;

    let mixed_port = root
        .get(Value::from("mixed-port"))
        .and_then(Value::as_u64)
        .filter(|port| (1024..=65535).contains(port))
        .ok_or("invalid mixed port")? as u16;
    if mixed_port == client_controller.port() {
        return Err("controller port conflicts with mixed-port".into());
    }

    // 被丢弃的键名只供测试断言；刻意不写日志，避免订阅内容进入特权进程的日志。
    let _dropped = apply_top_level_allowlist(root);
    sanitize_nested_fields(root)?;
    root.insert(Value::from("allow-lan"), Value::Bool(false));
    root.insert(Value::from("bind-address"), Value::from("127.0.0.1"));

    if let Some(dns) = root.get_mut(Value::from("dns")) {
        if !dns.is_null() {
            let dns_map = dns.as_mapping_mut().ok_or("dns must be a mapping")?;
            dns_map.remove(Value::from("listen"));
        }
    }

    let mut provider_paths = Vec::new();
    for section in ["proxy-providers", "rule-providers"] {
        if let Some(providers_val) = root.get_mut(Value::from(section)) {
            if providers_val.is_null() {
                continue;
            }
            let providers = providers_val
                .as_mapping_mut()
                .ok_or("providers section must be a mapping")?;
            for provider_val in providers.values_mut() {
                if provider_val.is_null() {
                    continue;
                }
                let provider = provider_val
                    .as_mapping_mut()
                    .ok_or("provider entry must be a mapping")?;
                if let Some(url) = provider.get(Value::from("url")) {
                    if !url.as_str().is_some_and(|u| public_url(u, true)) {
                        return Err("provider url must be a public http(s) URL".into());
                    }
                }
                if let Some(health) = provider
                    .get_mut(Value::from("health-check"))
                    .and_then(Value::as_mapping_mut)
                {
                    drop_invalid_url(health, "url");
                }
                if let Some(path_val) = provider.get_mut(Value::from("path")) {
                    let normalized =
                        relative_path(path_val.as_str().ok_or("invalid provider path")?)?;
                    *path_val = Value::from(normalized.as_str());
                    provider_paths.push(normalized);
                }
            }
        }
    }
    provider_paths.sort();
    provider_paths.dedup();
    if provider_paths.len() > MAX_PROVIDER_FILES {
        return Err("too many local provider files".into());
    }

    Ok(SanitizedConfig {
        document: yaml,
        provider_paths,
        client_controller,
        client_secret,
        mixed_port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn base() -> &'static str {
        "mixed-port: 17890\nexternal-controller: 127.0.0.1:19090\nsecret: abcdef0123456789abcdef\n"
    }

    #[test]
    fn rejects_windows_escape_and_unsafe_provider_paths() {
        for path in [
            "",
            "../x",
            "providers/../x.yaml",
            "a/../../x.yaml",
            "C:\\Windows\\x.yaml",
            "\\\\host\\share\\x.yaml",
            "/etc/x.yaml",
            "providers/.. /escape.yaml",
            "providers/NUL.yaml",
            "providers/COM1.yml",
            "providers/file. ",
            "providers\\..\\x.yaml",
            "providers/a:x.yaml",
            "providers//x.yaml",
            "wintun.dll",
            "runtime.yaml",
            "rules/test.yaml",
            "providers",
            "providers/",
            "providers/.yaml",
            "providers/evil.dll",
            "providers/evil.exe",
            "providers/sub/bin",
            "././providers/a.yaml",
            "Providers/a.yaml",
        ] {
            assert!(relative_path(path).is_err(), "{path}");
        }
        assert_eq!(
            relative_path("./providers/sub/b.mrs").unwrap(),
            "providers/sub/b.mrs"
        );
        assert_eq!(
            relative_path("providers\\c.YML").unwrap(),
            "providers/c.YML"
        );
        for ok in [
            "providers/a.yaml",
            "providers/b.yml",
            "providers/c.txt",
            "providers/d.list",
            "providers/e.mrs",
        ] {
            assert_eq!(relative_path(ok).unwrap(), ok);
        }
    }

    #[test]
    fn blocks_unauthenticated_low_port_or_remote_controllers() {
        assert!(parse_and_sanitize(
            b"mixed-port: 17890\nexternal-controller: 0.0.0.0:19090\nsecret: abcdef0123456789"
        )
        .is_err());
        assert!(parse_and_sanitize(
            b"mixed-port: 17890\nexternal-controller: 127.0.0.1:80\nsecret: abcdef0123456789"
        )
        .is_err());
        assert!(parse_and_sanitize(
            b"mixed-port: 17890\nexternal-controller: 127.0.0.1:19090\nsecret: x"
        )
        .is_err());
        assert!(parse_and_sanitize(
            b"mixed-port: 17890\nexternal-controller: 127.0.0.1:19090\nsecret: bad secret with spaces"
        )
        .is_err());
        assert!(parse_and_sanitize(
            &format!(
                "mixed-port: 17890\nexternal-controller: 127.0.0.1:19090\nsecret: {}\n",
                "a".repeat(129)
            )
            .into_bytes()
        )
        .is_err());
        assert!(parse_and_sanitize(
            b"mixed-port: 80\nexternal-controller: 127.0.0.1:19090\nsecret: abcdef0123456789"
        )
        .is_err());
        assert!(parse_and_sanitize(
            b"mixed-port: 19090\nexternal-controller: 127.0.0.1:19090\nsecret: abcdef0123456789"
        )
        .is_err());
        assert!(parse_and_sanitize(&vec![b' '; MAX_CONFIG as usize + 1]).is_err());
    }

    #[test]
    fn prevents_yaml_merge_and_tag_bypasses_and_strips_dangerous_fields() {
        let smuggled_root = format!(
            "{}danger: &d\n  external-controller-pipe: \\\\.\\pipe\\evil\n  external-ui: C:/Windows\n  listeners: [{{type: mixed, port: 8888}}]\n  tunnels: [tcp,127.0.0.1:1,1.1.1.1:1]\n  allow-lan: true\n  bind-address: 0.0.0.0\n  dns:\n    listen: 0.0.0.0:53\n<<: *d\n",
            base()
        );
        let sanitized = parse_and_sanitize(smuggled_root.as_bytes()).unwrap();
        assert_eq!(
            sanitized.client_controller,
            "127.0.0.1:19090".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(sanitized.client_secret, "abcdef0123456789abcdef");
        assert_eq!(sanitized.mixed_port, 17890);
        let yaml = sanitized
            .into_yaml_with_controller(
                "127.0.0.1:29090".parse().unwrap(),
                "zyxwvutsrqponmlkjihgfedcba987654",
            )
            .unwrap();
        let value: Value = serde_yaml::from_str(&yaml).unwrap();
        assert!(value.get("external-controller-pipe").is_none());
        assert!(value.get("external-ui").is_none());
        assert!(value.get("listeners").is_none());
        assert!(value.get("tunnels").is_none());
        assert!(value["dns"].get("listen").is_none());
        assert_eq!(value["allow-lan"].as_bool(), Some(false));
        assert_eq!(value["bind-address"].as_str(), Some("127.0.0.1"));
        assert_eq!(
            value["external-controller"].as_str(),
            Some("127.0.0.1:29090")
        );
        assert_eq!(
            value["secret"].as_str(),
            Some("zyxwvutsrqponmlkjihgfedcba987654")
        );
        assert!(!yaml.contains("abcdef0123456789abcdef"));

        let smuggled_provider_escape = format!(
            "{}bad: &b\n  path: ../escape.yaml\nrule-providers:\n  x:\n    <<: *b\n",
            base()
        );
        assert!(parse_and_sanitize(smuggled_provider_escape.as_bytes()).is_err());

        let smuggled_provider_dll = format!(
            "{}bad: &b\n  path: wintun.dll\nproxy-providers:\n  x:\n    <<: *b\n",
            base()
        );
        assert!(parse_and_sanitize(smuggled_provider_dll.as_bytes()).is_err());

        let smuggled_dns = format!(
            "{}d: &d\n  listen: 0.0.0.0:53\ndns:\n  <<: *d\n  nameserver: [1.1.1.1]\n",
            base()
        );
        let sanitized_dns = parse_and_sanitize(smuggled_dns.as_bytes()).unwrap();
        assert!(sanitized_dns.document["dns"].get("listen").is_none());
        assert_eq!(
            sanitized_dns.document["dns"]["nameserver"][0].as_str(),
            Some("1.1.1.1")
        );

        let tagged = format!("{}custom: !evil value\n", base());
        assert!(parse_and_sanitize(tagged.as_bytes()).is_err());

        let scalar_merge = format!("{}<<: not-a-map\n", base());
        assert!(parse_and_sanitize(scalar_merge.as_bytes()).is_err());
    }

    #[test]
    fn retains_and_normalizes_safe_providers_and_websocket_routes() {
        let source = format!(
            "{}rule-providers:\n  x:\n    path: ./providers\\sub\\test.yaml\nproxy-providers:\n  y:\n    path: providers/nodes.mrs\n",
            base()
        );
        let sanitized = parse_and_sanitize(source.as_bytes()).unwrap();
        assert_eq!(
            sanitized.provider_paths,
            ["providers/nodes.mrs", "providers/sub/test.yaml"]
        );
        assert_eq!(
            sanitized.document["rule-providers"]["x"]["path"].as_str(),
            Some("providers/sub/test.yaml")
        );

        let ws = format!(
            "{}proxies:\n  - name: test\n    type: vmess\n    ws-opts:\n      path: /websocket\n",
            base()
        );
        assert!(parse_and_sanitize(ws.as_bytes()).is_ok());
    }

    #[test]
    fn top_level_allowlist_keeps_every_allowed_key_and_drops_the_rest() {
        let mut root = Mapping::new();
        for key in ALLOWED_TOP_LEVEL_KEYS {
            root.insert(Value::from(*key), Value::from(1));
        }
        let unknown = [
            "experimental",
            "future-feature",
            "listeners",
            "routing-mark",
            "socks-port",
            "tls",
        ];
        for key in unknown {
            root.insert(Value::from(key), Value::from(1));
        }
        root.insert(Value::from(7), Value::from(1));
        let dropped = apply_top_level_allowlist(&mut root);
        assert_eq!(dropped.len(), unknown.len() + 1);
        for key in unknown {
            assert!(dropped.iter().any(|d| d == key), "{key}");
        }
        let kept: Vec<&str> = root.keys().filter_map(Value::as_str).collect();
        assert_eq!(kept.len(), ALLOWED_TOP_LEVEL_KEYS.len());
        for key in ALLOWED_TOP_LEVEL_KEYS {
            assert!(kept.contains(key), "{key}");
        }
    }

    #[test]
    fn parse_drops_unaudited_keys_end_to_end() {
        let source = format!(
            "{}future-feature: {{path: C:/Windows}}\ntls: {{certificate: C:/x.pem}}\nexperimental: {{a: 1}}\nrouting-mark: 7\nmode: rule\nrules: [\"MATCH,DIRECT\"]\n",
            base()
        );
        let doc = parse_and_sanitize(source.as_bytes()).unwrap().document;
        for key in ["future-feature", "tls", "experimental", "routing-mark"] {
            assert!(doc.get(key).is_none(), "{key}");
        }
        assert_eq!(doc["mode"].as_str(), Some("rule"));
        assert!(doc.get("rules").is_some());
    }

    #[test]
    fn geox_urls_must_be_public_https() {
        let source = format!(
            "{}geox-url:\n  geoip: https://example.com/geoip.dat\n  geosite: http://example.com/geosite.dat\n  mmdb: file:///etc/passwd\n  asn: https://127.0.0.1/a\n  extra: https://10.0.0.5/a\n  other: https://localhost/a\n",
            base()
        );
        let doc = parse_and_sanitize(source.as_bytes()).unwrap().document;
        let geox = doc["geox-url"].as_mapping().unwrap();
        assert_eq!(geox.len(), 1);
        assert!(doc["geox-url"].get("geoip").is_some());
        let not_map = format!("{}geox-url: abc\n", base());
        assert!(parse_and_sanitize(not_map.as_bytes())
            .unwrap()
            .document
            .get("geox-url")
            .is_none());
    }

    #[test]
    fn public_url_rejects_non_public_hosts_and_bad_schemes() {
        for bad in [
            "https://127.0.0.1/a",
            "https://127.1/a",
            "https://2130706433/a",
            "https://0x7f000001/a",
            "https://10.1.2.3/a",
            "https://172.16.0.1/a",
            "https://192.168.1.1/a",
            "https://169.254.169.254/latest",
            "https://100.64.0.1/a",
            "https://0.0.0.0/a",
            "https://[::1]/a",
            "https://[fe80::1]/a",
            "https://[fc00::1]/a",
            "https://[::ffff:127.0.0.1]/a",
            "https://[::ffff:10.0.0.1]/a",
            "https://localhost/a",
            "https://LOCALHOST./a",
            "https://foo.localhost/a",
            "https://printer.local/a",
            "https://intranet/a",
            "https://user@127.0.0.1/a",
            "ftp://example.com/a",
            "file:///etc/passwd",
            "https://",
            "https://exa mple.com/a",
            "",
        ] {
            assert!(!public_url(bad, true), "{bad}");
        }
        assert!(!public_url("http://example.com/a", false));
        for ok in [
            "https://example.com/a?token=1",
            "https://sub.example.org:8443/x",
            "https://8.8.8.8/dns",
            "https://[2606:4700:4700::1111]/dns",
        ] {
            assert!(public_url(ok, false), "{ok}");
        }
        assert!(public_url("http://example.com/a", true));
    }

    #[test]
    fn provider_group_and_health_check_urls_are_checked() {
        for bad in [
            "file:///etc/passwd",
            "https://127.0.0.1/s",
            "https://192.168.0.2/s",
            "https://a b",
        ] {
            let source = format!(
                "{}proxy-providers:\n  x:\n    type: http\n    url: \"{bad}\"\n",
                base()
            );
            assert!(parse_and_sanitize(source.as_bytes()).is_err(), "{bad}");
        }
        let ok = format!(
            "{}proxy-providers:\n  x:\n    type: http\n    url: https://example.com/sub\n    path: providers/x.yaml\n    health-check:\n      url: http://127.0.0.1/gen204\nrule-providers:\n  y:\n    type: http\n    url: http://example.com/r.yaml\n    health-check:\n      url: https://www.gstatic.com/generate_204\nproxy-groups:\n  - name: a\n    type: url-test\n    url: https://169.254.169.254/\n  - name: b\n    type: url-test\n    url: https://www.gstatic.com/generate_204\n",
            base()
        );
        let doc = parse_and_sanitize(ok.as_bytes()).unwrap().document;
        assert!(doc["proxy-providers"]["x"]["health-check"]
            .get("url")
            .is_none());
        assert!(doc["rule-providers"]["y"]["health-check"]
            .get("url")
            .is_some());
        assert!(doc["proxy-groups"][0].get("url").is_none());
        assert!(doc["proxy-groups"][1].get("url").is_some());
    }

    #[test]
    fn tun_section_keeps_only_validated_desktop_fields() {
        let tun = |body: &str| {
            let source = format!("{}tun:\n{body}", base());
            parse_and_sanitize(source.as_bytes()).unwrap().document["tun"].clone()
        };
        let evil = tun(concat!(
            "  enable: true\n  file-descriptor: 3\n  route-address: [0.0.0.0/1]\n  include-uid: [0]\n",
            "  include-interface: [eth0]\n  iproute2-table-index: 1\n  stack: evil\n  device: \"../x\"\n",
            "  auto-route: \"yes\"\n  dns-hijack: [\"any:53\", \"bad value\"]\n",
            "  route-exclude-address: [\"10.0.0.0/8\", \"nope\"]\n  dns-mode: native\n",
        ));
        let map = evil.as_mapping().unwrap();
        let keys: Vec<&str> = map.keys().filter_map(Value::as_str).collect();
        assert_eq!(keys, ["enable", "dns-mode"]);
        let good = tun(concat!(
            "  enable: true\n  stack: gvisor\n  device: Crossbow\n  auto-route: true\n  auto-redirect: true\n",
            "  auto-detect-interface: true\n  dns-mode: native\n  dns-hijack: [\"any:53\", \"tcp://any:53\"]\n",
            "  inet6-address: [\"fdfe:dcba:9876::1/126\"]\n  inet6-route-address: [\"::/1\", \"8000::/1\"]\n",
            "  inet6-route-exclude-address: [\"fe80::/10\"]\n  route-exclude-address: [\"192.168.0.0/16\", \"100.64.0.0/10\"]\n",
        ));
        assert_eq!(good.as_mapping().unwrap().len(), 12);
        assert!(parse_and_sanitize(format!("{}tun: abc\n", base()).as_bytes()).is_err());
    }

    #[test]
    fn proxy_file_fields_follow_protocol_semantics() {
        let source = format!(
            "{}proxies:\n  - name: t\n    type: trojan\n    ca: /etc/ssl/ca.pem\n    certificate: C:/x.pem\n    private-key: /etc/x.key\n    sni: example.com\n  - name: m\n    type: vmess\n    certificate: \"-----BEGIN CERTIFICATE-----\\nabc\\n-----END CERTIFICATE-----\"\n  - name: w\n    type: WireGuard\n    private-key: aGVsbG8vd29ybGQ=\n    public-key: cHVi\n  - name: q\n    type: masque\n    private-key: bWFzcXVl\n",
            base()
        );
        let doc = parse_and_sanitize(source.as_bytes()).unwrap().document;
        let p = &doc["proxies"];
        for key in ["ca", "certificate", "private-key"] {
            assert!(p[0].get(key).is_none(), "{key}");
        }
        assert_eq!(p[0]["sni"].as_str(), Some("example.com"));
        assert!(p[1]["certificate"]
            .as_str()
            .unwrap()
            .contains("BEGIN CERTIFICATE"));
        assert_eq!(p[2]["private-key"].as_str(), Some("aGVsbG8vd29ybGQ="));
        assert_eq!(p[3]["private-key"].as_str(), Some("bWFzcXVl"));
    }

    #[test]
    fn lan_security_keys_are_validated_strictly() {
        let good = format!(
            "{}allow-lan: true\nauthentication:\n  - crossbow:StrongPass123456\nskip-auth-prefixes:\n  - 127.0.0.1/32\n  - ::1/128\nlan-allowed-ips:\n  - 127.0.0.1/32\n  - 192.168.0.0/16\n",
            base()
        );
        let doc = parse_and_sanitize(good.as_bytes()).unwrap().document;
        assert_eq!(
            doc["authentication"][0].as_str(),
            Some("crossbow:StrongPass123456")
        );
        assert_eq!(doc["skip-auth-prefixes"].as_sequence().unwrap().len(), 2);
        assert_eq!(doc["lan-allowed-ips"].as_sequence().unwrap().len(), 2);

        for bad_snippet in [
            "authentication:\n  - crossbow:short\n",
            "authentication:\n  - :StrongPass123456\n",
            "authentication: nope\n",
            "skip-auth-prefixes:\n  - 0.0.0.0/0\n",
            "skip-auth-prefixes:\n  - 192.168.0.0/16\n",
            "lan-allowed-ips:\n  - not-a-cidr\n",
            "lan-allowed-ips:\n  - 192.168.0.0/33\n",
        ] {
            let src = format!("{}{bad_snippet}", base());
            assert!(
                parse_and_sanitize(src.as_bytes()).is_err(),
                "expected reject for {bad_snippet}"
            );
        }
    }
}
