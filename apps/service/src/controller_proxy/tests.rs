use super::*;
use serde_json::Value;
use std::io::{Read, Write};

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
fn rejects_non_loopback_low_port_self_loop_and_invalid_secrets() {
    let ok_listen: SocketAddr = "127.0.0.1:19090".parse().unwrap();
    let ok_upstream: SocketAddr = "127.0.0.1:19091".parse().unwrap();
    let cases = [
        (
            "0.0.0.0:19090".parse().unwrap(),
            ok_upstream,
            CLIENT_SECRET,
            INTERNAL_SECRET,
        ),
        (
            ok_listen,
            "192.0.2.1:19091".parse().unwrap(),
            CLIENT_SECRET,
            INTERNAL_SECRET,
        ),
        (
            "127.0.0.1:80".parse().unwrap(),
            ok_upstream,
            CLIENT_SECRET,
            INTERNAL_SECRET,
        ),
        (
            ok_listen,
            "127.0.0.1:80".parse().unwrap(),
            CLIENT_SECRET,
            INTERNAL_SECRET,
        ),
        (ok_listen, ok_listen, CLIENT_SECRET, INTERNAL_SECRET),
        (ok_listen, ok_upstream, "", INTERNAL_SECRET),
        (ok_listen, ok_upstream, "short", INTERNAL_SECRET),
        (
            ok_listen,
            ok_upstream,
            "has space 1234567890",
            INTERNAL_SECRET,
        ),
        (ok_listen, ok_upstream, CLIENT_SECRET, ""),
        (ok_listen, ok_upstream, CLIENT_SECRET, "short"),
        (
            ok_listen,
            ok_upstream,
            CLIENT_SECRET,
            "has space 1234567890",
        ),
        (ok_listen, ok_upstream, CLIENT_SECRET, CLIENT_SECRET),
    ];
    for (listen, upstream, client_secret, upstream_secret) in cases {
        assert!(
            ControllerProxy::start(
                listen,
                client_secret.into(),
                upstream,
                upstream_secret.into()
            )
            .is_err(),
            "expected error for listen={listen} upstream={upstream} client_len={} upstream_len={}",
            client_secret.len(),
            upstream_secret.len()
        );
    }
}

#[test]
fn enforces_auth_and_blocks_dangerous_config_and_traversal_routes() {
    let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|_req, mut stream| {
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    });
    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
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
    let (st, _, _) = send_raw_http(
        listen_addr,
        b"GET /version HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer \r\n\r\n",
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
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        }
    });
    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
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

    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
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
    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let port = listen_addr.port();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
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
    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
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

#[test]
fn reserve_internal_port_holds_port_until_dropped_and_avoids_excluded_ports() {
    let excluded = [7897u16, 9090u16];
    let reserved = reserve_internal_port(&excluded).unwrap();
    let addr = reserved.addr();
    assert!(addr.port() >= 1024, "port must be >= 1024, got {addr}");
    assert!(!excluded.contains(&addr.port()));
    assert!(
        TcpListener::bind(addr).is_err(),
        "reserved port must stay occupied until dropped"
    );
    drop(reserved);
    assert!(
        TcpListener::bind(addr).is_ok(),
        "reserved port must be released on drop"
    );
}

