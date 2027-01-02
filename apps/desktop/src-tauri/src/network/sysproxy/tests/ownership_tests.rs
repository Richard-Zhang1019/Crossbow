use super::*;

fn owned_snapshot(port: u16) -> ServiceSnapshot {
    let ep = Some(ProxyEndpoint {
        host: "127.0.0.1".into(),
        port,
    });
    ServiceSnapshot {
        web: ep.clone(),
        secure: ep.clone(),
        socks: ep,
        bypass: None,
        windows: None,
    }
}

fn external_snapshot(port: u16) -> ServiceSnapshot {
    let ep = Some(ProxyEndpoint {
        host: "127.0.0.1".into(),
        port,
    });
    ServiceSnapshot {
        web: ep.clone(),
        secure: ep.clone(),
        socks: ep,
        bypass: None,
        windows: None,
    }
}

/// 正常退出：仍归 Crossbow → 按快照还原（快照端口存活时写回原端口）。
#[test]
fn exit_restores_owned_settings() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let live_port = listener.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(live_port));
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    assert!(dir.path().join("journal.json").exists());

    mgr.prepare_exit(false).unwrap();

    let restored = backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let snap = restored.get("Wi-Fi").unwrap();
    assert_eq!(snap.web.as_ref().unwrap().port, live_port);
    assert!(!dir.path().join("journal.json").exists());
    assert!(!mgr.status().enabled);
}

/// #519：快照端口已无监听 → 退出写回改为关闭接管，不写回死端口。
#[test]
fn exit_clears_dead_snapshot_ports() {
    let dir = tempfile::tempdir().unwrap();
    // 动态确定一个当下确认无监听的端口：硬编码端口在本机可能恰好
    // 被其他代理实例占用（port_has_listener 为真时按语义写回，测试
    // 就失去了确定性）。
    let dead_port = {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        port
    };
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(dead_port));
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();

    mgr.prepare_exit_unattended_for_test(false).unwrap();

    let restored = backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let snap = restored.get("Wi-Fi").unwrap();
    assert!(
        snap.web.is_none() && snap.secure.is_none() && snap.socks.is_none(),
        "死端口快照应清空而非写回：{snap:?}"
    );
    assert!(!dir.path().join("journal.json").exists());
}

/// #519：无人值守恢复失败时保留 journal，且不阻塞本次退出。
#[test]
fn exit_restore_failure_keeps_journal_without_blocking_exit() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
    backend
        .inner
        .restore_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();

    mgr.prepare_exit_unattended_for_test(false).unwrap();

    assert!(
        dir.path().join("journal.json").exists(),
        "失败时 journal 应保留"
    );
}

#[test]
fn exit_snapshot_read_failure_keeps_journal_without_blocking_exit() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    backend
        .inner
        .snapshot_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());

    mgr.prepare_exit_unattended_for_test(false).unwrap();

    assert!(
        dir.path().join("journal.json").exists(),
        "读取服务状态失败时必须保留 journal 供下次恢复"
    );
}

#[test]
fn exit_restores_tun_snapshot_without_interactive_authorization() {
    let dir = tempfile::tempdir().unwrap();
    let original = ServiceSnapshot {
        web: Some(ProxyEndpoint {
            host: "proxy.example".into(),
            port: 8888,
        }),
        ..Default::default()
    };
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", original.clone());
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    mgr.suspend_for_tun().unwrap();
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), ServiceSnapshot::default());

    mgr.prepare_exit_unattended_for_test(true).unwrap();

    assert_eq!(
        backend
            .inner
            .unattended_restore_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice(),
        ["Wi-Fi"]
    );
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), original);
    assert!(!mgr.tun_journal_path().exists());
}

/// 正常退出：其他客户端接管 → 不还原，保留其配置，journal 清理。
#[test]
fn exit_keeps_settings_taken_over_by_another_client() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();

    // 另一个客户端把 Wi-Fi 改写为自己的 7890
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), external_snapshot(7890));

    mgr.prepare_exit(false).unwrap();

    // restore_service 未被调用——第三方配置保留
    assert!(backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert_eq!(
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get("Wi-Fi")
            .unwrap()
            .web
            .as_ref()
            .unwrap()
            .port,
        7890
    );
    assert!(!dir.path().join("journal.json").exists());
    assert!(!mgr.status().enabled);
}

