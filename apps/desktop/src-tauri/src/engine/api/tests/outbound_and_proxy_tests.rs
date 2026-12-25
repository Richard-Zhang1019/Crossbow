use super::*;

#[test]
fn selecting_automatic_child_unpins_before_selecting_parent() {
    let parent = build_path(&["/proxies", "节点选择"]);
    let child = build_path(&["/proxies", "♻️ 自动选择"]);
    let source = r#"{"type":"Selector","all":["♻️ 自动选择"]}"#.to_string();
    let target = r#"{"type":"URLTest","fixed":"JP"}"#.to_string();
    let (c, server) = scripted_controller(vec![
        ("GET", parent.clone(), 200, source),
        ("GET", child.clone(), 200, target.clone()),
        ("GET", child.clone(), 200, target),
        ("DELETE", child, 204, "".into()),
        ("PUT", parent, 204, "".into()),
    ]);
    c.select_proxy("节点选择", "♻️ 自动选择").unwrap();
    server.join().unwrap();
}

#[test]
fn selecting_automatic_child_propagates_reset_failure() {
    let (c, server) = scripted_controller(vec![
        (
            "GET",
            "/proxies/main".into(),
            200,
            r#"{"type":"Selector","all":["auto"]}"#.into(),
        ),
        (
            "GET",
            "/proxies/auto".into(),
            200,
            r#"{"type":"URLTest","fixed":"JP"}"#.into(),
        ),
        (
            "GET",
            "/proxies/auto".into(),
            200,
            r#"{"type":"URLTest","fixed":"JP"}"#.into(),
        ),
        ("DELETE", "/proxies/auto".into(), 500, "{}".into()),
    ]);
    assert!(c
        .select_proxy("main", "auto")
        .unwrap_err()
        .contains("restore automatic selection"));
    server.join().unwrap();
}

#[test]
fn automatic_child_without_fixed_support_is_not_deleted() {
    // sing-box Clash API does not expose mihomo's fixed contract.
    let (c, server) = scripted_controller(vec![
        (
            "GET",
            "/proxies/main".into(),
            200,
            r#"{"type":"Selector","all":["auto"]}"#.into(),
        ),
        (
            "GET",
            "/proxies/auto".into(),
            200,
            r#"{"type":"URLTest"}"#.into(),
        ),
        ("PUT", "/proxies/main".into(), 204, "".into()),
    ]);
    c.select_proxy("main", "auto").unwrap();
    server.join().unwrap();
}

#[test]
fn pinning_inside_urltest_does_not_restore_automatic() {
    let (c, server) = scripted_controller(vec![
        (
            "GET",
            "/proxies/auto".into(),
            200,
            r#"{"type":"URLTest","all":["JP"],"fixed":""}"#.into(),
        ),
        ("PUT", "/proxies/auto".into(), 204, "".into()),
    ]);
    c.select_proxy("auto", "JP").unwrap();
    server.join().unwrap();
}

