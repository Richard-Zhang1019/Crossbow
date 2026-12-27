use super::*;
use std::io::Write;

#[test]
fn startup_error_classification_does_not_depend_on_localized_text() {
    let error = CoreStartError::port_unavailable(7897, "arbitrary bind detail".into());
    let wire = serde_json::to_value(error).unwrap();
    assert_eq!(wire["kind"], "portUnavailable");
    assert_eq!(wire["port"], 7897);
    assert_eq!(wire["message"], "arbitrary bind detail");
    let other = serde_json::to_value(CoreStartError::from("无法绑定 is only detail here")).unwrap();
    assert_eq!(other["kind"], "startFailed");
    assert!(other["port"].is_null());
}

/// PID 0 是进程组，溢出成负数会命中无关进程；两者都必须拒绝，
/// 而当前进程自身必须存活。
#[test]
fn pid_liveness_rejects_invalid_pids_and_accepts_self() {
    assert!(!pid_is_alive(0));
    assert!(!pid_is_alive(u32::MAX));
    assert!(!pid_is_alive(i32::MAX as u32 + 1));
    assert!(pid_is_alive(std::process::id()));
}

/// app.pid 只能相信「同一 GUI 可执行文件」这一身份，不能只信 PID。
#[test]
fn gui_identity_rejects_self_and_matches_moved_app_path() {
    assert!(!pid_is_crossbow_gui(0));
    assert!(!pid_is_crossbow_gui(std::process::id()));

    let exe = std::env::current_exe().unwrap();
    assert!(is_crossbow_gui_path(&exe, &exe));
    let moved = PathBuf::from("/moved/Crossbow.app/Contents/MacOS").join(exe.file_name().unwrap());
    assert!(
        is_crossbow_gui_path(&moved, &exe),
        "moved app with the same executable name must be recognized"
    );
    assert!(!is_crossbow_gui_path(
        Path::new("/usr/bin/some-unrelated-program"),
        &exe
    ));
}

/// netstat 解析必须按列与精确端口匹配：:789 不能命中 :7890，
/// 远端地址列与 ESTABLISHED 状态同样不能算监听者。
#[test]
fn netstat_parser_matches_exact_port_and_listening_state() {
    let text = r#"
  Proto  Local Address          Foreign Address        State           PID
  TCP    127.0.0.1:7890         127.0.0.1:0            LISTENING       111
  TCP    0.0.0.0:7890           0.0.0.0:0              LISTENING       222
  TCP    [::]:7890              [::]:0                 LISTENING       333
  TCP    127.0.0.1:78901        127.0.0.1:0            LISTENING       444
  TCP    127.0.0.1:17890        127.0.0.1:7890         ESTABLISHED     555
  TCP    127.0.0.1:789          127.0.0.1:0            LISTENING       666
  UDP    0.0.0.0:7890           *:*                                    777
"#;
    assert_eq!(
        parse_netstat_listening_pids(text, 7890),
        vec![111, 222, 333]
    );
}

/// 第一个同文件名候选返回 None 时不能提前放弃：必须继续核验后续
/// binaries/tun-binaries 等同名候选，直到持句柄验证成功。
#[test]
fn cleanup_tries_every_same_name_candidate_until_verified() {
    use std::cell::RefCell;

    let candidates = vec![
        PathBuf::from("/app/Contents/MacOS/mihomo.exe"),
        PathBuf::from("/data/binaries/mihomo.exe"),
        PathBuf::from("/data/tun-binaries/v1/mihomo.exe"),
    ];
    let attempted = RefCell::new(Vec::new());
    let terminator = |pid: u32, candidate: &Path| {
        assert_eq!(pid, 42);
        attempted.borrow_mut().push(candidate.to_path_buf());
        if candidate == Path::new("/data/binaries/mihomo.exe") {
            Some(true)
        } else {
            None
        }
    };

    assert_eq!(
        terminate_matching_candidates(42, "mihomo.exe", &candidates, &terminator),
        CandidateTermination::Terminated
    );
    assert_eq!(
        attempted.into_inner(),
        vec![
            PathBuf::from("/app/Contents/MacOS/mihomo.exe"),
            PathBuf::from("/data/binaries/mihomo.exe"),
        ]
    );
}

