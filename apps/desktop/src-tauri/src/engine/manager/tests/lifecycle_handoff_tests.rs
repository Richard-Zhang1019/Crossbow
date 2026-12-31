use super::*;
#[cfg(unix)]
use std::io::Write;

/// 收养场景：无 Child 只有 external_pid，stop() 应能收走外部内核。
#[cfg(unix)] // Uses /bin/sleep and the Unix external-pid lifecycle.
#[test]
fn stop_kills_adopted_external_core() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let mut sleeper = Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .expect("spawn sleeper");
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.detached = true;
        inner.status = CoreStatus::Running;
        inner.controller = Some(ControllerHandle::tcp(1, "x", 0));
        inner.external_pid = Some(sleeper.id());
        inner.external_binary = Some(PathBuf::from("/bin/sleep"));
    }
    let pid = sleeper.id();
    assert_eq!(mgr.pid(), Some(pid));
    // A real adopted core is reaped by its original parent/launchd. Reap
    // concurrently so an exited zombie is not mistaken for a live core.
    let reaper = std::thread::spawn(move || sleeper.wait());
    assert!(mgr.stop());
    let _ = reaper.join().unwrap();
    assert!(!kill_pid_probe(pid), "external core should be dead");
    assert!(!Shared::descriptor_path(dir.path()).exists());
}

/// 交接语义：detached 后管理器 Drop 不得杀内核，且描述符已写。
#[cfg(unix)] // Uses /bin/sleep and kill(1) to probe detached children.
#[test]
fn detach_survives_manager_drop() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let sleeper = Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .expect("spawn sleeper");
    let child_pid = sleeper.id();
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.detached = true;
        inner.status = CoreStatus::Running;
        inner.controller = Some(ControllerHandle::tcp(19099, "sec", 0));
        inner.child = Some(sleeper); // 所有权交给管理器
    }
    mgr.detach();
    drop(mgr); // 触发 Shared::Drop
    std::thread::sleep(Duration::from_millis(300));
    let alive = Command::new("kill")
        .arg("-0")
        .arg(child_pid.to_string())
        .output();
    assert!(
        alive.unwrap().status.success(),
        "detached core must survive drop"
    );
    assert!(
        Shared::descriptor_path(dir.path()).exists(),
        "descriptor written"
    );
    let _ = Command::new("kill")
        .arg("-9")
        .arg(child_pid.to_string())
        .output();
}

/// 轻量关窗只在没有主窗口期间交接内核；窗口回来后崩溃自愈与 TUN 自检必须恢复。
#[cfg(unix)] // Uses /bin/sleep as the owned core.
#[test]
fn resume_ownership_restores_restart_and_tun_watch_after_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = sleeper.id();
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.status = CoreStatus::Running;
        inner.controller = Some(ControllerHandle::tcp(19099, "sec", 0));
        inner.child = Some(sleeper);
    }
    assert!(mgr.shared.inner.lock().unwrap().restartable(Some(pid)));
    assert_eq!(mgr.detach(), Some(pid));
    {
        let inner = mgr.shared.inner.lock().unwrap();
        assert!(!inner.restartable(Some(pid)), "交接期间不拉起替代进程");
        #[cfg(target_os = "macos")]
        assert!(!current_tun_child(&inner, pid), "交接期间不做 TUN 自检");
        #[cfg(target_os = "macos")]
        assert!(same_tun_child(&inner, pid), "监视不因交接而结束");
    }
    mgr.resume_ownership();
    {
        let inner = mgr.shared.inner.lock().unwrap();
        assert!(inner.restartable(Some(pid)), "窗口回来后崩溃自愈恢复");
        #[cfg(target_os = "macos")]
        assert!(current_tun_child(&inner, pid), "窗口回来后 TUN 自检恢复");
    }
    // 交还子进程并结束，避免测试留下 30s 的 sleep。
    let mut child = mgr
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .child
        .take()
        .unwrap();
    let _ = child.kill();
    let _ = child.wait();
}

/// 收养的外部内核与服务托管内核没有子进程句柄，交接标志不属于窗口生命周期。
#[test]
fn resume_ownership_leaves_cores_without_a_child_handle_detached() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.status = CoreStatus::Running;
        inner.detached = true;
        inner.external_pid = Some(std::process::id());
    }
    mgr.resume_ownership();
    assert!(mgr.shared.inner.lock().unwrap().detached);
}

