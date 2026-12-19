use super::*;

#[test]
fn real_core_rolls_back_successful_reload_when_selected_exit_is_unreachable() {
    use crate::engine::config_transition::{execute, Transaction};
    use crate::engine::manager::{tests::REAL_CORE_LOCK, CoreManager, CoreOptions, CoreStatus};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
        eprintln!("skip: CROSSBOW_CORE_BIN not set");
        return;
    };
    let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(bin.into(), dir.path().to_path_buf());
    manager.set_options(CoreOptions {
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    upstream.set_nonblocking(true).unwrap();
    let upstream_port = upstream.local_addr().unwrap().port();
    let unreachable = TcpListener::bind("127.0.0.1:0").unwrap();
    let unreachable_port = unreachable.local_addr().unwrap().port();
    let origin = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        for _ in 0..2 {
            let stream = loop {
                match upstream.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("test upstream received no connection: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            for (method, response) in [
                (
                    "CONNECT ",
                    b"HTTP/1.1 200 Connection established\r\n\r\n".as_slice(),
                ),
                (
                    "HEAD ",
                    b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".as_slice(),
                ),
            ] {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                assert!(line.starts_with(method), "{line}");
                loop {
                    line.clear();
                    assert_ne!(stream.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
                stream.get_mut().write_all(response).unwrap();
            }
        }
    });
    let config = format!("proxies: [{{name: test, type: http, server: 127.0.0.1, port: {upstream_port}}}]\nproxy-groups: [{{name: OUT, type: select, proxies: [test]}}]\nrules: ['DOMAIN-SUFFIX,invalid,DIRECT', 'MATCH,OUT']\n");
    manager
        .start(
            &config,
            &crossbow_core::RuntimeConfig {
                mixed_port: crate::engine::manager::tests::tests_free_port(),
                ..crossbow_core::RuntimeConfig::default()
            },
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while manager.status() != CoreStatus::Running {
        assert!(Instant::now() < deadline, "{:?}", manager.status());
        std::thread::sleep(Duration::from_millis(30));
    }
    struct Reload<'a> {
        manager: &'a CoreManager,
        controller: Controller,
        previous: String,
        candidate: String,
        persisted: bool,
    }
    impl Reload<'_> {
        fn reload(&self, config: &str) -> Result<(), String> {
            self.manager.write_config_file(config)?;
            self.controller.reload_config(&self.manager.config_path())?;
            self.manager.replace_cached_config(config.to_owned());
            Ok(())
        }
    }
    impl Transaction for Reload<'_> {
        fn probe_outbound(&mut self) -> Option<bool> {
            self.controller
                .probe_config_outbound(["http://one.invalid/", "http://two.invalid/"])
        }
        fn apply(&mut self) -> Result<(), String> {
            self.reload(&self.candidate)
                .expect("mihomo accepts the candidate");
            assert!(self.controller.version().is_ok());
            Ok(())
        }
        fn persist(&mut self) -> Result<(), String> {
            self.persisted = true;
            Ok(())
        }
        fn rollback(&mut self) -> Result<(), String> {
            self.reload(&self.previous)
        }
    }

    let previous = manager.current_config().unwrap();
    let pid = manager.pid();
    let candidate = previous.replace(
        &format!("port: {upstream_port}"),
        &format!("port: {unreachable_port}"),
    );
    assert_ne!(candidate, previous);
    let (port, secret) = manager.controller().unwrap();
    let mut transaction = Reload {
        manager: &manager,
        controller: Controller { port, secret },
        previous,
        candidate,
        persisted: false,
    };
    let error = execute(&mut transaction).unwrap_err();
    assert!(error.contains("已恢复之前的状态") && error.contains("默认代理出口连接失败"));
    assert!(!transaction.persisted);
    assert_eq!(
        manager.current_config().as_ref(),
        Some(&transaction.previous)
    );
    assert_eq!(manager.pid(), pid);
    origin.join().unwrap();
    assert!(manager.stop());
}

