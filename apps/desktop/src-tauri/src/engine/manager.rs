//! 内核 sidecar 生命周期管理：启动、就绪探测、停止、崩溃自动重启。
//!
//! 刻意不依赖 Tauri，便于直接单元测试与集成测试（真实内核冒烟）。
//! 平台注意：Windows 下 spawn 需带 CREATE_NO_WINDOW，避免 GUI 进程闪控制台。

use std::collections::VecDeque;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Child;
#[cfg(test)]
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbow_core::{apply_runtime, RuntimeConfig};
use serde::Serialize;
use uuid::Uuid;

use crate::platform::fs_perms;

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
    /// (port, secret)
    controller: Option<(u16, String)>,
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
    /// 测试注入服务停止。生产构建不带这个钩子，避免测试替身进入发布二进制。
    #[cfg(test)]
    service_stop_hook: Mutex<Option<ServiceStopHook>>,
}

/// 服务托管启动的进程拉起器（Windows/Linux TUN 路径注入）。
pub(crate) type CoreSpawner = Box<dyn FnOnce(&Path, &Path) -> Result<u32, String> + Send>;
/// 测试注入的服务停止钩子。
#[cfg(test)]
type ServiceStopHook = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

impl Shared {
    fn external_start_is_current(&self, pid: u32, probe: &ControllerProbe) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        !inner.stopping
            && inner.external_pid == Some(pid)
            && inner
                .controller
                .as_ref()
                .is_some_and(|(port, secret)| *port == probe.port && secret == &probe.secret)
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