/// 探测或下载期间换了内核：旧批次的失败收尾不得误杀新进程，也不改它的状态。
#[cfg(unix)] // Uses /bin/sleep as the replacement core.
#[test]
fn failed_start_cleanup_leaves_a_replacement_core_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let recorded = statuses.clone();
    mgr.set_callback(Arc::new(move |status| {
        recorded.lock().unwrap().push(status.clone());
    }));
    let replacement = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let new_pid = replacement.id();
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.status = CoreStatus::Starting;
        inner.child = Some(replacement);
    }
    let old_pid = new_pid.wrapping_add(1);
    assert!(!fail_batch(
        &mgr.shared,
        Some(old_pid),
        mgr.current_generation(),
        "old batch failed".into()
    ));
    {
        let inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(inner.status, CoreStatus::Starting, "新批次的状态不被覆盖");
        assert!(kill_pid_probe(new_pid), "新批次的进程不能被误杀");
    }
    assert!(statuses.lock().unwrap().is_empty(), "旧批次不再投递回调");
    let mut child = mgr
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .child
        .take()
        .unwrap();
    let _ = child.kill();
    let _ = child.wait();
}

/// 仍是本批次：收走失败的子进程并上报一次 Crashed。
#[cfg(unix)] // Uses /bin/sleep as the failed core.
#[test]
fn failed_start_cleanup_kills_and_reports_the_failed_core() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let recorded = statuses.clone();
    mgr.set_callback(Arc::new(move |status| {
        recorded.lock().unwrap().push(status.clone());
    }));
    let sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = sleeper.id();
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.status = CoreStatus::Starting;
        inner.child = Some(sleeper);
    }
    let generation_before = mgr.current_generation();
    assert!(fail_batch(
        &mgr.shared,
        Some(pid),
        generation_before,
        "boom".into()
    ));
    assert!(mgr.current_generation() > generation_before);
    {
        let inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        assert!(inner.child.is_none(), "失败的子进程已被收走");
        assert_eq!(inner.status, CoreStatus::Crashed("boom".into()));
    }
    assert!(!kill_pid_probe(pid), "失败的子进程已结束");
    assert_eq!(
        *statuses.lock().unwrap(),
        vec![CoreStatus::Crashed("boom".into())]
    );
}

/// stop() 已置位：收尾归 stop() 负责，迟到的失败不重复上报。
#[cfg(unix)] // Uses /bin/sleep as the stopping core.
#[test]
fn failed_start_cleanup_yields_to_an_in_progress_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let recorded = statuses.clone();
    mgr.set_callback(Arc::new(move |status| {
        recorded.lock().unwrap().push(status.clone());
    }));
    let sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = sleeper.id();
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopping = true;
        inner.child = Some(sleeper);
    }
    assert!(!fail_batch(
        &mgr.shared,
        Some(pid),
        mgr.current_generation(),
        "late failure".into()
    ));
    assert!(kill_pid_probe(pid), "由 stop() 负责终止");
    assert!(statuses.lock().unwrap().is_empty());
    let mut child = mgr
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .child
        .take()
        .unwrap();
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn dispatch_drops_a_crash_superseded_by_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let recorded = statuses.clone();
    mgr.set_callback(Arc::new(move |status| {
        recorded.lock().unwrap().push(status.clone());
    }));

    mgr.shared.notify(CoreStatus::Stopped);
    statuses.lock().unwrap().clear();
    mgr.shared
        .dispatch(&CoreStatus::Crashed("late failure".into()));

    assert!(
        statuses.lock().unwrap().is_empty(),
        "a stale crash must not reach callbacks after stop"
    );
}

/// 安全模式接管崩溃后不再按原配置自动重启；下一次显式启动清除这个暂停。
#[cfg(unix)]
#[test]
fn suspended_auto_restart_is_cleared_by_the_next_explicit_start() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        readiness_timeout_secs: 1,
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    mgr.suspend_auto_restart();
    assert!(mgr.shared.inner.lock().unwrap().restart_suspended);
    let mut sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = sleeper.id();
    mgr.start_with_spawner(
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
        &RuntimeConfig {
            mixed_port: free_port().unwrap(),
            ..RuntimeConfig::default()
        },
        Box::new(move |_, _| Ok(pid)),
    )
    .unwrap();
    assert!(
        !mgr.shared.inner.lock().unwrap().restart_suspended,
        "显式启动后自动重启恢复"
    );
    // 服务托管形态没有子进程句柄，测试替身由这里直接结束。
    drop(mgr);
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

