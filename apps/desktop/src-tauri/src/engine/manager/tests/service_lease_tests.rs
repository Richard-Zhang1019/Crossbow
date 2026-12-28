use super::*;
#[cfg(unix)]
use std::io::Write;

#[test]
fn stale_service_probe_cannot_stop_or_publish_over_a_new_start() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().into());
    let pid = std::process::id();
    record_test_external_start(&manager, pid, 18080, "new-start");
    let descriptor = std::fs::read(Shared::descriptor_path(dir.path())).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let service_calls = calls.clone();
    manager.set_service_stop_hook(move || {
        service_calls.fetch_add(1, Ordering::SeqCst);
        Err("must not stop a newer start".into())
    });
    let notices = Arc::new(AtomicUsize::new(0));
    let callback_notices = notices.clone();
    manager.set_callback(Arc::new(move |_| {
        callback_notices.fetch_add(1, Ordering::SeqCst);
    }));

    // 分别覆盖 PID 改变、PID 复用，以及 PID/端口同时复用。
    let current_gen = manager.current_generation();
    for (old_pid, old_port, old_secret, old_gen) in [
        (pid + 1, 18080, "new-start", current_gen),
        (pid, 18081, "new-start", current_gen),
        (pid, 18080, "old-start", current_gen),
        (pid, 18080, "new-start", current_gen.saturating_sub(1)),
    ] {
        for status in [CoreStatus::Starting, CoreStatus::Running] {
            manager
                .shared
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .status = status.clone();
            let old_probe = ControllerProbe {
                endpoint: ControllerEndpoint::Tcp { port: old_port },
                secret: old_secret.into(),
                expected_pid: None,
            };
            assert!(!manager
                .shared
                .external_start_is_current(old_pid, &old_probe, old_gen));
            for ready in [false, true] {
                finish_external_probe(&manager.shared, old_pid, &old_probe, old_gen, ready);
                assert_eq!(manager.status(), status);
                assert_eq!(manager.pid(), Some(pid));
                assert_eq!(
                    std::fs::read(Shared::descriptor_path(dir.path())).unwrap(),
                    descriptor
                );
            }
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(notices.load(Ordering::SeqCst), 0);

    // 当前批次成功仍然正常上报，而旧批次连等待窗口也不再消耗。
    let current = ControllerProbe {
        endpoint: ControllerEndpoint::Tcp { port: 18080 },
        secret: "new-start".into(),
        expected_pid: None,
    };
    finish_external_probe(&manager.shared, pid, &current, current_gen, true);
    assert_eq!(manager.status(), CoreStatus::Running);
    assert_eq!(notices.load(Ordering::SeqCst), 1);
    manager.set_options(CoreOptions {
        readiness_timeout_secs: 30,
        ..CoreOptions::default()
    });
    let shared = manager.shared.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let obsolete = std::thread::spawn(move || {
        probe_external_core(
            shared,
            pid,
            ControllerHandle::tcp(18080, "old-start", current_gen),
        );
        done_tx.send(()).unwrap();
    });
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("obsolete probe must cancel promptly");
    obsolete.join().unwrap();
    assert_eq!(manager.status(), CoreStatus::Running);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(notices.load(Ordering::SeqCst), 1);
}

#[test]
fn service_probe_timeout_preserves_lease_when_service_stop_fails() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().into());
    let pid = std::process::id();
    record_test_external_start(&manager, pid, 18080, "current-start");
    let descriptor = std::fs::read(Shared::descriptor_path(dir.path())).unwrap();
    manager.set_service_stop_hook(|| Err("service stop failed".into()));
    let current_gen = manager.current_generation();
    finish_external_probe(
        &manager.shared,
        pid,
        &ControllerProbe {
            endpoint: ControllerEndpoint::Tcp { port: 18080 },
            secret: "current-start".into(),
            expected_pid: None,
        },
        current_gen,
        false,
    );
    assert!(manager.current_generation() > current_gen);
    assert!(matches!(manager.status(), CoreStatus::Crashed(_)));
    assert_eq!(manager.pid(), Some(pid));
    assert_eq!(
        manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .external_binary,
        Some(manager.shared.binary_path.clone())
    );
    assert_eq!(
        std::fs::read(Shared::descriptor_path(dir.path())).unwrap(),
        descriptor
    );
}

