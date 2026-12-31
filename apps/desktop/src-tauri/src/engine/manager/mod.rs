//! 内核 sidecar 生命周期管理：启动、就绪探测、停止、崩溃自动重启。
//!
//! 刻意不依赖 Tauri，便于直接单元测试与集成测试（真实内核冒烟）。
//! 平台注意：Windows 下 spawn 需带 CREATE_NO_WINDOW，避免 GUI 进程闪控制台。

use std::collections::VecDeque;
#[cfg(any(test, not(target_os = "macos")))]
use std::net::TcpListener;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Child;
#[cfg(test)]
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbow_core::{apply_runtime, ControllerEndpoint, RuntimeConfig};
use serde::Serialize;
use uuid::Uuid;

use crate::engine::api::ControllerHandle;
use crate::platform::fs_perms;

/// 进程级会话代次序列。`CoreManager` 会在换引擎/TUN 副本时整体替换；
/// 若每个实例都从 0 起算，`WsHub` 的 `fetch_max` 代次会拒绝新实例的订阅。
static NEXT_SESSION_GENERATION: AtomicU64 = AtomicU64::new(0);

/// 内核退出后到自动重启前的等待时间（#331）。
const CORE_CRASH_RESTART_DELAY: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", content = "message")]
pub enum CoreStatus {
    Stopped,
    Starting,
    Running,
    Crashed(String),
}

/// 启动失败的机器可读分类；文案和状态回调仍保留原始诊断详情。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CoreStartError {
    pub kind: &'static str,
    pub message: String,
    pub port: Option<u16>,
}

impl CoreStartError {
    fn port_unavailable(port: u16, message: String) -> Self {
        Self {
            kind: "portUnavailable",
            message,
            port: Some(port),
        }
    }
}

impl From<String> for CoreStartError {
    fn from(message: String) -> Self {
        Self {
            kind: "startFailed",
            message,
            port: None,
        }
    }
}

impl From<&str> for CoreStartError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// 可调参数；测试用短超时。
#[derive(Debug, Clone)]
pub struct CoreOptions {
    /// 就绪探测超时（秒）；超时视为启动失败（不自动重启，直接上报）。
    /// 120s：首次启动 mihomo 要自行下载 GeoIP 数据库（数 MB），
    /// 我们的应用侧镜像下载失败时它是最慢的兜底路径。
    pub readiness_timeout_secs: u64,
    /// 崩溃重启的统计窗口（秒）。
    pub restart_window_secs: u64,
    /// 窗口内最大重启次数，超过后放弃并保持 Crashed。
    pub max_restarts: u32,
    /// 启动前确保 GeoIP/GeoSite 数据文件（真实环境 true；测试 false）。
    pub ensure_geo_files: bool,
}

impl Default for CoreOptions {
    fn default() -> Self {
        Self {
            readiness_timeout_secs: 120,
            restart_window_secs: 60,
            max_restarts: 3,
            ensure_geo_files: true,
        }
    }
}

pub type Callback = Arc<dyn Fn(&CoreStatus) + Send + Sync>;

struct Inner {
    child: Option<Child>,
    status: CoreStatus,
    /// 手动停止标记：watch 线程看到退出时不重启。
    stopping: bool,
    restarts: VecDeque<Instant>,
    /// 这次崩溃已由安全模式接管：下一次显式启动之前，不再按原配置自动重启
    /// （那份配置已知无法解析，重启只会再崩一次）。
    restart_suspended: bool,
    #[cfg(target_os = "macos")]
    tun_health_restart: Option<(u32, Instant)>,
    /// 当前控制器会话（endpoint, secret, generation）
    controller: Option<ControllerHandle>,
    /// 轻量交接中：内核不再归本进程所有（退出时不杀；交接期间也不拉起替代进程、
    /// 不做 TUN 自检）。主窗口回来后由 `CoreManager::resume_ownership` 解除。
    detached: bool,
    /// 收养的外部内核 pid（上一个 GUI 实例留下的）。
    external_pid: Option<u32>,
    /// 收养进程的可执行文件身份；对外部 PID 发信号/提权前必须校验。
    external_binary: Option<PathBuf>,
    /// 杀不确认（进程仍存活）时保留的句柄：进程随后自行退出后由
    /// 后台回收线程回收，避免 unix 僵尸留到 GUI 退出才回收（#560）。
    reaps: Arc<Mutex<Vec<Child>>>,
}

