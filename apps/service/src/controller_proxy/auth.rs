//! HTTP 请求头解析、回环 Host/Origin/Token 鉴权与路由白名单校验。

use serde_json::Value;
use std::io::{self, Read};
use std::net::{IpAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const MAX_DELAY_TIMEOUT_MS: u32 = 10_000;
const MAX_DELAY_URL_BYTES: usize = 512;

use super::{
    Action, HttpRejection, HEADER_TIMEOUT, MAX_HEADER_BYTES, MAX_PATCH_CONFIG_BYTES,
    MAX_PUT_PROXY_BYTES, MAX_QUERY_BYTES, POLL_TIMEOUT,
};

#[cfg(test)]
static NEVER_STOP: AtomicBool = AtomicBool::new(false);

pub(super) fn parse_and_authorize(
    client: &mut TcpStream,
    client_secret: &str,
    stop: &AtomicBool,
) -> Result<Action, HttpRejection> {
    let (header_bytes, leftover) = read_http_head_with_stop(client, stop)?;
    let header_text = std::str::from_utf8(&header_bytes)
        .map_err(|_| HttpRejection::bad_request("non-utf8 request headers"))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| HttpRejection::bad_request("missing request line"))?;
    let mut parts = request_line.split(' ');
    let method = parts
        .next()
        .ok_or_else(|| HttpRejection::bad_request("missing method"))?;
    let target = parts
        .next()
        .ok_or_else(|| HttpRejection::bad_request("missing target"))?;
    let version = parts
        .next()
        .ok_or_else(|| HttpRejection::bad_request("missing HTTP version"))?;
    if parts.next().is_some()
        || !is_valid_http_token(method)
        || !matches!(version, "HTTP/1.1" | "HTTP/1.0")
    {
        return Err(HttpRejection::bad_request("malformed request line"));
    }

    let mut content_length: Option<usize> = None;
    let mut host: Option<String> = None;
    let mut has_origin = false;
    let mut authorization: Option<String> = None;
    let mut upgrade: Option<String> = None;
    let mut connection: Option<String> = None;
    let mut ws_key: Option<String> = None;
    let mut ws_version: Option<String> = None;

    for line in lines {
        if line.is_empty()
            || line.starts_with([' ', '\t'])
            || line
                .bytes()
                .any(|b| b == b'\0' || (b < 0x20 && b != b'\t') || b == 0x7f)
        {
            return Err(HttpRejection::bad_request("invalid header line"));
        }
        let (raw_name, raw_value) = line
            .split_once(':')
            .ok_or_else(|| HttpRejection::bad_request("malformed header"))?;
        if !is_valid_http_token(raw_name) {
            return Err(HttpRejection::bad_request("invalid header name"));
        }
        let name = raw_name.to_ascii_lowercase();
        let value = raw_value.trim();
        match name.as_str() {
            "transfer-encoding" => {
                return Err(HttpRejection::bad_request(
                    "transfer-encoding is not permitted",
                ));
            }
            "content-length" => {
                if content_length.is_some() {
                    return Err(HttpRejection::bad_request("duplicate content-length"));
                }
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(HttpRejection::bad_request("invalid content-length"));
                }
                let parsed = value
                    .parse::<usize>()
                    .map_err(|_| HttpRejection::bad_request("content-length overflow"))?;
                content_length = Some(parsed);
            }
            "host" => {
                if host.is_some() {
                    return Err(HttpRejection::bad_request("duplicate Host header"));
                }
                host = Some(value.to_string());
            }
            "origin" => {
                has_origin = true;
            }
            "authorization" => {
                if authorization.is_some() {
                    return Err(HttpRejection::bad_request("duplicate authorization header"));
                }
                authorization = Some(value.to_string());
            }
            "upgrade" => upgrade = Some(value.to_string()),
            "connection" => {
                if let Some(existing) = &mut connection {
                    existing.push(',');
                    existing.push_str(value);
                } else {
                    connection = Some(value.to_string());
                }
            }
            "sec-websocket-key" => ws_key = Some(value.to_string()),
            "sec-websocket-version" => ws_version = Some(value.to_string()),
            _ => {}
        }
    }

    let host_value = host
        .as_deref()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| HttpRejection::bad_request("missing Host header"))?;
    if !is_allowed_loopback_host(host_value) {
        return Err(HttpRejection::forbidden("disallowed Host header"));
    }
    if has_origin {
        return Err(HttpRejection::forbidden("Origin header is not permitted"));
    }

    let is_ws_upgrade = upgrade.is_some();
    if is_ws_upgrade {
        let valid_upgrade = upgrade
            .as_deref()
            .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
        let valid_conn = connection.as_deref().is_some_and(|c| {
            c.split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
        });
        let valid_ver = ws_version.as_deref() == Some("13");
        let valid_key = ws_key.as_deref().is_some_and(|k| {
            (1..=64).contains(&k.len())
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        });
        if method != "GET" || !valid_upgrade || !valid_conn || !valid_ver || !valid_key {
            return Err(HttpRejection::bad_request("invalid websocket handshake"));
        }
        if content_length.unwrap_or(0) != 0 {
            return Err(HttpRejection::bad_request(
                "websocket handshake cannot carry body",
            ));
        }
    }

    let (raw_path, raw_query) = parse_target(target)?;
    let decoded_segments = decode_and_validate_path(raw_path)?;
    let query_pairs = parse_query(raw_query)?;

    // Constant-time credential verification MUST precede route dispatch.
    if is_ws_upgrade {
        let mut header_token = None;
        if let Some(auth) = authorization.as_deref() {
            header_token = Some(extract_bearer(auth)?);
        }
        let mut query_token: Option<&str> = None;
        for (k, v) in &query_pairs {
            if k == "token" {
                if query_token.is_some() {
                    return Err(HttpRejection::unauthorized("duplicate token parameter"));
                }
                query_token = Some(v.as_str());
            }
        }
        if header_token.is_none() && query_token.is_none() {
            return Err(HttpRejection::unauthorized("missing credentials"));
        }
        if let Some(tok) = header_token {
            if !constant_time_eq(tok.as_bytes(), client_secret.as_bytes()) {
                return Err(HttpRejection::unauthorized("invalid credentials"));
            }
        }
        if let Some(tok) = query_token {
            if !constant_time_eq(tok.as_bytes(), client_secret.as_bytes()) {
                return Err(HttpRejection::unauthorized("invalid credentials"));
            }
        }
    } else {
        let auth = authorization
            .as_deref()
            .ok_or_else(|| HttpRejection::unauthorized("missing Authorization header"))?;
        let token = extract_bearer(auth)?;
        if !constant_time_eq(token.as_bytes(), client_secret.as_bytes()) {
            return Err(HttpRejection::unauthorized("invalid credentials"));
        }
        if query_pairs
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("token"))
        {
            return Err(HttpRejection::forbidden(
                "query token is only permitted for WebSocket upgrades",
            ));
        }
    }

    let segs: Vec<&str> = decoded_segments.iter().map(String::as_str).collect();
    if is_ws_upgrade {
        let upstream_target = match segs.as_slice() {
            ["traffic"] => {
                if query_pairs.iter().any(|(k, _)| k != "token") {
                    return Err(HttpRejection::forbidden("unexpected query parameter"));
                }
                "/traffic".to_string()
            }
            ["connections"] => {
                let mut interval: Option<&str> = None;
                for (k, v) in &query_pairs {
                    if k == "token" {
                        continue;
                    }
                    if k == "interval"
                        && (1..=6).contains(&v.len())
                        && v.bytes().all(|b| b.is_ascii_digit())
                        && interval.is_none()
                    {
                        interval = Some(v.as_str());
                    } else {
                        return Err(HttpRejection::forbidden("unexpected query parameter"));
                    }
                }
                match interval {
                    Some(ms) => format!("/connections?interval={ms}"),
                    None => "/connections".to_string(),
                }
            }
            ["logs"] => {
                let mut level: Option<&str> = None;
                for (k, v) in &query_pairs {
                    if k == "token" {
                        continue;
                    }
                    if k == "level"
                        && matches!(
                            v.as_str(),
                            "debug" | "info" | "warning" | "error" | "silent"
                        )
                        && level.is_none()
                    {
                        level = Some(v.as_str());
                    } else {
                        return Err(HttpRejection::forbidden("unexpected query parameter"));
                    }
                }
                match level {
                    Some(lvl) => format!("/logs?level={lvl}"),
                    None => "/logs".to_string(),
                }
            }
            _ => return Err(HttpRejection::forbidden("endpoint not allowed")),
        };
        return Ok(Action::WebSocket {
            upstream_target,
            ws_key: ws_key.unwrap_or_default(),
        });
    }

    let cl = content_length.unwrap_or(0);
    if matches!(method, "GET" | "DELETE") && cl != 0 {
        return Err(HttpRejection::bad_request("unexpected request body"));
    }

    match (method, segs.as_slice()) {
        ("GET", ["version"]) if raw_query.is_none() => Ok(Action::Http {
            method: "GET".into(),
            upstream_target: "/version".into(),
            body: b"",
            dynamic_body: None,
            scrub_config: false,
        }),
        ("GET", ["configs"]) if raw_query.is_none() => Ok(Action::Http {
            method: "GET".into(),
            upstream_target: "/configs".into(),
            body: b"",
            dynamic_body: None,
            scrub_config: true,
        }),
        ("PATCH", ["configs"]) if raw_query.is_none() => {
            if cl > MAX_PATCH_CONFIG_BYTES {
                return Err(HttpRejection::forbidden("config patch too large"));
            }
            let body = read_exact_body_with_stop(client, &leftover, cl, stop)?;
            let parsed: Value = serde_json::from_slice(&body)
                .map_err(|_| HttpRejection::forbidden("invalid config patch JSON"))?;
            let obj = parsed
                .as_object()
                .filter(|m| m.len() == 1)
                .ok_or_else(|| HttpRejection::forbidden("only single-key mode patch is allowed"))?;
            let static_body: &'static [u8] = match obj.get("mode").and_then(Value::as_str) {
                Some("rule") => br#"{"mode":"rule"}"#,
                Some("global") => br#"{"mode":"global"}"#,
                Some("direct") => br#"{"mode":"direct"}"#,
                _ => return Err(HttpRejection::forbidden("only mode changes are permitted")),
            };
            Ok(Action::Http {
                method: "PATCH".into(),
                upstream_target: "/configs".into(),
                body: static_body,
                dynamic_body: None,
                scrub_config: false,
            })
        }
        ("GET", ["rules"]) if raw_query.is_none() => Ok(Action::Http {
            method: "GET".into(),
            upstream_target: "/rules".into(),
            body: b"",
            dynamic_body: None,
            scrub_config: false,
        }),
        ("GET", ["proxies"]) if raw_query.is_none() => Ok(Action::Http {
            method: "GET".into(),
            upstream_target: "/proxies".into(),
            body: b"",
            dynamic_body: None,
            scrub_config: false,
        }),
        ("GET", ["proxies", _name]) if raw_query.is_none() => Ok(Action::Http {
            method: "GET".into(),
            upstream_target: raw_path.to_string(),
            body: b"",
            dynamic_body: None,
            scrub_config: false,
        }),
        ("PUT", ["proxies", _name]) if raw_query.is_none() => {
            if cl > MAX_PUT_PROXY_BYTES {
                return Err(HttpRejection::forbidden("proxy selection body too large"));
            }
            let body = read_exact_body_with_stop(client, &leftover, cl, stop)?;
            let parsed: Value = serde_json::from_slice(&body)
                .map_err(|_| HttpRejection::forbidden("invalid proxy selection JSON"))?;
            let obj = parsed
                .as_object()
                .filter(|m| m.len() == 1)
                .ok_or_else(|| HttpRejection::forbidden("proxy selection must set only name"))?;
            let node_name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| s.len() <= 512)
                .ok_or_else(|| HttpRejection::forbidden("missing valid node name"))?;
            let clean = serde_json::to_vec(&serde_json::json!({ "name": node_name }))
                .map_err(|_| HttpRejection::forbidden("cannot encode node selection"))?;
            Ok(Action::Http {
                method: "PUT".into(),
                upstream_target: raw_path.to_string(),
                body: b"",
                dynamic_body: Some(clean),
                scrub_config: false,
            })
        }
        ("DELETE", ["proxies", _name]) if raw_query.is_none() => Ok(Action::Http {
            method: "DELETE".into(),
            upstream_target: raw_path.to_string(),
            body: b"",
            dynamic_body: None,
            scrub_config: false,
        }),
        ("GET", ["proxies", _name, "delay"]) | ("GET", ["group", _name, "delay"]) => {
            let query = validate_delay_query(&query_pairs)?;
            Ok(Action::Http {
                method: "GET".into(),
                upstream_target: format!("{raw_path}?{query}"),
                body: b"",
                dynamic_body: None,
                scrub_config: false,
            })
        }
        ("GET", ["dns", "query"]) => {
            let query = validate_dns_query(&query_pairs)?;
            Ok(Action::Http {
                method: "GET".into(),
                upstream_target: format!("/dns/query?{query}"),
                body: b"",
                dynamic_body: None,
                scrub_config: false,
            })
        }
        ("GET", ["connections"]) if raw_query.is_none() => Ok(Action::Http {
            method: "GET".into(),
            upstream_target: "/connections".into(),
            body: b"",
            dynamic_body: None,
            scrub_config: false,
        }),
        ("DELETE", ["connections", id])
            if raw_query.is_none()
                && (1..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
        {
            Ok(Action::Http {
                method: "DELETE".into(),
                upstream_target: format!("/connections/{id}"),
                body: b"",
                dynamic_body: None,
                scrub_config: false,
            })
        }
        _ => Err(HttpRejection::forbidden("endpoint not allowed")),
    }
}

