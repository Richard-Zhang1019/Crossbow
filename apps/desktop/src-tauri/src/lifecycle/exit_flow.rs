// 退出/菜单/启动期自检（#423 Stage B 从 lib.rs 提取）。
use crate::*;
use tauri::{AppHandle, Manager};

/// 会话结束（关机/注销）兜底：给主窗口挂 WM_ENDSESSION 子类。轻量待机
/// 会销毁主窗，重建后必须重新挂接，否则关机时系统代理不会还原。
#[cfg(target_os = "windows")]
pub(crate) fn install_windows_session_end(app: &AppHandle, win: &tauri::WebviewWindow) {
    if let Ok(hwnd) = win.hwnd() {
        // tauri 的 hwnd() 返回 windows crate 的 HWND 结构体；windows-sys
        // 侧接口需要裸指针。
        crate::lifecycle::windows_session_end::install(app, hwnd.0);
    }
}

pub(crate) fn show_main_window(app: &AppHandle) {
    show_main_window_with_page(app, None);
}

pub(crate) fn show_main_window_settings(app: &AppHandle) {
    show_main_window_with_page(app, Some("settings"));
}

fn show_main_window_with_page(app: &AppHandle, initial_page: Option<&'static str>) {
    // Tauri queues this task even when called on the main thread. Callers that
    // need the recreated webview to receive navigation pass it through here.
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if let Err(error) = present_main_window(&handle, initial_page) {
            eprintln!("failed to present main window: {error}");
        }
    }) {
        eprintln!("failed to schedule main window presentation: {error}");
    }
}

