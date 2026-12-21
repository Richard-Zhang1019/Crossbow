use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::*;

fn startup_ui(silent_start: bool, auto_start_core: bool, auto_enable_sysproxy: bool) -> UiSettings {
    UiSettings {
        silent_start,
        auto_start_core,
        auto_enable_sysproxy,
        ..UiSettings::default()
    }
}

fn plan(
    args: &[&str],
    ui: &UiSettings,
    has_deeplink: bool,
    system_proxy_supported: bool,
) -> StartupPlan {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    resolve_startup_plan(&args, ui, has_deeplink, system_proxy_supported)
}

#[test]
fn window_chrome_rgb_matches_frame_studio_palette() {
    assert_eq!(window_chrome_rgb(true), (18, 19, 23));
    assert_eq!(window_chrome_rgb(false), (238, 240, 245));
}

#[test]
fn startup_plan_covers_manual_autostart_silent_and_deeplink_matrix() {
    // 普通冷启动：窗口正常显示，是否启内核只看设置。
    let manual = plan(&["crossbow"], &startup_ui(false, false, false), false, true);
    assert!(!manual.silent);
    assert!(!manual.auto_start_core);
    assert!(
        plan(&["crossbow"], &startup_ui(false, true, false), false, true).auto_start_core,
        "auto_start_core must follow the saved setting"
    );

    // --autostart 只在用户开启静默启动后隐藏窗口。
    assert!(
        !plan(
            &["crossbow", AUTOSTART_ARG],
            &startup_ui(false, false, false),
            false,
            true
        )
        .silent
    );
    assert!(
        plan(
            &["crossbow", AUTOSTART_ARG],
            &startup_ui(true, false, false),
            false,
            true
        )
        .silent
    );
    assert!(
        plan(
            &["crossbow", AUTOSTART_ARG],
            &startup_ui(true, true, false),
            false,
            true
        )
        .auto_start_core
    );

    // 显式 --silent 不依赖已保存设置。
    assert!(
        plan(
            &["crossbow", SILENT_ARG],
            &startup_ui(false, false, false),
            false,
            true
        )
        .silent
    );
    assert!(
        plan(
            &["crossbow", SILENT_ARG],
            &startup_ui(true, false, false),
            false,
            true
        )
        .silent
    );

    // crossbow:// 深链必须把主窗口带到前台，覆盖两种静默来源。
    assert!(
        !plan(
            &["crossbow", SILENT_ARG],
            &startup_ui(true, true, false),
            true,
            true
        )
        .silent
    );
    assert!(
        !plan(
            &["crossbow", AUTOSTART_ARG],
            &startup_ui(true, true, false),
            true,
            true
        )
        .silent
    );
    assert!(!plan(&["crossbow"], &startup_ui(true, false, false), true, true).silent);

    // argv[0] 是程序路径，不能当成启动参数。
    assert!(!plan(&[SILENT_ARG], &startup_ui(true, false, false), false, true).silent);
    assert!(
        !plan(
            &[AUTOSTART_ARG],
            &startup_ui(true, false, false),
            false,
            true
        )
        .silent
    );
}

#[test]
fn startup_plan_gates_auto_sysproxy_and_implies_core_start() {
    // 支持系统代理的平台：开启该开关隐含先启动内核。
    let supported = plan(&["crossbow"], &startup_ui(false, false, true), false, true);
    assert!(supported.auto_enable_sysproxy);
    assert!(supported.auto_start_core);

    // 不支持系统代理的平台（Linux）：忽略该字段，也不因它误启内核。
    let unsupported = plan(&["crossbow"], &startup_ui(false, false, true), false, false);
    assert!(!unsupported.auto_enable_sysproxy);
    assert!(!unsupported.auto_start_core);

    // 只开“自动启动内核”：只启内核，不接管系统代理。
    let core_only = plan(&["crossbow"], &startup_ui(false, true, false), false, true);
    assert!(core_only.auto_start_core);
    assert!(!core_only.auto_enable_sysproxy);

    // 两个开关同时开启：仍是两个独立意图。
    let both = plan(&["crossbow"], &startup_ui(false, true, true), false, true);
    assert!(both.auto_start_core);
    assert!(both.auto_enable_sysproxy);

    // 静默启动不影响这两个字段。
    let silent = plan(
        &["crossbow", AUTOSTART_ARG],
        &startup_ui(true, false, true),
        false,
        true,
    );
    assert!(silent.silent);
    assert!(silent.auto_enable_sysproxy);
    assert!(silent.auto_start_core);
}

