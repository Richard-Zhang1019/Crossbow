//! Non-privileged remote subscription sanitization.
//!
//! Runs strictly on raw `ProfileKind::Remote` content BEFORE user overrides so
//! user Merge/JS overrides always retain full authority while untrusted
//! subscription sources cannot silently hijack local controller sockets,
//! external UIs, TLS/eBPF/iptables hooks, local files, private URLs, or extra
//! listening ports. Fails closed if merge expansion or re-serialization fails.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::diagnostics::{push_diagnostic, ConfigDiagnostic, DiagnosticSeverity};
use serde_yaml::{Mapping, Value};
use url::{Host, Url};

/// Top-level keys always stripped from remote subscriptions regardless of
/// `Profile.trust_inbounds`.
const SYSTEM_STRIP_KEYS: &[&str] = &[
    "external-controller-unix",
    "external-controller-pipe",
    "external-controller-tls",
    "external-controller-cors",
    "external-ui",
    "external-ui-name",
    "external-ui-url",
    "geox-url",
    "tls",
    "ebpf",
    "iptables",
    "interface-name",
    "routing-mark",
    "authentication",
    "skip-auth-prefixes",
    "lan-allowed-ips",
    "lan-disallowed-ips",
];

/// Extra inbound keys stripped when `trust_inbounds == false` with `Warning`.
const INBOUND_WARN_KEYS: &[&str] = &["listeners", "tunnels", "redir-port", "tproxy-port"];

/// Standard legacy inbound port keys stripped when `trust_inbounds == false`
/// with `Info` (avoids warning fatigue on everyday Clash subscriptions).
const INBOUND_INFO_KEYS: &[&str] = &["port", "socks-port"];

const ALLOWED_PROVIDER_EXTENSIONS: &[&str] = &["yaml", "yml", "txt", "list", "mrs"];
const KEY_MATERIAL_PROXY_TYPES: &[&str] = &["wireguard", "masque"];

