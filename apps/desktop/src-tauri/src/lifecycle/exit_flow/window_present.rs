// 主窗口呈现与启动期致命错误对话框（拆分自 lifecycle/exit_flow.rs）。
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
