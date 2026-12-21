//! 启动计划、开机自动启核、窗口外观初始化与单实例锁。

use std::time::{Duration, Instant};

use crossbow_core::UiSettings;
use tauri::{AppHandle, Emitter, Manager};

use crate::*;

/// 系统自启注册时附加的参数（#793）：开机启动不弹出主窗口。
pub(crate) const AUTOSTART_ARG: &str = "--autostart";
/// 手动以静默模式启动（#793）：隐藏主窗口、驻留托盘。
pub(crate) const SILENT_ARG: &str = "--silent";

/// 启动时窗口与内核的决策（#793）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StartupPlan {
    pub(crate) silent: bool,
    pub(crate) auto_start_core: bool,
    pub(crate) auto_enable_sysproxy: bool,
}

/// 只由显式启动参数与已保存设置决定启动行为。has_deeplink 来自命令行或
/// 平台在 setup 前记录的 crossbow:// URL：深链操作必须把主窗口带到前台，
/// 不能被 --autostart / --silent 隐藏。argv[0] 是程序路径，永远跳过。
///
/// 自动开启系统代理隐含先启内核（#793）；平台不支持系统代理时该字段被
/// 忽略，避免在 Linux 上仅因旧配置就意外启动内核。
pub(crate) fn resolve_startup_plan(
    args: &[String],
    ui: &UiSettings,
    has_deeplink: bool,
    system_proxy_supported: bool,
) -> StartupPlan {
    let passed = |flag: &str| args.iter().skip(1).any(|arg| arg == flag);
    let auto_enable_sysproxy = ui.auto_enable_sysproxy && system_proxy_supported;
    StartupPlan {
        silent: !has_deeplink && (passed(SILENT_ARG) || (passed(AUTOSTART_ARG) && ui.silent_start)),
        auto_start_core: ui.auto_start_core || auto_enable_sysproxy,
        auto_enable_sysproxy,
    }
}