#[test]
fn service_probe_cleanup_finishes_before_stop_and_replacement_start() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().into());
    let pid = exited_test_pid();
    record_test_external_start(&manager, pid, 18080, "old-start");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let calls = AtomicUsize::new(0);
    manager.set_service_stop_hook(move || {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }
        Ok(())
    });
    let shared = manager.shared.clone();
    let current_gen = manager.current_generation();
    let cleanup = std::thread::spawn(move || {
        finish_external_probe(
            &shared,
            pid,
            &ControllerProbe {
                endpoint: ControllerEndpoint::Tcp { port: 18080 },
                secret: "old-start".into(),
                expected_pid: None,
            },
            current_gen,
            false,
        );
    });
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let replacement = manager.clone();
    let (attempted_tx, attempted_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let restart = std::thread::spawn(move || {
        attempted_tx.send(()).unwrap();
        assert!(replacement.stop());
        let result = replacement.start_with_spawner(
            "proxies: []\nrules: ['MATCH,DIRECT']\n",
            &RuntimeConfig {
                mixed_port: free_port().unwrap(),
                ..RuntimeConfig::default()
            },
            Box::new(move |_, _| Ok(pid)),
        );
        done_tx.send(()).unwrap();
        result
    });
    attempted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let waited_for_cleanup = matches!(
        done_rx.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    // 先放行再断言，回归失败时也不会把测试线程挂在服务替身里。
    release_tx.send(()).unwrap();
    cleanup.join().unwrap();
    restart.join().unwrap().unwrap();
    assert!(
        waited_for_cleanup,
        "stop/start bypassed in-flight service cleanup"
    );
    assert_eq!(manager.status(), CoreStatus::Starting);
    assert_eq!(manager.pid(), Some(pid));
    let descriptor =
        Shared::read_descriptor(dir.path()).expect("new descriptor must survive old cleanup");
    assert_eq!(descriptor.pid, pid);
    assert_ne!(descriptor.secret, "old-start");
    let current = manager.controller().unwrap();
    assert_eq!(current.endpoint, descriptor.resolved_endpoint().unwrap());
    assert_eq!(current.secret, descriptor.secret);
    assert!(manager.stop());
}

/// #343 的标准回归：服务托管租约没有二进制身份时，再次启动必须先请服务停。
/// 服务停失败时不能对活着的 PID 发信号；服务确认停掉后，不能再卡在同一句错误上。
#[cfg(windows)]
#[test]
fn crashed_service_lease_without_binary_is_released_only_through_the_service() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("mihomo.exe");
    std::fs::write(&bin, b"not-a-real-core").unwrap();
    let mgr = CoreManager::new(bin, dir.path().to_path_buf());
    let mut sleeper = crate::process::command("powershell")
        .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn sleeper");
    let pid = sleeper.id();
    assert!(pid_is_alive(pid), "sleeper exited before the restart check");
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.status = CoreStatus::Crashed("服务托管内核启动失败/超时".into());
        inner.external_pid = Some(pid);
        inner.external_binary = None;
        inner.detached = true;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_hook = calls.clone();
    mgr.set_service_stop_hook(move || {
        calls_for_hook.fetch_add(1, Ordering::SeqCst);
        Err("no core".into())
    });
    let err = mgr
        .start(
            "proxies: []\nrules:\n  - MATCH,DIRECT\n",
            &RuntimeConfig {
                mixed_port: free_port().unwrap(),
                ..RuntimeConfig::default()
            },
        )
        .unwrap_err();
    assert!(
        err.contains(crate::engine::restart::restart_blocked()),
        "{err}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        pid_is_alive(pid),
        "refused signal must leave the unverified process alive"
    );
    assert_eq!(
        mgr.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .external_pid,
        Some(pid)
    );

    let calls_for_release = calls.clone();
    mgr.set_service_stop_hook(move || {
        calls_for_release.fetch_add(1, Ordering::SeqCst);
        let _ = crate::process::command("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        for _ in 0..50 {
            if !pid_is_alive(pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    });
    match mgr.start(
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
        &RuntimeConfig {
            mixed_port: free_port().unwrap(),
            ..RuntimeConfig::default()
        },
    ) {
        Ok(()) => {}
        Err(err) => assert!(
            !err.contains(crate::engine::restart::restart_blocked()),
            "{err}"
        ),
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(mgr
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .external_pid
        .is_none());
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

#[cfg(windows)]
#[test]
fn service_spawn_records_the_binary_the_service_actually_launches() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("engine-mihomo.exe");
    std::fs::write(&bin, b"not-a-real-core").unwrap();
    let mgr = CoreManager::new(bin.clone(), dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        readiness_timeout_secs: 30,
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let mut sleeper = crate::process::command("powershell")
        .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn sleeper");
    let pid = sleeper.id();
    let result = mgr.start_with_spawner(
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
        &RuntimeConfig {
            mixed_port: free_port().unwrap(),
            ..RuntimeConfig::default()
        },
        Box::new(move |_, _| Ok(pid)),
    );
    let recorded = result.as_ref().ok().and_then(|_| {
        mgr.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .external_binary
            .clone()
    });
    mgr.set_service_stop_hook(move || {
        let _ = crate::process::command("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        Ok(())
    });
    let _ = mgr.stop();
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    let expected = crate::service_client::pinned_core_path().unwrap_or(bin);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(recorded.unwrap(), expected);
}

/// Network-free integration: real mihomo, private ports and temporary files.
#[test]
#[ignore = "requires CROSSBOW_CORE_BIN"]
fn real_core_reload_preserves_pid_and_restores_rejected_config() {
    let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let bin = crate::engine::manager::tests::require_core_bin();
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(bin, dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let rt = RuntimeConfig {
        mixed_port: free_port().unwrap(),
        ..RuntimeConfig::default()
    };
    let base = "proxies: []\nrules: ['MATCH,DIRECT']\n";
    mgr.start(base, &rt).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while mgr.status() != CoreStatus::Running {
        assert!(
            Instant::now() < deadline,
            "core not ready: {:?}",
            mgr.status()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let pid = mgr.pid();
    let handle = mgr.controller().unwrap();
    let controller = crate::engine::api::Controller::from_handle(&handle);
    let old = mgr.current_config().unwrap();
    let new_config = old.replace("mode: rule", "mode: direct");
    assert_ne!(old, new_config);
    mgr.write_config_file(&new_config).unwrap();
    controller.reload_config(&mgr.config_path()).unwrap();
    mgr.replace_cached_config(new_config.clone());
    assert_eq!(mgr.pid(), pid);
    assert_eq!(mgr.controller(), Some(handle));
    assert_eq!(mgr.current_config(), Some(new_config.clone()));
    mgr.write_config_file("proxies: [invalid-proxy-entry]")
        .unwrap();
    assert!(controller.reload_config(&mgr.config_path()).is_err());
    assert_eq!(mgr.current_config(), Some(new_config));
    mgr.write_config_file(&old).unwrap();
    controller.reload_config(&mgr.config_path()).unwrap();
    mgr.replace_cached_config(old.clone());
    assert_eq!(mgr.pid(), pid);
    assert_eq!(mgr.current_config(), Some(old));
    assert!(mgr.stop());
}

/// 真实内核冒烟：CROSSBOW_CORE_BIN 指向 mihomo 时才运行。
/// 验证 启动 → Running → 混合端口可代理 → 停止 → Stopped。
#[test]
#[ignore = "requires CROSSBOW_CORE_BIN"]
fn real_core_lifecycle_and_proxy_roundtrip() {
    let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let bin = crate::engine::manager::tests::require_core_bin();
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(bin, dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let port = free_port().unwrap();
    let base = "proxies: []\nrules:\n  - MATCH,DIRECT\n".to_string();
    mgr.start(
        &base,
        &RuntimeConfig {
            mixed_port: port,
            ..RuntimeConfig::default()
        },
    )
    .unwrap();
    let mut running = false;
    for _ in 0..100 {
        if mgr.status() == CoreStatus::Running {
            running = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(running, "core never reached Running: {:?}", mgr.status());

    // 通过混合端口代理访问 generate_204，期望 204
    let out = Command::new("curl")
        .args([
            "-s",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "--max-time",
            "15",
            "-x",
            &format!("http://127.0.0.1:{port}"),
            "http://www.gstatic.com/generate_204",
        ])
        .output()
        .expect("curl");
    let code = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(code, "204", "proxy roundtrip failed: {code}");

    assert!(mgr.stop());
    assert_eq!(mgr.status(), CoreStatus::Stopped);
    #[cfg(unix)]
    {
        let decision = std::fs::read_to_string(dir.path().join("core-decision.log")).unwrap();
        assert!(decision.contains("outcome=Terminated"));
        let stdio = std::fs::read_to_string(dir.path().join("core-stdio.log")).unwrap();
        assert!(stdio.contains("Mihomo shutting down"));
    }
}

/// 回归：崩溃自动重启必须用本启动链缓存的内容重写 config.yaml。
/// 旧实现重启时原样复用磁盘文件——换引擎交错时会把新引擎的配置
/// 喂给旧内核（mihomo 拿到 sing-box JSON，控制器永不就绪）。
#[test]
#[ignore = "requires CROSSBOW_CORE_BIN"]
fn real_core_crash_restart_rewrites_config() {
    let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let bin = crate::engine::manager::tests::require_core_bin();
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(bin, dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let port = free_port().unwrap();
    let base = "proxies: []\nrules:\n  - MATCH,DIRECT\n".to_string();
    mgr.start(
        &base,
        &RuntimeConfig {
            mixed_port: port,
            ..RuntimeConfig::default()
        },
    )
    .unwrap();
    let mut running = false;
    for _ in 0..100 {
        if mgr.status() == CoreStatus::Running {
            running = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(running, "core never reached Running: {:?}", mgr.status());

    // 杀内核触发崩溃重启，再把磁盘配置篡改成垃圾——重启必须重写
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = inner.child.as_mut() {
            let _ = c.kill();
        }
    }
    let cfg_path = dir.path().join("config.yaml");
    std::fs::write(&cfg_path, "# TAMPERED\n").unwrap();

    let mut ok = false;
    for _ in 0..200 {
        let rewritten = std::fs::read_to_string(&cfg_path)
            .map(|c| c.contains("mixed-port") && !c.contains("TAMPERED"))
            .unwrap_or(false);
        if mgr.status() == CoreStatus::Running && rewritten {
            ok = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        ok,
        "restart should rewrite config and reach Running: {:?}",
        mgr.status()
    );
    mgr.stop();
    assert_eq!(mgr.status(), CoreStatus::Stopped);
}

/// 启动链集成：ensure_geo_files 的 sing-box 启动会先把受管 SRS 本地化，
/// 写进 config.yaml 的是 `type: local`，不是远程 URL。
#[cfg(unix)]
#[test]
fn start_attempt_localizes_singbox_rule_sets_before_writing_config() {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_valid_srs(version: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![b'S', b'R', b'S', version];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(payload).unwrap();
        out.extend_from_slice(&encoder.finish().unwrap());
        out
    }

    let dir = tempfile::tempdir().unwrap();
    let base = r#"
proxies:
  - name: HK-01
    type: ss
    server: 127.0.0.1
    port: 8388
    cipher: aes-128-gcm
    password: pw
rules:
  - GEOIP,CN,DIRECT
  - GEOSITE,cn,DIRECT
  - MATCH,HK-01
"#;
    let cfg = crossbow_core::convert_to_singbox(base, 7897, false, None).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let good_ip = make_valid_srs(2, &[0x01, 0x00, 0xff, 0x00]);
    let good_site = make_valid_srs(2, &[0x02, 0x00, 0xff, 0x00]);
    crate::engine::srs::prepare_singbox_rule_sets_with(dir.path(), &cfg, now, |url| {
        if url.ends_with("/geo/geoip/cn.srs") {
            Ok(good_ip.clone())
        } else {
            Ok(good_site.clone())
        }
    })
    .unwrap();

    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        readiness_timeout_secs: 1,
        ensure_geo_files: true,
        ..CoreOptions::default()
    });
    let mut sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = sleeper.id();
    let seen: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let seen_by_spawner = seen.clone();
    let spawner: CoreSpawner = Box::new(move |config_path, _| {
        *seen_by_spawner.lock().unwrap() = Some(std::fs::read_to_string(config_path).unwrap());
        Ok(pid)
    });
    let rt = RuntimeConfig {
        engine: crossbow_core::Engine::SingBox,
        mixed_port: free_port().unwrap(),
        ..RuntimeConfig::default()
    };
    mgr.start_attempt(&cfg, &rt, Some(spawner)).unwrap();
    let written = seen.lock().unwrap().clone().unwrap();
    let doc: serde_json::Value = serde_json::from_str(&written).unwrap();
    let defs = doc["route"]["rule_set"].as_array().unwrap();
    assert_eq!(defs.len(), 2);
    for def in defs {
        assert_eq!(def["type"], "local");
        let path = def["path"].as_str().unwrap();
        assert!(path.contains("rule-sets"), "{path}");
        assert!(Path::new(path).exists(), "{path}");
        assert!(def.get("url").is_none());
    }
    drop(mgr);
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

/// 服务回复停止成功，被跟踪的进程确实退出了：释放租约、清掉描述文件。
#[test]
fn service_stop_releases_a_lease_whose_process_has_exited() {
    let (dir, manager) = stop_manager_with_lease(exited_test_pid());
    assert!(Shared::descriptor_path(dir.path()).exists());
    manager.set_service_stop_hook(|| Ok(()));

    assert!(manager.stop());

    assert_eq!(manager.status(), CoreStatus::Stopped);
    assert_eq!(manager.pid(), None);
    assert!(!Shared::descriptor_path(dir.path()).exists());
}

/// 服务回复成功，但被跟踪的进程还在：保留租约和描述文件，如实报告没能确认退出。
/// 租约不带二进制身份，常规终止路径不会给这个活进程发信号。
#[test]
fn service_stop_keeps_the_lease_while_the_tracked_process_is_alive() {
    let pid = std::process::id();
    let (dir, manager) = stop_manager_with_lease(pid);
    manager
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .external_binary = None;
    let descriptor = std::fs::read(Shared::descriptor_path(dir.path())).unwrap();
    manager.set_service_stop_hook(|| Ok(()));

    assert!(!manager.stop());

    assert!(matches!(manager.status(), CoreStatus::Crashed(_)));
    assert_eq!(manager.pid(), Some(pid));
    assert_eq!(
        std::fs::read(Shared::descriptor_path(dir.path())).unwrap(),
        descriptor
    );
}

/// 服务回复成功时还挂着本地子进程：照常收走，不能留成没人管的进程。
#[test]
fn service_stop_still_reaps_a_local_child() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().into());
    let sleeper = spawn_sleeper();
    let pid = sleeper.id();
    assert!(pid_is_alive(pid));
    manager
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .child = Some(sleeper);
    manager.set_service_stop_hook(|| Ok(()));

    assert!(manager.stop());

    assert_eq!(manager.status(), CoreStatus::Stopped);
    assert_eq!(manager.pid(), None);
    assert!(!pid_is_alive(pid), "local child was left running");
}

/// 那个 PID 已经分给了别的程序：原来的进程视作已退出，别的程序不受影响。
#[test]
fn service_stop_releases_a_lease_whose_pid_was_reused() {
    let mut sleeper = spawn_sleeper();
    let pid = sleeper.id();
    let (_dir, manager) = stop_manager_with_lease(pid);
    manager.set_service_stop_hook(|| Ok(()));

    assert!(manager.stop());

    assert_eq!(manager.status(), CoreStatus::Stopped);
    assert_eq!(manager.pid(), None);
    assert!(pid_is_alive(pid), "an unrelated process was signalled");
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

/// 本地 child 与 external lease 同时存在时，两者都要尝试收掉；
/// 无法确认 external 时保留租约描述，不能静默丢掉。
#[test]
fn stop_reaps_local_child_and_preserves_unverified_external_lease() {
    let pid = std::process::id();
    let (dir, manager) = stop_manager_with_lease(pid);
    manager
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .external_binary = None;
    let sleeper = spawn_sleeper();
    let child_pid = sleeper.id();
    manager
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .child = Some(sleeper);

    assert!(!manager.stop());

    assert!(matches!(manager.status(), CoreStatus::Crashed(_)));
    assert_eq!(manager.pid(), Some(pid));
    assert!(!pid_is_alive(child_pid), "local child was left running");
    assert!(Shared::descriptor_path(dir.path()).exists());
}

/// 服务那边没有内核可停（普通内核）：照常走本地终止路径。
#[test]
fn unavailable_service_stop_falls_back_to_the_regular_path() {
    let (dir, manager) = stop_manager_with_lease(exited_test_pid());
    manager.set_service_stop_hook(|| Err("no core".into()));

    assert!(manager.stop());

    assert_eq!(manager.status(), CoreStatus::Stopped);
    assert_eq!(manager.pid(), None);
    assert!(!Shared::descriptor_path(dir.path()).exists());
}

fn read_controller_port(config_path: &Path) -> u16 {
    let raw = std::fs::read_to_string(config_path).unwrap();
    let doc: serde_yaml::Value = serde_yaml::from_str(&raw).unwrap();
    doc["external-controller"]
        .as_str()
        .expect("external-controller missing from config")
        .parse::<std::net::SocketAddr>()
        .expect("external-controller should be socket addr")
        .port()
}

#[test]
fn service_start_retries_with_fresh_port_on_controller_port_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(std::env::current_exe().unwrap(), dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        readiness_timeout_secs: 1,
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let mut sleeper = spawn_sleeper();
    let pid = sleeper.id();
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ports = Arc::new(Mutex::new(Vec::<u16>::new()));
    let blocker = Arc::new(Mutex::new(None::<std::net::TcpListener>));

    let attempts_cb = attempts.clone();
    let ports_cb = ports.clone();
    let blocker_cb = blocker.clone();
    let spawner: CoreSpawner = Box::new(move |config_path, _| {
        let attempt = attempts_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let port = read_controller_port(config_path);
        ports_cb.lock().unwrap().push(port);
        let listener = std::net::TcpListener::bind(("127.0.0.1", port))
            .expect("reservation must be released before calling service spawner");
        if attempt == 1 {
            *blocker_cb.lock().unwrap() = Some(listener);
            return Err(format!(
                "controller port 127.0.0.1:{port} unavailable: address in use"
            ));
        }
        drop(listener);
        Ok(pid)
    });

    mgr.start_with_spawner(
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
        &RuntimeConfig {
            mixed_port: free_port().unwrap(),
            ..RuntimeConfig::default()
        },
        spawner,
    )
    .unwrap();

    let seen = ports.lock().unwrap().clone();
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(seen.len(), 2);
    assert_ne!(seen[0], seen[1]);
    let ctrl = mgr.controller().unwrap();
    assert_eq!(ctrl.endpoint, ControllerEndpoint::Tcp { port: seen[1] });
    assert_eq!(ctrl.expected_pid, Some(pid));
    assert_eq!(Shared::read_descriptor(dir.path()).unwrap().port, seen[1]);

    drop(blocker);
    drop(mgr);
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

#[test]
fn service_start_reports_crashed_after_exhausting_controller_port_retries() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(std::env::current_exe().unwrap(), dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        readiness_timeout_secs: 1,
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attempts_cb = attempts.clone();
    let spawner: CoreSpawner = Box::new(move |_, _| {
        attempts_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err("controller port 127.0.0.1:19999 unavailable: address in use".into())
    });

    let err = mgr.start_with_spawner(
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
        &RuntimeConfig {
            mixed_port: free_port().unwrap(),
            ..RuntimeConfig::default()
        },
        spawner,
    );
    assert!(err.is_err());
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(matches!(mgr.status(), CoreStatus::Crashed(_)));
    assert!(
        mgr.controller().is_none(),
        "failed service start must not retain an unlaunched controller handle"
    );
}

#[test]
fn service_start_does_not_retry_non_port_conflict_errors() {
    for error in [
        "service rejected config",
        "controller port 127.0.0.1:19999 unavailable；清理尚未完成：failed",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mgr = CoreManager::new(std::env::current_exe().unwrap(), dir.path().to_path_buf());
        mgr.set_options(CoreOptions {
            readiness_timeout_secs: 1,
            ensure_geo_files: false,
            ..CoreOptions::default()
        });
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_cb = attempts.clone();
        let err_msg = error.to_string();
        let spawner: CoreSpawner = Box::new(move |_, _| {
            attempts_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(err_msg.clone())
        });

        let result = mgr.start_with_spawner(
            "proxies: []\nrules:\n  - MATCH,DIRECT\n",
            &RuntimeConfig {
                mixed_port: free_port().unwrap(),
                ..RuntimeConfig::default()
            },
            spawner,
        );
        assert!(result.is_err(), "expected error for {error}");
        assert_eq!(
            attempts.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "should not retry for {error}"
        );
        assert!(matches!(mgr.status(), CoreStatus::Crashed(_)));
        assert!(
            mgr.controller().is_none(),
            "failed service start must not retain an unlaunched controller handle for {error}"
        );
    }
}
