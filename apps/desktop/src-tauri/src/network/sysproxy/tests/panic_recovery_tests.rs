use super::*;

/// Strict backend whose interactive write methods panic immediately if invoked,
/// and whose unattended methods optionally enforce `BackgroundGuard`.
#[derive(Clone)]
struct StrictUnattendedBackend {
    inner: FakeBackend,
    armed: Arc<AtomicBool>,
    require_background: bool,
}

impl StrictUnattendedBackend {
    fn new(inner: FakeBackend, require_background: bool) -> Self {
        Self {
            inner,
            armed: Arc::new(AtomicBool::new(false)),
            require_background,
        }
    }

    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
}

impl SysProxyBackend for StrictUnattendedBackend {
    fn list_services(&self) -> Result<Vec<String>, String> {
        self.inner.list_services()
    }

    fn optional_services(&self) -> Result<BTreeSet<String>, String> {
        self.inner.optional_services()
    }

    fn enable_service(
        &self,
        service: &str,
        port: u16,
        extra_bypass: &[String],
    ) -> Result<(), String> {
        self.inner.enable_service(service, port, extra_bypass)
    }

    fn disable_service(&self, service: &str) -> Result<(), String> {
        if self.armed.load(Ordering::SeqCst) {
            panic!("interactive disable_service must not be called on unattended path");
        }
        self.inner.disable_service(service)
    }

    fn service_snapshot(&self, service: &str) -> Result<ServiceSnapshot, String> {
        self.inner.service_snapshot(service)
    }

    fn restore_service(&self, service: &str, snap: &ServiceSnapshot) -> Result<(), String> {
        if self.armed.load(Ordering::SeqCst) {
            panic!("interactive restore_service must not be called on unattended path");
        }
        self.inner.restore_service(service, snap)
    }

    fn restore_service_unattended(
        &self,
        service: &str,
        snap: &ServiceSnapshot,
    ) -> Result<(), String> {
        if self.require_background {
            assert!(
                crate::lifecycle::authorization::require_interactive().is_err(),
                "restore_service_unattended must run under BackgroundGuard"
            );
        }
        self.inner.restore_service_unattended(service, snap)
    }

    fn disable_service_unattended(&self, service: &str) -> Result<(), String> {
        if self.require_background {
            assert!(
                crate::lifecycle::authorization::require_interactive().is_err(),
                "disable_service_unattended must run under BackgroundGuard"
            );
        }
        self.inner.disable_service_unattended(service)
    }
}

struct UnsupportedShapeBackend;

impl SysProxyBackend for UnsupportedShapeBackend {
    fn list_services(&self) -> Result<Vec<String>, String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn enable_service(&self, _: &str, _: u16, _: &[String]) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn disable_service(&self, _: &str) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn service_snapshot(&self, _: &str) -> Result<ServiceSnapshot, String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn restore_service(&self, _: &str, _: &ServiceSnapshot) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn restore_service_unattended(&self, _: &str, _: &ServiceSnapshot) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn disable_service_unattended(&self, _: &str) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
}

fn dead_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

fn windows_owned_snapshot(port: u16) -> ServiceSnapshot {
    let ep = Some(ProxyEndpoint {
        host: "127.0.0.1".into(),
        port,
    });
    ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_PROXY,
            server: format!("http=127.0.0.1:{port};https=127.0.0.1:{port};socks=127.0.0.1:{port}"),
            bypass: "<local>".into(),
            pac_url: String::new(),
        }),
        web: ep.clone(),
        secure: ep.clone(),
        socks: ep,
        bypass: Some("<local>".into()),
    }
}

fn run_with_injected_panic<B: SysProxyBackend + 'static>(mgr: Arc<SysProxyManager<B>>) {
    let _guard = super::PANIC_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let panic_mgr = Arc::clone(&mgr);
    crate::lifecycle::exit_flow::register_panic_recovery(move || {
        panic_mgr.recover_on_panic();
    });

    let prev_hook = std::panic::take_hook();
    type PanicHook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Sync + Send + 'static>;
    struct HookGuard(Option<PanicHook>);
    impl Drop for HookGuard {
        fn drop(&mut self) {
            crate::lifecycle::exit_flow::clear_panic_recovery();
            if let Some(prev) = self.0.take() {
                std::panic::set_hook(prev);
            }
        }
    }
    let _hook_guard = HookGuard(Some(prev_hook));
    std::panic::set_hook(Box::new(|_info| {
        crate::lifecycle::exit_flow::run_panic_recovery();
    }));

    let panicked = std::panic::catch_unwind(|| {
        panic!("injected panic for #948");
    });
    assert!(panicked.is_err());
}

