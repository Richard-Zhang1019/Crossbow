//! 内核启动、接管、收养、轻量交接与停止生命周期。

use super::*;

const CONTROLLER_PORT_RETRY_LIMIT: usize = 3;

fn is_controller_port_conflict(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("controller port")
        && lower.contains("unavailable")
        && !error.contains("清理尚未完成")
}

#[cfg(any(windows, test))]
pub(super) fn named_pipe_binary_verified(
    binary_path: Option<&Path>,
    matches_binary: impl FnOnce(&Path) -> Option<bool>,
) -> bool {
    binary_path.is_some_and(|path| matches_binary(path) == Some(true))
}

impl CoreManager {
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

    pub(super) fn start_attempt(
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
        let singbox_dual_lan = engine_rt.engine == crossbow_core::Engine::SingBox
            && engine_rt.allow_lan
            && engine_rt.lan_auth.is_some();
        let address = if engine_rt.allow_lan && !singbox_dual_lan {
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
        let mut spawner = spawner;
        let mut avoid_ports = vec![engine_rt.mixed_port];
        if singbox_dual_lan {
            let lan_port = engine_rt.effective_lan_port();
            let lan_addr = SocketAddr::from(([0, 0, 0, 0], lan_port));
            let try_lan = || check_mixed_port_available(lan_addr);
            if let Err(e) = wait_for_mixed_port(&try_lan, Duration::from_secs(2)) {
                let message = crate::trf!(
                    "局域网代理端口 {} 无法绑定（{e}）。请更换混合监听端口，或关闭占用该端口的程序",
                    "LAN proxy port {} cannot bind ({e}). Change the mixed port or quit the app using it",
                    lan_port
                );
                self.shared.notify(CoreStatus::Crashed(message.clone()));
                return Err(CoreStartError::port_unavailable(lan_port, message));
            }
            avoid_ports.push(lan_port);
        }
        let max_attempts = if spawner.is_some() {
            CONTROLLER_PORT_RETRY_LIMIT
        } else {
            1
        };
        for attempt in 1..=max_attempts {
            let (endpoint, port_reservation, fallback) = match allocate_controller_endpoint(
                engine_rt.engine,
                spawner.is_some(),
                &self.shared.work_dir,
                &avoid_ports,
            ) {
                Ok(allocated) => allocated,
                Err(error) => {
                    let prev = {
                        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.controller.take().map(|h| h.endpoint)
                    };
                    if let Some(prev) = prev {
                        cleanup_unix_socket(&prev);
                    }
                    self.shared.notify(CoreStatus::Crashed(error.clone()));
                    return Err(error.into());
                }
            };
            let secret = Uuid::new_v4().simple().to_string();
            let rt = RuntimeConfig {
                controller: Some(endpoint.clone()),
                controller_port: endpoint.tcp_port().unwrap_or(0),
                controller_secret: secret.clone(),
                ..engine_rt.clone()
            };
            let mut final_config = match apply_runtime(base_config, &rt) {
                Ok(config) => config,
                Err(error) => {
                    let prev = {
                        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.controller.take().map(|h| h.endpoint)
                    };
                    if let Some(prev) = prev {
                        cleanup_unix_socket(&prev);
                    }
                    let msg = error.to_string();
                    self.shared.notify(CoreStatus::Crashed(msg));
                    return Err(error.into());
                }
            };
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
                        let prev = {
                            let mut inner =
                                self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                            inner.controller.take().map(|h| h.endpoint)
                        };
                        if let Some(prev) = prev {
                            cleanup_unix_socket(&prev);
                        }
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
            let generation = self.shared.next_generation();
            let handle = ControllerHandle {
                endpoint: endpoint.clone(),
                secret: secret.clone(),
                generation,
                expected_pid: None,
            };
            append_decision(
                &self.shared.work_dir,
                &format!(
                    "start: bin={} engine={:?} gen={generation} mixed={} ctrl={}{} cfg_head={:?}",
                    self.shared.binary_path.display(),
                    rt.engine,
                    rt.mixed_port,
                    endpoint.display_label(),
                    fallback.map(|f| format!(" ({f})")).unwrap_or_default(),
                    final_config.chars().take(48).collect::<String>(),
                ),
            );

            match &mut spawner {
                None => {
                    let previous_endpoint = {
                        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.stopping = false;
                        let prev = inner.controller.replace(handle.clone()).map(|h| h.endpoint);
                        inner.restarts.clear();
                        // 显式启动换了一份配置：上一次崩溃留下的自动重启暂停到此为止。
                        inner.restart_suspended = false;
                        prev
                    };
                    if let Some(prev) = previous_endpoint {
                        cleanup_unix_socket(&prev);
                    }
                    spawn_and_watch(self.shared.clone(), None, port_reservation);
                    return Ok(());
                }
                Some(spawn_fn) => {
                    let previous_endpoint = {
                        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.stopping = false;
                        // Defer publishing inner.controller until the service confirms launch,
                        // so a failed start never leaves an unlaunched/occupied foreign port.
                        let prev = inner.controller.take().map(|h| h.endpoint);
                        inner.restarts.clear();
                        inner.restart_suspended = false;
                        prev
                    };
                    if let Some(prev) = previous_endpoint {
                        cleanup_unix_socket(&prev);
                    }
                    // 与 spawn_child 相同约定：配置写盘 + 日志路径，交给服务拉起
                    let config_path = self.shared.work_dir.join("config.yaml");
                    if let Err(e) = fs_perms::write_private(&config_path, final_config.as_bytes()) {
                        let msg = format!("write config: {e}");
                        self.shared.notify(CoreStatus::Crashed(msg.clone()));
                        return Err(msg.into());
                    }
                    let log_path = self.shared.work_dir.join("core-stdio.log");
                    drop(port_reservation);
                    let pid = match spawn_fn(&config_path, &log_path) {
                        Ok(pid) => pid,
                        Err(error) => {
                            if attempt < max_attempts && is_controller_port_conflict(&error) {
                                if let Some(port) = endpoint.tcp_port() {
                                    avoid_ports.push(port);
                                }
                                append_decision(
                                    &self.shared.work_dir,
                                    &format!(
                                        "start: controller port conflict on attempt {attempt}/{max_attempts} ({}); retrying",
                                        endpoint.display_label()
                                    ),
                                );
                                continue;
                            }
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
                    let mut handle = handle;
                    handle.expected_pid = Some(pid);
                    {
                        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.external_pid = Some(pid);
                        inner.detached = true;
                        inner.external_binary = Some(actual_binary.clone());
                        inner.controller = Some(handle.clone());
                    }
                    if let Err(error) =
                        self.shared
                            .write_descriptor(pid, &endpoint, &secret, &actual_binary)
                    {
                        eprintln!("could not persist core descriptor: {error}");
                    }
                    // SYSTEM 内核归服务管理，这里只探测置 Running（无子进程句柄
                    // 可监视；死亡可感知性由 #20 健康监测的控制器探测兜底）
                    let shared = self.shared.clone();
                    crate::lifecycle::authorization::spawn_background(move || {
                        probe_external_core(shared, pid, handle);
                    });
                    #[cfg(target_os = "linux")]
                    watch_linux_service(self.shared.clone(), pid);
                    return Ok(());
                }
            }
        }
        Err("controller port retry exhausted".into())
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
        let Some(endpoint) = d.resolved_endpoint() else {
            let _ = std::fs::remove_file(Shared::descriptor_path(&self.shared.work_dir));
            return false;
        };
        #[cfg(unix)]
        if let Some(path) = endpoint.unix_path() {
            let parent_ok = path.parent().is_some_and(verify_private_socket_dir);
            if !path.exists() || !parent_ok {
                let _ = std::fs::remove_file(Shared::descriptor_path(&self.shared.work_dir));
                return false;
            }
        }
        #[cfg(windows)]
        if matches!(endpoint, ControllerEndpoint::NamedPipe { .. })
            && !named_pipe_binary_verified(d.binary_path.as_deref(), |path| {
                process_matches_binary(d.pid, path)
            })
        {
            let _ = std::fs::remove_file(Shared::descriptor_path(&self.shared.work_dir));
            return false;
        }
        let probe = ControllerProbe {
            endpoint: endpoint.clone(),
            secret: d.secret.clone(),
            expected_pid: Some(d.pid),
        };
        let timeout = if cfg!(windows) {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(15)
        };
        if !probe.wait_ready(timeout, || false, gone) {
            if kill_external_checked(d.pid, d.binary_path.as_deref(), Some(&self.shared.work_dir)) {
                cleanup_unix_socket(&endpoint);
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
        let generation = self.shared.next_generation();
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopping = false;
        inner.detached = true;
        inner.external_pid = Some(d.pid);
        inner.external_binary = d.binary_path.clone();
        inner.controller = Some(ControllerHandle {
            endpoint,
            secret: d.secret,
            generation,
            expected_pid: Some(d.pid),
        });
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
        let handle = inner.controller.as_ref().ok_or(crate::tr_msg(
            "内核缺少控制器信息，无法安全交接",
            "Core is missing controller info for safe handoff",
        ))?;
        let binary = inner
            .external_binary
            .as_deref()
            .unwrap_or(&self.shared.binary_path);
        self.shared
            .write_descriptor(pid, &handle.endpoint, &handle.secret, binary)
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
    pub(super) fn resume_after_failed_stop(&self, controller: Option<ControllerHandle>) {
        let Some(handle) = controller else {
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
            endpoint: handle.endpoint.clone(),
            secret: handle.secret.clone(),
            expected_pid: Some(pid),
        };
        if !probe.wait_ready(Duration::from_secs(2), || false, gone) {
            return;
        }
        let generation = self.shared.next_generation();
        {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.external_pid != Some(pid) {
                return;
            }
            inner.controller = Some(ControllerHandle {
                endpoint: handle.endpoint,
                secret: handle.secret,
                generation,
                expected_pid: Some(pid),
            });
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
        let prev_endpoint = {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopping = true;
            let prev = inner.controller.take().map(|h| h.endpoint);
            self.shared.next_generation();
            inner.detached = false;
            prev
        };
        let stopped = self.shared.kill_child();
        if let Some(ep) = prev_endpoint {
            if stopped {
                cleanup_unix_socket(&ep);
            }
        }
        if stopped {
            self.shared.seal_runtime_config_at_rest();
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