#[cfg(test)]
pub(super) fn read_http_head(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), HttpRejection> {
    read_http_head_with_stop(stream, &NEVER_STOP)
}

pub(super) fn read_http_head_with_stop(
    stream: &mut TcpStream,
    stop: &AtomicBool,
) -> Result<(Vec<u8>, Vec<u8>), HttpRejection> {
    let deadline = Instant::now() + HEADER_TIMEOUT;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(HttpRejection::bad_request("service stopping"));
        }
        if let Some(pos) = find_double_crlf(&buf) {
            let head = buf[..pos].to_vec();
            let leftover = buf[pos + 4..].to_vec();
            return Ok((head, leftover));
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(HttpRejection::bad_request("request headers too large"));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(HttpRejection::bad_request("header read timed out"));
        };
        if remaining.is_zero() {
            return Err(HttpRejection::bad_request("header read timed out"));
        }
        let _ = stream.set_read_timeout(Some(remaining.min(POLL_TIMEOUT)));
        let max_read = (MAX_HEADER_BYTES - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => return Err(HttpRejection::bad_request("unexpected EOF in headers")),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(_) => return Err(HttpRejection::bad_request("header read failed")),
        }
    }
}

#[cfg(test)]
pub(super) fn read_exact_body(
    stream: &mut TcpStream,
    leftover: &[u8],
    len: usize,
) -> Result<Vec<u8>, HttpRejection> {
    read_exact_body_with_stop(stream, leftover, len, &NEVER_STOP)
}

