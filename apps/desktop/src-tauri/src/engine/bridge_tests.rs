use super::connections::*;
use super::ws::*;
use std::sync::atomic::AtomicBool;

#[cfg(any(target_os = "macos", windows))]
use crate::platform::process_resolve::SocketKey;

use super::*;

#[test]
fn sleep_while_running_returns_immediately_after_stop() {
    let flag = AtomicBool::new(false);
    let start = Instant::now();
    assert!(!sleep_while_running(&flag, Duration::from_secs(5)));
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "停核标记为 false 时必须立即返回，实际 {:?}",
        start.elapsed()
    );
}

#[test]
fn sleep_while_running_completes_and_is_interruptible() {
    let flag = AtomicBool::new(true);
    let start = Instant::now();
    assert!(sleep_while_running(&flag, Duration::from_millis(120)));
    assert!(start.elapsed() >= Duration::from_millis(100));

    let flag = Arc::new(AtomicBool::new(true));
    let stopper = flag.clone();
    let stopper_thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        stopper.store(false, Ordering::SeqCst);
    });
    let start = Instant::now();
    assert!(!sleep_while_running(&flag, Duration::from_secs(10)));
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "退订后重连等待必须可中断，实际 {:?}",
        start.elapsed()
    );
    stopper_thread.join().unwrap();
}

#[test]
fn handshake_timeout_bounds_a_silent_ws_server() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        // Accept but never answer the HTTP upgrade.
        let (_stream, _) = listener.accept().unwrap();
        std::thread::sleep(Duration::from_millis(400));
    });
    let url = format!("ws://{addr}/traffic");
    let ep = crossbow_core::ControllerEndpoint::Tcp { port: addr.port() };
    let start = Instant::now();
    assert!(connect_bounded_with(
        &ep,
        None,
        &url,
        Duration::from_millis(200),
        Duration::from_millis(120)
    )
    .is_err());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "握手必须有界，实际 {:?}",
        start.elapsed()
    );
    server.join().unwrap();
}

#[test]
fn generation_bump_rejects_stale_subscribe_and_stops_active_reader() {
    let hub = WsHub::default();
    hub.want_channel("traffic", "home");
    hub.set_generation(2);
    let stale = ControllerHandle::tcp(1, "old", 1);
    hub.subscribe_traffic(&stale, |_, _| panic!("stale gen must not subscribe"))
        .unwrap();
    assert!(hub.active.lock().unwrap().is_empty());

    let current = ControllerHandle::tcp(1, "new", 2);
    hub.subscribe_traffic(&current, |_, _| {}).unwrap();
    assert!(hub.active.lock().unwrap().contains_key("traffic"));

    let flag = Arc::new(AtomicBool::new(true));
    let bumper = hub.generation.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        bumper.store(3, Ordering::Release);
    });
    let start = Instant::now();
    assert!(!sleep_while_active(
        &flag,
        2,
        &hub.generation,
        Duration::from_secs(5)
    ));
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[test]
fn connection_times_keep_fractional_timezone_and_reject_invalid_dates() {
    let utc = parse_rfc3339_ms("2026-11-03T04:00:00.123Z").unwrap();
    assert_eq!(
        parse_rfc3339_ms("2026-11-03T12:00:00.123456+08:00"),
        Some(utc)
    );
    assert_eq!(parse_rfc3339_ms("2026-11-02T23:00:00.123-05:00"), Some(utc));
    assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_rfc3339_ms("2024-02-29T00:00:00Z"),
        Some(1709164800000)
    );
    for bad in [
        "",
        "broken",
        "2025-02-29T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-11-03T25:00:00Z",
        "2026-11-03T00:00:00",
        "2026-11-03T00:00:00.Z",
    ] {
        assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
    }
}

