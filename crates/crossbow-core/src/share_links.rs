//! Local, all-or-nothing conversion of share-link subscriptions. Never log input.
use crate::i18n::tr;
use crate::{Error, Result};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine,
};
use serde_json::{json, Value};

fn bad(reason: &str) -> Error {
    Error::Network(crate::trf!(
        "分享订阅：{reason}（支持 ss/vmess/trojan/vless/hy2/tuic；TCP/WS/gRPC 仅限对应协议；不支持的参数不会被忽略）",
        "Share subscription: {reason} (supported: ss/vmess/trojan/vless/hy2/tuic; TCP/WS/gRPC per protocol; unsupported parameters are not ignored)"
    ))
}
fn decode(s: &str) -> Result<String> {
    let data: String = s.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        if let Ok(bytes) = engine.decode(&data) {
            return String::from_utf8(bytes).map_err(|_| {
                bad(tr(
                    "Base64 内容不是 UTF-8",
                    "Base64 payload is not valid UTF-8",
                ))
            });
        }
    }
    Err(bad(tr("无效 Base64 编码", "invalid Base64 encoding")))
}
fn unescape(s: &str) -> Result<String> {
    let bytes = s.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'%'
            && (index + 2 >= bytes.len()
                || !bytes[index + 1..=index + 2]
                    .iter()
                    .all(u8::is_ascii_hexdigit))
        {
            return Err(bad(tr("无效 URL 转义", "invalid URL escape sequence")));
        }
    }
    percent_encoding::percent_decode_str(s)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| bad(tr("无效 UTF-8 转义", "invalid UTF-8 escape sequence")))
}
fn uuid(s: &str) -> bool {
    if s.len() == 36 && ![8, 13, 18, 23].iter().all(|&i| s.as_bytes()[i] == b'-') {
        return false;
    }
    let hex = s.replace('-', "");
    hex.len() == 32
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && (s.len() == 32 || s.len() == 36)
}
fn required<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            bad(&crate::trf!(
                "vmess 缺少字段 {key}",
                "vmess missing field {key}"
            ))
        })
}
fn transport(node: &mut Value, network: &str, path: &str, host: &str) -> Result<()> {
    match network {
        "" | "tcp" => {
            if !path.is_empty() || !host.is_empty() {
                return Err(bad(tr(
                    "TCP 携带未支持的 Host/path 伪装",
                    "TCP carries unsupported Host/path obfuscation",
                )));
            }
        }
        "ws" => {
            node["network"] = json!("ws");
            node["ws-opts"] = json!({"path":if path.is_empty(){"/"}else{path}});
            if !host.is_empty() {
                node["ws-opts"]["headers"] = json!({"Host":host});
            }
        }
        "grpc" => {
            node["network"] = json!("grpc");
            node["grpc-opts"] = json!({"grpc-service-name":path});
        }
        _ => return Err(bad(tr("传输类型暂不支持", "unsupported transport type"))),
    }
    Ok(())
}
fn vmess(raw: &str) -> Result<Value> {
    let body = raw.split('#').next().unwrap_or(raw);
    let v: Value = serde_json::from_str(&decode(body)?).map_err(|_| {
        bad(tr(
            "vmess Base64 不是有效 JSON",
            "vmess Base64 is not valid JSON",
        ))
    })?;
    let object = v
        .as_object()
        .ok_or_else(|| bad(tr("vmess JSON 必须是对象", "vmess JSON must be an object")))?;
    for key in object.keys() {
        if ![
            "v",
            "ps",
            "add",
            "port",
            "id",
            "aid",
            "scy",
            "net",
            "type",
            "host",
            "path",
            "tls",
            "sni",
            "allowInsecure",
            "udp",
        ]
        .contains(&key.as_str())
        {
            return Err(bad(tr(
                "vmess 含暂不支持的扩展字段",
                "vmess contains unsupported extension fields",
            )));
        }
    }
    for key in ["ps", "scy", "net", "type", "host", "path", "tls", "sni"] {
        if v.get(key).is_some_and(|value| !value.is_string()) {
            return Err(bad(tr(
                "vmess 文本字段类型错误",
                "vmess string field has invalid type",
            )));
        }
    }
    let id = required(&v, "id")?;
    if !uuid(id) {
        return Err(bad(tr("vmess UUID 无效", "invalid vmess UUID")));
    }
    let port = v["port"]
        .as_u64()
        .or_else(|| v["port"].as_str()?.parse().ok())
        .filter(|p| *p > 0 && *p <= 65535)
        .ok_or_else(|| bad(tr("vmess 端口无效", "invalid vmess port")))?;
    let header = v["type"].as_str().unwrap_or("");
    if !matches!(header, "" | "none") {
        return Err(bad(tr(
            "vmess 传输伪装 type 暂不支持",
            "unsupported vmess transport header type",
        )));
    }
    let aid = match v.get("aid") {
        None => 0,
        Some(x) if x.as_str().is_some_and(|s| s.trim().is_empty()) => 0,
        Some(x) => x
            .as_u64()
            .or_else(|| x.as_str()?.trim().parse().ok())
            .ok_or_else(|| bad(tr("vmess alterId 无效", "invalid vmess alterId")))?,
    };
    let tls = v["tls"].as_str().unwrap_or("");
    if !matches!(tls, "" | "none" | "tls") {
        return Err(bad(tr(
            "vmess TLS 类型暂不支持",
            "unsupported vmess TLS mode",
        )));
    }
    let cipher = v["scy"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let mut node = json!({"name":v["ps"].as_str().unwrap_or("VMess"),"type":"vmess","server":required(&v,"add")?,"port":port,"uuid":id,"alterId":aid,"cipher":cipher,"tls":tls=="tls"});
    for (source, target) in [("allowInsecure", "skip-cert-verify"), ("udp", "udp")] {
        if let Some(value) = v.get(source) {
            let value = value
                .as_bool()
                .or_else(|| match value.as_str() {
                    Some("1" | "true") => Some(true),
                    Some("0" | "false") => Some(false),
                    _ => None,
                })
                .ok_or_else(|| {
                    bad(tr(
                        "vmess 布尔字段类型错误",
                        "vmess boolean field has invalid type",
                    ))
                })?;
            node[target] = json!(value);
        }
    }
    if let Some(sni) = v["sni"].as_str().filter(|s| !s.is_empty()) {
        node["servername"] = json!(sni);
    }
    if v["net"].as_str() == Some("grpc") && v["host"].as_str().is_some_and(|host| !host.is_empty())
    {
        return Err(bad(tr(
            "vmess gRPC Host 暂不支持",
            "vmess gRPC Host is unsupported",
        )));
    }
    transport(
        &mut node,
        v["net"].as_str().unwrap_or("tcp"),
        v["path"].as_str().unwrap_or(""),
        v["host"].as_str().unwrap_or(""),
    )?;
    Ok(node)
}
fn parse_legacy_ss(raw: &str) -> Result<Value> {
    let (head, fragment) = match raw.split_once('#') {
        Some((head, frag)) => (head, Some(frag)),
        None => (raw, None),
    };
    let (encoded, query) = match head.split_once('?') {
        Some((encoded, query)) => (encoded, Some(query)),
        None => (head, None),
    };
    if query.is_some_and(|q| !q.is_empty()) {
        return Err(bad(tr(
            "ss 插件/传输参数暂不支持",
            "ss plugin/transport parameters are not supported",
        )));
    }
    let decoded = decode(encoded)?;
    let (userinfo, hostport) = decoded
        .rsplit_once('@')
        .ok_or_else(|| bad(tr("URI 结构无效", "invalid URI syntax")))?;
    let (cipher, password) = userinfo
        .split_once(':')
        .filter(|(c, p)| !c.is_empty() && !p.is_empty())
        .ok_or_else(|| bad(tr("ss 缺少加密方法或密码", "ss missing cipher or password")))?;
    let endpoint = url::Url::parse(&format!("ss://{hostport}"))
        .map_err(|_| bad(tr("URI 结构无效", "invalid URI syntax")))?;
    if !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(bad(tr("URI 结构无效", "invalid URI syntax")));
    }
    if !matches!(endpoint.path(), "" | "/") {
        return Err(bad(tr(
            "URI 路径未通过 path 查询参数指定",
            "URI path must be passed via the `path` query parameter",
        )));
    }
    let server = endpoint
        .host_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad(tr("缺少服务器地址", "missing server host")))?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let port = match endpoint.port() {
        Some(port) if port > 0 => port,
        _ => return Err(bad(tr("缺少端口或端口无效", "missing or invalid port"))),
    };
    let name = unescape(fragment.unwrap_or("ss"))?;
    Ok(json!({
        "name": name,
        "type": "ss",
        "server": server,
        "port": port,
        "cipher": cipher,
        "password": password,
    }))
}
fn uri(line: &str) -> Result<Value> {
    let (raw_scheme, raw) = line
        .split_once("://")
        .ok_or_else(|| bad(tr("节点不是分享链接", "line is not a share link")))?;
    let scheme_lower = raw_scheme.to_ascii_lowercase();
    let scheme = scheme_lower.as_str();
    if scheme == "vmess" {
        return vmess(raw);
    }
    if !matches!(
        scheme,
        "ss" | "trojan" | "vless" | "hy2" | "hysteria2" | "tuic"
    ) {
        return Err(bad(tr(
            "未支持的 URI 协议；当前支持 ss/vmess/trojan/vless/hy2(hysteria2)/tuic",
            "unsupported URI scheme (supported: ss/vmess/trojan/vless/hy2(hysteria2)/tuic)",
        )));
    }
    // Legacy SS encodes the entire method:password@host:port payload.
    // Parse structurally so passwords containing #/?/@/% are preserved verbatim.
    if scheme == "ss" && !raw.split('#').next().unwrap_or(raw).contains('@') {
        return parse_legacy_ss(raw);
    }
    let u = url::Url::parse(line).map_err(|_| bad(tr("URI 结构无效", "invalid URI syntax")))?;
    let server = u
        .host_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad(tr("缺少服务器地址", "missing server host")))?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let port = match u.port() {
        Some(port) if port > 0 => port,
        None if matches!(scheme, "hy2" | "hysteria2") => 443,
        _ => return Err(bad(tr("缺少端口或端口无效", "missing or invalid port"))),
    };
    if !matches!(u.path(), "" | "/") {
        return Err(bad(tr(
            "URI 路径未通过 path 查询参数指定",
            "URI path must be passed via the `path` query parameter",
        )));
    }
    let known: &[&str] = match scheme {
        "hy2" | "hysteria2" => &["sni", "insecure", "obfs", "obfs-password", "pinSHA256"],
        "tuic" => &[
            "sni",
            "alpn",
            "congestion_control",
            "udp_relay_mode",
            "insecure",
            "allow_insecure",
            "allowInsecure",
        ],
        "vless" => &[
            "type",
            "security",
            "sni",
            "peer",
            "host",
            "path",
            "serviceName",
            "encryption",
            "flow",
            "allowInsecure",
            "skip-cert-verify",
            "pbk",
            "sid",
            "spx",
            "fp",
        ],
        _ => &[
            "type",
            "security",
            "sni",
            "peer",
            "host",
            "path",
            "serviceName",
            "encryption",
            "flow",
            "allowInsecure",
            "skip-cert-verify",
        ],
    };
    let mut params = std::collections::BTreeMap::new();
    // url::query_pairs uses lossy UTF-8 decoding. Authentication and TLS fields
    // must never be accepted after replacement characters changed their bytes.
    for pair in u
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = unescape(&key.replace('+', " "))?;
        let value = unescape(&value.replace('+', " "))?;
        if !known.contains(&key.as_str()) {
            // Parameter names are untrusted too. Only identify known capability
            // names; never reflect arbitrary query data in user-facing errors.
            let field = match key.as_str() {
                "type" | "zero_rtt" | "unknownParam" => key.as_str(),
                _ => tr("未知查询参数", "unknown query parameter"),
            };
            return Err(bad(&crate::trf!(
                "该协议参数 {field} 暂不支持",
                "protocol parameter {field} is not supported"
            )));
        }
        if params.insert(key.to_string(), value.to_string()).is_some() {
            return Err(bad(tr(
                "重复的 URI 查询参数",
                "duplicate URI query parameter",
            )));
        }
    }
    let get = |k: &str| params.get(k).map(String::as_str).unwrap_or("");
    let name = unescape(u.fragment().unwrap_or(scheme))?;
    let mut node = json!({"name":name,"type":scheme,"server":server,"port":port});
    match scheme {
        "ss" => {
            if !params.is_empty() {
                return Err(bad(tr(
                    "ss 插件/传输参数暂不支持",
                    "ss plugin/transport parameters are not supported",
                )));
            }
            let auth = if let Some(pass) = u.password() {
                format!("{}:{}", unescape(u.username())?, unescape(pass)?)
            } else {
                decode(&unescape(u.username())?)?
            };
            let (cipher, password) = auth
                .split_once(':')
                .filter(|(c, p)| !c.is_empty() && !p.is_empty())
                .ok_or_else(|| bad(tr("ss 缺少加密方法或密码", "ss missing cipher or password")))?;
            node["cipher"] = json!(cipher);
            node["password"] = json!(password);
        }
        "trojan" => {
            if params.contains_key("encryption") || params.contains_key("flow") {
                return Err(bad(tr(
                    "trojan 不支持 encryption/flow 参数",
                    "trojan does not support encryption/flow parameters",
                )));
            }
            if u.password().is_some() {
                return Err(bad(tr(
                    "trojan 密码中的冒号需要 URL 转义",
                    "colon in trojan password must be URL-escaped",
                )));
            }
            let pass = unescape(u.username())?;
            if pass.is_empty() {
                return Err(bad(tr("trojan 缺少密码", "trojan missing password")));
            }
            node["password"] = json!(pass);
            if !matches!(get("security"), "" | "tls") {
                return Err(bad(tr("trojan 仅支持 TLS", "trojan only supports TLS")));
            }
        }
        "vless" => {
            let id = unescape(u.username())?;
            if !uuid(&id) || u.password().is_some() {
                return Err(bad(tr("vless UUID 无效", "invalid vless UUID")));
            }
            if !matches!(get("encryption"), "" | "none") {
                return Err(bad(tr(
                    "vless encryption 暂不支持",
                    "vless encryption is not supported",
                )));
            }
            node["uuid"] = json!(id);
        }
        "hy2" | "hysteria2" | "tuic" => {}
        _ => return Err(bad(tr("未支持的 URI 协议", "unsupported URI scheme"))),
    }
    // ---- Hy2 / TUIC：UDP 类协议，无传输层参数（ws/grpc 等不存在）----
    if matches!(scheme, "hy2" | "hysteria2" | "tuic") {
        let auth = unescape(u.username())?;
        match scheme {
            "tuic" => {
                // tuic://<uuid>:<password>@host:port
                // v2rayN escapes the entire UUID:password userinfo; NekoBox
                // exports username/password separately. UUID fixes the split.
                let (id, password) = if let Some(password) = u.password() {
                    (auth.as_str(), unescape(password)?)
                } else {
                    let (id, password) = auth
                        .split_once(':')
                        .ok_or_else(|| bad(tr("tuic 缺少 password", "tuic missing password")))?;
                    (id, password.to_string())
                };
                if !uuid(id) {
                    return Err(bad(tr("tuic UUID 无效", "invalid tuic UUID")));
                }
                if password.is_empty() {
                    return Err(bad(tr(
                        "tuic 密码不能为空",
                        "tuic password cannot be empty",
                    )));
                }
                node["uuid"] = json!(id);
                node["password"] = json!(password);
            }
            _ => {
                // Official userpass syntax and escaped single auth are
                // equivalent to a single mihomo password containing a colon.
                let auth = if let Some(password) = u.password() {
                    format!("{}:{}", auth, unescape(password)?)
                } else {
                    auth
                };
                if auth.is_empty() {
                    return Err(bad(tr(
                        "hy2 缺少认证密码",
                        "hy2 missing authentication password",
                    )));
                }
                node["type"] = json!("hysteria2");
                node["password"] = json!(auth);
            }
        }
        let sni = get("sni");
        if !sni.is_empty() {
            node["sni"] = json!(sni);
            node["servername"] = json!(sni);
        }
        if scheme == "tuic" {
            match get("congestion_control") {
                "" => {}
                v @ ("bbr" | "cubic") => node["congestion-controller"] = json!(v),
                _ => {
                    return Err(bad(tr(
                        "tuic congestion_control 暂不支持",
                        "tuic congestion_control is not supported",
                    )))
                }
            }
            match get("udp_relay_mode") {
                "" => {}
                v @ ("native" | "quic") => node["udp-relay-mode"] = json!(v),
                _ => {
                    return Err(bad(tr(
                        "tuic udp_relay_mode 暂不支持",
                        "tuic udp_relay_mode is not supported",
                    )))
                }
            }
            let alpn = get("alpn");
            if !alpn.is_empty() {
                let items: Vec<&str> = alpn
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if items.is_empty() {
                    return Err(bad(tr("tuic alpn 为空", "tuic alpn is empty")));
                }
                node["alpn"] = json!(items);
            }
            let mut insecure = None;
            for key in ["insecure", "allow_insecure", "allowInsecure"] {
                if let Some(value) = params.get(key) {
                    let value = match value.as_str() {
                        "1" | "true" => true,
                        "0" | "false" => false,
                        _ => {
                            return Err(bad(tr(
                                "证书校验参数无效",
                                "invalid certificate verification parameter",
                            )))
                        }
                    };
                    if insecure.is_some_and(|previous| previous != value) {
                        return Err(bad(tr(
                            "URI 证书校验别名参数互相冲突",
                            "conflicting certificate verification alias parameters in URI",
                        )));
                    }
                    insecure = Some(value);
                }
            }
            if let Some(value) = insecure {
                node["skip-cert-verify"] = json!(value);
            }
        } else {
            // hy2：混淆与证书校验
            let insecure = get("insecure");
            if !insecure.is_empty() {
                node["skip-cert-verify"] = json!(match insecure {
                    "1" | "true" => true,
                    "0" | "false" => false,
                    _ => {
                        return Err(bad(tr(
                            "证书校验参数无效",
                            "invalid certificate verification parameter",
                        )));
                    }
                });
            }
            match get("obfs") {
                "" => {
                    if !get("obfs-password").is_empty() {
                        return Err(bad(tr(
                            "hy2 obfs-password 需要 obfs=salamander",
                            "hy2 obfs-password requires obfs=salamander",
                        )));
                    }
                }
                "salamander" => {
                    let obfs_pass = get("obfs-password");
                    if obfs_pass.is_empty() {
                        return Err(bad(tr(
                            "hy2 obfs=salamander 缺少 obfs-password",
                            "hy2 obfs=salamander missing obfs-password",
                        )));
                    }
                    node["obfs"] = json!("salamander");
                    node["obfs-password"] = json!(obfs_pass);
                }
                _ => return Err(bad(tr("hy2 obfs 暂不支持", "unsupported hy2 obfs"))),
            }
            if params.contains_key("pinSHA256") {
                return Err(bad(tr(
                    "hy2 pinSHA256（证书指纹固定）暂不支持",
                    "hy2 pinSHA256 (certificate pinning) is not supported",
                )));
            }
        }
        return Ok(node);
    }
    if scheme != "ss" {
        for (a, b) in [("sni", "peer"), ("allowInsecure", "skip-cert-verify")] {
            if params.contains_key(a) && params.contains_key(b) && get(a) != get(b) {
                return Err(bad(tr(
                    "URI 别名参数互相冲突",
                    "conflicting URI alias parameters",
                )));
            }
        }
        if scheme == "vless" {
            if get("security") != "reality"
                && ["pbk", "sid", "spx"]
                    .iter()
                    .any(|key| params.contains_key(*key))
            {
                return Err(bad(tr(
                    "pbk/sid/spx 仅支持 REALITY",
                    "pbk/sid/spx are only supported for REALITY",
                )));
            }
            if !matches!(get("security"), "tls" | "reality")
                && (!get("flow").is_empty() || params.contains_key("fp"))
            {
                return Err(bad(tr(
                    "vless flow/fp 需要 TLS 或 REALITY",
                    "vless flow/fp requires TLS or REALITY",
                )));
            }
            if !get("flow").is_empty() && !matches!(get("type"), "" | "tcp") {
                return Err(bad(tr(
                    "vless vision 仅支持 TCP 传输",
                    "vless vision only supports TCP transport",
                )));
            }
        }
        // vless flow：仅 xtls-rprx-vision 有明确 mihomo 语义
        if scheme == "vless" {
            match get("flow") {
                "" => {}
                v @ "xtls-rprx-vision" => node["flow"] = json!(v),
                _ => return Err(bad(tr("vless flow 暂不支持", "unsupported vless flow"))),
            }
        }
        match (scheme, get("security")) {
            (_, "" | "none" | "tls") => {}
            ("vless", "reality") => {
                // REALITY：pbk 必须、sid 可选、spx（spiderX）无 mihomo 映射
                let pbk = get("pbk");
                if pbk.is_empty() {
                    return Err(bad(tr(
                        "vless REALITY 缺少 pbk（public-key）",
                        "vless REALITY missing pbk (public-key)",
                    )));
                }
                if !get("spx").is_empty() {
                    return Err(bad(tr(
                        "vless REALITY spx 参数暂不支持",
                        "vless REALITY spx parameter is not supported",
                    )));
                }
                let key = URL_SAFE_NO_PAD
                    .decode(pbk)
                    .or_else(|_| URL_SAFE.decode(pbk))
                    .map_err(|_| bad(tr("vless REALITY pbk 无效", "invalid vless REALITY pbk")))?;
                if key.len() != 32 {
                    return Err(bad(tr(
                        "vless REALITY pbk 长度无效",
                        "invalid vless REALITY pbk length",
                    )));
                }
                let sid = get("sid");
                if sid.len() > 16
                    || sid.len() % 2 != 0
                    || !sid.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err(bad(tr(
                        "vless REALITY sid 无效",
                        "invalid vless REALITY sid",
                    )));
                }
                node["tls"] = json!(true);
                let mut reality = json!({ "public-key": URL_SAFE_NO_PAD.encode(&key) });
                if !get("sid").is_empty() {
                    reality["short-id"] = json!(get("sid"));
                }
                node["reality-opts"] = reality;
            }
            _ => {
                return Err(bad(tr(
                    "security 暂不支持（REALITY 仅 vless），不会降级为明文",
                    "unsupported security mode (REALITY requires vless); refusing plaintext fallback",
                )));
            }
        }
        if scheme == "vless" {
            node["tls"] = json!(matches!(get("security"), "tls" | "reality"));
            // uTLS 指纹：mihomo client-fingerprint（tls/reality 均可携带）
            if !get("fp").is_empty() {
                node["client-fingerprint"] = json!(get("fp"));
            }
        }
        let sni = if get("sni").is_empty() {
            get("peer")
        } else {
            get("sni")
        };
        if !sni.is_empty() {
            node["sni"] = json!(sni);
            node["servername"] = json!(sni);
        }
        let insecure = if get("allowInsecure").is_empty() {
            get("skip-cert-verify")
        } else {
            get("allowInsecure")
        };
        if !insecure.is_empty() {
            node["skip-cert-verify"] = json!(match insecure {
                "1" | "true" => true,
                "0" | "false" => false,
                _ => {
                    return Err(bad(tr(
                        "证书校验参数无效",
                        "invalid certificate verification parameter",
                    )));
                }
            });
        }
        if get("type") != "grpc" && !get("serviceName").is_empty() {
            return Err(bad(tr(
                "serviceName 仅支持 gRPC",
                "serviceName is only supported for gRPC",
            )));
        }
        if get("type") == "grpc" && (!get("host").is_empty() || !get("path").is_empty()) {
            return Err(bad(tr(
                "gRPC Host/path 暂不支持，请使用 serviceName",
                "gRPC Host/path is not supported; use serviceName",
            )));
        }
        let path = if get("type") == "grpc" {
            get("serviceName")
        } else {
            get("path")
        };
        transport(&mut node, get("type"), path, get("host"))?;
    }
    Ok(node)
}
/// Preserve complete configurations verbatim. Lists are normalized exactly once.
pub fn normalize(content: &str) -> Result<String> {
    if content.len() > 8 * 1024 * 1024 {
        return Err(bad(tr("内容超过 8 MiB", "content exceeds 8 MiB")));
    }
    let text = content.trim().trim_start_matches('\u{feff}').trim();
    if let Ok(doc) = crate::yaml_util::parse_yaml(text) {
        if doc.get("proxies").is_some()
            || doc.get("proxy-providers").is_some()
            || doc.get("outbounds").is_some()
        {
            if doc
                .get("outbounds")
                .and_then(|v| v.as_sequence())
                .is_some_and(|o| o.iter().any(|v| v.get("protocol").is_some()))
            {
                return Err(bad(tr(
                    "检测到 V2Ray 原生 JSON，暂不支持其配置语义；请使用分享链接列表",
                    "Detected native V2Ray JSON, which is not supported; use a share-link list instead",
                )));
            }
            return Ok(content.to_owned());
        }
    }
    let (list, format) = if text.contains("://") {
        (text.to_owned(), "URI")
    } else {
        (
            decode(text).map_err(|_| {
                bad(tr(
                    "无法识别格式；支持 Clash YAML、sing-box JSON、Base64 和分享链接列表",
                    "unrecognized format; supported: Clash YAML, sing-box JSON, Base64, and share-link lists",
                ))
            })?,
            "Base64",
        )
    };
    let mut nodes = Vec::new();
    let mut names = std::collections::HashSet::new();
    for (i, line) in list.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if nodes.len() >= 4096 {
            return Err(bad(tr("节点数量超过 4096", "node count exceeds 4096")));
        }
        let mut node = uri(line).map_err(|error| {
            bad(&crate::trf!(
                "{format} 第 {} 行解析失败：{error}",
                "{format} line {} failed to parse: {error}",
                i + 1
            ))
        })?;
        let base = node["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Node")
            .to_owned();
        let mut name = base.clone();
        let mut suffix = 2;
        while matches!(name.as_str(), "DIRECT" | "REJECT" | "节点选择") || names.contains(&name)
        {
            name = format!("{base} ({suffix})");
            suffix += 1;
        }
        names.insert(name.clone());
        node["name"] = json!(name);
        nodes.push(node);
    }
    if nodes.is_empty() {
        return Err(bad(tr("列表没有节点", "list contains no nodes")));
    }
    let names: Vec<_> = nodes.iter().map(|n| n["name"].clone()).collect();
    serde_yaml::to_string(&json!({"proxies":nodes,"proxy-groups":[{"name":"节点选择","type":"select","proxies":names}],"rules":["MATCH,节点选择"]})).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "00000000-0000-4000-8000-000000000001";
    #[test]
    fn credentials_and_query_values_use_strict_url_decoding() {
        for link in [
            "hy2://secret%GG@host:443",
            "hy2://secret%@host:443",
            "hy2://secret@host:443?obfs=salamander&obfs-password=%FF",
            "hy2://secret@host:443?sni=%FF",
            "hy2://secret@host:443#bad%GG",
        ] {
            let error = normalize(link).unwrap_err().to_string();
            assert!(!error.contains("secret"));
            assert!(!error.contains("%FF"));
        }
        let yaml = normalize("hy2://a%3Ab%40c@host?obfs=salamander&obfs-password=a%2Bb+c").unwrap();
        let doc: Value = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(doc["proxies"][0]["password"], "a:b@c");
        assert_eq!(doc["proxies"][0]["obfs-password"], "a+b c");
    }

    #[test]
    fn reality_public_key_is_canonical_for_mihomo() {
        let input = format!("vless://{ID}@host:443?security=reality&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA%3D");
        let doc: Value = serde_yaml::from_str(&normalize(&input).unwrap()).unwrap();
        assert_eq!(
            doc["proxies"][0]["reality-opts"]["public-key"],
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        );
    }

    #[test]
    fn new_protocol_fields_are_not_lost_in_singbox_conversion() {
        for (link, field) in [
            ("hy2://secret@host:443?obfs=salamander&obfs-password=PRIVATE_OBFS".to_string(), "obfs"),
            (format!("vless://{ID}@host:443?security=reality&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"), "reality-opts"),
            (format!("vless://{ID}@host:443?security=tls&flow=xtls-rprx-vision"), "flow"),
            (format!("vless://{ID}@host:443?security=tls&fp=chrome"), "client-fingerprint"),
        ] {
            let yaml = normalize(&link).unwrap();
            let error = crate::convert_to_singbox(&yaml, 7898, false, None).unwrap_err().to_string();
            assert!(error.contains(field), "{error}");
            assert!(!error.contains("secret"));
            assert!(!error.contains("PRIVATE_OBFS"));
        }
        let yaml = normalize("hy2://secret@host:443?sni=server.test").unwrap();
        let json: Value =
            serde_json::from_str(&crate::convert_to_singbox(&yaml, 7898, false, None).unwrap())
                .unwrap();
        assert_eq!(json["outbounds"][0]["password"], "secret");
        assert_eq!(json["outbounds"][0]["tls"]["server_name"], "server.test");
        assert_eq!(json["outbounds"][0]["tls"]["insecure"], false);
    }

    fn links() -> Vec<String> {
        vec![format!("ss://{}@ss.example:8388#SS",STANDARD_NO_PAD.encode("aes-128-gcm:p@ss:word")),
            format!("vmess://{}",STANDARD.encode(json!({"v":"2","ps":"VMess","add":"vm.example","port":"443","id":ID,"aid":"0","scy":"auto","net":"ws","type":"none","host":"front.example","path":"/ws","tls":"tls","sni":"front.example"}).to_string())),
            "trojan://password@tr.example:443?sni=front.example#Trojan".into(),
            format!("vless://{ID}@vl.example:443?encryption=none&security=tls&type=ws&host=front.example&path=%2Fws#VLESS")]
    }
    #[test]
    fn mixed_lists_and_wrapped_base64_convert_through_both_renderers() {
        let input = links().join("\r\n");
        let yaml = crate::subscription::normalize_profile_content(&input).unwrap();
        let names = crate::subscription::parse_proxy_names(&yaml).unwrap();
        assert_eq!(names, vec!["SS", "VMess", "Trojan", "VLESS"]);
        let doc: Value = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(doc["proxies"][0]["password"], "p@ss:word");
        assert_eq!(
            doc["proxies"][1]["ws-opts"]["headers"]["Host"],
            "front.example"
        );
        assert_eq!(doc["proxies"][3]["ws-opts"]["path"], "/ws");
        assert_eq!(doc["rules"][0], "MATCH,节点选择");
        let sing = crate::convert_to_singbox(&yaml, 7898, false, None).unwrap();
        let sing: Value = serde_json::from_str(&sing).unwrap();
        assert!(sing["outbounds"].as_array().unwrap().len() >= 4);
        for encoded in [STANDARD.encode(&input), URL_SAFE_NO_PAD.encode(&input)] {
            let wrapped = encoded
                .as_bytes()
                .chunks(73)
                .map(|b| std::str::from_utf8(b).unwrap())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(
                crate::subscription::normalize_profile_content(&wrapped).unwrap(),
                yaml
            );
        }
        assert_eq!(
            crate::subscription::normalize_profile_content(&yaml).unwrap(),
            yaml
        );
    }
    #[test]
    fn explicit_plaintext_on_port_443_stays_plaintext_in_singbox() {
        for input in [
            format!("vless://{ID}@host:443?security=none#Plain"),
            format!(
                "vmess://{}",
                STANDARD.encode(
                    json!({"add":"host","port":443,"id":ID,"ps":"Plain","tls":"none"}).to_string()
                )
            ),
        ] {
            let yaml = normalize(&input).unwrap();
            let sing: Value =
                serde_json::from_str(&crate::convert_to_singbox(&yaml, 7898, false, None).unwrap())
                    .unwrap();
            let node = sing["outbounds"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["tag"] == "Plain")
                .unwrap();
            assert!(
                node.get("tls").is_none(),
                "explicit TLS=false was overwritten"
            );
        }
    }
    #[test]
    fn ss_legacy_ipv6_percent_escaped_credentials_and_unique_names() {
        let legacy = format!(
            "ss://{}#%E6%B5%8B%E8%AF%95",
            URL_SAFE_NO_PAD.encode("aes-256-gcm:pass@[::1]:8388")
        );
        let plain = "ss://aes-128-gcm:p%40ss%3Aword@host.example:443#DIRECT";
        let doc: Value =
            serde_yaml::from_str(&normalize(&format!("{legacy}\n{plain}\n{plain}")).unwrap())
                .unwrap();
        assert_eq!(doc["proxies"][0]["server"], "::1");
        assert_eq!(doc["proxies"][0]["name"], "测试");
        assert_eq!(doc["proxies"][1]["password"], "p@ss:word");
        assert_ne!(doc["proxies"][1]["name"], doc["proxies"][2]["name"]);
        assert_ne!(doc["proxies"][1]["name"], "DIRECT");
    }
    #[test]
    fn uppercase_scheme_legacy_ss_special_password_and_empty_vmess_fields() {
        let legacy = format!(
            "SS://{}#LegacySpecial",
            URL_SAFE_NO_PAD.encode("aes-256-gcm:p#a?s@s%20:1@[::1]:8388")
        );
        let vmess_link = format!(
            "VMESS://{}",
            STANDARD.encode(
                json!({"add":"vm.example","port":"443","id":ID,"ps":"VM","aid":"","scy":""})
                    .to_string()
            )
        );
        let vless_link = format!("VLESS://{ID}@vl.example:443?security=tls#VL");
        let doc: Value = serde_yaml::from_str(
            &normalize(&format!("{legacy}\n{vmess_link}\n{vless_link}")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["proxies"][0]["password"], "p#a?s@s%20:1");
        assert_eq!(doc["proxies"][0]["server"], "::1");
        assert_eq!(doc["proxies"][0]["port"], 8388);
        assert_eq!(doc["proxies"][1]["alterId"], 0);
        assert_eq!(doc["proxies"][1]["cipher"], "auto");
        assert_eq!(doc["proxies"][2]["type"], "vless");
    }
    // ---- #599：Hy2 / TUIC / VLESS REALITY / flow ----

    #[test]
    fn hy2_basic_and_obfs_roundtrip() {
        let out = normalize("hy2://p%40ss@hy.example:443?sni=hy.example&insecure=1#HY2").unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        let node = &doc["proxies"][0];
        assert_eq!(node["type"], "hysteria2");
        assert_eq!(node["server"], "hy.example");
        assert_eq!(node["port"], 443);
        assert_eq!(node["password"], "p@ss", "URL 转义还原");
        assert_eq!(node["sni"], "hy.example");
        assert_eq!(node["skip-cert-verify"], true);
        assert!(node.get("obfs").is_none());
    }

    #[test]
    fn hy2_obfs_salamander_pairs_and_rejects_orphans() {
        let out = normalize(
            "hysteria2://auth@hy.example:443?obfs=salamander&obfs-password=ob&insecure=0#n",
        )
        .unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        assert_eq!(doc["proxies"][0]["obfs"], "salamander");
        assert_eq!(doc["proxies"][0]["obfs-password"], "ob");
        assert_eq!(doc["proxies"][0]["skip-cert-verify"], false);

        // obfs-password 无 obfs → 冲突拒绝
        assert!(normalize("hy2://a@hy.example:443?obfs-password=x#n").is_err());
        // obfs 无 obfs-password → 拒绝
        assert!(normalize("hy2://a@hy.example:443?obfs=salamander#n").is_err());
        // pinSHA256 无 mihomo 映射 → 拒绝
        assert!(normalize("hy2://a@hy.example:443?pinSHA256=ABCD#n")
            .unwrap_err()
            .to_string()
            .contains("pinSHA256"));
        // 未知参数拒绝（不静默丢）
        assert!(normalize("hy2://a@hy.example:443?unknownParam=1#n").is_err());
        let paired: Value =
            serde_yaml::from_str(&normalize("hy2://user:pass@hy.example:443#n").unwrap()).unwrap();
        assert_eq!(paired["proxies"][0]["password"], "user:pass");
    }

    #[test]
    fn tuic_fields_map_and_reject_unknown() {
        let out = normalize(
        "tuic://00000000-0000-4000-8000-000000000001:secret@tu.example:443?sni=tu.example&congestion_control=bbr&udp_relay_mode=native&alpn=h3,hq&insecure=1#TUIC",
    )
    .unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        let node = &doc["proxies"][0];
        assert_eq!(node["type"], "tuic");
        assert_eq!(node["uuid"], "00000000-0000-4000-8000-000000000001");
        assert_eq!(node["password"], "secret");
        assert_eq!(node["sni"], "tu.example");
        assert_eq!(node["congestion-controller"], "bbr");
        assert_eq!(node["udp-relay-mode"], "native");
        assert_eq!(node["alpn"], serde_json::json!(["h3", "hq"]));
        assert_eq!(node["skip-cert-verify"], true);

        // 无效 UUID / 缺密码 / 非法拥塞控制 / 未知参数
        assert!(normalize("tuic://not-a-uuid:pw@tu.example:443#n").is_err());
        assert!(normalize("tuic://00000000-0000-4000-8000-000000000001@tu.example:443#n").is_err());
        assert!(normalize(
        "tuic://00000000-0000-4000-8000-000000000001:pw@tu.example:443?congestion_control=fast#n"
    )
    .unwrap_err()
    .to_string()
    .contains("congestion_control"));
        assert!(normalize(
            "tuic://00000000-0000-4000-8000-000000000001:pw@tu.example:443?zero_rtt=true#n"
        )
        .unwrap_err()
        .to_string()
        .contains("zero_rtt"));
    }

    #[test]
    fn vless_reality_and_vision_map_to_mihomo_fields() {
        let out = normalize(
        "vless://00000000-0000-4000-8000-000000000001@vl.example:443?encryption=none&security=reality&sni=vl.example&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=abcd&fp=chrome&flow=xtls-rprx-vision#REALITY",
    )
    .unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        let node = &doc["proxies"][0];
        assert_eq!(node["type"], "vless");
        assert_eq!(node["tls"], true);
        assert_eq!(node["servername"], "vl.example");
        assert_eq!(
            node["reality-opts"]["public-key"],
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        );
        assert_eq!(node["reality-opts"]["short-id"], "abcd");
        assert_eq!(node["client-fingerprint"], "chrome");
        assert_eq!(node["flow"], "xtls-rprx-vision");

        // 缺 pbk / spx / 非 vision flow 拒绝
        assert!(
        normalize(
            "vless://00000000-0000-4000-8000-000000000001@vl.example:443?security=reality&sni=vl.example#n"
        )
        .unwrap_err()
        .to_string()
        .contains("pbk")
    );
        assert!(
        normalize(
            "vless://00000000-0000-4000-8000-000000000001@vl.example:443?security=reality&pbk=K&spx=/spider#n"
        )
        .unwrap_err()
        .to_string()
        .contains("spx")
    );
        assert!(normalize(
            "vless://00000000-0000-4000-8000-000000000001@vl.example:443?flow=xtls-rprx-splice#n"
        )
        .unwrap_err()
        .to_string()
        .contains("flow"));
    }

    #[test]
    fn hy2_tuic_reject_transport_parameters() {
        // UDP 类协议没有 ws/grpc 传输层
        assert!(normalize("hy2://a@hy.example:443?type=ws&path=/x#n")
            .unwrap_err()
            .to_string()
            .contains("type"));
        assert!(normalize(
            "tuic://00000000-0000-4000-8000-000000000001:pw@tu.example:443?type=grpc#n"
        )
        .unwrap_err()
        .to_string()
        .contains("type"));
    }

    #[test]
    fn mixed_list_is_atomic_on_any_bad_line() {
        // 一行 hy2 有效 + 一行未知协议 → 整批失败（不自动跳过坏节点）
        let mixed = format!(
            "hy2://a@hy.example:443#OK\nvless://bad-uri-line\n{}",
            links()[0]
        );
        let err = normalize(&mixed).unwrap_err().to_string();
        assert!(err.contains("URI 第 2 行"), "{err}");
    }

    #[test]
    fn ipv6_server_and_url_escaped_name_roundtrip() {
        let out = normalize("hy2://auth@[2001:db8::1]:8443?sni=h.example#[H2] 名称").unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        assert_eq!(doc["proxies"][0]["server"], "2001:db8::1");
        assert_eq!(doc["proxies"][0]["port"], 8443);
        assert_eq!(doc["proxies"][0]["name"], "[H2] 名称");
    }

    #[test]
    fn hy2_default_port_and_tuic_security_aliases_are_validated() {
        let doc: Value =
            serde_yaml::from_str(&normalize("hy2://auth@h.example#n").unwrap()).unwrap();
        assert_eq!(doc["proxies"][0]["port"], 443);
        assert!(normalize("hy2://auth@h.example:0#n").is_err());
        let base = "tuic://00000000-0000-4000-8000-000000000001:pw@h.example:443";
        assert!(normalize(&format!("{base}?insecure=1&allowInsecure=0")).is_err());
        let out = normalize(&format!("{base}?allow_insecure=0&allowInsecure=false")).unwrap();
        let doc: Value = serde_yaml::from_str(&out).unwrap();
        assert_eq!(doc["proxies"][0]["skip-cert-verify"], false);
    }

    #[test]
    fn reality_and_vision_reject_incompatible_or_invalid_options() {
        for query in [
            "flow=xtls-rprx-vision",
            "security=none&flow=xtls-rprx-vision",
            "security=tls&flow=xtls-rprx-vision&type=ws",
            "security=none&fp=chrome",
            "security=tls&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "security=reality&pbk=bad",
            "security=reality&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=xyz",
        ] {
            assert!(normalize(&format!("vless://{ID}@h.example:443?{query}")).is_err());
        }
    }

    #[test]
    fn unsupported_values_do_not_escape_into_errors() {
        for link in [
            "hy2://auth@h.example:443?obfs=PRIVATE_VALUE".to_string(),
            format!("tuic://{ID}:pw@h.example:443?congestion_control=PRIVATE_VALUE"),
            format!("vless://{ID}@h.example:443?security=tls&flow=PRIVATE_VALUE"),
            "hy2://auth@h.example:443?PRIVATE_VALUE=1".to_string(),
        ] {
            let error = normalize(&link).unwrap_err().to_string();
            assert!(!error.contains("PRIVATE_VALUE"), "{error}");
        }
    }

    #[test]
    fn failures_are_all_or_nothing_format_specific_and_credential_free() {
        let malformed = "trojan://VERY_SECRET@host.example:bad?token=SUBSCRIPTION_SECRET";
        let error = normalize(&format!("{}\n{malformed}", links()[0]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("URI 第 2 行"));
        assert!(!error.contains("VERY_SECRET"));
        assert!(!error.contains("SUBSCRIPTION_SECRET"));
        // REALITY 现已支持（#599）——但缺 pbk 仍拒绝（无歧义映射不静默丢）
        let reality_err = normalize(&format!("vless://{ID}@host:443?security=reality"))
            .unwrap_err()
            .to_string();
        assert!(reality_err.contains("pbk"), "{reality_err}");
        for link in [
            format!("vless://{ID}@host:443?type=quic"),
            "ss://YWVzLTEyOC1nY206cGFzcw@host:8388?plugin=obfs".into(),
        ] {
            assert!(normalize(&link)
                .unwrap_err()
                .to_string()
                .contains("暂不支持"));
        }
        assert!(normalize("PCFET0NUWVBFIGh0bWw+").is_err());
        assert!(normalize("{\"outbounds\":[{\"protocol\":\"vmess\"}]}")
            .unwrap_err()
            .to_string()
            .contains("V2Ray"));
    }
    #[test]
    fn unsupported_or_conflicting_options_are_never_silently_dropped() {
        for input in [
            "trojan://secret@host:443?flow=xtls-rprx-vision".to_owned(),
            "trojan://secret@host:443?sni=a&peer=b".to_owned(),
            "trojan://secret@host:443?allowInsecure=1&skip-cert-verify=0".to_owned(),
            format!("vless://{ID}@host:443?type=grpc&host=authority"),
            format!("vless://{ID}@host:443?type=ws&serviceName=grpc"),
            format!("vless://{ID}@host:443?type=tcp&type=ws"),
            format!(
                "vmess://{}",
                STANDARD.encode(
                    json!({"add":"host","port":443,"id":ID,"net":"grpc","host":"authority"})
                        .to_string()
                )
            ),
            format!(
                "vmess://{}",
                STANDARD.encode(json!({"add":"host","port":443,"id":ID,"fp":"chrome"}).to_string())
            ),
        ] {
            assert!(normalize(&input).is_err());
        }
        let doc: Value = serde_yaml::from_str(
            &normalize(&format!(
                "vless://{ID}@host:443?security=tls&type=grpc&serviceName=rpc"
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(doc["proxies"][0]["grpc-opts"]["grpc-service-name"], "rpc");
    }
    #[test]
    fn complete_profiles_are_preserved_and_profile_lifecycle_uses_normalized_content() {
        let original = "proxies: []\n# keep comment\nrules: [MATCH,DIRECT]\n";
        assert_eq!(
            crate::subscription::normalize_profile_content(original).unwrap(),
            original
        );
        let native =
            r#"{"outbounds":[{"tag":"DIRECT","type":"direct"}],"route":{"final":"DIRECT"}}"#;
        assert_eq!(
            crate::subscription::normalize_profile_content(native).unwrap(),
            native
        );
        let mut schema = crate::StoreSchema::default();
        let profile = crate::Profile {
            id: "uri".into(),
            name: "Imported".into(),
            kind: crate::ProfileKind::Remote,
            url: Some("https://subscription.invalid".into()),
            content: normalize(&links()[0]).unwrap(),
            update_interval_min: 0,
            override_ids: vec![],
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        };
        schema.add_profile(profile).unwrap();
        schema.set_active_profile("uri").unwrap();
        schema
            .update_profile_content("uri", normalize(&links().join("\n")).unwrap(), 123, None)
            .unwrap();
        let rendered = crate::render_config(&schema).unwrap();
        assert_eq!(
            crate::subscription::parse_proxy_names(&rendered.config)
                .unwrap()
                .len(),
            4
        );
        let disk = serde_json::to_string(&schema).unwrap();
        let mut reopened: crate::StoreSchema = serde_json::from_str(&disk).unwrap();
        assert_eq!(reopened.active_profile.as_deref(), Some("uri"));
        reopened.remove_profile("uri").unwrap();
        assert!(reopened.profiles.is_empty());
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    #[test]
    fn http_subscription_fetch_normalizes_and_preserves_traffic_header() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let body = STANDARD.encode("trojan://test-password@server.invalid:443#Test");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let count = stream.read(&mut request).unwrap();
            assert!(count > 0);
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nSubscription-Userinfo: upload=1; download=2; total=3\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        });
        let fetched = crate::subscription::fetch_subscription_with_policy(
            &format!("http://{address}/subscription"),
            2,
            crate::safe_http::HostPolicy::AllowLoopbackForTests,
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(
            crate::subscription::parse_proxy_names(&fetched.content).unwrap(),
            vec!["Test"]
        );
        assert_eq!(fetched.traffic.unwrap().download, 2);
    }
    #[test]
    fn http_failure_does_not_echo_subscription_credentials() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });
        let error = crate::subscription::fetch_subscription_with_policy(
            &format!("http://{address}/PRIVATE_PATH?token=PRIVATE_TOKEN"),
            2,
            crate::safe_http::HostPolicy::AllowLoopbackForTests,
        )
        .err()
        .expect("403 must fail")
        .to_string();
        server.join().unwrap();
        assert!(error.contains("HTTP 403"));
        assert!(!error.contains("PRIVATE_"));
        assert!(!error.contains(&address.to_string()));
    }
    #[test]
    #[ignore = "requires CROSSBOW_CORE_BIN; checks generated config with real mihomo"]
    fn real_mihomo_validates_converted_share_configuration() {
        let binary = std::env::var("CROSSBOW_CORE_BIN").expect("set CROSSBOW_CORE_BIN");
        let raw="ss://YWVzLTEyOC1nY206cGFzc3dvcmQ@127.0.0.1:8388#SS\ntrojan://password@127.0.0.1:443#Trojan\nvless://00000000-0000-4000-8000-000000000001@127.0.0.1:443?security=tls#VLESS";
        let vmess = STANDARD.encode(json!({"add":"127.0.0.1","port":443,"id":"00000000-0000-4000-8000-000000000001","ps":"VMess","net":"ws","path":"/ws","host":"front.invalid","tls":"tls"}).to_string());
        let config = normalize(&format!("{raw}\nvmess://{vmess}\nvless://00000000-0000-4000-8000-000000000001@127.0.0.1:443?security=tls&type=grpc&serviceName=rpc#GRPC")).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.yaml");
        std::fs::write(&path, config).unwrap();
        let output = std::process::Command::new(binary)
            .args(["-t", "-f"])
            .arg(path)
            .arg("-d")
            .arg(directory.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mihomo rejected generated configuration: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}