    /// 写轻量交接描述符（port/secret/pid），下次 GUI 启动据此收养。
    /// 不获取 inner 锁，允许调用方在状态锁内完成原子交接。
    fn write_descriptor(
        &self,
        pid: u32,
        port: u16,
        secret: &str,
        binary: &Path,
    ) -> Result<(), String> {
        let record = serde_json::json!({
            "port": port, "secret": secret, "pid": pid,
            "binary_path": binary.display().to_string(),
            "config": self.config_cache.lock().unwrap_or_else(|e| e.into_inner()).clone(),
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

    fn spawn_child(&self, previous: Option<u32>) -> Result<Option<(u32, u16, String)>, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.restartable(previous) {
            return Ok(None);
        }
        let (port, secret) = inner.controller.clone().ok_or("controller state missing")?;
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
        }
        // 内核输出落到文件：崩溃诊断（yaml 错误等）靠它，不再丢弃。
        let log_file = fs_perms::open_private_truncate(&self.work_dir.join("core-stdio.log"))
            .map_err(|e| format!("open core log: {e}"))?;
        let log_err = log_file
            .try_clone()
            .map_err(|e| format!("clone core log: {e}"))?;
        cmd.stdout(log_file).stderr(log_err);
        let child = cmd.spawn().map_err(|e| format!("spawn core: {e}"))?;
        let pid = child.id();
        inner.external_pid = None;
        inner.detached = false;
        inner.child = Some(child);
        if let Err(error) = self.write_descriptor(pid, port, &secret, &self.binary_path) {
            eprintln!("could not persist core descriptor: {error}");
        }
        drop(inner);
        append_decision(
            &self.work_dir,
            &format!(
                "spawned: pid={pid} bin={} cfg_head={:?}",
                self.binary_path.display(),
                std::fs::read_to_string(&config_path)
                    .map(|c| c.chars().take(40).collect::<String>())
                    .unwrap_or_default(),
            ),
        );
        Ok(Some((pid, port, secret)))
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

    /// 当前控制器 (port, secret)；S3 的 traffic/logs WS 订阅会用到。
    pub fn controller(&self) -> Option<(u16, String)> {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .controller
            .clone()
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
        if let (Some(pid), Some((port, secret))) = (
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
            if let Err(error) = self.shared.write_descriptor(pid, *port, secret, binary) {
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

    /// 测试保留旧的字符串错误接口；生产启动链使用结构化错误。
    #[cfg(test)]
    pub fn start(&self, base_config: &str, engine_rt: &RuntimeConfig) -> Result<(), String> {
        self.start_checked(base_config, engine_rt)
            .map_err(|error| error.message)
    }

    pub(crate) fn start_checked(
        &self,
        base_config: &str,
        engine_rt: &RuntimeConfig,
    ) -> Result<(), CoreStartError> {
        self.start_internal(base_config, engine_rt, None)
    }

    /// 测试保留旧的字符串错误接口；服务托管生产链走 checked 变体。
    #[cfg(test)]
    pub fn start_with_spawner(
        &self,
        base_config: &str,
        engine_rt: &RuntimeConfig,
        spawner: CoreSpawner,
    ) -> Result<(), String> {
        self.start_with_spawner_checked(base_config, engine_rt, spawner)
            .map_err(|error| error.message)
    }

    /// 服务托管只替换进程拉起方式；端口检查、就绪探测与错误分类复用常规启动链。
    #[cfg(any(windows, target_os = "linux", test))]
    pub(crate) fn start_with_spawner_checked(
        &self,
        base_config: &str,
        engine_rt: &RuntimeConfig,
        spawner: CoreSpawner,
    ) -> Result<(), CoreStartError> {
        self.start_internal(base_config, engine_rt, Some(spawner))
    }

    fn start_internal(
        &self,
        base_config: &str,
        engine_rt: &RuntimeConfig,
        spawner: Option<CoreSpawner>,
    ) -> Result<(), CoreStartError> {
        let _lifecycle = self
            .shared
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let result = self.start_attempt(base_config, engine_rt, spawner);
        if let Err(error) = &result {
            if self.status() == CoreStatus::Starting {
                self.shared
                    .notify(CoreStatus::Crashed(error.message.clone()));
            }
        }
        result
    }

    fn start_attempt(
        &self,
        base_config: &str,
        engine_rt: &RuntimeConfig,
        spawner: Option<CoreSpawner>,
    ) -> Result<(), CoreStartError> {
        // 上一次尝试还在探测中（Starting）：先收掉再启动，避免新配置写入后
        // 被旧探测超时路径误杀/误报。
        if self.status() == CoreStatus::Starting && !self.stop_locked() {
            return Err(crate::tr_msg(
                "无法确认上一次启动的内核已退出，已中止新启动",
                "Could not verify that the previous core exited; aborted new start",
            )
            .into());
        }
        if !matches!(self.status(), CoreStatus::Stopped | CoreStatus::Crashed(_)) {
            return Err(format!("core is {:?}, stop it first", self.status()).into());
        }
        if !self.shared.binary_path.exists() {
            let msg = format!(
                "core binary not found: {}",
                self.shared.binary_path.display()
            );
            self.shared.notify(CoreStatus::Crashed(msg.clone()));
            return Err(msg.into());
        }
        // 服务托管租约必须先请服务停。kill_child 对没有身份的活 PID 会直接拒绝，
        // 如果写在服务停止前面，SYSTEM 内核会把后续启动永久卡住（#343）。
        if let Err(msg) = self.shared.release_hosted_before_kill() {
            self.shared.notify(CoreStatus::Crashed(msg.clone()));
            return Err(msg.into());
        }
        let has_tracked_process = {
            let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.child.is_some() || inner.external_pid.is_some()
        };
        if has_tracked_process && !self.shared.kill_child() {
            let msg = crate::engine::restart::restart_blocked().to_string();
            self.shared.notify(CoreStatus::Crashed(msg.clone()));
            return Err(msg.into());
        }
        // 外部（上一实例轻量交接的）内核还活着：先收掉，避免端口冲突。
        // 先解除收养角色再杀，收养监视线程看到角色已换就静默退场，不会误报；
        // 杀失败保留描述文件并中止启动，避免无登记孤儿内核抢端口。
        if let Some(descriptor) = Shared::read_descriptor(&self.shared.work_dir) {
            {
                let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.external_pid == Some(descriptor.pid) {
                    inner.external_pid = None;
                    inner.external_binary = None;
                    inner.detached = false;
                }
            }
            // Windows SYSTEM 内核 GUI 杀不动：先请服务停（服务没托管它时
            // 回 Err，照常走常规 kill_external——普通内核路径不变）
            #[cfg(target_os = "windows")]
            let stopped_via_service = self.shared.request_service_stop().is_ok();
            #[cfg(not(target_os = "windows"))]
            let stopped_via_service = false;
            if !stopped_via_service
                && !kill_external_checked(
                    descriptor.pid,
                    descriptor.binary_path.as_deref(),
                    Some(&self.shared.work_dir),
                )
            {
                let msg = crate::trf!(
                    "无法确认旧内核进程 {} 已退出；描述文件已保留，请关闭旧内核后重试",
                    "Could not verify that previous core process {} exited; descriptor preserved, close it and retry",
                    descriptor.pid
                );
                self.shared.notify(CoreStatus::Crashed(msg.clone()));
                return Err(msg.into());
            }
            let _ = std::fs::remove_file(Shared::descriptor_path(&self.shared.work_dir));
        }
        crossbow_core::secure_write::ensure_private_dir(&self.shared.work_dir)
            .map_err(|e| e.to_string())?;

        // Port handover is part of startup too. A privileged macOS listener can
        // leave cross-UID TIME_WAIT sockets for ~60s after confirmed process exit.
        self.shared.notify(CoreStatus::Starting);

        // 混合端口预检：被其他程序占用（常见：Clash Verge 等代理同端口）时，
        // sing-box 会 FATAL 退出、mihomo 静默失去代理能力——直接给出可操作的错误。
        // 常见占用者其实是本应用自己的残留内核（TUN root 内核 EPERM 杀不掉）：
        // 先按可执行路径识别并清理（root 走管理员补杀），重试一次，仍失败才报错。
        let address = if engine_rt.allow_lan {
            SocketAddr::from(([0, 0, 0, 0], engine_rt.mixed_port))
        } else {
            SocketAddr::from(([127, 0, 0, 1], engine_rt.mixed_port))
        };
        let try_bind = || check_mixed_port_available(address);
        if wait_for_mixed_port(&try_bind, Duration::from_secs(5)).is_err() {
            let candidates =
                core_binary_candidates(&self.shared.binary_path, &self.shared.work_dir);
            let mut note = String::new();
            let mut stop_failed = false;
            for (pid, path) in find_leftover_core_pids(&candidates) {
                if kill_external_checked(pid, Some(&path), Some(&self.shared.work_dir)) {
                    note.push_str(&crate::trf!(
                        "已清理本应用残留内核 pid={pid}（{}）；",
                        "Cleaned up leftover core pid={pid} ({}); ",
                        path.display()
                    ));
                } else {
                    stop_failed = true;
                    note.push_str(&crate::trf!(
                        "残留内核 pid={pid}（{}）清理失败（可能取消了管理员授权）；",
                        "Failed to clean up leftover core pid={pid} ({}) (admin authorization may have been canceled); ",
                        path.display()
                    ));
                }
            }
            // Root-owned Crossbow kernels may be invisible to process enumeration.
            // The privileged fallback only targets this app's own binary paths.
            if wait_for_mixed_port(&try_bind, Duration::from_secs(5)).is_err()
                && port_has_listener(address)
                && !stop_failed
                && escalate_clear_port(engine_rt.mixed_port, &candidates, &self.shared.work_dir)
            {
                note.push_str(crate::tr_msg(
                    "已通过管理员权限清理端口上的残留内核；",
                    "Cleaned up leftover core holding the port with admin privileges; ",
                ));
            }
            // Windows：卸载流程不杀内核子进程，旧安装的内核可能常驻占端口。
            // netstat 定位监听者后，只清理能通过 #560 持句柄验证、确认属于
            // 本应用候选路径的内核；第三方 mihomo.exe/sing-box.exe 或无法
            // 校验的进程绝不终止（用户拍板：不误杀外部核心）。
            #[cfg(target_os = "windows")]
            if wait_for_mixed_port(&try_bind, Duration::from_secs(5)).is_err() {
                for (pid, image) in windows_port_listeners(engine_rt.mixed_port) {
                    let display = if image.is_empty() {
                        "unknown"
                    } else {
                        image.as_str()
                    };
                    match terminate_matching_candidates(
                        pid,
                        &image,
                        &candidates,
                        &terminate_verified_process,
                    ) {
                        CandidateTermination::Terminated => note.push_str(&crate::trf!(
                            "已清理本应用残留内核 {display}（pid={pid}）；",
                            "Cleaned up leftover core {display} (pid={pid}); "
                        )),
                        CandidateTermination::AlreadyGone => {}
                        CandidateTermination::Unverified => note.push_str(&crate::trf!(
                            "端口占用进程 {display}（pid={pid}）未能验证为本应用内核，已跳过清理；",
                            "Port holder {display} (pid={pid}) could not be verified as a Crossbow core; skipped; "
                        )),
                        CandidateTermination::External => note.push_str(&crate::trf!(
                            "端口被外部进程 {display}（pid={pid}）占用，非本应用内核已跳过清理；",
                            "Port held by external process {display} (pid={pid}); not a Crossbow core, skipped; "
                        )),
                    }
                }
            }
            // After a TUN core exits, accepted macOS sockets can keep this
            // address unavailable briefly even though no process is listening.
            // Wait for that handover instead of reporting a false conflict.
            let handover_wait = if port_has_listener(address) {
                Duration::from_secs(5)
            } else {
                Duration::from_secs(if cfg!(target_os = "macos") { 75 } else { 30 })
            };
            if let Err(e) = wait_for_mixed_port(&try_bind, handover_wait) {
                let listeners = port_listeners_via_lsof(engine_rt.mixed_port);
                for (pid, cmd) in &listeners {
                    note.push_str(&crate::trf!(
                        "占用者 pid={pid}（{cmd}）；",
                        "Occupied by pid={pid} ({cmd}); "
                    ));
                }
                let message = crate::trf!(
                    "混合端口 {} 无法绑定（{e}）。{note}若仍失败：请更换本应用的混合端口，或退出占用该端口的程序",
                    "Mixed port {} cannot bind ({e}). {note}If this persists, change the mixed port or quit the app using it",
                    engine_rt.mixed_port
                );
                self.shared.notify(CoreStatus::Crashed(message.clone()));
                return Err(CoreStartError::port_unavailable(
                    engine_rt.mixed_port,
                    message,
                ));
            }
        }
        // controller 端口避开 mixed，避免自相争抢
        let mut port = free_port().ok_or("no free port for controller")?;
        while port == engine_rt.mixed_port {
            port = free_port().ok_or("no free port for controller")?;
        }
        let secret = Uuid::new_v4().simple().to_string();
        let rt = RuntimeConfig {
            controller_port: port,
            controller_secret: secret.clone(),
            ..engine_rt.clone()
        };
        let mut final_config = apply_runtime(base_config, &rt)?;
        let ensure_geo = self
            .shared
            .opts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ensure_geo_files;
        if ensure_geo && rt.engine == crossbow_core::Engine::SingBox {
            final_config = match crate::engine::srs::prepare_singbox_rule_sets(
                &self.shared.work_dir,
                &final_config,
            ) {
                Ok(localized) => localized,
                Err(error) => {
                    let msg = crate::trf!(
                        "sing-box 规则集准备失败：{error}",
                        "Failed to prepare sing-box rule-sets: {error}"
                    );
                    self.shared.notify(CoreStatus::Crashed(msg.clone()));
                    return Err(msg.into());
                }
            };
        }
        // 配置随启动链缓存：崩溃自动重启也重写文件，杜绝旧内核配新配置
        *self
            .shared
            .config_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(final_config.clone());
        append_decision(
            &self.shared.work_dir,
            &format!(
                "start: bin={} engine={:?} mixed={} ctrl={} cfg_head={:?}",
                self.shared.binary_path.display(),
                rt.engine,
                rt.mixed_port,
                port,
                final_config.chars().take(48).collect::<String>(),
            ),
        );

        {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopping = false;
            inner.controller = Some((port, secret.clone()));
            inner.restarts.clear();
            // 显式启动换了一份配置：上一次崩溃留下的自动重启暂停到此为止。
            inner.restart_suspended = false;
        }
        match spawner {
            None => spawn_and_watch(self.shared.clone(), None),
            Some(spawner) => {
                // 与 spawn_child 相同约定：配置写盘 + 日志路径，交给服务拉起
                let config_path = self.shared.work_dir.join("config.yaml");
                fs_perms::write_private(&config_path, final_config.as_bytes())
                    .map_err(|e| format!("write config: {e}"))?;
                let log_path = self.shared.work_dir.join("core-stdio.log");
                self.shared.notify(CoreStatus::Starting);
                let pid = match spawner(&config_path, &log_path) {
                    Ok(pid) => pid,
                    Err(error) => {
                        self.shared.notify(CoreStatus::Crashed(crate::trf!(
                            "服务拉起内核失败：{error}",
                            "Failed to launch core via service: {error}"
                        )));
                        return Err(error.into());
                    }
                };
                // 描述文件必须记服务实际拉起的二进制。记成界面选中的另一份内核时，
                // 下次收养会把仍在运行的 SYSTEM 进程当成已经退出。
                #[cfg(windows)]
                let actual_binary = crate::service_client::pinned_core_path()
                    .unwrap_or_else(|_| self.shared.binary_path.clone());
                #[cfg(target_os = "linux")]
                let actual_binary = crate::network::linux_service::binary_path();
                #[cfg(not(any(windows, target_os = "linux")))]
                let actual_binary = self.shared.binary_path.clone();
                {
                    let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.external_pid = Some(pid);
                    inner.detached = true;
                    inner.external_binary = Some(actual_binary.clone());
                }
                if let Err(error) = self
                    .shared
                    .write_descriptor(pid, port, &secret, &actual_binary)
                {
                    eprintln!("could not persist core descriptor: {error}");
                }
                // SYSTEM 内核归服务管理，这里只探测置 Running（无子进程句柄
                // 可监视；死亡可感知性由 #20 健康监测的控制器探测兜底）
                let shared = self.shared.clone();
                crate::lifecycle::authorization::spawn_background(move || {
                    probe_external_core(shared, pid, port, secret);
                });
                #[cfg(target_os = "linux")]
                watch_linux_service(self.shared.clone(), pid);
            }
        }
        Ok(())
    }

    /// 启动时收养上一实例轻量交接的内核：探测通过则标记为运行中的外部实例。
    /// `on_death` 在被收养内核意外死亡时执行一次（#518 受控重建）。
    pub fn adopt_external(&self, on_death: impl Fn() + Send + 'static) -> bool {
        let Some(d) = Shared::read_descriptor(&self.shared.work_dir) else {
            return false;
        };
        // A malformed descriptor must never turn into libc::kill(0) or an
        // overflowing negative pid; PID 0 is a process group, not a core.
        if d.pid == 0 || (cfg!(unix) && d.pid > i32::MAX as u32) {
            return false;
        }
        // A Linux TUN lease ends with its owning GUI connection. Never adopt
        // that capability-bearing process as an ordinary detached core.
        #[cfg(target_os = "linux")]
        if d.binary_path.as_ref() == Some(&crate::network::linux_service::binary_path()) {
            return false;
        }
        // Do not block GUI startup probing a descriptor whose process already exited
        // or whose PID was reused by a different binary.
        let gone = || {
            !pid_is_alive(d.pid)
                || d.binary_path
                    .as_ref()
                    .is_some_and(|path| process_matches_binary(d.pid, path) == Some(false))
        };
        if gone() {
            let _ = std::fs::remove_file(Shared::descriptor_path(&self.shared.work_dir));
            return false;
        }
        let probe = ControllerProbe {
            port: d.port,
            secret: d.secret.clone(),
        };
        let timeout = if cfg!(windows) {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(15)
        };
        if !probe.wait_ready(timeout, || false, gone) {
            if kill_external_checked(d.pid, d.binary_path.as_deref(), Some(&self.shared.work_dir)) {
                let _ = std::fs::remove_file(Shared::descriptor_path(&self.shared.work_dir));
            }
            return false;
        }
        // Only reuse a snapshot persisted after a successful start/reload and
        // still matching the disk file. Legacy/changed files remain uncached,
        // so rollback never guesses which configuration the live process uses.
        let config = d.verified_config(&self.config_path());
        *self
            .shared
            .config_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = config;
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopping = false;
        inner.detached = true;
        inner.external_pid = Some(d.pid);
        inner.external_binary = d.binary_path.clone();
        inner.controller = Some((d.port, d.secret));
        inner.status = CoreStatus::Running;
        drop(inner);
        // 收养内核没有子进程句柄：死亡无人知晓，状态会永远停在「运行中」，
        // 系统代理守护也不会触发。起 pid 监视线程补上（身份比对防 pid 复用）。
        #[cfg(any(unix, windows))]
        if let Some(path) = d.binary_path.clone() {
            watch_external(self.shared.clone(), d.pid, path, on_death);
        }
        true
    }

    /// Run under the desktop instance lock, after attempting adoption and before
    /// starting a new core. A remaining descriptor can still point to a writer.
    pub(crate) fn trim_startup_log(&self) {
        let work_dir = &self.shared.work_dir;
        if Shared::descriptor_path(work_dir)
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            let _ = fs_perms::trim_private_log(&work_dir.join("core-stdio.log"));
        }
    }

    /// Persist a complete handoff before detaching. Failure leaves ownership
    /// intact so an unsuccessful update cannot orphan a live core.
    pub fn prepare_handoff(&self) -> Result<Option<u32>, String> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.status != CoreStatus::Running {
            if inner.child.is_some() || inner.external_pid.is_some() {
                return Err(crate::tr_msg(
                    "内核尚未就绪，无法安全交接；请稍后重试更新",
                    "Core is not ready for safe handoff; retry the update shortly",
                )
                .into());
            }
            return Ok(None);
        }
        let pid = inner
            .child
            .as_ref()
            .map(|child| child.id())
            .or(inner.external_pid)
            .ok_or(crate::tr_msg(
                "运行中的内核缺少进程信息，无法安全交接",
                "Running core is missing process info for safe handoff",
            ))?;
        let (port, secret) = inner.controller.as_ref().ok_or(crate::tr_msg(
            "内核缺少控制器信息，无法安全交接",
            "Core is missing controller info for safe handoff",
        ))?;
        let binary = inner
            .external_binary
            .as_deref()
            .unwrap_or(&self.shared.binary_path);
        self.shared
            .write_descriptor(pid, *port, secret, binary)
            .map_err(|error| {
                crate::trf!(
                    "保存内核交接信息失败：{error}",
                    "Failed to save core handoff info: {error}"
                )
            })?;
        inner.detached = true;
        Ok(Some(pid))
    }

    /// 轻量关窗与自动更新共用同一交接协议。
    pub fn detach(&self) -> Option<u32> {
        self.prepare_handoff().ok().flatten()
    }

    /// 主窗口回来（或交接被取消）后恢复对本进程子进程内核的管理。`detach` 只在
    /// 没有窗口期间成立；此后崩溃自愈、优雅重启和 TUN 自检必须照常工作。
    /// 收养的外部内核与服务托管内核没有子进程句柄，交接标志保持原样。
    pub fn resume_ownership(&self) {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.child.is_some() {
            inner.detached = false;
        }
    }

    /// 退出失败时重新接管仍存活的内核，让用户可以继续使用或重试退出。
    pub fn stop_for_exit(&self) -> bool {
        let _lifecycle = self
            .shared
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let controller = self.controller();
        if self.stop_locked() {
            return true;
        }
        self.resume_after_failed_stop(controller);
        false
    }

    /// 调用方已持有 lifecycle；只探测原进程，不再停止或授权。
    fn resume_after_failed_stop(&self, controller: Option<(u16, String)>) {
        let Some((port, secret)) = controller else {
            return;
        };
        let (pid, binary) = {
            let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pid) = inner.external_pid else {
                return;
            };
            let Some(binary) = inner.external_binary.clone() else {
                // 服务租约缺少身份时保留原状，不能伪造二进制身份。
                return;
            };
            (pid, binary)
        };
        let gone = || !pid_is_alive(pid) || process_matches_binary(pid, &binary) == Some(false);
        let probe = ControllerProbe {
            port,
            secret: secret.clone(),
        };
        if !probe.wait_ready(Duration::from_secs(2), || false, gone) {
            return;
        }
        {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.external_pid != Some(pid) {
                return;
            }
            inner.controller = Some((port, secret));
            inner.stopping = false;
            inner.detached = false;
        }
        self.shared.notify(CoreStatus::Running);
        #[cfg(any(unix, windows))]
        // TUN 提权内核的死亡重建涉及 osascript 授权，不在后台自动执行：
        // 这里只上报 Crashed 与还原守护，恢复交给用户手动开关（#518）。
        watch_external(self.shared.clone(), pid, binary, || {});
    }

    /// 优雅停止：标记后杀进程，watch 线程随之退出。
    /// 健康检查触发的内核优雅重启信号（#350）：SIGTERM 不收走句柄、
    /// 不置 stopping——watch 循环检测退出后按崩溃自动重启拉起新内核
    /// （TUN 路由由 mihomo 退出钩子恢复）。复用 tun_health_restart
    /// 15 分钟节流，与 60s 自检共享，避免双重重启竞速。
    #[cfg(unix)]
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub fn signal_graceful_restart(&self) -> bool {
        let outcome = {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopping || inner.detached {
                return false;
            }
            let Some(child) = inner.child.as_mut() else {
                return false;
            };
            // try_wait 也覆盖 watch 线程已 reap 的退出
            if !matches!(child.try_wait(), Ok(None)) {
                return false;
            }
            let pid = child.id();
            let result = signal_pid(pid, libc::SIGTERM);
            if result.is_ok() {
                // tun_health_restart 仅 macOS 存在（gvisor 栈僵死节流）；
                // Linux 上信号天然不发（服务承载内核无 child 句柄）。
                #[cfg(target_os = "macos")]
                {
                    inner.tun_health_restart = Some((pid, Instant::now()));
                }
                let _ = pid;
            }
            result
        };
        match outcome {
            Ok(()) => true,
            Err(error) => {
                eprintln!("core graceful restart signal failed: {error}");
                false
            }
        }
    }

    pub fn stop(&self) -> bool {
        let _lifecycle = self
            .shared
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.stop_locked()
    }

    /// 调用方已持有 lifecycle；启动替换 Starting 批次时也走同一条停止路径。
    fn stop_locked(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.shared
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopping = true;
        }
        #[cfg(target_os = "linux")]
        match crate::network::linux_service::stop_core() {
            Ok(true) => return self.finish_hosted_stop(),
            Ok(false) => {}
            Err(error) => {
                self.shared.notify(CoreStatus::Crashed(crate::trf!(
                    "Linux TUN 清理失败：{error}",
                    "Linux TUN cleanup failed: {error}"
                )));
                return false;
            }
        }
        // Windows TUN 内核以 SYSTEM 运行，GUI 杀不动：先请服务停
        #[cfg(any(target_os = "windows", test))]
        if self.shared.request_service_stop().is_ok() {
            return self.finish_hosted_stop();
        }
        self.stop_tracked()
    }

    /// 服务已回复停止成功。回复成功不等于被跟踪的进程已经退出（服务停掉的可能
    /// 是另一份内核）：确认退出才释放租约。还在运行就保留租约，交给
    /// `stop_tracked` 确认，它终止不了时保留进程描述并如实报告。本地子进程照常收走。
    #[cfg(any(windows, target_os = "linux", test))]
    fn finish_hosted_stop(&self) -> bool {
        if self.shared.hosted_process_exited() {
            self.shared.release_hosted_lease();
        }
        self.stop_tracked()
    }

    /// 终止仍被跟踪的进程，确认退出才算停止。
    fn stop_tracked(&self) -> bool {
        {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopping = true;
            inner.controller = None;
            inner.detached = false;
        }
        let stopped = self.shared.kill_child();
        if stopped {
            self.shared.notify(CoreStatus::Stopped);
        } else {
            self.shared.notify(CoreStatus::Crashed(
                crate::tr_msg(
                    "无法确认内核进程已退出；已保留进程描述以便重试停止",
                    "Could not verify core process exit; descriptor preserved for retry",
                )
                .into(),
            ));
        }
        stopped
    }
}

/// Probe the same address the core will use. macOS needs SO_REUSEADDR when a
/// previous listener has just exited but its accepted connections linger.
fn check_mixed_port_available(address: SocketAddr) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        socket.set_reuse_address(true)?;
        socket.bind(&address.into())?;
        socket.listen(1)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        TcpListener::bind(address).map(|_| ())
    }
}

