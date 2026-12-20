//! Service-side loopback controller proxy for privileged mihomo cores.
//! Enforces client authentication and a strict HTTP/WebSocket endpoint allowlist
//! so callers cannot hot-reload unfiltered YAML via PUT/PATCH /configs or /upgrade.

use serde_json::Value;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_CONNECTIONS: usize = 128;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PUT_PROXY_BYTES: usize = 4096;
const MAX_PATCH_CONFIG_BYTES: usize = 256;
const MAX_QUERY_BYTES: usize = 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const UPSTREAM_HTTP_TIMEOUT: Duration = Duration::from_secs(35);
const WS_POLL_TIMEOUT: Duration = Duration::from_millis(200);

pub fn generate_secret() -> Result<String, String> {
    let mut buf = [0u8; 32];
    fill_os_random(&mut buf)?;
    let mut hex = String::with_capacity(64);
    for byte in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

#[cfg(target_os = "linux")]
fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    let mut filled = 0;
    while filled < buf.len() {
        let rc =
            unsafe { libc::getrandom(buf[filled..].as_mut_ptr().cast(), buf.len() - filled, 0) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("getrandom failed: {err}"));
        }
        if rc == 0 {
            return Err("getrandom returned 0 bytes".into());
        }
        filled += rc as usize;
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    let mut file =
        std::fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
    file.read_exact(buf)
        .map_err(|e| format!("read /dev/urandom: {e}"))
}

#[cfg(windows)]
fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!("BCryptGenRandom failed: {status:#x}"))
    }
}

pub fn allocate_internal_addr(avoid_ports: &[u16]) -> Result<SocketAddr, String> {
    for _ in 0..32 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("allocate internal controller port: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("inspect internal controller port: {e}"))?;
        if addr.port() >= 1024 && !avoid_ports.contains(&addr.port()) {
            return Ok(addr);
        }
    }
    Err("could not allocate available internal controller port >= 1024".into())
}

