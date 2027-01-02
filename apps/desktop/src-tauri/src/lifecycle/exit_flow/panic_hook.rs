// panic 兜底恢复、运行时文件清理与陈旧系统代理自愈（拆分自 lifecycle/exit_flow.rs）。
#[cfg(any(target_os = "macos", windows))]
use crate::lock_app_instance;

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
pub(super) fn data_dir_from_env(value: Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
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