#[test]
fn missing_connection_metrics_stay_null_and_zero_stays_zero() {
    let data = compact_connections(
        r#"{"connections":[{"id":"missing"},{"id":"future","start":"9999-01-01T00:00:00Z"}],"memory":0}"#,
        None,
    )
    .unwrap();
    assert_eq!(data["memory"], 0);
    assert!(data["upload_total"].is_null());
    assert!(data["rows"][0]["elapsed_ms"].is_null());
    assert!(data["rows"][1]["elapsed_ms"].is_null());
    assert!(compact_connections(r#"{"connections":[]}"#, None).unwrap()["memory"].is_null());
}

#[test]
fn stats_reader_delivers_short_lived_connections_between_five_second_boundaries() {
    use std::net::TcpListener;
    use std::sync::mpsc;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (finish, wait_finish) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut ws = tungstenite::accept(stream).unwrap();
        for frame in [
            r#"{"connections":[]}"#,
            r#"{"connections":[{"id":"short","upload":1,"download":2}]}"#,
            r#"{"connections":[]}"#,
        ] {
            ws.send(Message::Text(frame.into())).unwrap();
        }
        let _ = wait_finish.recv_timeout(Duration::from_secs(5));
    });
    let hub = WsHub::default();
    let (send, frames) = mpsc::channel();
    hub.subscribe_stats_connections(&ControllerHandle::tcp(port, "", 0), move |frame| {
        let _ = send.send(frame.to_string());
    })
    .unwrap();
    let received: Vec<_> = (0..3)
        .filter_map(|_| frames.recv_timeout(Duration::from_secs(2)).ok())
        .collect();
    hub.unsubscribe_stats();
    let _ = finish.send(());
    server.join().unwrap();
    assert_eq!(
        received.len(),
        3,
        "dropping intermediate frames loses short connections"
    );
    assert!(received[1].contains("short"));
}

#[test]
fn single_log_is_flushed_while_stream_is_quiet_and_unsubscribes() {
    use std::net::TcpListener;
    use std::sync::mpsc;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        socket
            .send(Message::Text(
                r#"{"type":"info","payload":"single log"}"#.into(),
            ))
            .unwrap();
        // No second frame: delivery must be driven by the idle timeout.
        let _ = socket.read();
    });
    let hub = WsHub::default();
    let (send, receive) = mpsc::channel();
    hub.begin_log_view("test-page".into());
    hub.subscribe_logs(
        &ControllerHandle::tcp(port, "test-secret", 0),
        move |event, payload| {
            let _ = send.send((event, payload));
        },
    )
    .unwrap();
    let connected = receive.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(connected.0, EV_LOG_STATUS);
    assert_eq!(connected.1["connected"], true);
    let log = receive.recv_timeout(Duration::from_secs(2));
    hub.end_log_view("test-page");
    assert!(!hub.logs_snapshot().entries.is_empty());
    hub.stop_logs();
    server.join().unwrap();
    let (event, payload) = log.expect("a single log must not wait for the next message");
    assert_eq!(event, EV_LOGS);
    assert_eq!(payload[0]["payload"], "single log");
}

