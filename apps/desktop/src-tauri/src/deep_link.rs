//! `crossbow://` 深链接解析、二次确认与订阅导入入口。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::*;

pub(crate) const DEEP_LINK_CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) static DEEP_LINK_IMPORT_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) struct DeepLinkImportGuard<'a>(&'a AtomicBool);

impl<'a> DeepLinkImportGuard<'a> {
    pub(crate) fn acquire(active: &'a AtomicBool) -> Option<Self> {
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

pub(crate) fn deep_link_import_target(raw: &str) -> Option<url::Url> {
    let link = url::Url::parse(raw).ok()?;
    if link.scheme() != "crossbow" || link.host_str() != Some("import") {
        return None;
    }
    let (_, target) = link.query_pairs().find(|(key, _)| key == "url")?;
    let target = url::Url::parse(&target).ok()?;
    (matches!(target.scheme(), "http" | "https") && target.has_host()).then_some(target)
}

pub(crate) fn deep_link_confirmation_accepted(confirmed: bool, elapsed: Duration) -> bool {
    confirmed && elapsed < DEEP_LINK_CONFIRM_TIMEOUT
}

pub(crate) fn deep_link_requires_confirmation(
    confirm_enabled: bool,
    will_activate_profile: bool,
) -> bool {
    confirm_enabled || will_activate_profile
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeepLinkConfirmation {
    Rejected,
    Skipped,
    Confirmed,
}

pub(crate) fn confirm_deep_link_import(state: &AppState, origin: &str) -> DeepLinkConfirmation {
    let Ok(store) = state.store.lock() else {
        return DeepLinkConfirmation::Rejected;
    };
    let confirm_enabled = store.data().ui.deep_link_import_confirm;
    let will_activate = store.data().active_profile.is_none();
    let zh = store.data().ui.lang == "zh";
    drop(store);
    if !deep_link_requires_confirmation(confirm_enabled, will_activate) {
        return DeepLinkConfirmation::Skipped;
    }

    let (title, hint) = match (zh, !confirm_enabled && will_activate) {
        (true, true) => (
            "Crossbow 导入确认",
            "当前没有激活配置，导入此订阅会将其设为当前配置并可能改变流量走向，因此仍需在 60 秒内确认。",
        ),
        (false, true) => (
            "Crossbow import confirmation",
            "No profile is currently active, so importing this subscription will set it as your active profile and may change how your traffic is routed. Confirm within 60 seconds.",
        ),
        (true, false) => (
            "Crossbow 导入确认",
            "是否从上方来源导入订阅？此操作可能改变流量走向。请在 60 秒内确认。\n可在「设置 → 常规 → 系统」关闭「深链导入确认」。",
        ),
        (false, false) => (
            "Crossbow import confirmation",
            "Import a subscription from the source above? This may change how your traffic is routed. Confirm within 60 seconds.\nYou can turn this off in Settings → General → System → Deep-link import confirmation.",
        ),
    };
    let description = format!("{origin}\n\n{hint}");
    let opened_at = Instant::now();
    let confirmed = show_deep_link_confirmation(title, &description, zh);
    if deep_link_confirmation_accepted(confirmed, opened_at.elapsed()) {
        DeepLinkConfirmation::Confirmed
    } else {
        DeepLinkConfirmation::Rejected
    }
}

#[cfg(not(windows))]
pub(crate) fn show_deep_link_confirmation(title: &str, description: &str, zh: bool) -> bool {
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
pub(crate) fn show_deep_link_confirmation(title: &str, description: &str, _zh: bool) -> bool {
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

pub(crate) fn handle_crossbow_url(app: &AppHandle, raw: &str) {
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
            let allow_auto_activate = match confirm_deep_link_import(&state, &origin) {
                DeepLinkConfirmation::Confirmed => true,
                DeepLinkConfirmation::Skipped => false,
                DeepLinkConfirmation::Rejected => return,
            };
            show_main_window(&app);
            match import_url_blocking_with_auto_activate(
                &state,
                target.as_str(),
                None,
                allow_auto_activate,
            ) {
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
