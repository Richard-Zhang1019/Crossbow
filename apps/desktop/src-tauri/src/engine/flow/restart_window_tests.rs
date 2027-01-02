use super::*;
use crate::CoreStatus;
use std::cell::Cell;
use std::time::Duration;

#[test]
fn fast_path_does_not_wait() {
    let calls = Cell::new(0);
    let out = retry_when_core_unready(
        || {
            calls.set(calls.get() + 1);
            Ok::<u8, String>(7)
        },
        || false,
        Duration::from_millis(50),
        Duration::from_millis(1),
    );
    assert_eq!(out.unwrap(), 7);
    assert_eq!(calls.get(), 1);
}

#[test]
fn real_error_is_not_swallowed() {
    let calls = Cell::new(0);
    let out = retry_when_core_unready(
        || {
            calls.set(calls.get() + 1);
            Err::<(), String>("节点不存在".into())
        },
        || true,
        Duration::from_millis(50),
        Duration::from_millis(1),
    );
    assert_eq!(out.unwrap_err(), "节点不存在");
    assert_eq!(calls.get(), 1, "真实错误不重试");
}

#[test]
fn waits_for_restarting_core_then_retries() {
    let attempts = Cell::new(0);
    let checks = Cell::new(0);
    let out = retry_when_core_unready(
        || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                Err("Connection refused".into())
            } else {
                Ok(())
            }
        },
        || {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        },
        Duration::from_millis(200),
        Duration::from_millis(1),
    );
    assert!(out.is_ok(), "内核重新就绪后重试成功");
    assert_eq!(attempts.get(), 2);
}

#[test]
fn timeout_reports_restarting_marker() {
    let out = retry_when_core_unready(
        || Err::<(), String>("Connection refused".into()),
        || false,
        Duration::from_millis(20),
        Duration::from_millis(1),
    );
    let error = out.unwrap_err();
    assert!(error.starts_with(CORE_RESTARTING_MARKER));
    assert!(error.contains("Connection refused"));
}

#[test]
fn core_wait_returns_as_soon_as_exit_begins() {
    let started = std::time::Instant::now();
    let error = wait_core_running_loop(
        || CoreStatus::Starting,
        || Err("application is exiting".into()),
        Duration::from_secs(120),
        Duration::from_millis(10),
    )
    .unwrap_err();
    assert_eq!(error, "application is exiting");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "exit must not wait for the 120s core deadline"
    );
}

#[test]
fn core_wait_still_returns_ok_when_already_running() {
    wait_core_running_loop(
        || CoreStatus::Running,
        || Ok(()),
        Duration::from_secs(120),
        Duration::from_millis(10),
    )
    .unwrap();
}

#[test]
fn runtime_from_engine_forwards_unified_delay() {
    let engine = crossbow_core::EngineConfig {
        unified_delay: false,
        mixed_port: 8899,
        allow_lan: true,
        lan_auth_enabled: true,
        lan_auth_username: "crossbow".into(),
        lan_auth_password: "StrongPassword123456".into(),
        lan_allowed_ips: vec!["192.168.1.0/24".into()],
        ..crossbow_core::EngineConfig::default()
    };
    let rt = super::runtime_from_engine(&engine, 9090, "secret".into(), false);
    assert!(!rt.unified_delay);
    assert_eq!(rt.mixed_port, 8899);
    assert!(rt.allow_lan);
    assert_eq!(
        rt.lan_auth,
        Some(crossbow_core::runtime::LanAuth {
            username: "crossbow".into(),
            password: "StrongPassword123456".into(),
        })
    );
    assert_eq!(rt.lan_allowed_ips, vec!["192.168.1.0/24"]);
    assert_eq!(rt.controller_port, 9090);
    assert!(!rt.native_ipv6);
}