impl Inner {
    /// 崩溃自愈的前置条件：仍在管理同一个子进程，且没有进入停止或交接。
    fn restartable(&self, previous: Option<u32>) -> bool {
        !self.stopping
            && !self.detached
            && !self.restart_suspended
            && self.child.as_ref().map(Child::id) == previous
    }
}

/// 线程间共享状态；CoreManager 可 Clone。
struct Shared {
    binary_path: PathBuf,
    /// 内核工作目录（mihomo `-d`），config.yaml 写在这里。
    work_dir: PathBuf,
    opts: Mutex<CoreOptions>,
    callback: Mutex<Option<Callback>>,
    inner: Mutex<Inner>,
    /// 启停与服务探测收尾共用；不能让服务停的迟到回包清掉下一批次的租约。
    /// 锁序为 lifecycle -> inner，网络就绪探测期间不持有 lifecycle。
    lifecycle: Mutex<()>,
    /// 本次启动链的最终配置内容；spawn（含崩溃重启）每次都据此重写
    /// config.yaml，避免换引擎后旧管理器复用新引擎的配置文件。
    config_cache: Mutex<Option<String>>,
    /// 单调递增会话代次：启动、收养、崩溃重拉、停止/死亡均递增。
    generation: AtomicU64,
    /// 测试注入服务停止。生产构建不带这个钩子，避免测试替身进入发布二进制。
    #[cfg(test)]
    service_stop_hook: Mutex<Option<ServiceStopHook>>,
}

/// 服务托管启动的进程拉起器（Windows/Linux TUN 路径注入；遇到控制器端口占用时可重试）。
pub(crate) type CoreSpawner = Box<dyn FnMut(&Path, &Path) -> Result<u32, String> + Send>;
/// 测试注入的服务停止钩子。
#[cfg(test)]
type ServiceStopHook = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

impl Shared {
    fn seal_runtime_config_at_rest(&self) {
        let Some(data_dir) = self.work_dir.parent() else {
            return;
        };
        if self.work_dir.file_name().and_then(|name| name.to_str()) != Some("runtime") {
            return;
        }
        for name in ["config.yaml", "config-notun.yaml"] {
            let path = self.work_dir.join(name);
            let _ = crossbow_core::secret_store::seal_file_if_plaintext(data_dir, &path);
        }
    }

    fn next_generation(&self) -> u64 {
        let generation = NEXT_SESSION_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        // fetch_max avoids letting a concurrent, older allocation roll this
        // manager's current generation backwards.
        self.generation.fetch_max(generation, Ordering::AcqRel);
        generation
    }

    fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn is_current_generation(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Acquire) == generation
    }

    fn external_start_is_current(
        &self,
        pid: u32,
        probe: &ControllerProbe,
        generation: u64,
    ) -> bool {
        if !self.is_current_generation(generation) {
            return false;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        !inner.stopping
            && inner.external_pid == Some(pid)
            && inner.controller.as_ref().is_some_and(|handle| {
                handle.generation == generation
                    && handle.endpoint == probe.endpoint
                    && handle.secret == probe.secret
            })
    }

    /// 生产路径请 Windows 服务停内核。测试可注入替身，避免连到本机真实管道。
    fn request_service_stop(&self) -> Result<(), String> {
        #[cfg(test)]
        {
            let hook = self
                .service_stop_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(hook) = hook {
                return hook();
            }
        }
        #[cfg(windows)]
        {
            crate::service_client::stop_core()
        }
        #[cfg(not(windows))]
        {
            Err("service stop is only available on Windows".into())
        }
    }

    /// 重启或就绪超时前收走服务托管租约。调用方持有 lifecycle，
    /// 保证服务停止和清掉 PID/描述文件期间不会开始下一批次。
    fn release_hosted_before_kill(&self) -> Result<crate::engine::restart::Cleanup, String> {
        let (has_child, pid, binary) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                inner.child.is_some(),
                inner.external_pid,
                inner.external_binary.clone(),
            )
        };
        let cleanup = crate::engine::restart::cleanup_before_restart(
            has_child,
            pid,
            binary.as_deref(),
            || self.request_service_stop(),
            || pid.is_some_and(pid_is_alive),
        )?;
        if cleanup == crate::engine::restart::Cleanup::Released {
            self.release_hosted_lease();
        }
        Ok(cleanup)
    }

    /// 服务托管租约上的进程是否已经不在了：进程已退出，或者那个 PID 现在是别的
    /// 程序。没有租约时视为已退出。
    #[cfg(any(windows, target_os = "linux", test))]
    fn hosted_process_exited(&self) -> bool {
        let (pid, binary) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.external_pid, inner.external_binary.clone())
        };
        let Some(pid) = pid else {
            return true;
        };
        !pid_is_alive(pid)
            || binary
                .as_deref()
                .is_some_and(|expected| process_matches_binary(pid, expected) == Some(false))
    }

    /// 释放服务托管租约：清掉进程身份和描述文件。
    fn release_hosted_lease(&self) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.external_pid = None;
            inner.external_binary = None;
            inner.detached = false;
        }
        let _ = std::fs::remove_file(Self::descriptor_path(&self.work_dir));
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // 兜底防孤儿：最后一个管理器句柄丢弃（含 panic 路径）时收走内核进程。
        // 轻量交接中例外：内核已有意留给系统收养。
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopping = true;
            if inner.detached {
                return;
            }
        }
        self.kill_child();
    }
}

