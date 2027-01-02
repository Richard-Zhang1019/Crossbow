use super::*;
#[cfg(target_os = "macos")]
use std::io::Write;

#[test]
fn geo_file_ok_rejects_truncated_metadb() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("geoip.metadb");
    // ≥4MB 但无尾部标志：模拟弱网截断残片（旧校验会放行，内核必拒）
    std::fs::write(&p, vec![0u8; 5_000_000]).unwrap();
    assert!(!geo_file_ok("geoip.metadb", &p, 4_000_000));
    // 带尾部标志的真文件形态
    let mut good = vec![0u8; 5_000_000];
    good.extend_from_slice(b"\xab\xcd\xefMaxMind.com");
    std::fs::write(&p, good).unwrap();
    assert!(geo_file_ok("geoip.metadb", &p, 4_000_000));
    // 过小直接拒
    std::fs::write(&p, vec![0u8; 1000]).unwrap();
    assert!(!geo_file_ok("geoip.metadb", &p, 4_000_000));
}

#[test]
fn install_geo_file_retries_then_succeeds_after_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("geoip.metadb.part");
    let dest = dir.path().join("geoip.metadb");
    std::fs::write(&tmp, b"data").unwrap();
    let kills = std::cell::Cell::new(0);
    let attempts = std::cell::Cell::new(0);
    // 第一次 rename 撞占用（os error 5），清理后第二次成功
    let result = install_geo_file_with(
        &dest,
        &|| {
            kills.set(kills.get() + 1);
            kills.get()
        },
        &|| {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                Err((
                    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
                    0,
                ))
            } else {
                std::fs::rename(&tmp, &dest).map_err(|e| (e, 0))
            }
        },
    );
    assert!(result.is_ok());
    assert_eq!(kills.get(), 1);
    assert!(dest.exists());
}

#[test]
fn install_geo_file_classifies_persistent_occupancy() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("geoip.metadb.part");
    std::fs::write(&tmp, b"data").unwrap();
    let dest = dir.path().join("geoip.metadb");
    let kills = std::cell::Cell::new(0);
    let result = install_geo_file_with(
        &dest,
        &|| {
            kills.set(kills.get() + 1);
            0
        },
        &|| {
            Err((
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
                0,
            ))
        },
    );
    let message = result.unwrap_err();
    assert!(message.contains("文件被其他程序占用"), "{message}");
    assert!(message.contains("denied"), "{message}");
    assert_eq!(kills.get(), 3, "每次重试前都应尝试清理残留内核");
}

#[cfg(not(windows))]
#[test]
fn install_geo_file_unix_eio_is_not_treated_as_occupancy() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("geoip.metadb.part");
    std::fs::write(&tmp, b"data").unwrap();
    let dest = dir.path().join("geoip.metadb");
    let kills = std::cell::Cell::new(0);
    // errno 5 在 Unix 是 EIO，不是 ACCESS_DENIED：不清理、不按占用重试
    let result = install_geo_file_with(
        &dest,
        &|| {
            kills.set(kills.get() + 1);
            0
        },
        &|| Err((std::io::Error::from_raw_os_error(5), 0)),
    );
    let message = result.unwrap_err();
    assert!(!message.contains("文件被其他程序占用"), "{message}");
    assert_eq!(kills.get(), 0);
}

#[test]
fn install_geo_file_non_denied_errors_fail_fast() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("geoip.metadb.part");
    std::fs::write(&tmp, b"data").unwrap();
    let dest = dir.path().join("geoip.metadb");
    let kills = std::cell::Cell::new(0);
    // 非 os error 5（如跨盘移动 EXDEV）不重试、不清理，立即失败
    let result = install_geo_file_with(
        &dest,
        &|| {
            kills.set(kills.get() + 1);
            0
        },
        &|| Err((std::io::Error::from_raw_os_error(18), 0)),
    );
    assert!(result.is_err());
    assert!(!result.unwrap_err().contains("文件被其他程序占用"));
    assert_eq!(kills.get(), 0);
}

