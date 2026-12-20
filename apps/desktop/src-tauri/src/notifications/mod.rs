//! Session-owned notification queue. Webviews only render it; destroying the
//! main window must not lose errors or restart notification lifetimes.

#[cfg(target_os = "linux")]
use std::sync::OnceLock;
use std::sync::{
    atomic::{AtomicBool, AtomicU64},
    Mutex,
};
use tauri::{AppHandle, Manager};

mod commands;
#[cfg(target_os = "linux")]
#[path = "notifications_linux.rs"]
mod linux;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native_desktop;
mod overlay;
mod queue;

pub use commands::*;
#[cfg(test)]
use commands::{navigation_page, navigation_target};
#[cfg(all(test, any(target_os = "macos", windows)))]
use commands::{proxy_restore_after_tun, tun_restore_pending_notice};
pub(crate) use overlay::close_overlay;
#[cfg(all(test, target_os = "linux"))]
use overlay::native_reminder;
#[cfg(target_os = "linux")]
pub use overlay::shutdown;
pub use overlay::{install, window_destroyed};
use queue::{now_ms, Queue};
pub use queue::{redact, Action, Kind, Notice, Snapshot};
#[cfg(test)]
use queue::{MAX_HISTORY, MAX_PENDING, RESTART_HINT_CODE};

const EVENT: &str = "app://notifications";
const OVERLAY: &str = "notifications";

/// A fully exited GUI has no in-memory queue or AppHandle. Keep one structured
/// result for the next launch and deliver the immediate system notification
/// through the same notification service boundary.
#[cfg(target_os = "macos")]
pub(crate) fn publish_detached(data_dir: &std::path::Path, mut notice: Notice) {
    notice.title = redact(&notice.title);
    notice.description = redact(&notice.description);
    notice.details = redact(&notice.details);
    if let Ok(bytes) = serde_json::to_vec(&notice) {
        let _ = crate::platform::fs_perms::write_private(
            &data_dir.join("kernel-guard-result.json"),
            &bytes,
        );
    }
    let _ = notify_rust::Notification::new()
        .summary(&notice.title)
        .body(&notice.description)
        .show();
}

#[cfg(target_os = "macos")]
pub(crate) fn resume_detached(app: &AppHandle, data_dir: &std::path::Path) {
    let path = data_dir.join("kernel-guard-result.json");
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(notice) = serde_json::from_slice::<Notice>(&bytes) {
            publish(app, notice);
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Default)]
pub struct Notifications {
    queue: Mutex<Queue>,
    #[cfg(target_os = "linux")]
    native: OnceLock<linux::Notifier>,
    dispatching: AtomicBool,
    creating_overlay: AtomicBool,
    overlay_retry_after: AtomicU64,
}

pub fn publish(app: &AppHandle, notice: Notice) {
    if let Some(service) = app.try_state::<Notifications>() {
        service
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(notice);
    }
}
/// Quiet recovery updates the original record without creating another toast.
pub fn resolve(app: &AppHandle, source: &str) {
    if let Some(service) = app.try_state::<Notifications>() {
        service
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resolve(source);
    }
}
pub fn result(app: &AppHandle, source: &str, code: &str, result: Result<(), String>) {
    let mut notice = Notice::new(
        if result.is_ok() {
            Kind::Success
        } else {
            Kind::Error
        },
        code,
        source,
    );
    if let Err(error) = result {
        notice.details = error;
        notice.actions = vec![Action::Diagnostics];
    }
    publish(app, notice);
}
pub fn result_with_action(
    app: &AppHandle,
    source: &str,
    code: &str,
    result: Result<(), String>,
    action: Action,
) {
    let mut notice = Notice::new(
        if result.is_ok() {
            Kind::Success
        } else {
            Kind::Error
        },
        code,
        source,
    );
    if let Err(error) = result {
        notice.details = error;
        notice.actions = vec![action, Action::Diagnostics];
    }
    publish(app, notice);
}

pub fn resolve_core_failure(app: &AppHandle) {
    let Some(service) = app.try_state::<Notifications>() else {
        return;
    };
    let unresolved = service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .iter()
        .any(|n| n.operation_id == "core-failure" && n.is_pending());
    if unresolved {
        publish(
            app,
            Notice::new(Kind::Success, "core.recovered", "core-failure"),
        );
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
