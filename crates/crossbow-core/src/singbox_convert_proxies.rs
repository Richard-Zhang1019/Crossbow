use super::*;

fn proxy_option_error(p: &ClashProxy, field: &'static str) -> ConvertError {
    ConvertError::UnsupportedProxyOption {
        field,
        detail: crate::trf!(
            "节点「{}」（{}）的 {field} 无法等价转换，请使用 mihomo 内核",
            "Node \"{}\" ({}) field `{field}` cannot be converted equivalently; use mihomo",
            p.name,
            p.kind
        ),
    }
}

fn proxy_option_error_with_label(
    p: &ClashProxy,
    field: &'static str,
    label: &str,
) -> ConvertError {
    ConvertError::UnsupportedProxyOption {
        field,
        detail: crate::trf!(
            "节点「{}」（{}）的 {label} 无法等价转换，请使用 mihomo 内核",
            "Node \"{}\" ({}) field `{label}` cannot be converted equivalently; use mihomo",
            p.name,
            p.kind
        ),
    }
}

/// VLESS/VMess 的 WS 采用 mihomo 的默认路径和显式请求头。无法保留的扩展选项
/// 必须在生成配置前拒绝；错误只包含已知字段名，不包含路径及请求头值。
fn ws_transport(p: &ClashProxy) -> Result<Value, ConvertError> {
    let mut transport = json!({ "type": "ws", "path": "/" });
    if let Some(opts) = &p.ws_opts {
        let opts = opts
            .as_object()
            .ok_or_else(|| proxy_option_error(p, "ws-opts"))?;
        for (key, value) in opts {
            match key.as_str() {
                "path" => {
                    let path = value
                        .as_str()
                        .ok_or_else(|| proxy_option_error(p, "ws-opts.path"))?;
                    // mihomo separates URL queries (including early data), but
                    // sing-box 1.14.2 escapes '?' into the WebSocket request path.
                    if path.contains(['?', '#', '%'])
                        || path.starts_with("//")
                        || path
                            .split('/')
                            .next()
                            .is_some_and(|part| part.contains(':'))
                        || path.chars().any(char::is_control)
                    {
                        return Err(proxy_option_error(p, "ws-opts.path"));
                    }
                    if !path.is_empty() {
                        transport["path"] = json!(path);
                    }
                }
                "headers" => transport["headers"] = ws_headers(p, value)?,
                "max-early-data" if value.as_i64() == Some(0) => {}
                "v2ray-http-upgrade" | "v2ray-http-upgrade-fast-open" if value == false => {}
                "early-data-header-name" if value.as_str() == Some("") => {}
                "max-early-data"
                | "early-data-header-name"
                | "v2ray-http-upgrade"
                | "v2ray-http-upgrade-fast-open" => {
                    let field = match key.as_str() {
                        "max-early-data" => "ws-opts.max-early-data",
                        "early-data-header-name" => "ws-opts.early-data-header-name",
                        "v2ray-http-upgrade" => "ws-opts.v2ray-http-upgrade",
                        "v2ray-http-upgrade-fast-open" => "ws-opts.v2ray-http-upgrade-fast-open",
                        _ => "ws-opts",
                    };
                    return Err(proxy_option_error(p, field));
                }
                _ => {
                    return Err(proxy_option_error_with_label(
                        p,
                        "ws-opts",
                        tr("ws-opts（未知字段）", "ws-opts (unknown field)"),
                    ))
                }
            }
        }
    }
    // Set Host explicitly to preserve mihomo's omission of the dial port.
    if transport["headers"].get("Host").is_none() {
        transport["headers"]["Host"] = json!(p.server);
    }
    Ok(transport)
}

fn ws_headers(p: &ClashProxy, value: &Value) -> Result<Value, ConvertError> {
    let error = || proxy_option_error(p, "ws-opts.headers");
    let entries = value.as_object().ok_or_else(error)?;
    let mut headers = BTreeMap::new();
    for (name, value) in entries {
        let name = if name.eq_ignore_ascii_case("host") {
            "Host".into()
        } else {
            name.to_ascii_lowercase()
        };
        let text = value.as_str().ok_or_else(error)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
            || text
                .bytes()
                .any(|byte| byte == 127 || byte < 32 && byte != b'\t')
            || matches!(name.as_str(), "connection" | "upgrade")
            || name.starts_with("sec-websocket-")
            || headers.insert(name, text).is_some()
        {
            return Err(error());
        }
    }
    if headers.get("Host") == Some(&"") {
        headers.remove("Host");
    }
    Ok(json!(headers))
}

