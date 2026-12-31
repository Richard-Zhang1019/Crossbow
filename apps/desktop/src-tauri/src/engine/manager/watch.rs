//! 运行描述符持久化、控制器就绪探测与崩溃/收养/服务监视循环。

use super::*;

/// 拉起子进程 + 就绪探测 + 监视线程（重启时复用，不重写配置文件）。
pub(super) fn spawn_and_watch(
    shared: Arc<Shared>,
    previous: Option<u32>,
    port_reservation: Option<ReservedPort>,
) {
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
            let expected_gen = shared.current_generation();
            fail_batch(
                &shared,
                exclude,
                expected_gen,
                crate::trf!(
                    "GeoIP 数据库准备失败：{error}",
                    "Failed to prepare GeoIP database: {error}"
                ),
            );
            return;
        }
    }
    match shared.spawn_child(previous, port_reservation) {
        Ok(Some((pid, handle))) => {
            if previous.is_some() {
                shared.notify(CoreStatus::Starting);
            }
            crate::lifecycle::authorization::spawn_background(move || watch(shared, pid, handle));
        }
        Ok(None) => {} // stop() 或另一条启动链已接管
        Err(error) => shared.notify(CoreStatus::Crashed(error)),
    }
}

pub(super) fn config_sha256(content: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(content.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

#[derive(serde::Deserialize)]
pub(super) struct CoreDescriptor {
    #[serde(default)]
    pub(super) endpoint: Option<ControllerEndpoint>,
    #[serde(default)]
    pub(super) port: u16,
    pub(super) secret: String,
    pub(super) pid: u32,
    #[serde(default)]
    pub(super) binary_path: Option<PathBuf>,
    #[serde(default)]
    pub(super) config_sha256: Option<String>,
    /// Legacy plaintext snapshot field kept read-only for one-shot adoption
    /// across upgrades from older Crossbow builds.
    #[serde(default)]
    pub(super) config: Option<String>,
}

impl CoreDescriptor {
    pub(super) fn resolved_endpoint(&self) -> Option<ControllerEndpoint> {
        self.endpoint
            .clone()
            .or_else(|| (self.port != 0).then_some(ControllerEndpoint::Tcp { port: self.port }))
    }

    pub(super) fn verified_config(&self, path: &Path) -> Option<String> {
        let disk = std::fs::read_to_string(path).ok()?;
        if let Some(expected_hash) = self.config_sha256.as_deref() {
            return (config_sha256(&disk) == expected_hash).then_some(disk);
        }
        let snapshot = self.config.as_deref()?;
        (disk == snapshot).then_some(disk)
    }
}

impl Shared {
    pub(super) fn read_descriptor(work_dir: &Path) -> Option<CoreDescriptor> {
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
pub(super) fn watch_external(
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
        let prev_endpoint = inner.controller.take().map(|h| h.endpoint);
        shared.next_generation();
        drop(inner);
        if let Some(ep) = prev_endpoint {
            cleanup_unix_socket(&ep);
        }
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
pub(super) fn watch_linux_service(shared: Arc<Shared>, pid: u32) {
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
        // The hosted core is gone: retire its generation so stale handle/WS
        // users do not keep probing this session's endpoint.
        shared.next_generation();
        // Keep the tracked PID on uncertain cleanup so a later stop can retry.
        shared.notify(CoreStatus::Crashed(message));
        return;
    });
}

/// 服务托管内核的就绪探测（watch() 的无子进程变体）：置 Running 或 Crashed。
pub(super) fn probe_external_core(shared: Arc<Shared>, pid: u32, handle: ControllerHandle) {
    let timeout = Duration::from_secs(
        shared
            .opts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .readiness_timeout_secs,
    );
    let probe = ControllerProbe {
        endpoint: handle.endpoint,
        secret: handle.secret,
        expected_pid: Some(pid),
    };
    let generation = handle.generation;
    let ready = probe.wait_ready(
        timeout,
        || !shared.external_start_is_current(pid, &probe, generation),
        || false,
    );
    finish_external_probe(&shared, pid, &probe, generation, ready);
}

/// 等到 lifecycle 后再次核对本批次。探测取消、HTTP 迟到和服务停止回包
/// 都不能跨过 stop/start 接管下一批次；通知也必须在这次交接完成前发出。
pub(super) fn finish_external_probe(
    shared: &Shared,
    pid: u32,
    probe: &ControllerProbe,
    generation: u64,
    ready: bool,
) {
    let _lifecycle = shared.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
    if !shared.external_start_is_current(pid, probe, generation) {
        return;
    }
    if ready {
        shared.notify(CoreStatus::Running);
    } else {
        // 超时后先请服务收走仍在跑的内核。收不走就留下租约，下次启动走同一条清理。
        let _ = shared.release_hosted_before_kill();
        shared.next_generation();
        shared.notify(CoreStatus::Crashed("服务托管内核启动失败/超时".into()));
    }
}

pub(super) fn watch(shared: Arc<Shared>, pid: u32, handle: ControllerHandle) {
    let opts = shared
        .opts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let expected_gen = handle.generation;
    let probe = ControllerProbe {
        endpoint: handle.endpoint,
        secret: handle.secret,
        expected_pid: handle.expected_pid.or(Some(pid)),
    };
    // 子进程在探测窗口内退出（如端口被占 FATAL）→ 立刻失败，不傻等满超时
    let child_gone = || {
        if !shared.is_current_generation(expected_gen) {
            return true;
        }
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.child.as_mut() {
            Some(c) if c.id() == pid => c.try_wait().ok().flatten().is_some(),
            _ => true,
        }
    };
    if !probe.wait_ready(
        Duration::from_secs(opts.readiness_timeout_secs),
        || {
            !shared.is_current_generation(expected_gen)
                || shared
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
            expected_gen,
            crate::trf!(
                "内核启动失败/超时：{summary}",
                "Core failed to start or timed out: {summary}"
            ),
        );
        return;
    }
    {
        // 核对与置位在同一次持锁里完成：期间 stop()/换代 已经开始的话，这里直接退场，
        // 不会在它上报 Stopped 或新批次状态之后再写入一个 Running。
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !shared.is_current_generation(expected_gen)
            || inner.stopping
            || inner.child.as_ref().map(Child::id) != Some(pid)
        {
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
        if !shared.is_current_generation(expected_gen) {
            return;
        }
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
            if !shared.is_current_generation(expected_gen) || inner.stopping {
                return; // stop() 或新批次负责后续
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
        if !restart {
            // 重启预算耗尽，不再有下一代会接替：立即让旧 WS 读者退场。
            // （restart=true 时由 spawn_child 分配下一代，不能在这里提前 bump，否则会跳过重启。）
            shared.next_generation();
        }
        if reported {
            shared.dispatch(&CoreStatus::Crashed(reason));
        } else {
            append_decision(
                &shared.work_dir,
                &format!("tun health: pid={pid} exited cleanly; restarting"),
            );
        }

        if restart && shared.is_current_generation(expected_gen) {
            std::thread::sleep(CORE_CRASH_RESTART_DELAY);
            if shared.is_current_generation(expected_gen) {
                spawn_and_watch(shared, Some(pid), None);
            }
        }
        return;
    }
}

/// 崩溃重启簿记：窗口内超次返回 false（保持 Crashed）。调用方持有 `inner`，
/// 让它与停止标记、状态写入落在同一次持锁里。
pub(super) fn allow_restart(inner: &mut Inner, opts: &CoreOptions) -> bool {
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
pub(super) fn fail_batch(
    shared: &Shared,
    expected: Option<u32>,
    expected_gen: u64,
    message: String,
) -> bool {
    let child = {
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !shared.is_current_generation(expected_gen)
            || inner.stopping
            || inner.child.as_ref().map(Child::id) != expected
        {
            return false;
        }
        let child = inner.child.take();
        inner.status = CoreStatus::Crashed(message.clone());
        child
    };
    shared.next_generation();
    shared.terminate(child, None);
    shared.dispatch(&CoreStatus::Crashed(message));
    true
}

pub(super) struct ControllerProbe {
    pub(super) endpoint: ControllerEndpoint,
    pub(super) secret: String,
    pub(super) expected_pid: Option<u32>,
}

/// The detached guard probes only the recorded local controller, never the
/// system proxy or a remote destination. A listener alone cannot detect a hang.
#[cfg(target_os = "macos")]
pub(crate) fn retained_controller_ready(
    pid: u32,
    endpoint: &ControllerEndpoint,
    secret: &str,
) -> bool {
    ControllerProbe {
        endpoint: endpoint.clone(),
        secret: secret.to_owned(),
        expected_pid: Some(pid),
    }
    .wait_ready(Duration::from_secs(1), || false, || !pid_is_alive(pid))
}

pub(super) fn wait_ready_with(
    timeout: Duration,
    cancelled: impl Fn() -> bool,
    child_gone: impl Fn() -> bool,
    mut probe: impl FnMut() -> crate::engine::api::VersionProbeStatus,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cancelled() || child_gone() {
            return false;
        }
        match probe() {
            crate::engine::api::VersionProbeStatus::Ready => return true,
            crate::engine::api::VersionProbeStatus::Rejected => return false,
            crate::engine::api::VersionProbeStatus::Retry => {}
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

impl ControllerProbe {
    /// 轮询 `/version` 直到就绪、归属被拒绝或超时；`cancelled` 返回 true 时立即放弃
    /// （stop()/换代 已接管收尾，本探测不再上报）。
    pub(super) fn wait_ready(
        &self,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
        child_gone: impl Fn() -> bool,
    ) -> bool {
        wait_ready_with(timeout, cancelled, child_gone, || {
            crate::engine::api::probe_controller_version_status(
                &self.endpoint,
                &self.secret,
                self.expected_pid,
                Duration::from_millis(800),
            )
        })
    }
}