#[test]
fn tray_double_click_only_opens_main_for_left_button() {
    let event = |button| tauri::tray::TrayIconEvent::DoubleClick {
        id: tauri::tray::TrayIconId("crossbow".into()),
        position: tauri::PhysicalPosition::new(0.0, 0.0),
        rect: tauri::Rect::default(),
        button,
    };
    assert!(tray_double_click_opens_main(&event(
        tauri::tray::MouseButton::Left
    )));
    assert!(!tray_double_click_opens_main(&event(
        tauri::tray::MouseButton::Right
    )));
}

#[test]
fn launch_core_wait_aborts_immediately_when_exit_begins() {
    let mut status_reads = 0;
    let result = wait_for_launch_core_ready(
        || {
            status_reads += 1;
            CoreStatus::Starting
        },
        || false,
        Duration::from_secs(120),
        || Duration::ZERO,
        || panic!("should not sleep once exit begins"),
    );
    assert_eq!(result, LaunchCoreWait::Aborted);
    assert_eq!(status_reads, 0);
}

#[test]
fn launch_core_wait_aborts_quietly_when_core_is_stopped_manually() {
    let mut checks = 0;
    let result = wait_for_launch_core_ready(
        || {
            checks += 1;
            if checks < 3 {
                CoreStatus::Starting
            } else {
                CoreStatus::Stopped
            }
        },
        || true,
        Duration::from_secs(120),
        || Duration::from_secs(1),
        || {},
    );
    assert_eq!(result, LaunchCoreWait::Aborted);
    assert_eq!(checks, 3);
}

#[test]
fn launch_core_wait_returns_running_crashed_and_timeout() {
    let mut polls = 0;
    assert_eq!(
        wait_for_launch_core_ready(
            || {
                polls += 1;
                if polls >= 2 {
                    CoreStatus::Running
                } else {
                    CoreStatus::Starting
                }
            },
            || true,
            Duration::from_secs(10),
            || Duration::from_secs(1),
            || {},
        ),
        LaunchCoreWait::Running
    );

    assert_eq!(
        wait_for_launch_core_ready(
            || CoreStatus::Crashed("boom".into()),
            || true,
            Duration::from_secs(10),
            || Duration::ZERO,
            || panic!("crashed should return without sleeping"),
        ),
        LaunchCoreWait::Failed("boom".into())
    );

    let clock = std::cell::Cell::new(Duration::ZERO);
    let timed_out = wait_for_launch_core_ready(
        || CoreStatus::Starting,
        || true,
        Duration::from_secs(3),
        || clock.get(),
        || clock.set(clock.get() + Duration::from_secs(1)),
    );
    assert!(matches!(timed_out, LaunchCoreWait::Failed(_)));
}

#[test]
fn instance_lock_child() {
    // The parent starts this test in a separate process to exercise
    // operating system lock release without running any destructors.
    if let Some(directory) = std::env::var_os("CROSSBOW_TEST_INSTANCE_DIR") {
        let _lock = acquire_app_instance(std::path::Path::new(&directory)).unwrap();
        std::process::exit(0);
    }
}

#[test]
fn instance_lock_holder() {
    // A live process with the same executable lets the parent exercise the
    // legacy app.pid identity check without pid == self being ignored.
    if std::env::var_os("CROSSBOW_TEST_INSTANCE_HOLD").is_some() {
        std::thread::sleep(Duration::from_secs(60));
    }
}

#[test]
fn only_one_startup_recovers_a_crashed_instances_pidfile() {
    let directory = tempfile::tempdir().unwrap();
    let pidfile = directory.path().join("app.pid");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::instance_lock_child"])
        .env("CROSSBOW_TEST_INSTANCE_DIR", directory.path())
        .spawn()
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        std::fs::read_to_string(&pidfile).unwrap(),
        child.id().to_string()
    );

    let attempts = 8;
    let barrier = std::sync::Barrier::new(attempts);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..attempts)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    acquire_app_instance(directory.path())
                })
            })
            .collect();
        // Keep every successful handle alive until every attempt has returned.
        let results: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        for error in results.iter().filter_map(|result| result.as_ref().err()) {
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        }
        assert_eq!(
            std::fs::read_to_string(&pidfile).unwrap(),
            std::process::id().to_string()
        );
    });
}

#[test]
fn app_instance_lock_honors_legacy_pid_and_recovers_partial_writes() {
    let directory = tempfile::tempdir().unwrap();
    let pidfile = directory.path().join("app.pid");
    let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::instance_lock_holder"])
        .env("CROSSBOW_TEST_INSTANCE_HOLD", "1")
        .spawn()
        .unwrap();
    std::fs::write(&pidfile, holder.id().to_string()).unwrap();
    let error = acquire_app_instance(directory.path()).unwrap_err();
    let _ = holder.kill();
    let _ = holder.wait();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert!(error
        .to_string()
        .contains(&format!("(pid {})", holder.id())));
    for content in [b"".as_slice(), b"not a pid", b"0", b"4294967296"] {
        // A parallel fork can briefly inherit a dropped flock until exec on macOS.
        let directory = tempfile::tempdir().unwrap();
        let pidfile = directory.path().join("app.pid");
        std::fs::write(&pidfile, content).unwrap();
        let _lock = acquire_app_instance(directory.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&pidfile).unwrap(),
            std::process::id().to_string()
        );
    }
}