/// 崩溃重启兜底（recover_stale）：同样按归属核对。
#[test]
fn recover_stale_respects_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
    {
        let mgr = manager_with(backend.clone(), &dir);
        mgr.enable(7898).unwrap();
        // 模拟崩溃：mgr 直接丢弃，journal 留在盘上
    }

    // 被接管场景
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), external_snapshot(7890));
    {
        let mgr = manager_with(backend.clone(), &dir);
        mgr.recover_stale();
    }
    assert!(backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert!(!dir.path().join("journal.json").exists());

    // 归属未变场景：重建 journal 再 recover → 还原
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove("Wi-Fi");
    {
        let mgr = manager_with(backend.clone(), &dir);
        mgr.enable(7898).unwrap();
    }
    {
        let mgr = manager_with(backend.clone(), &dir);
        mgr.recover_stale();
    }
    let restored = backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        restored.get("Wi-Fi").unwrap().web.as_ref().unwrap().port,
        7890
    );
}

/// 部分接管：归属的还原、被接管的跳过。
#[test]
fn partial_takeover_restores_only_owned() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"])
        .with_preset("Wi-Fi", owned_snapshot(7890))
        .with_preset("Ethernet", owned_snapshot(7890));
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();

    // Ethernet 被其他客户端接管
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Ethernet".into(), external_snapshot(7890));

    mgr.prepare_exit(false).unwrap();

    let restored = backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert!(restored.contains_key("Wi-Fi"));
    assert!(!restored.contains_key("Ethernet"));
}

/// TUN 挂起恢复：TUN 期间被其他客户端接管 → 不还原其配置。
#[test]
fn tun_restore_keeps_settings_taken_over_during_tun() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    let suspended = mgr.suspend_for_tun().unwrap();

    // TUN 期间其他客户端开启自己的代理
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Wi-Fi".into(), external_snapshot(7890));

    mgr.restore_after_failed_tun(suspended).unwrap();

    assert!(backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert_eq!(
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get("Wi-Fi")
            .unwrap()
            .web
            .as_ref()
            .unwrap()
            .port,
        7890
    );
}

/// v1 旧格式 journal（enabled+port，无快照）：崩溃重启兜底退回
/// 全量关闭——不能让指向已退出实例的残留代理悬空（#33/#356 回归防护）。
#[test]
fn recover_stale_v1_journal_falls_back_to_full_disable() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
    {
        let mgr = manager_with(backend.clone(), &dir);
        mgr.enable(7898).unwrap();
    }
    std::fs::write(
        dir.path().join("journal.json"),
        r#"{"enabled":true,"port":7898}"#,
    )
    .unwrap();
    let mgr = manager_with(backend.clone(), &dir);
    assert!(mgr.recover_stale());
    assert!(backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert!(backend
        .inner
        .restored
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());
    assert!(!dir.path().join("journal.json").exists());
}

/// v2 journal 快照为空（快照捕获失败的残留）：按 journal 端口只关闭
/// 仍归属 Crossbow 的服务，被接管的保留。
#[test]
fn exit_with_empty_snapshot_disables_only_owned() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    std::fs::write(
        dir.path().join("journal.json"),
        r#"{"port":7898,"snapshot":{}}"#,
    )
    .unwrap();
    backend
        .inner
        .current
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert("Ethernet".into(), external_snapshot(7890));

    mgr.prepare_exit(false).unwrap();

    let enabled = backend
        .inner
        .enabled
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert!(!enabled.contains("Wi-Fi"));
    assert!(enabled.contains("Ethernet"));
}