#[cfg(target_os = "macos")]
#[test]
fn privileged_scripts_compile_without_executing_authorization() {
    let dir = tempfile::tempdir().unwrap();
    for (index, command) in ["kill -9 123", "printf '\"quoted\" \\ path'"]
        .iter()
        .enumerate()
    {
        let script = privileged_shell_script(command);
        let output = Command::new("/usr/bin/osacompile")
            .arg("-e")
            .arg(&script)
            .arg("-o")
            .arg(dir.path().join(format!("{index}.scpt")))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(unix)]
#[test]
fn update_handoff_adopts_and_preserves_actual_binary_across_generations() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buffer = [0; 2048];
        let _ = stream.read(&mut buffer).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .unwrap();
    });
    let previous = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let snapshot = "mode: rule\n".to_string();
    std::fs::write(previous.config_path(), &snapshot).unwrap();
    *previous
        .shared
        .config_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(snapshot.clone());
    let sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = sleeper.id();
    {
        let mut inner = previous
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner.child = Some(sleeper);
        inner.status = CoreStatus::Running;
        inner.controller = Some(ControllerHandle::tcp(port, "test-secret", 0));
    }
    assert_eq!(previous.prepare_handoff().unwrap(), Some(pid));
    let replacement = CoreManager::new(PathBuf::from("/bin/false"), dir.path().to_path_buf());
    assert!(replacement.adopt_external(noop_death()));
    server.join().unwrap();
    assert_eq!(replacement.current_config(), Some(snapshot));
    let reloaded = "mode: direct\n".to_string();
    replacement.write_config_file(&reloaded).unwrap();
    replacement.replace_cached_config(reloaded.clone());
    let reloaded_desc = Shared::read_descriptor(dir.path()).unwrap();
    assert_eq!(reloaded_desc.config, None);
    assert_eq!(reloaded_desc.config_sha256, Some(config_sha256(&reloaded)));
    assert_eq!(replacement.binary_path(), PathBuf::from("/bin/sleep"));
    assert_eq!(replacement.prepare_handoff().unwrap(), Some(pid));
    let record = Shared::read_descriptor(dir.path()).unwrap();
    assert_eq!(record.binary_path, Some(PathBuf::from("/bin/sleep")));
    assert_eq!(record.pid, pid);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(Shared::descriptor_path(dir.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let mut child = previous
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .child
        .take()
        .unwrap();
    drop(previous);
    let reaper = std::thread::spawn(move || child.wait());
    assert!(replacement.stop());
    let _ = reaper.join().unwrap();
    assert!(!Shared::descriptor_path(dir.path()).exists());
}

/// 服务租约没有进程身份时，退出恢复不得猜测身份或探测控制器。
#[test]
fn failed_exit_resume_preserves_unverified_service_lease() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().into());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    {
        let mut inner = manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner.external_pid = Some(std::process::id());
        inner.external_binary = None;
        inner.stopping = true;
    }
    {
        let _lifecycle = manager
            .shared
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        manager.resume_after_failed_stop(Some(ControllerHandle::tcp(
            listener.local_addr().unwrap().port(),
            "secret",
            0,
        )));
    }
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    let mut inner = manager
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert_eq!(inner.external_pid, Some(std::process::id()));
    assert!(inner.external_binary.is_none());
    assert!(inner.controller.is_none());
    assert!(inner.stopping);
    inner.external_pid = None;
}

