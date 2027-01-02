use super::*;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[test]
fn tidy_runtime_files_keeps_log_tail_on_a_utf8_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("webview.log");
    let small = dir.path().join("panic.log");
    let mut bytes = vec![b'x'; 512 * 1024];
    bytes.extend_from_slice("连".as_bytes());
    let tail = vec![b'y'; 256 * 1024 - 2];
    bytes.extend_from_slice(&tail);
    std::fs::write(&log, bytes).unwrap();
    std::fs::write(&small, b"hello").unwrap();

    tidy_runtime_files(dir.path());

    assert_eq!(std::fs::read(&log).unwrap(), tail);
    assert_eq!(std::fs::read(&small).unwrap(), b"hello");
    std::fs::write(&log, b"short log").unwrap();
    tidy_runtime_files(dir.path());
    assert_eq!(std::fs::read(&log).unwrap(), b"short log");
}

#[test]
fn tidy_runtime_files_removes_legacy_node_quality_history() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("node-quality.json");
    let kept = dir.path().join("store.json");
    std::fs::write(&legacy, b"{\"version\":1}").unwrap();
    std::fs::write(&kept, b"{}").unwrap();

    tidy_runtime_files(dir.path());

    assert!(!legacy.exists(), "removed feature data must not linger");
    assert!(kept.exists(), "unrelated files stay untouched");
    // 幂等：文件已不存在时再次启动不报错。
    tidy_runtime_files(dir.path());
}

#[test]
#[cfg(unix)]
fn tidy_runtime_files_tightens_both_proxy_journals() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["sysproxy-journal.json", "tun-proxy-journal.json"] {
        let journal = dir.path().join(name);
        std::fs::write(&journal, b"{}").unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    tidy_runtime_files(dir.path());

    for name in ["sysproxy-journal.json", "tun-proxy-journal.json"] {
        let meta = dir.path().join(name).metadata().unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
}

#[test]
#[cfg(unix)]
fn tidy_runtime_files_tightens_data_and_legacy_files_without_touching_binaries() {
    let dir = tempfile::tempdir().unwrap();
    for (rel, mode) in [
        ("activity-reporting.json", 0o644),
        ("runtime/config.yaml", 0o644),
        ("runtime/config-notun.yaml", 0o644),
        ("store.json.bak-155010", 0o444),
        ("store.json.corrupt-1730000000", 0o644),
        ("logs/app.log", 0o644),
    ] {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"x").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let binary = dir.path().join("tun-binaries/v1/mihomo");
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"bin").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();

    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.json");
    std::fs::write(&outside_file, b"keep").unwrap();
    std::fs::set_permissions(&outside_file, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&outside_file, dir.path().join("logs/link.json")).unwrap();

    tidy_runtime_files(dir.path());

    for rel in [
        "activity-reporting.json",
        "runtime/config.yaml",
        "runtime/config-notun.yaml",
        "store.json.bak-155010",
        "store.json.corrupt-1730000000",
        "logs/app.log",
    ] {
        let meta = dir.path().join(rel).metadata().unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{rel}");
    }
    assert_eq!(
        binary.metadata().unwrap().permissions().mode() & 0o777,
        0o755
    );
    for sub in ["runtime", "logs"] {
        assert_eq!(
            dir.path()
                .join(sub)
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "{sub}"
        );
    }
    assert_eq!(
        outside_file.metadata().unwrap().permissions().mode() & 0o777,
        0o644
    );

    let log = std::fs::read_to_string(dir.path().join("runtime/core-decision.log")).unwrap();
    assert!(
        log.contains("permissions: tightened activity-reporting.json 0o644 -> 0600"),
        "{log}"
    );
    assert!(log.contains("runtime/config.yaml"), "{log}");
    assert!(log.contains("store.json.bak-155010"), "{log}");
    assert!(log.contains("store.json.corrupt-1730000000"), "{log}");
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn data_dir_from_env_missing_value_yields_none_without_panic() {
    // #561：env 缺失必须返回 None（调用方跳过自愈），不得 panic
    assert_eq!(data_dir_from_env(None), None);
    let root = tempfile::tempdir().unwrap();
    let dir = data_dir_from_env(Some(root.path().as_os_str().to_owned()))
        .expect("absolute environment path must map to a data dir");
    #[cfg(target_os = "macos")]
    assert_eq!(
        dir,
        root.path()
            .join("Library/Application Support/com.richard.crossbow")
    );
    #[cfg(windows)]
    assert_eq!(dir, root.path().join("com.richard.crossbow"));
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn data_dir_from_env_rejects_empty_and_relative_paths() {
    for value in ["", ".", "..", "relative-home"] {
        assert_eq!(data_dir_from_env(Some(value.into())), None, "{value:?}");
    }
    #[cfg(windows)]
    for value in [r"C:relative-home", r"\root-relative"] {
        assert_eq!(data_dir_from_env(Some(value.into())), None, "{value:?}");
    }
}

#[test]
#[cfg(any(target_os = "macos", windows))]
fn early_proxy_hook_handles_invalid_env_in_child() {
    const CHILD: &str = "CROSSBOW_TEST_EARLY_PROXY_HOOK_CHILD";
    if std::env::var_os(CHILD).is_some() {
        // Do not invoke the system proxy path unless invalid input was
        // rejected. This also makes the test safe on the unfixed code.
        assert_eq!(data_dir_for_early_hooks(), None);
        clear_stale_system_proxy_early();
        install_panic_hook();
        let panic = std::panic::catch_unwind(|| panic!("early-hook path regression probe"));
        assert!(panic.is_err());
        return;
    }
    #[cfg(target_os = "macos")]
    let variable = "HOME";
    #[cfg(windows)]
    let variable = "APPDATA";
    let cwd = tempfile::tempdir().unwrap();
    for value in [None, Some(""), Some("relative-home")] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "lifecycle::exit_flow::tidy_tests::early_proxy_hook_handles_invalid_env_in_child",
                "--nocapture",
            ])
            .current_dir(cwd.path())
            .env(CHILD, "1")
            .env_remove(variable);
        if let Some(value) = value {
            command.env(variable, value);
        }
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{variable}={value:?}: {stderr}");
        assert!(
            stderr.contains("stale system proxy self-heal skipped"),
            "{stderr}"
        );
        assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
    }
}

