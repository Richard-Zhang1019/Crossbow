//! Anonymous desktop activity reporting. Keep preferences and daily state outside profile backups.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crossbow_core::subscription::now_secs;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

use crate::{AppState, CoreStatus};

/// 匿名活动上报单次请求超时。
const REPORT_SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// 上报循环空调节拍：尝试之间退避等待。
const REPORT_LOOP_TICK: Duration = Duration::from_secs(10);

const ENDPOINT: &str = "https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active";
const RETRY_DELAYS: [u64; 5] = [60, 120, 300, 900, 1800];

fn beijing_day(now: u64) -> u64 {
    now.saturating_add(8 * 3600) / 86_400
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct DailyState {
    enabled: bool,
    day: u64,
    daily_id: String,
    direct_attempts: usize,
    next_direct: u64,
    #[serde(default)]
    proxy_attempts: usize,
    #[serde(default)]
    next_proxy: u64,
    succeeded: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    Direct,
    Proxy(u16),
}

struct Attempt {
    day: u64,
    daily_id: String,
    route: Route,
}

pub(crate) struct Reporter {
    path: PathBuf,
    enabled: AtomicBool,
    state: Mutex<DailyState>,
}

impl Reporter {
    pub(crate) fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("activity-reporting.json");
        let state = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => DailyState {
                enabled: true,
                ..DailyState::default()
            },
            // An unreadable preference must not override a possible opt-out.
            Err(_) => DailyState::default(),
        };
        let enabled = state.enabled;
        Self {
            path,
            enabled: AtomicBool::new(enabled),
            state: Mutex::new(state),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub(crate) fn set_enabled(&self, enabled: bool) -> io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.enabled != enabled {
            let next = DailyState {
                enabled,
                ..state.clone()
            };
            self.save(&next)?;
            *state = next;
            self.enabled.store(enabled, Ordering::Release);
        }
        Ok(())
    }

    fn save(&self, state: &DailyState) -> io::Result<()> {
        // #665：数据目录里的活动统计状态必须与其他私有文件一致（0600），
        // 不能依赖进程 umask。
        crate::platform::fs_perms::write_private(&self.path, &serde_json::to_vec(state)?)
    }

    fn reserve(&self, now: u64, proxy_port: impl FnOnce() -> Option<u16>) -> Option<Attempt> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let day = beijing_day(now);
        if !state.enabled || day < state.day || (day == state.day && state.succeeded) {
            return None;
        }

        let mut next = if day > state.day || state.daily_id.is_empty() {
            DailyState {
                enabled: true,
                day,
                daily_id: Uuid::new_v4().simple().to_string(),
                ..DailyState::default()
            }
        } else {
            state.clone()
        };

        let proxy =
            if next.direct_attempts > 0 && retry_due(next.proxy_attempts, next.next_proxy, now) {
                proxy_port()
            } else {
                None
            };
        let (route, attempts, next_attempt) = if let Some(port) = proxy {
            (
                Route::Proxy(port),
                &mut next.proxy_attempts,
                &mut next.next_proxy,
            )
        } else if retry_due(next.direct_attempts, next.next_direct, now) {
            (
                Route::Direct,
                &mut next.direct_attempts,
                &mut next.next_direct,
            )
        } else {
            return None;
        };
        if let Some(delay) = RETRY_DELAYS.get(*attempts) {
            *next_attempt = now.saturating_add(*delay);
        }
        *attempts += 1;

        // Save the ID and retry budget before the request, including across restarts.
        self.save(&next).ok()?;
        let attempt = Attempt {
            day,
            daily_id: next.daily_id.clone(),
            route,
        };
        *state = next;
        Some(attempt)
    }

    fn record_success(&self, attempt: &Attempt) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.day == attempt.day && state.daily_id == attempt.daily_id {
            state.succeeded = true;
            // Keep success in memory if saving fails. The server also deduplicates.
            let _ = self.save(&state);
        }
    }
}

fn retry_due(attempts: usize, next_attempt: u64, now: u64) -> bool {
    attempts <= RETRY_DELAYS.len() && now >= next_attempt
}

fn mixed_port_when_proxy_ready(state: &AppState) -> Option<u16> {
    if state.core().status() != CoreStatus::Running {
        return None;
    }
    let (tun_enabled, mixed_port) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let engine = &store.data().engine;
        (engine.tun_enable, engine.mixed_port)
    };
    let sysproxy = state.sysproxy.status();
    (tun_enabled || (sysproxy.enabled && sysproxy.port == mixed_port)).then_some(mixed_port)
}

fn send(attempt: &Attempt, version: &str) -> bool {
    let mut builder = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(REPORT_SEND_TIMEOUT))
        .max_redirects(0);
    if let Route::Proxy(port) = attempt.route {
        let proxy_url = format!("http://127.0.0.1:{port}");
        let Ok(proxy) = ureq::Proxy::new(&proxy_url) else {
            return false;
        };
        builder = builder.proxy(Some(proxy));
    }
    let payload = serde_json::json!({
        "day": attempt.day,
        "daily_id": attempt.daily_id,
        "platform": std::env::consts::OS,
        "version": version,
    });
    let agent: ureq::Agent = builder.build().into();
    agent
        .post(ENDPOINT)
        .header("Content-Type", "application/json")
        .send(payload.to_string())
        .is_ok_and(|response| response.status() == 204)
}