impl Shared {
    fn descriptor_path(work_dir: &Path) -> PathBuf {
        work_dir.join("core-descriptor.json")
    }

    /// 写轻量交接描述符（endpoint/port/secret/pid），下次 GUI 启动据此收养。
    /// 不获取 inner 锁，允许调用方在状态锁内完成原子交接。
    fn write_descriptor(
        &self,
        pid: u32,
        endpoint: &ControllerEndpoint,
        secret: &str,
        binary: &Path,
    ) -> Result<(), String> {
        let config_sha256 = self
            .config_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            .map(config_sha256);
        let record = serde_json::json!({
            "endpoint": endpoint,
            "port": endpoint.tcp_port().unwrap_or(0),
            "secret": secret,
            "pid": pid,
            "binary_path": binary.display().to_string(),
            "config_sha256": config_sha256,
        });
        // A restart must not see a truncated descriptor. Keep credentials private.
        let contents = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
        fs_perms::write_private(&Self::descriptor_path(&self.work_dir), &contents)
            .map_err(|e| e.to_string())
    }

    fn notify(&self, status: CoreStatus) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).status = status.clone();
        self.dispatch(&status);
    }

    /// 投递状态回调。回调可能等待 `core_op` 或 `lifecycle`，调用方不能持有这两把锁。
    fn dispatch(&self, status: &CoreStatus) {
        // A failure callback may be delayed while its child is being terminated.
        // Do not let it undo a newer stop/start transition.
        if self.inner.lock().unwrap_or_else(|e| e.into_inner()).status != *status {
            return;
        }
        // 回调可能等待 core_op，不能持注册锁调用。
        let callback = self
            .callback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(cb) = callback {
            cb(status);
        }
    }

    fn spawn_child(
        &self,
        previous: Option<u32>,
        port_reservation: Option<ReservedPort>,
    ) -> Result<Option<(u32, ControllerHandle)>, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.restartable(previous) {
            return Ok(None);
        }
        let mut handle = inner.controller.clone().ok_or("controller state missing")?;
        if previous.is_some() {
            // 崩溃自愈重拉视为新会话：推进 generation 并清理旧 socket 文件以便重新绑定。
            handle.generation = self.next_generation();
            handle.expected_pid = None;
            cleanup_unix_socket(&handle.endpoint);
            inner.controller = Some(handle.clone());
        }
        let config_path = self.work_dir.join("config.yaml");
        // 每次拉起（含崩溃自动重启）都重写配置：内容来自本次启动链的缓存，
        // 保证磁盘文件与当前管理的内核/引擎严格一致。
        {
            let cached = self.config_cache.lock().unwrap_or_else(|e| e.into_inner());
            let Some(content) = cached.as_ref() else {
                return Err("no config cached for this start chain".into());
            };
            fs_perms::write_private(&config_path, content.as_bytes())
                .map_err(|e| format!("write config: {e}"))?;
        }
        let mut cmd = crate::process::command(&self.binary_path);
        // 两内核 CLI 不同：mihomo `-d workdir -f config`；sing-box `run -D workdir -c config`
        if crate::engine::download::is_core_bin(&self.binary_path, "sing-box") {
            cmd.arg("run")
                .arg("-D")
                .arg(&self.work_dir)
                .arg("-c")
                .arg(&config_path);
        } else {
            cmd.arg("-d")
                .arg(&self.work_dir)
                .arg("-f")
                .arg(&config_path);
            #[cfg(windows)]
            if matches!(handle.endpoint, ControllerEndpoint::NamedPipe { .. }) {
                let sddl = current_user_pipe_sddl()
                    .ok_or("current user SID unavailable for named pipe SDDL")?;
                cmd.env("LISTEN_NAMEDPIPE_SDDL", sddl);
            }
        }
        // 内核输出落到文件：崩溃诊断（yaml 错误等）靠它，不再丢弃。
        let log_file = fs_perms::open_private_truncate(&self.work_dir.join("core-stdio.log"))
            .map_err(|e| format!("open core log: {e}"))?;
        let log_err = log_file
            .try_clone()
            .map_err(|e| format!("clone core log: {e}"))?;
        cmd.stdout(log_file).stderr(log_err);
        drop(port_reservation);
        let child = cmd.spawn().map_err(|e| format!("spawn core: {e}"))?;
        let pid = child.id();
        handle.expected_pid = Some(pid);
        inner.external_pid = None;
        inner.detached = false;
        inner.child = Some(child);
        inner.controller = Some(handle.clone());
        if let Err(error) =
            self.write_descriptor(pid, &handle.endpoint, &handle.secret, &self.binary_path)
        {
            eprintln!("could not persist core descriptor: {error}");
        }
        drop(inner);
        append_decision(
            &self.work_dir,
            &format!(
                "spawned: pid={pid} gen={} ctrl={} bin={} cfg_head={:?}",
                handle.generation,
                handle.endpoint.display_label(),
                self.binary_path.display(),
                std::fs::read_to_string(&config_path)
                    .map(|c| c.chars().take(40).collect::<String>())
                    .unwrap_or_default(),
            ),
        );
        Ok(Some((pid, handle)))
    }

    fn defer_reap(&self, child: Child) {
        let pending = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reaps
            .clone();
        let mut children = pending.lock().unwrap_or_else(|e| e.into_inner());
        let start_worker = children.is_empty();
        children.push(child);
        drop(children);
        if start_worker {
            crate::lifecycle::authorization::spawn_background(move || loop {
                {
                    let mut children = pending.lock().unwrap_or_else(|e| e.into_inner());
                    children.retain_mut(|child| match child.try_wait() {
                        Ok(Some(_)) => false,
                        Ok(None) => true,
                        Err(_error) => {
                            // An interrupted wait must retain ownership for the next tick.
                            #[cfg(unix)]
                            {
                                _error.raw_os_error() != Some(libc::ECHILD)
                            }
                            #[cfg(not(unix))]
                            {
                                true
                            }
                        }
                    });
                    if children.is_empty() {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            });
        }
    }

    fn kill_child(&self) -> bool {
        let (child, external) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let child = inner.child.take();
            let external = inner
                .external_pid
                .take()
                .map(|pid| (pid, inner.external_binary.take()));
            (child, external)
        };
        if child.is_some() && external.is_some() {
            // Both handles can linger across a service/local transition. Stop the
            // hosted lease first and the local child second; keep the descriptor
            // until both are confirmed so a failed half remains retryable.
            let external_stopped = self.terminate_inner(None, external, false);
            let child_stopped = self.terminate_inner(child, None, false);
            if external_stopped && child_stopped {
                self.clear_stopped();
            }
            return external_stopped && child_stopped;
        }
        self.terminate(child, external)
    }

    /// 终止已经从状态里取走的进程（`kill_child` 与启动失败收尾共用）。
    fn terminate(&self, child: Option<Child>, external: Option<(u32, Option<PathBuf>)>) -> bool {
        self.terminate_inner(child, external, true)
    }

    fn clear_stopped(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.detached = false;
        let _ = std::fs::remove_file(Self::descriptor_path(&self.work_dir));
    }

    fn terminate_inner(
        &self,
        child: Option<Child>,
        external: Option<(u32, Option<PathBuf>)>,
        remove_descriptor: bool,
    ) -> bool {
        let stopped = if let Some(mut child) = child {
            let pid = child.id();
            #[cfg(unix)]
            let mut exited = || child.try_wait().is_ok_and(|status| status.is_some());
            #[cfg(unix)]
            let outcome = terminate_unix(pid, &mut exited, || true, TERM_GRACE);
            #[cfg(target_os = "macos")]
            let mut outcome = outcome;
            #[cfg(not(unix))]
            let gone = {
                let _ = child.kill();
                let mut exited = || child.try_wait().is_ok_and(|status| status.is_some());
                wait_for_exit(&mut exited, KILL_GRACE)
            };
            #[cfg(target_os = "macos")]
            if outcome == StopOutcome::PermissionDenied {
                if let Some(admin) = process_start(pid)
                    .and_then(|started| escalate_admin_stop(pid, &self.binary_path, &started))
                {
                    outcome = if wait_for_exit(&mut exited, KILL_GRACE) {
                        admin
                    } else {
                        StopOutcome::Unconfirmed
                    };
                }
            }
            #[cfg(unix)]
            let gone = outcome.confirmed();
            #[cfg(unix)]
            append_decision(
                &self.work_dir,
                &format!("core stop: pid={pid} outcome={outcome:?}"),
            );
            if gone {
                let _ = child.wait();
                true
            } else {
                // Preserve enough identity to retry safely. Keep the child
                // handle in the reaper set: if the process exits on its own
                // later, the background reaper collects it instead of leaving a
                // zombie until GUI exit（#560）.
                self.defer_reap(child);
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.external_pid = Some(pid);
                inner.external_binary = Some(self.binary_path.clone());
                inner.detached = false;
                false
            }
        } else if let Some((pid, binary)) = external {
            #[cfg(target_os = "linux")]
            let stopped = if crate::network::linux_service::managed_pid() == Some(pid) {
                match crate::network::linux_service::stop_core() {
                    Ok(stopped) => stopped,
                    Err(error) => {
                        eprintln!("Linux service cleanup failed: {error}");
                        false
                    }
                }
            } else {
                kill_external_checked(pid, binary.as_deref(), Some(&self.work_dir))
            };
            #[cfg(not(target_os = "linux"))]
            let stopped = kill_external_checked(pid, binary.as_deref(), Some(&self.work_dir));
            if !stopped {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.external_pid = Some(pid);
                inner.external_binary = binary;
                inner.detached = false;
            }
            stopped
        } else {
            true
        };

        if stopped {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.detached = false;
            if remove_descriptor {
                let _ = std::fs::remove_file(Self::descriptor_path(&self.work_dir));
            }
        }
        stopped
    }
}

