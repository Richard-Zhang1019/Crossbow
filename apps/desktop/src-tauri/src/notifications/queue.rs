//! 会话级通知模型、脱敏规则与内存队列状态机。

use regex::Regex;
use std::collections::{HashSet, VecDeque};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) const RESTART_HINT_CODE: &str = "core.restarting";
pub(super) const MAX_PENDING: usize = 30;
pub(super) const MAX_HISTORY: usize = 50;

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
    pub(super) remaining: Option<u64>,
    #[serde(skip)]
    pub(super) paused: bool,
    #[serde(skip)]
    pub(super) retrying: bool,
    #[serde(skip)]
    pub(super) generation: u64,
}
impl Notice {
    pub(super) fn is_pending(&self) -> bool {
        matches!(self.kind, Kind::Error | Kind::Warning) && self.resolved_at.is_none()
    }
    pub(super) fn is_restart_hint(&self) -> bool {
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
    pub(super) revision: u64,
    pub(super) active: Vec<Notice>,
    pub(super) history: Vec<Notice>,
    pub(super) navigate_to: Option<String>,
}
pub(super) struct RouteStep {
    pub(super) snapshot: Snapshot,
    pub(super) target: String,
    pub(super) previous_target: String,
    pub(super) needs_delivery: bool,
}
#[derive(Default)]
pub(super) struct Queue {
    pub(super) entries: VecDeque<Notice>,
    pub(super) revision: u64,
    pub(super) ready: HashSet<String>,
    pub(super) target: String,
    pub(super) delivered_revision: u64,
    pub(super) navigate_to: Option<String>,
    pub(super) cleared: Option<(Vec<Notice>, Instant)>,
}
impl Queue {
    pub(super) fn push(&mut self, mut notice: Notice) -> String {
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
    pub(super) fn trim_history(&mut self) {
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
    pub(super) fn mark_read(&mut self, id: Option<&str>) {
        let now = now_ms();
        for entry in &mut self.entries {
            if id.is_none_or(|id| entry.id == id) {
                entry.read_at = Some(now);
            }
        }
        self.revision += 1;
    }
    pub(super) fn resolve(&mut self, source: &str) {
        self.resolve_matching(source, None);
    }
    pub(super) fn resolve_matching(&mut self, source: &str, code: Option<&str>) -> bool {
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
    pub(super) fn clear_completed(&mut self) -> usize {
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
    pub(super) fn restore_completed(&mut self) -> usize {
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
    pub(super) fn active(&self) -> Vec<Notice> {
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
    pub(super) fn dismiss_active(&mut self) {
        self.dismiss_batch(
            &self
                .active()
                .into_iter()
                .map(|n| (n.id, n.generation))
                .collect::<Vec<_>>(),
        );
    }
    pub(super) fn dismiss_batch(&mut self, ids: &[(String, u64)]) {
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
    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            revision: self.revision,
            active: self.active(),
            history: self.entries.iter().cloned().collect(),
            navigate_to: self.navigate_to.clone(),
        }
    }
    pub(super) fn tick(&mut self, elapsed: u64) {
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
    pub(super) fn advance_route(
        &mut self,
        target: &str,
        elapsed: u64,
        already_ticked: bool,
    ) -> RouteStep {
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

pub(super) fn now_ms() -> u64 {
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