fn present_main_window(app: &AppHandle, initial_page: Option<&'static str>) -> Result<(), String> {
    // Restore the regular app before rebuilding a window from Accessory mode.
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Regular)
        .map_err(|error| error.to_string())?;
    let (win, created) = match app.get_webview_window("main") {
        Some(win) => (win, false),
        None => {
            // 轻量待机中窗口已销毁：重建
            let url = initial_page
                .map(|page| format!("index.html?goto={page}"))
                .unwrap_or_else(|| "index.html".to_string());
            let builder =
                tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App(url.into()))
                    .title("Crossbow")
                    .inner_size(1120.0, 720.0)
                    .min_inner_size(880.0, 560.0)
                    .visible(false)
                    .center();
            // macOS：Overlay 去掉原生标题栏，内容延伸到窗口顶，避免深色 UI 下
            // 出现灰白边（NSWindow.setBackgroundColor 会毁标题栏外观，勿用）；
            // Windows 走系统默认标题栏
            #[cfg(target_os = "macos")]
            let builder = builder.title_bar_style(tauri::TitleBarStyle::Overlay);
            #[cfg(target_os = "macos")]
            let builder = builder.hidden_title(true);
            let win = builder.build().map_err(|error| error.to_string())?;
            // 重建窗口同样应用深色标题栏
            let theme = app
                .try_state::<AppState>()
                .map(|state| {
                    state
                        .store
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .data()
                        .ui
                        .theme
                        .clone()
                })
                .unwrap_or_else(|| "system".to_string());
            apply_window_appearance(&win, &theme);
            #[cfg(target_os = "windows")]
            install_windows_session_end(app, &win);
            (win, true)
        }
    };
    crate::platform::window_focus::present(&win).map_err(|error| error.to_string())?;
    // 主窗口回来了：轻量关窗留下的交接到此为止。内核仍是本进程的子进程
    // （adopted/own），重新归我们管理——崩溃自愈、优雅重启和 TUN 自检恢复；
    // 这几项在整个内核生命周期内都不该因为关过一次窗口而失效。
    if let Some(state) = app.try_state::<AppState>() {
        state
            .handoff
            .store(false, std::sync::atomic::Ordering::SeqCst);
        state.core().resume_ownership();
    }
    if !created {
        if let Some(page) = initial_page {
            app.emit("ui://goto", page)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// 可取消的退出准备；只从工作线程调用，恢复成功前保留内核和会话资源。
pub(crate) fn cleanup_before_process_exit(
    app: &AppHandle,
    preserve_handoff: bool,
) -> Result<(), String> {
    let Some(state) = app.try_state::<AppState>() else {
        return Ok(());
    };
    if state.exit.ready() {
        return Ok(());
    }
    state.exit.begin();
    let _operation = state
        .core_op
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if state.exit.ready() {
        return Ok(());
    }
    let handed_off = preserve_handoff
        && (state.handoff.load(std::sync::atomic::Ordering::SeqCst)
            || state
                .update_handoff
                .load(std::sync::atomic::Ordering::SeqCst));
    let tun_enabled = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let result = state.exit.finish(
        handed_off,
        || state.sysproxy.prepare_exit(tun_enabled),
        || {
            // 用户主动退出允许完成关闭 root 内核所需的授权，拒绝则取消退出。
            if !state.core().stop_for_exit() {
                return Err(crate::tr_msg(
                    "内核未能停止，已取消退出，请重试",
                    "Core could not be stopped; exit canceled, please retry",
                )
                .into());
            }
            Ok(())
        },
        || {
            state.ws.unsubscribe_all();
            let _ = std::fs::remove_file(state.data_dir.join("app.pid"));
        },
    );
    if result.is_err() {
        state.sysproxy.cancel_shutdown();
    }
    result
}

/// 安装器尚未启动就先恢复网络，因为 Windows updater 的退出回调不能取消退出。
#[cfg(windows)]
pub(crate) fn prepare_windows_update_exit(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if !state.exit.begin() {
        return Err(crate::tr_msg(
            "应用已经在准备退出",
            "Application is already preparing to exit",
        )
        .into());
    }
    let _operation = state
        .core_op
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let tun_enabled = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let result = state.sysproxy.prepare_exit(tun_enabled);
    if result.is_err() {
        state.exit.cancel();
    }
    result
}

/// 安装器启动失败时保留运行中的内核，恢复操作与退出重试入口。
#[cfg(windows)]
pub(crate) fn cancel_windows_update_exit(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.sysproxy.cancel_shutdown();
    state.exit.cancel();
}

/// 更新接力保留内核；没有可接力的内核时必须在不可取消的 restart 前恢复网络。
pub(crate) fn prepare_update_restart(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if !state.exit.begin() {
        return Err(crate::tr_msg(
            "应用已经在准备退出",
            "Application is already preparing to exit",
        )
        .into());
    }
    let handed_off = {
        let _operation = state
            .core_op
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.core().prepare_handoff()
    };
    let handed_off = match handed_off {
        Ok(value) => value.is_some(),
        Err(error) => {
            state.exit.cancel();
            return Err(error);
        }
    };
    state
        .update_handoff
        .store(handed_off, std::sync::atomic::Ordering::SeqCst);
    let result = cleanup_before_process_exit(app, true);
    if result.is_err() {
        // 更新重启取消后应用继续运行：交接没有成立，收回内核归属。
        state.exit.cancel();
        state.core().resume_ownership();
    }
    result
}

/// 第一阶段阻止退出，后台完成恢复；失败时回到可重试状态并展示统一通知。
///
/// 返回准备线程，供原生退出请求的看门狗判断准备是否还在进行。`None` 表示没有
/// 发起：应用状态不可用，或者已经有一轮退出准备在进行。
pub(crate) fn request_process_exit(
    app: &AppHandle,
    code: Option<i32>,
) -> Option<std::thread::JoinHandle<()>> {
    let state = app.try_state::<AppState>()?;
    if !state.exit.begin() {
        return None;
    }
    let handle = app.clone();
    Some(std::thread::spawn(move || {
        let result = cleanup_before_process_exit(&handle, false);
        let callback_handle = handle.clone();
        if let Err(error) = handle.run_on_main_thread(move || {
            finish_process_exit(&callback_handle, code, result);
        }) {
            eprintln!("交付退出准备结果失败：{error}");
        }
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LightweightExitPrep {
    HandedOff,
    NoCore,
    AlreadyExiting,
    Failed(String),
}

fn prepare_lightweight_exit_with(
    exit: &crate::lifecycle::shutdown::ExitState,
    handoff: &std::sync::atomic::AtomicBool,
    prepare_handoff: impl FnOnce() -> Result<Option<u32>, String>,
    cleanup: impl FnOnce() -> Result<(), String>,
    resume_ownership: impl FnOnce(),
) -> LightweightExitPrep {
    if !exit.begin() {
        // 已有退出或轻量退出在进行中：保持现有 handoff 与内核归属，避免
        // 错误分支弹窗把正在交接的内核抢回并销毁。
        return LightweightExitPrep::AlreadyExiting;
    }
    match prepare_handoff() {
        Ok(Some(_)) => {}
        Ok(None) => {
            // 内核未运行：没有可保留的东西，回退普通退出语义
            exit.cancel();
            return LightweightExitPrep::NoCore;
        }
        Err(error) => {
            exit.cancel();
            return LightweightExitPrep::Failed(error);
        }
    }
    // handoff 置位供 cleanup 判定交接（app.exit(0) 的 code=Some 分支
    // 不会消费它，不与轻量关窗的一次性拦截冲突）。
    handoff.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Err(error) = cleanup() {
        // 交接没有成立：先撤销 handoff 与内核归属，再重新开放 exit 状态，
        // 避免并发触发在 cancel() 后仍读到残留的 handoff == true。
        handoff.store(false, std::sync::atomic::Ordering::SeqCst);
        resume_ownership();
        exit.cancel();
        return LightweightExitPrep::Failed(error);
    }
    LightweightExitPrep::HandedOff
}

/// #572 轻量退出交接准备：内核 detach（描述符留档，进程继续跑）、跳过
/// sysproxy 还原与内核停止——与更新接力同一条 handoff 链路，但交接后
/// 由本进程直接退出，无安装器接力。
fn prepare_lightweight_exit(app: &AppHandle) -> LightweightExitPrep {
    let state = app.state::<AppState>();
    prepare_lightweight_exit_with(
        &state.exit,
        &state.handoff,
        || {
            let _operation = state
                .core_op
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.core().prepare_handoff()
        },
        || cleanup_before_process_exit(app, true),
        || state.core().resume_ownership(),
    )
}

/// #572 轻量退出入口：进程完全退出，内核与代理保持运行，下次启动
/// adopt_external 收养（PID 不变、连接不断）。内核未运行时回退普通退出；
/// 交接准备遇到瞬时错误时中止退出并保留运行中的内核与代理。
pub(crate) fn lightweight_process_exit(app: &AppHandle) {
    match prepare_lightweight_exit(app) {
        LightweightExitPrep::HandedOff => {}
        LightweightExitPrep::NoCore => {
            // 没有可交接的内核：回退普通退出（失败已 cancel，可重试）。
            request_process_exit(app, None);
            return;
        }
        LightweightExitPrep::AlreadyExiting => return,
        LightweightExitPrep::Failed(error) => {
            // 瞬时错误（如系统调用失败）：不退出、不销毁内核/代理，复用
            // 既有退出阻塞通知与诊断入口，避免引入私有 toast 或新文案 key。
            if let Some(state) = app.try_state::<AppState>() {
                let _ = app.emit("sysproxy://status", state.sysproxy.status());
            }
            refresh_tray(app);
            show_main_window(app);
            let mut notice = notifications::Notice::new(
                notifications::Kind::Error,
                "app.exitBlocked",
                "app-exit",
            );
            notice.details = error;
            notice.actions = vec![notifications::Action::Diagnostics];
            notifications::publish(app, notice);
            return;
        }
    }
    // #601：注册内核守护（macOS LaunchAgent，轻量期探活——内核死亡时
    // 仅恢复系统代理；失败只留日志不阻塞退出）
    #[cfg(target_os = "macos")]
    if let Some(state) = app.try_state::<AppState>() {
        crate::lifecycle::kernel_guard::register_and_start(&state.data_dir);
    }
    notify_lightweight_exit(app);
    // 交给独立线程延后退出：给系统通知一点投递时间，也不阻塞菜单线程
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        handle.exit(0);
    });
}

/// 轻量退出后托盘图标随进程消失，系统通知明确告知内核与代理仍在运行
///（避免「应用崩了」误读）。Linux 走桌面通知服务，首发 macOS，差异记录。
#[cfg(any(target_os = "macos", windows))]
fn notify_lightweight_exit(app: &AppHandle) {
    let english = app
        .try_state::<AppState>()
        .map(|state| {
            state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data()
                .ui
                .lang
                == "en"
        })
        .unwrap_or(false);
    let mut notification = notify_rust::Notification::new();
    if english {
        notification
            .summary("Crossbow quit (proxy still running)")
            .body("Core and proxy keep running. Reopen Crossbow to manage again.");
    } else {
        notification
            .summary("Crossbow 已退出（保留代理运行）")
            .body("内核与代理仍在运行，重新打开应用即可恢复管理。");
    }
    let _ = notification.show();
}

#[cfg(not(any(target_os = "macos", windows)))]
fn notify_lightweight_exit(app: &AppHandle) {
    let _ = app;
}

/// 主线程交付结果后才重新开放退出，避免旧失败结果取消新一轮原生请求。
pub(crate) fn finish_process_exit(
    handle: &AppHandle,
    code: Option<i32>,
    result: Result<(), String>,
) {
    match result {
        Ok(()) => {
            #[cfg(target_os = "macos")]
            if crate::lifecycle::macos_shutdown::complete(true) {
                return;
            }
            handle.exit(code.unwrap_or(0));
        }
        Err(error) => {
            let state = handle.state::<AppState>();
            let _ = handle.emit("sysproxy://status", state.sysproxy.status());
            refresh_tray(handle);
            show_main_window(handle);
            let mut notice = notifications::Notice::new(
                notifications::Kind::Error,
                "app.exitBlocked",
                "app-exit",
            );
            notice.details = error;
            notice.actions = vec![notifications::Action::Diagnostics];
            notifications::publish(handle, notice);
            #[cfg(target_os = "macos")]
            crate::lifecycle::macos_shutdown::complete(false);
            state.exit.cancel();
        }
    }
}

/// 系统代理总开关（托盘与首页共用）。
pub(crate) fn toggle_sysproxy(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    state.core().log_decision(&format!(
        "toggle_sysproxy: enabled={} status={:?}",
        state.sysproxy.status().enabled,
        state.core().status()
    ));
    toggle_sysproxy_state(&state)?;
    let _ = app.emit("sysproxy://status", state.sysproxy.status());
    refresh_tray(app);
    Ok(())
}

/// 轻量模式关窗：内核交接留核（GUI 进程保留，托盘常驻可唤醒）。
/// 主窗口销毁以释放 webview 内存；ws 订阅随窗口销毁一并退订。
pub(crate) fn lightweight_quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.exit.ensure_open().is_err() {
        return;
    }
    let Some(_pid) = state.core().detach() else {
        // 内核未运行：没有可交接的东西，等价于普通关窗（隐藏到托盘）
        show_no_more(app);
        return;
    };
    // A retained notification window means this is no longer the last
    // window. Do not leave the one-shot exit guard armed for the next Cmd-Q.
    state.handoff.store(
        app.get_webview_window("notifications").is_none(),
        std::sync::atomic::Ordering::SeqCst,
    );
    // Page subscriptions belong to the destroyed WebView. Keep the independent
    // traffic history and log writer running while the core stays in the tray.
    for channel in ["traffic", "connections", "logs"] {
        state.ws.unsubscribe(channel);
    }
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.destroy(); // 直接销毁，绕过 CloseRequested 防递归
    }
    // Dock 图标隐藏（仅剩顶部状态栏托盘）；cmd+tab 切换能力保留
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}

pub(crate) fn show_no_more(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
}

pub(crate) fn show_tray_toggle_error(app: &AppHandle, source: &str, code: &str, error: String) {
    notifications::result(app, source, code, Err(error));
}

pub(crate) fn handle_menu(app: &AppHandle, id: &str) {
    let result = match id {
        "toggle-proxy" => {
            let handle = app.clone();
            std::thread::spawn(move || {
                notifications::publish(
                    &handle,
                    notifications::Notice::new(
                        notifications::Kind::Progress,
                        "tray.proxy",
                        "tray-proxy",
                    ),
                );
                let result = toggle_sysproxy(&handle);
                if let Err(error) = &result {
                    eprintln!("tray system proxy toggle failed: {error}");
                }
                publish_proxy_toggle_result(&handle, "tray-proxy", result);
            });
            Ok(())
        }
        "toggle-tun" => {
            if crate::platform::capabilities().tun {
                let handle = app.clone();
                std::thread::spawn(move || {
                    let state = handle.state::<AppState>();
                    let enabled = crate::commands::takeover::effective_tun_enabled(&state);
                    if let Err(error) = crate::commands::takeover::set_tun_with_source(
                        &handle, &state, !enabled, "tray-tun",
                    ) {
                        eprintln!("tray TUN toggle failed: {error}");
                    }
                });
            }
            Ok(())
        }
        "mode-direct" | "mode-rule" | "mode-global" => {
            let Some(mode) = id.strip_prefix("mode-").map(str::to_string) else {
                return;
            };
            let handle = app.clone();
            std::thread::spawn(move || {
                notifications::publish(
                    &handle,
                    notifications::Notice::new(
                        notifications::Kind::Progress,
                        "core.mode",
                        "tray-mode",
                    ),
                );
                // 已经在独立线程上：直接调用阻塞实现，不再经过命令包装。
                let state = handle.state::<AppState>();
                let result = set_core_mode_blocking(&handle, &state, mode);
                notifications::result(&handle, "tray-mode", "core.mode", result);
            });
            Ok(())
        }
        "tray-copy-terminal" => {
            let handle = app.clone();
            std::thread::spawn(move || {
                let port = handle
                    .state::<AppState>()
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .engine
                    .mixed_port;
                let command = crate::tray::wiring::terminal_proxy_command(port);
                let result = crate::tray::wiring::copy_text_to_clipboard(&command);
                notifications::result(
                    &handle,
                    "tray-terminal-proxy",
                    "tray.copyTerminalProxy",
                    result,
                );
            });
            Ok(())
        }
        "open" => {
            show_main_window(app);
            Ok(())
        }
        "quit" => {
            if let Some(state) = app.try_state::<AppState>() {
                state
                    .handoff
                    .store(false, std::sync::atomic::Ordering::SeqCst);
            }
            app.exit(0);
            Ok(())
        }
        "quit-light" => {
            // 交接要等内核操作锁并调用 launchctl，不能占着菜单所在的主线程。
            let handle = app.clone();
            std::thread::spawn(move || lightweight_process_exit(&handle));
            Ok(())
        }
        "lightweight-quit" => {
            lightweight_quit(app);
            Ok(())
        }
        "tray-update" => {
            show_main_window_settings(app);
            Ok(())
        }
        "tray-delay-test" => {
            #[cfg(target_os = "macos")]
            run_tray_delay_test(app);
            Ok(())
        }
        other => {
            if let Some(name) = other.strip_prefix("node-") {
                let group = app
                    .state::<AppState>()
                    .node_menu
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .group()
                    .to_string();
                let h = app.clone();
                let name = name.to_string();
                std::thread::spawn(move || {
                    let result = select_proxy_inner(&h.state::<AppState>(), &group, &name);
                    if let Err(error) = result {
                        show_tray_toggle_error(&h, "tray-node", "tray.node", error);
                    } else {
                        // 节点子菜单仅 macOS 构建；选择成功后就地刷新打开中的菜单。
                        #[cfg(target_os = "macos")]
                        refresh_tray_nodes(&h, true);
                    }
                });
                Ok(())
            } else if let Some(pid) = other.strip_prefix("profile-") {
                let handle = app.clone();
                let profile = pid.to_string();
                std::thread::spawn(move || {
                    notifications::publish(
                        &handle,
                        notifications::Notice::new(
                            notifications::Kind::Progress,
                            "tray.profile",
                            "tray-profile",
                        ),
                    );
                    let state = handle.state::<AppState>();
                    let result = set_active_profile_blocking(&handle, &state, profile);
                    notifications::result(&handle, "tray-profile", "tray.profile", result);
                });
                Ok(())
            } else {
                Ok(())
            }
        }
    };
    if let Err(e) = result {
        show_tray_toggle_error(app, "tray-action", "tray.action", e);
    }
}

// ---------- 应用入口 ----------

/// 致命启动错误可见化：弹窗 + stderr（CI/服务场景无 GUI 时仍有日志）。
pub(crate) fn show_fatal(msg: &str) {
    eprintln!("crossbow fatal: {msg}");
    let _ = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(crate::tr_msg(
            "Crossbow 启动失败",
            "Crossbow failed to start",
        ))
        .set_description(msg)
        .show();
}

#[cfg(target_os = "windows")]
mod deelevate_fs {
    use std::ffi::{c_void, OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::UI::Shell::{
        SHGetFolderPathW, CSIDL_COMMON_APPDATA, SHGFP_TYPE_CURRENT,
    };

    const SERVICE_ONLY_DIR_SDDL: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

    pub(super) struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    pub(super) fn programdata_path() -> Result<PathBuf, String> {
        let mut buffer = [0; MAX_PATH as usize];
        let result = unsafe {
            SHGetFolderPathW(
                std::ptr::null_mut(),
                CSIDL_COMMON_APPDATA as i32,
                std::ptr::null_mut(),
                SHGFP_TYPE_CURRENT as u32,
                buffer.as_mut_ptr(),
            )
        };
        if result < 0 {
            return Err(format!("SHGetFolderPathW(ProgramData): {result:#x}"));
        }
        let len = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        if len == 0 {
            return Err("ProgramData path is empty".into());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..len])))
    }

    fn normal_path(path: &Path) -> PathBuf {
        let s = path.as_os_str().to_string_lossy();
        let normal = s
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| s.strip_prefix(r"\\?\").map(str::to_string))
            .unwrap_or_else(|| s.to_string());
        PathBuf::from(normal)
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }

    fn long_path_spelling(path: &Path) -> Result<PathBuf, String> {
        // Match the handle's long spelling without resolving reparse targets.
        let input = wide(normal_path(path).as_os_str());
        let needed = unsafe { GetLongPathNameW(input.as_ptr(), std::ptr::null_mut(), 0) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut buffer = vec![0; needed as usize];
        let len = unsafe { GetLongPathNameW(input.as_ptr(), buffer.as_mut_ptr(), needed) };
        if len == 0 || len >= needed {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..len as usize])))
    }

    fn open_nofollow(
        path: &Path,
        access: u32,
        share: u32,
        disposition: u32,
        flags: u32,
    ) -> Result<Handle, std::io::Error> {
        let target = wide(normal_path(path).as_os_str());
        let h = unsafe {
            CreateFileW(
                target.as_ptr(),
                access,
                share,
                std::ptr::null(),
                disposition,
                flags | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Handle(h))
    }

    fn handle_info(handle: HANDLE, expect_dir: bool) -> Result<BY_HANDLE_FILE_INFORMATION, String> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("reparse point rejected".into());
        }
        let is_dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if is_dir != expect_dir {
            return Err("unexpected file type".into());
        }
        Ok(info)
    }

    fn handle_final_path(handle: HANDLE) -> Result<PathBuf, String> {
        let needed = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let len =
            unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
        if len == 0 || len as usize >= buf.len() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(normal_path(&PathBuf::from(OsString::from_wide(
            &buf[..len as usize],
        ))))
    }

    fn mark_delete(handle: HANDLE) -> Result<(), String> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        if unsafe {
            SetFileInformationByHandle(
                handle,
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(())
    }

    fn no_reparse_ancestors(path: &Path) -> Result<(), String> {
        for part in normal_path(path).ancestors() {
            if std::fs::symlink_metadata(part)
                .map_err(|e| e.to_string())?
                .file_attributes()
                & FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err("reparse point rejected".into());
            }
        }
        Ok(())
    }

    fn well_known_sid(sid_type: WELL_KNOWN_SID_TYPE) -> Result<Vec<u8>, String> {
        let mut size = SECURITY_MAX_SID_SIZE;
        let mut buf = vec![0u8; size as usize];
        if unsafe {
            CreateWellKnownSid(
                sid_type,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        buf.truncate(size as usize);
        Ok(buf)
    }

    fn is_trusted_sid(sid: PSID, sy_sid: &[u8], ba_sid: &[u8]) -> bool {
        !sid.is_null()
            && unsafe {
                EqualSid(sid, sy_sid.as_ptr().cast_mut().cast()) != 0
                    || EqualSid(sid, ba_sid.as_ptr().cast_mut().cast()) != 0
            }
    }

    fn verify_dir_acl(handle: HANDLE) -> Result<(), String> {
        handle_info(handle, true)?;
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let code = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if code != 0 {
            return Err(std::io::Error::from_raw_os_error(code as i32).to_string());
        }
        let _sd_guard = Local(sd);
        if dacl.is_null() {
            return Err("null DACL".into());
        }
        let sy_sid = well_known_sid(WinLocalSystemSid)?;
        let ba_sid = well_known_sid(WinBuiltinAdministratorsSid)?;
        if !is_trusted_sid(owner, &sy_sid, &ba_sid) {
            return Err("untrusted directory owner".into());
        }
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if control & SE_DACL_PROTECTED == 0 {
            return Err("directory DACL is not protected".into());
        }
        let mut acl_info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut acl_info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        for idx in 0..acl_info.AceCount {
            let mut ace_ptr: *mut c_void = std::ptr::null_mut();
            if unsafe { GetAce(dacl, idx, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let header = unsafe { &*ace_ptr.cast::<ACE_HEADER>() };
            if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
                return Err("unexpected ACE type on service-only directory".into());
            }
            let ace = unsafe { &*ace_ptr.cast::<ACCESS_ALLOWED_ACE>() };
            let ace_sid = (&ace.SidStart as *const u32).cast_mut().cast::<c_void>();
            if !is_trusted_sid(ace_sid, &sy_sid, &ba_sid) {
                return Err("service-only directory grants access to an untrusted SID".into());
            }
        }
        Ok(())
    }

    pub(super) fn ensure_trusted_deelevate_dir(base: &Path) -> Result<(Handle, PathBuf), String> {
        no_reparse_ancestors(base)?;
        let expected = long_path_spelling(base)?.join("Crossbow");
        let dir = normal_path(&base.join("Crossbow"));
        let mut descriptor: *mut c_void = std::ptr::null_mut();
        let sddl = wide(OsStr::new(SERVICE_ONLY_DIR_SDDL));
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let sd = Local(descriptor);
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let dir_wide = wide(dir.as_os_str());
        if unsafe { CreateDirectoryW(dir_wide.as_ptr(), &sa) } == 0 {
            let last = unsafe { GetLastError() };
            if last != ERROR_ALREADY_EXISTS {
                return Err(std::io::Error::from_raw_os_error(last as i32).to_string());
            }
        }
        let handle = open_nofollow(
            &dir,
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
        .map_err(|e| e.to_string())?;
        verify_dir_acl(handle.0)?;
        let final_dir = handle_final_path(handle.0)?;
        if !same_path(&final_dir, &expected) {
            return Err("deelevate directory escaped expected path".into());
        }
        Ok((handle, final_dir))
    }

    fn filetime_to_system_time(ft: FILETIME) -> Option<SystemTime> {
        const WINDOWS_TICK_SECS: u64 = 10_000_000;
        const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
        let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        let secs = ticks / WINDOWS_TICK_SECS;
        let nanos = (ticks % WINDOWS_TICK_SECS) * 100;
        let unix_secs = secs.checked_sub(EPOCH_DIFF_SECS)?;
        UNIX_EPOCH.checked_add(Duration::new(unix_secs, nanos as u32))
    }

    pub(super) fn consume_fresh_marker_nofollow(
        dir: &Path,
        max_age: Duration,
    ) -> Result<bool, String> {
        let marker = dir.join("deelevate.marker");
        let handle = match open_nofollow(
            &marker,
            FILE_READ_ATTRIBUTES | DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            0,
        ) {
            Ok(h) => h,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        let info = handle_info(handle.0, false)?;
        let fresh = filetime_to_system_time(info.ftLastWriteTime)
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|elapsed| elapsed < max_age);
        if fresh {
            mark_delete(handle.0)?;
        }
        Ok(fresh)
    }

    pub(super) fn delete_marker_nofollow(path: &Path) {
        if let Ok(handle) = open_nofollow(
            path,
            DELETE | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            0,
        ) {
            if handle_info(handle.0, false).is_ok() {
                let _ = mark_delete(handle.0);
            }
        }
    }

    pub(super) fn write_marker_atomic_nofollow(dir: &Path) -> Result<PathBuf, String> {
        let marker = dir.join("deelevate.marker");
        match open_nofollow(
            &marker,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            0,
        ) {
            Ok(existing) => {
                handle_info(existing.0, false)?;
            }
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {}
            Err(e) => return Err(e.to_string()),
        }
        let tmp_path = dir.join(format!(".deelevate-tmp-{}.tmp", std::process::id()));
        let tmp_handle = open_nofollow(
            &tmp_path,
            GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES,
            0,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
        )
        .map_err(|e| e.to_string())?;
        if let Err(err) = (|| -> Result<(), String> {
            handle_info(tmp_handle.0, false)?;
            let mut written = 0u32;
            let data = b"1";
            if unsafe {
                WriteFile(
                    tmp_handle.0,
                    data.as_ptr(),
                    data.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            } == 0
                || written as usize != data.len()
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            Ok(())
        })() {
            let _ = mark_delete(tmp_handle.0);
            return Err(err);
        }
        drop(tmp_handle);
        let tmp_wide = wide(tmp_path.as_os_str());
        let marker_wide = wide(marker.as_os_str());
        if unsafe {
            MoveFileExW(
                tmp_wide.as_ptr(),
                marker_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING,
            )
        } == 0
        {
            let err = std::io::Error::last_os_error().to_string();
            delete_marker_nofollow(&tmp_path);
            return Err(err);
        }
        Ok(marker)
    }
}

/// Windows：更新安装器以提权 token 重启应用；若 UAC 中选择了另一个
/// 管理员账号，提权实例会读那个账号的 AppData，订阅等数据看似全丢（#252）。
/// GUI 不需要管理员（TUN 由 LocalSystem 服务承载），发现被提权就用
/// explorer.exe 派生交互用户会话的降权实例并退出。
#[cfg(target_os = "windows")]
pub(crate) fn deelevate_if_needed() {
    const SKIP_ENV: &str = "CROSSBOW_DEELEVATED";
    if std::env::var_os(SKIP_ENV).is_some() || !is_elevated() {
        return;
    }
    // explorer.exe 转交启动请求给常驻 shell 时环境变量不会传给目标进程
    // （UAC 关闭的机器上目标仍带完整管理员令牌），单靠 env 防循环会无限
    // 重启（#325）。改用受 SY/BA ACL 保护的 ProgramData 标记 + 时间窗兜底（#984）。
    let (_dir_handle, dir) = match deelevate_fs::programdata_path()
        .and_then(|base| deelevate_fs::ensure_trusted_deelevate_dir(&base))
    {
        Ok(trusted) => trusted,
        Err(err) => {
            eprintln!("deelevate skipped: untrusted ProgramData directory: {err}");
            return;
        }
    };
    let fresh = match deelevate_fs::consume_fresh_marker_nofollow(
        &dir,
        std::time::Duration::from_secs(120),
    ) {
        Ok(fresh) => fresh,
        Err(err) => {
            eprintln!("deelevate skipped: marker check failed: {err}");
            return;
        }
    };
    if fresh {
        // 刚降权过仍被提权（UAC 关闭环境）：不再循环，直接运行。
        eprintln!("elevated again within deelevate window; continuing as-is");
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok(marker) = deelevate_fs::write_marker_atomic_nofollow(&dir) else {
        return; // 标记写不进去就无法防循环，宁可直接提权运行
    };
    let spawned = std::process::Command::new("explorer.exe")
        .arg(&exe)
        .env(SKIP_ENV, "1")
        .spawn()
        .is_ok();
    if spawned {
        eprintln!(
            "elevated process detected; relaunched de-elevated via explorer to keep the interactive user's data dir"
        );
        // 不做清理直接退出：pidfile 里是已死 pid，降权实例的保险检查能放行；
        // 本实例尚未打开 store/内核，无孤儿资源。
        std::process::exit(0);
    }
    // explorer 派生失败（shell 未运行等）→ 回滚标记，继续提权运行，可用性优先。
    deelevate_fs::delete_marker_nofollow(&marker);
    eprintln!("deelevate relaunch failed; continuing elevated");
}

#[cfg(target_os = "windows")]
pub(crate) fn is_elevated() -> bool {
    // windows-sys 0.59 未导出 OpenProcessToken；IsUserAnAdmin（shell32）判定
    // 当前令牌是否处于管理员组——UAC 拆分令牌（未提权）会正确返回 false。
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// panic 落盘（#352）：GUI 进程 stderr 不可见，启动路径的 panic（如
/// 昨日 did_finish_launching SIGABRT ×3）过去完全无消息留痕。在
/// Builder 之前注册——覆盖 setup 阶段的所有 panic；写数据目录
/// panic.log（时间 + 线程 + 消息 + 位置），写失败静默放弃（钩子里
/// 不能再 panic）。
type PanicRecoveryHook = std::sync::Arc<dyn Fn() + Send + Sync + 'static>;
static PANIC_RECOVERY_HOOK: std::sync::Mutex<Option<PanicRecoveryHook>> =
    std::sync::Mutex::new(None);
static PANIC_RECOVERY_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 注册 panic 兜底恢复回调（由 setup 注入 `SysProxyManager::recover_on_panic`）。
pub(crate) fn register_panic_recovery(hook: impl Fn() + Send + Sync + 'static) {
    *PANIC_RECOVERY_HOOK
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(hook));
}

#[cfg(test)]
pub(crate) fn clear_panic_recovery() {
    *PANIC_RECOVERY_HOOK
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// 在 panic hook 中执行已注册的兜底恢复：防重入，并用 `catch_unwind` 隔离，
/// 确保恢复逻辑本身不会触发二次 panic 导致进程直接 abort。
pub(crate) fn run_panic_recovery() {
    if PANIC_RECOVERY_ACTIVE
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return;
    }
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            PANIC_RECOVERY_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let _reset = ResetGuard;
    let hook = match PANIC_RECOVERY_HOOK.try_lock() {
        Ok(guard) => guard.clone(),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().clone(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    if let Some(hook) = hook {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            hook();
        }));
    }
}

pub(crate) fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".into()
        };
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>").to_string();
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let line = format!("[{ms}] thread '{thread_name}' panicked at {location}: {payload}\n");
        // 与 data_dir 同目标但不依赖 AppState：macOS ~/Library/Application
        // Support；Windows %APPDATA%。写失败静默放弃（钩子内不能再 panic）。
        #[cfg(any(target_os = "macos", windows))]
        let dir = data_dir_for_early_hooks();
        #[cfg(not(any(target_os = "macos", windows)))]
        let dir: Option<std::path::PathBuf> = None;
        if let Some(dir) = dir {
            let _ = std::fs::create_dir_all(&dir);
            // panic.log 也可能被反复崩溃写大：追加前按上限轮转，避免无界增长。
            let _ = crate::platform::fs_perms::append_private_log_capped(
                &dir.join("panic.log"),
                line.as_bytes(),
                512 * 1024,
            );
        }
        run_panic_recovery();
        default_hook(info);
    }));
}