#[test]
fn geo_file_ok_non_metadb_size_only() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("geosite.dat");
    std::fs::write(&p, vec![7u8; 600_000]).unwrap();
    assert!(geo_file_ok("geosite.dat", &p, 500_000));
}

/// 契约：`write_download` 返回时文件必须已经完整落盘，校验才能读到尾部标志。
#[test]
fn download_is_fully_on_disk_before_validation() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("geoip.metadb.part");
    // 响应体要大于拷贝缓冲，尾部才会经过写缓冲；1MiB + 3001 对 8KB–1MiB
    // 的 2 的幂拷贝缓冲都成立。
    let total = 1024 * 1024 + 3001;
    let mut body = vec![0_u8; total - 14];
    body.extend_from_slice(b"\xab\xcd\xefMaxMind.com");
    let copied = write_download(
        std::io::Cursor::new(body),
        std::fs::File::create(&tmp).unwrap(),
        MAX_GEO_FILE_BYTES,
    )
    .unwrap();
    assert_eq!(copied, total as u64);
    assert_eq!(std::fs::metadata(&tmp).unwrap().len(), total as u64);
    assert!(geo_file_ok("geoip.metadb", &tmp, 10_000));
}

#[test]
fn download_stops_one_byte_past_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("geosite.dat.part");
    let copied = write_download(
        std::io::Cursor::new(vec![7_u8; 5000]),
        std::fs::File::create(&tmp).unwrap(),
        4096,
    )
    .unwrap();
    assert_eq!(copied, 4097, "多读一个字节供调用方判定超限");
    assert_eq!(std::fs::metadata(&tmp).unwrap().len(), 4097);
}

/// 逐镜像下载的完整路径：本地源返回带尾部标志的 metadb，应校验通过并完整安装。
#[test]
fn fetch_first_ok_installs_a_complete_file() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("geoip.metadb");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // 与真实文件同量级，尾部不足以填满一个拷贝缓冲块。
    let total = 1024 * 1024 + 3001;
    let mut body = vec![0_u8; total - 14];
    body.extend_from_slice(b"\xab\xcd\xefMaxMind.com");
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buffer = [0; 2048];
        let _ = stream.read(&mut buffer).unwrap();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(&body).unwrap();
    });
    let url = format!("http://127.0.0.1:{port}/geoip.metadb");
    let test_opts = crossbow_core::safe_http::FetchOptions {
        policy: crossbow_core::safe_http::HostPolicy::AllowLoopbackForTests,
        require_https: false,
        allowed_hosts: Some(&["127.0.0.1"]),
    };
    fetch_first_ok_with_options("geoip.metadb", &[&url], &dest, 10_000, &|| 0, test_opts).unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), total as u64);
    assert!(geo_file_ok("geoip.metadb", &dest, 10_000));
}

#[test]
fn fetch_first_ok_rejects_internal_redirect_and_falls_back_to_next_mirror() {
    use std::io::{Read, Write};

    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("geoip.metadb");
    let mut body = vec![0_u8; 16_000];
    body.extend_from_slice(b"\xab\xcd\xefMaxMind.com");
    let total = body.len();

    let spawn = |resp: Vec<u8>| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 2048];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(&resp);
        });
        (format!("http://127.0.0.1:{port}/geoip.metadb"), handle)
    };
    let (m1, h1) = spawn(
        b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest\r\nConnection: close\r\n\r\n"
            .to_vec(),
    );
    let mut ok_resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    ok_resp.extend_from_slice(&body);
    let (m2, h2) = spawn(ok_resp);

    let test_opts = crossbow_core::safe_http::FetchOptions {
        policy: crossbow_core::safe_http::HostPolicy::AllowLoopbackForTests,
        require_https: false,
        allowed_hosts: Some(&["127.0.0.1"]),
    };
    fetch_first_ok_with_options("geoip.metadb", &[&m1, &m2], &dest, 10_000, &|| 0, test_opts)
        .unwrap();
    h1.join().unwrap();
    h2.join().unwrap();
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), total as u64);
    assert!(geo_file_ok("geoip.metadb", &dest, 10_000));

    assert!(fetch_first_ok(
        "geoip.metadb",
        &[
            "http://github.com/geoip.metadb",
            "https://127.0.0.1/geoip.metadb"
        ],
        &dest,
        10_000,
        &|| 0
    )
    .is_err());
}

