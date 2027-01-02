use super::*;

/// 后台检测只观察第三方代理，不应关闭它或生成恢复日志。
#[test]
fn background_detection_does_not_change_external_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset(
        "Wi-Fi",
        ServiceSnapshot {
            web: Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: 7890,
            }),
            ..ServiceSnapshot::default()
        },
    );
    backend.enable_service("Wi-Fi", 7890, &[]).unwrap();
    let manager = manager_with(backend.clone(), &dir);
    for _ in 0..3 {
        assert!(manager.external_proxy_conflict_for_tun());
    }
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains("Wi-Fi"));
    assert!(!manager.tun_journal_path().exists());
    assert!(!dir.path().join("journal.json").exists());
}

/// 回归（#739）：仅开启 PAC 或 WPAD（手动槽位全关）时也必须识别为 TUN 外部代理冲突；
/// Crossbow 自身持有系统代理时不误报。
#[test]
fn tun_external_proxy_conflict_detects_pac_and_wpad_without_manual_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);

    assert!(!manager.external_proxy_conflict_for_tun());
    assert!(manager.ensure_unattended_tun_rebuild().is_ok());

    // 仅 PAC（flags=4, manual slots = None）
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Wi-Fi".into(),
            ServiceSnapshot {
                windows: Some(WindowsProxyConfig {
                    flags: 4,
                    pac_url: "http://127.0.0.1:18080/proxy.pac".into(),
                    ..Default::default()
                }),
                ..ServiceSnapshot::default()
            },
        );
    assert!(manager.external_proxy_conflict_for_tun());
    assert!(manager.ensure_unattended_tun_rebuild().is_err());

    // 仅 WPAD（flags=8, manual slots = None）
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Wi-Fi".into(),
            ServiceSnapshot {
                windows: Some(WindowsProxyConfig {
                    flags: 8,
                    ..Default::default()
                }),
                ..ServiceSnapshot::default()
            },
        );
    assert!(manager.external_proxy_conflict_for_tun());
    assert!(manager.ensure_unattended_tun_rebuild().is_err());

    // 恢复直连（flags=1）后冲突解除
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Wi-Fi".into(),
            ServiceSnapshot {
                windows: Some(WindowsProxyConfig {
                    flags: 1,
                    ..Default::default()
                }),
                ..ServiceSnapshot::default()
            },
        );
    assert!(!manager.external_proxy_conflict_for_tun());
    assert!(manager.ensure_unattended_tun_rebuild().is_ok());

    // Crossbow 自己持有系统代理（state = Some(7898)）时不误报冲突
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), ServiceSnapshot::default());
    manager.enable(7898).unwrap();
    assert!(!manager.external_proxy_conflict_for_tun());
}

/// 回归（#739）：部分服务读取失败时：
/// - 若其他健康服务存在 PAC/代理，仍准确报出冲突；
/// - 若其他健康服务均无代理，5s 看门狗 fail-open 不误报警，但重建前预检必须 fail-closed；
/// - 正在退出时看门狗返回 false，预检返回退出报错。
#[test]
fn tun_external_proxy_conflict_separates_watchdog_and_rebuild_on_errors_and_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Broken", "Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);

    backend
        .inner
        .snapshot_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Broken".into());

    // Broken 读取报错 + Wi-Fi 干净：看门狗 fail-open (false)，重建预检 fail-closed (Err)
    assert!(!manager.external_proxy_conflict_for_tun());
    assert!(manager.ensure_unattended_tun_rebuild().is_err());

    // Broken 读取报错 + Wi-Fi 开 PAC：健康服务冲突不被错误掩盖
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            "Wi-Fi".into(),
            ServiceSnapshot {
                windows: Some(WindowsProxyConfig {
                    flags: 4,
                    pac_url: "http://127.0.0.1:18080/proxy.pac".into(),
                    ..Default::default()
                }),
                ..ServiceSnapshot::default()
            },
        );
    assert!(manager.external_proxy_conflict_for_tun());
    assert!(manager.ensure_unattended_tun_rebuild().is_err());

    // 正在退出：看门狗停止冲突检测，重建预检拒绝操作
    backend
        .inner
        .snapshot_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    manager.begin_shutdown();
    assert!(!manager.external_proxy_conflict_for_tun());
    assert!(manager.ensure_unattended_tun_rebuild().is_err());
}