fn run_reporting_loop(
    exit: &crate::lifecycle::shutdown::ExitState,
    interval: Duration,
    mut on_tick: impl FnMut(),
) {
    while !exit.ready() {
        if exit.ensure_open().is_ok() {
            on_tick();
        }
        if exit.wait_or_exit(interval) {
            break;
        }
    }
}

pub(crate) fn spawn(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        run_reporting_loop(&state.exit, REPORT_LOOP_TICK, || {
            if let Some(attempt) = state
                .activity_reporting
                .reserve(now_secs(), || mixed_port_when_proxy_ready(&state))
            {
                if state.activity_reporting.enabled()
                    && state.exit.ensure_open().is_ok()
                    && send(&attempt, &app.package_info().version.to_string())
                {
                    state.activity_reporting.record_success(&attempt);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn reporting_state_is_written_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let reporter = Reporter::open(dir.path());
        reporter.set_enabled(false).unwrap();
        let meta = dir
            .path()
            .join("activity-reporting.json")
            .metadata()
            .unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn reporting_defaults_on_and_an_explicit_opt_out_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let reporter = Reporter::open(dir.path());
        assert!(reporter.enabled());
        reporter.set_enabled(false).unwrap();
        drop(reporter);

        let reporter = Reporter::open(dir.path());
        assert!(!reporter.enabled());
        assert!(reporter
            .reserve(1_800_000_000, || panic!("reporting disabled"))
            .is_none());
    }

    #[test]
    fn proxy_can_retry_five_times_after_the_direct_budget_is_spent() {
        let dir = tempfile::tempdir().unwrap();
        let mut now = 1_800_000_000;
        let reporter = Reporter::open(dir.path());
        let first = reporter
            .reserve(now, || panic!("always start directly"))
            .unwrap();
        assert_eq!(first.route, Route::Direct);

        for delay in RETRY_DELAYS {
            now += delay;
            assert!(reporter.reserve(now - 1, || None).is_none());
            let retry = reporter.reserve(now, || None).unwrap();
            assert_eq!(retry.route, Route::Direct);
            assert_eq!(retry.daily_id, first.daily_id);
        }
        now += 10;
        assert!(reporter.reserve(now, || None).is_none());
        let proxy = reporter.reserve(now, || Some(7898)).unwrap();
        assert_eq!(proxy.route, Route::Proxy(7898));
        assert_eq!(proxy.daily_id, first.daily_id);
        drop(reporter);

        let reporter = Reporter::open(dir.path());
        for delay in RETRY_DELAYS {
            now += delay;
            assert!(reporter.reserve(now - 1, || Some(7898)).is_none());
            assert!(reporter.reserve(now, || None).is_none());
            let retry = reporter.reserve(now, || Some(7898)).unwrap();
            assert_eq!(retry.route, Route::Proxy(7898));
            assert_eq!(retry.daily_id, first.daily_id);
        }
        assert!(reporter.reserve(now + 3600, || Some(7898)).is_none());
    }

    #[test]
    fn success_survives_restart_and_the_next_beijing_day_uses_a_new_id() {
        let dir = tempfile::tempdir().unwrap();
        let midnight = 21_000 * 86_400 - 8 * 3600;
        let reporter = Reporter::open(dir.path());
        let first = reporter.reserve(midnight - 90, || None).unwrap();
        let proxy = reporter.reserve(midnight - 80, || Some(7898)).unwrap();
        assert_eq!(proxy.route, Route::Proxy(7898));
        let retry = reporter.reserve(midnight - 20, || Some(7898)).unwrap();
        assert_eq!(retry.route, Route::Proxy(7898));
        reporter.record_success(&retry);
        drop(reporter);

        let reporter = Reporter::open(dir.path());
        assert!(reporter.reserve(midnight - 1, || Some(7898)).is_none());
        let next = reporter.reserve(midnight, || Some(7898)).unwrap();
        assert_eq!(next.day, first.day + 1);
        assert_ne!(next.daily_id, first.daily_id);
        assert_eq!(next.route, Route::Direct);
        assert!(reporter.reserve(midnight - 1, || Some(7898)).is_none());
    }

    #[test]
    fn reporting_loop_exits_immediately_on_shutdown_and_survives_cancelled_exit() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        use std::time::Instant;

        let exit = Arc::new(crate::lifecycle::shutdown::ExitState::default());
        let ticks = Arc::new(AtomicUsize::new(0));
        // A cancelled exit preparation should keep the loop alive and skip ticks while preparing.
        let loop_exit = Arc::clone(&exit);
        let loop_ticks = Arc::clone(&ticks);
        let handle = std::thread::spawn(move || {
            run_reporting_loop(&loop_exit, Duration::from_secs(60), || {
                loop_ticks.fetch_add(1, Ordering::SeqCst);
            });
        });

        let wait_started = Instant::now();
        while ticks.load(Ordering::SeqCst) == 0 {
            assert!(wait_started.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(exit.begin());
        exit.cancel();
        let started = Instant::now();
        exit.notify_exiting();
        handle.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
