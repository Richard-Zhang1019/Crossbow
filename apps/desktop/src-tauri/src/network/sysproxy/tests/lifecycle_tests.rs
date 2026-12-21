use super::*;

#[test]
fn enable_writes_journal_disable_clears() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = manager_with(FakeBackend::new(&["Wi-Fi", "Ethernet"]), &dir);
    mgr.enable(7897).unwrap();
    assert!(mgr.status().enabled);
    assert_eq!(mgr.status().port, 7897);
    assert!(dir.path().join("journal.json").exists());

    mgr.disable().unwrap();
    assert!(!mgr.status().enabled);
    assert!(!dir.path().join("journal.json").exists());
}

#[test]
fn enable_all_failed_is_error() {
    let dir = tempfile::tempdir().unwrap();
    let b = FakeBackend::new(&["Wi-Fi"]);
    b.inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());
    let mgr = manager_with(b, &dir);
    assert!(mgr.enable(7897).is_err());
    assert!(!mgr.status().enabled);
}

/// 部分网卡开启失败时，已修改与未修改的服务都应恢复原快照。
#[test]
fn partial_enable_failure_restores_all_services() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Ethernet", "Wi-Fi"]);
    backend
        .inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());
    let mgr = manager_with(backend.clone(), &dir);
    assert!(mgr.enable(7897).is_err());
    assert!(!mgr.status().enabled);
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert_eq!(
        backend
            .inner
            .restored
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        2
    );
    assert!(!dir.path().join("journal.json").exists());
}

/// 恢复失败须保留日志并继续其他服务；修复权限后同一实例可重试。
#[test]
fn failed_rollback_keeps_journal_and_retry_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Ethernet", "Wi-Fi"]);
    backend
        .inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());
    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Ethernet".into());
    let mgr = manager_with(backend.clone(), &dir);
    assert!(mgr.enable(7897).unwrap_err().contains("回滚未完成"));
    assert!(dir.path().join("journal.json").exists());
    assert_eq!(
        backend
            .inner
            .restored
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        2
    );
    backend
        .inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    mgr.enable(7897).unwrap();
    assert!(mgr.status().enabled);
    mgr.disable().unwrap();
    assert!(!mgr.status().enabled);
    assert!(!dir.path().join("journal.json").exists());
}

#[test]
fn failed_tun_proxy_restore_keeps_journal_for_user_retry() {
    let dir = tempfile::tempdir().unwrap();
    let original = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "proxy.example".into(),
            port: 8888,
        }),
        ..Default::default()
    };
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", original.clone());
    let manager = manager_with(backend.clone(), &dir);
    let suspended = manager.suspend_for_tun().unwrap();
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), ServiceSnapshot::default());
    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());

    assert!(manager.restore_after_failed_tun(suspended).is_err());
    assert!(dir.path().join("tun-proxy-journal.json").exists());

    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    manager.retry_restore(false, true).unwrap();
    assert!(!dir.path().join("tun-proxy-journal.json").exists());
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), original);
}

#[test]
fn old_recovery_action_preserves_a_running_cores_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend, &dir);
    manager.enable(7897).unwrap();
    assert!(manager.retry_restore(true, false).is_err());
    manager.retry_restore(true, true).unwrap();
    assert_eq!(manager.status().port, 7897);
    assert!(dir.path().join("journal.json").exists());
}

#[test]
fn wininet_suspension_retains_inactive_settings_without_claiming_new_ones() {
    let before = ServiceSnapshot {
        windows: Some(WindowsProxyConfig {
            flags: 1 | 2 | 4,
            server: "proxy.example:8888".into(),
            pac_url: "https://proxy.example/settings.pac".into(),
            bypass: "<local>".into(),
        }),
        ..Default::default()
    };
    let mut suspended = before.clone();
    suspended.windows.as_mut().unwrap().flags = 1;
    assert!(FakeManager::service_untouched_since_suspend(
        &suspended,
        before.windows.as_ref()
    ));
    suspended.windows.as_mut().unwrap().flags |= 4;
    assert!(!FakeManager::service_untouched_since_suspend(
        &suspended,
        before.windows.as_ref()
    ));
    suspended.windows.as_mut().unwrap().flags = 1;
    suspended.windows.as_mut().unwrap().pac_url = "https://other.example/settings.pac".into();
    assert!(!FakeManager::service_untouched_since_suspend(
        &suspended,
        before.windows.as_ref()
    ));
}