fn wait_for_mixed_port(
    probe: &impl Fn() -> std::io::Result<()>,
    timeout: Duration,
) -> std::io::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut result = probe();
    while result.is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        result = probe();
    }
    result
}

fn port_has_listener(address: SocketAddr) -> bool {
    let address = if address.ip().is_unspecified() {
        SocketAddr::from(([127, 0, 0, 1], address.port()))
    } else {
        address
    };
    TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok()
}

/// 拉起子进程 + 就绪探测 + 监视线程（重启时复用，不重写配置文件）。
fn spawn_and_watch(shared: Arc<Shared>, previous: Option<u32>) {
    // 首次启动/崩溃自启：GeoIP 数据库缺失/过小时先从镜像下载。必须在
    // spawn 之前完成——内核启动后会持有 geoip.metadb，Windows 上再 rename
    // 覆盖就会 ACCess_DENIED（os5），清理残留时还会误伤本批次内核。
    let opts = shared
        .opts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if opts.ensure_geo_files
        && !crate::engine::download::is_core_bin(&shared.binary_path, "sing-box")
    {
        let exclude = shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .child
            .as_ref()
            .map(|child| child.id());
        if let Err(error) = ensure_geo_files(&shared.work_dir, &shared.binary_path, exclude) {
            fail_batch(
                &shared,
                exclude,
                crate::trf!(
                    "GeoIP 数据库准备失败：{error}",
                    "Failed to prepare GeoIP database: {error}"
                ),
            );
            return;
        }
    }
    match shared.spawn_child(previous) {
        Ok(Some((pid, port, secret))) => {
            if previous.is_some() {
                shared.notify(CoreStatus::Starting);
            }
            crate::lifecycle::authorization::spawn_background(move || {
                watch(shared, pid, port, secret)
            });
        }
        Ok(None) => {} // stop() 或另一条启动链已接管
        Err(error) => shared.notify(CoreStatus::Crashed(error)),
    }
}

