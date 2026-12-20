use super::*;

#[test]
fn parse_optional_vpn_services_distinguishes_virtual_vpn_from_physical_and_bridge() {
    let output = "\
An asterisk (*) denotes that a network service is disabled.
(1) Wi-Fi
(Hardware Port: Wi-Fi, Device: en0)

(2) Thunderbolt Bridge
(Hardware Port: Thunderbolt Bridge, Device: bridge0)

(3) Tailscale
(Hardware Port: io.tailscale.ipn.macsys, Device: )

(4) Corporate VPN
(Hardware Port: VPN, Device: utun9)

(*) Disabled Tunnel
(Hardware Port: VPN, Device: utun4)

(5) Dialup
(Hardware Port: PPP, Device: ppp0)

(6) IPSec
(Hardware Port: IPSec, Device: ipsec0)
";
    let optional = parse_optional_vpn_services(output);
    assert_eq!(
        optional,
        BTreeSet::from([
            "Tailscale".to_string(),
            "Corporate VPN".to_string(),
            "Dialup".to_string(),
            "IPSec".to_string(),
        ])
    );
}

#[test]
fn optional_vpn_service_does_not_cause_mismatch_when_off_but_still_flags_active_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge", "Tailscale"])
        .with_optional(&["Tailscale"]);
    let manager = manager_with(backend.clone(), &dir);

    manager.enable(7898).unwrap();
    assert_eq!(manager.inspect(7898).unwrap(), ProxyInspection::Configured);
    assert!(!backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains("Tailscale"));

    // Foreign manual proxy on Tailscale still triggers Mismatch naming Tailscale.
    backend.enable_service("Tailscale", 7890, &[]).unwrap();
    assert_eq!(
        manager.inspect(7898).unwrap(),
        ProxyInspection::Mismatch {
            http: false,
            https: false,
            socks: false,
            auto_proxy_services: vec![],
            foreign_services: vec!["Tailscale".into()],
        }
    );

    // PAC on Tailscale also triggers Mismatch naming Tailscale.
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Tailscale".into(),
            ServiceSnapshot {
                windows: Some(WindowsProxyConfig {
                    flags: 4,
                    pac_url: "http://127.0.0.1:18080/proxy.pac".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
    assert_eq!(
        manager.inspect(7898).unwrap(),
        ProxyInspection::Mismatch {
            http: true,
            https: true,
            socks: true,
            auto_proxy_services: vec!["Tailscale".into()],
            foreign_services: vec![],
        }
    );
}

#[test]
fn partial_own_inspection_and_diagnosis_disable_under_tun_clears_residue_and_preserves_foreign() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge", "Tailscale"])
        .with_optional(&["Tailscale"]);
    let manager = manager_with(backend.clone(), &dir);

    manager.enable(7898).unwrap();
    // Wi-Fi externally cleared while Thunderbolt Bridge retains :7898 and Tailscale is off.
    backend.disable_service("Wi-Fi").unwrap();

    assert_eq!(
        manager.inspect(7898).unwrap(),
        ProxyInspection::PartialOwn {
            owned: vec!["Thunderbolt Bridge".into()],
            partial: vec![],
            missing: vec!["Wi-Fi".into()],
        }
    );

    // Simulate restart + journal adoption while TUN is active.
    let adopted = manager_with(backend.clone(), &dir);
    assert_eq!(adopted.adopt_from_journal(), Some(7898));
    adopted.disable_from_diagnosis(7898, true).unwrap();

    assert_eq!(adopted.inspect(7898).unwrap(), ProxyInspection::Off);
    assert!(!adopted.status().enabled);
    assert!(!adopted.journal_path.exists());

    // Single-slot Crossbow residue without journal or in-memory state under TUN.
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Thunderbolt Bridge".into(),
            ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                ..Default::default()
            },
        );
    assert_eq!(
        adopted.inspect(7898).unwrap(),
        ProxyInspection::PartialOwn {
            owned: vec![],
            partial: vec!["Thunderbolt Bridge".into()],
            missing: vec!["Wi-Fi".into()],
        }
    );
    adopted.disable_from_diagnosis(7898, true).unwrap();
    assert_eq!(adopted.inspect(7898).unwrap(), ProxyInspection::Off);

    // Non-TUN disable_from_diagnosis restores Wi-Fi's pre-Crossbow preset without wiping it
    // when clearing a partial Crossbow slot on another service.
    let dir2 = tempfile::tempdir().unwrap();
    let preset_9000 = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        secure: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        socks: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        ..Default::default()
    };
    let backend2 = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
        .with_preset("Wi-Fi", preset_9000.clone());
    let mgr2 = manager_with(backend2.clone(), &dir2);
    mgr2.enable(7898).unwrap();
    backend2
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Thunderbolt Bridge".into(),
            ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                ..Default::default()
            },
        );
    mgr2.disable_from_diagnosis(7898, false).unwrap();
    assert_eq!(backend2.service_snapshot("Wi-Fi").unwrap(), preset_9000);
    assert!(SysProxyManager::<FakeBackend>::proxy_is_disabled(
        &backend2.service_snapshot("Thunderbolt Bridge").unwrap()
    ));

    // Foreign proxy / PAC must be rejected without modification.
    backend.enable_service("Wi-Fi", 7890, &[]).unwrap();
    let before_foreign = backend.service_snapshot("Wi-Fi").unwrap();
    assert!(adopted.disable_from_diagnosis(7898, true).is_err());
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), before_foreign);
}