#[derive(Clone)]
pub struct CoreManager {
    shared: Arc<Shared>,
}
impl CoreManager {
    pub fn new(binary_path: PathBuf, work_dir: PathBuf) -> Self {
        Self {
            shared: Arc::new(Shared {
                binary_path,
                work_dir,
                opts: Mutex::new(CoreOptions::default()),
                callback: Mutex::new(None),
                lifecycle: Mutex::new(()),
                config_cache: Mutex::new(None),
                generation: AtomicU64::new(0),
                #[cfg(test)]
                service_stop_hook: Mutex::new(None),
                inner: Mutex::new(Inner {
                    child: None,
                    status: CoreStatus::Stopped,
                    stopping: false,
                    restarts: VecDeque::new(),
                    #[cfg(target_os = "macos")]
                    tun_health_restart: None,
                    controller: None,
                    detached: false,
                    restart_suspended: false,
                    external_pid: None,
                    external_binary: None,
                    reaps: Arc::default(),
                }),
            }),
        }
    }

    /// 这次崩溃已由安全模式接管：暂停按原配置的自动重启，由安全模式流程做
    /// 那一次重启。下一次显式启动（`start_attempt`）清除。
    pub fn suspend_auto_restart(&self) {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .restart_suspended = true;
    }

    /// 测试专用注入口（#564）：CoreOptions 字段生产路径全被消费
    /// （就绪超时/重启窗口/GeoIP 预取），但设置页从未暴露可调入口——
    /// 生产恒用 Default。改为 cfg(test) 消除「伪装成可暴露设置项」的
    /// 挂账；真要暴露时再把入口接到设置页。
    #[cfg(test)]
    pub fn set_options(&self, opts: CoreOptions) {
        *self.shared.opts.lock().unwrap_or_else(|e| e.into_inner()) = opts;
    }