fn is_active_extra(field: &str, value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty() && !(field == "encryption" && s == "none"),
        Value::Object(fields) => !fields.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

fn validate_proxy_extra_fields(p: &ClashProxy, tls_on: bool) -> Result<(), ConvertError> {
    if p.extra
        .get("dialer-proxy")
        .is_some_and(|v| is_active_extra("dialer-proxy", v))
    {
        return Err(proxy_option_error(p, "dialer-proxy"));
    }
    if let Some(smux) = p.extra.get("smux") {
        let inactive = match smux {
            Value::Null | Value::Bool(false) => true,
            Value::Object(map) => {
                map.is_empty() || matches!(map.get("enabled"), Some(Value::Bool(false)))
            }
            _ => false,
        };
        if !inactive {
            return Err(proxy_option_error(p, "smux"));
        }
    }
    let protocol_fields: &[&str] = match p.kind.as_str() {
        "ss" => &["plugin", "plugin-opts", "client-fingerprint"],
        "vmess" => &["global-padding", "authenticated-length", "encryption"],
        "vless" => &["flow", "encryption"],
        "trojan" => &["ss-opts", "ws-opts", "grpc-opts", "encryption", "flow"],
        "hysteria2" => &[
            "obfs",
            "obfs-password",
            "ports",
            "hop-interval",
            "cwnd",
            "udp-mtu",
            "sni-guard",
        ],
        "tuic" => &[
            "token",
            "ip",
            "disable-sni",
            "fast-open",
            "max-open-streams",
            "max-udp-relay-packet-size",
            "request-timeout",
        ],
        "http" => &["headers"],
        _ => &[],
    };
    let tls_fields: &[&str] = if tls_on {
        &[
            "name-cert-verify",
            "fingerprint",
            "certificate",
            "private-key",
            "ca",
            "ca-str",
            "client-fingerprint",
            "ech-opts",
            "shadow-tls-opts",
            "restls-opts",
            "jls-opts",
            "tlsmirror-opts",
            "reality-opts",
        ]
    } else {
        &[
            "client-fingerprint",
            "fingerprint",
            "ech-opts",
            "reality-opts",
        ]
    };
    for &field in protocol_fields.iter().chain(tls_fields) {
        if p.extra
            .get(field)
            .is_some_and(|value| is_active_extra(field, value))
        {
            return Err(proxy_option_error(p, field));
        }
    }
    if p.kind == "ss"
        && p.extra
            .get("udp-over-tcp-version")
            .is_some_and(|v| !v.is_null() && v.as_u64() != Some(2))
    {
        return Err(proxy_option_error(p, "udp-over-tcp-version"));
    }
    Ok(())
}

fn parse_alpn(p: &ClashProxy, tls_on: bool) -> Result<Option<Vec<String>>, ConvertError> {
    let Some(raw) = p.extra.get("alpn") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let items = raw
        .as_array()
        .ok_or_else(|| proxy_option_error(p, "alpn"))?;
    if items.is_empty() {
        return Ok(None);
    }
    if !tls_on {
        return Err(proxy_option_error(p, "alpn"));
    }
    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        let proto = item
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| proxy_option_error(p, "alpn"))?;
        parsed.push(proto.to_string());
    }
    Ok(Some(parsed))
}

