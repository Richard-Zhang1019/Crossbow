//! 应用更新（#28）：tauri-plugin-updater 的 Rust 侧编排。
//!
//! 检查（启动 30s 后 + 每 6h + 手动）→ 发现新版：发 `update://state` 事件、
//! 托盘菜单出现「发现新版本」入口；「自动下载」开启时后台下载，完成后
//! 提示重启安装。模块级 UpdateState（当前信息/待下载包/已下载字节/
//! generation）避免侵入 AppState，逻辑平台无关——插件双平台同构。

use std::sync::Mutex;
use std::time::Duration;

use tauri::AppHandle;
use tauri::Emitter as _;
use tauri::Manager as _;
use tauri_plugin_updater::Update;
use tauri_plugin_updater::UpdaterExt;

use crate::notifications::{self, Action, Kind, Notice};
#[cfg_attr(target_os = "linux", allow(unused_imports))]
use crate::tr;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
mod macos_backup;

static DOWNLOADING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, serde::Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
    /// 是否已下载完成（显示「重启完成安装」按钮）
    pub downloaded: bool,
    /// (已下载字节, 总字节)；下载中有值
    pub progress: Option<(u64, u64)>,
}

/// 更新检查、待下载包与已下载字节必须由同一把锁保护，并用 generation
/// 标记每次检查。否则「检查到 v2」与「v1 下载完成」交错时，会把 v1 的
/// 字节安装成 v2。
struct UpdateState<P> {
    current: Option<UpdateInfo>,
    pending: Option<P>,
    downloaded: Option<Vec<u8>>,
    generation: u64,
}