pub(super) fn read_exact_body_with_stop(
    stream: &mut TcpStream,
    leftover: &[u8],
    len: usize,
    stop: &AtomicBool,
) -> Result<Vec<u8>, HttpRejection> {
    if leftover.len() > len {
        return Err(HttpRejection::bad_request(
            "unexpected pipelined request data",
        ));
    }
    let deadline = Instant::now() + HEADER_TIMEOUT;
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(leftover);
    while body.len() < len {
        if stop.load(Ordering::Acquire) {
            return Err(HttpRejection::bad_request("service stopping"));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(HttpRejection::bad_request("body read timed out"));
        };
        if remaining.is_zero() {
            return Err(HttpRejection::bad_request("body read timed out"));
        }
        let _ = stream.set_read_timeout(Some(remaining.min(POLL_TIMEOUT)));
        let want = (len - body.len()).min(4096);
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk[..want]) {
            Ok(0) => return Err(HttpRejection::bad_request("incomplete request body")),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(_) => return Err(HttpRejection::bad_request("incomplete request body")),
        }
    }
    Ok(body)
}

pub(super) fn find_double_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n")
}

fn is_valid_http_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

pub(super) fn is_allowed_loopback_host(host: &str) -> bool {
    if let Some(rest) = host.strip_prefix("[::1]") {
        return rest.is_empty() || rest.strip_prefix(':').is_some_and(is_valid_port);
    }
    if host.starts_with('[') {
        return false;
    }
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    if let Some(port) = port {
        if !is_valid_port(port) {
            return false;
        }
    }
    name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost")
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && !port.starts_with('0')
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_bearer(auth: &str) -> Result<&str, HttpRejection> {
    let (scheme, token) = auth
        .split_once(' ')
        .ok_or_else(|| HttpRejection::unauthorized("malformed Authorization header"))?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(HttpRejection::unauthorized("expected Bearer authorization"));
    }
    Ok(token)
}