/// 活性探测：进程是否存在（kill 0）。
#[cfg(all(unix, test))]
fn kill_pid_probe(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(all(not(unix), test))]
fn kill_pid_probe(_pid: u32) -> bool {
    false
}

const KILL_GRACE: Duration = Duration::from_secs(2);
#[cfg(unix)]
const TERM_GRACE: Duration = Duration::from_secs(5);

fn wait_for_exit(mut exited: impl FnMut() -> bool, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        if exited() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopOutcome {
    AlreadyGone,
    Terminated,
    Killed,
    PermissionDenied,
    Unconfirmed,
}

#[cfg(unix)]
impl StopOutcome {
    fn confirmed(self) -> bool {
        matches!(self, Self::AlreadyGone | Self::Terminated | Self::Killed)
    }
}

#[cfg(unix)]
fn signal_pid(pid: u32, signal: libc::c_int) -> std::io::Result<()> {
    let pid = i32::try_from(pid)
        .ok()
        .filter(|&pid| pid > 0)
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn terminate_unix(
    pid: u32,
    mut exited: impl FnMut() -> bool,
    verified: impl Fn() -> bool,
    term_grace: Duration,
) -> StopOutcome {
    if exited() {
        return StopOutcome::AlreadyGone;
    }
    for (signal, grace, outcome) in [
        (libc::SIGTERM, term_grace, StopOutcome::Terminated),
        (libc::SIGKILL, KILL_GRACE, StopOutcome::Killed),
    ] {
        if exited() {
            return StopOutcome::AlreadyGone;
        }
        if !verified() {
            return if exited() {
                StopOutcome::AlreadyGone
            } else {
                StopOutcome::Unconfirmed
            };
        }
        match signal_pid(pid, signal) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
                return StopOutcome::PermissionDenied;
            }
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => {
                return if exited() {
                    StopOutcome::AlreadyGone
                } else {
                    StopOutcome::Unconfirmed
                };
            }
            Err(_) => return StopOutcome::Unconfirmed,
        }
        if wait_for_exit(&mut exited, grace) {
            return outcome;
        }
    }
    StopOutcome::Unconfirmed
}

#[path = "manager_proc.rs"]
mod proc;
#[allow(unused_imports)]
use proc::*;
#[cfg(target_os = "macos")]
#[allow(unused_imports)]
pub(crate) use proc::{
    escape_applescript_string, privileged_shell_script, process_matches_binary, shell_quote,
};
#[allow(unused_imports)]
pub(crate) use proc::{is_crossbow_gui_path, pid_is_alive, pid_is_crossbow_gui};

#[derive(serde::Deserialize)]
struct CoreDescriptor {
    port: u16,
    secret: String,
    pid: u32,
    #[serde(default)]
    binary_path: Option<PathBuf>,
    #[serde(default)]
    config: Option<String>,
}

impl CoreDescriptor {
    fn verified_config(&self, path: &Path) -> Option<String> {
        let snapshot = self.config.as_ref()?;
        (std::fs::read_to_string(path).ok().as_ref() == Some(snapshot)).then(|| snapshot.clone())
    }
}