/// 停止授权取消后恢复控制连接，且恢复过程不再次发送停止请求。
#[cfg(unix)]
#[test]
fn failed_exit_stop_resumes_authenticated_core_without_another_kill() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buffer = [0; 2048];
        let size = stream.read(&mut buffer).unwrap();
        assert!(String::from_utf8_lossy(&buffer[..size])
            .to_lowercase()
            .contains("authorization: bearer test-secret"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .unwrap();
    });
    let manager = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = child.id();
    let reaper = std::thread::spawn(move || child.wait());
    // 模拟停止授权被取消后留下的状态，恢复只能探测，不能再次杀进程。
    {
        let mut inner = manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner.external_pid = Some(pid);
        inner.external_binary = Some(PathBuf::from("/bin/sleep"));
        inner.stopping = true;
        inner.status = CoreStatus::Crashed("cancelled".into());
    }
    {
        let _lifecycle = manager
            .shared
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        manager.resume_after_failed_stop(Some(ControllerHandle::tcp(port, "test-secret", 0)));
    }
    server.join().unwrap();
    let resumed = manager.controller().unwrap();
    assert_eq!(resumed.endpoint, ControllerEndpoint::Tcp { port });
    assert_eq!(resumed.secret, "test-secret");
    assert_eq!(manager.status(), CoreStatus::Running);
    assert!(
        !manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stopping
    );
    assert!(pid_is_alive(pid));
    assert!(manager.stop());
    reaper.join().unwrap().unwrap();
}

#[cfg(unix)]
#[test]
fn failed_handoff_keeps_core_owned() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    {
        let mut inner = manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner.child = Some(sleeper);
        inner.status = CoreStatus::Running;
        inner.controller = Some(ControllerHandle::tcp(19099, "test-secret", 0));
    }
    std::fs::create_dir(Shared::descriptor_path(dir.path())).unwrap();
    assert!(manager.prepare_handoff().is_err());
    assert!(
        !manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detached
    );
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "failed write must remove temporary files"
    );
    assert!(manager.stop());
}

#[cfg(unix)]
#[test]
fn unknown_live_identity_is_not_reported_as_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(PathBuf::from("/bin/sleep"), dir.path().to_path_buf());
    let mut sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let missing = dir.path().join("unavailable-identity");
    manager
        .shared
        .write_descriptor(
            sleeper.id(),
            &ControllerEndpoint::Tcp { port: 19099 },
            "test-secret",
            &missing,
        )
        .unwrap();
    {
        let mut inner = manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner.external_pid = Some(sleeper.id());
        inner.external_binary = Some(missing);
        inner.status = CoreStatus::Running;
    }
    assert!(!manager.stop());
    assert!(Shared::descriptor_path(dir.path()).exists());
    assert!(
        kill_pid_probe(sleeper.id()),
        "identity uncertainty must not send a signal"
    );
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    drop(manager);
}

#[test]
fn updater_recovery_accepts_only_our_exact_temporary_bundle_mapping() {
    let root = Path::new("/private/tmp/test-root");
    let expected = Path::new("/Applications/Crossbow.app/Contents/MacOS/mihomo");
    assert!(updater_text_path(
        &root.join("tauri_updated_apppJ3JJE/Contents/MacOS/mihomo"),
        expected,
        root
    ));
    assert!(updater_text_path(
        &root.join("tauri_current_appRu7F6K/current_app/Contents/MacOS/mihomo"),
        expected,
        root
    ));
    for bad in [
        "other/current_app/Contents/MacOS/mihomo",
        "tauri_updated_app/Contents/MacOS/mihomo",
        "tauri_updated_appABC/other/Contents/MacOS/mihomo",
        "tauri_updated_appABC/Contents/MacOS/sleep",
        "tauri_updated_appABC/Contents/MacOS/mihomo/extra",
        "../tauri_updated_appABC/Contents/MacOS/mihomo",
        "tauri_current_app/current_app/Contents/MacOS/mihomo",
        "tauri_current_appABC/other/Contents/MacOS/mihomo",
        "tauri_current_appABC/current_app/Contents/MacOS/sleep",
        "tauri_current_appABC/current_app/Contents/MacOS/mihomo/extra",
        "../tauri_current_appABC/current_app/Contents/MacOS/mihomo",
    ] {
        assert!(!updater_text_path(&root.join(bad), expected, root), "{bad}");
    }
    assert!(!updater_text_path(
        Path::new("/other/tauri_current_appABC/current_app/Contents/MacOS/mihomo"),
        expected,
        root
    ));
    assert!(!updater_text_path(
        &root.join("tauri_current_appABC/current_app/Contents/MacOS/mihomo"),
        Path::new("/other/mihomo"),
        root
    ));
}

