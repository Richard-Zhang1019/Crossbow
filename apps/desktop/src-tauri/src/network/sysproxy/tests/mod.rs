use super::*;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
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
    unattended_disable_on: Mutex<Vec<String>>,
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
                unattended_disable_on: Mutex::new(vec![]),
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
        self.inner
            .unattended_disable_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(service.to_string());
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
        let merged_bypass =
            crossbow_core::model::merge_bypass_domains(&["127.0.0.1", "localhost"], extra_bypass)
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

fn manager_with(backend: FakeBackend, dir: &tempfile::TempDir) -> FakeManager {
    SysProxyManager::new(backend, dir.path().join("journal.json"))
}

pub(super) static PANIC_HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

mod issue_743_tests;
mod lifecycle_tests;
#[cfg(target_os = "macos")]
mod macos_networksetup;
mod ownership_tests;
mod panic_recovery_tests;
mod reapply_and_conflict_tests;