/// 内核进程识别候选：当前内核 + 应用包内内核 + 数据目录内核 + tun-binaries
/// 各版本副本（实测踩坑：测试用 bundle 内核占端口时，仅 tun-binaries 候选会
/// 漏匹配）。端口占用预检与 geo 文件占用清理共用。
fn core_binary_candidates(binary_path: &Path, work_dir: &Path) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![binary_path.to_path_buf()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["mihomo", "sing-box"] {
                candidates.push(dir.join(crate::engine::download::core_bin_file(name)));
            }
        }
    }
    if let Some(data_dir) = work_dir.parent() {
        let tb = data_dir.join("tun-binaries");
        if let Ok(versions) = std::fs::read_dir(&tb) {
            for v in versions.flatten() {
                for name in ["mihomo", "sing-box"] {
                    candidates.push(v.path().join(crate::engine::download::core_bin_file(name)));
                }
            }
        }
        for name in ["mihomo", "sing-box"] {
            // Must match the cache path used by engine::download::install_core
            // (data_dir/binaries/<name>); without it a running cache core is
            // invisible to port/geo-file cleanup.
            candidates.push(
                data_dir
                    .join("binaries")
                    .join(crate::engine::download::core_bin_file(name)),
            );
            candidates.push(data_dir.join(crate::engine::download::core_bin_file(name)));
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

/// 清理可能持有 geo 数据文件句柄的本应用残留内核，返回清理数。
/// Windows 上运行中的内核以独占方式持有 geoip.metadb，rename 覆盖会报
/// ACCESS_DENIED（os error 5）——先清残留再重试（#676）。
fn kill_geo_file_holders(binary_path: &Path, work_dir: &Path, exclude: Option<u32>) -> usize {
    let candidates = core_binary_candidates(binary_path, work_dir);
    find_leftover_core_pids(&candidates)
        .into_iter()
        // 绝不清理本批次正在拉起/已拉起的子进程：它也会以候选路径匹配，
        // 误杀后 rename 虽能成功，但就绪探测只会得到「内核已退出」。
        .filter(|(pid, _)| Some(*pid) != exclude)
        .filter(|(pid, path)| kill_external_checked(*pid, Some(path), Some(work_dir)))
        .count()
}

/// 规范化后匹配候选路径，解析 /var -> /private/var 与符号链接别名。
/// canonicalize 失败（并发删除/权限）时回退原路径，绝不因规范化失败
/// 就把本应用残留内核当成第三方进程漏清理。
#[cfg(any(target_os = "macos", test))]
fn match_candidate_path(actual: &Path, candidates: &[PathBuf]) -> Option<PathBuf> {
    let normalize =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let actual = normalize(actual);
    candidates
        .iter()
        .find(|candidate| normalize(candidate) == actual)
        .cloned()
}

/// 枚举可执行路径与任一候选完全一致的进程（识别本应用残留内核，
/// 避免误伤系统里无关的 mihomo/sing-box）。非 macOS 平台返回空——
/// Windows/Linux 的进程路径枚举在各自移植时补齐。
#[cfg(target_os = "macos")]
fn find_leftover_core_pids(candidates: &[PathBuf]) -> Vec<(u32, PathBuf)> {
    use std::ffi::CStr;
    use std::os::raw::{c_int, c_void};

    #[link(name = "proc")]
    unsafe extern "C" {
        fn proc_listallpids(pids: *mut c_void, size: c_int) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    }

    let mut out = Vec::new();
    unsafe {
        let n = proc_listallpids(std::ptr::null_mut(), 0);
        if n < 1 {
            return out;
        }
        let mut pids = vec![0_i32; n as usize + 16];
        let n = proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<i32>()) as c_int,
        );
        if n < 1 {
            return out;
        }
        for pid in &pids[..n as usize] {
            let mut buf = [0_i8; 4096];
            let len = proc_pidpath(*pid, buf.as_mut_ptr().cast(), buf.len() as u32);
            if len <= 0 {
                continue;
            }
            let Ok(path) = CStr::from_ptr(buf.as_ptr()).to_str() else {
                continue;
            };
            if let Some(candidate) = match_candidate_path(Path::new(path), candidates) {
                out.push((*pid as u32, candidate));
            }
        }
    }
    out
}

/// Windows：Toolhelp32 进程快照枚举。快照只给图像名（无完整路径），
/// 因此按「图像文件名 ∈ 候选路径的文件名集合」粗匹配（核心文件名
/// mihomo/sing-box 在 Windows 上不与本应用冲突——本应用侧车为
/// mihomo-x86_64-pc-windows-msvc.exe 全名），完整路径身份校验由
/// kill_external 的 process_matches_binary 二次确认。
#[cfg(target_os = "windows")]
fn find_leftover_core_pids(candidates: &[PathBuf]) -> Vec<(u32, PathBuf)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let names: std::collections::HashSet<String> = candidates
        .iter()
        .filter_map(|c| c.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(u32, PathBuf)> = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let image = String::from_utf16_lossy(
                    &entry.szExeFile[..entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)],
                );
                let image_lower = image.to_lowercase();
                let image_matches = names.contains(&image_lower)
                    || names
                        .iter()
                        .any(|name| crate::engine::download::is_staged_backup_name(&image, name));
                if image_matches {
                    // Pick the actual full-path match, not the first same-named candidate.
                    // kill_external rechecks identity immediately before signalling.
                    if let Some(matched) = candidates.iter().find(|candidate| {
                        process_matches_binary(entry.th32ProcessID, candidate) == Some(true)
                    }) {
                        out.push((entry.th32ProcessID, matched.clone()));
                    }
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    out
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn find_leftover_core_pids(_candidates: &[PathBuf]) -> Vec<(u32, PathBuf)> {
    Vec::new()
}

/// 解析 netstat -ano 输出：本地地址列（第 2 列）最后一个冒号后的端口
/// 必须精确等于 port，状态列必须精确为 LISTENING。不能做子串匹配——
/// 否则 :789 会命中 :7890，远端地址列也会误伤。
#[cfg(any(target_os = "windows", test))]
fn parse_netstat_listening_pids(text: &str, port: u16) -> Vec<u32> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() != 5 || !columns[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        if !columns[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        let Some((_, local_port)) = columns[1].rsplit_once(':') else {
            continue;
        };
        if local_port.parse::<u16>() != Ok(port) {
            continue;
        }
        let Ok(pid) = columns[4].parse::<u32>() else {
            continue;
        };
        if pid == 0 || !seen.insert(pid) {
            continue;
        }
        out.push(pid);
    }
    out
}

/// Windows 端口监听者的清理结论。
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CandidateTermination {
    Terminated,
    AlreadyGone,
    Unverified,
    External,
}

#[cfg(any(target_os = "windows", test))]
fn image_matches_candidate(image: &str, candidate: &Path) -> bool {
    candidate.file_name().is_some_and(|name| {
        let expected = name.to_string_lossy();
        image.eq_ignore_ascii_case(&expected)
            || crate::engine::download::is_staged_backup_name(image, &expected)
    })
}

/// 同一镜像名可能对应多个候选路径（exe_dir、binaries、tun-binaries、data_dir）。
/// 必须逐个用持句柄的终止器核验，不能只试第一个——否则第一个路径不匹配
/// 时返回 None，会漏掉真正运行中的后续候选。`image` 不可信（如 `tasklist`
/// 失败或非 CSV 本地化输出）时直接逐一校验全部候选，未能验证返回
/// `Unverified`，绝不跳过校验或误标为 `External`。
#[cfg(any(target_os = "windows", test))]
fn terminate_matching_candidates(
    pid: u32,
    image: &str,
    candidates: &[PathBuf],
    terminator: &dyn Fn(u32, &Path) -> Option<bool>,
) -> CandidateTermination {
    if image.is_empty() {
        for candidate in candidates {
            match terminator(pid, candidate) {
                Some(true) => return CandidateTermination::Terminated,
                Some(false) => return CandidateTermination::AlreadyGone,
                None => {}
            }
        }
        return CandidateTermination::Unverified;
    }
    let matched: Vec<&Path> = candidates
        .iter()
        .filter(|candidate| image_matches_candidate(image, candidate))
        .map(PathBuf::as_path)
        .collect();
    if matched.is_empty() {
        return CandidateTermination::External;
    }
    for candidate in matched {
        match terminator(pid, candidate) {
            Some(true) => return CandidateTermination::Terminated,
            Some(false) => return CandidateTermination::AlreadyGone,
            None => {}
        }
    }
    CandidateTermination::Unverified
}

/// 严格解析 `tasklist /FI ... /FO CSV /NH` 的首列镜像名：非英文 Windows 下
/// 失败或无匹配会输出本地化 OEM 编码提示，若直接按逗号切分会把 `\u{fffd}`
/// 乱码展示给用户并导致后续跳过校验。
#[cfg(any(target_os = "windows", test))]
fn parse_tasklist_csv_image(status_ok: bool, stdout: &[u8]) -> String {
    if !status_ok {
        return String::new();
    }
    let text = String::from_utf8_lossy(stdout);
    let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return String::new();
    };
    let Some(rest) = line.strip_prefix('"') else {
        return String::new();
    };
    let Some((image, _)) = rest.split_once("\",") else {
        return String::new();
    };
    if image.is_empty() || image.contains('\u{fffd}') {
        return String::new();
    }
    image.to_string()
}