/// 所有同文件名候选都未通过路径验证时才是 Unverified；不能误报为
/// 外部进程，也不能只核验第一个就下结论。
#[test]
fn cleanup_reports_unverified_after_all_same_name_candidates_fail() {
    use std::cell::Cell;

    let candidates = vec![
        PathBuf::from("/app/Contents/MacOS/mihomo.exe"),
        PathBuf::from("/data/binaries/mihomo.exe"),
        PathBuf::from("/data/tun-binaries/v1/mihomo.exe"),
    ];
    let calls = Cell::new(0);
    let terminator = |_pid: u32, _candidate: &Path| {
        calls.set(calls.get() + 1);
        None
    };

    assert_eq!(
        terminate_matching_candidates(42, "mihomo.exe", &candidates, &terminator),
        CandidateTermination::Unverified
    );
    assert_eq!(calls.get(), 3);
}

/// 文件名完全不在候选集中才是外部进程，且不得调用终止器。
#[test]
fn cleanup_reports_external_without_touching_terminator() {
    use std::cell::Cell;

    let candidates = vec![
        PathBuf::from("/app/Contents/MacOS/sing-box.exe"),
        PathBuf::from("/data/binaries/sing-box.exe"),
    ];
    let calls = Cell::new(0);
    let terminator = |_pid: u32, _candidate: &Path| {
        calls.set(calls.get() + 1);
        Some(true)
    };

    assert_eq!(
        terminate_matching_candidates(42, "mihomo.exe", &candidates, &terminator),
        CandidateTermination::External
    );
    assert_eq!(calls.get(), 0);
}

#[test]
fn windows_path_matcher_accepts_exact_and_staged_backup_only() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("binaries");
    let other_dir = dir.path().join("other");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&other_dir).unwrap();

    let expected = bin_dir.join("mihomo.exe");
    assert!(windows_path_matches_expected(&expected, &expected));
    assert!(windows_path_matches_expected(
        &bin_dir.join(".mihomo.exe.old.9.abcd"),
        &expected
    ));
    assert!(!windows_path_matches_expected(
        &other_dir.join(".mihomo.exe.old.9.abcd"),
        &expected
    ));
    assert!(!windows_path_matches_expected(
        &other_dir.join("mihomo.exe"),
        &expected
    ));
}