#[test]
fn deep_link_target_must_be_http_and_display_only_its_origin() {
    let target = deep_link_import_target(
            "crossbow://import?url=https%3A%2F%2Fuser%3Asecret%40example.com%3A8443%2Fprivate%3Ftoken%3Dsecret%23fragment",
        )
        .unwrap();
    assert_eq!(
        target.origin().ascii_serialization(),
        "https://example.com:8443"
    );
    assert!(deep_link_import_target("https://import?url=https://example.com").is_none());
    assert!(deep_link_import_target("crossbow://import?url=file:///etc/hosts").is_none());
    assert!(deep_link_import_target("crossbow://other?url=https://example.com").is_none());
    assert!(deep_link_import_target("crossbow://import").is_none());
}

#[test]
fn deep_link_import_rejects_cancel_and_late_confirmation() {
    assert!(!deep_link_confirmation_accepted(false, Duration::ZERO));
    assert!(deep_link_confirmation_accepted(
        true,
        DEEP_LINK_CONFIRM_TIMEOUT - Duration::from_millis(1),
    ));
    assert!(!deep_link_confirmation_accepted(
        true,
        DEEP_LINK_CONFIRM_TIMEOUT
    ));
}

#[test]
fn deep_link_import_allows_one_active_request() {
    let active = AtomicBool::new(false);
    let guard = DeepLinkImportGuard::acquire(&active).unwrap();
    assert!(DeepLinkImportGuard::acquire(&active).is_none());
    assert!(DeepLinkImportGuard::acquire(&active).is_none());
    drop(guard);
    assert!(DeepLinkImportGuard::acquire(&active).is_some());
}

#[test]
fn deep_link_requires_confirmation_when_enabled_or_will_activate_profile() {
    assert!(deep_link_requires_confirmation(true, false));
    assert!(deep_link_requires_confirmation(true, true));
    assert!(deep_link_requires_confirmation(false, true));
    assert!(!deep_link_requires_confirmation(false, false));
}

#[test]
fn stale_proxy_clear_truth_table() {
    // journal 记录了端口且无监听 → 清理
    assert!(stale_proxy_should_clear(Some(7898), false));
    // 端口有监听（内核被收养/其他客户端占用）→ 不动
    assert!(!stale_proxy_should_clear(Some(7898), true));
    // journal 无记录（port 0 / 文件缺失）→ 不动
    assert!(!stale_proxy_should_clear(Some(0), false));
    assert!(!stale_proxy_should_clear(None, false));
}

#[test]
fn concurrent_sysproxy_toggles_converge_on_the_first_target() {
    // 两个并发「开启」都从 false 算出目标 true：先执行，后到者 no-op。
    assert_eq!(sysproxy_transition(false, true), Some(true));
    assert_eq!(sysproxy_transition(true, true), None);
    // 关闭方向同理：已经关闭时不得反向开启。
    assert_eq!(sysproxy_transition(true, false), Some(false));
    assert_eq!(sysproxy_transition(false, false), None);
}

#[test]
fn profile_name_from_path_strips_extension() {
    assert_eq!(profile_name_from_path("/a/b/my-config.yaml"), "my-config");
    assert_eq!(profile_name_from_path("配置.yml"), "配置");
    assert_eq!(profile_name_from_path("noext"), "noext");
    assert_eq!(profile_name_from_path("/a/b/.hidden"), ".hidden");
}

#[test]
fn desktop_backend_errors_omit_cjk_in_english_mode() {
    let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    crossbow_core::i18n::with_lang(crossbow_core::i18n::Lang::En, || {
        let exit = crate::lifecycle::shutdown::ExitState::default();
        assert!(exit.begin());
        let mut samples = vec![
            crate::diagnostics::dns_probe::normalize_domain("").unwrap_err(),
            crate::diagnostics::dns_probe::normalize_domain("127.0.0.1").unwrap_err(),
            crate::engine::restart::restart_blocked().to_string(),
            crate::engine::flow::missing_core_error("mihomo"),
            crate::commands::rule_sets::superseded().to_string(),
            exit.ensure_open().unwrap_err(),
        ];
        let bg = crate::lifecycle::authorization::BackgroundGuard::enter();
        samples.push(crate::lifecycle::authorization::require_interactive().unwrap_err());
        drop(bg);
        for msg in &samples {
            assert!(
                !has_cjk(msg),
                "expected English-only error without CJK characters, got: {msg}"
            );
        }
    });
}