#[test]
fn windows_panic_restores_snapshot_unattended_and_preserves_pac_and_bypass() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("sysproxy-journal.json");
    let original_win = WindowsProxyConfig {
        flags: WININET_PROXY_TYPE_DIRECT
            | WININET_PROXY_TYPE_PROXY
            | WININET_PROXY_TYPE_AUTO_PROXY_URL,
        server: "http=proxy.corp.local:8080;https=proxy.corp.local:8443".into(),
        bypass: "<local>;*.corp.local".into(),
        pac_url: "https://config.corp.local/proxy.pac".into(),
    };
    let original = ServiceSnapshot {
        windows: Some(original_win.clone()),
        web: Some(ProxyEndpoint {
            host: "proxy.corp.local".into(),
            port: 8080,
        }),
        secure: Some(ProxyEndpoint {
            host: "proxy.corp.local".into(),
            port: 8443,
        }),
        socks: None,
        bypass: Some("<local>;*.corp.local".into()),
    };
    let fake = FakeBackend::new(&["Windows"]).with_preset("Windows", original.clone());
    let state = fake.inner.clone();
    let mgr = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake.clone(), true),
        journal.clone(),
    ));

    mgr.enable(7897).unwrap();
    state
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), windows_owned_snapshot(7897));

    mgr.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr));

    assert!(!mgr.status().enabled);
    assert!(!journal.exists());
    assert_eq!(
        state
            .unattended_restore_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice(),
        ["Windows"]
    );
    assert_eq!(fake.service_snapshot("Windows").unwrap(), original);
}

#[test]
fn windows_exit_snapshot_target_prunes_dead_loopback_proxies() {
    let dead = 17891;
    let live = 17892;
    let is_alive = |port| port == live;

    // 1. Manual-only dead map clears PROXY_TYPE_PROXY and server while keeping DIRECT & bypass.
    let manual_dead = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_PROXY,
            server: format!("http=127.0.0.1:{dead};https=127.0.0.1:{dead};socks=127.0.0.1:{dead}"),
            bypass: "<local>;*.lan".into(),
            pac_url: String::new(),
        }),
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: dead,
        }),
        secure: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: dead,
        }),
        socks: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: dead,
        }),
        bypass: Some("<local>;*.lan".into()),
    };
    let pruned = SysProxyManager::<FakeBackend>::exit_snapshot_target_with(&manual_dead, is_alive);
    assert_eq!(
        pruned.windows.as_ref().unwrap(),
        &WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT,
            server: String::new(),
            bypass: "<local>;*.lan".into(),
            pac_url: String::new(),
        }
    );
    assert!(pruned.web.is_none() && pruned.secure.is_none() && pruned.socks.is_none());

    // 2. Manual + PAC preserves PAC flag, pac_url, and bypass while clearing dead manual proxy.
    let manual_and_pac = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT
                | WININET_PROXY_TYPE_PROXY
                | WININET_PROXY_TYPE_AUTO_PROXY_URL,
            server: format!("http://127.0.0.1:{dead}"),
            bypass: "<local>".into(),
            pac_url: "https://corp.example/proxy.pac".into(),
        }),
        ..Default::default()
    };
    let pruned_pac =
        SysProxyManager::<FakeBackend>::exit_snapshot_target_with(&manual_and_pac, is_alive);
    assert_eq!(
        pruned_pac.windows.as_ref().unwrap(),
        &WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_AUTO_PROXY_URL,
            server: String::new(),
            bypass: "<local>".into(),
            pac_url: "https://corp.example/proxy.pac".into(),
        }
    );

    // 3. Partial dead/live map drops only dead loopback entries and keeps live & remote entries.
    let mixed = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_PROXY,
            server: format!(
                "http=127.0.0.1:{dead};https=127.0.0.1:{live};socks=proxy.example:1080"
            ),
            bypass: "<local>".into(),
            pac_url: String::new(),
        }),
        ..Default::default()
    };
    let pruned_mixed = SysProxyManager::<FakeBackend>::exit_snapshot_target_with(&mixed, is_alive);
    assert_eq!(
        pruned_mixed.windows.as_ref().unwrap(),
        &WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_PROXY,
            server: format!("https=127.0.0.1:{live};socks=proxy.example:1080"),
            bypass: "<local>".into(),
            pac_url: String::new(),
        }
    );

    // 4. Inactive server field without PROXY flag is preserved verbatim.
    let inactive = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT,
            server: format!("127.0.0.1:{dead}"),
            bypass: "<local>".into(),
            pac_url: String::new(),
        }),
        ..Default::default()
    };
    let pruned_inactive =
        SysProxyManager::<FakeBackend>::exit_snapshot_target_with(&inactive, is_alive);
    assert_eq!(pruned_inactive.windows, inactive.windows);
}