/// Windows 托盘左键双击打开主窗口（#793）；右键仍由系统菜单响应。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn tray_double_click_opens_main(event: &tauri::tray::TrayIconEvent) -> bool {
    matches!(
        event,
        tauri::tray::TrayIconEvent::DoubleClick {
            button: tauri::tray::MouseButton::Left,
            ..
        }
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LaunchCoreWait {
    Running,
    Aborted,
    Failed(String),
}

pub(crate) fn wait_for_launch_core_ready(
    mut status: impl FnMut() -> CoreStatus,
    mut exit_open: impl FnMut() -> bool,
    timeout: Duration,
    mut elapsed: impl FnMut() -> Duration,
    mut pause: impl FnMut(),
) -> LaunchCoreWait {
    loop {
        if !exit_open() {
            return LaunchCoreWait::Aborted;
        }
        match status() {
            CoreStatus::Running => return LaunchCoreWait::Running,
            CoreStatus::Crashed(error) => return LaunchCoreWait::Failed(error),
            CoreStatus::Stopped => return LaunchCoreWait::Aborted,
            CoreStatus::Starting => {}
        }
        if elapsed() >= timeout {
            return LaunchCoreWait::Failed(
                tr_msg("等待内核启动超时", "Timed out waiting for core to start").into(),
            );
        }
        pause();
    }
}

pub(crate) fn publish_auto_start_core_error(app: &AppHandle, error: String) {
    let is_missing = ["mihomo", "sing-box"]
        .iter()
        .any(|engine| error == missing_core_error(engine));
    if is_missing {
        notifications::result_with_action(
            app,
            "core-auto-start",
            "core.autoStartFailed",
            Err(error),
            notifications::Action::Settings,
        );
    } else {
        notifications::result(app, "core-auto-start", "core.autoStartFailed", Err(error));
    }
}

/// #793：启动时自动运行内核，可选在内核就绪后开启系统代理。只在存在有效
/// 激活配置时执行；内核启动失败时绝不触碰系统代理。auto_enable_sysproxy
/// 为 true 时先等内核 Running，再按当前混合端口/TUN 状态做一次带回滚的
/// 系统代理启用；失败只保留真实未启用状态并报告统一通知。
///
/// 锁策略参照 `toggle_sysproxy_state`：仅在拉起内核与启用系统代理两段短持
/// `core_op`，不在持有 `core_op` 的状态下等待最长 120s 的就绪轮询，避免
/// 阻塞应用退出、手动停核或切换配置。
pub(crate) fn start_core_on_launch(app: &AppHandle, auto_enable_sysproxy: bool) {
    let state = app.state::<AppState>();
    let has_active_profile = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let data = store.data();
        data.active_profile
            .as_ref()
            .is_some_and(|id| data.profile(id).is_some())
    };
    if !has_active_profile {
        // 首次启动/配置被删除：静默跳过，由界面引导用户先导入配置。
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        let state = handle.state::<AppState>();
        let start_result = {
            let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
            // 退出流程已开始时静默返回，不启动内核也不发错误通知。
            if state.exit.ensure_open().is_err() {
                return;
            }
            match state.core().status() {
                CoreStatus::Running | CoreStatus::Starting => Ok(()),
                _ => start_core_locked(&state),
            }
        };
        if let Err(error) = start_result {
            // 真实状态由 core_status_callback 保留；启动失败绝不触碰系统代理。
            if state.exit.ensure_open().is_ok() {
                publish_auto_start_core_error(&handle, error);
            }
            return;
        }
        let started = Instant::now();
        match wait_for_launch_core_ready(
            || state.core().status(),
            || state.exit.ensure_open().is_ok(),
            Duration::from_secs(120),
            || started.elapsed(),
            || std::thread::sleep(Duration::from_millis(100)),
        ) {
            LaunchCoreWait::Running => {}
            LaunchCoreWait::Aborted => return,
            LaunchCoreWait::Failed(error) => {
                if state.exit.ensure_open().is_ok() {
                    publish_auto_start_core_error(&handle, error);
                }
                return;
            }
        }
        if !auto_enable_sysproxy {
            return;
        }
        let sysproxy_result = {
            let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
            // 内核等待期间用户可能已请求退出、停核或手动切换系统代理。
            if state.exit.ensure_open().is_err() || state.core().status() != CoreStatus::Running {
                return;
            }
            if state.sysproxy.status().enabled {
                return;
            }
            let (port, tun_enabled) = {
                let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                (
                    store.data().engine.mixed_port,
                    store.data().engine.tun_enable,
                )
            };
            enable_sysproxy_checked(&state, port, tun_enabled)
        };
        let _ = handle.emit("sysproxy://status", state.sysproxy.status());
        refresh_tray(&handle);
        if let Err(error) = sysproxy_result {
            // 保留内核运行与系统代理真实未启用状态，只报告失败。
            if state.exit.ensure_open().is_ok() {
                notifications::result(
                    &handle,
                    "sysproxy-auto-enable",
                    "sysproxy.autoEnableFailed",
                    Err(error),
                );
            }
        }
    });
}

pub(crate) fn window_chrome_rgb(dark: bool) -> (u8, u8, u8) {
    if dark {
        (18, 19, 23)
    } else {
        (238, 240, 245)
    }
}

pub(crate) fn window_chrome_color(dark: bool) -> tauri::utils::config::Color {
    let (r, g, b) = window_chrome_rgb(dark);
    tauri::utils::config::Color(r, g, b, 255)
}

/// Match the AppKit window border to the application's theme.
#[cfg(target_os = "macos")]
pub(crate) fn apply_macos_window_appearance(win: &tauri::WebviewWindow, theme: &str) {
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSView,
    };
    use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};
    use objc2_web_kit::WKWebView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = win.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // Tauri owns the NSView for the lifetime of this window; setup and window
    // recreation both invoke this helper on the AppKit main thread.
    unsafe {
        let view = &*(appkit.ns_view.as_ptr().cast::<NSView>());
        if let Some(ns_window) = view.window() {
            let name = match theme {
                "dark" => Some(NSAppearanceNameDarkAqua),
                "light" => Some(NSAppearanceNameAqua),
                _ => None,
            };
            if let Some(name) = name {
                let appearance = NSAppearance::appearanceNamed(name);
                ns_window.setAppearance(appearance.as_deref());
            } else {
                ns_window.setAppearance(None);
            }
            // #527：WKWebView 首帧前是系统白底（轻量待机重建时体感为白屏卡死）。
            // 给 WKWebView 的 under-page 垫 Frame Studio 窗口底色：首帧前显示主题色，
            // index.html 内联启动骨架首绘后自然接管。取值对齐 tokens.css 的 --cb-chrome
            // （亮 #eef0f5 / 暗 #121317），保证与原生窗口底色及骨架背景同色无跳变。
            let dark = match theme {
                "dark" => true,
                "light" => false,
                _ => win.theme().ok() == Some(tauri::Theme::Dark),
            };
            let (r, g, b) = window_chrome_rgb(dark);
            let under_page = objc2_app_kit::NSColor::colorWithSRGBRed_green_blue_alpha(
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
                1.0,
            );
            if let Some(content) = ns_window.contentView() {
                let subviews = content.subviews();
                if let Some(first) = subviews.firstObject() {
                    // wry 保证子视图[0] 是 WKWebView；downcast 失败则跳过。
                    if let Some(webview) = first.downcast_ref::<WKWebView>() {
                        if NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(
                            NSOperatingSystemVersion {
                                majorVersion: 12,
                                minorVersion: 0,
                                patchVersion: 0,
                            },
                        ) {
                            webview.setUnderPageBackgroundColor(Some(&under_page));
                        }
                    }
                }
            }
        }
    }
}