#[test]
fn runtime_from_engine_computes_singbox_lan_port_when_auth_enabled() {
    let engine = crossbow_core::EngineConfig {
        engine: crossbow_core::Engine::SingBox,
        mixed_port: 7897,
        allow_lan: true,
        lan_auth_enabled: true,
        lan_auth_username: "crossbow".into(),
        lan_auth_password: "StrongPassword123456".into(),
        ..crossbow_core::EngineConfig::default()
    };
    let rt = super::runtime_from_engine(&engine, 9090, "secret".into(), true);
    assert_eq!(rt.effective_lan_port(), 7898);
    let rt_no_auth = super::runtime_from_engine(
        &crossbow_core::EngineConfig {
            lan_auth_enabled: false,
            ..engine
        },
        9090,
        "secret".into(),
        true,
    );
    assert!(rt_no_auth.lan_auth.is_none());
    assert_eq!(rt_no_auth.effective_lan_port(), 7897);
}
#[test]
fn profile_switch_skips_blocking_outbound_rollback_but_triggers_warning_check() {
    let before = crossbow_core::StoreSchema {
        active_profile: Some("p1".into()),
        profiles: vec![
            crossbow_core::Profile {
                id: "p1".into(),
                name: "P1".into(),
                kind: crossbow_core::ProfileKind::Local,
                url: None,
                content: "proxies: []".into(),
                update_interval_min: 0,
                override_ids: vec![],
                last_updated: None,
                traffic: None,
                last_update: None,
                trust_inbounds: false,
            },
            crossbow_core::Profile {
                id: "p2".into(),
                name: "P2".into(),
                kind: crossbow_core::ProfileKind::Local,
                url: None,
                content: "proxies: []".into(),
                update_interval_min: 0,
                override_ids: vec![],
                last_updated: None,
                traffic: None,
                last_update: None,
                trust_inbounds: false,
            },
        ],
        ..crossbow_core::StoreSchema::default()
    };

    let mut switched = before.clone();
    switched.active_profile = Some("p2".into());
    assert!(!should_verify_outbound(true, &before, &switched));
    assert!(should_warn_switched_outbound(true, &before, &switched));
    assert!(!should_warn_switched_outbound(false, &before, &switched));

    // Same-profile DNS or content updates still keep #451 rollback verification.
    let mut dns_changed = before.clone();
    dns_changed.dns.mode = crossbow_core::dns_settings::DnsMode::Custom;
    assert!(should_verify_outbound(true, &before, &dns_changed));
    assert!(!should_warn_switched_outbound(true, &before, &dns_changed));

    let mut content_changed = before.clone();
    content_changed.profiles[0].content = "proxies: [{name: A}]".into();
    assert!(should_verify_outbound(true, &before, &content_changed));
    assert!(!should_warn_switched_outbound(
        true,
        &before,
        &content_changed
    ));
}

#[test]
fn outbound_unreachable_details_include_chain_and_error() {
    let outcome = crate::engine::api::OutboundProbeOutcome {
        reachable: Some(false),
        target_group: Some("PROXY".into()),
        auto_group: Some("AUTO".into()),
        node: Some("JP-01".into()),
        last_error: Some("HTTP 504".into()),
    };
    let details = format_outbound_unreachable_details(&outcome);
    assert_eq!(details, "PROXY -> AUTO -> JP-01 (HTTP 504)");

    let direct_leaf = crate::engine::api::OutboundProbeOutcome {
        reachable: Some(false),
        target_group: Some("JP-01".into()),
        auto_group: None,
        node: Some("JP-01".into()),
        last_error: Some("HTTP 503".into()),
    };
    assert_eq!(
        format_outbound_unreachable_details(&direct_leaf),
        "JP-01 (HTTP 503)"
    );
}

#[test]
fn restart_plan_discards_old_engines_controller_endpoint() {
    let handle = crate::engine::api::ControllerHandle {
        endpoint: crossbow_core::ControllerEndpoint::Unix {
            path: "/tmp/cb-old.sock".into(),
        },
        secret: "old".into(),
        generation: 7,
        expected_pid: None,
    };
    assert!(
        controller_for_plan(
            crate::engine::config_transition::Plan::Restart,
            Some(handle.clone()),
        )
        .is_none(),
        "a restart must let start_checked allocate a new controller endpoint"
    );
    assert_eq!(
        controller_for_plan(
            crate::engine::config_transition::Plan::HotReload,
            Some(handle.clone()),
        )
        .unwrap()
        .endpoint,
        handle.endpoint
    );
}

#[test]
fn profile_switch_probe_guard_rejects_stale_generation_revision_session_or_profile() {
    let p2 = Some("p2".to_string());
    let p1 = Some("p1".to_string());
    assert!(profile_switch_probe_is_current(5, 5, true, 9, 9, &p2, &p2));
    assert!(!profile_switch_probe_is_current(5, 6, true, 9, 9, &p2, &p2));
    assert!(!profile_switch_probe_is_current(
        5, 5, false, 9, 9, &p2, &p2
    ));
    assert!(!profile_switch_probe_is_current(
        5, 5, true, 9, 10, &p2, &p2
    ));
    assert!(!profile_switch_probe_is_current(5, 5, true, 9, 9, &p2, &p1));
}

