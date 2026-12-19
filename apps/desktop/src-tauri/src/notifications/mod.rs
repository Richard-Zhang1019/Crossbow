//! Session-owned notification queue. Webviews only render it; destroying the
//! main window must not lose errors or restart notification lifetimes.
use regex::Regex;
use std::collections::{HashSet, VecDeque};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex, OnceLock,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

#[cfg(target_os = "linux")]
#[path = "notifications_linux.rs"]
mod linux;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native_desktop;

const EVENT: &str = "app://notifications";
const OVERLAY: &str = "notifications";
const RESTART_HINT_CODE: &str = "core.restarting";
const MAX_PENDING: usize = 30;
const MAX_HISTORY: usize = 50;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Success,
    Info,
    Warning,
    Error,
    Progress,
}
impl Kind {
    fn duration(self) -> Option<u64> {
        match self {
            Self::Success => Some(3000),
            Self::Info => Some(5000),
            Self::Warning => Some(8000),
            _ => None,
        }
    }
    fn priority(self) -> u8 {
        match self {
            Self::Error => 0,
            Self::Warning => 1,
            Self::Progress => 2,
            _ => 3,
        }
    }
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Settings,
    Diagnostics,
    Logs,
    Profiles,
    Nodes,
    #[serde(rename = "continueSetup")]
    ContinueSetup,
    #[serde(rename = "retryDownload")]
    RetryDownload,
    #[serde(rename = "retrySystemProxy")]
    RetrySystemProxy,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    #[serde(default)]
    pub id: String,
    pub kind: Kind,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub title_key: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub operation_id: String,
    #[serde(default)]
    pub dedupe_key: String,
    #[serde(default)]
    pub duration: Option<u64>,
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub read_at: Option<u64>,
    #[serde(default)]
    pub resolved_at: Option<u64>,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub dismissed: bool,
    #[serde(skip)]
    remaining: Option<u64>,
    #[serde(skip)]
    paused: bool,
    #[serde(skip)]
    retrying: bool,
    #[serde(skip)]
    generation: u64,
}
impl Notice {
    fn is_pending(&self) -> bool {
        matches!(self.kind, Kind::Error | Kind::Warning) && self.resolved_at.is_none()
    }
    fn is_restart_hint(&self) -> bool {
        self.kind == Kind::Info && self.code == RESTART_HINT_CODE && self.resolved_at.is_none()
    }
    pub fn new(kind: Kind, code: &str, source: &str) -> Self {
        Self {
            id: String::new(),
            kind,
            code: code.into(),
            title: String::new(),
            title_key: String::new(),
            description: String::new(),
            details: String::new(),
            source: source.into(),
            operation_id: source.into(),
            dedupe_key: String::new(),
            duration: None,
            actions: vec![],
            progress: None,
            created_at: 0,
            updated_at: 0,
            read_at: None,
            resolved_at: None,
            count: 0,
            dismissed: false,
            remaining: None,
            paused: false,
            retrying: false,
            generation: 0,
        }
    }
}
#[derive(Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    revision: u64,
    active: Vec<Notice>,
    history: Vec<Notice>,
    navigate_to: Option<String>,
}
struct RouteStep {
    snapshot: Snapshot,
    target: String,
    previous_target: String,
    needs_delivery: bool,
}
#[derive(Default)]
struct Queue {
    entries: VecDeque<Notice>,
    revision: u64,
    ready: HashSet<String>,
    target: String,
    delivered_revision: u64,
    navigate_to: Option<String>,
    cleared: Option<(Vec<Notice>, Instant)>,
}
impl Queue {
    fn push(&mut self, mut notice: Notice) -> String {
        let now = now_ms();
        notice.title = redact(&notice.title);
        notice.description = redact(&notice.description);
        notice.details = redact(&notice.details);
        notice.id = notice.id.chars().take(160).collect();
        notice.operation_id = notice.operation_id.chars().take(160).collect();
        notice.dedupe_key = notice.dedupe_key.chars().take(160).collect();
        notice.title_key = notice.title_key.chars().take(160).collect();
        notice.progress = notice
            .progress
            .filter(|p| p.is_finite())
            .map(|p| p.clamp(0.0, 100.0));
        let existing = self.entries.iter().position(|n| {
            (!notice.id.is_empty() && n.id == notice.id)
                || (!notice.operation_id.is_empty() && n.operation_id == notice.operation_id)
                || (!notice.dedupe_key.is_empty() && n.dedupe_key == notice.dedupe_key)
        });
        // These controls already expose busy/result state in the page or tray.
        // Keep failures, but do not create routine success/history noise.
        let quiet = matches!(
            notice.code.as_str(),
            "tray.proxy" | "tray.tun" | "core.mode" | "tray.profile"
        );
        if quiet && notice.kind == Kind::Progress {
            if let Some(index) = existing {
                self.entries[index].retrying = true;
            }
            return existing
                .map(|i| self.entries[i].id.clone())
                .unwrap_or_default();
        }
        if quiet && notice.kind == Kind::Success {
            self.resolve(&notice.operation_id);
            return existing
                .map(|i| self.entries[i].id.clone())
                .unwrap_or_default();
        }
        notice.remaining = notice
            .duration
            .or_else(|| notice.kind.duration())
            .filter(|ms| *ms > 0);
        notice.duration = notice.remaining;
        notice.dismissed = false;
        notice.created_at = now;
        notice.updated_at = now;
        notice.read_at = None;
        notice.resolved_at = None;
        notice.count = 1;
        notice.generation = self.revision + 1;
        if let Some(index) = existing {
            let old = &self.entries[index];
            // Background repeats may contain changing diagnostic details. Merge
            // by stable operation/code, but make an explicit retry visible again.
            let repeated = old.kind == notice.kind
                && old.code == notice.code
                && old.title == notice.title
                && old.title_key == notice.title_key
                && old.resolved_at.is_none();
            let same_attempt = old.operation_id == notice.operation_id && !old.retrying;
            notice.id = old.id.clone();
            notice.created_at = old.created_at;
            notice.count = if repeated && notice.kind != Kind::Progress {
                old.count.saturating_add(1)
            } else {
                1
            };
            notice.paused = old.paused;
            notice.dismissed = old.dismissed
                && same_attempt
                && (repeated || (old.kind == Kind::Progress && notice.kind != Kind::Error));
            if (repeated && same_attempt)
                || (old.kind == Kind::Progress && notice.kind == Kind::Progress)
            {
                notice.read_at = old.read_at;
                notice.generation = old.generation;
            }
            if repeated && same_attempt {
                notice.remaining = old.remaining;
            }
            if old.is_pending() && notice.kind == Kind::Success {
                notice.resolved_at = Some(now);
                if notice.details.is_empty() {
                    notice.details = old.details.clone();
                }
            }
            self.entries.remove(index);
        }
        if notice.id.is_empty() {
            notice.id = uuid::Uuid::new_v4().to_string();
        }
        let id = notice.id.clone();
        self.entries.push_front(notice);
        while self.entries.iter().filter(|n| !n.dismissed).count() > MAX_PENDING {
            let Some(index) = self
                .entries
                .iter()
                .rposition(|n| !n.dismissed && n.kind != Kind::Error)
                .or_else(|| self.entries.iter().rposition(|n| !n.dismissed))
            else {
                break;
            };
            self.entries[index].dismissed = true;
        }
        self.trim_history();
        self.revision += 1;
        id
    }
    fn trim_history(&mut self) {
        // Prefer removing finished records. If every slot is unresolved, keep
        // the latest 50; session history is deliberately bounded, not an audit log.
        while self.entries.len() > MAX_HISTORY {
            let index = self
                .entries
                .iter()
                .rposition(|n| !n.is_pending() && n.kind != Kind::Progress)
                .unwrap_or(self.entries.len() - 1);
            self.entries.remove(index);
        }
    }
    fn mark_read(&mut self, id: Option<&str>) {
        let now = now_ms();
        for entry in &mut self.entries {
            if id.is_none_or(|id| entry.id == id) {
                entry.read_at = Some(now);
            }
        }
        self.revision += 1;
    }
    fn resolve(&mut self, source: &str) {
        self.resolve_matching(source, None);
    }
    fn resolve_matching(&mut self, source: &str, code: Option<&str>) -> bool {
        let now = now_ms();
        let mut changed = false;
        for entry in &mut self.entries {
            let matches_source = entry.operation_id == source
                || entry.source == source
                || entry.dedupe_key == source;
            let resolvable = match code {
                Some(expected) => expected == RESTART_HINT_CODE && entry.is_restart_hint(),
                None => entry.is_pending(),
            };
            if matches_source && resolvable {
                entry.resolved_at = Some(now);
                entry.updated_at = now;
                entry.dismissed = true;
                entry.read_at = Some(now);
                entry.retrying = false;
                changed = true;
            }
        }
        if changed {
            self.revision += 1;
        }
        changed
    }
    fn clear_completed(&mut self) -> usize {
        let mut removed = vec![];
        self.entries.retain(|n| {
            if !n.is_pending() && n.kind != Kind::Progress {
                removed.push(n.clone());
                false
            } else {
                true
            }
        });
        let count = removed.len();
        if count > 0 {
            self.cleared = Some((removed, Instant::now()));
            self.revision += 1;
        }
        count
    }
    fn restore_completed(&mut self) -> usize {
        let Some((removed, at)) = self.cleared.take() else {
            return 0;
        };
        if at.elapsed() > Duration::from_secs(10) {
            return 0;
        }
        let mut count = 0;
        for mut notice in removed {
            // Never replace a newer attempt/results that arrived after clearing.
            if self.entries.iter().any(|n| {
                n.id == notice.id
                    || (!notice.operation_id.is_empty() && n.operation_id == notice.operation_id)
                    || (!notice.dedupe_key.is_empty() && n.dedupe_key == notice.dedupe_key)
            }) {
                continue;
            }
            notice.dismissed = true; // Undo restores history, not old floating cards.
            self.entries.push_back(notice);
            count += 1;
        }
        self.entries
            .make_contiguous()
            .sort_by_key(|n| std::cmp::Reverse(n.updated_at));
        self.trim_history();
        self.revision += 1;
        count
    }
    fn active(&self) -> Vec<Notice> {
        let mut active: Vec<_> = self
            .entries
            .iter()
            .filter(|n| !n.dismissed)
            .cloned()
            .collect();
        active.sort_by_key(|n| n.kind.priority());
        active.truncate(2);
        active
    }
    fn dismiss_active(&mut self) {
        self.dismiss_batch(
            &self
                .active()
                .into_iter()
                .map(|n| (n.id, n.generation))
                .collect::<Vec<_>>(),
        );
    }
    fn dismiss_batch(&mut self, ids: &[(String, u64)]) {
        if ids.is_empty() {
            return;
        }
        for entry in self.entries.iter_mut().filter(|entry| {
            ids.iter()
                .any(|(id, generation)| entry.id == *id && entry.generation == *generation)
        }) {
            entry.dismissed = true;
        }
        self.revision += 1;
    }
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            revision: self.revision,
            active: self.active(),
            history: self.entries.iter().cloned().collect(),
            navigate_to: self.navigate_to.clone(),
        }
    }
    fn tick(&mut self, elapsed: u64) {
        if self.target.is_empty() || !self.ready.contains(&self.target) {
            return;
        }
        let active = self.active();
        for entry in self
            .entries
            .iter_mut()
            .filter(|n| active.iter().any(|a| a.id == n.id))
        {
            if entry.paused {
                continue;
            }
            if let Some(remaining) = entry.remaining.as_mut() {
                *remaining = remaining.saturating_sub(elapsed);
                if *remaining == 0 {
                    entry.dismissed = true;
                    self.revision += 1;
                }
            }
        }
    }
    fn advance_route(&mut self, target: &str, elapsed: u64, already_ticked: bool) -> RouteStep {
        let previous_target = self.target.clone();
        let changed_target = self.target != target;
        if changed_target {
            self.target = target.into();
            for entry in &mut self.entries {
                entry.paused = false;
            }
            self.revision += 1;
        } else if !already_ticked {
            self.tick(elapsed);
        }
        let needs_delivery = self.revision != self.delivered_revision;
        let snapshot = self.snapshot();
        // Keep delivered_revision in sync even when no renderer target is active.
        // The first empty snapshot still needs_delivery, but later heartbeats are idle.
        self.delivered_revision = self.revision;
        RouteStep {
            snapshot,
            target: self.target.clone(),
            previous_target,
            needs_delivery,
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
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Sanitize before storage, display, history and clipboard. Subscription URLs
/// may embed credentials in their paths, so only their origin is retained.
pub fn redact(text: &str) -> String {
    struct RedactPatterns {
        urls: Regex,
        bearer: Regex,
        auth_header: Regex,
        cookie_header: Regex,
        keys: Regex,
    }
    static PATTERNS: OnceLock<Option<RedactPatterns>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        Some(RedactPatterns {
            // #470：scheme 收敛为通配（hysteria2/tuic/ssr 等未列协议同样命中）
            urls: Regex::new(r#"(?i)[a-z][a-z0-9+.-]*://[^\s<>\"']+"#).ok()?,
            bearer: Regex::new(r#"(?i)bearer\s+[^\s,;"}]+"#).ok()?,
            auth_header: Regex::new(
                r#"(?im)((?:proxy[-_])?authorization["']?\s*[:=]\s*)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\r\n}`]+)"#,
            )
            .ok()?,
            cookie_header: Regex::new(
                r#"(?im)((?:set[-_])?cookie["']?\s*[:=]\s*)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\r\n}`]+)"#,
            )
            .ok()?,
            keys: Regex::new(
                r#"(?i)((?:token|secret|password|passwd|authorization|api[_-]?key|uuid|private[_-]?key)[\"']?\s*[:=]\s*)(?:\"[^\"]*\"|'[^']*'|[^\s,;&}]+)"#,
            )
            .ok()?,
        })
    });
    let Some(p) = patterns.as_ref() else {
        return "[redacted]".into();
    };
    let clean = p.urls.replace_all(text, |caps: &regex::Captures<'_>| {
        url::Url::parse(&caps[0])
            .ok()
            .and_then(|u| {
                // Only retain web origins without embedded credentials.
                (matches!(u.scheme(), "http" | "https")
                    && u.username().is_empty()
                    && u.password().is_none())
                .then(|| format!("{}/[redacted]", u.origin().ascii_serialization()))
            })
            .unwrap_or_else(|| "[redacted URL]".into())
    });
    let clean = p.bearer.replace_all(&clean, "Bearer [redacted]");
    let clean = p.auth_header.replace_all(&clean, "${1}[redacted]");
    let clean = p.cookie_header.replace_all(&clean, "${1}[redacted]");
    p.keys
        .replace_all(&clean, "${1}[redacted]")
        .chars()
        .take(8000)
        .collect()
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
fn native_reminder(notices: &[Notice], english: bool) -> linux::Reminder {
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
fn route(app: &AppHandle, elapsed: u64) {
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
#[tauri::command]
pub fn notification_publish(service: State<Notifications>, mut notice: Notice) -> String {
    // Only the backend may offer a retry that changes the system proxy.
    notice
        .actions
        .retain(|action| !matches!(action, Action::RetrySystemProxy));
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(notice)
}
#[tauri::command]
pub fn notification_snapshot(window: WebviewWindow, service: State<Notifications>) -> Snapshot {
    let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
    queue.ready.insert(window.label().into());
    queue.snapshot()
}
#[tauri::command]
pub fn notification_dismiss(service: State<Notifications>, id: String) {
    let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = queue.entries.iter_mut().find(|n| n.id == id) {
        entry.dismissed = true;
    }
    queue.revision += 1;
}
#[tauri::command]
pub fn notification_mark_read(service: State<Notifications>, id: Option<String>) {
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mark_read(id.as_deref());
}
#[tauri::command]
pub fn notification_resolve(service: State<Notifications>, source: String, code: Option<String>) {
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .resolve_matching(&source, code.as_deref());
}
#[tauri::command]
pub fn notification_clear_completed(window: WebviewWindow, service: State<Notifications>) -> usize {
    if window.label() != "main" {
        return 0;
    }
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_completed()
}
#[tauri::command]
pub fn notification_restore_completed(
    window: WebviewWindow,
    service: State<Notifications>,
) -> usize {
    if window.label() != "main" {
        return 0;
    }
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .restore_completed()
}
#[tauri::command]
pub fn notification_pause(
    window: WebviewWindow,
    service: State<Notifications>,
    id: String,
    paused: bool,
) {
    let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
    if queue.target != window.label() {
        return;
    }
    if let Some(entry) = queue.entries.iter_mut().find(|n| n.id == id) {
        entry.paused = paused;
    }
}
fn navigation_target(page: &str, source: &str) -> String {
    let mut target = serde_json::json!({"page":page});
    if page == "home" {
        if source.contains("tun") {
            target["control"] = "cb-setup-tun".into();
        } else {
            target["control"] = "cb-first-connection".into();
        }
    } else if page == "profiles" {
        if source.starts_with("snapshot") {
            target["control"] = "cb-config-recovery".into();
        }
        for prefix in [
            "profile-auto-update-",
            "profile-update-",
            "profile-activate-",
            "profile-rename-",
            "profile-interval-",
        ] {
            if let Some(id) = source.strip_prefix(prefix) {
                if !id.is_empty() {
                    target["profileId"] = id.into();
                    target["control"] = "cb-profile-detail".into();
                }
                break;
            }
        }
    } else if page == "settings" {
        if matches!(source, "core-download" | "system-proxy" | "tray-proxy") {
            target["settingSection"] = "network".into();
            target["control"] = "cb-core-download".into();
        } else {
            target["settingSection"] = if source.contains("port")
                || source.contains("tun")
                || source.contains("engine")
                || source.contains("dns")
                || source.contains("bypass")
            {
                "network"
            } else if source.contains("theme") || source.contains("lang") {
                "appearance"
            } else {
                "app"
            }
            .into();
            if source.contains("port") {
                target["control"] = "mixed-port".into();
            } else if source.contains("bypass") {
                target["control"] = "cb-proxy-bypass".into();
            } else if source.contains("update") || source.contains("download") {
                target["control"] = "cb-update-status".into();
            }
        }
    } else if page == "diagnostics" {
        target["checkId"] = "first-problem".into();
    } else if page == "logs" {
        target["control"] = "cb-log-search".into();
    }
    target.to_string()
}

/// #561：Action → 通知点击后的导航页。两个 Retry 动作在
/// notification_action 入口已单独处理（下载重试走后台任务、系统代理
/// 恢复走 restore 流程），此处返回 None 由调用方忽略——不用
/// unreachable!()，防止以后调整早退流程时意外 panic。当前两个分支
/// 被早退保护；原 match 已有穷尽检查，新函数同样不设 `_ =>` 通配。
fn navigation_page(action: &Action) -> Option<&'static str> {
    match action {
        Action::Settings => Some("settings"),
        Action::Diagnostics => Some("diagnostics"),
        Action::Logs => Some("logs"),
        Action::Profiles => Some("profiles"),
        Action::Nodes => Some("proxies"),
        Action::ContinueSetup => Some("home"),
        Action::RetryDownload | Action::RetrySystemProxy => None,
    }
}

fn proxy_restore_after_tun(source: &str) -> Result<bool, String> {
    match source {
        "tun-switch" | "tray-tun" | "tun-health" => Ok(true),
        "sysproxy-core-recovery" => Ok(false),
        _ => Err(crate::tr_msg(
            "该通知不支持重试系统代理恢复",
            "This notification does not support retrying system proxy recovery",
        )
        .into()),
    }
}

#[cfg(any(target_os = "macos", windows))]
fn tun_restore_pending_notice(source: &str) -> Notice {
    let mut notice = Notice::new(Kind::Error, "sysproxy.restorePending", source);
    notice.actions = vec![Action::RetrySystemProxy, Action::Diagnostics];
    notice
}

#[tauri::command]
pub async fn notification_action(
    app: AppHandle,
    service: State<'_, Notifications>,
    action: Action,
    id: Option<String>,
) -> Result<(), String> {
    if matches!(&action, Action::RetrySystemProxy) {
        return tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<crate::AppState>();
            let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
            state.exit.ensure_open()?;
            let source = {
                let service = app.state::<Notifications>();
                let queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
                let notice = id
                    .as_ref()
                    .and_then(|id| queue.entries.iter().find(|notice| &notice.id == id))
                    .filter(|notice| notice.is_pending())
                    .ok_or_else(|| {
                        crate::tr_msg(
                            "系统代理恢复通知已失效",
                            "System proxy recovery notification is no longer active",
                        )
                    })?;
                if !notice
                    .actions
                    .iter()
                    .any(|action| matches!(action, Action::RetrySystemProxy))
                {
                    return Err(crate::tr_msg(
                        "该通知不支持重试系统代理恢复",
                        "This notification does not support retrying system proxy recovery",
                    )
                    .into());
                }
                notice.source.clone()
            };
            let after_tun = proxy_restore_after_tun(&source)?;
            if state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data()
                .engine
                .tun_enable
            {
                return Err(crate::tr_msg(
                    "TUN 正在使用，请先关闭 TUN 再恢复系统代理",
                    "TUN is active; turn off TUN before restoring system proxy",
                )
                .into());
            }
            let core_running = match state.core().status() {
                crate::CoreStatus::Running => true,
                crate::CoreStatus::Stopped | crate::CoreStatus::Crashed(_) => false,
                crate::CoreStatus::Starting => {
                    return Err(crate::tr_msg(
                        "内核正在启动，请稍后重试",
                        "Core is starting; try again shortly",
                    )
                    .into())
                }
            };
            if core_running && !after_tun {
                // The old listener is no longer down. Retire the obsolete action quietly.
                resolve(&app, &source);
                return Ok(());
            }
            let result = state.sysproxy.retry_restore(core_running, after_tun);
            let _ = app.emit("sysproxy://status", state.sysproxy.status());
            crate::refresh_tray(&app);
            match &result {
                Ok(()) => resolve(&app, &source),
                Err(error) => result_with_action(
                    &app,
                    &source,
                    "sysproxy.restoreFailed",
                    Err(error.clone()),
                    Action::RetrySystemProxy,
                ),
            }
            result
        })
        .await
        .map_err(|error| error.to_string())?;
    }
    if matches!(action, Action::RetryDownload) {
        std::thread::spawn(move || {
            let _ = crate::update_check::download_and_prepare(&app);
        });
        return Ok(());
    }
    let Some(page) = navigation_page(&action) else {
        // RetryDownload/RetrySystemProxy 在入口已处理；走到这里说明早退
        // 分支被后续改动遗漏——留痕忽略，不 panic（#561）。
        eprintln!("notification action {action:?} requires no navigation; ignored");
        return Ok(());
    };
    {
        let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
        let source = id
            .as_ref()
            .and_then(|id| queue.entries.iter().find(|n| &n.id == id))
            .map(|n| n.source.clone())
            .unwrap_or_default();
        queue.navigate_to = Some(navigation_target(page, &source));
        queue.revision += 1;
    }
    crate::show_main_window(&app);
    Ok(())
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn tun_result(
    app: &AppHandle,
    state: &crate::AppState,
    source: &str,
    code: &str,
    outcome: Result<(), String>,
) {
    let tun_enabled = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let core_down = matches!(
        state.core().status(),
        crate::CoreStatus::Stopped | crate::CoreStatus::Crashed(_)
    );
    // Settings and tray operations share the same pending-restore result.
    // Retain the original source so retry routing and resolution match the operation.
    if outcome.is_ok() && !tun_enabled && state.sysproxy.has_pending_tun_restore() {
        publish(app, tun_restore_pending_notice(source));
        return;
    }
    if outcome.is_err()
        && !tun_enabled
        && (state.sysproxy.has_pending_tun_restore()
            || (core_down && state.sysproxy.has_pending_proxy_restore()))
    {
        result_with_action(app, source, code, outcome, Action::RetrySystemProxy);
    } else {
        result(app, source, code, outcome);
    }
}
#[tauri::command]
pub fn notification_ack_navigation(window: WebviewWindow, service: State<Notifications>) {
    if window.label() == "main" {
        let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.navigate_to = None;
        queue.revision += 1;
    }
}

#[tauri::command]
pub fn notification_resize(window: WebviewWindow, height: f64) {
    if window.label() != OVERLAY || !height.is_finite() {
        return;
    }
    if let Ok(size) = window.inner_size() {
        let scale = window.scale_factor().unwrap_or(1.0);
        let max = window
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| m.work_area().size.height as f64 / m.scale_factor() - 32.0)
            .unwrap_or(640.0);
        let _ = window.set_size(tauri::LogicalSize::new(
            size.width as f64 / scale,
            height.clamp(60.0, max.max(60.0)),
        ));
    }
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
mod tests {
    use super::*;

    #[test]
    fn retry_system_proxy_action_uses_frontend_contract_name() {
        assert_eq!(
            serde_json::to_string(&Action::RetrySystemProxy).unwrap(),
            "\"retrySystemProxy\""
        );
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn pending_tun_restore_preserves_retry_source_and_replaces_progress() {
        for source in ["tun-switch", "tray-tun", "tun-health"] {
            let mut queue = visible_queue();
            queue.push(Notice::new(Kind::Progress, "tray.tun", source));
            queue.push(tun_restore_pending_notice(source));
            let pending: Vec<_> = queue.entries.iter().filter(|n| n.is_pending()).collect();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].kind, Kind::Error);
            assert_eq!(pending[0].source, source);
            assert_eq!(proxy_restore_after_tun(source), Ok(true));
            assert!(pending[0]
                .actions
                .iter()
                .any(|a| matches!(a, Action::RetrySystemProxy)));
            queue.resolve(source);
            assert!(!queue.entries.iter().any(|n| n.is_pending()));
        }
        assert_eq!(proxy_restore_after_tun("sysproxy-core-recovery"), Ok(false));
        assert!(proxy_restore_after_tun("tun-restore").is_err());
    }

    fn visible_queue() -> Queue {
        let mut queue = Queue::default();
        queue.ready.insert("main".into());
        queue.target = "main".into();
        queue
    }
    #[test]
    fn secrets_are_removed_before_snapshot_and_history() {
        let mut queue = visible_queue();
        let mut notice = Notice::new(Kind::Error, "failure", "subscription");
        notice.title = "https://user:password@example.com/private-key?token=token-value".into();
        notice.details = "Authorization: Bearer bearer-value; secret=controller-value\n{\"password\":\"password with spaces\",\"token\":\"json-token\"}".into();
        queue.push(notice);
        let serialized = serde_json::to_string(&queue.snapshot()).unwrap();
        for secret in [
            "private-key",
            "token-value",
            "bearer-value",
            "controller-value",
            "password with spaces",
            "json-token",
            "user:password",
        ] {
            assert!(
                !serialized.contains(secret),
                "leaked {secret}: {serialized}"
            );
        }
        assert!(serialized.contains("redacted"));
    }
    #[test]
    fn node_uris_are_redacted_even_if_the_scheme_has_no_userinfo() {
        let output = redact("tuic://id:secret@node.test:443 ssr://credential-in-host https://subscription.test/private");
        assert_eq!(
            output,
            "[redacted URL] [redacted URL] https://subscription.test/[redacted]"
        );
    }

    #[test]
    fn redact_strips_two_part_auth_headers_cookies_uuid_and_private_keys() {
        let input = concat!(
            "Authorization: Basic dXNlcjpwYXNz\n",
            "Proxy-Authorization: Digest username=\"alice\", response=\"deadbeef\"\n",
            "Cookie: session=sess_secret_1; csrf=csrf_secret_2\n",
            "Set-Cookie: sid=sid_secret_3; Path=/; HttpOnly\n",
            "uuid=00000000-0000-4000-8000-000000000001\n",
            "private-key=priv_dash_secret\n",
            "{\"private_key\":\"priv_json_secret\",\"cookie\":\"json_cookie_secret\"}"
        );
        let output = redact(input);
        for secret in [
            "dXNlcjpwYXNz",
            "deadbeef",
            "sess_secret_1",
            "csrf_secret_2",
            "sid_secret_3",
            "00000000-0000-4000-8000-000000000001",
            "priv_dash_secret",
            "priv_json_secret",
            "json_cookie_secret",
        ] {
            assert!(!output.contains(secret), "leaked {secret}: {output}");
        }
        assert!(output.contains("Authorization: [redacted]"));
        assert!(output.contains("Proxy-Authorization: [redacted]"));
        assert!(output.contains("Cookie: [redacted]"));
        assert!(output.contains("Set-Cookie: [redacted]"));
        assert!(output.contains("uuid=[redacted]"));
        assert!(output.contains("private-key=[redacted]"));
        assert!(output.contains("\"private_key\":[redacted]"));
    }

    #[test]
    fn redact_preserves_full_redaction_across_apostrophes_semicolons_and_escaped_quotes() {
        let input = concat!(
            "Cookie: note=it's; session=apostrophe_cookie_secret\n",
            "Authorization: Custom a=1; sig=semicolon_auth_secret\n",
            "Authorization: Digest realm='app', response=singlequote_auth_secret\n",
            "{\"cookie\":\"a\\\"escaped_cookie_secret\",\"other\":\"keep_me\"}\n",
            "{'cookie':'single_quoted_cookie_secret','other':'keep_single'}"
        );
        let output = redact(input);
        for secret in [
            "apostrophe_cookie_secret",
            "semicolon_auth_secret",
            "singlequote_auth_secret",
            "escaped_cookie_secret",
            "single_quoted_cookie_secret",
        ] {
            assert!(!output.contains(secret), "leaked {secret}: {output}");
        }
        assert!(output.contains("Cookie: [redacted]"));
        assert!(output.contains("Authorization: [redacted]"));
        assert!(output.contains("keep_me"));
        assert!(output.contains("keep_single"));
    }

    #[test]
    fn displayed_time_pauses_without_a_renderer_and_while_interacting() {
        let mut queue = visible_queue();
        let id = queue.push(Notice::new(Kind::Success, "done", "save"));
        queue.tick(1000);
        queue.entries[0].paused = true;
        queue.tick(9000);
        assert_eq!(queue.entries[0].remaining, Some(2000));
        queue.entries[0].paused = false;
        queue.ready.clear(); // Destroyed webview: do not consume time.
        queue.tick(9000);
        queue.ready.insert("notifications".into());
        queue.target = "notifications".into();
        queue.tick(1999);
        assert_eq!(queue.active()[0].id, id);
        queue.tick(1);
        assert!(queue.active().is_empty());
        assert_eq!(queue.snapshot().history.len(), 1);
    }
    #[test]
    fn closing_overlay_keeps_unresolved_history_and_allows_new_notices() {
        let mut queue = visible_queue();
        queue.push(Notice::new(Kind::Error, "failed", "download-a"));
        queue.push(Notice::new(Kind::Error, "failed", "download-b"));
        let revision = queue.revision;
        queue.dismiss_active();
        queue.tick(250);
        assert!(queue.revision > revision);
        assert!(queue.active().is_empty());
        let history = queue.snapshot().history;
        assert_eq!(history.len(), 2);
        assert!(history
            .iter()
            .all(|notice| notice.dismissed && notice.is_pending()));
        assert!(history.iter().all(|notice| notice.read_at.is_none()));

        let mut repeated = Notice::new(Kind::Error, "failed", "download-a");
        repeated.details = "new diagnostic details".into();
        queue.push(repeated);
        assert!(queue.active().is_empty());
        let next = queue.push(Notice::new(Kind::Error, "new failure", "download-c"));
        assert_eq!(queue.active().len(), 1);
        assert_eq!(queue.active()[0].id, next);
        assert_eq!(queue.snapshot().history.len(), 3);
    }
    #[test]
    fn native_reminder_dismisses_its_batch_without_losing_unread_problems() {
        let mut queue = Queue::default(); // No renderer while running in the tray.
        let first = queue.push(Notice::new(Kind::Warning, "failed", "first"));
        let displayed = queue
            .active()
            .into_iter()
            .map(|n| (n.id, n.generation))
            .collect::<Vec<_>>();
        let second = queue.push(Notice::new(Kind::Error, "failed", "second"));
        queue.tick(60_000); // A missing/expired system reminder does not expire cards.
        assert_eq!(
            queue
                .entries
                .iter()
                .find(|n| n.id == first)
                .unwrap()
                .remaining,
            Some(8000)
        );
        queue.dismiss_batch(&displayed);
        assert_eq!(queue.active()[0].id, second);
        assert!(queue
            .entries
            .iter()
            .all(|n| n.is_pending() && n.read_at.is_none()));
        assert_eq!(queue.snapshot().history.len(), 2);
        queue.ready.insert("main".into());
        queue.target = "main".into();
        assert_eq!(queue.snapshot().active[0].id, second);
    }
    #[test]
    fn late_native_dismissal_cannot_hide_a_new_attempt_with_the_same_id() {
        let mut queue = Queue::default();
        let id = queue.push(Notice::new(Kind::Progress, "download", "op"));
        let displayed = vec![(id.clone(), queue.entries[0].generation)];
        queue.push(Notice::new(Kind::Error, "download", "op"));
        queue.dismiss_batch(&displayed);
        assert_eq!(queue.active()[0].id, id);
        assert_eq!(queue.active()[0].kind, Kind::Error);
        let generation = queue.entries[0].generation;
        queue.push(Notice::new(Kind::Error, "download", "op"));
        assert_eq!(queue.entries[0].generation, generation); // Repeats do not re-alert.
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn repeated_faults_reordering_cards_do_not_repeat_the_native_reminder() {
        let mut queue = Queue::default();
        queue.push(Notice::new(Kind::Error, "failed", "first"));
        queue.push(Notice::new(Kind::Error, "failed", "second"));
        let before = native_reminder(&queue.active(), false);
        queue.push(Notice::new(Kind::Error, "failed", "first"));
        assert!(before == native_reminder(&queue.active(), false));
    }
    #[test]
    fn errors_preempt_progress_without_consuming_queued_lifetimes() {
        let mut queue = visible_queue();
        for source in ["download-a", "download-b", "download-c"] {
            queue.push(Notice::new(Kind::Progress, "download", source));
        }
        let queued = queue.push(Notice::new(Kind::Success, "saved", "save"));
        let error = queue.push(Notice::new(Kind::Error, "failed", "tun"));
        assert_eq!(queue.active()[0].id, error);
        queue.tick(5000);
        assert_eq!(
            queue
                .entries
                .iter()
                .find(|n| n.id == queued)
                .unwrap()
                .remaining,
            Some(3000)
        );
        assert!(
            !queue
                .entries
                .iter()
                .find(|n| n.id == error)
                .unwrap()
                .dismissed
        );
    }
    #[test]
    fn progress_and_results_share_a_card_and_dismissal_does_not_hide_failure() {
        let mut queue = visible_queue();
        let id = queue.push(Notice::new(Kind::Progress, "download", "op"));
        queue.entries[0].dismissed = true;
        let mut progress = Notice::new(Kind::Progress, "download", "op");
        progress.progress = Some(50.0);
        queue.push(progress);
        assert!(queue.active().is_empty());
        queue.push(Notice::new(Kind::Error, "failed", "op"));
        assert_eq!(queue.entries.len(), 1);
        assert_eq!(queue.active()[0].id, id);
        queue.push(Notice::new(Kind::Error, "failed", "op"));
        assert_eq!(queue.active()[0].count, 2);
        queue.entries[0].dismissed = true;
        queue.push(Notice::new(Kind::Error, "failed", "op"));
        assert!(queue.active().is_empty()); // Background repeats stay dismissed.
        queue.push(Notice::new(Kind::Progress, "retry", "op"));
        assert!(!queue.active().is_empty()); // An explicit retry is visible.
        queue.push(Notice::new(Kind::Success, "done", "op"));
        assert_eq!(queue.active()[0].duration, Some(3000));
    }
    #[test]
    fn unrelated_success_cannot_erase_error_and_queue_is_bounded() {
        let mut queue = visible_queue();
        let id = queue.push(Notice::new(Kind::Error, "failed", "tun"));
        for index in 0..200 {
            queue.push(Notice::new(
                Kind::Success,
                "saved",
                &format!("save-{index}"),
            ));
        }
        assert!(queue.entries.len() <= MAX_HISTORY);
        assert!(queue.entries.iter().filter(|n| !n.dismissed).count() <= MAX_PENDING);
        assert_eq!(queue.active().len(), 2);
        assert_eq!(queue.active()[0].id, id);
    }
    #[test]
    fn reading_and_dismissing_do_not_resolve_a_problem() {
        let mut q = visible_queue();
        let id = q.push(Notice::new(Kind::Error, "failed", "settings-theme"));
        q.entries[0].dismissed = true;
        q.mark_read(None);
        assert!(q.entries[0].read_at.is_some());
        assert!(q.entries[0].is_pending());
        assert_eq!(q.clear_completed(), 0);
        q.resolve("settings-theme");
        assert!(!q.entries[0].is_pending());
        assert_eq!(q.entries[0].id, id);
        assert!(q.active().is_empty());
    }
    #[test]
    fn clearing_protects_pending_and_running_tasks_and_undo_does_not_replay() {
        let mut q = visible_queue();
        q.push(Notice::new(Kind::Error, "failed", "tun"));
        q.push(Notice::new(Kind::Warning, "warning", "subscription"));
        q.push(Notice::new(Kind::Progress, "download", "download"));
        q.push(Notice::new(Kind::Success, "done", "import"));
        assert_eq!(q.clear_completed(), 1);
        assert_eq!(q.entries.len(), 3);
        assert_eq!(q.restore_completed(), 1);
        assert!(
            q.entries
                .iter()
                .find(|n| n.source == "import")
                .unwrap()
                .dismissed
        );
        assert_eq!(q.restore_completed(), 0);
        q.clear_completed();
        q.push(Notice::new(Kind::Error, "failed", "import"));
        assert_eq!(q.restore_completed(), 0); // A newer failure wins over undo.
        assert!(q
            .entries
            .iter()
            .find(|n| n.source == "import")
            .unwrap()
            .is_pending());
        q.push(Notice::new(Kind::Success, "done", "save"));
        q.clear_completed();
        q.cleared.as_mut().unwrap().1 = Instant::now() - Duration::from_secs(11);
        assert_eq!(q.restore_completed(), 0);
    }
    #[test]
    fn background_repeats_merge_but_explicit_retry_can_reappear() {
        let mut q = visible_queue();
        let mut n = Notice::new(Kind::Error, "failed", "save");
        n.dedupe_key = "save".into();
        let id = q.push(n.clone());
        q.mark_read(None);
        q.entries[0].dismissed = true;
        n.details = "another transient port".into();
        q.push(n.clone());
        assert_eq!(q.entries.len(), 1);
        assert_eq!(q.entries[0].count, 2);
        assert!(q.entries[0].read_at.is_some());
        assert!(q.active().is_empty());
        n.operation_id = "save-attempt-2".into();
        q.push(n);
        assert_eq!(q.active()[0].id, id);
        assert!(q.entries[0].read_at.is_none());
        assert_eq!(q.entries[0].count, 3);
    }
    #[test]
    fn visible_controls_are_quiet_on_success_but_keep_and_resolve_failures() {
        let mut q = visible_queue();
        for code in ["tray.proxy", "tray.tun", "core.mode", "tray.profile"] {
            q.push(Notice::new(Kind::Progress, code, code));
            q.push(Notice::new(Kind::Success, code, code));
        }
        assert!(q.entries.is_empty());
        q.push(Notice::new(Kind::Error, "tray.tun", "tun-switch"));
        q.entries[0].dismissed = true;
        q.push(Notice::new(Kind::Progress, "tray.tun", "tun-switch"));
        q.push(Notice::new(Kind::Error, "tray.tun", "tun-switch"));
        assert!(!q.active().is_empty());
        q.push(Notice::new(Kind::Success, "tray.tun", "tun-switch"));
        assert_eq!(q.entries.len(), 1);
        assert!(q.entries[0].resolved_at.is_some());
        assert!(q.active().is_empty());
    }
    #[test]
    fn even_unresolved_history_is_bounded_and_task_results_preserve_details() {
        let mut q = visible_queue();
        for i in 0..100 {
            q.push(Notice::new(Kind::Error, "failed", &format!("error-{i}")));
        }
        assert_eq!(q.entries.len(), MAX_HISTORY);
        assert_eq!(q.active().len(), 2);
        let mut n = Notice::new(Kind::Error, "failed", "recovery");
        n.details = "original sanitized diagnostic".into();
        let id = q.push(n);
        q.push(Notice::new(Kind::Success, "core.recovered", "recovery"));
        assert_eq!(q.entries[0].id, id);
        assert_eq!(q.entries[0].details, "original sanitized diagnostic");
        assert!(q.entries[0].resolved_at.is_some());
    }

    #[test]
    fn navigation_page_maps_navigable_actions_and_ignores_retries() {
        // #561：导航动作逐一映射；Retry 动作返回 None 而非 panic
        // 原先的穷尽检查仍保留；遗漏新变体会在编译期报错。
        assert_eq!(navigation_page(&Action::Settings), Some("settings"));
        assert_eq!(navigation_page(&Action::Diagnostics), Some("diagnostics"));
        assert_eq!(navigation_page(&Action::Logs), Some("logs"));
        assert_eq!(navigation_page(&Action::Profiles), Some("profiles"));
        assert_eq!(navigation_page(&Action::Nodes), Some("proxies"));
        assert_eq!(navigation_page(&Action::ContinueSetup), Some("home"));
        assert_eq!(navigation_page(&Action::RetryDownload), None);
        assert_eq!(navigation_page(&Action::RetrySystemProxy), None);
    }

    #[test]
    fn route_tick_expiry_delivers_updated_empty_snapshot_and_syncs_revision() {
        let mut queue = visible_queue();
        queue.push(Notice::new(Kind::Success, "done", "save"));

        let first = queue.advance_route("main", 0, false);
        assert!(first.needs_delivery);
        assert_eq!(first.snapshot.active.len(), 1);
        assert_eq!(first.snapshot.revision, queue.delivered_revision);

        let mid = queue.advance_route("main", 1000, false);
        assert!(!mid.needs_delivery);

        let expired = queue.advance_route("main", 2000, false);
        assert!(expired.needs_delivery);
        assert!(expired.snapshot.active.is_empty());
        assert_eq!(expired.snapshot.history.len(), 1);
        assert_eq!(expired.snapshot.revision, queue.revision);
        assert_eq!(expired.snapshot.revision, queue.delivered_revision);

        let idle = queue.advance_route("main", 250, false);
        assert!(!idle.needs_delivery);
    }

    #[test]
    fn route_overlay_pre_tick_expiry_clears_overlay_without_double_tick() {
        let mut queue = Queue::default();
        queue.ready.insert(OVERLAY.into());
        queue.target = OVERLAY.into();
        let short = queue.push(Notice::new(Kind::Success, "done", "save"));
        let longer = queue.push(Notice::new(Kind::Info, "info", "hint"));

        let _ = queue.advance_route(OVERLAY, 0, true);
        queue.tick(3000);
        let partial = queue.advance_route(OVERLAY, 3000, true);
        assert!(partial.needs_delivery);
        assert_eq!(partial.snapshot.active.len(), 1);
        assert_eq!(partial.snapshot.active[0].id, longer);
        assert_ne!(partial.snapshot.active[0].id, short);
        assert_eq!(partial.snapshot.active[0].remaining, Some(2000));

        queue.tick(2000);
        let cleared = queue.advance_route("", 2000, true);
        assert_eq!(cleared.previous_target, OVERLAY);
        assert_eq!(cleared.target, "");
        assert!(cleared.needs_delivery);
        assert!(cleared.snapshot.active.is_empty());
    }

    #[test]
    fn route_target_change_unpauses_and_delivers_updated_revision() {
        let mut queue = Queue::default();
        queue.ready.insert("main".into());
        queue.push(Notice::new(Kind::Success, "done", "save"));
        queue.entries[0].paused = true;

        let step = queue.advance_route("main", 0, false);
        assert!(step.needs_delivery);
        assert_eq!(step.target, "main");
        assert!(!queue.entries[0].paused);
        assert_eq!(step.snapshot.revision, queue.revision);
        assert_eq!(step.snapshot.revision, queue.delivered_revision);
    }

    #[test]
    fn code_specific_resolve_closes_restart_hints_without_touching_other_info_or_unrelated_errors()
    {
        let mut queue = visible_queue();
        queue.push(Notice::new(Kind::Info, RESTART_HINT_CODE, "proxy-select-a"));
        assert!(!queue.entries[0].is_pending());
        assert!(queue.entries[0].is_restart_hint());
        assert_eq!(queue.active().len(), 1);

        assert!(queue.resolve_matching("proxy-select-a", Some(RESTART_HINT_CODE)));
        assert!(queue.active().is_empty());
        assert!(queue.entries[0].resolved_at.is_some());
        assert!(queue.entries[0].read_at.is_some());
        assert!(queue.entries[0].dismissed);

        queue.push(Notice::new(Kind::Info, "tun.reestablished", "tun-health"));
        queue.resolve("tun-health");
        assert_eq!(queue.active().len(), 1);
        assert!(queue.entries[0].resolved_at.is_none());

        queue.push(Notice::new(Kind::Error, "failed", "proxy-select-b"));
        assert!(!queue.resolve_matching("proxy-select-b", Some(RESTART_HINT_CODE)));
        assert_eq!(queue.entries[0].source, "proxy-select-b");
        assert!(queue.entries[0].is_pending());

        queue.push(Notice::new(Kind::Info, RESTART_HINT_CODE, "proxy-select-c"));
        queue.resolve("proxy-select-c");
        assert!(queue
            .entries
            .iter()
            .find(|n| n.source == "proxy-select-c")
            .unwrap()
            .resolved_at
            .is_none());
        assert!(queue.resolve_matching("proxy-select-c", Some(RESTART_HINT_CODE)));
    }
}

#[cfg(test)]
mod workflow_navigation_tests {
    #[test]
    fn notification_target_uses_resource_and_known_settings_anchor() {
        let profile: serde_json::Value = serde_json::from_str(&super::navigation_target(
            "profiles",
            "profile-auto-update-test-profile",
        ))
        .unwrap();
        assert_eq!(profile["profileId"], "test-profile");
        assert_eq!(profile["control"], "cb-profile-detail");
        let settings: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "setting-port")).unwrap();
        assert_eq!(settings["control"], "mixed-port");
        assert_eq!(settings["settingSection"], "network");
        let dns: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "dns-settings")).unwrap();
        assert_eq!(dns["settingSection"], "network");
        let bypass: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "proxy-bypass")).unwrap();
        assert_eq!(bypass["settingSection"], "network");
        assert_eq!(bypass["control"], "cb-proxy-bypass");
        for source in ["core-download", "system-proxy", "tray-proxy"] {
            let target: serde_json::Value =
                serde_json::from_str(&super::navigation_target("settings", source)).unwrap();
            assert_eq!(target["settingSection"], "network");
            assert_eq!(target["control"], "cb-core-download");
        }
        let setup: serde_json::Value =
            serde_json::from_str(&super::navigation_target("home", "core-download")).unwrap();
        assert_eq!(setup["page"], "home");
        assert_eq!(setup["control"], "cb-first-connection");
        let unknown: serde_json::Value =
            serde_json::from_str(&super::navigation_target("profiles", "unrelated")).unwrap();
        assert!(unknown.get("profileId").is_none());
        let logs: serde_json::Value =
            serde_json::from_str(&super::navigation_target("settings", "logs-settings")).unwrap();
        assert_eq!(logs["settingSection"], "app");
        let tun_home: serde_json::Value =
            serde_json::from_str(&super::navigation_target("home", "tun-health")).unwrap();
        assert_eq!(tun_home["page"], "home");
        assert_eq!(tun_home["control"], "cb-setup-tun");
    }
}