/// 供其他模块的真内核测试取空闲混合端口（默认 7897 真机上常被占）。
pub(crate) fn tests_free_port() -> u16 {
    free_port().unwrap()
}

#[test]
fn dead_descriptor_is_removed_without_waiting_for_controller_timeout() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let mut child = crate::process::command("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut child = crate::process::command("cmd.exe")
        .args(["/C", "exit", "0"])
        .spawn()
        .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    let manager = CoreManager::new(PathBuf::from("missing-core"), dir.path().into());
    manager
        .shared
        .write_descriptor(
            pid,
            &ControllerEndpoint::Tcp {
                port: free_port().unwrap(),
            },
            "test-secret",
            Path::new("missing-core"),
        )
        .unwrap();
    let started = Instant::now();
    assert!(!manager.adopt_external(noop_death()));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!Shared::descriptor_path(dir.path()).exists());
}

#[test]
fn legacy_tcp_descriptor_decodes_to_tcp_endpoint() {
    let raw = r#"{"port":19090,"secret":"legacy-sec","pid":42}"#;
    let desc: CoreDescriptor = serde_json::from_str(raw).unwrap();
    assert_eq!(
        desc.resolved_endpoint(),
        Some(ControllerEndpoint::Tcp { port: 19090 })
    );
}

#[cfg(windows)]
#[test]
fn windows_liveness_detects_exit_with_child_handle_still_retained() {
    let mut child = crate::process::command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 5",
        ])
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(pid_is_alive(pid));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!pid_is_alive(pid));
}

/// 真内核测试共享网络与端口，必须串行执行（跨模块共享同一把锁）。
pub(crate) static REAL_CORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn free_port_returns_usable_port() {
    let p = free_port().unwrap();
    assert!(p > 0);
}

#[test]
fn adopted_cache_requires_a_known_unchanged_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let mut record: CoreDescriptor =
        serde_json::from_str(r#"{"pid":1,"port":12345,"secret":"test"}"#).unwrap();
    std::fs::write(&path, "mode: rule\n").unwrap();
    assert!(
        record.verified_config(&path).is_none(),
        "legacy records cannot guess live config"
    );
    record.config_sha256 = Some(config_sha256("mode: rule\n"));
    assert_eq!(
        record.verified_config(&path).as_deref(),
        Some("mode: rule\n")
    );
    std::fs::write(&path, "mode: direct\n").unwrap();
    assert!(
        record.verified_config(&path).is_none(),
        "uncommitted disk edits are not live config"
    );
    // Legacy plaintext descriptor field remains accepted on read for upgrades.
    record.config_sha256 = None;
    record.config = Some("mode: direct\n".into());
    assert_eq!(
        record.verified_config(&path).as_deref(),
        Some("mode: direct\n")
    );
    std::fs::remove_file(&path).unwrap();
    assert!(record.verified_config(&path).is_none());
}

#[test]
fn preflight_does_not_bypass_a_live_listener() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    assert_eq!(
        check_mixed_port_available(listener.local_addr().unwrap())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AddrInUse
    );
}

#[test]
fn invalid_configuration_does_not_leave_starting_state() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().to_path_buf());
    assert!(manager
        .start(
            "proxies: [",
            &RuntimeConfig {
                mixed_port: free_port().unwrap(),
                ..RuntimeConfig::default()
            }
        )
        .is_err());
    assert!(matches!(manager.status(), CoreStatus::Crashed(_)));
    assert!(manager.pid().is_none());
}

