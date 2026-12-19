//! Crossbow 桌面壳层（macOS + Windows，Tauri 2）。
//!
//! M0-S4 职责：在 S3（系统代理/托盘/关窗驻留）之上加入 WS 数据桥
//! （traffic/connections/logs 节流聚合）、设置（端口/局域网/主题/自启/
//! 内核版本）、深链接导入与单实例。

// Windows/Linux builds intentionally omit macOS-only helpers; keep dead_code
// meaningful on the primary macOS target while allowing platform stubs elsewhere.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::engine::bridge::WsHub;
pub(crate) use crossbow_core::i18n::tr as tr_msg;
use crossbow_core::subscription::{now_secs, validate_profile_content};
pub(crate) use crossbow_core::trf;
use crossbow_core::{
    dns_settings::DnsSettings, Profile, ProfileKind, RuntimeConfig, Store, UiSettings,
};
#[cfg(not(target_os = "macos"))]
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as _};
use tauri_plugin_deep_link::DeepLinkExt as _;

// 子模块（commands/* 等）经 `use crate::*` 依赖这些名字——pub(crate) 重导出
// 保持旧路径可用（#423 拆分）。
pub(crate) use crate::engine::download::{
    resolve_core_binary, resolve_core_for, CoreBinaryInfo, InstallProgress,
};
pub(crate) use crate::engine::manager::{CoreManager, CoreStatus};
pub(crate) use crate::network::sysproxy::{SysProxyManager, SysProxyStatus};
pub(crate) use commands::helpers::*;
pub(crate) use engine::flow::*;
pub(crate) use lifecycle::exit_flow::*;
pub(crate) use tray::wiring::*;

mod app_state;
mod commands;
pub(crate) use app_state::*;
use commands::activity::*;
use commands::core::*;
use commands::feedback::*;
use commands::monitor::*;
use commands::overrides::*;
use commands::profiles::*;
use commands::proxies::*;
use commands::settings::*;
use commands::takeover::*;
use commands::update::*;
pub(crate) mod activity_reporting;
pub(crate) mod diagnostics;
pub(crate) mod engine;
pub(crate) mod lifecycle;
pub(crate) mod network;
pub(crate) mod notifications;
pub(crate) mod platform;
pub(crate) mod tray;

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
fn tray_double_click_opens_main(event: &tauri::tray::TrayIconEvent) -> bool {
    matches!(
        event,
        tauri::tray::TrayIconEvent::DoubleClick {
            button: tauri::tray::MouseButton::Left,
            ..
        }
    )
}

#[derive(Debug, PartialEq, Eq)]
enum LaunchCoreWait {
    Running,
    Aborted,
    Failed(String),
}