#[test]
fn background_logs_survive_page_navigation_without_reconnecting() {
    use std::net::TcpListener;
    use std::sync::mpsc;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (send_log, log_commands) = mpsc::channel::<&str>();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        while let Ok(payload) = log_commands.recv_timeout(Duration::from_secs(5)) {
            socket
                .send(Message::Text(
                    serde_json::json!({"type":"info","payload":payload})
                        .to_string()
                        .into(),
                ))
                .unwrap();
        }
    });
    let hub = WsHub::default();
    let (events, receive) = mpsc::channel();
    hub.subscribe_logs(
        &ControllerHandle::tcp(port, "test-secret", 0),
        move |event, data| {
            let _ = events.send((event, data));
        },
    )
    .unwrap();
    send_log.send("off-page").unwrap();
    let wait_for_logs = |count| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while hub.logs_snapshot().entries.len() < count {
            assert!(Instant::now() < deadline, "cache did not receive log");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_for_logs(1);
    assert_eq!(hub.logs_snapshot().entries[0].payload, "off-page");
    assert!(
        receive.try_recv().is_err(),
        "background collection must not emit to absent page"
    );
    let reader = hub
        .active
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("logs-cache")
        .unwrap()
        .stop
        .clone();
    hub.begin_log_view("old".into());
    hub.begin_log_view("new".into());
    hub.end_log_view("old"); // A late cleanup must not unsubscribe the new view.
    assert!(hub.any_page_channel_wanted());
    hub.subscribe_logs(&ControllerHandle::tcp(port, "test-secret", 0), |_, _| {
        panic!("must retain original reader")
    })
    .unwrap();
    assert!(Arc::ptr_eq(
        &reader,
        &hub.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get("logs-cache")
            .unwrap()
            .stop
    ));
    send_log.send("on-page").unwrap();
    wait_for_logs(2);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (event, entries) = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if event == EV_LOGS
            && entries
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["payload"] == "on-page")
        {
            break;
        }
    }
    hub.end_log_view("new");
    send_log.send("after-leaving").unwrap();
    wait_for_logs(3);
    assert_eq!(hub.logs_snapshot().entries[2].payload, "after-leaving");
    hub.stop_logs();
    assert!(!hub.logs_snapshot().connected);
    assert_eq!(hub.logs_snapshot().entries.len(), 3);
    drop(send_log);
    server.join().unwrap();
}

#[test]
fn ws_url_includes_token() {
    assert_eq!(
        ws_url(19090, "abc", "/traffic"),
        "ws://127.0.0.1:19090/traffic?token=abc"
    );
    // 自带查询串的 path 用 & 续接 token（日志通道 401 死循环回归测试）
    assert_eq!(
        ws_url(19090, "abc", "/logs?level=info"),
        "ws://127.0.0.1:19090/logs?level=info&token=abc"
    );
}

#[test]
fn compact_connections_trims_and_maps() {
    let raw = r#"{
      "downloadTotal": 100, "uploadTotal": 7, "memory": 2048,
      "connections": [{
        "id": "c1", "upload": 1, "download": 2,
        "start": "2026-10-04T12:00:00.123456+08:00",
        "chains": ["香港自动", "HK-01"], "rule": "DomainSuffix", "rulePayload": "example.com",
        "metadata": { "network": "tcp", "type": "HTTPS", "host": "example.com",
                      "destinationPort": "443", "processPath": "/Applications/Curl.app/x/curl" }
      }]
    }"#;
    let v: serde_json::Value = compact_connections(raw, None).unwrap();
    let row = &v["rows"][0];
    assert_eq!(row["host"], "example.com:443");
    assert_eq!(row["rule"], "DomainSuffix example.com");
    assert_eq!(row["chains"], "香港自动 → HK-01");
    assert_eq!(row["process"], "curl");
    assert_eq!(row["up"], 1);
    assert_eq!(v["upload_total"], 7);
    assert_eq!(v["memory"], 2048);
}

#[test]
fn compact_connections_preserves_kernel_process_name_without_path() {
    let raw = r#"{"connections":[{"id":"a","metadata":{"process":"Firefox"}}]}"#;
    let v = compact_connections(raw, None).unwrap();
    assert_eq!(v["rows"][0]["process"], "Firefox");
    assert_eq!(v["rows"][0]["process_path"], "");
}