/// TUN 恢复：读取当前设置失败 → 整体失败并保留 TUN journal 供重试，
/// 不静默清掉双 journal 丢失用户原设置。
#[test]
fn tun_restore_keeps_journal_when_snapshot_read_fails() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::new(&["Wi-Fi"]);
    let mgr = manager_with(backend.clone(), &dir);
    mgr.enable(7898).unwrap();
    let suspended = mgr.suspend_for_tun().unwrap();
    backend
        .inner
        .snapshot_fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Wi-Fi".into());

    assert!(mgr.restore_after_failed_tun(suspended).is_err());
    assert!(dir.path().join("tun-proxy-journal.json").exists());
}

#[test]
fn custom_bypass_applies_on_enable_updates_live_without_clobbering_journal_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let original = ServiceSnapshot {
        bypass: Some("preexisting.example".into()),
        ..Default::default()
    };
    let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]).with_preset("Wi-Fi", original.clone());
    let mgr = manager_with(backend.clone(), &dir);

    mgr.set_bypass(vec!["*.corp.local".into(), "10.20.0.0/16".into()]);
    mgr.enable(7897).unwrap();
    let journal_before = std::fs::read(dir.path().join("journal.json")).unwrap();
    let wifi = backend.service_snapshot("Wi-Fi").unwrap();
    assert_eq!(
        wifi.bypass.as_deref(),
        Some("127.0.0.1\nlocalhost\n*.corp.local\n10.20.0.0/16")
    );

    // Live update while enabled updates owned services without replacing the original journal snapshot.
    mgr.update_bypass(vec!["git.internal".into()]).unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("journal.json")).unwrap(),
        journal_before
    );
    assert_eq!(
        backend.service_snapshot("Wi-Fi").unwrap().bypass.as_deref(),
        Some("127.0.0.1\nlocalhost\ngit.internal")
    );

    // Failure on second service rolls back the first service and keeps the previous bypass list.
    backend
        .inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push("Ethernet".into());
    assert!(mgr.update_bypass(vec!["broken.internal".into()]).is_err());
    assert_eq!(
        backend.service_snapshot("Wi-Fi").unwrap().bypass.as_deref(),
        Some("127.0.0.1\nlocalhost\ngit.internal")
    );
    assert_eq!(mgr.bypass_entries(), vec!["git.internal".to_string()]);

    backend
        .inner
        .fail_on
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    mgr.disable().unwrap();
    assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), original);
}

#[test]
fn set_bypass_sanitizes_invalid_entries() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = manager_with(FakeBackend::new(&["Wi-Fi"]), &dir);
    mgr.set_bypass(vec![
        " *.corp.local ".into(),
        "-flag".into(),
        "Empty".into(),
        "bad host".into(),
        "10.20.0.0/16".into(),
    ]);
    assert_eq!(
        mgr.bypass_entries(),
        vec!["*.corp.local".to_string(), "10.20.0.0/16".to_string()]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn networksetup_enable_commands_merges_custom_bypass() {
    let commands =
        NetworkSetup::enable_commands("Wi-Fi", 7897, &["*.corp.local".into(), "localhost".into()]);
    let bypass_cmd = commands.last().unwrap();
    assert_eq!(
        bypass_cmd.first().map(String::as_str),
        Some("-setproxybypassdomains")
    );
    assert!(bypass_cmd.iter().any(|arg| arg == "*.corp.local"));
    assert_eq!(
        bypass_cmd
            .iter()
            .filter(|arg| arg.as_str() == "localhost")
            .count(),
        1
    );
}

#[test]
fn english_errors_contain_no_cjk_characters() {
    let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    crossbow_core::i18n::with_lang(crossbow_core::i18n::Lang::En, || {
        let dir = tempfile::tempdir().unwrap();
        let mgr = manager_with(FakeBackend::new(&[]), &dir);
        let mut samples = vec![
            mgr.inspect(7897).unwrap_err(),
            mgr.retry_restore(true, false).unwrap_err(),
        ];
        mgr.begin_shutdown();
        samples.push(mgr.enable(7897).unwrap_err());
        for msg in &samples {
            assert!(
                !has_cjk(msg),
                "expected English-only error without CJK characters, got: {msg}"
            );
        }
    });
}
