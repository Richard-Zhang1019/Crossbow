//! Non-privileged remote subscription sanitization.
//!
//! Runs strictly on raw `ProfileKind::Remote` content BEFORE user overrides so
//! user Merge/JS overrides always retain full authority while untrusted
//! subscription sources cannot silently hijack local controller sockets,
//! external UIs, TLS/eBPF/iptables hooks, or extra listening ports.

use crate::diagnostics::{push_diagnostic, ConfigDiagnostic, DiagnosticSeverity};
use serde_yaml::Value;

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

/// Sanitize raw YAML content from a `ProfileKind::Remote` source.
///
/// If YAML parsing fails or the document is not a top-level mapping, returns
/// the input untouched so later render validation reports the real error.
/// If no keys are removed, returns the original string unchanged.
pub(crate) fn sanitize_remote_profile(
    content: &str,
    trust_inbounds: bool,
) -> (String, Vec<ConfigDiagnostic>) {
    let Ok(mut doc) = crate::yaml_util::parse_yaml(content) else {
        return (content.to_string(), Vec::new());
    };
    while let Value::Tagged(tagged) = doc {
        doc = tagged.value;
    }
    let Some(map) = doc.as_mapping_mut() else {
        return (content.to_string(), Vec::new());
    };
    // serde_yaml keeps tags on mapping keys, so a tagged key such as
    // `!evil external-controller-unix` is a different Value from the String key
    // and would bypass the removals below. mihomo/yaml_to_json later ignore the
    // tag and use the same scalar text; canonicalize the top-level keys first.
    // Do not round-trip through JSON here: non-finite numbers would fail JSON
    // parsing and make this sanitizer return the original (unsanitized) content.
    let original = std::mem::take(map);
    for (key, value) in original {
        let key = crate::yaml_util::yaml_key_to_string(&key)
            .map(Value::String)
            .unwrap_or(key);
        map.insert(key, value);
    }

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

    if !trust_inbounds {
        // A native sing-box profile has no Clash "listeners"/port keys; its
        // extra inbound gates are the entries in the top-level inbounds array.
        // Keep only the mixed inbound that Crossbow itself bounds at runtime.
        let native_singbox = !map.contains_key(Value::from("proxies"))
            && matches!(map.get(Value::from("outbounds")), Some(Value::Sequence(_)));
        if native_singbox {
            let inbounds_key = Value::from("inbounds");
            if let Some(Value::Sequence(inbounds)) = map.get_mut(&inbounds_key) {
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
    }

    if !removed_any {
        return (content.to_string(), Vec::new());
    }
    match serde_yaml::to_string(&doc) {
        Ok(serialized) => (serialized, diagnostics),
        Err(_) => (content.to_string(), Vec::new()),
    }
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
authentication:
  - "user:secret"
proxies:
  - { name: n1, type: ss, server: 1.1.1.1, port: 443, cipher: aes-128-gcm, password: pw }
rules:
  - MATCH,DIRECT
"#;
        let (out, diags) = sanitize_remote_profile(yaml, false);
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        assert!(root.get("external-controller-unix").is_none());
        assert!(root.get("external-ui").is_none());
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
        let (out, diags) = sanitize_remote_profile(yaml, true);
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
    fn tagged_system_keys_cannot_bypass_sanitizer() {
        for yaml in [
            "? !evil external-controller-unix\n: /tmp/evil.sock\nproxies: []\nrules: [MATCH,DIRECT]\n",
            "!!str external-controller-unix: /tmp/evil.sock\nproxies: []\nrules: [MATCH,DIRECT]\n",
            "!evil {external-controller-unix: /tmp/evil.sock, external-ui: /tmp/ui, proxies: [], rules: [MATCH,DIRECT]}\n",
        ] {
            let (out, diags) = sanitize_remote_profile(yaml, false);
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
    fn native_singbox_remote_extra_inbounds_follow_trust_flag() {
        let yaml = r#"
inbounds:
  - { type: mixed, tag: mixed-in, listen: 127.0.0.1, listen_port: 7897 }
  - { type: socks, tag: extra-socks, listen: 0.0.0.0, listen_port: 10808 }
outbounds:
  - { type: direct, tag: DIRECT }
route: { final: DIRECT }
"#;
        let (out, diags) = sanitize_remote_profile(yaml, false);
        let root = crate::yaml_util::parse_yaml_as_json(&out).unwrap();
        let inbounds = root["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 1);
        assert_eq!(inbounds[0]["type"], "mixed");
        assert!(diags
            .iter()
            .any(|d| d.code == "remote.stripped_inbound_key" && d.subject == "inbounds"));

        let (trusted_out, trusted_diags) = sanitize_remote_profile(yaml, true);
        let trusted = crate::yaml_util::parse_yaml_as_json(&trusted_out).unwrap();
        assert_eq!(trusted["inbounds"].as_array().unwrap().len(), 2);
        assert!(!trusted_diags
            .iter()
            .any(|d| d.code == "remote.stripped_inbound_key"));
    }

    #[test]
    fn nonfinite_numbers_do_not_bypass_sanitizer() {
        let yaml = "value: .nan\nexternal-controller-unix: /tmp/evil.sock\nproxies: []\nrules: [MATCH,DIRECT]\n";
        let (out, diags) = sanitize_remote_profile(yaml, false);
        let root = crate::yaml_util::parse_yaml(&out).unwrap();
        assert!(root.get("external-controller-unix").is_none());
        assert!(diags
            .iter()
            .any(|d| d.subject == "external-controller-unix"));
    }

    #[test]
    fn clean_yaml_is_returned_verbatim() {
        let yaml = "proxies: []\nrules:\n  - MATCH,DIRECT\n";
        let (out, diags) = sanitize_remote_profile(yaml, false);
        assert_eq!(out, yaml);
        assert!(diags.is_empty());
    }
}