#[test]
fn poisoned_proxy_state_allows_status_and_exit_restore() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.enable(7898).unwrap();
    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = manager.state.lock().unwrap_or_else(|e| e.into_inner());
        panic!("poison proxy state");
    }));
    assert!(poisoned.is_err());
    assert!(manager.state.is_poisoned());
    assert!(manager.status().enabled);
    manager.prepare_exit(false).unwrap();
    assert!(!manager.status().enabled);
    assert!(backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key("Wi-Fi"));
}

#[test]
fn diagnostic_enable_is_idempotent_and_preserves_foreign_or_unreadable_settings() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
    let manager = manager_with(backend.clone(), &dir);
    assert_eq!(manager.inspect(7898).unwrap(), ProxyInspection::Off);
    manager.enable_from_diagnosis(7898).unwrap();
    let journal = std::fs::read(&manager.journal_path).unwrap();
    manager.enable_from_diagnosis(7898).unwrap();
    assert_eq!(std::fs::read(&manager.journal_path).unwrap(), journal);

    let mut current = backend.service_snapshot("Wi-Fi").unwrap();
    current.secure.as_mut().unwrap().port = 8989;
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), current.clone());
    assert_eq!(
        manager.inspect(7898).unwrap(),
        ProxyInspection::Mismatch {
            http: true,
            https: false,
            socks: true,
            auto_proxy_services: vec![],
            foreign_services: vec!["Wi-Fi".into()],
        }
    );
    assert!(manager.enable_from_diagnosis(7898).is_err());
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), current);

    backend
        .inner
        .snapshot_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Ethernet".into());
    assert!(manager.inspect(7898).is_err());
    assert!(manager.enable_from_diagnosis(7898).is_err());
}

#[test]
fn network_reapply_only_changes_primary_and_retains_original_journal() {
    let dir = tempfile::tempdir().unwrap();
    let original = ServiceSnapshot {
        bypass: Some("corp.example".into()),
        ..Default::default()
    };
    let backend =
        FakeBackend::new(&["Office WLAN", "Ethernet"]).with_preset("Office WLAN", original.clone());
    let manager = manager_with(backend.clone(), &dir);
    manager.enable(7898).unwrap();
    let saved = std::fs::read(&manager.journal_path).unwrap();
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Office WLAN".into(), ServiceSnapshot::default());
    backend.enable_service("Ethernet", 9000, &[]).unwrap();
    let foreign = backend.service_snapshot("Ethernet").unwrap();
    assert_eq!(
        manager.reapply_primary("Office WLAN", 7898).unwrap(),
        RecoveryProxyState::Owned
    );
    assert_eq!(std::fs::read(&manager.journal_path).unwrap(), saved);
    assert_eq!(backend.service_snapshot("Ethernet").unwrap(), foreign);
    manager.disable().unwrap();
    assert_eq!(backend.service_snapshot("Office WLAN").unwrap(), original);
    assert_eq!(backend.service_snapshot("Ethernet").unwrap(), foreign);
}

#[test]
fn network_reapply_checks_every_slot_and_automatic_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.enable(7898).unwrap();
    let owned = backend.service_snapshot("Wi-Fi").unwrap();
    for slot in 0..3 {
        let mut mixed = owned.clone();
        let ep = Some(ProxyEndpoint {
            host: "proxy.example".into(),
            port: 9000,
        });
        match slot {
            0 => mixed.web = ep,
            1 => mixed.secure = ep,
            _ => mixed.socks = ep,
        }
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("Wi-Fi".into(), mixed.clone());
        assert_eq!(
            manager.reapply_primary("Wi-Fi", 7898).unwrap(),
            RecoveryProxyState::Foreign
        );
        assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), mixed);
    }
    let pac = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: 4,
            pac_url: "http://pac.example/pac".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), pac.clone());
    assert_eq!(
        manager.reapply_primary("Wi-Fi", 7898).unwrap(),
        RecoveryProxyState::Foreign
    );
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), pac);
}

