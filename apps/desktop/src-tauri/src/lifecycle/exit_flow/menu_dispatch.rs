// 托盘菜单事件分发与托盘动作错误提示（拆分自 lifecycle/exit_flow.rs）。
use crate::*;
use tauri::{AppHandle, Manager};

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