/// Run once after taking the desktop instance lock and before starting log writers.
pub(crate) fn tidy_runtime_files(dir: &std::path::Path) {
    use crate::platform::fs_perms::{ensure_private, trim_private_log};
    // 先收紧数据目录本身，再处理其中文件，缩短升级后旧文件的暴露窗口。
    let _ = crossbow_core::secure_write::ensure_private_dir(dir);
    // #706：节点质量历史已随功能移除，清除它的命令与界面一并删除。
    // 清掉旧版本留在数据目录的样本文件，避免成为无入口可清的孤儿数据。
    let _ = std::fs::remove_file(dir.join("node-quality.json"));
    // #665：旧版本按进程 umask 写下的数据文件（activity-reporting.json、
    // runtime/config-notun.yaml、store.json.bak-*、store.json.corrupt-*）
    // 以及核心配置文件/历史日志统一收敛并留痕。
    // 只处理本应用的数据文件扩展名，绝不进入 tun-binaries 等可执行目录、
    // 不跟随符号链接，避免把可执行位收紧成 0600。
    harden_data_files(dir);
    for name in [
        "sysproxy-journal.json",
        "tun-proxy-journal.json",
        "panic.log",
        "runtime/config.yaml",
        "runtime/core-descriptor.json",
        "runtime/core-decision.log",
        "runtime/core-stdio.log",
    ] {
        ensure_private(&dir.join(name));
    }
    let _ = trim_private_log(&dir.join("webview.log"));
    // 运行期轮转只保证单次写入后不再无界增长；启动时再把上一实例遗留的
    // panic / 决策 / 内核守护日志收回同一上限内。
    let _ = trim_private_log(&dir.join("panic.log"));
    let _ = trim_private_log(&dir.join("runtime/core-decision.log"));
    let _ = trim_private_log(&dir.join("logs/kernel-guard.log"));
}