fn wait_for_launch_core_ready(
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

fn publish_auto_start_core_error(app: &AppHandle, error: String) {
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
fn start_core_on_launch(app: &AppHandle, auto_enable_sysproxy: bool) {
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

// 跨域单件：进程管理、调度、服务端 IPC、应用更新、维护命令。
pub(crate) mod process;
pub(crate) mod scheduler;
#[cfg(windows)]
pub(crate) mod service_client;
pub(crate) mod traffic_stats;
pub(crate) mod update_check;
pub(crate) mod workflow;
fn window_chrome_rgb(dark: bool) -> (u8, u8, u8) {
    if dark {
        (18, 19, 23)
    } else {
        (238, 240, 245)
    }
}

fn window_chrome_color(dark: bool) -> tauri::utils::config::Color {
    let (r, g, b) = window_chrome_rgb(dark);
    tauri::utils::config::Color(r, g, b, 255)
}

/// Match the AppKit window border to the application's theme.
#[cfg(target_os = "macos")]
fn apply_macos_window_appearance(win: &tauri::WebviewWindow, theme: &str) {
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
fn apply_window_appearance(win: &tauri::WebviewWindow, theme: &str) {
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
fn profile_group_order(handle: &AppHandle) -> Vec<String> {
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
fn lock_app_instance(data_dir: &std::path::Path) -> std::io::Result<std::fs::File> {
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

fn acquire_app_instance(data_dir: &std::path::Path) -> std::io::Result<std::fs::File> {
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

const DEEP_LINK_CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);
static DEEP_LINK_IMPORT_ACTIVE: AtomicBool = AtomicBool::new(false);

struct DeepLinkImportGuard<'a>(&'a AtomicBool);

impl<'a> DeepLinkImportGuard<'a> {
    fn acquire(active: &'a AtomicBool) -> Option<Self> {
        active
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        Some(Self(active))
    }
}

impl Drop for DeepLinkImportGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn deep_link_import_target(raw: &str) -> Option<url::Url> {
    let link = url::Url::parse(raw).ok()?;
    if link.scheme() != "crossbow" || link.host_str() != Some("import") {
        return None;
    }
    let (_, target) = link.query_pairs().find(|(key, _)| key == "url")?;
    let target = url::Url::parse(&target).ok()?;
    (matches!(target.scheme(), "http" | "https") && target.has_host()).then_some(target)
}

fn deep_link_confirmation_accepted(confirmed: bool, elapsed: Duration) -> bool {
    confirmed && elapsed < DEEP_LINK_CONFIRM_TIMEOUT
}

fn confirm_deep_link_import(state: &AppState, origin: &str) -> bool {
    let Ok(store) = state.store.lock() else {
        return false;
    };
    let confirm_enabled = store.data().ui.deep_link_import_confirm;
    let zh = store.data().ui.lang == "zh";
    drop(store);
    if !confirm_enabled {
        return true;
    }

    let (title, hint) = if zh {
        (
            "Crossbow 导入确认",
            "是否从上方来源导入订阅？此操作可能改变流量走向。请在 60 秒内确认。\n可在「设置 → 常规 → 系统」关闭「深链导入确认」。",
        )
    } else {
        (
            "Crossbow import confirmation",
            "Import a subscription from the source above? This may change how your traffic is routed. Confirm within 60 seconds.\nYou can turn this off in Settings → General → System → Deep-link import confirmation.",
        )
    };
    let description = format!("{origin}\n\n{hint}");
    let opened_at = Instant::now();
    let confirmed = show_deep_link_confirmation(title, &description, zh);
    deep_link_confirmation_accepted(confirmed, opened_at.elapsed())
}

#[cfg(not(windows))]
fn show_deep_link_confirmation(title: &str, description: &str, zh: bool) -> bool {
    let (cancel, import) = if zh {
        ("取消", "导入")
    } else {
        ("Cancel", "Import")
    };
    // Put the safe action first so the dialog's default cannot import.
    let result = rfd::MessageDialog::new()
        .set_title(title)
        .set_description(description)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            cancel.into(),
            import.into(),
        ))
        .show();
    matches!(result, rfd::MessageDialogResult::Custom(label) if label == import)
}

#[cfg(windows)]
fn show_deep_link_confirmation(title: &str, description: &str, _zh: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND,
    };

    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let description: Vec<u16> = description
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // The UTF-16 buffers are NUL-terminated and live through the synchronous call.
    let result = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            description.as_ptr(),
            title.as_ptr(),
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND,
        )
    };
    result == IDOK
}

fn handle_crossbow_url(app: &AppHandle, raw: &str) {
    let Some(target) = deep_link_import_target(raw) else {
        return;
    };
    let Some(guard) = DeepLinkImportGuard::acquire(&DEEP_LINK_IMPORT_ACTIVE) else {
        return;
    };
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("deep-link-import".into())
        .spawn(move || {
            let _guard = guard;
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            let origin = target.origin().ascii_serialization();
            if !confirm_deep_link_import(&state, &origin) {
                return;
            }
            show_main_window(&app);
            match import_url_blocking(&state, target.as_str(), None) {
                Ok(profile) => {
                    let mut notice = notifications::Notice::new(
                        notifications::Kind::Success,
                        "import.done",
                        "deep-link-import",
                    );
                    notice.description = origin;
                    let is_active = state
                        .store
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .data()
                        .active_profile
                        .as_deref()
                        == Some(profile.id.as_str());
                    if is_active {
                        notice.actions = vec![notifications::Action::ContinueSetup];
                        let _ = app.emit("profile://switched", profile.id.as_str());
                    }
                    notifications::publish(&app, notice);
                    refresh_tray(&app);
                }
                Err(e) => {
                    notifications::result(
                        &app,
                        "deep-link-import",
                        "import.failed",
                        Err(format!("{origin}: {e}")),
                    );
                }
            }
        });
}

/// 首页速率图预填（#181）：返回最近 120 秒采样（旧 → 新）
#[derive(serde::Serialize)]
struct TrafficHistoryEntry {
    up: u64,
    down: u64,
}

/// 内核必须处于 Running 才允许接管系统代理；启用后复查内核是否仍存活，
/// 掉线时回滚系统代理，避免代理指向已停止的本地端口（#793 启动自动启用
/// 与手动总开关共用）。
pub(crate) fn enable_sysproxy_checked(
    state: &AppState,
    port: u16,
    tun_enabled: bool,
) -> Result<(), String> {
    if state.core().status() != CoreStatus::Running {
        return Err(tr_msg(
            "内核未运行，无法开启系统代理",
            "Core is not running; cannot enable system proxy",
        )
        .into());
    }
    if tun_enabled {
        state.sysproxy.enable_during_tun(port)?;
    } else {
        state.sysproxy.enable(port)?;
    }
    // 原生授权期间内核可能已退出；完成后复查，避免代理指向失效端口。
    if state.core().status() != CoreStatus::Running {
        let recovery = if tun_enabled {
            state.sysproxy.disable_during_tun()
        } else {
            state.sysproxy.disable()
        };
        return match recovery {
            Ok(()) => Err(tr_msg(
                "管理员授权期间内核已停止，系统代理已恢复",
                "Core stopped during administrator authorization; system proxy restored",
            )
            .into()),
            Err(error) => Err(trf!(
                "管理员授权期间内核已停止；代理恢复失败：{error}",
                "Core stopped during administrator authorization; failed to restore system proxy: {error}"
            )),
        };
    }
    Ok(())
}

/// 并发切换的收敛判定：目标状态在进入 core_op 前算好，但拿到锁后必须
/// 以实时状态为准。两个「开启」并发时都算出 true，先到者执行，后到者
/// 看到已经开启就应当 no-op，而不是把它反向关掉。
fn sysproxy_transition(current: bool, wanted: bool) -> Option<bool> {
    (current != wanted).then_some(wanted)
}

/// 总开关：开启 = 确保内核运行 + 设置系统代理；关闭 = 还原系统代理（内核保持）。
pub(crate) fn toggle_sysproxy_state(state: &AppState) -> Result<(), String> {
    state.exit.ensure_open()?;
    // Reject before starting a core or changing any persistent state.
    if !platform::capabilities().system_proxy {
        return Err(tr_msg(
            "当前平台仅支持显式 HTTP/SOCKS 代理，尚未支持系统代理接管",
            "Only explicit HTTP/SOCKS proxy is supported on this platform; system proxy takeover is unavailable",
        )
        .into());
    }
    // 目标状态必须在取 core_op 之前确定：等锁期间另一次切换可能已经完成。
    let want_enable = !state.sysproxy.status().enabled;
    if want_enable && state.core().status() != CoreStatus::Running {
        start_core(state)?;
        wait_core_running(state)?;
    }
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let current = state.sysproxy.status().enabled;
    let Some(enable) = sysproxy_transition(current, want_enable) else {
        return Ok(());
    };
    let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    let port = store.data().engine.mixed_port;
    let tun_enabled = store.data().engine.tun_enable;
    drop(store);
    if !enable {
        if tun_enabled {
            state.sysproxy.disable_during_tun()
        } else {
            state.sysproxy.disable()
        }
    } else {
        enable_sysproxy_checked(state, port, tun_enabled)
    }
}

fn publish_proxy_toggle_result(app: &AppHandle, source: &str, result: Result<(), String>) {
    if result.is_ok()
        && app
            .try_state::<AppState>()
            .is_some_and(|state| state.sysproxy.status().enabled)
    {
        notifications::resolve(app, "sysproxy-auto-enable");
    }
    if let Err(error) = &result {
        if ["mihomo", "sing-box"]
            .iter()
            .any(|engine| *error == missing_core_error(engine))
        {
            let mut notice =
                notifications::Notice::new(notifications::Kind::Error, "core.missing", source);
            notice.details = error.clone();
            notice.actions = vec![notifications::Action::Settings];
            notifications::publish(app, notice);
            return;
        }
    }
    notifications::result(app, source, "tray.proxy", result);
}

// ---------- 托盘 ----------

/// 托盘文案的双语标签（语言跟随设置页）。
fn tr(lang: &str, zh: &str, en: &str) -> String {
    if lang == "en" {
        en.to_string()
    } else {
        zh.to_string()
    }
}

/// #518：被收养的交接内核意外死亡时，后台受控重建内核。收养态只存在于
/// 「上一实例退出但内核继续服务」的交接场景，死亡意味着服务中断，与用户
/// 手动停止不同，按运行态自愈。系统代理设置不会被后台守护改写（守护在
/// 后台线程同样被 require_interactive 拒绝），指向 7898 的配置保持不变，
/// 新内核监听同一混合端口后代理自动恢复，无需重新写入。注入为回调而非
/// 走 core_status_callback，绕开其 config-transition 早退（交接场景不受
/// 配置事务影响），也避免在状态回调栈内重入 core_op。TUN 交接态的死亡
/// 重建涉及提权（osascript），按授权模型不在后台自动执行，仍走通知与
/// 用户手动恢复。
fn restart_adopted_core_death(handle: AppHandle) -> impl Fn() + Send + 'static {
    move || {
        eprintln!("[518] adopted core death callback fired");
        let tun_enabled = handle
            .state::<AppState>()
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .engine
            .tun_enable;
        eprintln!("[518] tun_enabled={tun_enabled}");
        if tun_enabled {
            return;
        }
        let handle = handle.clone();
        crate::lifecycle::authorization::spawn_background(move || {
            // 等 Crashed 状态通知与其守护在后台线程走完（守护同样无法改写
            // 系统代理），再占用 core_op 重建内核。
            std::thread::sleep(std::time::Duration::from_millis(300));
            let state = handle.state::<AppState>();
            let _core = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
            if state.exit.ensure_open().is_err()
                || state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .engine
                    .tun_enable
            {
                return;
            }
            let result = match state.core().status() {
                CoreStatus::Running => Ok(()),
                CoreStatus::Starting => crate::engine::flow::wait_core_running(&state),
                _ => crate::engine::flow::start_core_locked(&state)
                    .and_then(|()| crate::engine::flow::wait_core_running(&state)),
            };
            match result {
                Ok(()) => eprintln!("[518] core rebuilt"),
                Err(error) => eprintln!("[518] core rebuild failed: {error}"),
            }
            let _ = handle.emit("sysproxy://status", state.sysproxy.status());
        });
    }
}