fn parse_target(target: &str) -> Result<(&str, Option<&str>), HttpRejection> {
    if !target.starts_with('/')
        || target.contains('#')
        || target.contains('\\')
        || target.contains("//")
        || target
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || !b.is_ascii())
    {
        return Err(HttpRejection::bad_request("invalid request target"));
    }
    Ok(match target.split_once('?') {
        Some((path, query)) => {
            if query.len() > MAX_QUERY_BYTES {
                return Err(HttpRejection::bad_request("query string too large"));
            }
            (path, Some(query))
        }
        None => (target, None),
    })
}

fn decode_and_validate_path(raw_path: &str) -> Result<Vec<String>, HttpRejection> {
    if raw_path == "/" {
        return Ok(Vec::new());
    }
    let mut decoded = Vec::new();
    for raw_seg in raw_path[1..].split('/') {
        if raw_seg.is_empty() {
            return Err(HttpRejection::bad_request("empty path segment"));
        }
        let seg_bytes = percent_decode(raw_seg)?;
        if seg_bytes
            .iter()
            .any(|&b| matches!(b, b'/' | b'\\' | b'\0' | b'\r' | b'\n'))
        {
            return Err(HttpRejection::forbidden("unsafe character in path segment"));
        }
        let seg_str = String::from_utf8(seg_bytes)
            .map_err(|_| HttpRejection::bad_request("non-utf8 path segment"))?;
        if seg_str == "." || seg_str == ".." {
            return Err(HttpRejection::forbidden("path traversal is not allowed"));
        }
        decoded.push(seg_str);
    }
    Ok(decoded)
}