#[test]
fn tasklist_csv_parser_extracts_image_and_rejects_localized_errors() {
    assert_eq!(
        parse_tasklist_csv_image(true, br#""mihomo.exe","1234","Console","1","10,240 K""#),
        "mihomo.exe"
    );
    assert_eq!(
        parse_tasklist_csv_image(
            true,
            br#"".mihomo.exe.old.4.dead","9","Services","0","8 K""#
        ),
        ".mihomo.exe.old.4.dead"
    );
    // 退出码非 0、中文系统本地化报错（非 UTF-8 OEM 字节）、无引号行或空镜像均返回空串。
    assert_eq!(parse_tasklist_csv_image(false, br#""mihomo.exe","1""#), "");
    assert_eq!(
        parse_tasklist_csv_image(true, b"\xd0\xc5\xcf\xa2: no tasks running\r\n"),
        ""
    );
    assert_eq!(
        parse_tasklist_csv_image(true, b"\"bad\xff.exe\",\"12\"\r\n"),
        ""
    );
    assert_eq!(parse_tasklist_csv_image(true, b"\"\",\"12\"\r\n"), "");
}

#[test]
fn cleanup_verifies_all_candidates_and_returns_unverified_when_image_is_empty() {
    use std::cell::{Cell, RefCell};

    let candidates = vec![
        PathBuf::from("/app/Contents/MacOS/mihomo.exe"),
        PathBuf::from("/data/binaries/mihomo.exe"),
    ];
    let calls = RefCell::new(Vec::new());
    let terminator = |pid: u32, candidate: &Path| {
        assert_eq!(pid, 77);
        calls.borrow_mut().push(candidate.to_path_buf());
        None
    };
    assert_eq!(
        terminate_matching_candidates(77, "", &candidates, &terminator),
        CandidateTermination::Unverified
    );
    assert_eq!(calls.into_inner(), candidates);

    let hit = Cell::new(0);
    let terminator_hit = |_pid: u32, candidate: &Path| {
        hit.set(hit.get() + 1);
        (candidate == Path::new("/data/binaries/mihomo.exe")).then_some(true)
    };
    assert_eq!(
        terminate_matching_candidates(77, "", &candidates, &terminator_hit),
        CandidateTermination::Terminated
    );
    assert_eq!(hit.get(), 2);
}

#[test]
fn cleanup_matches_staged_backup_image_name_against_candidate() {
    let candidates = vec![PathBuf::from("/data/binaries/mihomo.exe")];
    let terminator = |_pid: u32, candidate: &Path| {
        assert_eq!(candidate, Path::new("/data/binaries/mihomo.exe"));
        Some(true)
    };
    assert_eq!(
        terminate_matching_candidates(42, ".mihomo.exe.old.9.deadbeef", &candidates, &terminator),
        CandidateTermination::Terminated
    );
}

#[test]
fn gui_identity_recognizes_linux_deleted_binary_suffix() {
    let exe = std::env::current_exe().unwrap();
    let file_name = exe.file_name().unwrap().to_string_lossy();
    let deleted = exe.with_file_name(format!("{file_name} (deleted)"));
    assert!(is_crossbow_gui_path(&deleted, &exe));
}

/// 下载缓存目录（data_dir/binaries/<core>）必须参与残留内核识别，
/// 否则端口占用清理看不到实际运行中的缓存内核。
#[test]
fn core_binary_candidates_include_download_cache() {
    let root = tempfile::tempdir().unwrap();
    let data_dir = root.path().join("data");
    let work_dir = data_dir.join("runtime");
    let candidates = core_binary_candidates(&root.path().join("bundle").join("mihomo"), &work_dir);
    assert!(candidates.contains(
        &data_dir
            .join("binaries")
            .join(crate::engine::download::core_bin_file("mihomo"))
    ));
    assert!(candidates.contains(
        &data_dir
            .join("binaries")
            .join(crate::engine::download::core_bin_file("sing-box"))
    ));
}

/// /var -> /private/var 与符号链接别名必须命中同一候选。
#[cfg(unix)]
#[test]
fn candidate_path_matching_resolves_symlinks() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real-core");
    std::fs::write(&real, b"core").unwrap();
    let link = dir.path().join("link-core");
    symlink(&real, &link).unwrap();

    assert_eq!(
        match_candidate_path(&real, std::slice::from_ref(&link)),
        Some(link.clone())
    );
    assert_eq!(
        match_candidate_path(&link, std::slice::from_ref(&real)),
        Some(real.clone())
    );
    let unrelated = dir.path().join("unrelated");
    std::fs::write(&unrelated, b"other").unwrap();
    assert_eq!(match_candidate_path(&unrelated, &[real]), None);
}

#[cfg(windows)]
#[test]
fn verified_termination_rejects_foreign_image_and_handles_missing_pid() {
    assert_eq!(
        terminate_verified_process(std::process::id(), Path::new("unrelated-missing-core.exe")),
        None
    );
    assert_eq!(
        terminate_verified_process(0, Path::new("unused.exe")),
        Some(false)
    );
}

#[cfg(unix)]
#[test]
fn deferred_child_is_reaped_without_another_core_operation() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(PathBuf::new(), dir.path().into());
    let child = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 0.05"])
        .spawn()
        .unwrap();
    let pid = child.id();
    let pending = manager
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reaps
        .clone();
    manager.shared.defer_reap(child);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !pending.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "background reaper did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[test]
fn poisoned_core_state_allows_status_and_final_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(PathBuf::new(), dir.path().into());
    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        panic!("poison core state");
    }));
    assert!(poisoned.is_err());
    assert!(manager.shared.inner.is_poisoned());
    assert_eq!(manager.status(), CoreStatus::Stopped);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(manager))).is_ok());
}