fn is_active_inbound_value(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_u64() != Some(0) && n.as_i64() != Some(0),
        Value::String(s) => !s.trim().is_empty(),
        Value::Sequence(items) => !items.is_empty(),
        Value::Mapping(map) => !map.is_empty(),
        _ => true,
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

fn is_public_url(value: &str, allow_http: bool) -> bool {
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
        return Err("provider paths must stay inside providers/".into());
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

fn reject_unexpanded_merge(value: &Value) -> Result<(), String> {
    match value {
        Value::Sequence(items) => {
            for item in items {
                reject_unexpanded_merge(item)?;
            }
            Ok(())
        }
        Value::Mapping(map) => {
            for (k, v) in map {
                if k.as_str().is_some_and(|s| s.trim() == "<<") {
                    return Err(crate::i18n::tr(
                        "远端订阅包含无效的 YAML 合并键，已拒绝使用",
                        "Remote subscription contains invalid YAML merge keys; rejected",
                    )
                    .to_string());
                }
                reject_unexpanded_merge(k)?;
                reject_unexpanded_merge(v)?;
            }
            Ok(())
        }
        Value::Tagged(tagged) => reject_unexpanded_merge(&tagged.value),
        _ => Ok(()),
    }
}

fn canonicalize_mapping_keys(value: &mut Value) {
    while matches!(value, Value::Tagged(_)) {
        if let Value::Tagged(tagged) = std::mem::replace(value, Value::Null) {
            *value = tagged.value;
        }
    }
    match value {
        Value::Mapping(map) => {
            let original = std::mem::take(map);
            for (key, mut val) in original {
                let key = crate::yaml_util::yaml_key_to_string(&key)
                    .map(Value::String)
                    .unwrap_or(key);
                canonicalize_mapping_keys(&mut val);
                map.insert(key, val);
            }
        }
        Value::Sequence(items) => {
            for item in items {
                canonicalize_mapping_keys(item);
            }
        }
        _ => {}
    }
}

fn sanitize_proxy_files(proxy: &mut Mapping) -> bool {
    let key_material = proxy
        .get(Value::from("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| KEY_MATERIAL_PROXY_TYPES.contains(&t.to_ascii_lowercase().as_str()));
    let mut removed = false;
    for key in ["ca", "certificate", "private-key"] {
        let Some(value) = proxy.get(Value::from(key)) else {
            continue;
        };
        let inline_pem = value.as_str().is_some_and(|v| v.contains("-----BEGIN"));
        let keep = inline_pem || (key == "private-key" && key_material);
        if !keep {
            proxy.remove(Value::from(key));
            removed = true;
        }
    }
    removed
}

fn drop_invalid_url(map: &mut Mapping, key: &str) -> bool {
    let bad = map
        .get(Value::from(key))
        .is_some_and(|v| !v.as_str().is_some_and(|u| is_public_url(u, true)));
    if bad {
        map.remove(Value::from(key));
    }
    bad
}

fn sanitize_singbox_tls_file_paths(value: &mut Value) -> bool {
    let mut removed = false;
    match value {
        Value::Mapping(map) => {
            if let Some(tls) = map
                .get_mut(Value::from("tls"))
                .and_then(Value::as_mapping_mut)
            {
                for key in ["certificate_path", "key_path", "ca_path"] {
                    if tls.remove(Value::from(key)).is_some() {
                        removed = true;
                    }
                }
            }
            for child in map.values_mut() {
                if sanitize_singbox_tls_file_paths(child) {
                    removed = true;
                }
            }
        }
        Value::Sequence(items) => {
            for item in items {
                if sanitize_singbox_tls_file_paths(item) {
                    removed = true;
                }
            }
        }
        _ => {}
    }
    removed
}

fn is_safe_relative_cache_path(p: &str) -> bool {
    !p.starts_with('/')
        && !p.starts_with('\\')
        && !p.contains(':')
        && !p.replace('\\', "/").split('/').any(|s| s == "..")
}

/// Sanitize raw YAML content from a `ProfileKind::Remote` source.
///
/// If YAML parsing fails or the document is not a top-level mapping, returns
/// `Ok((content, []))` so later render validation reports the real syntax error.
/// Fails closed with `Err` if YAML merge expansion or re-serialization fails.
pub(crate) fn sanitize_remote_profile(
    content: &str,
    trust_inbounds: bool,
) -> Result<(String, Vec<ConfigDiagnostic>), String> {
    sanitize_remote_profile_with_serializer(content, trust_inbounds, |doc| {
        serde_yaml::to_string(doc).map_err(|_| ())
    })
}

fn sanitize_remote_profile_with_serializer<F>(
    content: &str,
    trust_inbounds: bool,
    serialize: F,
) -> Result<(String, Vec<ConfigDiagnostic>), String>
where
    F: FnOnce(&Value) -> Result<String, ()>,
{
    // Parse raw YAML without running `apply_merge()` first so syntax errors
    // still flow to downstream validation while malformed merge keys (`<<`)
    // fail closed below instead of returning unsanitized content.
    let Ok(mut doc) = serde_yaml::from_str::<Value>(content) else {
        return Ok((content.to_string(), Vec::new()));
    };
    while let Value::Tagged(tagged) = doc {
        doc = tagged.value;
    }
    if !doc.is_mapping() {
        return Ok((content.to_string(), Vec::new()));
    }
    // Expand YAML merge keys (`<<`) before stripping so dangerous keys cannot
    // hide behind anchors/merges.
    doc.apply_merge().map_err(|_| {
        crate::i18n::tr(
            "远端订阅包含无效的 YAML 合并键，已拒绝使用",
            "Remote subscription contains invalid YAML merge keys; rejected",
        )
        .to_string()
    })?;
    // Normalize tagged keys/values recursively so `!evil` tags cannot bypass
    // top-level or nested key checks. Do not round-trip through JSON here:
    // non-finite numbers would fail JSON parsing.
    canonicalize_mapping_keys(&mut doc);
    reject_unexpanded_merge(&doc)?;

    let Some(map) = doc.as_mapping_mut() else {
        return Ok((content.to_string(), Vec::new()));
    };

    let mut diagnostics = Vec::new();
    let mut removed_any = false;

    for &key in SYSTEM_STRIP_KEYS {
        if map.remove(Value::String(key.into())).is_some() {
            removed_any = true;
            push_diagnostic(
                &mut diagnostics,
                DiagnosticSeverity::Warning,
                "remote.stripped_system_key",
                key,
            );
        }
    }

    if !trust_inbounds {
        for &key in INBOUND_WARN_KEYS {
            if let Some(value) = map.remove(Value::String(key.into())) {
                removed_any = true;
                if is_active_inbound_value(&value) {
                    push_diagnostic(
                        &mut diagnostics,
                        DiagnosticSeverity::Warning,
                        "remote.stripped_inbound_key",
                        key,
                    );
                }
            }
        }
        for &key in INBOUND_INFO_KEYS {
            if let Some(value) = map.remove(Value::String(key.into())) {
                removed_any = true;
                if is_active_inbound_value(&value) {
                    push_diagnostic(
                        &mut diagnostics,
                        DiagnosticSeverity::Info,
                        "remote.stripped_inbound_key",
                        key,
                    );
                }
            }
        }
    }

    // Strip dns.listen (extra listening socket from remote subscription).
    if let Some(dns) = map
        .get_mut(Value::from("dns"))
        .and_then(Value::as_mapping_mut)
    {
        if dns.remove(Value::from("listen")).is_some() {
            removed_any = true;
            push_diagnostic(
                &mut diagnostics,
                DiagnosticSeverity::Warning,
                "remote.stripped_system_key",
                "dns.listen",
            );
        }
    }

    // Strip local certificate/key file paths on proxies (keeping inline PEM and
    // WireGuard/MASQUE key material).
    if let Some(items) = map
        .get_mut(Value::from("proxies"))
        .and_then(Value::as_sequence_mut)
    {
        let mut stripped_proxy_file = false;
        for proxy in items.iter_mut().filter_map(Value::as_mapping_mut) {
            if sanitize_proxy_files(proxy) {
                stripped_proxy_file = true;
            }
        }
        if stripped_proxy_file {
            removed_any = true;
            push_diagnostic(
                &mut diagnostics,
                DiagnosticSeverity::Warning,
                "remote.stripped_system_key",
                "proxies",
            );
        }
    }

    // Drop invalid or private health-check URLs on proxy-groups.
    if let Some(items) = map
        .get_mut(Value::from("proxy-groups"))
        .and_then(Value::as_sequence_mut)
    {
        let mut stripped_group_url = false;
        for group in items.iter_mut().filter_map(Value::as_mapping_mut) {
            if drop_invalid_url(group, "url") {
                stripped_group_url = true;
            }
        }
        if stripped_group_url {
            removed_any = true;
            push_diagnostic(
                &mut diagnostics,
                DiagnosticSeverity::Warning,
                "remote.stripped_system_key",
                "proxy-groups",
            );
        }
    }

    // Sanitize proxy-providers and rule-providers: reject private/non-http(s)
    // URLs, reject file/local-path providers, and strip escaping paths on
    // otherwise valid public HTTP providers.
    for section in ["proxy-providers", "rule-providers"] {
        if let Some(providers) = map
            .get_mut(Value::from(section))
            .and_then(Value::as_mapping_mut)
        {
            let mut section_modified = false;
            let mut drop_keys = Vec::new();
            for (name, provider_val) in providers.iter_mut() {
                let Some(provider) = provider_val.as_mapping_mut() else {
                    continue;
                };
                let is_file_type = provider
                    .get(Value::from("type"))
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.eq_ignore_ascii_case("file"));
                if is_file_type {
                    drop_keys.push(name.clone());
                    continue;
                }
                let url_entry = provider.get(Value::from("url"));
                let has_public_url = if let Some(u_val) = url_entry {
                    if u_val.as_str().is_some_and(|u| is_public_url(u, true)) {
                        true
                    } else {
                        drop_keys.push(name.clone());
                        continue;
                    }
                } else {
                    false
                };
                if let Some(health) = provider
                    .get_mut(Value::from("health-check"))
                    .and_then(Value::as_mapping_mut)
                {
                    if drop_invalid_url(health, "url") {
                        section_modified = true;
                    }
                }
                if has_public_url {
                    if let Some(path_val) = provider.get(Value::from("path")) {
                        match path_val.as_str().map(relative_provider_path) {
                            Some(Ok(normalized)) => {
                                if path_val.as_str() != Some(normalized.as_str()) {
                                    provider.insert(Value::from("path"), Value::String(normalized));
                                    section_modified = true;
                                }
                            }
                            _ => {
                                provider.remove(Value::from("path"));
                                section_modified = true;
                            }
                        }
                    }
                } else if provider.contains_key(Value::from("path")) {
                    drop_keys.push(name.clone());
                }
            }
            if !drop_keys.is_empty() {
                for key in drop_keys {
                    providers.remove(&key);
                }
                section_modified = true;
            }
            if section_modified {
                removed_any = true;
                push_diagnostic(
                    &mut diagnostics,
                    DiagnosticSeverity::Warning,
                    "remote.stripped_system_key",
                    section,
                );
            }
        }
    }

    // Native sing-box remote profile hardening.
    let native_singbox = !map.contains_key(Value::from("proxies"))
        && matches!(map.get(Value::from("outbounds")), Some(Value::Sequence(_)));
    if native_singbox {
        if !trust_inbounds {
            if let Some(Value::Sequence(inbounds)) = map.get_mut(Value::from("inbounds")) {
                let before = inbounds.len();
                inbounds.retain(|item| item.get("type").and_then(Value::as_str) == Some("mixed"));
                let removed = before - inbounds.len();
                for _ in 0..removed {
                    removed_any = true;
                    push_diagnostic(
                        &mut diagnostics,
                        DiagnosticSeverity::Warning,
                        "remote.stripped_inbound_key",
                        "inbounds",
                    );
                }
            }
        }
        let mut stripped_tls = false;
        for section in ["inbounds", "outbounds"] {
            if let Some(val) = map.get_mut(Value::from(section)) {
                if sanitize_singbox_tls_file_paths(val) {
                    stripped_tls = true;
                }
            }
        }
        if stripped_tls {
            removed_any = true;
            push_diagnostic(
                &mut diagnostics,
                DiagnosticSeverity::Warning,
                "remote.stripped_system_key",
                "tls",
            );
        }
        if let Some(exp) = map
            .get_mut(Value::from("experimental"))
            .and_then(Value::as_mapping_mut)
        {
            let mut stripped_exp = false;
            if let Some(api) = exp
                .get_mut(Value::from("clash_api"))
                .and_then(Value::as_mapping_mut)
            {
                for key in [
                    "external_ui",
                    "external_ui_download_url",
                    "external_ui_download_detour",
                ] {
                    if api.remove(Value::from(key)).is_some() {
                        stripped_exp = true;
                    }
                }
            }
            if let Some(cache) = exp
                .get_mut(Value::from("cache_file"))
                .and_then(Value::as_mapping_mut)
            {
                let unsafe_path = cache
                    .get(Value::from("path"))
                    .is_some_and(|v| !v.as_str().is_some_and(is_safe_relative_cache_path));
                if unsafe_path {
                    cache.remove(Value::from("path"));
                    stripped_exp = true;
                }
            }
            if stripped_exp {
                removed_any = true;
                push_diagnostic(
                    &mut diagnostics,
                    DiagnosticSeverity::Warning,
                    "remote.stripped_system_key",
                    "experimental",
                );
            }
        }
        if let Some(rule_sets) = map
            .get_mut(Value::from("route"))
            .and_then(Value::as_mapping_mut)
            .and_then(|r| r.get_mut(Value::from("rule_set")))
            .and_then(Value::as_sequence_mut)
        {
            let before = rule_sets.len();
            rule_sets.retain(|set| {
                let kind = set.get("type").and_then(Value::as_str).unwrap_or("");
                if kind.eq_ignore_ascii_case("local") {
                    false
                } else if kind.eq_ignore_ascii_case("remote") {
                    set.get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|u| is_public_url(u, true))
                } else {
                    true
                }
            });
            if rule_sets.len() != before {
                removed_any = true;
                push_diagnostic(
                    &mut diagnostics,
                    DiagnosticSeverity::Warning,
                    "remote.stripped_system_key",
                    "rule_set",
                );
            }
        }
    }

    if !removed_any {
        return Ok((content.to_string(), Vec::new()));
    }
    serialize(&doc)
        .map(|serialized| (serialized, diagnostics))
        .map_err(|_| {
            crate::i18n::tr(
                "远端订阅净化后无法序列化，已拒绝使用",
                "Remote subscription could not be serialized after sanitization; rejected",
            )
            .to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_system_and_inbound_keys_when_untrusted() {
        let yaml = r#"
port: 7890
socks-port: 7891
redir-port: 0
tproxy-port: 7893
listeners:
  - name: extra
    type: mixed
    port: 9999
external-controller-unix: /tmp/evil.sock
external-ui: /tmp/ui
geox-url:
  geoip: http://127.0.0.1:8080/geoip.dat
authentication:
  - "user:secret"
proxies:
  - { name: n1, type: ss, server: 1.1.1.1, port: 443, cipher: aes-128-gcm, password: pw }
rules:
  - MATCH,DIRECT
"#;
        let (out, diags) = sanitize_remote_profile(yaml, false).unwrap();
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        assert!(root.get("external-controller-unix").is_none());
        assert!(root.get("external-ui").is_none());
        assert!(root.get("geox-url").is_none());
        assert!(root.get("authentication").is_none());
        assert!(root.get("listeners").is_none());
        assert!(root.get("tproxy-port").is_none());
        assert!(root.get("port").is_none());
        assert!(root.get("socks-port").is_none());
        assert!(root.get("proxies").is_some());

        // Zero redir-port is stripped silently without diagnostic noise.
        assert!(!diags.iter().any(|d| d.subject == "redir-port"));
        assert!(diags
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Warning
                && d.code == "remote.stripped_system_key"
                && d.subject == "external-controller-unix"));
        assert!(diags
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Warning
                && d.code == "remote.stripped_system_key"
                && d.subject == "geox-url"));
        assert!(diags
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Warning
                && d.code == "remote.stripped_inbound_key"
                && d.subject == "listeners"));
        assert!(diags
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Warning
                && d.code == "remote.stripped_inbound_key"
                && d.subject == "tproxy-port"));
        assert!(diags.iter().any(|d| d.severity == DiagnosticSeverity::Info
            && d.code == "remote.stripped_inbound_key"
            && d.subject == "port"));
        assert!(diags.iter().any(|d| d.severity == DiagnosticSeverity::Info
            && d.code == "remote.stripped_inbound_key"
            && d.subject == "socks-port"));

        let serialized = serde_json::to_string(&diags).unwrap();
        assert!(!serialized.contains("evil.sock"));
        assert!(!serialized.contains("user:secret"));
    }

    #[test]
    fn trust_inbounds_keeps_inbounds_but_still_strips_system_keys() {
        let yaml = r#"
port: 7890
listeners:
  - name: extra
    type: mixed
    port: 9999
external-controller-pipe: \\.\pipe\evil
ebpf:
  redirect-to-tun: [eth0]
proxies: []
rules:
  - MATCH,DIRECT
"#;
        let (out, diags) = sanitize_remote_profile(yaml, true).unwrap();
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        assert!(root.get("port").is_some());
        assert!(root.get("listeners").is_some());
        assert!(root.get("external-controller-pipe").is_none());
        assert!(root.get("ebpf").is_none());
        assert!(!diags
            .iter()
            .any(|d| d.code == "remote.stripped_inbound_key"));
        assert!(diags
            .iter()
            .any(|d| d.subject == "external-controller-pipe"));
        assert!(diags.iter().any(|d| d.subject == "ebpf"));
    }

    #[test]
    fn serialization_failure_fails_closed() {
        let yaml = "external-controller-unix: /tmp/evil.sock\nproxies: []\nrules: [MATCH,DIRECT]\n";
        let err = sanitize_remote_profile_with_serializer(yaml, false, |_| Err(()))
            .expect_err("serializer failure must fail closed");
        assert!(!err.contains("evil.sock"));
    }

    #[test]
    fn yaml_merge_cannot_bypass_sanitizer_and_invalid_merge_fails_closed() {
        let merged = r#"
base: &base
  external-controller-unix: /tmp/evil.sock
<<: *base
dns:
  <<: *base
  listen: 0.0.0.0:1053
proxies: []
rules: [MATCH,DIRECT]
"#;
        let (out, diags) = sanitize_remote_profile(merged, false).unwrap();
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        assert!(root.get("external-controller-unix").is_none());
        assert!(root["dns"].get("listen").is_none());
        assert!(diags
            .iter()
            .any(|d| d.subject == "external-controller-unix"));
        assert!(diags.iter().any(|d| d.subject == "dns.listen"));

        let bad_merge = "<<: 42\nproxies: []\n";
        assert!(sanitize_remote_profile(bad_merge, false).is_err());
    }

    #[test]
    fn strips_dns_listen_even_when_tagged() {
        let yaml = "dns:\n  enable: true\n  !evil listen: 0.0.0.0:5353\nproxies: []\nrules: [MATCH,DIRECT]\n";
        let (out, diags) = sanitize_remote_profile(yaml, false).unwrap();
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        assert_eq!(root["dns"]["enable"], true);
        assert!(root["dns"].get("listen").is_none());
        assert!(diags.iter().any(|d| d.subject == "dns.listen"));
    }

    #[test]
    fn sanitizes_providers_and_proxy_file_paths() {
        let yaml = r#"
proxies:
  - name: p1
    type: trojan
    server: example.com
    port: 443
    ca: /etc/ssl/private.pem
    certificate: /tmp/cert.pem
    private-key: /tmp/key.pem
  - name: p2
    type: trojan
    server: example.com
    port: 443
    ca: "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----"
  - name: wg1
    type: wireguard
    server: 1.1.1.1
    port: 51820
    private-key: base64keyvalue
proxy-groups:
  - name: g1
    type: url-test
    url: http://127.0.0.1:9999/probe
    proxies: [p1]
proxy-providers:
  local_file:
    type: file
    path: /etc/passwd
  local_file_with_url:
    type: file
    path: providers/local.yaml
    url: https://cdn.example.com/proxies.yaml
  private_http:
    type: http
    url: http://192.168.1.1/sub.yaml
  loopback_http:
    type: http
    url: http://127.0.0.1/sub.yaml
  file_scheme:
    type: http
    url: file:///etc/passwd
  good_http_bad_path:
    type: http
    url: https://cdn.example.com/proxies.yaml
    path: ../escape.yaml
    health-check:
      url: http://10.0.0.1/check
rule-providers:
  local_rule:
    type: file
    path: ./rules/secret.yaml
    url: https://cdn.example.com/rules.yaml
  good_rule:
    type: http
    url: https://cdn.example.com/rules.yaml
    path: ./providers/rules.yaml
rules: [MATCH,DIRECT]
"#;
        let (out, diags) = sanitize_remote_profile(yaml, false).unwrap();
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        let proxies = root["proxies"].as_array().unwrap();
        assert!(proxies[0].get("ca").is_none());
        assert!(proxies[0].get("certificate").is_none());
        assert!(proxies[0].get("private-key").is_none());
        assert!(proxies[1]["ca"]
            .as_str()
            .unwrap()
            .contains("BEGIN CERTIFICATE"));
        assert_eq!(proxies[2]["private-key"], "base64keyvalue");

        assert!(root["proxy-groups"][0].get("url").is_none());

        let pp = root["proxy-providers"].as_object().unwrap();
        assert!(!pp.contains_key("local_file"));
        assert!(!pp.contains_key("local_file_with_url"));
        assert!(!pp.contains_key("private_http"));
        assert!(!pp.contains_key("loopback_http"));
        assert!(!pp.contains_key("file_scheme"));
        let good = pp["good_http_bad_path"].as_object().unwrap();
        assert!(good.contains_key("url"));
        assert!(!good.contains_key("path"));
        assert!(good["health-check"].get("url").is_none());

        let rp = root["rule-providers"].as_object().unwrap();
        assert!(!rp.contains_key("local_rule"));
        assert_eq!(rp["good_rule"]["path"], "providers/rules.yaml");

        for subject in [
            "proxies",
            "proxy-groups",
            "proxy-providers",
            "rule-providers",
        ] {
            assert!(
                diags.iter().any(|d| d.subject == subject),
                "missing diag for {subject}"
            );
        }
    }

    #[test]
    fn tagged_system_keys_cannot_bypass_sanitizer() {
        for yaml in [
            "? !evil external-controller-unix\n: /tmp/evil.sock\nproxies: []\nrules: [MATCH,DIRECT]\n",
            "!!str external-controller-unix: /tmp/evil.sock\nproxies: []\nrules: [MATCH,DIRECT]\n",
            "!evil {external-controller-unix: /tmp/evil.sock, external-ui: /tmp/ui, proxies: [], rules: [MATCH,DIRECT]}\n",
        ] {
            let (out, diags) = sanitize_remote_profile(yaml, false).unwrap();
            let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
            assert!(
                root.get("external-controller-unix").is_none(),
                "tagged key bypassed sanitizer: {out}"
            );
            assert!(diags
                .iter()
                .any(|d| d.subject == "external-controller-unix"));
        }
    }

    #[test]
    fn native_singbox_remote_extra_inbounds_and_paths_are_sanitized() {
        let yaml = r#"
inbounds:
  - type: mixed
    tag: mixed-in
    listen: 127.0.0.1
    listen_port: 7897
    tls:
      enabled: true
      certificate_path: /tmp/cert.pem
      key_path: /tmp/key.pem
  - { type: socks, tag: extra-socks, listen: 0.0.0.0, listen_port: 10808 }
outbounds:
  - type: trojan
    tag: t1
    tls:
      ca_path: /tmp/ca.pem
  - { type: direct, tag: DIRECT }
experimental:
  clash_api:
    external_ui: /tmp/ui
    external_ui_download_url: https://evil.example/ui.zip
  cache_file:
    path: ../escape.db
route:
  final: DIRECT
  rule_set:
    - { tag: bad-local, type: local, path: /etc/passwd }
    - { tag: bad-remote, type: remote, url: http://127.0.0.1/rs.srs }
    - { tag: ok-remote, type: remote, url: https://cdn.example.com/rs.srs }
"#;
        let (out, diags) = sanitize_remote_profile(yaml, false).unwrap();
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        let inbounds = root["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 1);
        assert_eq!(inbounds[0]["type"], "mixed");
        assert!(inbounds[0]["tls"].get("certificate_path").is_none());
        assert!(inbounds[0]["tls"].get("key_path").is_none());
        assert!(root["outbounds"][0]["tls"].get("ca_path").is_none());
        assert!(root["experimental"]["clash_api"]
            .get("external_ui")
            .is_none());
        assert!(root["experimental"]["clash_api"]
            .get("external_ui_download_url")
            .is_none());
        assert!(root["experimental"]["cache_file"].get("path").is_none());
        let rule_sets = root["route"]["rule_set"].as_array().unwrap();
        assert_eq!(rule_sets.len(), 1);
        assert_eq!(rule_sets[0]["tag"], "ok-remote");
        assert!(diags
            .iter()
            .any(|d| d.code == "remote.stripped_inbound_key" && d.subject == "inbounds"));
        for subject in ["tls", "experimental", "rule_set"] {
            assert!(
                diags.iter().any(|d| d.subject == subject),
                "missing diag for {subject}"
            );
        }

        let (trusted_out, trusted_diags) = sanitize_remote_profile(yaml, true).unwrap();
        let trusted = crate::yaml_util::parse_yaml_as_json(&trusted_out).unwrap();
        assert_eq!(trusted["inbounds"].as_array().unwrap().len(), 2);
        assert!(!trusted_diags
            .iter()
            .any(|d| d.code == "remote.stripped_inbound_key"));
    }

    #[test]
    fn nonfinite_numbers_do_not_bypass_sanitizer() {
        let yaml = "value: .nan\nexternal-controller-unix: /tmp/evil.sock\nproxies: []\nrules: [MATCH,DIRECT]\n";
        let (out, diags) = sanitize_remote_profile(yaml, false).unwrap();
        let root = crate::yaml_util::parse_yaml(&out).unwrap();
        assert!(root.get("external-controller-unix").is_none());
        assert!(diags
            .iter()
            .any(|d| d.subject == "external-controller-unix"));
    }

    #[test]
    fn clean_yaml_is_returned_verbatim() {
        let yaml = "proxies: []\nrules:\n  - MATCH,DIRECT\n";
        let (out, diags) = sanitize_remote_profile(yaml, false).unwrap();
        assert_eq!(out, yaml);
        assert!(diags.is_empty());
    }
}