/// Local-only regression for the actual macOS root -> user TIME_WAIT handover.
/// Uses isolated ports/configs, TUN disabled, and never changes system proxy.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires CROSSBOW_CORE_BIN and CROSSBOW_ROOT_CORE_BIN"]
fn real_privileged_to_user_port_handover() {
    use std::io::Read;
    let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root_bin = crate::engine::manager::tests::require_root_core_bin();
    let user_bin = crate::engine::manager::tests::require_core_bin();
    let dir = tempfile::tempdir().unwrap();
    let root = CoreManager::new(root_bin, dir.path().to_path_buf());
    root.set_options(CoreOptions {
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let rt = RuntimeConfig {
        mixed_port: free_port().unwrap(),
        ..RuntimeConfig::default()
    };
    let base = "proxies: []\nrules: ['MATCH,DIRECT']\n";
    root.start(base, &rt).unwrap();
    wait_test_core(&root);
    let mut client = TcpStream::connect(("127.0.0.1", rt.mixed_port)).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client
        .write_all(
            b"GET http://127.0.0.1:1/ HTTP/1.1\r\nHost: 127.0.0.1:1\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1"));
    drop(client);
    assert!(root.stop());
    let address = SocketAddr::from(([127, 0, 0, 1], rt.mixed_port));
    assert!(!port_has_listener(address));
    assert_eq!(
        check_mixed_port_available(address).unwrap_err().kind(),
        std::io::ErrorKind::AddrInUse
    );
    let user = CoreManager::new(user_bin, dir.path().to_path_buf());
    user.set_options(CoreOptions {
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let began = Instant::now();
    user.start(base, &rt).unwrap();
    wait_test_core(&user);
    assert!(began.elapsed() < Duration::from_secs(90));
    assert!(user.stop());
}

#[test]
#[ignore = "requires CROSSBOW_CORE_BIN"]
fn real_handoff_keeps_reload_snapshot_and_process() {
    let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let bin = crate::engine::manager::tests::require_core_bin();
    let dir = tempfile::tempdir().unwrap();
    let previous = CoreManager::new(bin.clone(), dir.path().to_path_buf());
    previous.set_options(CoreOptions {
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    previous
        .start(
            "proxies: []\nrules: ['MATCH,DIRECT']\n",
            &RuntimeConfig {
                mixed_port: free_port().unwrap(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap();
    wait_test_core(&previous);
    let pid = previous.pid();
    let original = previous.current_config();
    previous.prepare_handoff().unwrap();
    // Simulate the old GUI exiting, without leaving its watcher in this test process.
    previous
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stopping = true;
    let mut child = previous
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .child
        .take()
        .unwrap();
    let reaper = std::thread::spawn(move || child.wait());
    let replacement = CoreManager::new(bin, dir.path().to_path_buf());
    assert!(replacement.adopt_external(noop_death()));
    assert_eq!(replacement.current_config(), original);
    let config = original.unwrap().replace("mode: rule", "mode: direct");
    replacement.write_config_file(&config).unwrap();
    let handle = replacement.controller().unwrap();
    crate::engine::api::Controller::from_handle(&handle)
        .reload_config(&replacement.config_path())
        .unwrap();
    replacement.replace_cached_config(config.clone());
    assert_eq!(replacement.pid(), pid);
    let updated_desc = Shared::read_descriptor(dir.path()).unwrap();
    assert_eq!(updated_desc.config, None);
    assert_eq!(updated_desc.config_sha256, Some(config_sha256(&config)));
    assert!(replacement.stop());
    reaper.join().unwrap().unwrap();
}

#[test]
fn start_rejects_missing_binary() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(dir.path().join("no-such-bin"), dir.path().to_path_buf());
    let err = mgr
        .start("proxies: []", &RuntimeConfig::default())
        .unwrap_err();
    assert!(err.contains("not found"));
    assert!(matches!(mgr.status(), CoreStatus::Crashed(_)));
}

/// 假内核：进程不提供控制器 → Starting 超时 → Crashed。
/// 二进制不存在时 spawn 失败，同样收敛到 Crashed（覆盖 Windows CI）。
#[test]
fn readiness_timeout_marks_crashed() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        readiness_timeout_secs: 1,
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    // 默认 7897 在真机上常被其他代理占用（预检会直接拒绝），测试用空闲端口
    let _ = mgr.start(
        "",
        &RuntimeConfig {
            mixed_port: free_port().unwrap(),
            ..RuntimeConfig::default()
        },
    );
    for _ in 0..80 {
        if matches!(mgr.status(), CoreStatus::Crashed(_)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("expected Crashed, got {:?}", mgr.status());
}