#[test]
fn render_current_skips_stale_error_when_override_content_or_enabled_changed() {
    let make_override =
        |content: &str, enabled: bool, err: Option<&str>| crossbow_core::OverrideDef {
            id: "ov1".into(),
            name: "Test".into(),
            kind: crossbow_core::OverrideKind::Script,
            enabled,
            content: content.into(),
            last_error: err.map(str::to_string),
        };
    let before_schema = crossbow_core::StoreSchema {
        active_profile: Some("p1".into()),
        overrides: vec![make_override("old script", true, None)],
        ..crossbow_core::StoreSchema::default()
    };
    let before: Vec<OverrideRenderStamp> = before_schema
        .overrides
        .iter()
        .map(OverrideRenderStamp::capture)
        .collect();

    let mut after = before_schema.clone();
    after.set_override_error("ov1", Some("old syntax error".into()));

    // 并发修改内容后不得回写旧错误。
    let mut edited = before_schema.clone();
    edited.overrides[0].content = "fixed script".into();
    apply_render_override_errors(&mut edited, &Some("p1".into()), &before, &after);
    assert!(edited.overrides[0].last_error.is_none());

    // 并发禁用后不得回写旧错误。
    let mut disabled = before_schema.clone();
    disabled.overrides[0].enabled = false;
    apply_render_override_errors(&mut disabled, &Some("p1".into()), &before, &after);
    assert!(disabled.overrides[0].last_error.is_none());

    // 激活档案切换后不得回写。
    let mut switched = before_schema.clone();
    switched.active_profile = Some("p2".into());
    apply_render_override_errors(&mut switched, &Some("p1".into()), &before, &after);
    assert!(switched.overrides[0].last_error.is_none());

    // 仅未变化时正常写回。
    let mut unchanged = before_schema;
    apply_render_override_errors(&mut unchanged, &Some("p1".into()), &before, &after);
    assert_eq!(
        unchanged.overrides[0].last_error.as_deref(),
        Some("old syntax error")
    );
}

#[test]
fn coalescing_probe_worker_bounds_concurrency_and_drops_stale_jobs() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    static WORKER: CoalescingProbeWorker<usize> = CoalescingProbeWorker::new();

    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(Mutex::new(Vec::new()));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let (done_tx, done_rx) = mpsc::channel();

    let make_runner = |active: Arc<AtomicUsize>,
                       max_active: Arc<AtomicUsize>,
                       ran: Arc<Mutex<Vec<usize>>>,
                       entered_tx: mpsc::Sender<usize>,
                       release_rx: Arc<Mutex<mpsc::Receiver<()>>>,
                       done_tx: mpsc::Sender<usize>| {
        move |job: usize| {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            max_active.fetch_max(now, Ordering::SeqCst);
            ran.lock().unwrap().push(job);
            if job == 1 {
                entered_tx.send(job).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            } else {
                let _ = done_tx.send(job);
            }
            active.fetch_sub(1, Ordering::SeqCst);
        }
    };

    WORKER.submit(
        1,
        make_runner(
            Arc::clone(&active),
            Arc::clone(&max_active),
            Arc::clone(&ran),
            entered_tx.clone(),
            Arc::clone(&release_rx),
            done_tx.clone(),
        ),
    );
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    for job in 2..=10 {
        WORKER.submit(
            job,
            make_runner(
                Arc::clone(&active),
                Arc::clone(&max_active),
                Arc::clone(&ran),
                entered_tx.clone(),
                Arc::clone(&release_rx),
                done_tx.clone(),
            ),
        );
    }

    release_tx.send(()).unwrap();
    assert_eq!(done_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 10);

    let wait_start = std::time::Instant::now();
    while WORKER.state.lock().unwrap().running {
        assert!(wait_start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    assert_eq!(*ran.lock().unwrap(), vec![1, 10]);

    // Panic recovery resets running flag so subsequent jobs still execute.
    static PANIC_WORKER: CoalescingProbeWorker<usize> = CoalescingProbeWorker::new();
    let (panic_done_tx, panic_done_rx) = mpsc::channel();
    PANIC_WORKER.submit(1, move |_| {
        let _ = panic_done_tx.send(1);
        panic!("simulated probe panic");
    });
    assert_eq!(
        panic_done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        1
    );
    let wait_start = std::time::Instant::now();
    while PANIC_WORKER.state.lock().unwrap().running {
        assert!(wait_start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(5));
    }
    let (recover_tx, recover_rx) = mpsc::channel();
    PANIC_WORKER.submit(2, move |job| {
        recover_tx.send(job).unwrap();
    });
    assert_eq!(recover_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 2);
}