impl<P> UpdateState<P> {
    const fn new() -> Self {
        Self {
            current: None,
            pending: None,
            downloaded: None,
            generation: 0,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DownloadError {
    Stale(String),
    Failed {
        generation: Option<u64>,
        message: String,
    },
}

impl<P: Clone> UpdateState<P> {
    /// 一次检查整体替换状态：任何新结果都让旧下载失效；没有更新时同时
    /// 清空 pending 与 downloaded，避免安装上一版本留下的字节。若同版本已
    /// 下载或正在下载，保留既有的下载字节、进度与 generation，避免定时复查
    /// 丢弃已完成包。返回是否仍需要触发新的后台下载。
    fn apply_check(&mut self, pending: Option<P>, current: Option<UpdateInfo>) -> bool {
        if let (Some(new_info), Some(existing)) = (current.as_ref(), self.current.as_mut()) {
            if existing.version == new_info.version
                && (self.downloaded.is_some() || existing.progress.is_some())
            {
                existing.notes = new_info.notes.clone();
                return false;
            }
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = pending;
        self.current = current;
        self.downloaded = None;
        true
    }

    /// 下载开始时记录版本代次；完成时用它判断期间是否来了新检查。
    fn begin_download(&self) -> Option<(u64, P)> {
        self.pending.clone().map(|update| (self.generation, update))
    }

    fn finish_download(
        &mut self,
        start_generation: u64,
        bytes: Vec<u8>,
    ) -> Result<(), DownloadError> {
        if self.generation != start_generation {
            return Err(DownloadError::Stale(
                crate::tr_msg(
                    "检查更新已刷新，本次下载已过期，请重试",
                    "Update check changed while downloading; this download is stale, retry",
                )
                .into(),
            ));
        }
        if self.pending.is_none() {
            return Err(DownloadError::Failed {
                generation: Some(start_generation),
                message: crate::tr_msg("没有待下载的更新", "No pending update to download")
                    .to_string(),
            });
        }
        self.downloaded = Some(bytes);
        if let Some(info) = self.current.as_mut() {
            info.downloaded = true;
            info.progress = None;
        }
        Ok(())
    }

    /// install 在同一把锁内读取配对的版本与字节，避免两者来自不同代次。
    fn install_payload(&mut self) -> Result<(P, Vec<u8>), String> {
        let update = self.pending.clone().ok_or_else(|| {
            crate::tr_msg("没有待安装的更新", "No pending update to install").to_string()
        })?;
        let bytes = self.downloaded.clone().ok_or_else(|| {
            crate::tr_msg("更新尚未下载", "Update has not been downloaded yet").to_string()
        })?;
        Ok((update, bytes))
    }
}

static UPDATE: Mutex<UpdateState<Update>> = Mutex::new(UpdateState::new());

pub fn current(_app: &AppHandle) -> Option<UpdateInfo> {
    UPDATE.lock().ok().and_then(|state| state.current.clone())
}

fn replace_check(app: &AppHandle, pending: Option<Update>, info: Option<UpdateInfo>) -> bool {
    let (should_download, emitted) = match UPDATE.lock() {
        Ok(mut state) => {
            let should_download = state.apply_check(pending, info);
            (should_download, state.current.clone())
        }
        Err(_) => return false,
    };
    let _ = app.emit("update://state", emitted);
    // 托盘菜单的「发现新版本」入口随状态出现/消失
    crate::refresh_tray(app);
    should_download
}

fn run_checker_loop(
    exit: &crate::lifecycle::shutdown::ExitState,
    initial_delay: Duration,
    interval: Duration,
    mut on_tick: impl FnMut(),
) {
    if exit.wait_or_exit(initial_delay) {
        return;
    }
    loop {
        if exit.ensure_open().is_ok() {
            on_tick();
        }
        if exit.wait_or_exit(interval) {
            break;
        }
    }
}

/// 后台检查线程：启动 30s 后首查，之后每 6h 一轮；每轮读当前设置。
pub fn spawn_checker(app: &AppHandle) {
    if !crate::platform::capabilities().app_update {
        return;
    }
    let h = app.clone();
    std::thread::spawn(move || {
        let Some(state) = h.try_state::<crate::AppState>() else {
            return;
        };
        run_checker_loop(
            &state.exit,
            Duration::from_secs(30),
            Duration::from_secs(6 * 3600),
            || {
                let (auto_check, auto_download) = update_settings(&h);
                if auto_check {
                    let _ = check_once(&h, auto_download, true);
                }
            },
        );
    });
}

/// 手动/定时共用的单次检查。auto_download=true 时发现新版立即后台下载。
/// updater 构建统一入口：内核运行时注入本机混合端口代理——
/// GitHub Releases 直连在 CN 网络被限速（30MB 数分钟），经隧道走节点即恢复。
/// 未运行时直连（与旧行为一致）。
fn updater_with_proxy(app: &AppHandle) -> Result<tauri_plugin_updater::Updater, String> {
    let mut builder = app.updater_builder();
    #[cfg(target_os = "windows")]
    {
        let handle = app.clone();
        builder = builder.on_before_exit(move || {
            if let Err(error) = crate::cleanup_before_process_exit(&handle, false) {
                eprintln!(
                    "updater exit cleanup failed after network preflight: {}",
                    crate::notifications::redact(&error.to_string())
                );
            }
        });
    }
    if let Some(proxy) = updater_proxy(app) {
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|e| e.to_string())
}

/// 本机代理地址：内核运行时 = 混合端口（HTTP+SOCKS5 共用）。
fn updater_proxy(app: &AppHandle) -> Option<tauri::Url> {
    let state = app.try_state::<crate::AppState>()?;
    if state.core().status() != crate::CoreStatus::Running {
        return None;
    }
    let port = state
        .store
        .lock()
        .ok()
        .map(|s| s.data().engine.mixed_port)?;
    format!("http://127.0.0.1:{port}").parse().ok()
}

pub fn check_once(
    app: &AppHandle,
    auto_download: bool,
    notify_available: bool,
) -> Result<Option<String>, String> {
    if !crate::platform::capabilities().app_update {
        return Err(crate::tr_msg(
            "当前平台尚未提供应用更新包",
            "App update packages are not yet available on this platform",
        )
        .into());
    }
    let updater = updater_with_proxy(app)?;
    // Updater requests have no default timeout. Limit only the check, so a slow
    // download is not aborted by the same deadline.
    let update = tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(20), updater.check()).await
    })
    .map_err(|_| "UPDATE_CHECK_TIMEOUT".to_string())?
    .map_err(|e| e.to_string())?;
    match update {
        Some(u) => {
            let version = u.version.clone();
            let notes = u.body.clone();
            let should_download = replace_check(
                app,
                Some(u),
                Some(UpdateInfo {
                    version: version.clone(),
                    notes,
                    downloaded: false,
                    progress: None,
                }),
            );
            if notify_available {
                let mut notice = Notice::new(Kind::Info, "update.available", "update-available");
                notice.description = format!("v{version}");
                notice.actions = vec![Action::Settings];
                notifications::publish(app, notice);
            }
            if auto_download && should_download {
                start_download(app);
            }
            Ok(Some(version))
        }
        None => {
            replace_check(app, None, None);
            Ok(None)
        }
    }
}

/// #558：DOWNLOADING 在 panic/unwind 路径也必须复位——标志卡在 true 时
/// 通知里的「重试下载」从此全部静默 no-op，用户点了永远没反应。
struct DownloadingGuard;
impl Drop for DownloadingGuard {
    fn drop(&mut self) {
        DOWNLOADING.store(false, Ordering::SeqCst);
    }
}

fn try_acquire_download() -> Option<DownloadingGuard> {
    DOWNLOADING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .ok()
        .map(|_| DownloadingGuard)
}

#[cfg(test)]
fn start_download_with<F>(run: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    let Some(guard) = try_acquire_download() else {
        return false;
    };
    let spawn_result = std::thread::Builder::new()
        .name("update-download".into())
        .spawn(move || {
            let _reset = guard;
            run();
        });
    spawn_result.is_ok()
}

/// 原子抢占下载槽后再起线程；若已有下载在进行则直接返回 `false`。
pub fn start_download(app: &AppHandle) -> bool {
    let Some(guard) = try_acquire_download() else {
        return false;
    };
    let h = app.clone();
    std::thread::Builder::new()
        .name("update-download".into())
        .spawn(move || {
            if let Err(e) = download_and_prepare_with_guard(&h, guard) {
                eprintln!("update download: {}", crate::notifications::redact(&e));
            }
        })
        .is_ok()
}

/// 下载当前已发现的新版本；完成后置 downloaded=true 并提示重启。
pub fn download_and_prepare(app: &AppHandle) -> Result<(), String> {
    let Some(guard) = try_acquire_download() else {
        return Ok(());
    };
    download_and_prepare_with_guard(app, guard)
}

fn download_and_prepare_with_guard(
    app: &AppHandle,
    _guard: DownloadingGuard,
) -> Result<(), String> {
    notifications::publish(
        app,
        Notice::new(Kind::Progress, "update.download", "update-download"),
    );
    match download_inner(app) {
        Ok(()) => {
            let mut notice = Notice::new(Kind::Success, "update.ready", "update-download");
            notice.actions = vec![Action::Settings];
            notifications::publish(app, notice);
            Ok(())
        }
        Err(DownloadError::Stale(error)) => {
            notifications::resolve(app, "update-download");
            Err(error)
        }
        Err(DownloadError::Failed {
            generation,
            message,
        }) => {
            // 只清理同一代次的进度：期间发现的新版本不应被旧下载失败影响。
            clear_progress_if_same_generation(app, generation);
            let mut notice = Notice::new(Kind::Error, "update.failed", "update-download");
            notice.details = message.clone();
            notice.actions = vec![Action::RetryDownload, Action::Settings];
            notifications::publish(app, notice);
            Err(message)
        }
    }
}

fn clear_progress_if_same_generation(app: &AppHandle, generation: Option<u64>) {
    let info = {
        let Ok(mut state) = UPDATE.lock() else {
            return;
        };
        if generation != Some(state.generation) {
            return;
        }
        let Some(info) = state.current.as_mut() else {
            return;
        };
        info.progress = None;
        info.clone()
    };
    let _ = app.emit("update://state", info);
}

fn download_inner(app: &AppHandle) -> Result<(), DownloadError> {
    let (start_generation, update) = UPDATE
        .lock()
        .ok()
        .and_then(|state| state.begin_download())
        .ok_or_else(|| DownloadError::Failed {
            generation: None,
            message: crate::tr_msg("没有待下载的更新", "No pending update to download").to_string(),
        })?;

    let h = app.clone();
    let finished = app.clone();
    let mut downloaded: u64 = 0;
    let mut last_notice = std::time::Instant::now() - Duration::from_secs(1);
    let bytes = tauri::async_runtime::block_on(update.download(
        move |chunk, total| {
            downloaded += chunk as u64;
            // 检查已刷新时，旧下载的进度不再写入/广播。
            let info = {
                let Ok(mut state) = UPDATE.lock() else {
                    return;
                };
                if state.generation != start_generation {
                    return;
                }
                let Some(info) = state.current.as_mut() else {
                    return;
                };
                info.progress = Some((downloaded, total.unwrap_or(0)));
                info.clone()
            };
            let _ = h.emit("update://state", &info);
            if last_notice.elapsed() >= Duration::from_millis(250) {
                last_notice = std::time::Instant::now();
                let mut notice = Notice::new(Kind::Progress, "update.download", "update-download");
                let format_size = |bytes: u64| {
                    if bytes >= 1_000_000 {
                        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
                    } else {
                        format!("{:.0} KB", bytes as f64 / 1_000.0)
                    }
                };
                notice.description = match total.filter(|size| *size > 0) {
                    Some(size) => {
                        format!("{} / {}", format_size(downloaded), format_size(size))
                    }
                    None => format_size(downloaded),
                };
                notice.progress = total
                    .filter(|size| *size > 0)
                    .map(|size| downloaded as f64 / size as f64 * 100.0);
                notifications::publish(&h, notice);
            }
        },
        move || {
            notifications::publish(
                &finished,
                Notice::new(Kind::Progress, "update.verifying", "update-download"),
            );
        },
    ))
    .map_err(|error| {
        let message = error.to_string();
        let superseded = UPDATE
            .lock()
            .ok()
            .is_some_and(|state| state.generation != start_generation);
        if superseded {
            DownloadError::Stale(message)
        } else {
            DownloadError::Failed {
                generation: Some(start_generation),
                message,
            }
        }
    })?;
    let info = {
        let Ok(mut state) = UPDATE.lock() else {
            return Err(DownloadError::Failed {
                generation: Some(start_generation),
                message: crate::tr_msg("更新状态不可用", "Update state is unavailable").to_string(),
            });
        };
        state.finish_download(start_generation, bytes)?;
        state.current.clone()
    };
    let _ = app.emit("update://state", info);
    Ok(())
}

/// 重启并安装（macOS：替换 .app 后自动重启）。
/// 用户实测（#86）：install 仅替换 .app，不会自动退出/重启——
/// 必须显式 restart()。运行中的内核经描述符由新实例收养，无缝衔接。
pub fn install(app: &AppHandle) -> Result<(), String> {
    static INSTALL: Mutex<()> = Mutex::new(());
    let _install = INSTALL.try_lock().map_err(|_| {
        crate::tr_msg(
            "更新安装已在进行",
            "An update installation is already in progress",
        )
    })?;
    // 版本与字节必须来自同一次检查/下载代次，在同一把锁内一次取出。
    let (update, bytes) = UPDATE
        .lock()
        .map_err(|_| crate::tr_msg("更新状态不可用", "Update state is unavailable").to_string())?
        .install_payload()?;
    #[cfg(target_os = "macos")]
    macos_backup::install(app, || {
        update.install(bytes).map_err(|error| error.to_string())
    })?;
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(windows)]
        crate::prepare_windows_update_exit(app)?;
        if let Err(error) = update.install(bytes) {
            #[cfg(windows)]
            crate::cancel_windows_update_exit(app);
            return Err(error.to_string());
        }
    }
    // Windows installation exits the process inside update.install(); the NSIS
    // installer owns relaunch. Only macOS uses our restart/handoff below.
    #[cfg(not(target_os = "windows"))]
    {
        // Explicitly persist handoff first. restart() on the main thread can skip
        // Exit events; request_restart() allows our pidfile/stream cleanup to run.
        crate::prepare_update_restart(app)?;
        app.request_restart();
    }
    Ok(())
}