#[test]
fn lightweight_exit_returns_already_exiting_without_touching_handoff() {
    let exit = crate::lifecycle::shutdown::ExitState::default();
    assert!(exit.begin());
    let handoff = std::sync::atomic::AtomicBool::new(true);
    let called = std::cell::Cell::new(false);
    let prep = prepare_lightweight_exit_with(
        &exit,
        &handoff,
        || {
            called.set(true);
            Ok(Some(1))
        },
        || {
            called.set(true);
            Ok(())
        },
        || called.set(true),
    );
    assert_eq!(prep, LightweightExitPrep::AlreadyExiting);
    assert!(!called.get());
    assert!(handoff.load(std::sync::atomic::Ordering::SeqCst));
    assert!(exit.preparing());
}

#[test]
fn lightweight_exit_failure_resets_handoff_and_ownership_before_canceling_exit() {
    let exit = crate::lifecycle::shutdown::ExitState::default();
    let handoff = std::sync::atomic::AtomicBool::new(false);
    let resumed = std::cell::Cell::new(false);
    let prep = prepare_lightweight_exit_with(
        &exit,
        &handoff,
        || Ok(Some(42)),
        || Err("cleanup error".into()),
        || {
            assert!(
                !handoff.load(std::sync::atomic::Ordering::SeqCst),
                "handoff must be cleared before exit cancels"
            );
            assert!(
                exit.preparing(),
                "exit must stay closed until ownership is resumed"
            );
            resumed.set(true);
        },
    );
    assert_eq!(prep, LightweightExitPrep::Failed("cleanup error".into()));
    assert!(resumed.get());
    assert!(!handoff.load(std::sync::atomic::Ordering::SeqCst));
    assert!(exit.ensure_open().is_ok());
}

#[test]
fn lightweight_exit_without_core_returns_no_core_and_reopens_exit() {
    let exit = crate::lifecycle::shutdown::ExitState::default();
    let handoff = std::sync::atomic::AtomicBool::new(false);
    let called = std::cell::Cell::new(false);
    let prep = prepare_lightweight_exit_with(
        &exit,
        &handoff,
        || Ok(None),
        || {
            called.set(true);
            Ok(())
        },
        || called.set(true),
    );
    assert_eq!(prep, LightweightExitPrep::NoCore);
    assert!(!called.get());
    assert!(!handoff.load(std::sync::atomic::Ordering::SeqCst));
    assert!(exit.ensure_open().is_ok());
}