#[test]
fn windows_panic_prunes_dead_loopback_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("sysproxy-journal.json");
    let dead_port = dead_loopback_port();
    let preset = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT
                | WININET_PROXY_TYPE_PROXY
                | WININET_PROXY_TYPE_AUTO_PROXY_URL,
            server: format!("127.0.0.1:{dead_port}"),
            bypass: "<local>;*.internal".into(),
            pac_url: "https://corp.example/wpad.pac".into(),
        }),
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: dead_port,
        }),
        secure: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: dead_port,
        }),
        socks: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: dead_port,
        }),
        bypass: Some("<local>;*.internal".into()),
    };
    let fake = FakeBackend::new(&["Windows"]).with_preset("Windows", preset);
    let mgr = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake.clone(), true),
        journal.clone(),
    ));
    mgr.enable(7897).unwrap();
    fake.inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), windows_owned_snapshot(7897));

    mgr.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr));

    assert!(!journal.exists());
    let restored = fake.service_snapshot("Windows").unwrap();
    assert_eq!(
        restored.windows.unwrap(),
        WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_AUTO_PROXY_URL,
            server: String::new(),
            bypass: "<local>;*.internal".into(),
            pac_url: "https://corp.example/wpad.pac".into(),
        }
    );
    assert!(restored.web.is_none() && restored.secure.is_none() && restored.socks.is_none());
}

#[test]
fn windows_panic_failure_and_corrupt_journal_retain_journal_without_double_panic() {
    // Part A: unattended restore failure keeps journal & in-memory state.
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("sysproxy-journal.json");
    let fake = FakeBackend::new(&["Windows"]).with_preset("Windows", ServiceSnapshot::default());
    let mgr = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake.clone(), true),
        journal.clone(),
    ));
    mgr.enable(7897).unwrap();
    fake.inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), windows_owned_snapshot(7897));
    fake.inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Windows".into());

    mgr.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr));

    assert!(
        journal.exists(),
        "journal must remain when panic restore fails"
    );
    assert!(
        mgr.status().enabled,
        "state must remain when panic restore fails"
    );

    // Part B: corrupt journal is retained and never causes blind writes or double panic.
    let dir_corrupt = tempfile::tempdir().unwrap();
    let corrupt_journal = dir_corrupt.path().join("sysproxy-journal.json");
    std::fs::write(&corrupt_journal, "{not-valid-json").unwrap();
    let fake_corrupt = FakeBackend::new(&["Windows"]);
    let mgr_corrupt = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake_corrupt.clone(), true),
        corrupt_journal.clone(),
    ));

    mgr_corrupt.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr_corrupt));

    assert!(corrupt_journal.exists(), "corrupt journal must be retained");
    assert!(fake_corrupt
        .inner
        .unattended_restore_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert!(fake_corrupt
        .inner
        .unattended_disable_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
}

#[test]
fn windows_panic_does_not_overwrite_third_party_manual_or_pac_takeover() {
    // Part A: third-party rewrote manual endpoint to a different port.
    let dir_manual = tempfile::tempdir().unwrap();
    let fake_manual = FakeBackend::new(&["Windows"]);
    let mgr_manual = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake_manual.clone(), true),
        dir_manual.path().join("sysproxy-journal.json"),
    ));
    mgr_manual.enable(7897).unwrap();
    let foreign_manual = windows_owned_snapshot(9090);
    fake_manual
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), foreign_manual.clone());

    mgr_manual.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr_manual));

    assert!(fake_manual
        .inner
        .unattended_restore_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert_eq!(
        fake_manual.service_snapshot("Windows").unwrap(),
        foreign_manual
    );

    // Part B: third-party injected PAC/WPAD while leaving manual endpoints on Crossbow's port.
    let dir_pac = tempfile::tempdir().unwrap();
    let fake_pac = FakeBackend::new(&["Windows"]);
    let mgr_pac = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake_pac.clone(), true),
        dir_pac.path().join("sysproxy-journal.json"),
    ));
    mgr_pac.enable(7897).unwrap();
    let mut foreign_pac = windows_owned_snapshot(7897);
    foreign_pac.windows = Some(WindowsProxyConfig {
        flags: WININET_PROXY_TYPE_DIRECT
            | WININET_PROXY_TYPE_PROXY
            | WININET_PROXY_TYPE_AUTO_PROXY_URL,
        server: "http=127.0.0.1:7897;https=127.0.0.1:7897;socks=127.0.0.1:7897".into(),
        bypass: "<local>".into(),
        pac_url: "https://other.example/takeover.pac".into(),
    });
    fake_pac
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), foreign_pac.clone());

    mgr_pac.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr_pac));

    assert!(fake_pac
        .inner
        .unattended_restore_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert_eq!(fake_pac.service_snapshot("Windows").unwrap(), foreign_pac);
}