/// Windows：解析 netstat -ano 找出端口 LISTENING 的 pid，配 tasklist 取
/// 进程镜像名。内核以管理员/SYSTEM 运行时同样可见（netstat 读内核表）。
/// 两条命令都走 crate::process::command，避免 GUI 下弹出控制台黑窗。
#[cfg(target_os = "windows")]
fn windows_port_listeners(port: u16) -> Vec<(u32, String)> {
    let Ok(out) = crate::process::command("netstat")
        .args(["-ano", "-p", "tcp"])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    parse_netstat_listening_pids(&text, port)
        .into_iter()
        .map(|pid| {
            let image = crate::process::command("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()
                .map(|o| parse_tasklist_csv_image(o.status.success(), &o.stdout))
                .unwrap_or_default();
            (pid, image)
        })
        .collect()
}

/// The privileged port lookup may see listeners hidden from the GUI user.
/// Only exact executable paths from this installation are eligible.
#[cfg(target_os = "macos")]
fn escalate_clear_port(port: u16, candidates: &[PathBuf], work_dir: &Path) -> bool {
    let paths = candidates
        .iter()
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .filter_map(|path| path.to_str().map(shell_quote))
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return false;
    }
    let script = format!(
        r#"{ADMIN_STOP_FUNCTION}
pids=$(/usr/sbin/lsof -t -nP -i TCP:{port} -sTCP:LISTEN 2>/dev/null)
stopped=0
for p in $pids; do
    case "$p" in ''|*[!0-9]*) continue ;; esac
    actual=$(process_path "$p")
    case "$actual" in
        {paths})
            started=$(process_start "$p")
            /usr/sbin/lsof -t -nP -a -p "$p" -i TCP:{port} -sTCP:LISTEN 2>/dev/null | /usr/bin/grep -Fxq "$p" || continue
            stop_core "$p" "$actual" "$started" && stopped=1
            ;;
    esac
done
test "$stopped" -eq 1
"#,
        paths = paths.join("|")
    );
    let result = run_admin_stop(&script);
    if let Some(outcomes) = &result {
        for outcome in outcomes
            .lines()
            .filter(|line| matches!(*line, "TERM" | "KILL"))
        {
            append_decision(
                work_dir,
                &format!("port cleanup: port={port} outcome={outcome}"),
            );
        }
    }
    result.is_some()
}

#[cfg(not(target_os = "macos"))]
fn escalate_clear_port(_port: u16, _candidates: &[PathBuf], _work_dir: &Path) -> bool {
    false
}

/// lsof 列出端口监听者的 (pid, 命令行)——仅当前用户可见的范围；
/// root 进程对普通权限不可见（由 escalate_clear_port 兜底）。
#[cfg(unix)]
fn port_listeners_via_lsof(port: u16) -> Vec<(u32, String)> {
    let Ok(out) = crate::process::command("lsof")
        .args(["-n", "-P", "-i", &format!("TCP:{port}"), "-sTCP:LISTEN"])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() > 1 {
            if let Ok(pid) = cols[1].parse::<u32>() {
                let cmd = crate::process::command("ps")
                    .args(["-p", &pid.to_string(), "-o", "command="])
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default();
                out.push((pid, cmd));
            }
        }
    }
    out
}

#[cfg(not(unix))]
fn port_listeners_via_lsof(_port: u16) -> Vec<(u32, String)> {
    Vec::new()
}

impl Shared {
    fn read_descriptor(work_dir: &Path) -> Option<CoreDescriptor> {
        let raw = std::fs::read_to_string(Self::descriptor_path(work_dir)).ok()?;
        serde_json::from_str(&raw).ok()
    }
}

/// 收养内核的 pid 监视：每 3 秒做一次二进制路径身份比对，进程消失且
/// 收养角色未变时上报 Crashed（联动系统代理还原、托盘退订等守护），
/// 随后执行 `on_death` 重建内核（#518：收养死亡只报状态不自愈，代理会
/// 停在死端口上，交接场景的内核意外死亡应按运行态自愈）。
/// stop()/重新 start() 会先解除收养角色（external_pid 置空/换新），
/// 监视线程据此静默退场，不会误报。身份查询失败时保留存活状态，
/// 不把权限不足当作退出；Windows 使用原生进程存活查询。
#[cfg(any(unix, windows))]
fn watch_external(
    shared: Arc<Shared>,
    pid: u32,
    binary: PathBuf,
    on_death: impl Fn() + Send + 'static,
) {
    crate::lifecycle::authorization::spawn_background(move || loop {
        std::thread::sleep(Duration::from_secs(3));
        {
            let inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopping || inner.external_pid != Some(pid) {
                return;
            }
        }
        if process_matches_binary(pid, &binary) != Some(false) && pid_is_alive(pid) {
            continue; // Permissions may temporarily prevent inspecting a root core.
        }
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopping || inner.external_pid != Some(pid) {
            return; // 已被 stop/接管/换核：收尾由对方负责
        }
        inner.external_pid = None;
        inner.detached = false;
        inner.controller = None;
        drop(inner);
        // #518：内核已死，描述符随之失效；及时清理避免下次启动按死 pid 收养。
        let _ = std::fs::remove_file(Shared::descriptor_path(&shared.work_dir));
        append_decision(
            &shared.work_dir,
            &format!("adopted-watch: external pid {pid} gone → Crashed"),
        );
        // 先通知（触发系统代理还原守护），再执行注入的重建回调（#518）：
        // 回调内部记录代理原状态并等待守护完成，成功后恢复接管。
        shared.notify(CoreStatus::Crashed(
            "收养的内核进程已退出（可能是被外部终止或异常崩溃）".into(),
        ));
        on_death();
        return;
    });
}

/// A live service connection confirms both core lifetime and owned resources.
#[cfg(target_os = "linux")]
fn watch_linux_service(shared: Arc<Shared>, pid: u32) {
    crate::lifecycle::authorization::spawn_background(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        {
            let inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopping || inner.external_pid != Some(pid) {
                return;
            }
        }
        let (result, cleanup_confirmed) = crate::network::linux_service::watch_status(pid);
        if result
            .as_ref()
            .ok()
            .and_then(|s| s.as_ref())
            .is_some_and(|s| s.pid == pid && s.active)
        {
            continue;
        }
        let message = match result {
            Ok(None) => "Linux TUN 服务已停止，接管资源已释放".to_string(),
            Ok(Some(_)) => "Linux TUN 服务状态异常，尚未确认清理完成".to_string(),
            Err(error) => {
                // A terminal failure can confirm cleanup and still return its cause.
                if cleanup_confirmed {
                    format!("Linux TUN 服务已停止，接管资源已释放：{error}")
                } else {
                    format!("Linux TUN 服务异常，尚未确认清理完成：{error}")
                }
            }
        };
        {
            let inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopping || inner.external_pid != Some(pid) {
                return;
            }
        }
        // Keep the tracked PID on uncertain cleanup so a later stop can retry.
        shared.notify(CoreStatus::Crashed(message));
        return;
    });
}

/// 服务托管内核的就绪探测（watch() 的无子进程变体）：置 Running 或 Crashed。
fn probe_external_core(shared: Arc<Shared>, pid: u32, port: u16, secret: String) {
    let timeout = Duration::from_secs(
        shared
            .opts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .readiness_timeout_secs,
    );
    let probe = ControllerProbe { port, secret };
    let ready = probe.wait_ready(
        timeout,
        || !shared.external_start_is_current(pid, &probe),
        || false,
    );
    finish_external_probe(&shared, pid, &probe, ready);
}

/// 等到 lifecycle 后再次核对本批次。探测取消、HTTP 迟到和服务停止回包
/// 都不能跨过 stop/start 接管下一批次；通知也必须在这次交接完成前发出。
fn finish_external_probe(shared: &Shared, pid: u32, probe: &ControllerProbe, ready: bool) {
    let _lifecycle = shared.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
    if !shared.external_start_is_current(pid, probe) {
        return;
    }
    if ready {
        shared.notify(CoreStatus::Running);
    } else {
        // 超时后先请服务收走仍在跑的内核。收不走就留下租约，下次启动走同一条清理。
        let _ = shared.release_hosted_before_kill();
        shared.notify(CoreStatus::Crashed("服务托管内核启动失败/超时".into()));
    }
}

