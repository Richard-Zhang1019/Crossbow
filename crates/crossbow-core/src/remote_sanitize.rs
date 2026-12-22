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
    let Some(map) = doc.as_mapping_mut() else {
        return (content.to_string(), Vec::new());
    };

    let mut diagnostics = Vec::new();
    let mut removed_any = false;

    for &key in SYSTEM_STRIP_KEYS {
        let yaml_key = Value::String(key.into());
        if map.shift_remove(&yaml_key).is_some() {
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
            let yaml_key = Value::String(key.into());
            if let Some(value) = map.shift_remove(&yaml_key) {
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
            let yaml_key = Value::String(key.into());
            if let Some(value) = map.shift_remove(&yaml_key) {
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
        let parsed: Value = serde_yaml::from_str(&out).unwrap();
        let root = parsed.as_mapping().unwrap();
        assert!(!root.contains_key(Value::from("external-controller-unix")));
        assert!(!root.contains_key(Value::from("external-ui")));
        assert!(!root.contains_key(Value::from("authentication")));
        assert!(!root.contains_key(Value::from("listeners")));
        assert!(!root.contains_key(Value::from("tproxy-port")));
        assert!(!root.contains_key(Value::from("port")));
        assert!(!root.contains_key(Value::from("socks-port")));
        assert!(root.contains_key(Value::from("proxies")));

        // Zero redir-port is stripped silently without diagnostic noise.
        assert!(!diags.iter().any(|d| d.subject == "redir-port"));
        assert!(diags.iter().any(|d| d.severity == DiagnosticSeverity::Warning && d.code == "remote.stripped_system_key" && d.subject == "external-controller-unix"));
        assert!(diags.iter().any(|d| d.severity == DiagnosticSeverity::Warning && d.code == "remote.stripped_inbound_key" && d.subject == "listeners"));
        assert!(diags.iter().any(|d| d.severity == DiagnosticSeverity::Warning && d.code == "remote.stripped_inbound_key" && d.subject == "tproxy-port"));
        assert!(diags.iter().any(|d| d.severity == DiagnosticSeverity::Info && d.code == "remote.stripped_inbound_key" && d.subject == "port"));
        assert!(diags.iter().any(|d| d.severity == DiagnosticSeverity::Info && d.code == "remote.stripped_inbound_key" && d.subject == "socks-port"));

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
        let parsed: Value = serde_yaml::from_str(&out).unwrap();
        let root = parsed.as_mapping().unwrap();
        assert!(root.contains_key(Value::from("port")));
        assert!(root.contains_key(Value::from("listeners")));
        assert!(!root.contains_key(Value::from("external-controller-pipe")));
        assert!(!root.contains_key(Value::from("ebpf")));
        assert!(!diags.iter().any(|d| d.code == "remote.stripped_inbound_key"));
        assert!(diags.iter().any(|d| d.subject == "external-controller-pipe"));
        assert!(diags.iter().any(|d| d.subject == "ebpf"));
    }

    #[test]
    fn clean_yaml_is_returned_verbatim() {
        let yaml = "proxies: []\nrules:\n  - MATCH,DIRECT\n";
        let (out, diags) = sanitize_remote_profile(yaml, false);
        assert_eq!(out, yaml);
        assert!(diags.is_empty());
    }
}