fn parse_bandwidth_mbps(
    p: &ClashProxy,
    field: &'static str,
) -> Result<Option<u64>, ConvertError> {
    let Some(raw) = p.extra.get(field) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let mbps = match raw {
        Value::Number(num) => num.as_u64(),
        Value::String(text) => {
            let trimmed = text.trim();
            let lower = trimmed.to_ascii_lowercase();
            if let Some(num) = lower
                .strip_suffix("mbps")
                .or_else(|| lower.strip_suffix('m'))
            {
                num.trim().parse::<u64>().ok()
            } else if let Some(num) = lower
                .strip_suffix("gbps")
                .or_else(|| lower.strip_suffix('g'))
            {
                num.trim()
                    .parse::<u64>()
                    .ok()
                    .and_then(|v| v.checked_mul(1000))
            } else {
                trimmed.parse::<u64>().ok()
            }
        }
        _ => None,
    }
    .filter(|v| *v > 0)
    .ok_or_else(|| proxy_option_error(p, field))?;
    Ok(Some(mbps))
}

pub(super) fn convert_proxy(p: &ClashProxy) -> Result<Value, ConvertError> {
    let transport = match p.network.as_deref() {
        None | Some("" | "tcp") => None,
        Some("ws") if matches!(p.kind.as_str(), "vless" | "vmess") => Some(ws_transport(p)?),
        Some(_) => return Err(proxy_option_error(p, "network")),
    };
    let tls_on = match p.kind.as_str() {
        "trojan" | "hysteria2" | "tuic" => {
            if p.tls == Some(false) {
                return Err(proxy_option_error(p, "tls"));
            }
            true
        }
        "ss" | "socks5" => {
            if p.tls == Some(true) {
                return Err(proxy_option_error(p, "tls"));
            }
            false
        }
        "vmess" | "vless" | "http" => p.tls.unwrap_or(false),
        _ => false,
    };
    validate_proxy_extra_fields(p, tls_on)?;
    let alpn = parse_alpn(p, tls_on)?;
    let common_tls = if tls_on {
        // TCP VMess/VLESS 与 Clash/share_links 都常只写 servername（映射到 ws_server_name），
        // 统一在 TCP 与 WS 下按协议首选并回退另一字段，避免静默回落到 p.server 致 SNI 丢失。
        let explicit_sni = match p.kind.as_str() {
            "vmess" | "vless" => p
                .ws_server_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .or_else(|| p.server_name.as_deref().filter(|name| !name.is_empty())),
            _ => p
                .server_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .or_else(|| p.ws_server_name.as_deref().filter(|name| !name.is_empty())),
        };
        let server_name = if let Some(transport) = &transport {
            explicit_sni.or_else(|| transport["headers"]["Host"].as_str())
        } else {
            explicit_sni
        };
        let mut tls = json!({
            "enabled": true,
            "server_name": server_name.unwrap_or(&p.server),
            "insecure": p.skip_cert_verify.unwrap_or(false)
        });
        if let Some(alpn) = alpn {
            tls["alpn"] = json!(alpn);
        }
        tls
    } else {
        json!(null)
    };

    let mut out = match p.kind.as_str() {
        "ss" => {
            let cipher = p.cipher.clone().unwrap_or_else(|| "aes-128-gcm".into());
            let uot = match p.extra.get("udp-over-tcp") {
                None | Some(Value::Null) => None,
                Some(Value::Bool(enabled)) => Some(*enabled),
                Some(_) => return Err(proxy_option_error(p, "udp-over-tcp")),
            };
            if cipher == "aes-128-gcm"
                || cipher == "aes-256-gcm"
                || cipher == "chacha20-ietf-poly1305"
            {
                json!({
                    "type": "shadowsocks", "tag": p.name,
                    "server": p.server, "server_port": p.port,
                    "method": cipher, "password": p.password.clone().unwrap_or_default(),
                    "udp_over_tcp": uot.unwrap_or(false)
                })
            } else {
                if uot == Some(true) {
                    return Err(proxy_option_error(p, "udp-over-tcp"));
                }
                // stream cipher → shadowsocks 旧字段同样适用
                json!({
                    "type": "shadowsocks", "tag": p.name,
                    "server": p.server, "server_port": p.port,
                    "method": cipher, "password": p.password.clone().unwrap_or_default()
                })
            }
        }
        "vmess" => {
            let mut o = json!({
                "type": "vmess", "tag": p.name,
                "server": p.server, "server_port": p.port,
                "uuid": p.uuid.clone().unwrap_or_default(),
                "security": p.cipher.clone().unwrap_or_else(|| "auto".into()),
                "alter_id": p.clash_alter_id.or(p.alter_id).unwrap_or(0)
            });
            if let Some(transport) = transport {
                o["transport"] = transport;
            }
            if tls_on {
                o["tls"] = common_tls;
            }
            o
        }
        "trojan" => {
            json!({
                "type": "trojan", "tag": p.name,
                "server": p.server, "server_port": p.port,
                "password": p.password.clone().unwrap_or_default(),
                "tls": common_tls
            })
        }
        "vless" => {
            let mut o = json!({
                "type": "vless", "tag": p.name,
                "server": p.server, "server_port": p.port,
                "uuid": p.uuid.clone().unwrap_or_default()
            });
            if let Some(transport) = transport {
                o["transport"] = transport;
            }
            if tls_on {
                o["tls"] = common_tls;
            }
            o
        }
        "hysteria2" => {
            let mut o = json!({
                "type": "hysteria2", "tag": p.name,
                "server": p.server, "server_port": p.port,
                "password": p.password.clone().unwrap_or_default(),
                "tls": common_tls
            });
            if let Some(up) = parse_bandwidth_mbps(p, "up")? {
                o["up_mbps"] = json!(up);
            }
            if let Some(down) = parse_bandwidth_mbps(p, "down")? {
                o["down_mbps"] = json!(down);
            }
            o
        }
        "tuic" => {
            let uuid = p
                .uuid
                .as_deref()
                .filter(|u| !u.is_empty())
                .ok_or_else(|| proxy_option_error(p, "uuid"))?;
            let mut o = json!({
                "type": "tuic",
                "tag": p.name,
                "server": p.server,
                "server_port": p.port,
                "uuid": uuid,
                "tls": common_tls
            });
            if let Some(pw) = p.password.as_deref().filter(|s| !s.is_empty()) {
                o["password"] = json!(pw);
            }
            if let Some(raw) = p
                .extra
                .get("congestion-controller")
                .filter(|v| !v.is_null())
            {
                let cc = raw
                    .as_str()
                    .filter(|v| matches!(*v, "bbr" | "cubic" | "new_reno"))
                    .ok_or_else(|| proxy_option_error(p, "congestion-controller"))?;
                o["congestion_control"] = json!(cc);
            }
            if let Some(raw) = p.extra.get("udp-relay-mode").filter(|v| !v.is_null()) {
                let mode = raw
                    .as_str()
                    .filter(|v| matches!(*v, "native" | "quic"))
                    .ok_or_else(|| proxy_option_error(p, "udp-relay-mode"))?;
                o["udp_relay_mode"] = json!(mode);
            }
            if let Some(raw) = p.extra.get("reduce-rtt").filter(|v| !v.is_null()) {
                let reduce = raw
                    .as_bool()
                    .ok_or_else(|| proxy_option_error(p, "reduce-rtt"))?;
                if reduce {
                    o["zero_rtt_handshake"] = json!(true);
                }
            }
            if let Some(raw) = p.extra.get("heartbeat-interval").filter(|v| !v.is_null()) {
                let ms = raw
                    .as_u64()
                    .filter(|v| *v > 0)
                    .ok_or_else(|| proxy_option_error(p, "heartbeat-interval"))?;
                o["heartbeat"] = json!(format!("{ms}ms"));
            }
            o
        }
        "http" => {
            let mut o = json!({
                "type": "http", "tag": p.name,
                "server": p.server, "server_port": p.port
            });
            if let Some(u) = &p.username {
                o["username"] = json!(u);
            }
            if let Some(pw) = &p.password {
                o["password"] = json!(pw);
            }
            if tls_on {
                o["tls"] = common_tls;
            }
            o
        }
        "socks5" => {
            let mut o = json!({
                "type": "socks", "tag": p.name,
                "server": p.server, "server_port": p.port,
                "version": "5"
            });
            if let Some(u) = &p.username {
                o["username"] = json!(u);
            }
            if let Some(pw) = &p.password {
                o["password"] = json!(pw);
            }
            o
        }
        other => return Err(ConvertError::UnsupportedProxy(other.to_string())),
    };
    if p.udp == Some(false) && p.kind != "http" {
        out["network"] = json!("tcp");
    }
    Ok(out)
}