#[test]
fn compact_connections_brackets_ipv6_and_omits_empty_port() {
    let raw = r#"{"connections":[
      {"id":"v6","metadata":{"host":"","destinationIP":"2001:db8::1","destinationPort":"443"}},
      {"id":"v6z","metadata":{"host":"","destinationIP":"2001:db8::","destinationPort":"443"}},
      {"id":"v6np","metadata":{"host":"","destinationIP":"2001:db8::1","destinationPort":""}},
      {"id":"v4","metadata":{"host":"","destinationIP":"192.0.2.1","destinationPort":"443"}}
    ]}"#;
    let v = compact_connections(raw, None).unwrap();
    assert_eq!(v["rows"][0]["host"], "[2001:db8::1]:443");
    assert_eq!(v["rows"][1]["host"], "[2001:db8::]:443");
    assert_eq!(v["rows"][2]["host"], "2001:db8::1");
    assert_eq!(v["rows"][3]["host"], "192.0.2.1:443");
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn process_lookup_requires_a_local_proxy_socket() {
    let mut metadata = serde_json::json!({
        "network": "tcp", "type": "HTTPS",
        "sourceIP": "::ffff:127.0.0.1", "sourcePort": "59478",
        "inboundIP": "127.0.0.1", "inboundPort": "7898"
    });
    let socket = local_proxy_socket("connection", &metadata).unwrap();
    assert_eq!(
        socket.socket,
        SocketKey::Tcp {
            local: "127.0.0.1:59478".parse().unwrap(),
            peer: "127.0.0.1:7898".parse().unwrap(),
        }
    );
    metadata["sourceIP"] = "192.168.0.2".into();
    assert!(local_proxy_socket("lan", &metadata).is_none());
    metadata["sourceIP"] = "127.0.0.1".into();
    metadata["type"] = "Tun".into();
    assert!(local_proxy_socket("tun", &metadata).is_none());
    metadata["type"] = "HTTPS".into();
    metadata["sourcePort"] = "0".into();
    assert!(local_proxy_socket("zero-port", &metadata).is_none());
}

#[test]
fn compact_connections_handles_empty() {
    let v: serde_json::Value = compact_connections(
        r#"{"downloadTotal":0,"uploadTotal":0,"connections":null}"#,
        None,
    )
    .unwrap();
    assert_eq!(v["rows"].as_array().unwrap().len(), 0);
}

fn synthetic_1500_connections_json() -> String {
    let conns: Vec<serde_json::Value> = (1..=1500)
        .map(|n| {
            let is_tail = n > 1200;
            serde_json::json!({
                "id": format!("c{n}"),
                "upload": n,
                "download": n * 10,
                "start": "2026-10-04T12:00:00Z",
                "chains": [if is_tail { "HK-01" } else { "DIRECT" }],
                "rule": if is_tail { "DomainSuffix" } else { "MATCH" },
                "rulePayload": if is_tail { "tail.example.com" } else { "" },
                "metadata": {
                    "network": "tcp",
                    "type": "HTTPS",
                    "host": if is_tail {
                        format!("tail-{n}.example.com")
                    } else {
                        format!("cdn-{n}.example.com")
                    },
                    "destinationPort": "443",
                    "process": if is_tail { "TailApp" } else { "Chrome" }
                }
            })
        })
        .collect();
    serde_json::json!({
        "uploadTotal": 1000,
        "downloadTotal": 2000,
        "memory": 4096,
        "connections": conns,
    })
    .to_string()
}