/// Keep the OS-owned title bar and the webview on the same theme.
pub(crate) fn apply_window_appearance(win: &tauri::WebviewWindow, theme: &str) {
    #[cfg(windows)]
    {
        let native = match theme {
            "dark" => Some(tauri::Theme::Dark),
            "light" => Some(tauri::Theme::Light),
            _ => None,
        };
        let _ = win.set_theme(native);
    }
    #[cfg(target_os = "macos")]
    apply_macos_window_appearance(win, theme);
    let dark = match theme {
        "dark" => true,
        "light" => false,
        _ => win.theme().ok() == Some(tauri::Theme::Dark),
    };
    #[cfg(windows)]
    crate::platform::windows_appearance::apply(win, dark);
    let _ = win.set_background_color(Some(window_chrome_color(dark)));
}

/// 活动订阅里 proxy-groups 的声明顺序（代理页排序与托盘主组探测共用）。
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn profile_group_order(handle: &AppHandle) -> Vec<String> {
    let Some(state) = handle.try_state::<AppState>() else {
        return Vec::new();
    };
    let content = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .data()
            .active_profile
            .clone()
            .and_then(|id| store.data().profile(&id).map(|p| p.content.clone()))
    };
    let Some(content) = content else {
        return Vec::new();
    };
    serde_yaml::from_str::<serde_yaml::Value>(&content)
        .ok()
        .and_then(|v| {
            v.get("proxy-groups")
                .and_then(|g| g.as_sequence())
                .map(|seq| {
                    seq.iter()
                        .filter_map(|g| g.get("name").and_then(|n| n.as_str()).map(String::from))
                        .collect()
                })
        })
        .unwrap_or_default()
}

/// Keep the lock file in place. Unlinking it could allow another process to
/// lock a new inode while the first process still holds the original lock.
pub(crate) fn lock_app_instance(data_dir: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::fs::{OpenOptions, TryLockError};
    use std::io::{Error, ErrorKind};

    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join("app.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(Error::new(
                ErrorKind::WouldBlock,
                tr_msg(
                    "另一个 Crossbow 实例正在运行或启动",
                    "Another Crossbow instance is already running or starting",
                ),
            ));
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }

    // Older versions do not take app.lock. Keep honoring their live PID.
    match std::fs::read(data_dir.join("app.pid")) {
        Ok(content) => {
            let pid = std::str::from_utf8(&content)
                .ok()
                .and_then(|value| value.trim().parse::<u32>().ok())
                // PID alone is not identity: a crashed instance's pid may be
                // reused by an unrelated process. Only a live Crossbow GUI
                // blocks startup.
                .filter(|&pid| crate::engine::manager::pid_is_crossbow_gui(pid));
            if let Some(pid) = pid {
                return Err(Error::new(
                    ErrorKind::WouldBlock,
                    trf!(
                        "另一个 Crossbow 实例正在运行 (pid {pid})，退出它后再启动",
                        "Another Crossbow instance is running (pid {pid}); exit it before launching"
                    ),
                ));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(lock)
}

pub(crate) fn acquire_app_instance(data_dir: &std::path::Path) -> std::io::Result<std::fs::File> {
    #[cfg(target_os = "macos")]
    let lock = lifecycle::kernel_guard::acquire_gui_instance(data_dir)?;
    #[cfg(not(target_os = "macos"))]
    let lock = lock_app_instance(data_dir)?;
    crate::platform::fs_perms::write_private(
        &data_dir.join("app.pid"),
        std::process::id().to_string().as_bytes(),
    )?;
    Ok(lock)
}