pub fn update_settings(app: &AppHandle) -> (bool, bool) {
    let Some(state) = app.try_state::<crate::AppState>() else {
        return (true, false);
    };
    let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    let u = &store.data().update;
    (u.auto_check, u.auto_download)
}

/// 托盘菜单「发现新版本」那一行的标题。点击本身就去更新，标题里不再重复「点击前往更新」。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn tray_label(app: &AppHandle) -> Option<String> {
    let info = current(app)?;
    let lang = app
        .try_state::<crate::AppState>()
        .map(|s| s.store.lock().map(|st| st.data().ui.lang.clone()).ok())
        .and_then(|l| l)?;
    Some(format!(
        "{} v{}",
        tr(&lang, "发现新版本", "New Version"),
        info.version
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct TestUpdate(u32);

    fn info(version: &str) -> UpdateInfo {
        UpdateInfo {
            version: version.into(),
            notes: None,
            downloaded: false,
            progress: None,
        }
    }

    #[test]
    fn a_refreshed_check_discards_bytes_from_the_previous_generation() {
        let mut state = UpdateState::<TestUpdate>::new();
        state.apply_check(Some(TestUpdate(1)), Some(info("1.0.0")));
        let (generation, update) = state.begin_download().unwrap();
        assert_eq!(update, TestUpdate(1));

        // 下载期间 check_once 发现了 2.0：旧字节不得配到新版本上。
        state.apply_check(Some(TestUpdate(2)), Some(info("2.0.0")));
        assert!(matches!(
            state.finish_download(generation, b"old".to_vec()),
            Err(DownloadError::Stale(_))
        ));
        assert!(state.downloaded.is_none());
        let current = state.current.as_ref().unwrap();
        assert_eq!(current.version, "2.0.0");
        assert!(!current.downloaded);
        assert!(state.install_payload().is_err());
    }

    #[test]
    fn same_version_recheck_preserves_downloaded_payload_and_in_progress_generation() {
        let mut state = UpdateState::<TestUpdate>::new();
        assert!(state.apply_check(Some(TestUpdate(1)), Some(info("1.0.0"))));
        let (generation, _) = state.begin_download().unwrap();
        state.finish_download(generation, vec![9, 8, 7]).unwrap();

        let refreshed = UpdateInfo {
            notes: Some("updated notes".into()),
            ..info("1.0.0")
        };
        assert!(!state.apply_check(Some(TestUpdate(2)), Some(refreshed)));
        assert_eq!(state.generation, generation);
        assert_eq!(state.downloaded.as_deref(), Some(&[9, 8, 7][..]));
        assert!(state.current.as_ref().unwrap().downloaded);
        assert_eq!(
            state.current.as_ref().unwrap().notes.as_deref(),
            Some("updated notes")
        );

        let mut in_progress = UpdateState::<TestUpdate>::new();
        assert!(in_progress.apply_check(Some(TestUpdate(1)), Some(info("1.0.0"))));
        let active_gen = in_progress.generation;
        in_progress.current.as_mut().unwrap().progress = Some((50, 100));
        assert!(!in_progress.apply_check(Some(TestUpdate(2)), Some(info("1.0.0"))));
        assert_eq!(in_progress.generation, active_gen);
        assert_eq!(
            in_progress.current.as_ref().unwrap().progress,
            Some((50, 100))
        );

        // 新版本到来必须作废旧下载并推进代次。
        assert!(state.apply_check(Some(TestUpdate(3)), Some(info("2.0.0"))));
        assert_ne!(state.generation, generation);
        assert!(state.downloaded.is_none());
        assert!(!state.current.as_ref().unwrap().downloaded);
    }

    #[test]
    fn finish_download_distinguishes_stale_generation_from_missing_pending() {
        let mut state = UpdateState::<TestUpdate>::new();
        state.apply_check(Some(TestUpdate(1)), Some(info("1.0.0")));
        let stale_gen = state.generation;
        state.apply_check(None, None);
        assert!(matches!(
            state.finish_download(stale_gen, vec![1]),
            Err(DownloadError::Stale(_))
        ));
        let empty_gen = state.generation;
        assert_eq!(
            state.finish_download(empty_gen, vec![1]),
            Err(DownloadError::Failed {
                generation: Some(empty_gen),
                message: crate::tr_msg("没有待下载的更新", "No pending update to download")
                    .to_string(),
            })
        );
    }

    #[test]
    fn a_check_without_an_update_clears_pending_and_downloaded() {
        let mut state = UpdateState::<TestUpdate>::new();
        state.apply_check(Some(TestUpdate(1)), Some(info("1.0.0")));
        let (generation, _) = state.begin_download().unwrap();
        state.finish_download(generation, vec![1, 2, 3]).unwrap();
        assert!(state.current.as_ref().unwrap().downloaded);
        assert!(state.pending.is_some());
        assert!(state.downloaded.is_some());

        let before = state.generation;
        state.apply_check(None, None);
        assert_eq!(state.generation, before.wrapping_add(1));
        assert!(state.pending.is_none());
        assert!(state.downloaded.is_none());
        assert!(state.current.is_none());
    }

    static DOWNLOADING_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// #558：下载中途 panic（unwind）后 DOWNLOADING 必须被 guard 复位，
    /// 否则「重试下载」从此全部静默 no-op。
    #[test]
    fn downloading_flag_resets_even_when_download_panics() {
        let _serial = DOWNLOADING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        DOWNLOADING.store(false, Ordering::SeqCst);
        let panicked = std::panic::catch_unwind(|| {
            let _guard = DownloadingGuard;
            DOWNLOADING.store(true, Ordering::SeqCst);
            panic!("simulated download panic");
        });
        assert!(panicked.is_err());
        assert!(
            !DOWNLOADING.load(Ordering::SeqCst),
            "flag must reset after unwind so retry works again"
        );
        // 常规路径：guard 离开作用域即复位
        DOWNLOADING.store(true, Ordering::SeqCst);
        {
            let _guard = DownloadingGuard;
        }
        assert!(!DOWNLOADING.load(Ordering::SeqCst));
    }

    #[test]
    fn start_download_coalesces_concurrent_triggers() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::{mpsc, Arc};

        let _serial = DOWNLOADING_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        DOWNLOADING.store(false, Ordering::SeqCst);

        let started_count = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let first_started = {
            let started_count = Arc::clone(&started_count);
            start_download_with(move || {
                started_count.fetch_add(1, Ordering::SeqCst);
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            })
        };
        assert!(first_started);
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        for _ in 0..9 {
            let started_count = Arc::clone(&started_count);
            let started = start_download_with(move || {
                started_count.fetch_add(1, Ordering::SeqCst);
            });
            assert!(!started);
        }
        assert_eq!(started_count.load(Ordering::SeqCst), 1);

        release_tx.send(()).unwrap();
        let wait_start = std::time::Instant::now();
        while DOWNLOADING.load(Ordering::SeqCst) {
            assert!(wait_start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }

        let (second_tx, second_rx) = mpsc::channel();
        assert!(start_download_with(move || {
            second_tx.send(()).unwrap();
        }));
        second_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let wait_start = std::time::Instant::now();
        while DOWNLOADING.load(Ordering::SeqCst) {
            assert!(wait_start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn checker_loop_exits_immediately_on_shutdown_despite_long_sleep() {
        use std::sync::Arc;
        use std::time::Instant;

        let exit = Arc::new(crate::lifecycle::shutdown::ExitState::default());
        let loop_exit = Arc::clone(&exit);
        let started = Instant::now();
        let handle = std::thread::spawn(move || {
            run_checker_loop(
                &loop_exit,
                Duration::from_secs(60),
                Duration::from_secs(6 * 3600),
                || panic!("shutdown during initial delay must skip tick"),
            );
        });
        std::thread::sleep(Duration::from_millis(30));
        exit.notify_exiting();
        handle.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
