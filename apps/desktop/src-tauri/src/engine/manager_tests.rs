    use super::*;
    use std::io::Write;

    #[test]
    fn startup_error_classification_does_not_depend_on_localized_text() {
        let error = CoreStartError::port_unavailable(7897, "arbitrary bind detail".into());
        let wire = serde_json::to_value(error).unwrap();
        assert_eq!(wire["kind"], "portUnavailable");
        assert_eq!(wire["port"], 7897);
        assert_eq!(wire["message"], "arbitrary bind detail");
        let other =
            serde_json::to_value(CoreStartError::from("无法绑定 is only detail here")).unwrap();
        assert_eq!(other["kind"], "startFailed");
        assert!(other["port"].is_null());
    }

    /// 收养死亡回调的测试桩：不做任何重建。
    fn noop_death() -> impl Fn() + Send + 'static {
        || {}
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
        let moved =
            PathBuf::from("/moved/Crossbow.app/Contents/MacOS").join(exe.file_name().unwrap());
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
            terminate_matching_candidates(
                42,
                ".mihomo.exe.old.9.deadbeef",
                &candidates,
                &terminator
            ),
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
        let candidates =
            core_binary_candidates(&root.path().join("bundle").join("mihomo"), &work_dir);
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
        let log = "level=info msg=\"[TUN] Tun adapter listening at: utun8([198.18.0.1/30]), stack: gvisor\"";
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
            inner.controller = Some((12345, String::new()));
            inner.stopping = true;
        }
        assert!(manager.shared.spawn_child(None).unwrap().is_none());
        manager
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stopping = false;
        assert!(manager.shared.spawn_child(Some(1)).unwrap().is_none());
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
        fetch_first_ok("geoip.metadb", &[&url], &dest, 10_000, &|| 0).unwrap();
        server.join().unwrap();
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), total as u64);
        assert!(geo_file_ok("geoip.metadb", &dest, 10_000));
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
                free_port().unwrap(),
                "test-secret",
                Path::new("missing-core"),
            )
            .unwrap();
        let started = Instant::now();
        assert!(!manager.adopt_external(noop_death()));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!Shared::descriptor_path(dir.path()).exists());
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
        record.config = Some("mode: rule\n".into());
        assert_eq!(record.verified_config(&path), record.config);
        std::fs::write(&path, "mode: direct\n").unwrap();
        assert!(
            record.verified_config(&path).is_none(),
            "uncommitted disk edits are not live config"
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

    fn wait_test_core(manager: &CoreManager) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while manager.status() != CoreStatus::Running {
            assert!(
                Instant::now() < deadline,
                "core not ready: {:?}",
                manager.status()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Local-only regression for the actual macOS root -> user TIME_WAIT handover.
    /// Uses isolated ports/configs, TUN disabled, and never changes system proxy.
    #[cfg(target_os = "macos")]
    #[test]
    fn real_privileged_to_user_port_handover() {
        use std::io::Read;
        let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (Ok(root_bin), Ok(user_bin)) = (
            std::env::var("CROSSBOW_ROOT_CORE_BIN"),
            std::env::var("CROSSBOW_CORE_BIN"),
        ) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let root = CoreManager::new(root_bin.into(), dir.path().to_path_buf());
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
        client.write_all(b"GET http://127.0.0.1:1/ HTTP/1.1\r\nHost: 127.0.0.1:1\r\nConnection: close\r\n\r\n").unwrap();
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
        let user = CoreManager::new(user_bin.into(), dir.path().to_path_buf());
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
    fn real_handoff_keeps_reload_snapshot_and_process() {
        let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let previous = CoreManager::new(bin.clone().into(), dir.path().to_path_buf());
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
        let replacement = CoreManager::new(bin.into(), dir.path().to_path_buf());
        assert!(replacement.adopt_external(noop_death()));
        assert_eq!(replacement.current_config(), original);
        let config = original.unwrap().replace("mode: rule", "mode: direct");
        replacement.write_config_file(&config).unwrap();
        let (port, secret) = replacement.controller().unwrap();
        crate::engine::api::Controller { port, secret }
            .reload_config(&replacement.config_path())
            .unwrap();
        replacement.replace_cached_config(config.clone());
        assert_eq!(replacement.pid(), pid);
        assert_eq!(
            Shared::read_descriptor(dir.path()).unwrap().config,
            Some(config)
        );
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

    fn record_test_external_start(manager: &CoreManager, pid: u32, port: u16, secret: &str) {
        {
            let mut inner = manager
                .shared
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            inner.status = CoreStatus::Starting;
            inner.stopping = false;
            inner.external_pid = Some(pid);
            inner.external_binary = Some(manager.shared.binary_path.clone());
            inner.detached = true;
            inner.controller = Some((port, secret.into()));
        }
        manager
            .shared
            .write_descriptor(pid, port, secret, &manager.shared.binary_path)
            .unwrap();
    }

    /// 替身租约用已退出的进程，测试不会给任何活进程发信号。
    fn exited_test_pid() -> u32 {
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
        pid
    }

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
        for (old_pid, old_port, old_secret) in [
            (pid + 1, 18080, "new-start"),
            (pid, 18081, "new-start"),
            (pid, 18080, "old-start"),
        ] {
            for status in [CoreStatus::Starting, CoreStatus::Running] {
                manager
                    .shared
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .status = status.clone();
                let old_probe = ControllerProbe {
                    port: old_port,
                    secret: old_secret.into(),
                };
                assert!(!manager
                    .shared
                    .external_start_is_current(old_pid, &old_probe));
                for ready in [false, true] {
                    finish_external_probe(&manager.shared, old_pid, &old_probe, ready);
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
            port: 18080,
            secret: "new-start".into(),
        };
        finish_external_probe(&manager.shared, pid, &current, true);
        assert_eq!(manager.status(), CoreStatus::Running);
        assert_eq!(notices.load(Ordering::SeqCst), 1);
        manager.set_options(CoreOptions {
            readiness_timeout_secs: 30,
            ..CoreOptions::default()
        });
        let shared = manager.shared.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let obsolete = std::thread::spawn(move || {
            probe_external_core(shared, pid, 18080, "old-start".into());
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
        finish_external_probe(
            &manager.shared,
            pid,
            &ControllerProbe {
                port: 18080,
                secret: "current-start".into(),
            },
            false,
        );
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
        let cleanup = std::thread::spawn(move || {
            finish_external_probe(
                &shared,
                pid,
                &ControllerProbe {
                    port: 18080,
                    secret: "old-start".into(),
                },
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
        assert_eq!(
            manager.controller(),
            Some((descriptor.port, descriptor.secret))
        );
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
    fn real_core_reload_preserves_pid_and_restores_rejected_config() {
        let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mgr = CoreManager::new(PathBuf::from(bin), dir.path().to_path_buf());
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
        let (port, secret) = mgr.controller().unwrap();
        let controller = crate::engine::api::Controller {
            port,
            secret: secret.clone(),
        };
        let old = mgr.current_config().unwrap();
        let new_config = old.replace("mode: rule", "mode: direct");
        assert_ne!(old, new_config);
        mgr.write_config_file(&new_config).unwrap();
        controller.reload_config(&mgr.config_path()).unwrap();
        mgr.replace_cached_config(new_config.clone());
        assert_eq!(mgr.pid(), pid);
        assert_eq!(mgr.controller(), Some((port, secret)));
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
    fn real_core_lifecycle_and_proxy_roundtrip() {
        let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
            eprintln!("skip: CROSSBOW_CORE_BIN not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mgr = CoreManager::new(PathBuf::from(bin), dir.path().to_path_buf());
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
    fn real_core_crash_restart_rewrites_config() {
        let _serial = REAL_CORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
            eprintln!("skip: CROSSBOW_CORE_BIN not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mgr = CoreManager::new(PathBuf::from(bin), dir.path().to_path_buf());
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
            inner.controller = Some((1, "x".into()));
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
            inner.controller = Some((19099, "sec".into()));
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
            inner.controller = Some((19099, "sec".into()));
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
        assert!(fail_batch(&mgr.shared, Some(pid), "boom".into()));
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
        assert!(!fail_batch(&mgr.shared, Some(pid), "late failure".into()));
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
            inner.controller = Some((port, "test-secret".into()));
        }
        assert_eq!(previous.prepare_handoff().unwrap(), Some(pid));
        let replacement = CoreManager::new(PathBuf::from("/bin/false"), dir.path().to_path_buf());
        assert!(replacement.adopt_external(noop_death()));
        server.join().unwrap();
        assert_eq!(replacement.current_config(), Some(snapshot));
        let reloaded = "mode: direct\n".to_string();
        replacement.write_config_file(&reloaded).unwrap();
        replacement.replace_cached_config(reloaded.clone());
        assert_eq!(
            Shared::read_descriptor(dir.path()).unwrap().config,
            Some(reloaded)
        );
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
            manager.resume_after_failed_stop(Some((
                listener.local_addr().unwrap().port(),
                "secret".into(),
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
            manager.resume_after_failed_stop(Some((port, "test-secret".into())));
        }
        server.join().unwrap();
        assert_eq!(manager.controller(), Some((port, "test-secret".into())));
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
            inner.controller = Some((19099, "test-secret".into()));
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
            .write_descriptor(sleeper.id(), 19099, "test-secret", &missing)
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
    fn real_core_crash_auto_recovers() {
        let Ok(bin) = std::env::var("CROSSBOW_CORE_BIN") else {
            eprintln!("skip: CROSSBOW_CORE_BIN not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mgr = CoreManager::new(PathBuf::from(bin), dir.path().to_path_buf());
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

        // 模拟崩溃：SIGKILL 管理器自己的子进程（不能按名字找，会误伤其他实例）
        let pid = mgr.pid().expect("core child pid");
        Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output()
            .unwrap();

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

    /// 测试用的活进程占位：只占住一个 PID，不承担任何工作。
    fn spawn_sleeper() -> std::process::Child {
        #[cfg(unix)]
        return crate::process::command("sh")
            .args(["-c", "sleep 60 # cb-752-sleeper"])
            .spawn()
            .unwrap();
        #[cfg(windows)]
        return crate::process::command("powershell")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 60"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
    }

    fn stop_manager_with_lease(pid: u32) -> (tempfile::TempDir, CoreManager) {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().into());
        record_test_external_start(&manager, pid, 18080, "hosted");
        (dir, manager)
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