#[test]
fn user_retry_restores_proxy_journal_after_failure() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.enable(7897).unwrap();
    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());

    assert!(manager.retry_restore(false, false).is_err());
    assert!(dir.path().join("journal.json").exists());
    assert!(manager.status().enabled);

    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    manager.retry_restore(false, false).unwrap();
    assert!(!dir.path().join("journal.json").exists());
    assert!(!manager.status().enabled);
}

/// 退出清理必须等待尚未完成的授权写入，不能提前删除恢复日志。
#[test]
fn cleanup_waits_for_pending_enable_before_clearing_journal() {
    use std::sync::mpsc;
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    *backend
        .inner
        .before_enable
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
        entered_tx.send(()).unwrap();
        release_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recv()
            .unwrap();
    }));
    let manager = Arc::new(manager_with(backend.clone(), &dir));
    let enabling = manager.clone();
    let enable = std::thread::spawn(move || enabling.enable(7897));
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let (cleanup_tx, cleanup_rx) = mpsc::channel();
    let cleaning = manager.clone();
    let cleanup = std::thread::spawn(move || {
        let result = cleaning.disable();
        cleanup_tx.send(()).unwrap();
        result
    });
    let completed_early = cleanup_rx.recv_timeout(Duration::from_millis(100)).is_ok();
    let journal_preserved = dir.path().join("journal.json").exists();
    release_tx.send(()).unwrap();
    enable.join().unwrap().unwrap();
    cleanup.join().unwrap().unwrap();
    assert!(!completed_early, "清理不能越过等待中的授权");
    assert!(journal_preserved, "授权结束前必须保留恢复快照");
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert!(!manager.status().enabled);
    assert!(!dir.path().join("journal.json").exists());
}

/// 已进入退出流程的实例不能再次开启代理。
#[test]
fn shutdown_rejects_new_enable_requests() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.begin_shutdown();
    assert!(manager.enable(7897).unwrap_err().contains("正在退出"));
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert!(!dir.path().join("journal.json").exists());
}

/// 退出恢复被取消时保留代理与恢复日志，授权修复后可继续使用并重新退出。
#[test]
fn failed_exit_restore_reopens_proxy_operations_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.enable(7897).unwrap();
    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());
    if cfg!(target_os = "macos") {
        manager.prepare_exit(false).unwrap();
        assert!(manager.status().enabled);
        assert!(dir.path().join("journal.json").exists());
        assert!(manager.shutting_down.load(Ordering::SeqCst));
        return;
    }
    assert!(manager.prepare_exit(false).is_err());
    assert!(manager.status().enabled);
    assert!(dir.path().join("journal.json").exists());
    assert!(!manager.shutting_down.load(Ordering::SeqCst));
    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    manager.enable(7897).unwrap();
    manager.prepare_exit(false).unwrap();
    assert!(!manager.status().enabled);
    assert!(!dir.path().join("journal.json").exists());
}

/// 自动恢复预检需要授权时只返回提示，原 TUN 快照与当前代理不得被改写。
#[test]
fn unattended_restore_preflight_keeps_saved_state() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let manager = manager_with(backend.clone(), &dir);
    manager.suspend_for_tun().unwrap();
    let before = std::fs::read(manager.tun_journal_path()).unwrap();
    backend
        .inner
        .restore_needs_auth
        .store(true, Ordering::SeqCst);
    assert!(manager
        .ensure_unattended_tun_restore()
        .unwrap_err()
        .contains("手动"));
    assert_eq!(std::fs::read(manager.tun_journal_path()).unwrap(), before);
    assert!(backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    backend
        .inner
        .restore_needs_auth
        .store(false, Ordering::SeqCst);
    assert!(manager.ensure_unattended_tun_restore().is_ok());
}