#[test]
fn connections_snapshot_projects_filter_sort_apps_and_window_beyond_1000_rows() {
    let raw = synthetic_1500_connections_json();
    let snapshot = connections::parse_connections(&raw, None).unwrap();

    let default_view = serde_json::to_value(snapshot.project(&ConnQuery::default())).unwrap();
    assert_eq!(default_view["rows"].as_array().unwrap().len(), 1000);
    assert_eq!(default_view["total"], 1500);
    assert_eq!(default_view["matched"], 1500);
    assert_eq!(default_view["truncated"], 1500);
    let apps = default_view["apps"].as_array().unwrap();
    let tail_app = apps.iter().find(|a| a["process"] == "TailApp").unwrap();
    let chrome = apps.iter().find(|a| a["process"] == "Chrome").unwrap();
    assert_eq!(tail_app["count"], 300);
    assert_eq!(chrome["count"], 1200);

    let filtered = serde_json::to_value(snapshot.project(&ConnQuery {
        filter: "tail-1350".into(),
        unknown_process_only: false,
        sort: "default".into(),
        limit: Some(1000),
    }))
    .unwrap();
    assert_eq!(filtered["rows"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["rows"][0]["id"], "c1350");
    assert_eq!(filtered["total"], 1500);
    assert_eq!(filtered["matched"], 1);
    assert!(filtered.get("truncated").is_none());

    let expanded = serde_json::to_value(snapshot.project(&ConnQuery {
        filter: String::new(),
        unknown_process_only: false,
        sort: "down".into(),
        limit: Some(2000),
    }))
    .unwrap();
    assert_eq!(expanded["rows"].as_array().unwrap().len(), 1500);
    assert_eq!(expanded["rows"][0]["id"], "c1500");
    assert_eq!(expanded["total"], 1500);
    assert_eq!(expanded["matched"], 1500);
    assert!(expanded.get("truncated").is_none());
}

#[test]
fn wshub_query_connections_supports_pause_freeze_and_prune() {
    let hub = WsHub::default();
    let full = connections::parse_connections(&synthetic_1500_connections_json(), None).unwrap();
    let empty = connections::parse_connections(r#"{"connections":[]}"#, None).unwrap();
    hub.connections_state.lock().unwrap().latest = Some(full);

    let tail_query = ConnQuery {
        filter: "tail-1350".into(),
        unknown_process_only: false,
        sort: "default".into(),
        limit: Some(1000),
    };
    let paused =
        serde_json::to_value(hub.query_connections(tail_query.clone(), true).unwrap()).unwrap();
    assert_eq!(paused["rows"].as_array().unwrap().len(), 1);
    assert_eq!(paused["rows"][0]["id"], "c1350");

    // Live updates arrive while paused: frozen view must stay intact.
    hub.connections_state.lock().unwrap().latest = Some(empty);
    let still_paused =
        serde_json::to_value(hub.query_connections(tail_query.clone(), true).unwrap()).unwrap();
    assert_eq!(still_paused["rows"].as_array().unwrap().len(), 1);

    // Pruning a closed connection removes it from frozen view as well.
    hub.prune_connection("c1350");
    let after_prune =
        serde_json::to_value(hub.query_connections(tail_query.clone(), true).unwrap()).unwrap();
    assert_eq!(after_prune["rows"].as_array().unwrap().len(), 0);

    // Resuming switches back to latest live snapshot.
    let resumed = serde_json::to_value(hub.query_connections(tail_query, false).unwrap()).unwrap();
    assert_eq!(resumed["total"], 0);
}

#[test]
fn wshub_connections_state_resets_when_last_process_view_releases_and_freezes_lazily() {
    let hub = WsHub::default();
    let full = connections::parse_connections(&synthetic_1500_connections_json(), None).unwrap();
    let empty = connections::parse_connections(r#"{"connections":[]}"#, None).unwrap();

    // Pausing before the first snapshot arrives must lazily freeze the first snapshot
    // and still record state.query so live ticks match the current filter on resume.
    let q = ConnQuery {
        filter: "tail-1350".into(),
        unknown_process_only: false,
        sort: "down".into(),
        limit: Some(3000),
    };
    assert!(hub.query_connections(q.clone(), true).is_none());
    {
        let state = hub.connections_state.lock().unwrap();
        assert!(state.paused);
        assert!(state.frozen.is_none());
        assert_eq!(state.query, q);
    }
    hub.connections_state.lock().unwrap().latest = Some(full);
    let captured = serde_json::to_value(hub.query_connections(q.clone(), true).unwrap()).unwrap();
    assert_eq!(captured["total"], 1500);
    assert_eq!(captured["rows"].as_array().unwrap().len(), 1);

    // Later live updates must not replace the lazily captured frozen snapshot.
    hub.connections_state.lock().unwrap().latest = Some(empty);
    let still_frozen =
        serde_json::to_value(hub.query_connections(q.clone(), true).unwrap()).unwrap();
    assert_eq!(still_frozen["total"], 1500);
    assert_eq!(still_frozen["rows"].as_array().unwrap().len(), 1);

    // Releasing Home while ConnectionsPage remains must preserve query/frozen/paused.
    hub.want_connections("conn-page", true);
    hub.want_connections("home", false);
    hub.release("connections", "home");
    {
        let state = hub.connections_state.lock().unwrap();
        assert!(state.paused);
        assert!(state.frozen.is_some());
        assert_eq!(state.query, q);
    }

    // Releasing the last process-aware subscriber (ConnectionsPage) while Home stays
    // must reset query/frozen/paused while keeping latest for Home.
    hub.want_connections("home", false);
    hub.release("connections", "conn-page");
    {
        let state = hub.connections_state.lock().unwrap();
        assert!(!state.paused);
        assert!(state.frozen.is_none());
        assert_eq!(state.query, ConnQuery::default());
        assert!(state.latest.is_some());
    }

    // unsubscribe_all clears all cached connection state.
    hub.query_connections(q, true);
    hub.unsubscribe_all();
    {
        let state = hub.connections_state.lock().unwrap();
        assert!(!state.paused);
        assert!(state.frozen.is_none());
        assert!(state.latest.is_none());
        assert_eq!(state.query, ConnQuery::default());
    }
}

/// 页面通道心跳与冻结判定：订阅即有心跳；阈值内不算冻结、归零即冻结；
/// logs 不参与判定（事件驱动，静默属正常）；退订（wanted 移除）后
/// 不再参与判定。#111
#[test]
fn page_channel_heartbeat_and_staleness() {
    let hub = WsHub::default();
    // 心跳缺位（未订阅）不判冻结
    assert!(!hub.any_page_channel_stale(Duration::from_secs(15)));
    // 生产入口（lib.rs 订阅命令）先登记意图，再走桥订阅；连不上的
    // 死端口也要注册心跳（active 表项同步插入）
    hub.want_channel("traffic", "home");
    let handle = ControllerHandle::tcp(1, "s", 0);
    hub.subscribe_traffic(&handle, |_, _| {}).unwrap();
    assert!(hub.last_message_ago("traffic").is_some());
    assert!(!hub.any_page_channel_stale(Duration::from_secs(15)));
    assert!(hub.any_page_channel_stale(Duration::from_secs(0)));
    // logs 不参与 1Hz 冻结判定：仅 traffic 冻结仍判冻结
    hub.subscribe_logs(&handle, |_, _| {}).unwrap();
    assert!(hub.any_page_channel_stale(Duration::from_secs(0)));
    // traffic 退订（wanted 移除）后只剩不参与判定的 logs：不判冻结
    hub.release("traffic", "home");
    assert!(!hub.any_page_channel_stale(Duration::from_secs(0)));
}

/// #555 核心场景：多页面共享 connections 通道时，先到订阅方的退订
/// 不得杀死后到订阅方的数据流；最后一个订阅方离开才真正停流。
#[test]
fn shared_channel_release_only_stops_when_last_subscriber_leaves() {
    let hub = WsHub::default();
    // 连接页（要进程解析）先订阅，概览页（不要）后订阅
    hub.want_connections("conn-page", true);
    hub.want_connections("home", false);
    assert!(hub.any_page_channel_wanted());
    // 进程解析意图是粘性登记：概览页 include=false 不清除连接页的意图
    assert!(hub
        .wanted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key("connection-processes"));
    // 概览页卸载的延迟退订：连接页仍在——意图保留
    hub.release("connections", "home");
    assert!(hub.any_page_channel_wanted());
    assert!(hub
        .wanted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key("connection-processes"));
    // 最后一个订阅方离开：意图整体清除（含进程解析），线程停掉
    hub.want_channel("traffic", "home"); // traffic 由概览页持有，不应被波及
    let conn_flag = {
        hub.subscribe_connections(&ControllerHandle::tcp(1, "s", 0), |_, _| {})
            .unwrap();
        hub.active
            .lock()
            .unwrap()
            .get("connections")
            .unwrap()
            .stop
            .clone()
    };
    hub.release("connections", "conn-page");
    let wanted = hub.wanted.lock().unwrap_or_else(|e| e.into_inner());
    assert!(!wanted.contains_key("connections"));
    assert!(!wanted.contains_key("connection-processes"));
    assert!(wanted.contains_key("traffic"));
    drop(wanted);
    assert!(!conn_flag.is_active(), "last release must stop the reader");
    // 未登记过的订阅方退订是安全的 no-op（不误伤别人）
    hub.release("connections", "ghost");
    assert!(hub.any_page_channel_wanted());
    // traffic 意图仍在：概览页自己退订后整体清空
    hub.release("traffic", "home");
    assert!(!hub.any_page_channel_wanted());
}

/// 幂等登记：30s 自愈补订与 StrictMode 重挂重复登记不膨胀，
/// 一次退订即可完全移除。
#[test]
fn repeated_wants_stay_idempotent() {
    let hub = WsHub::default();
    for _ in 0..3 {
        hub.want_channel("traffic", "home");
        hub.want_connections("home", false);
    }
    let wanted = hub.wanted.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(wanted.get("traffic").map(|s| s.len()), Some(1));
    assert_eq!(wanted.get("connections").map(|s| s.len()), Some(1));
    drop(wanted);
    hub.release("traffic", "home");
    hub.release("connections", "home");
    assert!(!hub.any_page_channel_wanted());
}

#[test]
fn late_resubscribe_does_not_resurrect_released_page_channels() {
    let hub = WsHub::default();
    hub.want_channel("traffic", "home");
    hub.want_connections("home", false);
    // Controller lookup/watchdog obtained its arguments before unmount.
    hub.release("traffic", "home");
    hub.release("connections", "home");
    // A log page may still be present, so the watchdog's coarse check can
    // be true. Each page channel must check its own intent when installing.
    hub.begin_log_view("logs-page".into());
    let handle = ControllerHandle::tcp(1, "s", 0);
    hub.subscribe_traffic(&handle, |_, _| {}).unwrap();
    hub.subscribe_connections(&handle, |_, _| {}).unwrap();
    assert!(hub.active.lock().unwrap().is_empty());
    hub.end_log_view("logs-page");
}

#[test]
fn page_reader_remains_live_through_concurrent_owner_handoff() {
    let hub = Arc::new(WsHub::default());
    // No sockets or scheduling-dependent sleeps: the reader flag is the
    // lifetime contract shared with the actual WebSocket loop.
    for _ in 0..256 {
        hub.want_channel("traffic", "old");
        hub.subscribe_page("traffic", |_, _| {}).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let worker = hub.clone();
        let ready = barrier.clone();
        let release = std::thread::spawn(move || {
            ready.wait();
            worker.release("traffic", "old");
        });
        barrier.wait();
        hub.want_channel("traffic", "new");
        hub.subscribe_page("traffic", |_, _| {}).unwrap();
        release.join().unwrap();
        let flag = hub
            .active
            .lock()
            .unwrap()
            .get("traffic")
            .unwrap()
            .stop
            .clone();
        assert!(flag.is_active(), "old owner stopped new reader");
        hub.release("traffic", "new");
        assert!(!flag.is_active());
    }
}

/// 已知锚点：2024-01-01T00:00:00Z = 1704067200。
#[test]
fn rfc3339_known_epoch() {
    assert_eq!(
        parse_rfc3339_ms("2024-01-01T00:00:00.000000+00:00"),
        Some(1_704_067_200_000)
    );
    assert_eq!(
        parse_rfc3339_ms("2024-01-01T08:00:00+08:00"),
        Some(1_704_067_200_000)
    );
}

#[test]
fn rfc3339_one_second_apart_differs_by_1000ms() {
    let a = parse_rfc3339_ms("2026-10-04T04:00:00.000000+00:00").unwrap();
    let b = parse_rfc3339_ms("2026-10-04T04:00:01.000000+00:00").unwrap();
    assert_eq!(b - a, 1000);
}

/// 真实内核 WS 冒烟：traffic 桥 5 秒内应收到数据。
#[test]
#[ignore = "requires CROSSBOW_CORE_BIN"]
fn real_core_traffic_ws_roundtrip() {
    let _serial = crate::engine::manager::tests::REAL_CORE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let bin = crate::engine::manager::tests::require_core_bin();
    let dir = tempfile::tempdir().unwrap();
    let mgr = crate::engine::manager::CoreManager::new(bin, dir.path().to_path_buf());
    // 关掉 geo 下载：全新临时目录会先拉 8MB geoip.metadb，慢网下拖垮就绪窗口
    mgr.set_options(crate::engine::manager::CoreOptions {
        ensure_geo_files: false,
        ..crate::engine::manager::CoreOptions::default()
    });
    mgr.start(
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
        &crossbow_core::RuntimeConfig {
            mixed_port: crate::engine::manager::tests::tests_free_port(),
            ..crossbow_core::RuntimeConfig::default()
        },
    )
    .unwrap();
    let mut running = false;
    for _ in 0..100 {
        if mgr.status() == crate::engine::manager::CoreStatus::Running {
            running = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(running);

    let handle = mgr.controller().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<serde_json::Value>();
    let hub = WsHub::default();
    hub.want_channel("traffic", "roundtrip");
    hub.subscribe_traffic(&handle, move |_, payload| {
        let _ = tx.send(payload);
    })
    .unwrap();

    let got = rx.recv_timeout(Duration::from_secs(8));
    assert!(got.is_ok(), "no traffic event within 8s");
    let v = got.unwrap();
    assert!(v.get("up").is_some() && v.get("down").is_some());

    hub.unsubscribe_all();
    mgr.stop();
}

#[test]
fn rapid_resubscribe_bounds_threads_and_cancels_previous_reader_promptly() {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (done_tx, done_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut ws = tungstenite::accept(stream).unwrap();
        ws.send(Message::Text(r#"{"up":42,"down":99}"#.into()))
            .unwrap();
        // Keep the socket open so cancellation must interrupt the blocked read.
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    });

    let hub = WsHub::default();
    let active_readers = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (final_tx, final_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));

    // Prove 10 rapid re-subscribes coalesce into a single per-channel worker thread.
    let active_clone = Arc::clone(&active_readers);
    let max_clone = Arc::clone(&max_active);
    let release_clone = Arc::clone(&release_rx);
    hub.subscribe("bench-cap", move |stop, _last_seen| {
        let cur = active_clone.fetch_add(1, Ordering::SeqCst) + 1;
        max_clone.fetch_max(cur, Ordering::SeqCst);
        entered_tx.send(()).unwrap();
        let _ = release_clone
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5));
        assert!(!stop.is_active());
        active_clone.fetch_sub(1, Ordering::SeqCst);
    })
    .unwrap();
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    for i in 2..=10 {
        let active_clone = Arc::clone(&active_readers);
        let max_clone = Arc::clone(&max_active);
        let final_tx = final_tx.clone();
        hub.subscribe("bench-cap", move |_stop, _last_seen| {
            let cur = active_clone.fetch_add(1, Ordering::SeqCst) + 1;
            max_clone.fetch_max(cur, Ordering::SeqCst);
            let _ = final_tx.send(i);
            active_clone.fetch_sub(1, Ordering::SeqCst);
        })
        .unwrap();
    }
    release_tx.send(()).unwrap();
    assert_eq!(final_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 10);
    assert_eq!(max_active.load(Ordering::SeqCst), 1);

    // Also prove StopSignal cancels a live blocked WS read well below the old 2s timeout.
    let (tick_tx, tick_rx) = mpsc::channel();
    hub.subscribe_traffic_tray(&ControllerHandle::tcp(port, "", 0), move |up, down| {
        let _ = tick_tx.send((up, down));
    })
    .unwrap();
    assert_eq!(
        tick_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        (42, 99)
    );

    let cancel_started = Instant::now();
    hub.unsubscribe_tray_traffic();
    let wait_start = Instant::now();
    while hub
        .active
        .lock()
        .unwrap()
        .get("traffic-tray")
        .is_some_and(|e| e.running)
    {
        assert!(wait_start.elapsed() < Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        cancel_started.elapsed() < Duration::from_millis(750),
        "WS reader took {:?} to exit after unsubscribe",
        cancel_started.elapsed()
    );
    let _ = done_tx.send(());
    server.join().unwrap();
}