#[test]
fn start_fails_when_listen_port_is_occupied_and_start_with_listener_transfers_without_release() {
    let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|_req, mut stream| {
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"version\":\"1.19\"}",
        );
    });
    let blocker = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let blocked_addr = blocker.local_addr().unwrap();
    let err = match ControllerProxy::start(
        blocked_addr,
        CLIENT_SECRET.into(),
        upstream_addr,
        INTERNAL_SECRET.into(),
    ) {
        Ok(_) => panic!("expected occupied listen port to fail"),
        Err(err) => err,
    };
    assert!(
        err.contains("controller port") && err.contains("unavailable"),
        "unexpected error: {err}"
    );
    drop(blocker);

    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
        CLIENT_SECRET.into(),
        upstream_addr,
        INTERNAL_SECRET.into(),
    )
    .unwrap();
    let (st, _, _) = send_raw_http(
        listen_addr,
        format!(
            "GET /version HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st, 200);
    proxy.stop();
    stop_up.store(true, Ordering::Release);
    let _ = up_handle.join();
}

#[test]
fn accept_recovers_after_simulated_emfile_and_classifies_errors() {
    assert_eq!(
        classify_accept_error(&io::Error::from(io::ErrorKind::Interrupted)),
        AcceptAction::RetryNow
    );
    assert!(matches!(
        classify_accept_error(&io::Error::from(io::ErrorKind::WouldBlock)),
        AcceptAction::Backoff { log: false, .. }
    ));
    assert!(matches!(
        classify_accept_error(&io::Error::from(io::ErrorKind::ConnectionAborted)),
        AcceptAction::Backoff { log: false, .. }
    ));
    #[cfg(target_os = "linux")]
    {
        assert!(matches!(
            classify_accept_error(&io::Error::from_raw_os_error(libc::EMFILE)),
            AcceptAction::Backoff { log: true, .. }
        ));
        assert!(matches!(
            classify_accept_error(&io::Error::from_raw_os_error(libc::ENFILE)),
            AcceptAction::Backoff { log: true, .. }
        ));
        assert_eq!(
            classify_accept_error(&io::Error::from_raw_os_error(libc::EBADF)),
            AcceptAction::Fatal
        );
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        assert!(matches!(
            classify_accept_error(&io::Error::from_raw_os_error(24)),
            AcceptAction::Backoff { log: true, .. }
        ));
        assert!(matches!(
            classify_accept_error(&io::Error::from_raw_os_error(23)),
            AcceptAction::Backoff { log: true, .. }
        ));
        assert_eq!(
            classify_accept_error(&io::Error::from_raw_os_error(9)),
            AcceptAction::Fatal
        );
    }

    let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|_req, mut stream| {
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    });
    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let inject = Arc::new(AtomicUsize::new(2));
    let mut proxy = ControllerProxy::start_with_listener_and_emfile_injection(
        reserved.into_listener(),
        CLIENT_SECRET.into(),
        upstream_addr,
        INTERNAL_SECRET.into(),
        inject.clone(),
    )
    .unwrap();

    let (st, _, _) = send_raw_http(
        listen_addr,
        format!(
            "GET /version HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st, 200);
    assert_eq!(inject.load(Ordering::Acquire), 0);
    proxy.stop();
    stop_up.store(true, Ordering::Release);
    let _ = up_handle.join();
}

#[test]
fn stop_signal_interrupts_a_partial_write_after_backpressure() {
    let stop = AtomicBool::new(false);
    let mut attempts = 0;
    let error = forward::write_poll_with(
        b"controller response",
        &stop,
        Instant::now() + HEADER_TIMEOUT,
        |chunk, timeout| {
            assert!(!timeout.is_zero() && timeout <= POLL_TIMEOUT);
            attempts += 1;
            match attempts {
                1 => {
                    assert_eq!(chunk, b"controller response");
                    Ok(b"controller ".len())
                }
                2 => {
                    assert_eq!(chunk, b"response");
                    Err(io::ErrorKind::TimedOut.into())
                }
                3 => {
                    assert_eq!(chunk, b"response");
                    stop.store(true, Ordering::Release);
                    Err(io::ErrorKind::WouldBlock.into())
                }
                _ => panic!("write attempted after stop"),
            }
        },
    )
    .unwrap_err();
    assert_eq!(attempts, 3);
    assert_eq!(error.to_string(), "service stopping");
}

#[test]
fn large_writes_are_split_into_bounded_chunks() {
    let stop = AtomicBool::new(false);
    let payload: Vec<u8> = (0..32_000).map(|i| (i % 251) as u8).collect();
    let mut written = 0;
    forward::write_poll_with(
        &payload,
        &stop,
        Instant::now() + HEADER_TIMEOUT,
        |chunk, _| {
            assert!(chunk.len() <= 8192);
            assert_eq!(chunk, &payload[written..written + chunk.len()]);
            written += chunk.len();
            Ok(chunk.len())
        },
    )
    .unwrap();
    assert_eq!(written, payload.len());
}

#[test]
fn stop_exits_quickly_and_reaps_active_http_and_ws_connections() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    let (ready, upstream_ready) = std::sync::mpsc::channel();
    let (release, wait_for_release) = std::sync::mpsc::channel::<()>();
    let up_handle = thread::spawn(move || {
        let mut streams = Vec::new();
        for _ in 0..2 {
            let (mut s, _) = listener.accept().unwrap();
            let (head, _) = read_http_head(&mut s).unwrap();
            if String::from_utf8_lossy(&head).starts_with("GET /logs") {
                let _ = s.write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                );
            }
            streams.push(s);
        }
        ready.send(()).unwrap();
        let _ = wait_for_release.recv();
        drop(streams);
    });

    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
        CLIENT_SECRET.into(),
        upstream_addr,
        INTERNAL_SECRET.into(),
    )
    .unwrap();

    let mut http_client = TcpStream::connect(listen_addr).unwrap();
    http_client
        .write_all(
            format!(
                "GET /proxies HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();

    let mut ws_client = TcpStream::connect(listen_addr).unwrap();
    ws_client
        .write_all(
            format!(
                "GET /logs HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();

    upstream_ready.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(proxy.active_connections_count(), 2);

    let stop_start = Instant::now();
    proxy.stop();
    let elapsed = stop_start.elapsed();
    assert!(
        elapsed < Duration::from_millis(1500),
        "stop() took too long: {elapsed:?}"
    );
    assert_eq!(proxy.active_connections_count(), 0);
    drop(release);
    let _ = up_handle.join();
}

#[test]
fn scrubs_multi_chunk_configs_response_and_drains_buffer() {
    let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|_req, mut stream| {
        let payload = br#"{"mode":"rule","secret":"internal-only","external-controller":"127.0.0.1:19999","tun":{"enable":true}}"#;
        let mut resp =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        for (idx, chunk) in payload.chunks(7).enumerate() {
            if idx == 0 {
                resp.extend_from_slice(format!("{:x};ext=1\r\n", chunk.len()).as_bytes());
            } else {
                resp.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            }
            resp.extend_from_slice(chunk);
            resp.extend_from_slice(b"\r\n");
        }
        resp.extend_from_slice(b"0\r\n\r\n");
        let _ = stream.write_all(&resp);
    });
    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
        CLIENT_SECRET.into(),
        upstream_addr,
        INTERNAL_SECRET.into(),
    )
    .unwrap();

    let (st, _, body) = send_raw_http(
        listen_addr,
        format!(
            "GET /configs HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st, 200);
    let val: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["mode"], "rule");
    assert_eq!(val["tun"]["enable"], true);
    assert!(val.get("secret").is_none());
    assert!(val.get("external-controller").is_none());

    proxy.stop();
    stop_up.store(true, Ordering::Release);
    let _ = up_handle.join();
}

#[test]
fn whitelists_delay_and_dns_query_parameters_and_canonicalizes_upstream_target() {
    let (upstream_addr, stop_up, up_handle) = spawn_mock_upstream(|_req, mut stream| {
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    });
    let reserved = reserve_internal_port(&[upstream_addr.port()]).unwrap();
    let listen_addr = reserved.addr();
    let mut proxy = ControllerProxy::start_with_listener(
        reserved.into_listener(),
        CLIENT_SECRET.into(),
        upstream_addr,
        INTERNAL_SECRET.into(),
    )
    .unwrap();

    let long_name = format!("{}.example.com", "a".repeat(250));
    let bad_targets = [
        "/proxies/jp/delay?url=http://127.0.0.1".to_string(),
        "/proxies/jp/delay?url=http%3A%2F%2F127.0.0.1&timeout=5000".to_string(),
        "/group/g/delay?url=http%3A%2F%2F169.254.169.254%2Flatest&timeout=5000".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2F%5B64%3Aff9b%3A%3A127.0.0.1%5D&timeout=5000".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fuser%3Apass%40example.com&timeout=5000".to_string(),
        "/proxies/jp/delay?url=file%3A%2F%2F%2Fetc%2Fpasswd&timeout=5000".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com&timeout=0".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com&timeout=10001".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com&timeout=999999".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com&timeout=abc".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com".to_string(),
        "/proxies/jp/delay?timeout=5000".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com&url=https%3A%2F%2Fexample.org&timeout=5000".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com&timeout=5000&timeout=1000".to_string(),
        "/proxies/jp/delay?url=https%3A%2F%2Fexample.com&timeout=5000&foo=bar".to_string(),
        "/dns/query".to_string(),
        "/dns/query?name=example.com".to_string(),
        "/dns/query?type=A".to_string(),
        "/dns/query?name=example.com&name=example.org&type=A".to_string(),
        "/dns/query?name=example.com&type=A&type=AAAA".to_string(),
        "/dns/query?name=example.com&type=A&extra=1".to_string(),
        "/dns/query?name=127.0.0.1&type=A".to_string(),
        "/dns/query?name=::1&type=AAAA".to_string(),
        "/dns/query?name=&type=A".to_string(),
        "/dns/query?name=bad%20host&type=A".to_string(),
        "/dns/query?name=-bad.example&type=A".to_string(),
        format!("/dns/query?name={long_name}&type=A"),
        "/dns/query?name=example.com&type=TXT".to_string(),
        "/dns/query?name=example.com&type=ANY".to_string(),
        "/dns/query?name=example.com&type=MX".to_string(),
        "/dns/query?name=example.com&type=PTR".to_string(),
        "/dns/query?name=example.com&type=a".to_string(),
    ];
    for target in &bad_targets {
        let req = format!(
            "GET {target} HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
        );
        let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
        assert_eq!(st, 400, "expected 400 for {target}");
    }

    let valid_cases = [
        (
            "/proxies/jp/delay?timeout=10000&url=https%3A%2F%2Fexample.com",
            "/proxies/jp/delay?url=https%3A%2F%2Fexample.com%2F&timeout=10000",
        ),
        (
            "/group/g/delay?url=HTTP%3A%2F%2FCP.Cloudflare.COM%3A80%2Fgenerate_204&timeout=5000",
            "/group/g/delay?url=http%3A%2F%2Fcp.cloudflare.com%2Fgenerate_204&timeout=5000",
        ),
        (
            "/dns/query?type=AAAA&name=Example.COM.",
            "/dns/query?name=example.com&type=AAAA",
        ),
        (
            "/dns/query?name=example.com&type=A",
            "/dns/query?name=example.com&type=A",
        ),
    ];
    for (target, _expected) in valid_cases {
        let req = format!(
            "GET {target} HTTP/1.1\r\nHost: {listen_addr}\r\nAuthorization: Bearer {CLIENT_SECRET}\r\n\r\n"
        );
        let (st, _, _) = send_raw_http(listen_addr, req.as_bytes());
        assert_eq!(st, 200, "expected 200 for {target}");
    }

    proxy.stop();
    stop_up.store(true, Ordering::Release);
    let recorded = up_handle.join().unwrap();
    let recorded_targets: Vec<&str> = recorded.iter().map(|r| r.target.as_str()).collect();
    let expected_targets: Vec<&str> = valid_cases.iter().map(|(_, e)| *e).collect();
    assert_eq!(recorded_targets, expected_targets);
}
