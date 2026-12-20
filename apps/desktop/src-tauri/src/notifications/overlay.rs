//! 通知浮窗生命周期、位置计算、路由分发与系统通知兜底。

#[cfg(target_os = "linux")]
use super::linux;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::native_desktop;
use super::{now_ms, Notifications, EVENT, OVERLAY};
#[cfg(target_os = "linux")]
use super::{Kind, Notice};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

// Tauri's show() makes the window key on macOS. Order it in front without
// activation so background failures do not steal focus or close a tracked menu.
fn show_overlay(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    if let Ok(pointer) = window.ns_window() {
        // route() is dispatched exclusively on the AppKit event loop.
        unsafe {
            let native = &*pointer.cast::<objc2_app_kit::NSWindow>();
            native.orderFrontRegardless();
        }
    }
    #[cfg(windows)]
    if let Ok(handle) = window.hwnd() {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                handle.0 as _,
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = window.show();
}
fn hide_overlay(window: &WebviewWindow) {
    // Native ShowWindow does not update tao's cached visibility flags; pair it
    // with a native hide rather than relying on an unchanged cached flag.
    #[cfg(windows)]
    if let Ok(handle) = window.hwnd() {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                handle.0 as _,
                windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
            );
        }
    }
    #[cfg(not(windows))]
    let _ = window.hide();
}
/// A window-manager close dismisses the displayed cards, not the app or tasks.
/// The caller prevents native destruction so this can remain the last window.
pub(crate) fn close_overlay(app: &AppHandle) {
    if let Some(service) = app.try_state::<Notifications>() {
        let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.target == OVERLAY {
            queue.dismiss_active();
        }
    }
    if let Some(window) = app.get_webview_window(OVERLAY) {
        hide_overlay(&window);
    }
}
fn position_overlay(app: &AppHandle, window: &WebviewWindow) {
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let width = ((area.size.width as f64 / scale) - 32.0).clamp(240.0, 472.0);
        let _ = window.set_size(tauri::LogicalSize::new(width, 480.0));
        let _ = window.set_position(tauri::PhysicalPosition::new(
            area.position.x + ((area.size.width as f64 - width * scale) / 2.0) as i32,
            area.position.y + (16.0 * scale) as i32,
        ));
    }
}
#[cfg(target_os = "linux")]
pub(super) fn native_reminder(notices: &[Notice], english: bool) -> linux::Reminder {
    let mut ids: Vec<_> = notices
        .iter()
        .map(|n| (n.id.clone(), n.generation))
        .collect();
    // Repeated faults may reorder equal-priority cards without changing the batch.
    ids.sort_unstable();
    linux::Reminder {
        ids,
        english,
        urgent: notices.iter().any(|n| n.kind == Kind::Error),
    }
}
fn is_english_ui(app: &AppHandle) -> bool {
    app.try_state::<crate::AppState>()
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
        .unwrap_or(false)
}
pub(super) fn route(app: &AppHandle, elapsed: u64) {
    let service = app.state::<Notifications>();
    // Wayland compositors may activate ordinary toplevels despite focused(false).
    // Linux uses the desktop notification service without mapping another window.
    let native_background = cfg!(target_os = "linux");
    let main = app.get_webview_window("main");
    let main_visible = main
        .as_ref()
        .map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
        .unwrap_or(false);

    // #528/#747：mac/win 托盘态走系统级通知中心，在队列锁外执行系统通知 I/O。
    // 主窗口可见时不投递系统通知；批次记录在无活跃通知时清空，新失败由
    // generation 变化触发，避免重新最小化时重复弹旧通知。
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let (already_ticked, native_failed) = if main_visible {
        (false, false)
    } else {
        let (ticked, active_for_native) = {
            let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
            let ticked = if queue.target == OVERLAY {
                queue.tick(elapsed);
                true
            } else {
                false
            };
            (ticked, queue.active())
        };
        if active_for_native.is_empty() {
            native_desktop::clear();
            (ticked, false)
        } else {
            let delivered = native_desktop::update(&active_for_native, is_english_ui(app));
            (ticked, !delivered)
        }
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let (already_ticked, native_failed) = (false, false);

    // 先完成 target 切换/解冻和 tick() 到期更新，再生成用于投递与显示判断的快照。
    let step = {
        let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
        let has_notices = !queue.active().is_empty();
        let target = if main_visible && queue.ready.contains("main") {
            "main"
        } else if !native_background
            && has_notices
            && !main_visible
            && native_failed
            && queue.ready.contains(OVERLAY)
        {
            OVERLAY
        } else {
            ""
        };
        queue.advance_route(target, elapsed, already_ticked)
    };

    if !main_visible
        && !native_background
        && native_failed
        && !step.snapshot.active.is_empty()
        && app.get_webview_window(OVERLAY).is_none()
        && now_ms() >= service.overlay_retry_after.load(Ordering::SeqCst)
        && !service.creating_overlay.swap(true, Ordering::SeqCst)
    {
        // WebView2 window creation must be initiated off the event loop.
        // Serialize creation so heartbeat dispatch cannot build duplicates.
        let handle = app.clone();
        std::thread::spawn(move || {
            let app = &handle;
            let built = tauri::WebviewWindowBuilder::new(
                app,
                OVERLAY,
                tauri::WebviewUrl::App("index.html?notifications=1".into()),
            )
            .title("Crossbow Notifications")
            .inner_size(472.0, 480.0)
            .visible(false)
            .focused(false)
            .decorations(false)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .transparent(true)
            .shadow(false)
            .build();
            match built {
                Ok(window) => {
                    let positioned = handle.clone();
                    let _ =
                        handle.run_on_main_thread(move || position_overlay(&positioned, &window));
                }
                Err(error) => {
                    eprintln!("notification overlay: {error}");
                    handle
                        .state::<Notifications>()
                        .overlay_retry_after
                        .store(now_ms() + 5000, Ordering::SeqCst);
                }
            }
            handle
                .state::<Notifications>()
                .creating_overlay
                .store(false, Ordering::SeqCst);
        });
    }

    #[cfg(target_os = "linux")]
    if let Some(native) = service.native.get() {
        let reminder = if !main_visible && !step.snapshot.active.is_empty() {
            Some(native_reminder(&step.snapshot.active, is_english_ui(app)))
        } else {
            None
        };
        native.update(reminder);
    }
    // All window operations run on the event loop without holding the queue.
    if let Some(window) = app.get_webview_window(OVERLAY) {
        let visible = step.target == OVERLAY && !step.snapshot.active.is_empty();
        if visible && !window.is_visible().unwrap_or(false) {
            position_overlay(app, &window);
            show_overlay(&window);
        }
        if !visible && window.is_visible().unwrap_or(false) {
            hide_overlay(&window);
        }
    }
    // Snapshots are revisioned so renderers ignore unchanged heartbeat delivery.
    if !step.needs_delivery {
        return;
    }
    if step.target == "main" {
        let _ = app.emit_to("main", EVENT, &step.snapshot);
    } else if step.target == OVERLAY || step.previous_target == OVERLAY {
        let _ = app.emit_to(OVERLAY, EVENT, &step.snapshot);
    }
}
pub fn install(app: &AppHandle) {
    app.manage(Notifications::default());
    #[cfg(target_os = "linux")]
    {
        let open = app.clone();
        let dismiss = app.clone();
        let native = linux::Notifier::start(
            move || {
                let handle = open.clone();
                let _ = open.run_on_main_thread(move || crate::show_main_window(&handle));
            },
            move |ids| {
                dismiss
                    .state::<Notifications>()
                    .queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .dismiss_batch(ids);
            },
        );
        let _ = app.state::<Notifications>().native.set(native);
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let mut last = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let service = app.state::<Notifications>();
            if service.dispatching.swap(true, Ordering::SeqCst) {
                continue;
            }
            let elapsed = last.elapsed().as_millis().min(1000) as u64;
            last = Instant::now();
            let handle = app.clone();
            if app
                .run_on_main_thread(move || {
                    route(&handle, elapsed);
                    handle
                        .state::<Notifications>()
                        .dispatching
                        .store(false, Ordering::SeqCst);
                })
                .is_err()
            {
                break;
            }
        }
    });
}
#[cfg(target_os = "linux")]
pub fn shutdown(app: &AppHandle) {
    if let Some(service) = app.try_state::<Notifications>() {
        if let Some(native) = service.native.get() {
            native.shutdown();
        }
    }
}
pub fn window_destroyed(app: &AppHandle, label: &str) {
    if let Some(service) = app.try_state::<Notifications>() {
        service
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ready
            .remove(label);
    }
}