#[test]
fn startup_log_trim_skips_a_possible_writer() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(PathBuf::new(), dir.path().to_path_buf());
    let log = dir.path().join("core-stdio.log");
    let descriptor = Shared::descriptor_path(dir.path());
    let limit = 256 * 1024;
    let mut bytes = vec![b'x'; limit];
    bytes.resize(limit * 2, b'y');
    std::fs::write(&log, &bytes).unwrap();
    std::fs::write(&descriptor, b"unresolved descriptor").unwrap();

    let mut writer = fs_perms::open_private_append(&log).unwrap();
    manager.trim_startup_log();
    writer.write_all(b"still writing").unwrap();
    drop(writer);
    bytes.extend_from_slice(b"still writing");
    assert_eq!(std::fs::read(&log).unwrap(), bytes);

    std::fs::remove_file(&descriptor).unwrap();
    manager.trim_startup_log();
    assert_eq!(std::fs::read(&log).unwrap(), bytes[bytes.len() - limit..]);
}

/// 状态回调不可占着回调注册锁，退出和崩溃恢复可能同时通知。
#[test]
fn callback_runs_without_holding_registration_lock() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let manager =
        super::CoreManager::new(std::path::PathBuf::from("unused-core"), dir.path().into());
    let shared = manager.shared.clone();
    let weak = std::sync::Arc::downgrade(&shared);
    let unlocked = std::sync::Arc::new(AtomicBool::new(false));
    let observed = unlocked.clone();
    manager.set_callback(std::sync::Arc::new(move |_| {
        observed.store(
            weak.upgrade().unwrap().callback.try_lock().is_ok(),
            Ordering::SeqCst,
        );
    }));
    shared.notify(super::CoreStatus::Stopped);
    shared
        .callback
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    assert!(unlocked.load(Ordering::SeqCst));
}

#[test]
fn error_summary_picks_last_error_line_and_extracts_msg() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("core-stdio.log");
    std::fs::write(
        &log,
        concat!(
            "2026-11-01T12:25:33+08:00 level=info msg=\"[TCP] 127.0.0.1:44683(TslGame.exe) --> a:443\"\n",
            "time=\"2026-11-01T12:26:00+08:00\" level=error msg=\"Start Configuration error\"\n",
            "level=info msg=\"[TCP] more traffic\"\n",
        ),
    )
    .unwrap();
    let s = core_error_summary(dir.path(), 200).unwrap();
    assert_eq!(s, "Start Configuration error");
}

#[test]
fn error_summary_none_when_only_info_lines() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("core-stdio.log"),
        "level=info msg=\"[TCP] traffic\"\n",
    )
    .unwrap();
    assert!(core_error_summary(dir.path(), 200).is_none());
}

#[test]
fn error_summary_matches_fatal_and_json_levels() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("core-stdio.log"),
        "FATAL init config: yaml unmarshal errors\n",
    )
    .unwrap();
    let s = core_error_summary(dir.path(), 200).unwrap();
    assert!(s.starts_with("FATAL init config"));
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(
        dir2.path().join("core-stdio.log"),
        "{\"level\":\"fatal\",\"msg\":\"service start failed\"}\n",
    )
    .unwrap();
    assert!(core_error_summary(dir2.path(), 200).is_some());
}

#[test]
fn sanitize_flattens_newlines_and_truncates() {
    let out = sanitize_log_line("FATAL\ninit config:\n  bad yaml", 10);
    assert!(!out.contains('\n'));
    assert!(out.chars().count() <= 11);
    assert!(out.ends_with('…'));
}

