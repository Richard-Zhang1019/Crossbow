//! Shared privileged config whitelist sanitization for TUN mode (#983).
//!
//! Runs whenever `RuntimeConfig.tun_enable` is true so macOS setuid cores receive
//! the same strict whitelist guarantees as the Linux/Windows privileged brokers:
//! no arbitrary `dns.listen`, local TLS/private-key file paths, unsafe `geox-url`,
//! private provider URLs, or escaping provider/rule-set paths.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde_json::Value as JsonValue;
use serde_yaml::{Mapping, Value};
use url::{Host, Url};

const ALLOWED_PROVIDER_EXTENSIONS: &[&str] = &["yaml", "yml", "txt", "list", "mrs"];
const MAX_PROVIDER_FILES: usize = 128;
const MAX_TUN_LIST: usize = 64;

const ALLOWED_MIHOMO_TOP_LEVEL_KEYS: &[&str] = &[
    "mixed-port",
    "external-controller",
    "external-controller-unix",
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
const KEY_MATERIAL_PROXY_TYPES: &[&str] = &["wireguard", "masque"];
const ALLOWED_SINGBOX_TOP_LEVEL_KEYS: &[&str] = &[
    "log",
    "dns",
    "inbounds",
    "outbounds",
    "route",
    "experimental",
];

fn reject_tagged(value: &Value) -> Result<(), String> {
    match value {
        Value::Tagged(_) => Err("YAML custom tags are not allowed in TUN config".into()),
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
        Value::Tagged(_) => Err("YAML custom tags are not allowed in TUN config".into()),
        Value::Sequence(items) => {
            for item in items {
                reject_merge_and_tags(item)?;
            }
            Ok(())
        }
        Value::Mapping(map) => {
            for (k, v) in map {
                if k.as_str().is_some_and(|s| s.trim() == "<<") {
                    return Err("unexpanded YAML merge keys are not allowed in TUN config".into());
                }
                reject_merge_and_tags(k)?;
                reject_merge_and_tags(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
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

pub(crate) fn is_public_url(value: &str, allow_http: bool) -> bool {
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

fn is_cidr_or_bare_ip(value: &str) -> bool {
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

fn string_list(value: &Value, item_ok: impl Fn(&str) -> bool) -> bool {
    value.as_sequence().is_some_and(|items| {
        items.len() <= MAX_TUN_LIST && items.iter().all(|i| i.as_str().is_some_and(&item_ok))
    })
}

fn relative_provider_path(path: &str) -> Result<String, String> {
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
        return Err("provider paths must stay inside providers/ when TUN is enabled".into());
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
        return Err("provider file extension is not allowed when TUN is enabled".into());
    }
    Ok(normalized.to_string())
}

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
            _ => string_list(value, is_cidr_or_bare_ip),
        }
    };
    tun.retain(|key, value| key.as_str().is_some_and(|k| valid(k, value)));
}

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

fn drop_invalid_url(map: &mut Mapping, key: &str) {
    let bad = map
        .get(Value::from(key))
        .is_some_and(|v| !v.as_str().is_some_and(|u| is_public_url(u, true)));
    if bad {
        map.remove(Value::from(key));
    }
}

fn sanitize_lan_security_yaml(root: &Mapping) -> Result<(), String> {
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
            crate::model::validate_lan_credentials(user, pass)?;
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

/// Apply the strict privileged whitelist to a rendered mihomo YAML config.
pub fn sanitize_privileged_mihomo(yaml_text: &str) -> Result<String, String> {
    let mut yaml: Value =
        crate::yaml_util::parse_yaml(yaml_text).map_err(|_| "invalid config YAML")?;
    reject_tagged(&yaml)?;
    yaml.apply_merge().map_err(|_| "invalid YAML merge")?;
    reject_merge_and_tags(&yaml)?;
    let root = yaml.as_mapping_mut().ok_or("config must be a mapping")?;

    root.retain(|key, _| {
        key.as_str()
            .is_some_and(|k| ALLOWED_MIHOMO_TOP_LEVEL_KEYS.contains(&k))
    });

    if let Some(unix_sock) = root
        .get(Value::from("external-controller-unix"))
        .and_then(Value::as_str)
    {
        if unix_sock.is_empty()
            || !unix_sock.starts_with('/')
            || unix_sock.split('/').any(|s| s == "..")
            || unix_sock.chars().any(char::is_control)
        {
            return Err("invalid external-controller-unix path".into());
        }
    } else if root.contains_key(Value::from("external-controller-unix")) {
        root.remove(Value::from("external-controller-unix"));
    }

    if let Some(geox) = root.get_mut(Value::from("geox-url")) {
        match geox.as_mapping_mut() {
            Some(map) => map.retain(|_, v| v.as_str().is_some_and(|u| is_public_url(u, false))),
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
    if let Some(groups) = root.get_mut(Value::from("proxy-groups")) {
        if let Some(items) = groups.as_sequence_mut() {
            for group in items.iter_mut().filter_map(Value::as_mapping_mut) {
                drop_invalid_url(group, "url");
            }
        }
    }
    if let Some(dns) = root.get_mut(Value::from("dns")) {
        if !dns.is_null() {
            let dns_map = dns.as_mapping_mut().ok_or("dns must be a mapping")?;
            dns_map.remove(Value::from("listen"));
        }
    }
    sanitize_lan_security_yaml(root)?;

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
                let has_public_url = if let Some(url) = provider.get(Value::from("url")) {
                    if !url.as_str().is_some_and(|u| is_public_url(u, true)) {
                        return Err("provider url must be a public http(s) URL".into());
                    }
                    true
                } else {
                    false
                };
                if let Some(health) = provider
                    .get_mut(Value::from("health-check"))
                    .and_then(Value::as_mapping_mut)
                {
                    drop_invalid_url(health, "url");
                }
                let is_http = provider
                    .get(Value::from("type"))
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.eq_ignore_ascii_case("http"));
                if let Some(path_val) = provider.get(Value::from("path")).and_then(Value::as_str) {
                    match relative_provider_path(path_val) {
                        Ok(normalized) => {
                            provider.insert(Value::from("path"), Value::from(normalized.as_str()));
                            provider_paths.push(normalized);
                        }
                        Err(err) => {
                            if is_http || has_public_url {
                                provider.remove(Value::from("path"));
                            } else {
                                return Err(err);
                            }
                        }
                    }
                } else if provider.contains_key(Value::from("path")) {
                    if is_http || has_public_url {
                        provider.remove(Value::from("path"));
                    } else {
                        return Err("invalid provider path".into());
                    }
                }
            }
        }
    }
    provider_paths.sort();
    provider_paths.dedup();
    if provider_paths.len() > MAX_PROVIDER_FILES {
        return Err("too many local provider files".into());
    }

    serde_yaml::to_string(&yaml).map_err(|_| "cannot serialize config".into())
}

fn strip_tls_file_paths(value: &mut JsonValue) {
    match value {
        JsonValue::Object(map) => {
            if let Some(tls) = map.get_mut("tls").and_then(JsonValue::as_object_mut) {
                for key in ["certificate_path", "key_path", "ca_path"] {
                    tls.remove(key);
                }
            }
            for child in map.values_mut() {
                strip_tls_file_paths(child);
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                strip_tls_file_paths(item);
            }
        }
        _ => {}
    }
}

fn safe_local_srs_path(raw: &str) -> bool {
    let replaced = raw.replace('\\', "/");
    let normalized = replaced.strip_prefix("./").unwrap_or(&replaced);
    let segments: Vec<&str> = normalized.split('/').collect();
    !normalized.is_empty()
        && !normalized.contains(':')
        && !normalized.starts_with('/')
        && segments.iter().all(|s| {
            !s.is_empty()
                && *s != "."
                && *s != ".."
                && !s.ends_with(['.', ' '])
                && !s.chars().any(|c| c.is_control() || "<>|?*".contains(c))
        })
        && normalized.to_ascii_lowercase().ends_with(".srs")
}

/// Apply privileged whitelist sanitization to a rendered sing-box JSON config.
pub fn sanitize_privileged_singbox(json_text: &str) -> Result<String, String> {
    let mut doc: JsonValue =
        serde_json::from_str(json_text).map_err(|e| format!("invalid sing-box JSON: {e}"))?;
    let root = doc
        .as_object_mut()
        .ok_or("sing-box config must be a JSON object")?;
    root.retain(|key, _| ALLOWED_SINGBOX_TOP_LEVEL_KEYS.contains(&key.as_str()));

    if let Some(inbounds) = root.get_mut("inbounds").and_then(JsonValue::as_array_mut) {
        inbounds.retain(|item| {
            matches!(
                item.get("type").and_then(JsonValue::as_str),
                Some("mixed" | "tun")
            )
        });
        for item in inbounds.iter_mut() {
            strip_tls_file_paths(item);
        }
    }
    if let Some(outbounds) = root.get_mut("outbounds") {
        strip_tls_file_paths(outbounds);
    }
    if let Some(exp) = root
        .get_mut("experimental")
        .and_then(JsonValue::as_object_mut)
    {
        exp.retain(|key, _| matches!(key.as_str(), "clash_api" | "cache_file"));
        if let Some(api) = exp.get_mut("clash_api").and_then(JsonValue::as_object_mut) {
            for key in [
                "external_ui",
                "external_ui_download_url",
                "external_ui_download_detour",
            ] {
                api.remove(key);
            }
        }
        if let Some(cache) = exp.get_mut("cache_file").and_then(JsonValue::as_object_mut) {
            let unsafe_path = cache.get("path").is_some_and(|v| {
                !v.as_str().is_some_and(|p| {
                    !p.starts_with('/')
                        && !p.starts_with('\\')
                        && !p.contains(':')
                        && !p.replace('\\', "/").split('/').any(|s| s == "..")
                })
            });
            if unsafe_path {
                cache.remove("path");
            }
        }
    }
    if let Some(rule_sets) = root
        .get_mut("route")
        .and_then(|r| r.get_mut("rule_set"))
        .and_then(JsonValue::as_array_mut)
    {
        for set in rule_sets.iter() {
            let kind = set.get("type").and_then(JsonValue::as_str).unwrap_or("");
            if kind == "remote" {
                if !set
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .is_some_and(|u| is_public_url(u, true))
                {
                    return Err("remote rule_set url must be a public http(s) URL".into());
                }
            } else if kind == "local"
                && !set
                    .get("path")
                    .and_then(JsonValue::as_str)
                    .is_some_and(safe_local_srs_path)
            {
                return Err("local rule_set path must be a safe relative .srs path".into());
            }
        }
    }
    serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mihomo_whitelist_strips_dangerous_keys_and_validates_providers() {
        let input = r#"
mixed-port: 7897
port: 7890
socks-port: 7891
external-ui: /tmp/ui
tls:
  certificate: /etc/ssl/cert.pem
ebpf:
  redirect-to-tun: [eth0]
iptables:
  enable: true
listeners:
  - name: bad
dns:
  enable: true
  listen: 0.0.0.0:53
geox-url:
  mmdb: https://example.com/geoip.metadb
  geoip: http://example.com/insecure.dat
  geosite: https://127.0.0.1/local.dat
proxies:
  - name: trojan-1
    type: trojan
    ca: /etc/ssl/ca.pem
    certificate: /etc/ssl/client.pem
    private-key: /etc/ssl/client.key
    sni: example.com
  - name: vmess-pem
    type: vmess
    certificate: "-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----"
  - name: wg
    type: wireguard
    private-key: aGVsbG8vd29ybGQ=
proxy-groups:
  - name: g
    type: select
    url: http://127.0.0.1/check
    proxies: [trojan-1]
proxy-providers:
  remote-sub:
    type: http
    url: https://example.com/sub.yaml
    path: /etc/passwd
    health-check:
      enable: true
      url: http://192.168.1.1/probe
rule-providers:
  safe-local:
    type: file
    path: ./providers/rules/cn.yaml
rules:
  - MATCH,DIRECT
"#;
        let out = sanitize_privileged_mihomo(input).unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        for forbidden in [
            "port",
            "socks-port",
            "external-ui",
            "tls",
            "ebpf",
            "iptables",
            "listeners",
        ] {
            assert!(
                doc.get(forbidden).is_none(),
                "expected stripped: {forbidden}"
            );
        }
        assert!(doc["dns"].get("listen").is_none());
        assert_eq!(doc["geox-url"].as_mapping().unwrap().len(), 1);
        assert_eq!(
            doc["geox-url"]["mmdb"].as_str(),
            Some("https://example.com/geoip.metadb")
        );
        assert!(doc["proxies"][0].get("ca").is_none());
        assert!(doc["proxies"][0].get("certificate").is_none());
        assert!(doc["proxies"][0].get("private-key").is_none());
        assert!(doc["proxies"][1]["certificate"]
            .as_str()
            .unwrap()
            .contains("BEGIN CERTIFICATE"));
        assert_eq!(
            doc["proxies"][2]["private-key"].as_str(),
            Some("aGVsbG8vd29ybGQ=")
        );
        assert!(doc["proxy-groups"][0].get("url").is_none());
        assert!(doc["proxy-providers"]["remote-sub"].get("path").is_none());
        assert!(doc["proxy-providers"]["remote-sub"]["health-check"]
            .get("url")
            .is_none());
        assert_eq!(
            doc["rule-providers"]["safe-local"]["path"].as_str(),
            Some("providers/rules/cn.yaml")
        );

        let bad_file_provider = "rule-providers:\n  evil:\n    type: file\n    path: /etc/passwd\n";
        assert!(sanitize_privileged_mihomo(bad_file_provider).is_err());
        let bad_escape_provider =
            "rule-providers:\n  evil:\n    type: file\n    path: providers/../secret.yaml\n";
        assert!(sanitize_privileged_mihomo(bad_escape_provider).is_err());
        let bad_private_url =
            "proxy-providers:\n  evil:\n    type: http\n    url: http://127.0.0.1:8080/sub\n";
        assert!(sanitize_privileged_mihomo(bad_private_url).is_err());
    }

    #[test]
    fn singbox_whitelist_strips_tls_file_paths_and_validates_rule_sets() {
        let input = serde_json::json!({
            "log": { "level": "info" },
            "ntp": { "enabled": true },
            "inbounds": [
                { "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7897 },
                { "type": "http", "tag": "extra", "listen": "0.0.0.0", "listen_port": 9999 },
                { "type": "tun", "tag": "tun-in" }
            ],
            "outbounds": [
                {
                    "type": "vless",
                    "tag": "node",
                    "tls": {
                        "enabled": true,
                        "certificate_path": "/etc/ssl/cert.pem",
                        "key_path": "/etc/ssl/key.pem",
                        "ca_path": "/etc/ssl/ca.pem",
                        "server_name": "example.com"
                    }
                }
            ],
            "route": {
                "rule_set": [
                    { "type": "remote", "tag": "geo", "url": "https://example.com/cn.srs" },
                    { "type": "local", "tag": "local-bare", "path": "cn.srs" },
                    { "type": "local", "tag": "local-dir", "path": "rule-sets/geosite-cn.srs" }
                ]
            },
            "experimental": {
                "clash_api": { "external_controller": "127.0.0.1:9090", "external_ui": "/tmp/ui" },
                "cache_file": { "enabled": true, "path": "/etc/passwd" },
                "v2ray_api": { "listen": "0.0.0.0:10085" }
            }
        });
        let out = sanitize_privileged_singbox(&input.to_string()).unwrap();
        let doc: JsonValue = serde_json::from_str(&out).unwrap();
        assert!(doc.get("ntp").is_none());
        assert_eq!(doc["inbounds"].as_array().unwrap().len(), 2);
        let tls = &doc["outbounds"][0]["tls"];
        assert!(tls.get("certificate_path").is_none());
        assert!(tls.get("key_path").is_none());
        assert!(tls.get("ca_path").is_none());
        assert_eq!(tls["server_name"], "example.com");
        assert!(doc["experimental"]["clash_api"]
            .get("external_ui")
            .is_none());
        assert!(doc["experimental"]["cache_file"].get("path").is_none());
        assert!(doc["experimental"].get("v2ray_api").is_none());

        let bad_local = serde_json::json!({
            "route": { "rule_set": [{ "type": "local", "tag": "evil", "path": "/etc/passwd" }] }
        });
        assert!(sanitize_privileged_singbox(&bad_local.to_string()).is_err());
        let bad_traversal = serde_json::json!({
            "route": { "rule_set": [{ "type": "local", "tag": "evil", "path": "../secret.srs" }] }
        });
        assert!(sanitize_privileged_singbox(&bad_traversal.to_string()).is_err());
        let bad_ext = serde_json::json!({
            "route": { "rule_set": [{ "type": "local", "tag": "evil", "path": "rule-sets/evil.json" }] }
        });
        assert!(sanitize_privileged_singbox(&bad_ext.to_string()).is_err());
        let bad_remote = serde_json::json!({
            "route": { "rule_set": [{ "type": "remote", "tag": "evil", "url": "http://127.0.0.1/x.srs" }] }
        });
        assert!(sanitize_privileged_singbox(&bad_remote.to_string()).is_err());
    }
}