fn watch(shared: Arc<Shared>, pid: u32, port: u16, secret: String) {
    let opts = shared
        .opts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let probe = ControllerProbe { port, secret };
    // 子进程在探测窗口内退出（如端口被占 FATAL）→ 立刻失败，不傻等满超时
    let child_gone = || {
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.child.as_mut() {
            Some(c) if c.id() == pid => c.try_wait().ok().flatten().is_some(),
            _ => true,
        }
    };
    if !probe.wait_ready(
        Duration::from_secs(opts.readiness_timeout_secs),
        || {
            shared
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopping
        },
        child_gone,
    ) {
        // 无论打断原因，先收走子进程（stop 打断路径若不杀，刚拉起的内核会变孤儿）。
        let summary = core_error_summary(&shared.work_dir, 200).unwrap_or_else(|| {
            crate::trf!(
                "就绪探针 {}s 未通过，内核无错误输出（详见监测→日志）",
                "Readiness probe timed out after {}s with no core error output (see Activity → Logs)",
                opts.readiness_timeout_secs
            )
        });
        fail_batch(
            &shared,
            Some(pid),
            crate::trf!(
                "内核启动失败/超时：{summary}",
                "Core failed to start or timed out: {summary}"
            ),
        );
        return;
    }
    {
        // 核对与置位在同一次持锁里完成：期间 stop() 已经开始的话，这里直接退场，
        // 不会在它上报 Stopped 之后再写入一个 Running。
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopping || inner.child.as_ref().map(Child::id) != Some(pid) {
            return;
        }
        inner.status = CoreStatus::Running;
    }
    shared.dispatch(&CoreStatus::Running);
    #[cfg(target_os = "macos")]
    if let Some(mixed_port) = shared
        .config_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        .and_then(tun_health_port)
    {
        let weak = Arc::downgrade(&shared);
        crate::lifecycle::authorization::spawn_background(move || {
            tun_health_monitor(weak, pid, mixed_port)
        });
    }

    // 子进程始终留在共享状态（stop/pid 都依赖它）；这里只轮询退出状态。
    loop {
        let exit = {
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner.child.as_mut() {
                Some(c) if c.id() == pid => c.try_wait().ok().flatten(),
                _ => return, // 已停止或换核
            }
        };
        let Some(exit) = exit else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        // 崩溃处置在一次持锁内决定：是否计划内重启、是否还有重启预算、是否上报
        // Crashed。stop() 要么整段在前（stopping 已置位，这里直接退场），要么整段
        // 在后（它上报的 Stopped 不会被迟到的 Crashed 覆盖）。
        let summary = core_error_summary(&shared.work_dir, 200).unwrap_or_else(|| {
            crate::tr_msg(
                "内核无错误输出（详见监测→日志）",
                "No core error output (see Activity → Logs)",
            )
            .into()
        });
        let reason = match exit.code() {
            Some(code) => crate::trf!(
                "内核异常退出（code {code}）：{summary}",
                "Core exited unexpectedly (code {code}): {summary}"
            ),
            None => crate::trf!(
                "内核被信号终止：{summary}",
                "Core terminated by signal: {summary}"
            ),
        };
        let (restart, reported) = {
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopping {
                return; // stop() 负责上报 Stopped
            }
            #[cfg(target_os = "macos")]
            let planned = inner
                .tun_health_restart
                .is_some_and(|(target, _)| target == pid)
                && exit.code() == Some(0);
            #[cfg(not(target_os = "macos"))]
            let planned = false;
            // 崩溃或自检触发的正常退出都使用既有重启预算。
            let restart = allow_restart(&mut inner, &opts);
            if planned && restart {
                (restart, false)
            } else {
                inner.status = CoreStatus::Crashed(reason.clone());
                (restart, true)
            }
        };
        if reported {
            shared.dispatch(&CoreStatus::Crashed(reason));
        } else {
            append_decision(
                &shared.work_dir,
                &format!("tun health: pid={pid} exited cleanly; restarting"),
            );
        }

        if restart {
            std::thread::sleep(CORE_CRASH_RESTART_DELAY);
            spawn_and_watch(shared, Some(pid));
        }
        return;
    }
}

/// 崩溃重启簿记：窗口内超次返回 false（保持 Crashed）。调用方持有 `inner`，
/// 让它与停止标记、状态写入落在同一次持锁里。
fn allow_restart(inner: &mut Inner, opts: &CoreOptions) -> bool {
    let now = Instant::now();
    while inner
        .restarts
        .front()
        .is_some_and(|t| now.duration_since(*t).as_secs() > opts.restart_window_secs)
    {
        inner.restarts.pop_front();
    }
    if inner.restarts.len() as u32 >= opts.max_restarts {
        return false;
    }
    inner.restarts.push_back(now);
    true
}

/// 本批次启动失败后的收尾：确认 `inner.child` 仍是这个子进程后，在同一次持锁里
/// 取走它并置为 Crashed。探测或 GeoIP 下载期间 stop/start 可能已经换了内核，
/// 不核对就会误杀新批次的进程、用旧批次的失败覆盖它的状态。
///
/// 返回 false 表示已被 stop/接管/换核，收尾由对方负责。回调在放锁之后投递：
/// 安全模式的重启会再次获取 `core_op` 与 `lifecycle`。
fn fail_batch(shared: &Shared, expected: Option<u32>, message: String) -> bool {
    let child = {
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.stopping || inner.child.as_ref().map(Child::id) != expected {
            return false;
        }
        let child = inner.child.take();
        inner.status = CoreStatus::Crashed(message.clone());
        child
    };
    shared.terminate(child, None);
    shared.dispatch(&CoreStatus::Crashed(message));
    true
}

struct ControllerProbe {
    port: u16,
    secret: String,
}

/// The detached guard probes only the recorded loopback controller, never the
/// system proxy or a remote destination. A listener alone cannot detect a hang.
#[cfg(target_os = "macos")]
pub(crate) fn retained_controller_ready(pid: u32, port: u16, secret: &str) -> bool {
    ControllerProbe {
        port,
        secret: secret.to_owned(),
    }
    .wait_ready(Duration::from_secs(1), || false, || !pid_is_alive(pid))
}