/// 恢复无需授权也可能需要重新挂起外部代理，后台重建应提前拒绝。
#[test]
fn unattended_rebuild_rejects_external_proxy_even_when_restore_needs_no_auth() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 7890,
        }),
        ..ServiceSnapshot::default()
    };
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", snapshot);
    let manager = manager_with(backend.clone(), &dir);
    manager.suspend_for_tun().unwrap();
    let before = std::fs::read(manager.tun_journal_path()).unwrap();
    backend.enable_service("Wi-Fi", 7890, &[]).unwrap();
    assert!(manager.ensure_unattended_tun_restore().is_ok());
    assert!(manager
        .ensure_unattended_tun_rebuild()
        .unwrap_err()
        .contains("手动"));
    assert_eq!(std::fs::read(manager.tun_journal_path()).unwrap(), before);
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains("Wi-Fi"));
    assert!(backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
}

/// 授权等待期间开始退出，稍后成功的写入须回滚而不能报告已开启。
#[test]
fn shutdown_during_authorization_rolls_back_late_enable() {
    use std::sync::mpsc;
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    *backend
        .inner
        .before_enable
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
        entered_tx.send(()).unwrap();
        release_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recv()
            .unwrap();
    }));
    let manager = Arc::new(manager_with(backend.clone(), &dir));
    let enabling = manager.clone();
    let enable = std::thread::spawn(move || enabling.enable(7897));
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    manager.begin_shutdown();
    release_tx.send(()).unwrap();
    assert!(enable.join().unwrap().unwrap_err().contains("正在退出"));
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert!(!manager.status().enabled);
    assert!(!dir.path().join("journal.json").exists());
}

/// 健康检查排队期间用户已开启代理时，不得沿旧状态将其关闭。
#[test]
fn queued_tun_health_cleanup_preserves_newly_enabled_proxy() {
    use std::sync::mpsc;
    use std::time::Duration;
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
    let manager = Arc::new(manager_with(backend.clone(), &dir));
    manager.suspend_for_tun().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    *backend
        .inner
        .before_enable
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
        entered_tx.send(()).unwrap();
        release_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recv()
            .unwrap();
    }));
    let enabling = manager.clone();
    let enable = std::thread::spawn(move || enabling.enable_during_tun(7897));
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let cleaning = manager.clone();
    let cleanup = std::thread::spawn(move || cleaning.external_proxy_conflict_for_tun());
    release_tx.send(()).unwrap();
    enable.join().unwrap().unwrap();
    assert!(!cleanup.join().unwrap());
    assert!(manager.status().enabled);
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains("Wi-Fi"));
    assert!(dir.path().join("journal.json").exists());
    assert!(!manager.tun_journal_path().exists());
}

#[test]
fn stale_journal_triggers_restore() {
    let dir = tempfile::tempdir().unwrap();
    // 第一次会话：开启后「崩溃」（manager 直接丢弃，journal 残留）。
    {
        let mgr = manager_with(FakeBackend::new(&["Wi-Fi"]), &dir);
        let _ = mgr.enable(7897);
    }
    assert!(dir.path().join("journal.json").exists());

    // 第二次会话启动：识别残留并还原。
    let mgr = manager_with(FakeBackend::new(&["Wi-Fi"]), &dir);
    assert!(mgr.recover_stale());
    assert!(!dir.path().join("journal.json").exists());
}

/// 关闭时按快照还原第三方客户端的原设置（而不是一刀切关掉）。
#[test]
fn disable_restores_original_settings() {
    let dir = tempfile::tempdir().unwrap();
    let preset = ServiceSnapshot {
        windows: None,
        bypass: None,
        web: Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 7890,
        }),
        secure: None,
        socks: None,
    };
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", preset.clone());
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7897).unwrap();
    mgr.disable().unwrap();

    let restored = backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let snap = restored.get("Wi-Fi").expect("restore called");
    assert_eq!(
        snap.web,
        Some(ProxyEndpoint {
            host: "127.0.0.1".into(),
            port: 7890,
        })
    );
    assert_eq!(snap.secure, None);
}

/// 无原设置（原本全关）时，关闭走逐服务还原路径且各槽位归零（等价全关）。
#[test]
fn disable_with_empty_preset_restores_off() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7897).unwrap();
    mgr.disable().unwrap();
    let restored = backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let snap = restored.get("Wi-Fi").expect("restore called");
    assert_eq!(*snap, ServiceSnapshot::default());
    assert!(!dir.path().join("journal.json").exists());
}