#[cfg(target_os = "macos")]
#[test]
fn tun_probe_requires_mihomo_gvisor_and_auto_route() {
    let cfg = "mixed-port: 7898\ntun: {enable: true, stack: gvisor, auto-route: true}";
    assert_eq!(tun_health_port(cfg), Some(7898));
    assert_eq!(
        tun_health_port(&cfg.replace("enable: true", "enable: false")),
        None
    );
    assert_eq!(
        tun_health_port(&cfg.replace("auto-route: true", "auto-route: false")),
        None
    );
    assert_eq!(tun_health_port(&cfg.replace("gvisor", "system")), None);
}

#[cfg(target_os = "macos")]
#[test]
fn tun_probe_uses_only_the_adapter_reported_by_its_core() {
    let log =
        "level=info msg=\"[TUN] Tun adapter listening at: utun8([198.18.0.1/30]), stack: gvisor\"";
    assert_eq!(logged_tun_interface(log), Some("utun8"));
    assert_eq!(
        logged_tun_interface(&log.replace("198.18.0.1", "10.0.0.1")),
        None
    );
    assert_eq!(logged_tun_interface(&log.replace("utun8", "en0")), None);
}

#[cfg(target_os = "macos")]
#[test]
fn admin_stop_script_rechecks_process_start_before_signalling() {
    let mut child = Command::new("/bin/sleep").arg("10").spawn().unwrap();
    let pid = child.id();
    let started = process_start(pid).unwrap();
    let script = |started: &str| {
        format!(
            "{ADMIN_STOP_FUNCTION}\nstop_core {pid} /bin/sleep {}",
            shell_quote(started),
        )
    };
    let wrong = Command::new("/bin/sh")
        .args(["-c", &script("stale")])
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(child.try_wait().unwrap().is_none());

    // The script's success check waits for disappearance. Reap the
    // child concurrently, as launchd would for an orphaned core.
    let reaper = std::thread::spawn(move || child.wait().unwrap());
    let correct = Command::new("/bin/sh")
        .args(["-c", &script(&started)])
        .output()
        .unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(reaper.join().unwrap().signal(), Some(libc::SIGTERM));
    assert!(correct.status.success());
    assert_eq!(String::from_utf8_lossy(&correct.stdout).trim(), "TERM");
}

#[test]
fn stale_restart_cannot_spawn_after_stop_or_replace_another_core() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(PathBuf::from("should-not-be-launched"), dir.path().into());
    {
        let mut inner = manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner.controller = Some(ControllerHandle::tcp(12345, "", 0));
        inner.stopping = true;
    }
    assert!(manager.shared.spawn_child(None, None).unwrap().is_none());
    manager
        .shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stopping = false;
    assert!(manager.shared.spawn_child(Some(1), None).unwrap().is_none());
    assert!(!manager.config_path().exists());
}

#[cfg(unix)]
fn test_stop_child(trap: &str) -> (StopOutcome, std::process::ExitStatus) {
    use std::io::{BufRead, BufReader};
    let mut child = Command::new("/bin/sh")
        .args([
            "-c",
            &format!("{trap}; echo ready; while :; do /bin/sleep 0.05; done"),
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Synchronize with the installed handler instead of signalling a shell
    // that may not have reached trap yet.
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    let outcome = terminate_unix(
        child.id(),
        || child.try_wait().unwrap().is_some(),
        || true,
        Duration::from_millis(500),
    );
    assert!(outcome.confirmed());
    (outcome, child.wait().unwrap())
}

#[cfg(unix)]
#[test]
fn graceful_terminate_escalates_when_sigterm_ignored() {
    use std::os::unix::process::ExitStatusExt;
    let (outcome, status) = test_stop_child("trap '' TERM");
    assert_eq!(outcome, StopOutcome::Killed);
    assert_eq!(status.signal(), Some(libc::SIGKILL));
}

#[cfg(unix)]
#[test]
fn graceful_terminate_cooperative_exit() {
    let (outcome, status) = test_stop_child("trap 'exit 23' TERM");
    assert_eq!(outcome, StopOutcome::Terminated);
    assert_eq!(status.code(), Some(23));
}
