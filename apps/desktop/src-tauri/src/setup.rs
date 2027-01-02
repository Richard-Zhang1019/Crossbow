//! Tauri 应用初始化（`.setup`）与窗口事件处理（`.on_window_event`）。

use std::sync::Mutex;

use crossbow_core::Store;
#[cfg(not(target_os = "macos"))]
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tauri_plugin_deep_link::DeepLinkExt as _;

use crate::engine::bridge::WsHub;
use crate::*;

pub(crate) fn setup_app(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    notifications::install(app.handle());
    // 一次性迁移：旧标识符（com.crossbow.app）数据目录 → 新标识符
    let legacy_target = app.path().app_data_dir().map_err(|e| e.to_string())?;
    migrate_legacy_data_dir(&legacy_target);
    let data_dir = app.path().app_data_dir()?;
    // First launch has no legacy directory. Create it before app.pid;
    // Store::open happens later and cannot prepare the pidfile parent.
    crossbow_core::secure_write::ensure_private_dir(&data_dir)?;

    // Keep ownership until the exit event (or process termination).
    let instance_lock = acquire_app_instance(&data_dir)?;
    tidy_runtime_files(&data_dir);
    // #601：轻量会话已结束（GUI 接管内核生命周期）——注销上一轮
    // 轻量退出注册的内核守护 LaunchAgent，防陈旧代理驻留。
    #[cfg(target_os = "macos")]
    lifecycle::kernel_guard::unregister();
    #[cfg(target_os = "macos")]
    notifications::resume_detached(app.handle(), &data_dir);

    let mut store =
        Store::open(&data_dir).map_err(|e| std::io::Error::other(format!("open store: {e}")))?;
    crossbow_core::i18n::set_lang(&store.data().ui.lang);
    // #594：启动恢复反馈——主文件损坏经快照/默认恢复时如实告知
    // 来源与原因（通知系统已在上方 install，可直接发布）。
    if let Some(report) = &store.recovery {
        let mut notice = notifications::Notice::new(
            notifications::Kind::Warning,
            "store.recovered",
            "store-recovery",
        );
        notice.title_key = "store.recovered".to_string();
        notice.description = if report.source == "default" {
            tr_msg(
                "主文件不可用，无可用快照，已从默认配置启动",
                "Primary file unavailable and no snapshot could be used; started with defaults",
            )
            .to_string()
        } else {
            tr_msg(
                "主文件不可用，已从快照恢复",
                "Primary file unavailable; restored from a snapshot",
            )
            .to_string()
        };
        notice.details = format!(
            "source={}\nquarantined={}",
            report.source,
            report.quarantined_as.as_deref().unwrap_or("none"),
        );
        notifications::publish(app.handle(), notice);
    }
    // Linux network authorization belongs to this desktop session.
    // A previous TUN preference never silently takes over after login.
    #[cfg(target_os = "linux")]
    if store.data().engine.tun_enable {
        store.data_mut().engine.tun_enable = false;
        store
            .save()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
    }
    // 主窗口使用与应用界面一致的系统外观，避免浅色窗口描边。
    if let Some(win) = app.get_webview_window("main") {
        apply_window_appearance(&win, &store.data().ui.theme);
        // 会话结束（关机/注销）兜底：还原系统代理（#334 review P3）
        #[cfg(target_os = "windows")]
        crate::lifecycle::exit_flow::install_windows_session_end(app.handle(), &win);
    }

    // 内核二进制定位：优先按持久化引擎精确解析；引擎对应内核缺失时
    // 回退任意可用链（env → sidecar → 数据目录），启动时仍会校验匹配。
    let engine_key = match store.data().engine.engine {
        crossbow_core::Engine::SingBox => "singbox",
        crossbow_core::Engine::Mihomo => "mihomo",
    };
    let bin =
        resolve_core_for(&data_dir, Some(engine_key)).or_else(|| resolve_core_binary(&data_dir));
    let core = CoreManager::new(bin.unwrap_or_default(), data_dir.join("runtime"));

    let handle = app.handle().clone();
    core.set_callback(core_status_callback(handle.clone()));

    // 状态一致性守护：
    // 1) 尝试收养上一实例轻量交接的内核（描述符 + 控制器探测）
    // 2) 收养成功 → 系统代理状态从 journal 恢复（不还原设置）
    // 3) 收养失败 → 按异常退出处理：全量还原系统代理
    #[cfg(target_os = "macos")]
    let backend = crate::network::sysproxy::NetworkSetup;
    #[cfg(windows)]
    let backend = crate::network::sysproxy::WinInet;
    #[cfg(not(any(target_os = "macos", windows)))]
    let backend = crate::network::sysproxy::UnsupportedBackend;
    let sysproxy = std::sync::Arc::new(SysProxyManager::new(
        backend,
        data_dir.join("sysproxy-journal.json"),
    ));
    let panic_sysproxy = std::sync::Arc::clone(&sysproxy);
    register_panic_recovery(move || panic_sysproxy.recover_on_panic());
    sysproxy.set_bypass(store.data().engine.proxy_bypass.clone());
    let adopted = core.adopt_external(restart_adopted_core_death(app.handle().clone()));
    #[cfg(target_os = "macos")]
    crate::network::tun::cleanup_legacy_user_tun_binaries(
        &data_dir,
        adopted.then_some(core.binary_path()).as_deref(),
    );
    if !adopted {
        core.trim_startup_log();
        seal_idle_runtime_configs(&data_dir);
    }
    if adopted {
        eprintln!("adopted detached core from previous lightweight session");
        if let Some(port) = sysproxy.adopt_from_journal() {
            eprintln!("system proxy state restored :{port}");
        }
    } else if sysproxy.recover_stale() {
        eprintln!("recovered stale system proxy from previous session");
    }

    // A handed-over core can still have TUN enabled after a prior
    // upgrade cleared the preference. Reconcile from the live API.
    #[cfg(target_os = "macos")]
    if adopted && crate::engine::download::is_core_bin(&core.binary_path(), "mihomo") {
        if let Some(handle) = core.controller() {
            match crate::engine::api::Controller::from_handle(&handle).tun_enabled() {
                Ok(Some(enabled)) if store.data().engine.tun_enable != enabled => {
                    store.data_mut().engine.tun_enable = enabled;
                    store.save()?;
                }
                Err(_) => {
                    eprintln!("could not reconcile adopted TUN state; keeping saved preference")
                }
                _ => {}
            }
        }
    }

    // The saved preference alone does not mean a tunnel exists. On a
    // cold start without an adopted core, require an explicit new TUN
    // start so Settings cannot claim that an inactive tunnel is on.
    if store.data().engine.tun_enable && !adopted {
        store.data_mut().engine.tun_enable = false;
        store.save()?;
        eprintln!("cleared stale TUN flag: no running core was adopted");
    }
    if !adopted {
        if let Err(error) = sysproxy.recover_tun_without_core() {
            eprintln!("could not restore system proxy after stale TUN: {error}");
        }
    }

    // #793：启动决策需要读取 UI 设置；store 随后交给 AppState。
    let startup_ui = store.data().ui.clone();

    // 收养的内核可能运行在 direct/global。UI 与托盘的首次模式切换
    // 必须以实时模式为准，否则会把旧值当成当前值。查询失败时回退
    // rule（与冷启动默认一致），不阻塞启动。
    let adopted_mode = if adopted {
        core.controller()
            .and_then(|handle| {
                crate::engine::api::Controller::from_handle(&handle)
                    .live_mode()
                    .ok()
                    .flatten()
            })
            .unwrap_or_else(|| "rule".to_string())
    } else {
        "rule".to_string()
    };

    app.manage(AppState {
        instance_lock: Mutex::new(Some(instance_lock)),
        exit: crate::lifecycle::shutdown::ExitState::default(),
        handoff: std::sync::atomic::AtomicBool::new(false),
        update_handoff: std::sync::atomic::AtomicBool::new(false),
        safe_mode: std::sync::atomic::AtomicBool::new(false),
        config_transition: std::sync::atomic::AtomicBool::new(false),
        node_delay_revision: std::sync::atomic::AtomicU64::new(0),
        node_delay_task: std::sync::Mutex::new(None),
        node_delay_slots: tokio::sync::Semaphore::new(NODE_DELAY_CONCURRENCY),
        store: Mutex::new(store),
        package_session: Mutex::new(crate::workflow::PackageSession::default()),
        pending_profile_imports: Mutex::new(
            crate::commands::profiles::PendingProfileImports::default(),
        ),
        core_slot: Mutex::new(core),
        core_op: Mutex::new(()),
        core_install_op: tauri::async_runtime::Mutex::new(()),
        core_restart_op: tauri::async_runtime::Mutex::new(()),
        proxy_op: Mutex::new(()),
        autostart_op: Mutex::new(()),
        sysproxy,
        mode: Mutex::new(adopted_mode),
        #[cfg(not(target_os = "macos"))]
        tray: Mutex::new(None),
        ws: WsHub::default(),
        activity_reporting: activity_reporting::Reporter::open(&data_dir),
        data_dir: data_dir.clone(),
        app: app.handle().clone(),
        node_menu: Mutex::new(crate::tray::state::TrayState::default()),
        traffic_history: Mutex::new(std::collections::VecDeque::new()),
        traffic_stats: traffic_stats::TrafficStats::open(&data_dir),
    });

    #[cfg(any(target_os = "macos", windows))]
    spawn_tun_health_monitor(app.handle());

    #[cfg(target_os = "macos")]
    crate::network::network_watch::spawn(app.handle().clone());

    // 订阅自动更新调度器
    scheduler::spawn(app.handle().clone());

    // 深链接：crossbow://import?url=...
    // #793：命令行与平台记录的启动深链共同决定是否强制显影；先收集
    // 启动参数，再按同一批 URL 完成导入与启动决策。
    let startup_args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    #[cfg_attr(target_os = "macos", allow(unused_mut))]
    let mut has_deeplink = startup_args
        .iter()
        .skip(1)
        .any(|arg| url::Url::parse(arg).is_ok_and(|url| url.scheme() == "crossbow"));
    let startup_plan = {
        let handle = app.handle().clone();
        app.deep_link().on_open_url(move |event| {
            for url in event.urls() {
                handle_crossbow_url(&handle, url.as_str());
            }
        });
        // Windows and Linux record the startup URL before setup registers
        // this listener. Collect it first so we can show and focus the
        // main window before presenting any import confirmation dialog.
        #[cfg(any(target_os = "linux", windows))]
        let mut startup_deeplinks: Vec<String> = Vec::new();
        #[cfg(any(target_os = "linux", windows))]
        if let Some(urls) = app.deep_link().get_current()? {
            if !urls.is_empty() {
                has_deeplink = true;
                startup_deeplinks.extend(urls.into_iter().map(|url| url.as_str().to_string()));
            }
        }
        let startup_plan = resolve_startup_plan(
            &startup_args,
            &startup_ui,
            has_deeplink,
            platform::capabilities().system_proxy,
        );
        if startup_plan.silent {
            // 静默启动保持主窗口隐藏；macOS 同时收起 Dock 图标。托盘
            // 「打开主界面」与 RunEvent::Reopen 会恢复 Regular。
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
        } else if let Some(win) = app.get_webview_window("main") {
            // 主窗口在 tauri.conf 中默认隐藏：普通/深链启动在此显式呈现，
            // 同时消除亮显前的白框闪烁。
            if let Err(error) = win.show() {
                eprintln!("[crossbow] show main window: {error}");
            }
            if let Err(error) = win.set_focus() {
                eprintln!("[crossbow] focus main window: {error}");
            }
        }
        #[cfg(any(target_os = "linux", windows))]
        for url in startup_deeplinks {
            handle_crossbow_url(app.handle(), &url);
        }
        startup_plan
    };
    // 老用户迁移：静默启动已开启、但系统自启注册项由旧版本创建
    // （缺少 --autostart）时，后台一次性幂等刷新并落标记；绝不阻塞启动线程。
    let passed_autostart = startup_args.iter().skip(1).any(|arg| arg == AUTOSTART_ARG);
    if passed_autostart {
        if !autostart_arg_migrated(&data_dir) {
            mark_autostart_arg_migrated(&data_dir);
        }
    } else if startup_ui.silent_start && !autostart_arg_migrated(&data_dir) {
        let handle = app.handle().clone();
        let marker_dir = data_dir.clone();
        std::thread::spawn(move || {
            let state = handle.state::<AppState>();
            let _autostart = state.autostart_op.lock().unwrap_or_else(|e| e.into_inner());
            if state.exit.ensure_open().is_err() || autostart_arg_migrated(&marker_dir) {
                return;
            }
            let autolaunch = handle.autolaunch();
            match refresh_autostart_if_enabled(
                || autolaunch.is_enabled().map_err(|e| e.to_string()),
                || autolaunch.enable().map_err(|e| e.to_string()),
            ) {
                Ok(_) => mark_autostart_arg_migrated(&marker_dir),
                Err(error) => eprintln!("[crossbow] refresh autostart args: {error}"),
            }
        });
    }

    // 托盘
    #[cfg(target_os = "macos")]
    crate::tray::speed::install(app.handle())?;
    // macOS 应用菜单（设置… ⌘,；⌘W/⌘Q 由窗口菜单与默认退出提供）
    #[cfg(target_os = "macos")]
    if let Err(error) = crate::platform::macos_chrome::install_menu(app.handle()) {
        eprintln!("[crossbow] {error}");
    }
    #[cfg(not(target_os = "macos"))]
    {
        let menu = crate::tray::menu::build(app.handle(), &tray_menu_entries(app.handle()))?;
        let builder = TrayIconBuilder::new()
            .icon(tauri::include_image!("icons/32x32.png"))
            .menu(&menu)
            .tooltip("Crossbow");
        // #793：Windows 右键弹菜单、左键双击打开主窗口；Linux 保持
        // 左键单击菜单（桌面环境习惯）。
        #[cfg(target_os = "windows")]
        let builder = builder
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|tray, event| {
                if tray_double_click_opens_main(&event) {
                    show_main_window(tray.app_handle());
                }
            });
        #[cfg(target_os = "linux")]
        let builder = builder.show_menu_on_left_click(true);
        let tray = builder
            .on_menu_event(|app, event| handle_menu(app, event.id().as_ref()))
            .build(app)?;
        *app.state::<AppState>()
            .tray
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(tray);
    }

    // 收养的外部内核不走状态回调：这里补挂托盘速率、本地流量统计与节点菜单数据
    sync_tray_traffic(app.handle());
    sync_traffic_stats(app.handle());
    // 收养不走状态回调：日志落盘订阅同样需要补挂
    update_logs_persistence(app.handle());
    spawn_logs_sweeper(app.handle());
    // 更新检查线程（启动 30s 后首查，之后每 6h）
    update_check::spawn_checker(app.handle());
    activity_reporting::spawn(app.handle());
    #[cfg(target_os = "macos")]
    refresh_tray_nodes(app.handle(), false);

    #[cfg(target_os = "macos")]
    if let Err(error) = crate::lifecycle::macos_shutdown::install(app.handle()) {
        // 增强入口：Dock/注销退出委托装不上时不阻塞启动，
        // 退出恢复仍由 Tauri 的 ExitRequested 路径覆盖。
        eprintln!("[crossbow] {error}");
    }

    // #793：等 AppState、托盘、流量/日志回调全部就绪后再自动启内核，
    // 这样成功状态能沿既有 core_status_callback 刷新托盘速率、UI 与日志。
    if startup_plan.auto_start_core && !adopted {
        start_core_on_launch(app.handle(), startup_plan.auto_enable_sysproxy);
    }

    Ok(())
}

