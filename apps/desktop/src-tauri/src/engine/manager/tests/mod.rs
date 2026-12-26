use super::*;

mod geo_and_descriptor_tests;
mod lifecycle_handoff_tests;
mod process_tests;
mod service_lease_tests;

pub(crate) use geo_and_descriptor_tests::{tests_free_port, REAL_CORE_LOCK};

/// Real-core tests are `#[ignore]`d unless `CROSSBOW_CORE_BIN` is provided.
/// When they do run, a missing or invalid binary is a failure, never a pass.
pub(crate) fn require_core_bin() -> std::path::PathBuf {
    require_env_bin("CROSSBOW_CORE_BIN")
}

#[cfg(target_os = "macos")]
pub(crate) fn require_root_core_bin() -> std::path::PathBuf {
    require_env_bin("CROSSBOW_ROOT_CORE_BIN")
}

fn require_env_bin(name: &str) -> std::path::PathBuf {
    let Some(raw) = std::env::var_os(name) else {
        panic!("{name} must point to the pinned mihomo binary");
    };
    let path = std::path::PathBuf::from(raw);
    assert!(path.is_file(), "{name} is not a file: {}", path.display());
    path
}

#[test]
fn replacement_manager_gets_a_monotonic_generation() {
    let dir = tempfile::tempdir().unwrap();
    let first = CoreManager::new(
        std::path::PathBuf::from("missing-core"),
        dir.path().to_path_buf(),
    );
    let first_generation = first.shared.next_generation();
    let replacement = CoreManager::new(
        std::path::PathBuf::from("missing-core"),
        dir.path().to_path_buf(),
    );
    let replacement_generation = replacement.shared.next_generation();
    assert!(
        replacement_generation > first_generation,
        "a replaced CoreManager must not reuse the previous session generation"
    );
}

/// 收养死亡回调的测试桩：不做任何重建。
pub(super) fn noop_death() -> impl Fn() + Send + 'static {
    || {}
}

pub(super) fn wait_test_core(manager: &CoreManager) {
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

pub(super) fn record_test_external_start(manager: &CoreManager, pid: u32, port: u16, secret: &str) {
    let endpoint = ControllerEndpoint::Tcp { port };
    let generation = manager.shared.next_generation();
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
        inner.controller = Some(ControllerHandle {
            endpoint: endpoint.clone(),
            secret: secret.into(),
            generation,
            expected_pid: None,
        });
    }
    manager
        .shared
        .write_descriptor(pid, &endpoint, secret, &manager.shared.binary_path)
        .unwrap();
}

/// 替身租约用已退出的进程，测试不会给任何活进程发信号。
pub(super) fn exited_test_pid() -> u32 {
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

/// 测试用的活进程占位：只占住一个 PID，不承担任何工作。
pub(super) fn spawn_sleeper() -> std::process::Child {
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

pub(super) fn stop_manager_with_lease(pid: u32) -> (tempfile::TempDir, CoreManager) {
    let dir = tempfile::tempdir().unwrap();
    let manager = CoreManager::new(std::env::current_exe().unwrap(), dir.path().into());
    record_test_external_start(&manager, pid, 18080, "hosted");
    (dir, manager)
}