#[test]
fn diagnosis_enable_repairs_partial_own_without_saving_crossbow_port_as_snapshot() {
    // Part A: With pre-existing journal, preserve pre-Crossbow Wi-Fi preset (:9000).
    let dir = tempfile::tempdir().unwrap();
    let preset_9000 = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        secure: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        socks: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        ..Default::default()
    };
    let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
        .with_preset("Wi-Fi", preset_9000.clone());
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), ServiceSnapshot::default());

    mgr.enable_from_diagnosis(7898).unwrap();
    assert_eq!(mgr.inspect(7898).unwrap(), ProxyInspection::Configured);
    mgr.disable().unwrap();
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), preset_9000);

    // Part B: Without journal, leftover Crossbow :7898 must not be recorded as pre-Crossbow snapshot.
    let dir_no_journal = tempfile::tempdir().unwrap();
    let backend_no_journal = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"]);
    backend_no_journal
        .enable_service("Thunderbolt Bridge", 7898, &[])
        .unwrap();
    let mgr_no_journal = manager_with(backend_no_journal.clone(), &dir_no_journal);

    mgr_no_journal.enable_from_diagnosis(7898).unwrap();
    assert_eq!(
        mgr_no_journal.inspect(7898).unwrap(),
        ProxyInspection::Configured
    );
    mgr_no_journal.disable().unwrap();
    assert_eq!(mgr_no_journal.inspect(7898).unwrap(), ProxyInspection::Off);
}