pub(crate) fn handle_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    if window.label() == "notifications" {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            notifications::close_overlay(window.app_handle());
        }
    }
    if matches!(event, tauri::WindowEvent::Destroyed) {
        notifications::window_destroyed(window.app_handle(), window.label());
    }
    if window.label() != "main" {
        return;
    }
    if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
        if !paths.is_empty() {
            if let Some(state) = window.app_handle().try_state::<AppState>() {
                let result = state
                    .pending_profile_imports
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .issue(paths.iter().cloned());
                let _ = window.emit("profile://drop-tokens", result);
            }
        }
    }
    #[cfg(windows)]
    if let tauri::WindowEvent::ThemeChanged(theme) = event {
        let follows_system = window
            .app_handle()
            .try_state::<AppState>()
            .is_some_and(|state| {
                state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .ui
                    .theme
                    == "system"
            });
        if follows_system {
            let dark = *theme == tauri::Theme::Dark;
            if let Some(main) = window.app_handle().get_webview_window("main") {
                crate::platform::windows_appearance::apply(&main, dark);
                let _ = main.set_background_color(Some(window_chrome_color(dark)));
            }
        }
    }
    // 关窗：默认驻留托盘；开启「轻量模式」时交接退出（留核）。
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        let app = window.app_handle();
        let lightweight = app
            .try_state::<AppState>()
            .map(|s| {
                s.store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .ui
                    .lightweight_close
            })
            .unwrap_or(false);
        if lightweight {
            lightweight_quit(app);
        } else {
            let _ = window.hide();
        }
        api.prevent_close();
    }
}

fn seal_idle_runtime_configs(data_dir: &std::path::Path) {
    for name in ["runtime/config.yaml", "runtime/config-notun.yaml"] {
        let path = data_dir.join(name);
        let _ = crossbow_core::secret_store::seal_file_if_plaintext(data_dir, &path);
    }
}