pub struct ControllerProxy {
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl ControllerProxy {
    pub fn start(
        listen_addr: SocketAddr,
        client_secret: String,
        upstream_addr: SocketAddr,
        upstream_secret: String,
    ) -> Result<Self, String> {
        if !listen_addr.ip().is_loopback() || !upstream_addr.ip().is_loopback() {
            return Err("controller proxy only permits loopback addresses".into());
        }
        let listener = TcpListener::bind(listen_addr)
            .map_err(|e| format!("controller port {listen_addr} unavailable: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("configure controller proxy listener: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let active_connections = Arc::new(AtomicUsize::new(0));
        let stop_loop = stop.clone();
        let client_secret = Arc::new(client_secret);
        let upstream_secret = Arc::new(upstream_secret);

        let accept_thread = thread::Builder::new()
            .name("cb-ctrl-proxy".into())
            .spawn(move || {
                while !stop_loop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            if let Err(err) = stream.set_nonblocking(false) {
                                let message =
                                    format!("configure accepted controller socket: {err}");
                                let _ = write_simple_response(
                                    &mut stream,
                                    500,
                                    "Internal Server Error",
                                    message.as_bytes(),
                                );
                                continue;
                            }
                            let prev = active_connections.fetch_add(1, Ordering::AcqRel);
                            if prev >= MAX_CONNECTIONS {
                                active_connections.fetch_sub(1, Ordering::AcqRel);
                                let _ = write_simple_response(
                                    &mut stream,
                                    503,
                                    "Service Unavailable",
                                    b"too many active controller connections",
                                );
                                continue;
                            }
                            let counter = active_connections.clone();
                            let stop_conn = stop_loop.clone();
                            let c_secret = client_secret.clone();
                            let u_secret = upstream_secret.clone();
                            if thread::Builder::new()
                                .name("cb-ctrl-conn".into())
                                .spawn(move || {
                                    let _guard = ConnectionGuard(counter);
                                    handle_connection(
                                        stream,
                                        &stop_conn,
                                        &c_secret,
                                        upstream_addr,
                                        &u_secret,
                                    );
                                })
                                .is_err()
                            {
                                active_connections.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("spawn controller proxy thread: {e}"))?;

        Ok(Self {
            stop,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ControllerProxy {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ConnectionGuard(Arc<AtomicUsize>);
impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug)]
struct HttpRejection {
    status: u16,
    reason: &'static str,
    message: &'static str,
}

impl HttpRejection {
    fn bad_request(message: &'static str) -> Self {
        Self {
            status: 400,
            reason: "Bad Request",
            message,
        }
    }
    fn unauthorized(message: &'static str) -> Self {
        Self {
            status: 401,
            reason: "Unauthorized",
            message,
        }
    }
    fn forbidden(message: &'static str) -> Self {
        Self {
            status: 403,
            reason: "Forbidden",
            message,
        }
    }
    fn bad_gateway(message: &'static str) -> Self {
        Self {
            status: 502,
            reason: "Bad Gateway",
            message,
        }
    }
}

enum Action {
    Http {
        method: String,
        upstream_target: String,
        body: &'static [u8],
        dynamic_body: Option<Vec<u8>>,
        scrub_config: bool,
    },
    WebSocket {
        upstream_target: String,
        ws_key: String,
    },
}

fn handle_connection(
    mut client: TcpStream,
    stop: &AtomicBool,
    client_secret: &str,
    upstream_addr: SocketAddr,
    upstream_secret: &str,
) {
    let _ = client.set_nodelay(true);
    let _ = client.set_read_timeout(Some(HEADER_TIMEOUT));
    let _ = client.set_write_timeout(Some(HEADER_TIMEOUT));

    let action = match parse_and_authorize(&mut client, client_secret) {
        Ok(action) => action,
        Err(rejection) => {
            let _ = write_simple_response(
                &mut client,
                rejection.status,
                rejection.reason,
                rejection.message.as_bytes(),
            );
            return;
        }
    };

    match action {
        Action::Http {
            method,
            upstream_target,
            body,
            dynamic_body,
            scrub_config,
        } => {
            let payload = dynamic_body.as_deref().unwrap_or(body);
            if let Err(rejection) = forward_http(
                &mut client,
                upstream_addr,
                upstream_secret,
                &method,
                &upstream_target,
                payload,
                scrub_config,
            ) {
                let _ = write_simple_response(
                    &mut client,
                    rejection.status,
                    rejection.reason,
                    rejection.message.as_bytes(),
                );
            }
        }
        Action::WebSocket {
            upstream_target,
            ws_key,
        } => {
            if let Err(rejection) = forward_websocket(
                client,
                stop,
                upstream_addr,
                upstream_secret,
                &upstream_target,
                &ws_key,
            ) {
                // Only reached when upstream fails before the socket was handed to relay;
                // errors after moving `client` write directly inside `forward_websocket`.
                let _ = rejection;
            }
        }
    }
}

fn parse_and_authorize(
    client: &mut TcpStream,
    client_secret: &str,
) -> Result<Action, HttpRejection> {
    let (header_bytes, leftover) = read_http_head(client)?;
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
            let body = read_exact_body(client, &leftover, cl)?;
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
            let body = read_exact_body(client, &leftover, cl)?;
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
            let upstream_target = match raw_query {
                Some(q) => format!("{raw_path}?{q}"),
                None => raw_path.to_string(),
            };
            Ok(Action::Http {
                method: "GET".into(),
                upstream_target,
                body: b"",
                dynamic_body: None,
                scrub_config: false,
            })
        }
        ("GET", ["dns", "query"]) => {
            let upstream_target = match raw_query {
                Some(q) => format!("{raw_path}?{q}"),
                None => raw_path.to_string(),
            };
            Ok(Action::Http {
                method: "GET".into(),
                upstream_target,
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

fn read_http_head(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), HttpRejection> {
    let deadline = Instant::now() + HEADER_TIMEOUT;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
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
        let _ = stream.set_read_timeout(Some(remaining));
        let max_read = (MAX_HEADER_BYTES - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => return Err(HttpRejection::bad_request("unexpected EOF in headers")),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(HttpRejection::bad_request("header read failed")),
        }
    }
}

fn read_exact_body(
    stream: &mut TcpStream,
    leftover: &[u8],
    len: usize,
) -> Result<Vec<u8>, HttpRejection> {
    if leftover.len() > len {
        return Err(HttpRejection::bad_request(
            "unexpected pipelined request data",
        ));
    }
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(leftover);
    if body.len() < len {
        let mut tail = vec![0u8; len - body.len()];
        stream
            .read_exact(&mut tail)
            .map_err(|_| HttpRejection::bad_request("incomplete request body"))?;
        body.extend_from_slice(&tail);
    }
    Ok(body)
}

fn find_double_crlf(bytes: &[u8]) -> Option<usize> {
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

fn is_allowed_loopback_host(host: &str) -> bool {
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

fn forward_http(
    client: &mut TcpStream,
    upstream_addr: SocketAddr,
    upstream_secret: &str,
    method: &str,
    target: &str,
    body: &[u8],
    scrub_config: bool,
) -> Result<(), HttpRejection> {
    let mut upstream = TcpStream::connect_timeout(&upstream_addr, UPSTREAM_CONNECT_TIMEOUT)
        .map_err(|_| HttpRejection::bad_gateway("upstream controller unreachable"))?;
    let _ = upstream.set_nodelay(true);
    let _ = upstream.set_read_timeout(Some(UPSTREAM_HTTP_TIMEOUT));
    let _ = upstream.set_write_timeout(Some(HEADER_TIMEOUT));

    let mut req = format!(
        "{method} {target} HTTP/1.1\r\nHost: {upstream_addr}\r\nAuthorization: Bearer {upstream_secret}\r\nConnection: close\r\n"
    );
    if !body.is_empty() {
        use std::fmt::Write as _;
        let _ = write!(
            req,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    req.push_str("\r\n");

    upstream
        .write_all(req.as_bytes())
        .and_then(|()| {
            if body.is_empty() {
                Ok(())
            } else {
                upstream.write_all(body)
            }
        })
        .and_then(|()| upstream.flush())
        .map_err(|_| HttpRejection::bad_gateway("failed to write request to upstream"))?;

    if scrub_config {
        return relay_scrubbed_configs(client, &mut upstream);
    }

    let _ = client.set_write_timeout(Some(UPSTREAM_HTTP_TIMEOUT));
    let mut total = 0usize;
    let mut buf = [0u8; 8192];
    loop {
        match upstream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n);
                if total > MAX_RESPONSE_BYTES {
                    return Err(HttpRejection::bad_gateway("upstream response too large"));
                }
                if client.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return if total == 0 {
                    Err(HttpRejection::bad_gateway("upstream response read failed"))
                } else {
                    Ok(())
                };
            }
        }
    }
    let _ = client.flush();
    Ok(())
}

fn relay_scrubbed_configs(
    client: &mut TcpStream,
    upstream: &mut TcpStream,
) -> Result<(), HttpRejection> {
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    let head_end;
    loop {
        if let Some(pos) = find_double_crlf(&raw) {
            head_end = pos;
            break;
        }
        if raw.len() >= MAX_HEADER_BYTES {
            return Err(HttpRejection::bad_gateway("upstream headers too large"));
        }
        match upstream.read(&mut buf) {
            Ok(0) => return Err(HttpRejection::bad_gateway("incomplete upstream headers")),
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(HttpRejection::bad_gateway("upstream header read failed")),
        }
    }

    let head = std::str::from_utf8(&raw[..head_end])
        .map_err(|_| HttpRejection::bad_gateway("invalid upstream header encoding"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| HttpRejection::bad_gateway("missing upstream status"))?;
    let status_code = status_line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| HttpRejection::bad_gateway("invalid upstream status code"))?;
    if !(200..300).contains(&status_code) {
        let _ = write_simple_response(client, status_code, "Upstream Error", b"");
        return Ok(());
    }

    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            let val = value.trim();
            if lower == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if lower == "content-length" {
                content_length = val.parse::<usize>().ok();
            }
        }
    }

    let initial_body = &raw[head_end + 4..];
    let body = if chunked {
        read_chunked_body(upstream, initial_body)?
    } else if let Some(len) = content_length {
        if len > MAX_RESPONSE_BYTES {
            return Err(HttpRejection::bad_gateway("upstream /configs too large"));
        }
        read_exact_body_from_upstream(upstream, initial_body, len)?
    } else {
        read_eof_body(upstream, initial_body)?
    };

    let mut parsed: Value = serde_json::from_slice(&body)
        .map_err(|_| HttpRejection::bad_gateway("upstream /configs is not valid JSON"))?;
    let obj = parsed
        .as_object_mut()
        .ok_or_else(|| HttpRejection::bad_gateway("upstream /configs is not a JSON object"))?;
    for sensitive in [
        "secret",
        "external-controller",
        "external-controller-unix",
        "external-controller-pipe",
        "external-controller-tls",
    ] {
        obj.remove(sensitive);
    }
    let clean = serde_json::to_vec(&parsed)
        .map_err(|_| HttpRejection::bad_gateway("failed to encode scrubbed /configs"))?;
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        clean.len()
    );
    let _ = client.write_all(header.as_bytes());
    let _ = client.write_all(&clean);
    let _ = client.flush();
    Ok(())
}

fn read_exact_body_from_upstream(
    upstream: &mut TcpStream,
    initial: &[u8],
    len: usize,
) -> Result<Vec<u8>, HttpRejection> {
    if initial.len() > len {
        return Ok(initial[..len].to_vec());
    }
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(initial);
    if body.len() < len {
        let mut tail = vec![0u8; len - body.len()];
        upstream
            .read_exact(&mut tail)
            .map_err(|_| HttpRejection::bad_gateway("incomplete upstream body"))?;
        body.extend_from_slice(&tail);
    }
    Ok(body)
}

fn read_eof_body(upstream: &mut TcpStream, initial: &[u8]) -> Result<Vec<u8>, HttpRejection> {
    let mut body = initial.to_vec();
    let mut buf = [0u8; 4096];
    loop {
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(HttpRejection::bad_gateway("upstream response too large"));
        }
        match upstream.read(&mut buf) {
            Ok(0) => return Ok(body),
            Ok(n) => body.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(HttpRejection::bad_gateway("upstream read failed")),
        }
    }
}

fn read_chunked_body(upstream: &mut TcpStream, initial: &[u8]) -> Result<Vec<u8>, HttpRejection> {
    let mut raw = initial.to_vec();
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut buf = [0u8; 4096];

    loop {
        let line_end = loop {
            if let Some(rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + rel;
            }
            if raw.len() - pos > MAX_HEADER_BYTES {
                return Err(HttpRejection::bad_gateway("chunk header too large"));
            }
            match upstream.read(&mut buf) {
                Ok(0) => return Err(HttpRejection::bad_gateway("truncated chunked response")),
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(HttpRejection::bad_gateway("chunk read failed")),
            }
        };
        let size_line = std::str::from_utf8(&raw[pos..line_end])
            .map_err(|_| HttpRejection::bad_gateway("invalid chunk size encoding"))?;
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex, 16)
            .map_err(|_| HttpRejection::bad_gateway("invalid chunk hex length"))?;
        pos = line_end + 2;
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > MAX_RESPONSE_BYTES {
            return Err(HttpRejection::bad_gateway("chunked response too large"));
        }
        let needed = pos + chunk_len + 2;
        while raw.len() < needed {
            match upstream.read(&mut buf) {
                Ok(0) => return Err(HttpRejection::bad_gateway("truncated chunk payload")),
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(HttpRejection::bad_gateway("chunk payload read failed")),
            }
        }
        if &raw[pos + chunk_len..pos + chunk_len + 2] != b"\r\n" {
            return Err(HttpRejection::bad_gateway("malformed chunk terminator"));
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos = needed;
    }
}

fn forward_websocket(
    mut client: TcpStream,
    stop: &AtomicBool,
    upstream_addr: SocketAddr,
    upstream_secret: &str,
    target: &str,
    ws_key: &str,
) -> Result<(), HttpRejection> {
    let mut upstream = match TcpStream::connect_timeout(&upstream_addr, UPSTREAM_CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(_) => {
            let _ = write_simple_response(
                &mut client,
                502,
                "Bad Gateway",
                b"upstream websocket unreachable",
            );
            return Err(HttpRejection::bad_gateway("upstream websocket unreachable"));
        }
    };
    let _ = upstream.set_nodelay(true);
    let _ = upstream.set_read_timeout(Some(HEADER_TIMEOUT));
    let _ = upstream.set_write_timeout(Some(HEADER_TIMEOUT));

    let upgrade_req = format!(
        "GET {target} HTTP/1.1\r\nHost: {upstream_addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nAuthorization: Bearer {upstream_secret}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {ws_key}\r\n\r\n"
    );
    if upstream
        .write_all(upgrade_req.as_bytes())
        .and_then(|()| upstream.flush())
        .is_err()
    {
        let _ = write_simple_response(&mut client, 502, "Bad Gateway", b"upstream write failed");
        return Err(HttpRejection::bad_gateway("upstream write failed"));
    }

    let (resp_head, trailing) = match read_http_head(&mut upstream) {
        Ok(res) => res,
        Err(_) => {
            let _ = write_simple_response(
                &mut client,
                502,
                "Bad Gateway",
                b"upstream handshake failed",
            );
            return Err(HttpRejection::bad_gateway("upstream handshake failed"));
        }
    };
    let status_line = resp_head
        .split(|&b| b == b'\r')
        .next()
        .and_then(|line| std::str::from_utf8(line).ok())
        .unwrap_or("");
    if !status_line.starts_with("HTTP/1.1 101") && !status_line.starts_with("HTTP/1.0 101") {
        let _ = write_simple_response(
            &mut client,
            502,
            "Bad Gateway",
            b"upstream rejected websocket upgrade",
        );
        return Err(HttpRejection::bad_gateway(
            "upstream rejected websocket upgrade",
        ));
    }

    if client
        .write_all(&resp_head)
        .and_then(|()| client.write_all(b"\r\n\r\n"))
        .and_then(|()| {
            if trailing.is_empty() {
                Ok(())
            } else {
                client.write_all(&trailing)
            }
        })
        .and_then(|()| client.flush())
        .is_err()
    {
        return Ok(());
    }

    let _ = client.set_read_timeout(Some(WS_POLL_TIMEOUT));
    let _ = client.set_write_timeout(Some(HEADER_TIMEOUT));
    let _ = upstream.set_read_timeout(Some(WS_POLL_TIMEOUT));
    let _ = upstream.set_write_timeout(Some(HEADER_TIMEOUT));

    let Ok(mut client_write) = client.try_clone() else {
        return Ok(());
    };
    let Ok(mut upstream_read) = upstream.try_clone() else {
        return Ok(());
    };

    let done = Arc::new(AtomicBool::new(false));
    let done_u2c = done.clone();
    let mut c2u_client = client;
    let mut c2u_upstream = upstream;
    let done_c2u = done;

    // `ControllerProxy` only holds `stop` as an atomic pointer in worker threads via Arc?
    // Wait: copy stop pointer? Wait — stop here is &AtomicBool, so relay on scoped thread!
    thread::scope(|scope| {
        scope.spawn(move || {
            relay_half(&mut upstream_read, &mut client_write, stop, &done_u2c);
            done_u2c.store(true, Ordering::Release);
            let _ = client_write.shutdown(Shutdown::Both);
            let _ = upstream_read.shutdown(Shutdown::Both);
        });
        relay_half(&mut c2u_client, &mut c2u_upstream, stop, &done_c2u);
        done_c2u.store(true, Ordering::Release);
        let _ = c2u_client.shutdown(Shutdown::Both);
        let _ = c2u_upstream.shutdown(Shutdown::Both);
    });

    Ok(())
}

fn relay_half(
    reader: &mut TcpStream,
    writer: &mut TcpStream,
    stop: &AtomicBool,
    done: &AtomicBool,
) {
    let mut buf = [0u8; 8192];
    while !stop.load(Ordering::Acquire) && !done.load(Ordering::Acquire) {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if writer.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
}

fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT_SECRET: &str = "client-secret-0123456789abcdef";
    const INTERNAL_SECRET: &str = "internal-secret-fedcba9876543210";

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RecordedReq {
        method: String,
        target: String,
        auth: Option<String>,
        body: Vec<u8>,
    }

    fn spawn_mock_upstream(
        handler: impl Fn(RecordedReq, TcpStream) + Send + Sync + 'static,
    ) -> (SocketAddr, Arc<AtomicBool>, JoinHandle<Vec<RecordedReq>>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_loop = stop.clone();
        let handler = Arc::new(handler);

        let handle = thread::spawn(move || {
            let mut recorded = Vec::new();
            while !stop_loop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let (head, leftover) = read_http_head(&mut stream).unwrap();
                        let text = String::from_utf8(head).unwrap();
                        let mut lines = text.split("\r\n");
                        let req_line = lines.next().unwrap();
                        let mut parts = req_line.split(' ');
                        let method = parts.next().unwrap().to_string();
                        let target = parts.next().unwrap().to_string();
                        let mut auth = None;
                        let mut cl = 0usize;
                        for line in lines {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("authorization") {
                                    auth = Some(v.trim().to_string());
                                } else if k.eq_ignore_ascii_case("content-length") {
                                    cl = v.trim().parse().unwrap();
                                }
                            }
                        }
                        let body = if cl > 0 {
                            read_exact_body(&mut stream, &leftover, cl).unwrap()
                        } else {
                            Vec::new()
                        };
                        let rec = RecordedReq {
                            method,
                            target,
                            auth,
                            body,
                        };
                        recorded.push(rec.clone());
                        handler(rec, stream);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            recorded
        });
        (addr, stop, handle)
    }

    fn send_raw_http(addr: SocketAddr, req: &[u8]) -> (u16, String, Vec<u8>) {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(req).unwrap();
        s.flush().unwrap();
        let mut resp = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => resp.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        let pos = find_double_crlf(&resp).expect("valid HTTP response");
        let head = String::from_utf8_lossy(&resp[..pos]).into_owned();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split(' ')
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let body = resp[pos + 4..].to_vec();
        (status, head, body)
    }

    #[test]
    fn generates_distinct_high_entropy_ascii_secrets() {
        let a = generate_secret().unwrap();
        let b = generate_secret().unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(b.len(), 64);
        assert_ne!(a, b);
        assert!(crate::policy::validate_secret(&a).is_ok());
        assert!(crate::policy::validate_secret(&b).is_ok());
    }

    #[test]
    fn enforces_auth_and_blocks_dangerous_config_and_traversal_routes() {
        let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|_req, mut stream| {
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
        });
        let listen_addr = allocate_internal_addr(&[upstream_addr.port()]).unwrap();
        let mut proxy = ControllerProxy::start(
            listen_addr,
            CLIENT_SECRET.into(),
            upstream_addr,
            INTERNAL_SECRET.into(),
        )
        .unwrap();

        // Missing / wrong auth -> 401 before touching upstream
        let (st, _, _) = send_raw_http(
            listen_addr,
            b"GET /version HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert_eq!(st, 401);
        let (st, _, _) = send_raw_http(
            listen_addr,
            b"GET /version HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer wrong\r\n\r\n",
        );
        assert_eq!(st, 401);

        // Dangerous endpoints -> 403
        for (method, target, body) in [
            ("PUT", "/configs?force=true", r#"{"payload":"bad"}"#),
            ("PUT", "/configs", "{}"),
            ("POST", "/configs", "{}"),
            ("PATCH", "/configs", r#"{"allow-lan":true}"#),
            ("PATCH", "/configs", r#"{"tun":{"enable":false}}"#),
            ("PATCH", "/configs", r#"{"mode":"rule","allow-lan":true}"#),
            ("POST", "/upgrade", ""),
            ("PUT", "/providers/rules/x", ""),
            ("DELETE", "/connections", ""),
            ("PUT", "/proxies/..%2Fconfigs", r#"{"name":"x"}"#),
            ("GET", "/proxies/../configs", ""),
            ("GET", "/traffic", ""),
            ("GET", "/logs", ""),
        ] {
            let req = if body.is_empty() && matches!(method, "GET" | "DELETE") {
                format!(
                    "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
                )
            } else {
                format!(
                    "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            };
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert_eq!(st, 403, "expected 403 for {req}");
        }

        // Request smuggling / framing anomalies -> 400
        let (st, _, _) = send_raw_http(
            listen_addr,
            format!(
                "PATCH /configs HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
            )
            .as_bytes(),
        );
        assert_eq!(st, 400);
        let (st, _, _) = send_raw_http(
            listen_addr,
            format!(
                "GET /version HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n"
            )
            .as_bytes(),
        );
        assert_eq!(st, 400);

        proxy.stop();
        stop_up.store(true, Ordering::Release);
        let recorded = up_handle.join().unwrap();
        assert!(
            recorded.is_empty(),
            "upstream must never receive rejected requests: {recorded:?}"
        );
    }

    #[test]
    fn rewrites_auth_scrubs_configs_and_allows_allowlisted_http_routes() {
        let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|req, mut stream| {
            let auth_header = format!("Bearer {INTERNAL_SECRET}");
            assert_eq!(req.auth.as_deref(), Some(auth_header.as_str()));
            if req.method == "GET" && req.target == "/configs" {
                let json = r#"{"mode":"rule","secret":"internal-secret-fedcba9876543210","external-controller":"127.0.0.1:44444","external-controller-pipe":"p","tun":{"enable":true,"device":"Crossbow"}}"#;
                // Exercise chunked upstream response scrubbing too.
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                    json.len(),
                    json
                );
                stream.write_all(resp.as_bytes()).unwrap();
            } else if req.method == "PATCH" && req.target == "/configs" {
                assert_eq!(req.body, br#"{"mode":"global"}"#);
                stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .unwrap();
            } else if req.method == "GET" && req.target == "/version" {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"version\":\"1.19\"}")
                    .unwrap();
            } else {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .unwrap();
            }
        });
        let listen_addr = allocate_internal_addr(&[upstream_addr.port()]).unwrap();
        let mut proxy = ControllerProxy::start(
            listen_addr,
            CLIENT_SECRET.into(),
            upstream_addr,
            INTERNAL_SECRET.into(),
        )
        .unwrap();

        let (st, head, body) = send_raw_http(
            listen_addr,
            format!(
                "GET /configs HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
            )
            .as_bytes(),
        );
        assert_eq!(
            st,
            200,
            "unexpected upstream response: {head}\n{}",
            String::from_utf8_lossy(&body)
        );
        let text = String::from_utf8(body).unwrap();
        assert!(!text.contains(INTERNAL_SECRET));
        assert!(!text.contains("external-controller"));
        let val: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(val["tun"]["device"], "Crossbow");

        for req in [
            format!("GET /version HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("PATCH /configs HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nContent-Length: 17\r\n\r\n{{\"mode\":\"global\"}}"),
            format!("GET /proxies HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /proxies/%E8%8A%82%E7%82%B9 HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("PUT /proxies/%E8%8A%82%E7%82%B9 HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nContent-Length: 13\r\n\r\n{{\"name\":\"jp\"}}"),
            format!("DELETE /proxies/%E8%8A%82%E7%82%B9 HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /proxies/jp/delay?url=https%3A%2F%2Fexample.com&timeout=5000 HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /group/%E8%8A%82%E7%82%B9/delay?url=http%3A%2F%2Fcp.cloudflare.com&timeout=5000 HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /rules HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /dns/query?name=example.com&type=A HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /connections HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("DELETE /connections/conn-123_abc HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
        ] {
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert!(st == 200 || st == 204, "unexpected status {st} for {req}");
        }

        proxy.stop();
        stop_up.store(true, Ordering::Release);
        let recorded = up_handle.join().unwrap();
        assert_eq!(recorded.len(), 13);
    }

    #[test]
    fn relays_websocket_streams_strips_client_token_and_stops_cleanly() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let upstream_addr = listener.local_addr().unwrap();
        let stop_up = Arc::new(AtomicBool::new(false));
        let stop_flag = stop_up.clone();

        let up_handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (head, _) = read_http_head(&mut stream).unwrap();
            let text = String::from_utf8(head).unwrap();
            assert!(
                text.starts_with("GET /logs?level=info HTTP/1.1\r\n"),
                "{text}"
            );
            assert!(!text.contains(CLIENT_SECRET));
            assert!(text.contains(&format!("Authorization: Bearer {INTERNAL_SECRET}\r\n")));
            // Send 101 plus an immediate trailing payload in the same write!
            stream
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\nHELLO_WS",
                )
                .unwrap();
            stream.flush().unwrap();
            let mut echo = [0u8; 8];
            stream.read_exact(&mut echo).unwrap();
            assert_eq!(&echo, b"CLIENT>>");
            while !stop_flag.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(10));
            }
        });

        let listen_addr = allocate_internal_addr(&[upstream_addr.port()]).unwrap();
        let mut proxy = ControllerProxy::start(
            listen_addr,
            CLIENT_SECRET.into(),
            upstream_addr,
            INTERNAL_SECRET.into(),
        )
        .unwrap();

        // Wrong token WS upgrade -> 401
        let (st, _, _) = send_raw_http(
            listen_addr,
            format!("GET /logs?level=info&token=wrong HTTP/1.1\r\nHost: {listen_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes(),
        );
        assert_eq!(st, 401);

        // Disallowed WS query param -> 403
        let (st, _, _) = send_raw_http(
            listen_addr,
            format!("GET /traffic?evil=1&token={CLIENT_SECRET} HTTP/1.1\r\nHost: {listen_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes(),
        );
        assert_eq!(st, 403);

        // Valid WS upgrade -> 101 + trailing bytes + bidirectional relay
        let mut ws = TcpStream::connect(listen_addr).unwrap();
        ws.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        ws.write_all(
            format!(
                "GET /logs?level=info&token={CLIENT_SECRET} HTTP/1.1\r\nHost: {listen_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let (head, trailing) = read_http_head(&mut ws).unwrap();
        assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101"));
        let mut recv = trailing;
        while recv.len() < 8 {
            let mut b = [0u8; 8];
            let n = ws.read(&mut b).unwrap();
            recv.extend_from_slice(&b[..n]);
        }
        assert_eq!(&recv[..8], b"HELLO_WS");
        ws.write_all(b"CLIENT>>").unwrap();
        ws.flush().unwrap();

        stop_up.store(true, Ordering::Release);
        up_handle.join().unwrap();
        proxy.stop();
    }

    #[test]
    fn validates_loopback_host_allowlist_rules() {
        for allowed in [
            "127.0.0.1",
            "127.0.0.1:9090",
            "127.0.0.1:1",
            "127.0.0.1:65535",
            "localhost",
            "LOCALHOST",
            "LocalHost:9090",
            "[::1]",
            "[::1]:9090",
        ] {
            assert!(
                is_allowed_loopback_host(allowed),
                "expected allowed Host: {allowed:?}"
            );
        }

        for rejected in [
            "",
            "x",
            "evil.com",
            "evil.com:9090",
            "127.0.0.1.evil.com",
            "localhost.evil.com",
            "127.0.0.1@evil.com",
            "127.0.0.2",
            "0.0.0.0",
            "::1",
            "localhost.",
            "[::ffff:127.0.0.1]",
            "127.0.0.1:",
            "[::1]:",
            "localhost:0",
            "localhost:080",
            "localhost:65536",
            "localhost:abc",
            "127.0.0.1:9090:9090",
            "[::1]extra",
            "127.0.0.1 :9090",
        ] {
            assert!(
                !is_allowed_loopback_host(rejected),
                "expected rejected Host: {rejected:?}"
            );
        }
    }

    #[test]
    fn rejects_forged_missing_duplicate_host_and_origin_headers() {
        let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|_req, mut stream| {
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
        });
        let listen_addr = allocate_internal_addr(&[upstream_addr.port()]).unwrap();
        let port = listen_addr.port();
        let mut proxy = ControllerProxy::start(
            listen_addr,
            CLIENT_SECRET.into(),
            upstream_addr,
            INTERNAL_SECRET.into(),
        )
        .unwrap();

        // Missing Host (HTTP/1.1 and HTTP/1.0), empty Host, duplicate Host -> 400
        for req in [
            format!("GET /version HTTP/1.1\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /version HTTP/1.0\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /version HTTP/1.1\r\nHost: \r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
            format!("GET /version HTTP/1.1\r\nHost: 127.0.0.1\r\nHost: localhost\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"),
        ] {
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert_eq!(st, 400, "expected 400 for {req:?}");
        }

        // Forged Host on HTTP and WS -> 403
        for host in [
            "evil.com",
            "evil.com:9090",
            "127.0.0.1.evil.com",
            "localhost.evil.com",
            "127.0.0.2",
            "::1",
        ] {
            let http_req = format!(
                "GET /version HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, http_req.as_bytes());
            assert_eq!(st, 403, "expected 403 for forged HTTP Host {host:?}");

            let ws_req = format!(
                "GET /traffic?token={CLIENT_SECRET} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, ws_req.as_bytes());
            assert_eq!(st, 403, "expected 403 for forged WS Host {host:?}");
        }

        // Any Origin header on HTTP and WS -> 403
        for (header_name, origin) in [
            ("Origin", "https://evil.com"),
            ("Origin", "http://127.0.0.1:9090"),
            ("Origin", "null"),
            ("Origin", ""),
            ("oRiGiN", "https://evil.com"),
        ] {
            let http_req = format!(
                "GET /version HTTP/1.1\r\nHost: {listen_addr}\r\n{header_name}: {origin}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, http_req.as_bytes());
            assert_eq!(st, 403, "expected 403 for HTTP {header_name}: {origin:?}");

            let ws_req = format!(
                "GET /traffic?token={CLIENT_SECRET} HTTP/1.1\r\nHost: {listen_addr}\r\n{header_name}: {origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, ws_req.as_bytes());
            assert_eq!(st, 403, "expected 403 for WS {header_name}: {origin:?}");
        }

        // Valid loopback Hosts without Origin -> 200
        let valid_hosts = [
            "127.0.0.1".to_string(),
            format!("127.0.0.1:{port}"),
            "localhost".to_string(),
            format!("LOCALHOST:{port}"),
            "[::1]".to_string(),
            format!("[::1]:{port}"),
        ];
        for host in &valid_hosts {
            let req = format!(
                "GET /version HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert_eq!(st, 200, "expected 200 for valid Host {host:?}");
        }

        proxy.stop();
        stop_up.store(true, Ordering::Release);
        let recorded = up_handle.join().unwrap();
        assert_eq!(
            recorded.len(),
            valid_hosts.len(),
            "upstream must receive only the valid loopback requests: {recorded:?}"
        );
    }

    #[test]
    fn enforces_ws_only_query_token_and_rejects_duplicate_or_mismatched_tokens() {
        let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|req, mut stream| {
            let auth_header = format!("Bearer {INTERNAL_SECRET}");
            assert_eq!(req.auth.as_deref(), Some(auth_header.as_str()));
            assert!(!req.target.contains(CLIENT_SECRET));
            let _ = stream.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            );
            let _ = stream.flush();
        });
        let listen_addr = allocate_internal_addr(&[upstream_addr.port()]).unwrap();
        let mut proxy = ControllerProxy::start(
            listen_addr,
            CLIENT_SECRET.into(),
            upstream_addr,
            INTERNAL_SECRET.into(),
        )
        .unwrap();

        // Non-WS HTTP with query token and no Authorization -> 401
        for target in [
            format!("/version?token={CLIENT_SECRET}"),
            format!("/proxies/jp/delay?url=https%3A%2F%2Fexample.com&token={CLIENT_SECRET}"),
        ] {
            let req = format!("GET {target} HTTP/1.1\r\nHost: {listen_addr}\r\n\r\n");
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert_eq!(st, 401, "expected 401 for {target}");
        }

        // Non-WS HTTP with valid Authorization AND query token (including uppercase key) -> 403
        for target in [
            format!("/version?token={CLIENT_SECRET}"),
            format!("/proxies/jp/delay?url=https%3A%2F%2Fexample.com&token={CLIENT_SECRET}"),
            format!("/dns/query?name=example.com&token={CLIENT_SECRET}"),
            format!("/dns/query?name=example.com&TOKEN={CLIENT_SECRET}"),
        ] {
            let req = format!(
                "GET {target} HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert_eq!(st, 403, "expected 403 for {target}");
        }

        // WS duplicate ?token= -> 401
        for target in [
            format!("/traffic?token={CLIENT_SECRET}&token={CLIENT_SECRET}"),
            format!("/traffic?token={CLIENT_SECRET}&token=wrong"),
        ] {
            let req = format!(
                "GET {target} HTTP/1.1\r\nHost: {listen_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert_eq!(st, 401, "expected 401 for {target}");
        }

        // WS duplicate Authorization header -> 400
        let dup_auth_ws = format!(
            "GET /traffic HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        let (st, _, _) = send_raw_http(listen_addr, dup_auth_ws.as_bytes());
        assert_eq!(st, 400);

        // WS mismatched Header + Query tokens -> 401
        for (hdr, q) in [(CLIENT_SECRET, "wrong"), ("wrong", CLIENT_SECRET)] {
            let req = format!(
                "GET /traffic?token={q} HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {hdr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            );
            let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
            assert_eq!(st, 401, "expected 401 for mismatched WS tokens");
        }

        // WS matching Header + Query token -> 101 (client secret stripped)
        let matching_ws = format!(
            "GET /traffic?token={CLIENT_SECRET} HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        let (st, _, _) = send_raw_http(listen_addr, matching_ws.as_bytes());
        assert_eq!(st, 101);

        // WS Header-only token -> 101
        let header_only_ws = format!(
            "GET /traffic HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        let (st, _, _) = send_raw_http(listen_addr, header_only_ws.as_bytes());
        assert_eq!(st, 101);

        proxy.stop();
        stop_up.store(true, Ordering::Release);
        let recorded = up_handle.join().unwrap();
        assert_eq!(
            recorded.len(),
            2,
            "upstream must receive only the two valid WS upgrades: {recorded:?}"
        );
        for req in &recorded {
            assert_eq!(req.target, "/traffic");
        }
    }
}