/// 同步托盘速率显示与内核状态：Running 订阅 /traffic 更新标题；
/// 其他状态退订并清空标题。收养（adopt）路径在托盘创建后也要调一次。
/// 内核状态回调：UI 事件、托盘速率联动、崩溃时系统代理一致性守护。
/// 换核/重装创建新 CoreManager 后必须重新挂载（ensure_engine_binary / core_install）。
pub fn run() {
    // #592 脚本覆写的工作进程模式：本二进制以 --script-worker 参数重入
    // 自身，stdin 收 payload、stdout 出结果（见
    // crossbow_core::script_override），不进入正常应用启动。
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            crossbow_core::script_override::WORKER_ARG,
        ))
    {
        crossbow_core::script_override::script_worker_entry();
    }
    // #601 轻量退出后的内核守护模式：LaunchAgent 以 --kernel-guard 重入
    // 自身（macOS），周期探活并在内核死亡时仅恢复系统代理。
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(lifecycle::kernel_guard::GUARD_ARG))
    {
        lifecycle::kernel_guard::guard_main();
    }
    // The tray helper only hosts AppKit. Startup diagnostics and proxy
    // recovery belong to the desktop process that owns the app state.
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(crate::tray::helper::ARG))
    {
        if let Err(error) = crate::tray::helper::run() {
            eprintln!("macOS tray helper: {error}");
            std::process::exit(1);
        }
        return;
    }
    install_panic_hook();
    clear_stale_system_proxy_early();
    #[cfg(target_os = "windows")]
    deelevate_if_needed();
    tauri::Builder::default()
        // 单实例必须最先注册：二次启动的 argv 里可能带 crossbow:// 深链接。
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(url) = argv
                .iter()
                .skip(1)
                .find(|arg| url::Url::parse(arg).is_ok_and(|url| url.scheme() == "crossbow"))
            {
                handle_crossbow_url(app, url);
            } else {
                show_main_window(app);
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_ARG]),
        ))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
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

            let mut store = Store::open(&data_dir)
                .map_err(|e| std::io::Error::other(format!("open store: {e}")))?;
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
            let bin = resolve_core_for(&data_dir, Some(engine_key))
                .or_else(|| resolve_core_binary(&data_dir));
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
            if !adopted {
                core.trim_startup_log();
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
                if let Some((port, secret)) = core.controller() {
                    match (crate::engine::api::Controller { port, secret }).tun_enabled() {
                        Ok(Some(enabled)) if store.data().engine.tun_enable != enabled => {
                            store.data_mut().engine.tun_enable = enabled;
                            store.save()?;
                        }
                        Err(_) => eprintln!(
                            "could not reconcile adopted TUN state; keeping saved preference"
                        ),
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
                    .and_then(|(port, secret)| {
                        crate::engine::api::Controller { port, secret }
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
            let mut has_deeplink = startup_args.iter().skip(1).any(|arg| {
                url::Url::parse(arg).is_ok_and(|url| url.scheme() == "crossbow")
            });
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
            let passed_autostart = startup_args
                .iter()
                .skip(1)
                .any(|arg| arg == AUTOSTART_ARG);
            if passed_autostart {
                if !autostart_arg_migrated(&data_dir) {
                    mark_autostart_arg_migrated(&data_dir);
                }
            } else if startup_ui.silent_start && !autostart_arg_migrated(&data_dir) {
                let handle = app.handle().clone();
                let marker_dir = data_dir.clone();
                std::thread::spawn(move || {
                    let state = handle.state::<AppState>();
                    let _autostart = state
                        .autostart_op
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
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
                let menu =
                    crate::tray::menu::build(app.handle(), &tray_menu_entries(app.handle()))?;
                let builder = TrayIconBuilder::new()
                    .icon(tauri::include_image!("icons/32x32.png"))
                    .menu(&menu)
                    .tooltip("Crossbow");
                // #793：Windows 右键弹菜单、左键双击打开主窗口；Linux 保持
                // 左键单击菜单（桌面环境习惯）。
                #[cfg(target_os = "windows")]
                let builder = builder.show_menu_on_left_click(false).on_tray_icon_event(
                    |tray, event| {
                        if tray_double_click_opens_main(&event) {
                            show_main_window(tray.app_handle());
                        }
                    },
                );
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
        })
        .on_window_event(|window, event| {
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
            #[cfg(windows)]
            if let tauri::WindowEvent::ThemeChanged(theme) = event {
                let follows_system =
                    window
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
        })
        .invoke_handler(tauri::generate_handler![
            platform_capabilities,
            commands::rule_sets::rule_sets_get,
            commands::rule_sets::rule_set_save,
            commands::rule_sets::rule_set_update,
            commands::rule_sets::rule_set_change,
            commands::rules::user_rules_get,
            commands::rules::user_rules_set,
            commands::custom_groups::custom_groups_get,
            commands::custom_groups::preview_custom_group,
            commands::custom_groups::custom_groups_set,
            commands::rules::process_rules_get,
            commands::rules::process_rule_set,
            commands::rules::process_rule_remove,
            notifications::notification_publish,
            notifications::notification_snapshot,
            notifications::notification_dismiss,
            notifications::notification_pause,
            notifications::notification_mark_read,
            notifications::notification_resolve,
            notifications::notification_clear_completed,
            notifications::notification_restore_completed,
            notifications::notification_action,
            notifications::notification_ack_navigation,
            notifications::notification_resize,
            list_profiles,
            active_profile_id,
            import_profile_url,
            import_profile_content,
            inspect_profile_import,
            import_profile_file,
            update_profile,
            set_profile_interval,
            rename_profile,
            open_feedback_page,
            create_override,
            update_override,
            remove_override,
            toggle_override_binding,
            validate_overrides,
            apply_overrides,
            set_override_enabled,
            list_overrides,
            set_active_profile,
            remove_profile,
            core_start,
            core_restart,
            core_stop,
            core_status,
            sysproxy_status,
            sysproxy_fault_evidence,
            sysproxy_toggle,
            set_proxy_bypass,
            diagnosis_enable_sysproxy,
            diagnosis_disable_sysproxy,
            diagnose_dns,
            core_mode,
            set_core_mode,
            subscribe_traffic,
            unsubscribe_traffic,
            traffic_history,
            traffic_stats,
            commands::monitor::traffic_stats_control,
            commands::monitor::traffic_stats_set_paused,
            commands::monitor::traffic_stats_clear,
            get_dns_settings,
            set_dns_settings,
            subscribe_connections,
            unsubscribe_connections,
            subscribe_logs,
            clear_logs,
            unsubscribe_logs,
            get_ui_settings,
            get_engine_config,
            lan_addresses,
            set_theme,
            logs_settings,
            set_logs_save,
            set_logs_retention,
            open_logs_dir,
            update_state_get,
            coexist_detect,
            update_check_now,
            update_start_download,
            update_install,
            set_update_auto_check,
            update_settings_get,
            set_update_auto_download,
            set_lang,
            set_lightweight_close,
            set_auto_start_core,
            set_auto_enable_sysproxy,
            set_silent_start,
            set_deep_link_import_confirm,
            get_activity_reporting,
            set_activity_reporting,
            set_mixed_port,
            set_allow_lan,
            autostart_status,
            autostart_set,
            core_binary_info_for,
            core_install,
            set_engine,
            engine_preflight,
            set_tun,
            tun_status,
            set_linux_wireguard_coexist,
            diag_log,
            run_diagnosis,
            open_diagnosis_guide,
            workflow::profile_statuses,
            workflow::config_snapshots,
            workflow::restore_config_snapshot,
            workflow::export_config_package,
            workflow::preview_config_package,
            workflow::cancel_config_package,
            workflow::import_config_package,
            workflow::redact_log_lines,
            workflow::export_log_lines,
            test_site,
            current_outbound,
            close_connection,
            proxies_snapshot,
            select_proxy,
            reset_proxy_selection,
            test_node_delay_structured,
            begin_node_delay_test,
            end_node_delay_test,
            proxies_test_snapshot,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            // 启动失败必须可见（setup 报错最终走到这里）：Windows 上静默退出＝
            // 闪现即退，无从排查。弹窗给出原因。
            show_fatal(&e.to_string());
            panic!("error while building tauri application: {e}");
        })
        .run(|app, event| {
            match event {
                tauri::RunEvent::Ready => {
                    #[cfg(target_os = "macos")]
                    if let Err(error) = crate::tray::icon::install() {
                        // Cosmetic fallback: keep the system icon, never fail startup.
                        eprintln!("[crossbow] {error}");
                    }
                }
                // 轻量待机：最后一个窗口销毁会触发 ExitRequested，
                // handoff 时阻止退出（进程保留、托盘常驻、内核照跑）。
                // swap 一次性消费：只拦截「轻量关窗」这一次请求，用完即复位，
                // 否则粘性标志会连后续 cmd-Q / quit 事件一起拦死，进程永远杀不掉。
                tauri::RunEvent::ExitRequested { code, api, .. } => {
                    if let Some(state) = app.try_state::<AppState>() {
                        if code.is_none()
                            && state
                                .handoff
                                .swap(false, std::sync::atomic::Ordering::SeqCst)
                        {
                            api.prevent_exit();
                        } else if !state.exit.ready() {
                            api.prevent_exit();
                            request_process_exit(app, code);
                        }
                    }
                }
                // macOS：Spotlight/访达/Dock 对已运行应用再次「打开」不会产生
                // 第二个进程，LaunchServices 只激活现有实例并投递 reopen 事件
                // （single-instance 插件拦截的是真第二进程，macOS 上沾不上边）。
                // 轻量待机中主窗口已销毁，必须在这里重建/呈现，否则 Dock 图标
                // 弹一下就没了下文（与托盘「打开主界面」同一条路径）。
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => {
                    show_main_window(app);
                }
                // 所有可失败的网络恢复都已在 ExitRequested 前置阶段完成。
                tauri::RunEvent::Exit => {
                    #[cfg(target_os = "linux")]
                    notifications::shutdown(app);
                    if let Some(state) = app.try_state::<AppState>() {
                        // Tauri can launch the replacement process immediately
                        // after this callback returns, before this process exits.
                        state
                            .instance_lock
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .take();
                    }
                }
                _ => {}
            }
        });
}

/// 集成测试入口（`tests/macos_tray_menu.rs`，`harness = false`）：进程 main
/// 天然在 macOS 主线程上，因此能真实执行 AppKit 菜单布局断言。
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn verify_macos_tray_menu() -> Result<String, String> {
    crate::tray::speed::verify_root_inline_check_menu_layout()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn startup_ui(
        silent_start: bool,
        auto_start_core: bool,
        auto_enable_sysproxy: bool,
    ) -> UiSettings {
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
}