#[test]
fn network_reapply_failure_rolls_back_only_primary_and_preserves_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.enable(7898).unwrap();
    let ethernet = backend.service_snapshot("Ethernet").unwrap();
    let mut partial = backend.service_snapshot("Wi-Fi").unwrap();
    partial.secure = None;
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), partial.clone());
    backend
        .inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());
    let journal = std::fs::read(&manager.journal_path).unwrap();
    assert!(manager
        .reapply_primary("Wi-Fi", 7898)
        .unwrap_err()
        .contains("boom"));
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), partial);
    assert_eq!(backend.service_snapshot("Ethernet").unwrap(), ethernet);
    assert_eq!(std::fs::read(&manager.journal_path).unwrap(), journal);
    assert!(manager.status().enabled);
    backend
        .inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    assert_eq!(
        manager.reapply_primary("Wi-Fi", 7898).unwrap(),
        RecoveryProxyState::Owned
    );
}

#[test]
fn network_reapply_aborts_on_disabled_shutdown_unreadable_or_wrong_port() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);
    assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
    assert!(!manager.journal_path.exists());
    manager.enable(7898).unwrap();
    assert!(manager.reapply_primary("Wi-Fi", 7899).is_err());
    assert!(manager.reapply_primary("Unknown", 7898).is_err());
    backend
        .inner
        .snapshot_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());
    assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
    backend
        .inner
        .snapshot_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    manager.shutting_down.store(true, Ordering::SeqCst);
    assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
    manager.shutting_down.store(false, Ordering::SeqCst);
    manager.disable().unwrap();
    assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
    assert_eq!(
        backend.service_snapshot("Wi-Fi").unwrap(),
        ServiceSnapshot::default()
    );
}

#[test]
fn queued_network_reapply_cannot_resurrect_disabled_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = Arc::new(manager_with(backend.clone(), &dir));
    manager.enable(7898).unwrap();
    let operation = manager.operation.lock().unwrap_or_else(|e| e.into_inner());
    let queued = manager.clone();
    let worker = std::thread::spawn(move || queued.reapply_primary("Wi-Fi", 7898));
    // 模拟先取得操作锁的关闭事务；后来的恢复必须在锁内重新读取意图。
    manager.disable_locked().unwrap();
    drop(operation);
    assert!(worker.join().unwrap().is_err());
    assert!(!manager.status().enabled);
    assert!(!manager.journal_path.exists());
    assert_eq!(
        backend.service_snapshot("Wi-Fi").unwrap(),
        ServiceSnapshot::default()
    );
}

#[test]
fn new_primary_is_added_without_replacing_other_original_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "New Ethernet"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.enable(7898).unwrap();
    let mut old = manager.read_journal().unwrap();
    old.snapshot.remove("New Ethernet");
    manager.write_journal(7898, &old.snapshot).unwrap();
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("New Ethernet".into(), ServiceSnapshot::default());
    manager.reapply_primary("New Ethernet", 7898).unwrap();
    let new = manager.read_journal().unwrap();
    assert_eq!(new.snapshot["Wi-Fi"], old.snapshot["Wi-Fi"]);
    assert_eq!(new.snapshot["New Ethernet"], ServiceSnapshot::default());
    manager.disable().unwrap();
    assert_eq!(
        backend.service_snapshot("New Ethernet").unwrap(),
        ServiceSnapshot::default()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn unattended_timeout_kills_children_before_they_can_write_late() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("late-write");
    let script = format!("sleep 0.2; touch '{}'", marker.display());
    let args = vec!["-c".to_string(), script];
    assert!(NetworkSetup::run_commands_until(
        &[("/bin/sh", args.as_slice())],
        false,
        std::time::Duration::from_millis(20)
    )
    .is_err());
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert!(!marker.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn unattended_shell_does_not_require_interactive_authorization() {
    let _guard = crate::lifecycle::authorization::BackgroundGuard::enter();
    assert!(crate::lifecycle::authorization::require_interactive().is_err());
    assert!(NetworkSetup::run_commands_until(
        &[("/usr/bin/true", &[])],
        false,
        std::time::Duration::from_secs(5)
    )
    .is_ok());
    assert!(NetworkSetup::run_commands_until(
        &[("/usr/bin/false", &[])],
        false,
        std::time::Duration::from_secs(5)
    )
    .is_err());
}