#[test]
fn cold_restart_does_not_invent_a_running_core() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(dir.path().join("missing"), dir.path().to_path_buf());
    assert_eq!(manager.prepare_handoff().unwrap(), None);
    assert!(!Shared::descriptor_path(dir.path()).exists());
}

/// 真实内核崩溃自动恢复：Running 中强杀子进程 → 应自动回到 Running。
#[test]
#[ignore = "requires CROSSBOW_CORE_BIN"]
fn real_core_crash_auto_recovers() {
    let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let bin = crate::engine::manager::tests::require_core_bin();
    let dir = tempfile::tempdir().unwrap();
    let mgr = CoreManager::new(bin, dir.path().to_path_buf());
    mgr.set_options(CoreOptions {
        readiness_timeout_secs: 10,
        ensure_geo_files: false,
        ..CoreOptions::default()
    });
    mgr.start(
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
        &RuntimeConfig {
            mixed_port: free_port().unwrap(),
            ..RuntimeConfig::default()
        },
    )
    .unwrap();
    let wait_status = |mgr: &CoreManager, want: &dyn Fn(&CoreStatus) -> bool| {
        for _ in 0..150 {
            if want(&mgr.status()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    };
    assert!(wait_status(&mgr, &|s| *s == CoreStatus::Running));

    // 模拟崩溃：强杀管理器自己的子进程（不能按名字找，会误伤其他实例）
    {
        let mut inner = mgr.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .child
            .as_mut()
            .expect("core child")
            .kill()
            .expect("kill core child");
    }

    // 应先观察到 Crashed，随后自动重启回到 Running
    assert!(
        wait_status(&mgr, &|s| matches!(s, CoreStatus::Crashed(_))),
        "no Crashed observed"
    );
    assert!(
        wait_status(&mgr, &|s| *s == CoreStatus::Running),
        "did not recover to Running: {:?}",
        mgr.status()
    );
    mgr.stop();
    assert_eq!(mgr.status(), CoreStatus::Stopped);
}

#[test]
fn english_errors_contain_no_cjk_characters() {
    let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    crossbow_core::i18n::with_lang(crossbow_core::i18n::Lang::En, || {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("geoip.metadb");
        let err = install_geo_file_with(&dest, &|| 0, &|| {
            Err((
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "busy"),
                1,
            ))
        })
        .unwrap_err();
        assert!(
            !has_cjk(&err),
            "expected English-only error without CJK characters, got: {err}"
        );
    });
}

#[test]
fn wait_ready_aborts_immediately_on_rejected_probe() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = AtomicUsize::new(0);
    let started = Instant::now();
    let ready = wait_ready_with(
        Duration::from_secs(5),
        || false,
        || false,
        || {
            calls.fetch_add(1, Ordering::SeqCst);
            crate::engine::api::VersionProbeStatus::Rejected
        },
    );
    assert!(!ready);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn named_pipe_binary_verified_requires_confirmed_image_match() {
    use crate::engine::manager::lifecycle::named_pipe_binary_verified;
    let bin = Path::new("/tmp/mihomo");
    assert!(named_pipe_binary_verified(Some(bin), |_| Some(true)));
    assert!(!named_pipe_binary_verified(Some(bin), |_| Some(false)));
    assert!(!named_pipe_binary_verified(Some(bin), |_| None));
    assert!(!named_pipe_binary_verified(None, |_| Some(true)));
}

#[cfg(windows)]
#[test]
fn windows_adopt_external_verifies_named_pipe_server_pid_and_rejects_impostor() {
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FlushFileBuffers, ReadFile, WriteFile, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    let pipe_name = format!(r"\\.\pipe\crossbow-adopt-{}", uuid::Uuid::new_v4().simple());
    let wide: Vec<u16> = std::ffi::OsStr::new(&pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let pipe = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            4096,
            4096,
            0,
            std::ptr::null(),
        )
    };
    assert!(pipe != INVALID_HANDLE_VALUE && !pipe.is_null());
    let stop = Arc::new(AtomicBool::new(false));
    let stop_loop = stop.clone();
    let pipe_addr = pipe as usize;
    let server = std::thread::spawn(move || {
        let pipe = pipe_addr as windows_sys::Win32::Foundation::HANDLE;
        while !stop_loop.load(Ordering::Acquire) {
            let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
            if connected != 0
                || std::io::Error::last_os_error().raw_os_error()
                    == Some(ERROR_PIPE_CONNECTED as i32)
            {
                if stop_loop.load(Ordering::Acquire) {
                    unsafe {
                        let _ = DisconnectNamedPipe(pipe);
                    }
                    break;
                }
                let mut buf = [0u8; 512];
                let mut n: u32 = 0;
                let ok = unsafe {
                    ReadFile(
                        pipe,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut n,
                        std::ptr::null_mut(),
                    )
                };
                if ok != 0 && n > 0 {
                    let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{\"version\":\"v1.19.32\"}";
                    let mut written: u32 = 0;
                    unsafe {
                        let _ = WriteFile(
                            pipe,
                            reply.as_ptr(),
                            reply.len() as u32,
                            &mut written,
                            std::ptr::null_mut(),
                        );
                        let _ = FlushFileBuffers(pipe);
                    }
                }
                unsafe {
                    let _ = DisconnectNamedPipe(pipe);
                }
            } else {
                break;
            }
        }
        unsafe {
            let _ = CloseHandle(pipe);
        }
    });

    let endpoint = ControllerEndpoint::NamedPipe {
        name: pipe_name.clone(),
    };

    // 1. Matching PID + matching binary image -> adopted with expected_pid recorded.
    let dir_ok = tempfile::tempdir().unwrap();
    let current_exe = std::env::current_exe().unwrap();
    let current_pid = std::process::id();
    let mgr_ok = CoreManager::new(current_exe.clone(), dir_ok.path().to_path_buf());
    mgr_ok
        .shared
        .write_descriptor(current_pid, &endpoint, "secret", &current_exe)
        .unwrap();
    assert!(mgr_ok.adopt_external(noop_death()));
    assert_eq!(mgr_ok.controller().unwrap().expected_pid, Some(current_pid));
    // Avoid killing the test runner itself on Drop.
    mgr_ok.shared.inner.lock().unwrap().detached = true;

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let ps_exe =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

    // 2. Impostor pipe (served by current_pid, descriptor points to child_pid) -> rejected.
    let dir_impostor = tempfile::tempdir().unwrap();
    let sleeper = ChildGuard(
        crate::process::command(&ps_exe)
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let child_pid = sleeper.0.id();
    assert_eq!(process_matches_binary(child_pid, &ps_exe), Some(true));
    let mgr_impostor = CoreManager::new(ps_exe.clone(), dir_impostor.path().to_path_buf());
    mgr_impostor
        .shared
        .write_descriptor(child_pid, &endpoint, "secret", &ps_exe)
        .unwrap();
    assert!(!mgr_impostor.adopt_external(noop_death()));
    assert!(mgr_impostor.controller().is_none());
    assert!(!Shared::descriptor_path(dir_impostor.path()).exists());
    drop(sleeper);

    // 3. Missing pipe -> rejected and descriptor removed.
    let dir_missing = tempfile::tempdir().unwrap();
    let sleeper2 = ChildGuard(
        crate::process::command(&ps_exe)
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let child_pid2 = sleeper2.0.id();
    let missing_ep = ControllerEndpoint::NamedPipe {
        name: format!(
            r"\\.\pipe\crossbow-missing-{}",
            uuid::Uuid::new_v4().simple()
        ),
    };
    let mgr_missing = CoreManager::new(ps_exe.clone(), dir_missing.path().to_path_buf());
    mgr_missing
        .shared
        .write_descriptor(child_pid2, &missing_ep, "secret", &ps_exe)
        .unwrap();
    assert!(!mgr_missing.adopt_external(noop_death()));
    assert!(mgr_missing.controller().is_none());
    assert!(!Shared::descriptor_path(dir_missing.path()).exists());
    drop(sleeper2);

    // Unblock and join pipe server cleanly.
    stop.store(true, Ordering::Release);
    let wake = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if wake != INVALID_HANDLE_VALUE && !wake.is_null() {
        unsafe {
            let _ = CloseHandle(wake);
        }
    }
    server.join().unwrap();
}