#[test]
fn windows_tun_suspended_proxy_panic_recovery_respects_dead_ports_ownership_and_failures() {
    let dead_port = dead_loopback_port();
    let pre_tun = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT
                | WININET_PROXY_TYPE_PROXY
                | WININET_PROXY_TYPE_AUTO_PROXY_URL,
            server: format!("127.0.0.1:{dead_port}"),
            bypass: "<local>".into(),
            pac_url: "https://corp.example/tun.pac".into(),
        }),
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: dead_port,
        }),
        ..Default::default()
    };
    let suspended_state = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT,
            server: format!("127.0.0.1:{dead_port}"),
            bypass: "<local>".into(),
            pac_url: "https://corp.example/tun.pac".into(),
        }),
        ..Default::default()
    };

    // Part A: normal suspended TUN state restores unattended, prunes dead port, removes journal.
    let dir_ok = tempfile::tempdir().unwrap();
    let fake_ok = FakeBackend::new(&["Windows"]).with_preset("Windows", pre_tun.clone());
    let mgr_ok = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake_ok.clone(), true),
        dir_ok.path().join("sysproxy-journal.json"),
    ));
    mgr_ok.suspend_for_tun().unwrap();
    fake_ok
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), suspended_state.clone());

    mgr_ok.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr_ok));

    assert!(!mgr_ok.tun_journal_path().exists());
    assert_eq!(
        fake_ok
            .inner
            .unattended_restore_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice(),
        ["Windows"]
    );
    assert_eq!(
        fake_ok
            .service_snapshot("Windows")
            .unwrap()
            .windows
            .unwrap(),
        WindowsProxyConfig {
            flags: WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_AUTO_PROXY_URL,
            server: String::new(),
            bypass: "<local>".into(),
            pac_url: "https://corp.example/tun.pac".into(),
        }
    );

    // Part B: third party modified WinINET PAC/flags during TUN -> skipped on panic.
    let dir_foreign = tempfile::tempdir().unwrap();
    let fake_foreign = FakeBackend::new(&["Windows"]).with_preset("Windows", pre_tun.clone());
    let mgr_foreign = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake_foreign.clone(), true),
        dir_foreign.path().join("sysproxy-journal.json"),
    ));
    mgr_foreign.suspend_for_tun().unwrap();
    let mut third_party = suspended_state.clone();
    third_party.windows.as_mut().unwrap().flags =
        WININET_PROXY_TYPE_DIRECT | WININET_PROXY_TYPE_AUTO_PROXY_URL;
    third_party.windows.as_mut().unwrap().pac_url = "https://other.example/new.pac".into();
    fake_foreign
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), third_party.clone());

    mgr_foreign.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr_foreign));

    assert!(fake_foreign
        .inner
        .unattended_restore_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert_eq!(
        fake_foreign.service_snapshot("Windows").unwrap(),
        third_party
    );

    // Part C: unattended restore failure retains tun-proxy-journal.json.
    let dir_fail = tempfile::tempdir().unwrap();
    let fake_fail = FakeBackend::new(&["Windows"]).with_preset("Windows", pre_tun);
    let mgr_fail = Arc::new(SysProxyManager::new(
        StrictUnattendedBackend::new(fake_fail.clone(), true),
        dir_fail.path().join("sysproxy-journal.json"),
    ));
    mgr_fail.suspend_for_tun().unwrap();
    fake_fail
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Windows".into(), suspended_state);
    fake_fail
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Windows".into());

    mgr_fail.backend.arm();
    run_with_injected_panic(Arc::clone(&mgr_fail));

    assert!(
        mgr_fail.tun_journal_path().exists(),
        "TUN journal must remain when unattended panic restore fails"
    );
}