    #[cfg(test)]
    fn set_service_stop_hook(&self, hook: impl Fn() -> Result<(), String> + Send + Sync + 'static) {
        *self
            .shared
            .service_stop_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
    }

    pub fn set_callback(&self, cb: Callback) {
        *self
            .shared
            .callback
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    pub fn status(&self) -> CoreStatus {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .clone()
    }

    /// 当前控制器会话句柄（endpoint, secret, generation）。
    pub fn controller(&self) -> Option<ControllerHandle> {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .controller
            .clone()
    }

    pub fn current_generation(&self) -> u64 {
        self.shared.current_generation()
    }

    pub fn is_current_generation(&self, generation: u64) -> bool {
        self.shared.is_current_generation(generation)
    }

    /// 内核二进制路径（诊断与版本查询用）。
    pub fn binary_path(&self) -> PathBuf {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .external_binary
            .clone()
            .unwrap_or_else(|| self.shared.binary_path.clone())
    }

    /// 本次启动链的最终配置内容（当前出口解析等用途）；未启动过返回 None。
    pub fn current_config(&self) -> Option<String> {
        self.shared
            .config_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 本次启动使用的配置文件。热重载必须写回这个路径，内核才认。
    pub fn config_path(&self) -> PathBuf {
        self.shared.work_dir.join("config.yaml")
    }

    /// 覆盖配置文件，不更新崩溃重启用的缓存。
    /// 热重载成功后才调用 `replace_cached_config`，失败时缓存仍是旧内容。
    pub fn write_config_file(&self, content: &str) -> Result<(), String> {
        fs_perms::write_private(&self.config_path(), content.as_bytes())
            .map_err(|e| format!("write config: {e}"))
    }

    pub fn replace_cached_config(&self, content: String) {
        *self
            .shared
            .config_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(content);
        let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(pid), Some(handle)) = (
            inner
                .child
                .as_ref()
                .map(|child| child.id())
                .or(inner.external_pid),
            inner.controller.as_ref(),
        ) {
            let binary = inner
                .external_binary
                .as_deref()
                .unwrap_or(&self.shared.binary_path);
            if let Err(error) =
                self.shared
                    .write_descriptor(pid, &handle.endpoint, &handle.secret, binary)
            {
                eprintln!("could not persist updated core descriptor: {error}");
            }
        }
    }

    /// 启动链决策日志（独立文件 core-decision.log），排查引擎切换竞态。
    pub fn log_decision(&self, line: &str) {
        append_decision(&self.shared.work_dir, line);
    }

    /// 当前内核 PID，包括收养或服务托管的进程。
    pub fn pid(&self) -> Option<u32> {
        let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.child.as_ref().map(|c| c.id()).or(inner.external_pid)
    }
}

/// 串行化 core-decision.log 的「查大小 → 裁剪 → 追加」：启动链可能同时
/// 从多个线程记录决策，不能让旧句柄在裁剪后把旧内容写回。
static DECISION_LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 启动链决策日志：独立追加文件，spawn 的日志截断碰不到它。
/// 每行带 epoch 毫秒，用于离线还原「谁在什么时候用哪个二进制/配置启动」。
pub fn append_decision(work_dir: &std::path::Path, line: &str) {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let entry = format!("{ms} {line}\n");
    let _serial = DECISION_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = fs_perms::append_private_log_capped(
        &work_dir.join("core-decision.log"),
        entry.as_bytes(),
        512 * 1024,
    );
}

fn append_core_log(work_dir: &std::path::Path, line: &str) {
    use std::io::Write;
    if let Ok(mut f) = fs_perms::open_private_append(&work_dir.join("core-stdio.log")) {
        let _ = writeln!(f, "[crossbow] {line}");
    }
}

/// 测试辅助：分配一个空闲 TCP 端口（生产代码请使用 `endpoint::reserve_tcp_port`）。
#[cfg(test)]
pub fn free_port() -> Option<u16> {
    let l = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    l.local_addr().ok().map(|a| a.port())
}

mod endpoint;
mod geo;
mod lifecycle;
mod proc;
mod process;
mod tun;
mod watch;

#[allow(unused_imports)]
use endpoint::*;

#[allow(unused_imports)]
pub use geo::GEO_FILES;
#[allow(unused_imports)]
use geo::*;
#[allow(unused_imports)]
use proc::*;
#[cfg(target_os = "macos")]
#[allow(unused_imports)]
pub(crate) use proc::{
    escape_applescript_string, privileged_shell_script, process_matches_binary, shell_quote,
};
#[allow(unused_imports)]
pub(crate) use proc::{is_crossbow_gui_path, pid_is_alive, pid_is_crossbow_gui};
#[allow(unused_imports)]
use process::*;
#[cfg(target_os = "macos")]
pub(crate) use tun::tun_route_diagnostics;
#[allow(unused_imports)]
use tun::*;
#[cfg(target_os = "macos")]
pub(crate) use watch::retained_controller_ready;
#[allow(unused_imports)]
use watch::*;

#[cfg(test)]
pub(crate) mod tests;
