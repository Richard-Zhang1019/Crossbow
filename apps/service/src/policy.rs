//! Privileged-core policy, independent of Win32 so CI can test it on both OSes.
use serde_yaml::Value;
use std::net::SocketAddr;

pub const MAX_CONFIG: u64 = 8 * 1024 * 1024;
pub const MAX_ASSET: u64 = 64 * 1024 * 1024;
const MAX_PROVIDER_FILES: usize = 128;
const ALLOWED_PROVIDER_EXTENSIONS: &[&str] = &["yaml", "yml", "txt", "list", "mrs"];
// 资产上限必须大于配置上限（编译期锁定的不变量，也防常量被独立改漂）。
const _: () = assert!(MAX_ASSET > MAX_CONFIG);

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

    // These endpoints/UI archives and unvalidated listener/network keys must never run privileged.
    for key in [
        "external-controller-unix",
        "external-controller-pipe",
        "external-controller-tls",
        "external-controller-cors",
        "external-doh-server",
        "external-controller-routing-mark",
        "external-ui",
        "external-ui-url",
        "external-ui-name",
        "listeners",
        "tunnels",
        "port",
        "socks-port",
        "redir-port",
        "tproxy-port",
        "tuic-server",
        "ss-config",
        "vmess-config",
        "iptables",
        "ebpf",
        "ntp",
        "interface-name",
    ] {
        root.remove(Value::from(key));
    }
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
}