fn percent_decode(input: &str) -> Result<Vec<u8>, HttpRejection> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(HttpRejection::bad_request("truncated percent escape"));
            }
            let hi = (bytes[i + 1] as char)
                .to_digit(16)
                .ok_or_else(|| HttpRejection::bad_request("invalid percent escape"))?;
            let lo = (bytes[i + 2] as char)
                .to_digit(16)
                .ok_or_else(|| HttpRejection::bad_request("invalid percent escape"))?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

fn parse_query(raw_query: Option<&str>) -> Result<Vec<(String, String)>, HttpRejection> {
    let Some(query) = raw_query else {
        return Ok(Vec::new());
    };
    let mut pairs = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        let key = String::from_utf8(percent_decode(k)?)
            .map_err(|_| HttpRejection::bad_request("non-utf8 query key"))?;
        let val = String::from_utf8(percent_decode(v)?)
            .map_err(|_| HttpRejection::bad_request("non-utf8 query value"))?;
        pairs.push((key, val));
    }
    Ok(pairs)
}

fn validate_delay_query(query_pairs: &[(String, String)]) -> Result<String, HttpRejection> {
    let mut probe_url: Option<&str> = None;
    let mut timeout_ms: Option<u32> = None;
    for (k, v) in query_pairs {
        match k.as_str() {
            "url" if probe_url.is_none() => probe_url = Some(v.as_str()),
            "timeout" if timeout_ms.is_none() => {
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(HttpRejection::bad_request("invalid delay timeout"));
                }
                let parsed = v
                    .parse::<u32>()
                    .ok()
                    .filter(|&ms| (1..=MAX_DELAY_TIMEOUT_MS).contains(&ms))
                    .ok_or_else(|| HttpRejection::bad_request("invalid delay timeout"))?;
                timeout_ms = Some(parsed);
            }
            _ => return Err(HttpRejection::bad_request("invalid delay query parameter")),
        }
    }
    let url = probe_url
        .filter(|u| u.len() <= MAX_DELAY_URL_BYTES)
        .and_then(|u| crate::net_policy::validate_public_url(u, true).ok())
        .filter(|u| u.as_str().len() <= MAX_DELAY_URL_BYTES)
        .ok_or_else(|| HttpRejection::bad_request("invalid delay probe url"))?;
    let timeout = timeout_ms.ok_or_else(|| HttpRejection::bad_request("missing delay timeout"))?;
    Ok(url::form_urlencoded::Serializer::new(String::new())
        .append_pair("url", url.as_str())
        .append_pair("timeout", &timeout.to_string())
        .finish())
}

fn is_valid_dns_query_name(raw: &str) -> Option<String> {
    let name = raw.strip_suffix('.').unwrap_or(raw).to_ascii_lowercase();
    if name.is_empty() || name.len() > 253 || !name.is_ascii() || name.parse::<IpAddr>().is_ok() {
        return None;
    }
    for label in name.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return None;
        }
    }
    Some(name)
}

fn validate_dns_query(query_pairs: &[(String, String)]) -> Result<String, HttpRejection> {
    let mut name: Option<String> = None;
    let mut record_type: Option<&str> = None;
    for (k, v) in query_pairs {
        match k.as_str() {
            "name" if name.is_none() => {
                let normalized = is_valid_dns_query_name(v)
                    .ok_or_else(|| HttpRejection::bad_request("invalid dns query name"))?;
                name = Some(normalized);
            }
            "type" if record_type.is_none() => {
                if !matches!(v.as_str(), "A" | "AAAA") {
                    return Err(HttpRejection::bad_request("invalid dns record type"));
                }
                record_type = Some(v.as_str());
            }
            _ => return Err(HttpRejection::bad_request("invalid dns query parameter")),
        }
    }
    let name = name.ok_or_else(|| HttpRejection::bad_request("missing dns query name"))?;
    let record_type =
        record_type.ok_or_else(|| HttpRejection::bad_request("missing dns record type"))?;
    Ok(format!("name={name}&type={record_type}"))
}