#[cfg(unix)]
fn harden_data_files(dir: &std::path::Path) {
    use crate::platform::fs_perms::tighten_private;
    use std::path::{Path, PathBuf};

    fn is_data_file(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".json")
            || lower.ends_with(".yaml")
            || lower.ends_with(".yml")
            || lower.ends_with(".log")
            || lower.ends_with(".key")
            || lower.ends_with(".json.bak")
            || lower.contains(".json.bak-")
            || lower.ends_with(".yaml.bak")
            || lower.contains(".yaml.bak-")
            || lower.ends_with(".json.corrupt")
            || lower.contains(".json.corrupt-")
    }

    fn scan(base: &Path, changed: &mut Vec<(PathBuf, u32)>) {
        let Ok(entries) = std::fs::read_dir(base) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let path = base.join(&name);
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            if is_data_file(&name.to_string_lossy()) {
                if let Ok(Some(mode)) = tighten_private(&path) {
                    changed.push((path, mode));
                }
            }
        }
    }

    let mut changed = Vec::new();
    scan(dir, &mut changed);
    // 只扫已知数据子目录的直接文件：不进入 tun-binaries 等可执行目录，
    // 也不钻进 update-backups 内的应用包。
    for sub in ["runtime", "snapshots", "logs", "update-backups"] {
        let subdir = dir.join(sub);
        if subdir.is_dir() {
            let _ = crossbow_core::secure_write::ensure_private_dir(&subdir);
        }
        scan(&subdir, &mut changed);
    }
    if changed.is_empty() {
        return;
    }
    changed.sort_by(|a, b| a.0.cmp(&b.0));
    let log_dir = dir.join("runtime");
    let _ = crossbow_core::secure_write::ensure_private_dir(&log_dir);
    for (path, mode) in changed {
        let rel = path.strip_prefix(dir).unwrap_or(&path);
        crate::engine::manager::append_decision(
            &log_dir,
            &format!("permissions: tightened {} {mode:#o} -> 0600", rel.display()),
        );
    }
}