#[test]
fn unsupported_backend_exit_and_panic_share_unattended_semantics() {
    // Without journals, both prepare_exit and recover_on_panic complete cleanly.
    let dir_clean = tempfile::tempdir().unwrap();
    let mgr_clean = Arc::new(SysProxyManager::new(
        UnsupportedShapeBackend,
        dir_clean.path().join("sysproxy-journal.json"),
    ));
    mgr_clean.prepare_exit(true).unwrap();
    run_with_injected_panic(mgr_clean);

    // With stale sysproxy journal, the unattended exit helper reports "not implemented"
    // (never "manual authorization") and retains the journal. On non-macOS, prepare_exit
    // propagates the error; on macOS, prepare_exit logs and defers to next launch.
    let dir_stale = tempfile::tempdir().unwrap();
    let journal = dir_stale.path().join("sysproxy-journal.json");
    let stale_payload = serde_json::json!({
        "port": 7897,
        "snapshot": { "Linux": ServiceSnapshot::default() }
    });
    std::fs::write(&journal, serde_json::to_vec(&stale_payload).unwrap()).unwrap();
    let mgr_stale = Arc::new(SysProxyManager::new(
        UnsupportedShapeBackend,
        journal.clone(),
    ));
    let exit_err = mgr_stale.exit_restore_locked().unwrap_err();
    assert!(exit_err.contains("not implemented"), "got: {exit_err}");
    assert!(
        !exit_err.contains("manual authorization"),
        "got: {exit_err}"
    );
    assert!(!exit_err.contains("手动授权"), "got: {exit_err}");
    assert!(journal.exists());

    #[cfg(not(target_os = "macos"))]
    {
        let prepare_err = mgr_stale.prepare_exit(true).unwrap_err();
        assert!(
            prepare_err.contains("not implemented"),
            "got: {prepare_err}"
        );
        assert!(journal.exists());
    }
    #[cfg(target_os = "macos")]
    {
        mgr_stale.prepare_exit(true).unwrap();
        assert!(journal.exists());
    }

    run_with_injected_panic(mgr_stale);
    assert!(journal.exists());

    // With stale TUN journal, the unattended TUN helper reports "not implemented"
    // (never "manual authorization") and retains the journal; panic recovery also
    // retains the journal without panicking.
    let dir_tun = tempfile::tempdir().unwrap();
    let tun_journal = dir_tun.path().join("tun-proxy-journal.json");
    let mut snapshot = BTreeMap::new();
    snapshot.insert("Linux".to_string(), ServiceSnapshot::default());
    let suspended = SuspendedSysProxy {
        snapshot,
        journal: None,
        enabled_port: None,
        windows_suspended_from: BTreeMap::new(),
    };
    std::fs::write(&tun_journal, serde_json::to_vec(&suspended).unwrap()).unwrap();
    let mgr_tun = Arc::new(SysProxyManager::new(
        UnsupportedShapeBackend,
        dir_tun.path().join("sysproxy-journal.json"),
    ));
    let tun_err = mgr_tun
        .recover_tun_without_core_unattended_locked()
        .unwrap_err();
    assert!(tun_err.contains("not implemented"), "got: {tun_err}");
    assert!(!tun_err.contains("manual authorization"), "got: {tun_err}");
    assert!(!tun_err.contains("手动授权"), "got: {tun_err}");
    assert!(tun_journal.exists());

    #[cfg(not(target_os = "macos"))]
    {
        let prepare_err = mgr_tun.prepare_exit(true).unwrap_err();
        assert!(
            prepare_err.contains("not implemented"),
            "got: {prepare_err}"
        );
        assert!(tun_journal.exists());
    }
    #[cfg(target_os = "macos")]
    {
        mgr_tun.prepare_exit(true).unwrap();
        assert!(tun_journal.exists());
    }

    run_with_injected_panic(mgr_tun);
    assert!(tun_journal.exists());
}

#[cfg(not(any(target_os = "macos", windows)))]
#[test]
fn platform_unsupported_backend_unattended_errors_match_platform_message() {
    let backend = UnsupportedBackend;
    assert_eq!(
        backend
            .restore_service_unattended("Linux", &ServiceSnapshot::default())
            .unwrap_err(),
        "sysproxy: platform backend not implemented yet"
    );
    assert_eq!(
        backend.disable_service_unattended("Linux").unwrap_err(),
        "sysproxy: platform backend not implemented yet"
    );
}