#[test]
fn tun_clear_partial_own_rolls_back_tun_journal_on_disable_failure_and_tracks_windows_suspend() {
    let dir = tempfile::tempdir().unwrap();
    let preset_9000 = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        secure: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        socks: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        ..Default::default()
    };
    let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
        .with_preset("Wi-Fi", preset_9000.clone());
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();

    // Simulate restart + TUN active without memory state, Wi-Fi cleared, Thunderbolt Bridge leftover.
    let win_cfg = WindowsProxyConfig {
        flags: 3,
        server: "http=127.0.0.1:7898;https=127.0.0.1:7898;socks=127.0.0.1:7898".into(),
        bypass: "<local>".into(),
        pac_url: String::new(),
    };
    let leftover_tb = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 7898,
        }),
        windows: Some(win_cfg.clone()),
        ..Default::default()
    };
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), ServiceSnapshot::default());
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Thunderbolt Bridge".into(), leftover_tb.clone());
    backend
        .inner
        .disable_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Thunderbolt Bridge".into());

    let mgr_restarted = manager_with(backend.clone(), &dir);
    assert!(mgr_restarted.disable_from_diagnosis(7898, true).is_err());
    assert!(
        !mgr_restarted.tun_journal_path().exists(),
        "tun-proxy-journal.json must be rolled back on disable failure"
    );
    assert!(
        mgr_restarted.journal_path.exists(),
        "sysproxy-journal.json must remain for retry"
    );
    assert_eq!(
        backend.service_snapshot("Thunderbolt Bridge").unwrap(),
        leftover_tb
    );

    // Retry after clearing failure: succeeds and records windows_suspended_from.
    backend
        .inner
        .disable_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    mgr_restarted.disable_from_diagnosis(7898, true).unwrap();
    assert!(!mgr_restarted.journal_path.exists());
    assert!(mgr_restarted.tun_journal_path().exists());
    let saved: SuspendedSysProxy =
        serde_json::from_slice(&std::fs::read(mgr_restarted.tun_journal_path()).unwrap()).unwrap();
    assert_eq!(
        saved.windows_suspended_from.get("Thunderbolt Bridge"),
        Some(&win_cfg)
    );
}

#[test]
fn diagnosis_enable_clears_partial_optional_vpn_service_without_looping() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Tailscale"]).with_optional(&["Tailscale"]);
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Tailscale".into(),
            ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                ..Default::default()
            },
        );

    assert!(matches!(
        mgr.inspect(7898).unwrap(),
        ProxyInspection::PartialOwn { ref partial, .. } if partial == &vec!["Tailscale".to_string()]
    ));
    mgr.enable_from_diagnosis(7898).unwrap();
    assert_eq!(mgr.inspect(7898).unwrap(), ProxyInspection::Configured);
    assert!(SysProxyManager::<FakeBackend>::proxy_is_disabled(
        &backend.service_snapshot("Tailscale").unwrap()
    ));
}

#[test]
fn non_tun_clear_partial_own_handles_stale_journal_port_and_restores_partial_preset() {
    // Part A: journal.port (7897) differs from current inspected port (7898).
    let dir_a = tempfile::tempdir().unwrap();
    let backend_a = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"]);
    let mgr_old = manager_with(backend_a.clone(), &dir_a);
    mgr_old.enable(7897).unwrap();
    backend_a.enable_service("Wi-Fi", 7898, &[]).unwrap();
    backend_a.disable_service("Thunderbolt Bridge").unwrap();

    let mgr_new = manager_with(backend_a.clone(), &dir_a);
    mgr_new.disable_from_diagnosis(7898, false).unwrap();
    assert_eq!(mgr_new.inspect(7898).unwrap(), ProxyInspection::Off);
    assert!(!mgr_new.journal_path.exists());

    // Part B: partial service with pre-Crossbow preset in journal is restored, not wiped.
    let dir_b = tempfile::tempdir().unwrap();
    let preset_9000 = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        secure: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        socks: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        ..Default::default()
    };
    let backend_b = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
        .with_preset("Wi-Fi", preset_9000.clone())
        .with_preset("Thunderbolt Bridge", preset_9000.clone());
    let mgr_b = manager_with(backend_b.clone(), &dir_b);
    mgr_b.enable(7898).unwrap();
    backend_b
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Thunderbolt Bridge".into(),
            ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                ..Default::default()
            },
        );

    mgr_b.disable_from_diagnosis(7898, false).unwrap();
    assert_eq!(backend_b.service_snapshot("Wi-Fi").unwrap(), preset_9000);
    assert_eq!(
        backend_b.service_snapshot("Thunderbolt Bridge").unwrap(),
        preset_9000
    );
}