#[test]
fn reset_is_idempotent_and_rejects_unsupported_groups() {
    for (raw, ok) in [
        (r#"{"type":"URLTest","fixed":""}"#, true),
        (r#"{"type":"URLTest"}"#, false),
        (r#"{"type":"Selector","fixed":"JP"}"#, false),
    ] {
        let (c, server) =
            scripted_controller(vec![("GET", "/proxies/auto".into(), 200, raw.into())]);
        assert_eq!(c.reset_proxy_selection("auto").is_ok(), ok);
        server.join().unwrap();
    }
}

#[test]
fn snapshot_preserves_fixed_separately_from_current_outbound() {
    let (c, server) = scripted_controller(vec![(
        "GET",
        "/proxies".into(),
        200,
        r#"{"proxies":{
        "auto":{"type":"URLTest","all":["JP","SG"],"now":"SG","fixed":"JP"},
        "free":{"type":"URLTest","all":["JP"],"now":"JP","fixed":""},
        "JP":{"type":"Direct"},"SG":{"type":"Direct"}}}"#
            .into(),
    )]);
    let groups = c.groups().unwrap();
    let auto = groups.iter().find(|g| g.name == "auto").unwrap();
    assert_eq!(auto.now.as_deref(), Some("SG"));
    assert_eq!(auto.fixed.as_deref(), Some("JP"));
    assert!(groups
        .iter()
        .find(|g| g.name == "free")
        .unwrap()
        .fixed
        .is_none());
    server.join().unwrap();
}

#[test]
fn live_mode_normalizes_case_and_rejects_unknown_values() {
    for (raw, expected) in [
        ("Direct", Some("direct")),
        ("GLOBAL", Some("global")),
        ("rule", Some("rule")),
        ("tun", None),
    ] {
        let (c, server) = scripted_controller(vec![(
            "GET",
            "/configs".into(),
            200,
            format!(r#"{{"mode":"{raw}"}}"#),
        )]);
        assert_eq!(c.live_mode().unwrap().as_deref(), expected);
        server.join().unwrap();
    }
}

#[test]
fn direct_mode_returns_without_querying_proxies_or_rules() {
    for raw in ["direct", "Direct", "DIRECT"] {
        let (c, server) = scripted_controller(vec![(
            "GET",
            "/configs".into(),
            200,
            format!(r#"{{"mode":"{raw}"}}"#),
        )]);
        let (info, kind, auto_group) = c.outbound_snapshot(None).unwrap();
        assert_eq!(info.mode, "direct");
        assert_eq!(info.node, "DIRECT");
        assert_eq!(info.chain, vec!["DIRECT".to_string()]);
        assert!(info.delay_ms.is_none());
        assert_eq!(kind.as_deref(), Some("Direct"));
        assert!(auto_group.is_none());
        server.join().unwrap();
    }
}

#[test]
fn global_mode_is_normalized_and_resolves_the_global_selector() {
    let (c, server) = scripted_controller(vec![
        (
            "GET",
            "/configs".into(),
            200,
            r#"{"mode":"GLOBAL"}"#.into(),
        ),
        (
            "GET",
            "/proxies".into(),
            200,
            r#"{"proxies":{"GLOBAL":{"type":"Selector","all":["JP"],"now":"JP"},"JP":{"type":"Shadowsocks"}}}"#.into(),
        ),
    ]);
    let info = c.current_outbound(None).unwrap();
    assert_eq!(info.mode, "global");
    assert_eq!(info.node, "JP");
    server.join().unwrap();
}

#[test]
fn rule_mode_is_normalized_and_uses_the_match_target() {
    let (c, server) = scripted_controller(vec![
        ("GET", "/configs".into(), 200, r#"{"mode":"RULE"}"#.into()),
        (
            "GET",
            "/proxies".into(),
            200,
            r#"{"proxies":{"AUTO":{"type":"URLTest","all":["JP"],"now":"JP"},"JP":{"type":"Shadowsocks"}}}"#.into(),
        ),
        (
            "GET",
            "/rules".into(),
            200,
            r#"{"rules":[{"type":"Match","proxy":"AUTO"}]}"#.into(),
        ),
    ]);
    let info = c.current_outbound(None).unwrap();
    assert_eq!(info.mode, "rule");
    assert_eq!(info.node, "JP");
    server.join().unwrap();
}

#[test]
fn config_outbound_requires_two_definite_failures_and_triggers_auto_group_refresh() {
    let targets = ["https://one.invalid/a", "https://two.invalid/b"];
    let encode = |s: &str| s.replace(':', "%3A").replace('/', "%2F");
    for (second_status, expected) in [(200, Some(true)), (503, Some(false)), (404, None)] {
        let requests = vec![
            ("GET", "/configs".into(), 200, r#"{"mode":"rule"}"#.into()),
            ("GET", "/proxies".into(), 200, r#"{"proxies":{"AUTO":{"type":"URLTest","all":["JP","SG"],"now":"JP"},"JP":{"type":"Shadowsocks"}}}"#.into()),
            ("GET", "/rules".into(), 200, r#"{"rules":[{"type":"Match","proxy":"AUTO"}]}"#.into()),
            ("GET", format!("/proxies/JP/delay?url={}&timeout=3000", encode(targets[0])), 504, r#"{"delay":37}"#.into()),
            ("GET", format!("/group/AUTO/delay?url={}&timeout=3000", encode(targets[1])), 200, r#"{"SG":45}"#.into()),
            ("GET", "/configs".into(), 200, r#"{"mode":"rule"}"#.into()),
            ("GET", "/proxies".into(), 200, r#"{"proxies":{"AUTO":{"type":"URLTest","all":["JP","SG"],"now":"SG"},"SG":{"type":"Shadowsocks"}}}"#.into()),
            ("GET", "/rules".into(), 200, r#"{"rules":[{"type":"Match","proxy":"AUTO"}]}"#.into()),
            ("GET", format!("/proxies/SG/delay?url={}&timeout=3000", encode(targets[1])), second_status, r#"{"delay":37}"#.into()),
        ];
        let (controller, server) = scripted_controller(requests);
        assert_eq!(controller.probe_config_outbound(targets), expected);
        server.join().unwrap();
    }
}

#[test]
fn config_outbound_skips_group_delay_for_selector_or_pinned_group() {
    let targets = ["https://one.invalid/a", "https://two.invalid/b"];
    let encode = |s: &str| s.replace(':', "%3A").replace('/', "%2F");
    let requests = vec![
        ("GET", "/configs".into(), 200, r#"{"mode":"rule"}"#.into()),
        ("GET", "/proxies".into(), 200, r#"{"proxies":{"PROXY":{"type":"Selector","all":["AUTO"],"now":"AUTO"},"AUTO":{"type":"URLTest","all":["JP","SG"],"now":"JP","fixed":"JP"},"JP":{"type":"Shadowsocks"}}}"#.into()),
        ("GET", "/rules".into(), 200, r#"{"rules":[{"type":"Match","proxy":"PROXY"}]}"#.into()),
        ("GET", format!("/proxies/JP/delay?url={}&timeout=3000", encode(targets[0])), 504, "{}".into()),
        ("GET", "/configs".into(), 200, r#"{"mode":"rule"}"#.into()),
        ("GET", "/proxies".into(), 200, r#"{"proxies":{"PROXY":{"type":"Selector","all":["AUTO"],"now":"AUTO"},"AUTO":{"type":"URLTest","all":["JP","SG"],"now":"JP","fixed":"JP"},"JP":{"type":"Shadowsocks"}}}"#.into()),
        ("GET", "/rules".into(), 200, r#"{"rules":[{"type":"Match","proxy":"PROXY"}]}"#.into()),
        ("GET", format!("/proxies/JP/delay?url={}&timeout=3000", encode(targets[1])), 503, "{}".into()),
    ];
    let (controller, server) = scripted_controller(requests);
    let outcome = controller.probe_config_outbound_detailed(targets);
    assert_eq!(outcome.reachable, Some(false));
    assert_eq!(outcome.target_group.as_deref(), Some("PROXY"));
    assert_eq!(outcome.auto_group, None);
    assert_eq!(outcome.node.as_deref(), Some("JP"));
    assert_eq!(outcome.last_error.as_deref(), Some("HTTP 503"));
    server.join().unwrap();
}

#[test]
fn tun_device_requires_enabled_live_interface() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    for (body, expected, enabled) in [
        (
            r#"{"tun":{"enable":true,"device":"utun4"}}"#,
            (!cfg!(target_os = "windows")).then_some("utun4"),
            Some(true),
        ),
        (
            r#"{"tun":{"enable":false,"device":"utun4"}}"#,
            None,
            Some(false),
        ),
        (
            r#"{"tun":{"enable":true,"device":"utun"}}"#,
            None,
            Some(true),
        ),
        (
            r#"{"tun":{"enable":true,"device":"en0"}}"#,
            None,
            Some(true),
        ),
        (
            r#"{"tun":{"enable":true,"device":"Crossbow"}}"#,
            cfg!(target_os = "windows").then_some("Crossbow"),
            Some(true),
        ),
        (r#"{"tun":{"enable":true}}"#, None, Some(true)),
        (r#"{}"#, None, None),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                // macOS/BSD 的 accept 会让连接继承 listener 的 O_NONBLOCK，
                // 不清掉的话数据未到达时 read 立即返回 WouldBlock（Linux 会清）。
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 512];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&buf[..n]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /configs HTTP/1.1"));
                assert!(request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer test-secret"));
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let client = Controller::tcp(port, "test-secret");
        assert_eq!(client.active_tun_device().unwrap().as_deref(), expected);
        assert_eq!(client.tun_enabled().unwrap(), enabled);
        server.join().unwrap();
    }
}

#[test]
fn path_encoding_handles_cjk_and_spaces() {
    assert_eq!(
        build_path(&["/proxies", "香港 自动"]),
        "/proxies/%E9%A6%99%E6%B8%AF%20%E8%87%AA%E5%8A%A8"
    );
    assert_eq!(build_path(&["/proxies", "HK-01"]), "/proxies/HK-01");
}

#[test]
fn groups_filters_and_maps_delay() {
    // groups() 需要 HTTP；这里只测路径构建与解析辅助——延迟映射逻辑内联验证
    let raw = serde_json::json!({
        "proxies": {
            "节点选择": { "type": "Selector", "now": "HK-01", "all": ["HK-01", "US-01"] },
            "HK-01": { "type": "Shadowsocks", "alive": true,
                       "history": [{"time": "t1", "delay": 128}] },
            "US-01": { "type": "Trojan", "alive": false, "history": [] },
            "DIRECT": { "type": "Direct" }
        }
    });
    let all = raw.get("proxies").unwrap().as_object().unwrap();
    let names: Vec<_> = all.keys().cloned().collect();
    assert!(names.contains(&"节点选择".to_string()));
    let delay = all["HK-01"]["history"].as_array().unwrap().last().unwrap()["delay"].as_u64();
    assert_eq!(delay, Some(128));
}

#[test]
fn dns_query_rejects_oversized_controller_replies() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0; 2048];
        let _ = stream.read(&mut buf);
        let body = vec![b' '; 256 * 1024 + 1];
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(&body);
    });
    let error = Controller::tcp(port, "synthetic")
        .dns_query("example.test", "A")
        .unwrap_err();
    assert!(error.contains("too large"));
    server.join().unwrap();
}

#[test]
fn close_connection_validates_and_encodes_id() {
    let id = "123e4567-e89b-12d3-a456-426614174000";
    let (controller, server) = scripted_controller(vec![(
        "DELETE",
        format!("/connections/{id}"),
        204,
        String::new(),
    )]);
    controller.close_connection(id).unwrap();
    server.join().unwrap();

    let uncontacted = Controller::tcp(1, "synthetic");
    for invalid in [
        "",
        ".",
        "..",
        "../cache/fakeip/flush",
        "a/b",
        "a\\b",
        "id?all=1",
        "id#frag",
        "..%2Fconfigs",
        "id\r\n",
        " id",
    ] {
        let err = uncontacted.close_connection(invalid).unwrap_err();
        assert!(
            err.contains("invalid connection id"),
            "expected invalid connection id for {invalid:?}, got: {err}"
        );
    }
}

#[test]
fn write_requests_do_not_reuse_stale_keepalive_connections() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_server = stop.clone();

    let read_req = |stream: &mut std::net::TcpStream| -> String {
        let mut request = Vec::new();
        let mut buf = [0_u8; 1024];
        loop {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buf[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                let length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8(request).unwrap()
    };

    let server = std::thread::spawn(move || {
        // 连接 1：GET /version 以 keep-alive 回复，随后保持挂起模拟池内半死旧连接。
        let (mut pooled, _) = listener.accept().unwrap();
        pooled.set_nonblocking(false).unwrap();
        let req1 = read_req(&mut pooled);
        assert!(req1.starts_with("GET /version "), "{req1}");
        let body = r#"{"version":"1.0"}"#;
        write!(
            pooled,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        pooled.flush().unwrap();

        let pooled_guard = std::thread::spawn(move || {
            pooled
                .set_read_timeout(Some(Duration::from_millis(30)))
                .unwrap();
            let mut probe = [0_u8; 64];
            while !stop_server.load(Ordering::Acquire) {
                if let Ok(n) = pooled.read(&mut probe) {
                    if n > 0 {
                        panic!("write request illegally reused pooled GET keep-alive socket");
                    }
                    break;
                }
            }
        });

        // 连接 2 & 3：PATCH /configs 与 PUT /configs?force=true 必须走新连接且带 Connection: close。
        for expected_prefix in ["PATCH /configs ", "PUT /configs?force=true "] {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_nonblocking(false).unwrap();
            let req = read_req(&mut stream);
            assert!(req.starts_with(expected_prefix), "{req}");
            assert!(
                req.to_ascii_lowercase().contains("connection: close"),
                "{req}"
            );
            write!(
                stream,
                "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        }
        pooled_guard.join().unwrap();
    });

    let c = Controller::tcp(port, "test-secret");
    assert_eq!(c.version().unwrap(), "1.0");
    c.patch_mode("global").unwrap();
    c.reload_config(std::path::Path::new("/tmp/test-config.yaml"))
        .unwrap();
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

#[test]
fn get_succeeds_after_server_closes_idle_keepalive() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("expected a fresh GET connection: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buf = [0_u8; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with("GET /version "), "{request}");
            let body = r#"{"version":"1.0"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            stream.flush().unwrap();
            drop(stream);
        }
    });

    let c = Controller::tcp(port, "test-secret");
    assert_eq!(c.version().unwrap(), "1.0");
    assert_eq!(c.version().unwrap(), "1.0");
    server.join().unwrap();
}

#[test]
fn tcp_controller_allows_empty_body_for_write_methods() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut methods = Vec::new();
        for _ in 0..3 {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("expected an empty-body write connection: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buf = [0_u8; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8(request).unwrap();
            let lower = request.to_ascii_lowercase();
            assert!(
                lower.contains("connection: close"),
                "expected Connection: close for empty write request: {request}"
            );
            assert!(
                lower.contains("authorization: bearer test-secret"),
                "expected Authorization header for empty write request: {request}"
            );
            let method = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().next())
                .unwrap_or_default()
                .to_string();
            methods.push(method);
            write!(
                stream,
                "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.flush().unwrap();
        }
        methods
    });

    let controller = Controller::tcp(port, "test-secret");
    for method in ["POST", "PUT", "PATCH"] {
        let resp = controller
            .call_raw(
                Controller::write_agent(),
                method,
                "/test",
                None,
                None,
                transport::DEFAULT_MAX_RESPONSE_BYTES,
            )
            .unwrap_or_else(|e| panic!("unexpected error for {method}: {e}"));
        assert_eq!(resp.status, 204, "unexpected status for {method}");
    }
    assert_eq!(server.join().unwrap(), vec!["POST", "PUT", "PATCH"]);
}