impl ControllerProbe {
    /// 轮询 `/version` 直到就绪或超时；`cancelled` 返回 true 时立即放弃
    /// （stop() 已接管收尾，本探测不再上报）。
    fn wait_ready(
        &self,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
        child_gone: impl Fn() -> bool,
    ) -> bool {
        let agent = ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .timeout(Duration::from_millis(800))
            .build();
        let url = format!("http://127.0.0.1:{}/version", self.port);
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if cancelled() || child_gone() {
                return false;
            }
            if let Ok(resp) = agent
                .get(&url)
                .set("Authorization", &format!("Bearer {}", self.secret))
                .call()
            {
                if resp.status() == 200 {
                    return true;
                }
            }
            // 短睡眠分片，保证 stop() 能及时打断长探测
            for _ in 0..6 {
                if cancelled() || child_gone() {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        false
    }
}

/// GeoIP/GeoSite 数据源：镜像优先，直连 GitHub 兜底。
/// 镜像失效时调整此列表即可（均为数据文件，不参与代码构建）。
pub const GEO_FILES: &[(&str, bool, u64, &[&str])] = &[
    (
        "geoip.metadb",
        true,
        4_000_000, // 完整 metadb ~8-9MB；4MB 下限过滤弱网截断残片
        &[
            // 2026-10 在 CN 网络实测可用；jsDelivr 为 CDN 备源
            "https://gh-proxy.com/https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geoip.metadb",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@meta/geoip.metadb",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geoip.metadb",
        ],
    ),
    (
        "geosite.dat",
        false, // 尽力而为：仅当规则用到 GEOSITE 时内核才需要
        500_000,
        &[
            "https://gh-proxy.com/https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geosite.dat",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@meta/geosite.dat",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geosite.dat",
        ],
    ),
];

/// 确保内核工作目录里有可用的 geo 数据文件；缺失/过小时逐镜像下载。
fn ensure_geo_files(
    work_dir: &std::path::Path,
    binary_path: &std::path::Path,
    exclude: Option<u32>,
) -> Result<(), String> {
    let kill = || kill_geo_file_holders(binary_path, work_dir, exclude);
    ensure_geo_files_with(work_dir, GEO_FILES, |name: &str, dest: &std::path::Path| {
        download_to(name, dest, &kill)
    })
}

fn ensure_geo_files_with(
    work_dir: &std::path::Path,
    files: &[(&str, bool, u64, &[&str])],
    download: impl Fn(&str, &std::path::Path) -> Result<(), String>,
) -> Result<(), String> {
    for (name, required, min_bytes, _) in files {
        let dest = work_dir.join(name);
        // 已存在的文件也要过健全性检查：弱网截断的残片（≥旧阈值但内容不完整）
        // 会让内核报「MMDB invalid」并进入自身下载死循环——实测踩坑（新用户首启）。
        if dest.exists() && geo_file_ok(name, &dest, *min_bytes) {
            continue;
        }
        match download(name, &dest) {
            Ok(()) => {}
            Err(e) if !required => {
                // 尽力而为的文件（geosite）：失败时清掉残留的坏文件——
                // 留着会让内核解析规则时直接失败；缺失时内核会自行下载。
                let _ = std::fs::remove_file(&dest);
                append_core_log(
                    work_dir,
                    &format!("{name} download failed (non-fatal): {e}"),
                );
            }
            Err(e) => {
                return Err(crate::trf!(
                    "{name}: {e}。若多次失败：可临时用手机热点完成首次下载，或从其他可用设备复制该文件到 runtime 目录",
                    "{name}: {e}. If downloads keep failing, temporarily use a mobile hotspot for the initial download or copy this file from another device into the runtime directory"
                ))
            }
        }
    }
    Ok(())
}

/// 下载/已存文件的健全性检查：大小下限；metadb 额外要求文件尾部存在
/// MMDB metadata 标志串（\xab\xcd\xef"MaxMind.com"）——弱网中断的截断残片
/// 会丢失尾部标志，这正是内核报「MMDB invalid」并进入自身下载死循环的
/// 形态（新用户首启实测踩坑）。
fn geo_file_ok(name: &str, path: &std::path::Path, min_bytes: u64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() < min_bytes {
        return false;
    }
    if !name.ends_with("metadb") {
        return true; // geosite.dat：protobuf 容器，无可靠尾部标志，靠大小下限
    }
    const MARKER: &[u8] = b"\xab\xcd\xefMaxMind.com";
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::{Read, Seek, SeekFrom};
    let start = meta.len().saturating_sub(64 * 1024);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    let mut buf = Vec::with_capacity((meta.len() - start) as usize);
    if f.read_to_end(&mut buf).is_err() {
        return false;
    }
    buf.windows(MARKER.len()).any(|w| w == MARKER)
}

/// 依次尝试 GeoFiles 里该文件的镜像源；下载后做健全性检查（大小 + metadb 尾部标志）。
/// 把下载完成的 .part 安装到目标位。Windows 上目标被其他进程打开时
/// rename 报 ACCESS_DENIED（os error 5）——常见持有者：上次会话残留的
/// 内核进程（运行中的内核持有 geo 句柄）或杀毒软件实时扫描。识别到
/// 占用即清理残留内核并带退避重试；持续失败给出可操作的分类文案（#676）。
fn install_geo_file(
    tmp: &std::path::Path,
    dest: &std::path::Path,
    kill_leftovers: &dyn Fn() -> usize,
) -> Result<(), String> {
    install_geo_file_with(dest, kill_leftovers, &|| {
        std::fs::rename(tmp, dest).map_err(|e| (e, 700u64))
    })
}

/// 注入 rename 与退避时钟的安装内核：`rename_fn` 返回 (io::Error, 建议退避毫秒)。
fn install_geo_file_with(
    dest: &std::path::Path,
    kill_leftovers: &dyn Fn() -> usize,
    rename: &dyn Fn() -> Result<(), (std::io::Error, u64)>,
) -> Result<(), String> {
    fn access_denied(e: &std::io::Error) -> bool {
        // Windows 的 ERROR_ACCESS_DENIED 也会映射成 PermissionDenied；
        // 数字 5 只在 Windows 有「拒绝访问」语义，Unix 的 errno 5 是 EIO，
        // 不能当作占用去清内核。
        e.kind() == std::io::ErrorKind::PermissionDenied
            || (cfg!(windows) && e.raw_os_error() == Some(5))
    }
    let attempts = 3;
    let mut last: Option<std::io::Error> = None;
    for attempt in 0..attempts {
        match rename() {
            Ok(()) => return Ok(()),
            Err((e, backoff_ms)) if access_denied(&e) => {
                let killed = kill_leftovers();
                append_core_log(
                    dest.parent().unwrap_or(std::path::Path::new(".")),
                    &format!(
                        "geo file occupied (attempt {}/{}): killed {} leftover core(s)",
                        attempt + 1,
                        attempts,
                        killed
                    ),
                );
                last = Some(e);
                if attempt + 1 < attempts {
                    // 杀软/句柄释放是瞬态的：给一个短退避窗口
                    std::thread::sleep(Duration::from_millis(backoff_ms.max(1)));
                }
            }
            Err((e, _)) => return Err(e.to_string()),
        }
    }
    let e = last
        .map(|err| err.to_string())
        .unwrap_or_else(|| "retry loop exhausted without an error".to_string());
    Err(crate::trf!(
        "文件被其他程序占用（可能有残留的内核进程或杀毒软件正在扫描）：{e}",
        "File is in use by another program (a leftover core process or antivirus scanner may hold it): {e}"
    ))
}

fn download_to(
    name: &str,
    dest: &std::path::Path,
    kill_leftovers: &dyn Fn() -> usize,
) -> Result<(), String> {
    let (urls, min_bytes) = GEO_FILES
        .iter()
        .find(|(n, _, _, _)| *n == name)
        .map(|(_, _, min, urls)| (*urls, *min))
        .ok_or_else(|| format!("unknown geo file {name}"))?;
    fetch_first_ok(name, urls, dest, min_bytes, kill_leftovers)
}

/// 依次尝试镜像源下载；下载后做最小健全性检查（大小下限；metadb 另查文件头）。
fn fetch_first_ok(
    name: &str,
    urls: &[&str],
    dest: &std::path::Path,
    min_bytes: u64,
    kill_leftovers: &dyn Fn() -> usize,
) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(90))
        .build();
    let mut last_err = String::from("no source attempted");
    for url in urls {
        append_core_log(
            dest.parent().unwrap_or(std::path::Path::new(".")),
            &format!("Downloading {name} from {url}"),
        );
        match agent.get(url).call() {
            Ok(resp) => {
                if resp.status() >= 400 {
                    last_err = format!("{url}: HTTP {}", resp.status());
                    continue;
                }
                let reader = resp.into_reader();
                let tmp = dest.with_extension("part");
                let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
                let copied = match write_download(reader, file, MAX_GEO_FILE_BYTES) {
                    Ok(copied) => copied,
                    Err(e) => {
                        last_err = format!("{url}: {e}");
                        let _ = std::fs::remove_file(&tmp);
                        continue;
                    }
                };
                if copied > MAX_GEO_FILE_BYTES {
                    last_err = format!("{url}: downloaded file is too large");
                    let _ = std::fs::remove_file(&tmp);
                    continue;
                }
                if !geo_file_ok(name, &tmp, min_bytes) {
                    last_err = format!("{url}: downloaded file failed sanity check");
                    let _ = std::fs::remove_file(&tmp);
                    continue;
                }
                install_geo_file(&tmp, dest, kill_leftovers)?;
                append_core_log(
                    dest.parent().unwrap_or(std::path::Path::new(".")),
                    &format!(
                        "Downloaded {name} ({} bytes)",
                        dest.metadata().map(|m| m.len()).unwrap_or(0)
                    ),
                );
                return Ok(());
            }
            Err(e) => {
                last_err = format!("{url}: {e}");
            }
        }
    }
    Err(crate::trf!(
        "所有源均失败：{last_err}",
        "All sources failed: {last_err}"
    ))
}

/// 单个 Geo 数据文件的大小上限：两份数据实际各约 5–10MB。镜像返回异常大的
/// 响应（跳转到错误页、CDN 文件损坏）时不能无限写盘。
const MAX_GEO_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 把响应体写进 `file`，返回已读取的字节数；超过 `max_bytes` 时停在
/// `max_bytes + 1`，由调用方判定超限。
///
/// 返回前缓冲已全部落盘、句柄已关闭并 fsync：之后的校验与安装读的是同一个
/// 完整文件，末尾写盘出错也会在这里返回，而不是被 `Drop` 静默吞掉。
///
/// 以前是 `io::copy` 之后直接校验。当前 stable 的 `io::copy` 恰好绕过
/// `BufWriter` 的缓冲，所以尾部没有丢；但这是标准库的内部行为，换个写法或
/// 工具链，尾部就还留在内存里——metadb 的尾部标志不在盘上会被判为损坏，
/// geosite.dat 只查大小，则会带着缺口被装进去。
fn write_download(
    reader: impl std::io::Read,
    file: std::fs::File,
    max_bytes: u64,
) -> std::io::Result<u64> {
    use std::io::Write;
    let mut writer = std::io::BufWriter::new(file);
    // 多读一个字节即可判断超限，不依赖 Content-Length。
    let copied = std::io::copy(&mut reader.take(max_bytes + 1), &mut writer)?;
    writer.flush()?;
    writer
        .into_inner()
        .map_err(|error| error.into_error())?
        .sync_all()?;
    Ok(copied)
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

#[path = "manager_tun.rs"]
mod tun;
#[cfg(target_os = "macos")]
pub(crate) use tun::tun_route_diagnostics;
#[allow(unused_imports)]
use tun::*;

/// 分配一个空闲 TCP 端口（先绑定 0 拿端口再释放，存在极小竞态，S2 可接受）。
pub fn free_port() -> Option<u16> {
    let l = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    l.local_addr().ok().map(|a| a.port())
}

#[cfg(test)]
#[path = "manager_tests.rs"]
pub(crate) mod tests;