#[test]
fn real_core_urltest_pin_and_restore() {
    let _serial = crate::engine::manager::tests::REAL_CORE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mgr = crate::engine::manager::CoreManager::new(bin.into(), dir.path().to_path_buf());
    mgr.set_options(crate::engine::manager::CoreOptions {
        ensure_geo_files: false,
        ..Default::default()
    });
    let config = "proxies:\n  - {name: OUT-DIRECT, type: direct}\nproxy-groups:\n  - {name: main, type: select, proxies: [auto, OUT-DIRECT]}\n  - {name: auto, type: url-test, proxies: [OUT-DIRECT], url: 'http://127.0.0.1:9', interval: 0}\nrules:\n  - MATCH,DIRECT\n";
    mgr.start(
        config,
        &crossbow_core::RuntimeConfig {
            mixed_port: crate::engine::manager::tests::tests_free_port(),
            ..Default::default()
        },
    )
    .unwrap();
    for _ in 0..100 {
        if mgr.status() == crate::engine::manager::CoreStatus::Running {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let (port, secret) = mgr.controller().unwrap();
    let c = Controller { port, secret };
    c.select_proxy("auto", "OUT-DIRECT").unwrap();
    assert_eq!(
        c.groups()
            .unwrap()
            .iter()
            .find(|g| g.name == "auto")
            .unwrap()
            .fixed
            .as_deref(),
        Some("OUT-DIRECT")
    );
    c.select_proxy("main", "auto").unwrap();
    assert!(c
        .groups()
        .unwrap()
        .iter()
        .find(|g| g.name == "auto")
        .unwrap()
        .fixed
        .is_none());
    c.select_proxy("auto", "OUT-DIRECT").unwrap();
    c.reset_proxy_selection("auto").unwrap();
    c.reset_proxy_selection("auto").unwrap();
    assert!(c
        .groups()
        .unwrap()
        .iter()
        .find(|g| g.name == "auto")
        .unwrap()
        .fixed
        .is_none());
    mgr.stop();
    // DELETE must clear persistent selection too; a restart must not pin it again.
    mgr.start(
        config,
        &crossbow_core::RuntimeConfig {
            mixed_port: crate::engine::manager::tests::tests_free_port(),
            ..Default::default()
        },
    )
    .unwrap();
    for _ in 0..100 {
        if mgr.status() == crate::engine::manager::CoreStatus::Running {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let (port, secret) = mgr.controller().unwrap();
    let restarted = Controller { port, secret };
    assert!(restarted
        .groups()
        .unwrap()
        .iter()
        .find(|g| g.name == "auto")
        .unwrap()
        .fixed
        .is_none());
    mgr.stop();
}

/// 真实内核：组快照 → 选择 → 单节点测速 全链路。
#[test]
fn real_core_groups_select_and_delay() {
    let _serial = crate::engine::manager::tests::REAL_CORE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
        eprintln!("skip: CROSSBOW_CORE_BIN not set");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mgr = crate::engine::manager::CoreManager::new(
        std::path::PathBuf::from(bin),
        dir.path().to_path_buf(),
    );
    mgr.set_options(crate::engine::manager::CoreOptions {
        ensure_geo_files: false,
        ..crate::engine::manager::CoreOptions::default()
    });
    let config = "proxies:\n  - name: OUT-DIRECT\n    type: direct\nproxy-groups:\n  - name: \u{8282}\u{70b9}\u{9009}\u{62e9}\n    type: select\n    proxies:\n      - OUT-DIRECT\nrules:\n  - MATCH,DIRECT\n";
    mgr.start(
        config,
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

    let (port, secret) = mgr.controller().unwrap();
    let c = Controller { port, secret };

    let groups = c.groups().unwrap();
    let sel = groups
        .iter()
        .find(|g| g.name == "\u{8282}\u{70b9}\u{9009}\u{62e9}")
        .expect("selector group present");
    assert_eq!(sel.nodes.len(), 1);
    assert_eq!(sel.nodes[0].name, "OUT-DIRECT");

    c.select_proxy("\u{8282}\u{70b9}\u{9009}\u{62e9}", "OUT-DIRECT")
        .unwrap();

    let delay = c.test_node_delay("OUT-DIRECT").unwrap();
    assert!(delay > 0, "direct adapter should answer the probe");

    mgr.stop();
}

/// #603：真实内核的 `/dns/query`。需要联网解析上游，默认跳过；
/// `CROSSBOW_CORE_BIN=<mihomo> cargo test -- --ignored real_core_dns_query`。
#[test]
#[ignore = "requires CROSSBOW_CORE_BIN (mihomo) and network access for the upstream resolver"]
fn real_core_dns_query_reports_answers_and_nxdomain() {
    let _serial = crate::engine::manager::tests::REAL_CORE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mgr = crate::engine::manager::CoreManager::new(bin.into(), dir.path().to_path_buf());
    mgr.set_options(crate::engine::manager::CoreOptions {
        ensure_geo_files: false,
        ..Default::default()
    });
    let config = "dns:\n  enable: true\n  ipv6: true\n  nameserver:\n    - 1.1.1.1\nrules:\n  - MATCH,DIRECT\n";
    mgr.start(
        config,
        &crossbow_core::RuntimeConfig {
            mixed_port: crate::engine::manager::tests::tests_free_port(),
            ..Default::default()
        },
    )
    .unwrap();
    for _ in 0..100 {
        if mgr.status() == crate::engine::manager::CoreStatus::Running {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let (port, secret) = mgr.controller().unwrap();
    let c = Controller { port, secret };
    let reply = c.dns_query("example.com", "A").unwrap();
    assert_eq!(reply["Status"].as_i64(), Some(0));
    assert!(!reply["Answer"].as_array().unwrap().is_empty());
    let missing = c
        .dns_query("crossbow-603-nonexistent.invalid", "A")
        .unwrap();
    assert_eq!(missing["Status"].as_i64(), Some(3));
    mgr.stop();
}
