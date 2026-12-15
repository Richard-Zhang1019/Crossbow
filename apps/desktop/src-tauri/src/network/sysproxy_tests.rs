    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;

    /// TUN 关闭在前一个锁持有者完成，排队的检测必须跳过外部代理。
    #[test]
    fn queued_background_check_rechecks_tun_after_lock() {
        use std::sync::mpsc;
        use std::time::Duration;
        let operation = Arc::new(Mutex::new(()));
        let enabled = Arc::new(AtomicBool::new(true));
        let detected = Arc::new(AtomicBool::new(false));
        let lock = operation.lock().unwrap_or_else(|e| e.into_inner());
        let (started_tx, started_rx) = mpsc::channel();
        let queued_op = operation.clone();
        let queued_flag = enabled.clone();
        let queued_detected = detected.clone();
        let check = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            check_external_proxy_for_tun(
                &queued_op,
                || queued_flag.load(Ordering::SeqCst),
                || {
                    queued_detected.store(true, Ordering::SeqCst);
                    true
                },
            )
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        enabled.store(false, Ordering::SeqCst);
        drop(lock);
        assert!(!check.join().unwrap());
        assert!(!detected.load(Ordering::SeqCst));
        assert!(check_external_proxy_for_tun(&operation, || true, || true));
    }

    /// 用户关闭提示后重复检测不再次展示，只有冲突解除后才重新提示。
    #[test]
    fn external_proxy_notice_is_once_per_conflict() {
        let mut notice = ExternalProxyNotice::default();
        assert_eq!(notice.update(false), None);
        assert_eq!(notice.update(true), Some(true));
        for _ in 0..20 {
            assert_eq!(notice.update(true), None);
        }
        assert_eq!(notice.update(false), Some(false));
        assert_eq!(notice.update(false), None);
        assert_eq!(notice.update(true), Some(true));
    }

    #[test]
    fn windows_protocol_map_and_single_server_are_parsed_exactly() {
        let settings = WindowsProxyConfig {
            flags: 3,
            server: "http=127.0.0.1:7897;https=127.0.0.1:7898;socks=[::1]:7899".into(),
            ..WindowsProxyConfig::default()
        };
        assert_eq!(
            settings.endpoint("https"),
            Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: 7898
            })
        );
        assert_eq!(
            settings.endpoint("socks"),
            Some(ProxyEndpoint {
                host: "::1".into(),
                port: 7899
            })
        );
        let single = WindowsProxyConfig {
            server: "localhost:7897".into(),
            ..settings.clone()
        };
        assert_eq!(single.endpoint("https").unwrap().port, 7897);
        let off = WindowsProxyConfig {
            flags: 1,
            ..settings
        };
        assert_eq!(off.endpoint("https"), None);
    }

    #[test]
    fn windows_pac_and_bypass_survive_proxy_journal_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let original = ServiceSnapshot {
            windows: Some(WindowsProxyConfig {
                flags: 13,
                server: "http=proxy.example:8080;https=secure.example:8443".into(),
                bypass: "<local>;*.example;host with spaces".into(),
                pac_url: "https://config.example/proxy.pac".into(),
            }),
            ..ServiceSnapshot::default()
        };
        let backend = FakeBackend::new(&["Windows"]).with_preset("Windows", original.clone());
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7897).unwrap();
        manager.disable().unwrap();
        assert_eq!(
            backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("Windows"),
            Some(&original)
        );
        let legacy: ServiceSnapshot =
            serde_json::from_str(r#"{"web":null,"secure":null,"socks":null,"bypass":"<local>"}"#)
                .unwrap();
        assert!(legacy.windows.is_none());
    }

    #[test]
    fn parses_service_list_skipping_disabled() {
        let out = "An asterisk (*) denotes that a network service is disabled.\nWi-Fi\n*Disabled LAN\nThunderbolt Bridge\n\n";
        assert_eq!(
            parse_services(out),
            vec!["Wi-Fi".to_string(), "Thunderbolt Bridge".to_string()]
        );
    }

    #[test]
    fn parses_enabled_flag() {
        assert!(parse_proxy_enabled(
            "Enabled: Yes\nServer: 127.0.0.1\nPort: 7897\n"
        ));
        assert!(!parse_proxy_enabled("Enabled: No\nServer: \nPort: 0\n"));
    }

    #[test]
    fn parses_endpoint_from_getwebproxy_output() {
        let ep = parse_endpoint(
            "Enabled: Yes\nServer: 127.0.0.1\nPort: 7890\nAuthenticated Proxy Enabled: 0\n",
        )
        .unwrap();
        assert_eq!(ep.host, "127.0.0.1");
        assert_eq!(ep.port, 7890);
        assert!(parse_endpoint("Enabled: No\nServer: \nPort: 0\n").is_none());
    }

    #[derive(Clone)]
    struct FakeBackend {
        inner: Arc<FakeState>,
    }

    struct FakeState {
        services: Vec<String>,
        optional_services: Mutex<BTreeSet<String>>,
        enabled: Mutex<HashSet<String>>,
        fail_on: Mutex<Vec<String>>,
        disable_fail_on: Mutex<Vec<String>>,
        restore_fail_on: Mutex<Vec<String>>,
        snapshot_fail_on: Mutex<Vec<String>>,
        unattended_restore_on: Mutex<Vec<String>>,
        restore_needs_auth: AtomicBool,
        before_enable: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
        /// 各服务 enable 前的原设置（模拟第三方客户端已配置的场景）。
        presets: Mutex<BTreeMap<String, ServiceSnapshot>>,
        /// restore_service 调用记录（断言还原内容用）。
        restored: Mutex<BTreeMap<String, ServiceSnapshot>>,
        /// 各服务现行设置（enable 写入 / restore 写回 / disable 清空）——
        /// #458 归属核对的读取源。
        current: Mutex<BTreeMap<String, ServiceSnapshot>>,
    }

    impl FakeBackend {
        fn new(services: &[&str]) -> Self {
            Self {
                inner: Arc::new(FakeState {
                    services: services.iter().map(|s| s.to_string()).collect(),
                    optional_services: Mutex::new(BTreeSet::new()),
                    enabled: Mutex::new(HashSet::new()),
                    fail_on: Mutex::new(vec![]),
                    disable_fail_on: Mutex::new(vec![]),
                    restore_fail_on: Mutex::new(vec![]),
                    snapshot_fail_on: Mutex::new(vec![]),
                    unattended_restore_on: Mutex::new(vec![]),
                    restore_needs_auth: AtomicBool::new(false),
                    before_enable: Mutex::new(None),
                    presets: Mutex::new(BTreeMap::new()),
                    restored: Mutex::new(BTreeMap::new()),
                    current: Mutex::new(BTreeMap::new()),
                }),
            }
        }

        fn with_preset(self, service: &str, snap: ServiceSnapshot) -> Self {
            self.inner
                .presets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string(), snap);
            self
        }

        fn with_optional(self, services: &[&str]) -> Self {
            {
                let mut optional = self
                    .inner
                    .optional_services
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for service in services {
                    optional.insert((*service).to_string());
                }
            }
            self
        }
    }

    impl SysProxyBackend for FakeBackend {
        fn optional_services(&self) -> Result<BTreeSet<String>, String> {
            Ok(self
                .inner
                .optional_services
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone())
        }
        fn enable_service_unattended(
            &self,
            service: &str,
            port: u16,
            extra_bypass: &[String],
        ) -> Result<(), String> {
            self.enable_service(service, port, extra_bypass)
        }
        fn restore_service_unattended(
            &self,
            service: &str,
            snap: &ServiceSnapshot,
        ) -> Result<(), String> {
            self.inner
                .unattended_restore_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(service.to_string());
            self.restore_service(service, snap)
        }
        fn disable_service_unattended(&self, service: &str) -> Result<(), String> {
            self.disable_service(service)
        }
        fn restoration_requires_authorization(
            &self,
            _: &BTreeMap<String, ServiceSnapshot>,
        ) -> Result<bool, String> {
            Ok(self.inner.restore_needs_auth.load(Ordering::SeqCst))
        }
        fn list_services(&self) -> Result<Vec<String>, String> {
            Ok(self.inner.services.clone())
        }
        fn enable_service(
            &self,
            service: &str,
            port: u16,
            extra_bypass: &[String],
        ) -> Result<(), String> {
            let endpoint = Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port,
            });
            let merged_bypass = crossbow_core::model::merge_bypass_domains(
                &["127.0.0.1", "localhost"],
                extra_bypass,
            )
            .join("\n");
            self.inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    service.to_string(),
                    ServiceSnapshot {
                        web: endpoint.clone(),
                        secure: endpoint.clone(),
                        socks: endpoint,
                        bypass: Some(merged_bypass),
                        windows: None,
                    },
                );
            let before_enable = self
                .inner
                .before_enable
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(before_enable) = before_enable {
                before_enable();
            }
            if self
                .inner
                .fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|s| s == service)
            {
                return Err(format!("boom on {service}"));
            }
            self.inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string());
            Ok(())
        }
        fn disable_service(&self, service: &str) -> Result<(), String> {
            if self
                .inner
                .disable_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|s| s == service)
            {
                return Err(format!("disable failed on {service}"));
            }
            self.inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(service);
            self.inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(service);
            Ok(())
        }
        fn service_snapshot(&self, service: &str) -> Result<ServiceSnapshot, String> {
            if self
                .inner
                .snapshot_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|name| name == service)
            {
                return Err(format!("snapshot failed on {service}"));
            }
            if let Some(current) = self
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(service)
            {
                return Ok(current.clone());
            }
            Ok(self
                .inner
                .presets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(service)
                .cloned()
                .unwrap_or_default())
        }
        fn restore_service(&self, service: &str, snap: &ServiceSnapshot) -> Result<(), String> {
            self.inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string(), snap.clone());
            self.inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string(), snap.clone());
            if self
                .inner
                .restore_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|name| name == service)
            {
                return Err(format!("restore failed on {service}"));
            }
            self.inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(service);
            Ok(())
        }
    }

    type FakeManager = SysProxyManager<FakeBackend>;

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

    fn manager_with(backend: FakeBackend, dir: &tempfile::TempDir) -> FakeManager {
        SysProxyManager::new(backend, dir.path().join("journal.json"))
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
        let backend = FakeBackend::new(&["Office WLAN", "Ethernet"])
            .with_preset("Office WLAN", original.clone());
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
        assert!(NetworkSetup::run_unattended_until(
            &[script],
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
        assert!(NetworkSetup::run_unattended(&["true".into()], false).is_ok());
        assert!(NetworkSetup::run_unattended(&["false".into()], false).is_err());
    }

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

    /// macOS 专属测试（networksetup 后端）——测试模块需在 Windows 上
    /// 编译（统一通知的 CI 回归步骤跨平台跑），此处的 NetworkSetup
    /// 引用必须随平台门控，否则 Windows 编译失败。
    #[cfg(target_os = "macos")]
    mod macos_networksetup {
        use super::*;

        /// 开启位为 Yes 的无效端点不能被误认为已经关闭。
        #[test]
        fn enabled_invalid_endpoint_does_not_match_disabled_slot() {
            let invalid = "Enabled: Yes\nServer: \nPort: 0\n";
            assert!(parse_proxy_enabled(invalid));
            assert!(!NetworkSetup::slot_matches(invalid, &None));
            assert!(NetworkSetup::slot_matches(
                "Enabled: No\nServer: \nPort: 0\n",
                &None
            ));
        }

        /// 真实系统工具把部分错误写在 stdout，通知必须保留该原因。
        #[test]
        fn networksetup_stdout_error_is_preserved() {
            let error = NetworkSetup::run(&["-getwebproxy", "__crossbow_nonexistent_service__"])
                .expect_err("虚构服务应失败");
            assert!(error.contains("** Error:"), "{error}");
        }

        /// 引号、换行与 shell 元字符必须原样传递，不能形成额外命令。
        #[test]
        fn networksetup_arguments_cannot_inject_shell_commands() {
            let arguments = [
                "Wi-Fi",
                "USB LAN's \"bridge\"\n$(printf injected); `printf injected`",
                "*.local",
            ];
            let command = NetworkSetup::command(&arguments).replacen(
                "'/usr/sbin/networksetup'",
                "/usr/bin/printf '%s\\0'",
                1,
            );
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &command])
                .output()
                .unwrap();
            assert!(out.status.success());
            let expected = arguments
                .iter()
                .flat_map(|value| value.as_bytes().iter().copied().chain([0]))
                .collect::<Vec<_>>();
            assert_eq!(out.stdout, expected);
        }

        /// 开启失败立即停止，恢复失败继续；两条路径都保留原退出码和原因。
        #[test]
        fn batch_stops_enable_but_continues_recovery_after_failure() {
            let commands = vec![
                "/bin/sh -c 'printf \"Command requires admin privileges\"; exit 14'".into(),
                "printf 'next-service'".into(),
            ];
            for restoring in [false, true] {
                let script = NetworkSetup::batch_script(&commands, restoring);
                let out = std::process::Command::new("/bin/sh")
                    .args(["-c", &script])
                    .output()
                    .unwrap();
                assert_eq!(out.status.code(), Some(14));
                let error = NetworkSetup::error_detail(&out);
                assert!(
                    error.contains("Command requires admin privileges"),
                    "{error}"
                );
                assert_eq!(error.contains("next-service"), restoring, "{error}");
            }
        }

        /// 相同状态的回滚不应再次请求管理员权限或修改系统。
        #[test]
        fn restoring_unchanged_state_needs_no_authorization() {
            let services = NetworkSetup.list_services().unwrap();
            let snapshots = services
                .iter()
                .map(|service| {
                    (
                        service.clone(),
                        NetworkSetup.service_snapshot(service).unwrap(),
                    )
                })
                .collect();
            NetworkSetup.restore_services(&snapshots).unwrap();
        }

        /// 真实切换一次系统代理并还原（改动本机 networksetup 设置，测试结束即还原）。
        /// 防护：若当前已有任何服务开启了代理（用户可能在用别的客户端），直接跳过。
        #[test]
        #[ignore = "touches real system proxy settings"]
        fn live_networksetup_toggle_and_restore() {
            let services = NetworkSetup.list_services().unwrap();
            assert!(!services.is_empty(), "no network services found");
            let already_on = services.iter().any(|svc| {
                NetworkSetup::run(&["-getwebproxy", svc])
                    .map(|out| parse_proxy_enabled(&out))
                    .unwrap_or(false)
            });
            if already_on {
                eprintln!("skip: system proxy already in use by another client");
                return;
            }

            let dir = tempfile::tempdir().unwrap();
            let mgr = SysProxyManager::new(NetworkSetup, dir.path().join("journal.json"));
            mgr.enable(17899).unwrap();
            assert!(mgr.status().enabled);
            let out = NetworkSetup::run(&["-getwebproxy", &services[0]]).unwrap();
            assert!(parse_proxy_enabled(&out), "proxy should be enabled");

            mgr.disable().unwrap();
            let out = NetworkSetup::run(&["-getwebproxy", &services[0]]).unwrap();
            assert!(!parse_proxy_enabled(&out), "proxy should be restored");
        }

        /// 开启位为 Yes 的无效端点（Port: 0）在快速冲突检测里也必须视为活跃代理。
        #[test]
        fn invalid_enabled_endpoint_counts_as_active_slot_for_conflict_detection() {
            let invalid = "Enabled: Yes\nServer: \nPort: 0\n";
            assert!(NetworkSetup::parse_slot_active(invalid));
            assert_eq!(parse_endpoint(invalid), None);
            assert!(!NetworkSetup::parse_slot_active(
                "Enabled: No\nServer: \nPort: 0\n"
            ));
        }

        /// 回归（#739）：在真实 macOS NetworkSetup 下验证仅 PAC / 仅 WPAD 均可触发
        /// `external_proxy_conflict_for_tun()` 并阻断后台无交互重建立，仅触碰非活跃
        /// Thunderbolt Bridge 并在退出时恢复原状。
        #[test]
        #[ignore = "macOS 真实 NetworkSetup 非活跃服务实测 TUN PAC/WPAD 冲突检测"]
        fn host_tun_external_proxy_conflict_detects_real_pac_and_wpad() {
            let target = "Thunderbolt Bridge";
            let bridge = std::process::Command::new("/sbin/ifconfig")
                .arg("bridge0")
                .output()
                .expect("ifconfig bridge0");
            assert!(bridge.status.success());
            assert!(
                String::from_utf8_lossy(&bridge.stdout).contains("status: inactive"),
                "safety abort: bridge0 is not inactive"
            );
            let default_route = std::process::Command::new("/sbin/route")
                .args(["-n", "get", "default"])
                .output()
                .expect("route get default");
            assert!(
                !String::from_utf8_lossy(&default_route.stdout).contains("interface: bridge0"),
                "safety abort: default route uses bridge0"
            );

            let services = NetworkSetup.list_services().unwrap();
            assert!(
                services.iter().any(|s| s == target),
                "Thunderbolt Bridge not found in {services:?}"
            );
            for svc in &services {
                if svc == target {
                    continue;
                }
                assert!(
                    !NetworkSetup.service_has_active_proxy(svc).unwrap(),
                    "precondition failed: service {svc} already has active proxy settings; cannot isolate host test"
                );
            }

            let pre_wifi = NetworkSetup.service_snapshot("Wi-Fi").ok();
            let pre_scutil = std::process::Command::new("/usr/sbin/scutil")
                .arg("--proxy")
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap();

            struct RestoreGuard {
                service: &'static str,
                snapshot: ServiceSnapshot,
                auto_proxy_raw: String,
                auto_discovery_raw: String,
            }
            impl Drop for RestoreGuard {
                fn drop(&mut self) {
                    let _ = std::process::Command::new("/usr/sbin/networksetup")
                        .args(["-setautoproxystate", self.service, "off"])
                        .output();
                    let _ = std::process::Command::new("/usr/sbin/networksetup")
                        .args(["-setproxyautodiscovery", self.service, "off"])
                        .output();
                    let _ = NetworkSetup.restore_service_unattended(self.service, &self.snapshot);
                    if let Some(url) = self
                        .auto_proxy_raw
                        .lines()
                        .find_map(|l| l.trim().strip_prefix("URL:"))
                        .map(str::trim)
                        .filter(|u| !u.is_empty() && *u != "(null)")
                    {
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxyurl", self.service, url])
                            .output();
                        let state = if parse_proxy_enabled(&self.auto_proxy_raw) {
                            "on"
                        } else {
                            "off"
                        };
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxystate", self.service, state])
                            .output();
                    } else {
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxyurl", self.service, " "])
                            .output();
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxystate", self.service, "off"])
                            .output();
                    }
                    if self
                        .auto_discovery_raw
                        .lines()
                        .any(|l| l.trim() == "Auto Proxy Discovery: On")
                    {
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setproxyautodiscovery", self.service, "on"])
                            .output();
                    }
                }
            }

            let pre_target = NetworkSetup.service_snapshot(target).unwrap();
            let pre_auto_raw = NetworkSetup::run(&["-getautoproxyurl", target]).unwrap();
            let pre_disc_raw = NetworkSetup::run(&["-getproxyautodiscovery", target]).unwrap();
            let guard = RestoreGuard {
                service: target,
                snapshot: pre_target.clone(),
                auto_proxy_raw: pre_auto_raw.clone(),
                auto_discovery_raw: pre_disc_raw.clone(),
            };

            let dir = tempfile::tempdir().unwrap();
            let mgr = SysProxyManager::new(NetworkSetup, dir.path().join("journal.json"));

            // 暂时关闭 Thunderbolt Bridge 手动槽位及可能存在的 PAC/WPAD 以测纯 PAC / 纯 WPAD
            NetworkSetup.disable_service_unattended(target).unwrap();
            assert!(std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setautoproxystate", target, "off"])
                .status()
                .unwrap()
                .success());
            assert!(std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setproxyautodiscovery", target, "off"])
                .status()
                .unwrap()
                .success());
            assert!(!mgr.external_proxy_conflict_for_tun());
            assert!(mgr.ensure_unattended_tun_rebuild().is_ok());

            // 1) 仅 PAC
            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args([
                    "-setautoproxyurl",
                    target,
                    "http://127.0.0.1:18080/proxy.pac",
                ])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(mgr.external_proxy_conflict_for_tun());
            assert!(mgr.ensure_unattended_tun_rebuild().is_err());

            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setautoproxystate", target, "off"])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(!mgr.external_proxy_conflict_for_tun());

            // 2) 仅 WPAD
            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setproxyautodiscovery", target, "on"])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(mgr.external_proxy_conflict_for_tun());
            assert!(mgr.ensure_unattended_tun_rebuild().is_err());

            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setproxyautodiscovery", target, "off"])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(!mgr.external_proxy_conflict_for_tun());

            drop(guard);
            if let Some(pre_wifi) = pre_wifi {
                assert_eq!(NetworkSetup.service_snapshot("Wi-Fi").unwrap(), pre_wifi);
            }
            let post_scutil = std::process::Command::new("/usr/sbin/scutil")
                .arg("--proxy")
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap();
            assert_eq!(post_scutil, pre_scutil);
            let post_target = NetworkSetup.service_snapshot(target).unwrap();
            assert_eq!(post_target, pre_target);
            assert_eq!(
                NetworkSetup::run(&["-getproxyautodiscovery", target]).unwrap(),
                pre_disc_raw
            );
            let post_auto_raw = NetworkSetup::run(&["-getautoproxyurl", target]).unwrap();
            assert_eq!(
                parse_proxy_enabled(&post_auto_raw),
                parse_proxy_enabled(&pre_auto_raw)
            );
            assert_eq!(
                NetworkSetup
                    .uses_automatic_proxy(target, &post_target)
                    .unwrap(),
                NetworkSetup
                    .uses_automatic_proxy(target, &pre_target)
                    .unwrap()
            );
            println!("[HOST #739 sysproxy] PAC & WPAD conflict detection verified on real NetworkSetup; host state unchanged");
        }
    }

    /// ===== #458：恢复前归属核对 =====
    mod ownership_tests {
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
            let backend =
                FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(live_port));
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
            let backend =
                FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(dead_port));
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
        fn custom_bypass_applies_on_enable_updates_live_without_clobbering_journal_and_rolls_back()
        {
            let dir = tempfile::tempdir().unwrap();
            let original = ServiceSnapshot {
                bypass: Some("preexisting.example".into()),
                ..Default::default()
            };
            let backend =
                FakeBackend::new(&["Wi-Fi", "Ethernet"]).with_preset("Wi-Fi", original.clone());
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
            let commands = NetworkSetup::enable_commands(
                "Wi-Fi",
                7897,
                &["*.corp.local".into(), "localhost".into()],
            );
            let bypass_cmd = commands.last().unwrap();
            assert!(bypass_cmd.contains("-setproxybypassdomains"));
            assert!(bypass_cmd.contains("'*.corp.local'"));
            assert_eq!(bypass_cmd.matches("'localhost'").count(), 1);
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
    }

    mod issue_743_tests {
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
        fn partial_own_inspection_and_diagnosis_disable_under_tun_clears_residue_and_preserves_foreign(
        ) {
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
        fn tun_clear_partial_own_rolls_back_tun_journal_on_disable_failure_and_tracks_windows_suspend(
        ) {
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
                serde_json::from_slice(&std::fs::read(mgr_restarted.tun_journal_path()).unwrap())
                    .unwrap();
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
    }