#[test]
fn strip_own_endpoints_clears_windows_config_when_crossbow_port_is_stripped() {
    let win_cfg = WindowsProxyConfig {
        flags: 3,
        server: "http=127.0.0.1:7898;https=127.0.0.1:9000;socks=127.0.0.1:7898".into(),
        bypass: "localhost".into(),
        pac_url: String::new(),
    };
    let mixed = ServiceSnapshot {
        windows: Some(win_cfg.clone()),
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 7898,
        }),
        secure: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        socks: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 7898,
        }),
        bypass: Some("localhost".into()),
    };
    let stripped = SysProxyManager::<FakeBackend>::strip_own_endpoints(&mixed, 7898);
    assert!(stripped.windows.is_none());
    assert!(stripped.web.is_none());
    assert_eq!(
        stripped.secure,
        Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        })
    );
    assert!(stripped.socks.is_none());
    assert_eq!(stripped.bypass.as_deref(), Some("localhost"));

    let all_own = ServiceSnapshot {
        windows: Some(win_cfg.clone()),
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 7898,
        }),
        secure: None,
        socks: None,
        bypass: Some("localhost".into()),
    };
    let stripped_off = SysProxyManager::<FakeBackend>::strip_own_endpoints(&all_own, 7898);
    assert_eq!(stripped_off, ServiceSnapshot::default());

    let untouched = ServiceSnapshot {
        windows: Some(win_cfg.clone()),
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 9000,
        }),
        secure: None,
        socks: None,
        bypass: Some("localhost".into()),
    };
    let kept = SysProxyManager::<FakeBackend>::strip_own_endpoints(&untouched, 7898);
    assert_eq!(kept.windows, Some(win_cfg));
}

static PANIC_HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

/// #851 验收测试：注入真实 panic 后，panic hook 必须自动无人值守恢复系统代理快照并清理 journal。
#[test]
fn panic_hook_restores_system_proxy_on_injected_panic() {
    let _guard = PANIC_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("sysproxy-journal.json");
    let preset = ServiceSnapshot {
        windows: None,
        web: Some(ProxyEndpoint {
            host: "proxy.corp.local".into(),
            port: 8080,
        }),
        secure: None,
        socks: None,
        bypass: Some("localhost".into()),
    };
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", preset.clone());
    let state = backend.inner.clone();
    let mgr = Arc::new(SysProxyManager::new(backend, journal.clone()));

    mgr.enable(7897).unwrap();
    assert!(mgr.status().enabled);
    assert!(journal.exists());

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
        panic!("injected panic for #851");
    });
    assert!(panicked.is_err());
    assert!(
        !mgr.status().enabled,
        "system proxy state should be cleared after panic"
    );
    assert!(
        !journal.exists(),
        "sysproxy journal should be removed after panic restore"
    );
    let restored = state.restored.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        restored.get("Wi-Fi"),
        Some(&preset),
        "original system proxy snapshot should be restored on panic"
    );
}

/// 恢复回调本身发生 panic 时必须被隔离，不能二次 panic 且不能锁死后续恢复。
#[test]
fn panic_recovery_isolates_panic_inside_recovery_hook() {
    let _guard = PANIC_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    struct ClearGuard;
    impl Drop for ClearGuard {
        fn drop(&mut self) {
            crate::lifecycle::exit_flow::clear_panic_recovery();
        }
    }
    let _clear = ClearGuard;

    crate::lifecycle::exit_flow::register_panic_recovery(|| {
        panic!("boom inside recovery");
    });
    crate::lifecycle::exit_flow::run_panic_recovery();

    let ran = Arc::new(AtomicBool::new(false));
    let ran_clone = Arc::clone(&ran);
    crate::lifecycle::exit_flow::register_panic_recovery(move || {
        ran_clone.store(true, Ordering::SeqCst);
    });
    crate::lifecycle::exit_flow::run_panic_recovery();
    assert!(ran.load(Ordering::SeqCst));
}