#[cfg(not(unix))]
fn harden_data_files(_dir: &std::path::Path) {}

/// 启动最前部的残留系统代理自愈：上一实例崩溃（如 did_finish_launching
/// panic，早于 setup 内的 recover_stale）会把系统代理留在死端口上，走代理
/// 的应用整机断网。journal 记录了 Crossbow 曾开启代理且该端口现在无监听
/// → 还原系统代理（按快照）。在 Builder 之前执行，任何后续 panic 都不再
/// 影响网络可用性。端口有监听（内核被收养/别的客户端占用同端口）则不动。
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn clear_stale_system_proxy_early() {
    // HOME/APPDATA 缺失（launchd 精简环境、服务化启动）无法定位数据目录：
    // 跳过本次自愈并留痕——Builder 前 panic 会让应用完全无法启动。
    let Some(dir) = data_dir_for_early_hooks() else {
        eprintln!("stale system proxy self-heal skipped: HOME/APPDATA missing or not absolute");
        return;
    };
    let journal = dir.join("sysproxy-journal.json");
    if !journal.is_file() {
        return;
    }
    // Recovery also changes shared state. Skip it if another instance is
    // already starting or owns the desktop session.
    let Ok(_lock) = lock_app_instance(&dir) else {
        return;
    };
    let Ok(raw) = std::fs::read_to_string(&journal) else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let port = value.get("port").and_then(|p| p.as_u64()).unwrap_or(0) as u16;
    if !stale_proxy_should_clear(Some(port), port_has_listener(port)) {
        return;
    }
    eprintln!("stale system proxy: journal port {port} has no listener; restoring settings");
    #[cfg(target_os = "macos")]
    let backend = crate::network::sysproxy::NetworkSetup;
    #[cfg(windows)]
    let backend = crate::network::sysproxy::WinInet;
    let manager = crate::network::sysproxy::SysProxyManager::new(backend, journal);
    if let Err(error) = manager.disable() {
        eprintln!("stale system proxy restore failed: {error}");
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn clear_stale_system_proxy_early() {}

/// 自愈判定（纯函数便于测试）：journal 记录了非零端口且该端口无监听。
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn stale_proxy_should_clear(journal_port: Option<u16>, port_listening: bool) -> bool {
    journal_port.is_some_and(|p| p > 0) && !port_listening
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn port_has_listener(port: u16) -> bool {
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::Duration;
    TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// Resolve early-hook storage only from an absolute environment path.
/// Empty/relative values cannot identify the real journal: resolving against
/// cwd could recover unrelated proxy settings or write panic logs there.
#[cfg(any(target_os = "macos", windows))]
fn data_dir_from_env(value: Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    let root = value
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())?;
    #[cfg(target_os = "macos")]
    {
        Some(root.join("Library/Application Support/com.richard.crossbow"))
    }
    #[cfg(windows)]
    {
        Some(root.join("com.richard.crossbow"))
    }
}

/// 与 panic hook 共用，不依赖 AppState；env 缺失或非绝对路径返回 None，调用方跳过
/// 自愈（#561：原先 .expect 在精简启动环境让应用直接拒绝启动）。
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn data_dir_for_early_hooks() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        data_dir_from_env(std::env::var_os("HOME"))
    }
    #[cfg(windows)]
    {
        data_dir_from_env(std::env::var_os("APPDATA"))
    }
}

#[cfg(test)]
mod tidy_tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn tidy_runtime_files_keeps_log_tail_on_a_utf8_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("webview.log");
        let small = dir.path().join("panic.log");
        let mut bytes = vec![b'x'; 512 * 1024];
        bytes.extend_from_slice("连".as_bytes());
        let tail = vec![b'y'; 256 * 1024 - 2];
        bytes.extend_from_slice(&tail);
        std::fs::write(&log, bytes).unwrap();
        std::fs::write(&small, b"hello").unwrap();

        tidy_runtime_files(dir.path());

        assert_eq!(std::fs::read(&log).unwrap(), tail);
        assert_eq!(std::fs::read(&small).unwrap(), b"hello");
        std::fs::write(&log, b"short log").unwrap();
        tidy_runtime_files(dir.path());
        assert_eq!(std::fs::read(&log).unwrap(), b"short log");
    }

    #[test]
    fn tidy_runtime_files_removes_legacy_node_quality_history() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("node-quality.json");
        let kept = dir.path().join("store.json");
        std::fs::write(&legacy, b"{\"version\":1}").unwrap();
        std::fs::write(&kept, b"{}").unwrap();

        tidy_runtime_files(dir.path());

        assert!(!legacy.exists(), "removed feature data must not linger");
        assert!(kept.exists(), "unrelated files stay untouched");
        // 幂等：文件已不存在时再次启动不报错。
        tidy_runtime_files(dir.path());
    }

    #[test]
    #[cfg(unix)]
    fn tidy_runtime_files_tightens_both_proxy_journals() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["sysproxy-journal.json", "tun-proxy-journal.json"] {
            let journal = dir.path().join(name);
            std::fs::write(&journal, b"{}").unwrap();
            std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        tidy_runtime_files(dir.path());

        for name in ["sysproxy-journal.json", "tun-proxy-journal.json"] {
            let meta = dir.path().join(name).metadata().unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    #[cfg(unix)]
    fn tidy_runtime_files_tightens_data_and_legacy_files_without_touching_binaries() {
        let dir = tempfile::tempdir().unwrap();
        for (rel, mode) in [
            ("activity-reporting.json", 0o644),
            ("runtime/config.yaml", 0o644),
            ("runtime/config-notun.yaml", 0o644),
            ("store.json.bak-155010", 0o444),
            ("store.json.corrupt-1730000000", 0o644),
            ("logs/app.log", 0o644),
        ] {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let binary = dir.path().join("tun-binaries/v1/mihomo");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"bin").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();

        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("outside.json");
        std::fs::write(&outside_file, b"keep").unwrap();
        std::fs::set_permissions(&outside_file, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&outside_file, dir.path().join("logs/link.json")).unwrap();

        tidy_runtime_files(dir.path());

        for rel in [
            "activity-reporting.json",
            "runtime/config.yaml",
            "runtime/config-notun.yaml",
            "store.json.bak-155010",
            "store.json.corrupt-1730000000",
            "logs/app.log",
        ] {
            let meta = dir.path().join(rel).metadata().unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{rel}");
        }
        assert_eq!(
            binary.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
        for sub in ["runtime", "logs"] {
            assert_eq!(
                dir.path()
                    .join(sub)
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700,
                "{sub}"
            );
        }
        assert_eq!(
            outside_file.metadata().unwrap().permissions().mode() & 0o777,
            0o644
        );

        let log = std::fs::read_to_string(dir.path().join("runtime/core-decision.log")).unwrap();
        assert!(
            log.contains("permissions: tightened activity-reporting.json 0o644 -> 0600"),
            "{log}"
        );
        assert!(log.contains("runtime/config.yaml"), "{log}");
        assert!(log.contains("store.json.bak-155010"), "{log}");
        assert!(log.contains("store.json.corrupt-1730000000"), "{log}");
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn data_dir_from_env_missing_value_yields_none_without_panic() {
        // #561：env 缺失必须返回 None（调用方跳过自愈），不得 panic
        assert_eq!(data_dir_from_env(None), None);
        let root = tempfile::tempdir().unwrap();
        let dir = data_dir_from_env(Some(root.path().as_os_str().to_owned()))
            .expect("absolute environment path must map to a data dir");
        #[cfg(target_os = "macos")]
        assert_eq!(
            dir,
            root.path()
                .join("Library/Application Support/com.richard.crossbow")
        );
        #[cfg(windows)]
        assert_eq!(dir, root.path().join("com.richard.crossbow"));
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn data_dir_from_env_rejects_empty_and_relative_paths() {
        for value in ["", ".", "..", "relative-home"] {
            assert_eq!(data_dir_from_env(Some(value.into())), None, "{value:?}");
        }
        #[cfg(windows)]
        for value in [r"C:relative-home", r"\root-relative"] {
            assert_eq!(data_dir_from_env(Some(value.into())), None, "{value:?}");
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn early_proxy_hook_handles_invalid_env_in_child() {
        const CHILD: &str = "CROSSBOW_TEST_EARLY_PROXY_HOOK_CHILD";
        if std::env::var_os(CHILD).is_some() {
            // Do not invoke the system proxy path unless invalid input was
            // rejected. This also makes the test safe on the unfixed code.
            assert_eq!(data_dir_for_early_hooks(), None);
            clear_stale_system_proxy_early();
            install_panic_hook();
            let panic = std::panic::catch_unwind(|| panic!("early-hook path regression probe"));
            assert!(panic.is_err());
            return;
        }
        #[cfg(target_os = "macos")]
        let variable = "HOME";
        #[cfg(windows)]
        let variable = "APPDATA";
        let cwd = tempfile::tempdir().unwrap();
        for value in [None, Some(""), Some("relative-home")] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "lifecycle::exit_flow::tidy_tests::early_proxy_hook_handles_invalid_env_in_child",
                    "--nocapture",
                ])
                .current_dir(cwd.path())
                .env(CHILD, "1")
                .env_remove(variable);
            if let Some(value) = value {
                command.env(variable, value);
            }
            let output = command.output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{variable}={value:?}: {stderr}");
            assert!(
                stderr.contains("stale system proxy self-heal skipped"),
                "{stderr}"
            );
            assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn lightweight_exit_returns_already_exiting_without_touching_handoff() {
        let exit = crate::lifecycle::shutdown::ExitState::default();
        assert!(exit.begin());
        let handoff = std::sync::atomic::AtomicBool::new(true);
        let called = std::cell::Cell::new(false);
        let prep = prepare_lightweight_exit_with(
            &exit,
            &handoff,
            || {
                called.set(true);
                Ok(Some(1))
            },
            || {
                called.set(true);
                Ok(())
            },
            || called.set(true),
        );
        assert_eq!(prep, LightweightExitPrep::AlreadyExiting);
        assert!(!called.get());
        assert!(handoff.load(std::sync::atomic::Ordering::SeqCst));
        assert!(exit.preparing());
    }

    #[test]
    fn lightweight_exit_failure_resets_handoff_and_ownership_before_canceling_exit() {
        let exit = crate::lifecycle::shutdown::ExitState::default();
        let handoff = std::sync::atomic::AtomicBool::new(false);
        let resumed = std::cell::Cell::new(false);
        let prep = prepare_lightweight_exit_with(
            &exit,
            &handoff,
            || Ok(Some(42)),
            || Err("cleanup error".into()),
            || {
                assert!(
                    !handoff.load(std::sync::atomic::Ordering::SeqCst),
                    "handoff must be cleared before exit cancels"
                );
                assert!(
                    exit.preparing(),
                    "exit must stay closed until ownership is resumed"
                );
                resumed.set(true);
            },
        );
        assert_eq!(prep, LightweightExitPrep::Failed("cleanup error".into()));
        assert!(resumed.get());
        assert!(!handoff.load(std::sync::atomic::Ordering::SeqCst));
        assert!(exit.ensure_open().is_ok());
    }

    #[test]
    fn lightweight_exit_without_core_returns_no_core_and_reopens_exit() {
        let exit = crate::lifecycle::shutdown::ExitState::default();
        let handoff = std::sync::atomic::AtomicBool::new(false);
        let called = std::cell::Cell::new(false);
        let prep = prepare_lightweight_exit_with(
            &exit,
            &handoff,
            || Ok(None),
            || {
                called.set(true);
                Ok(())
            },
            || called.set(true),
        );
        assert_eq!(prep, LightweightExitPrep::NoCore);
        assert!(!called.get());
        assert!(!handoff.load(std::sync::atomic::Ordering::SeqCst));
        assert!(exit.ensure_open().is_ok());
    }
}
