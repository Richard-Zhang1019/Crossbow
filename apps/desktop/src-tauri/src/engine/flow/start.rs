// 内核启动、就绪等待与重启窗口重试（拆分自 engine/flow.rs）。
use super::reload_transaction::runtime_from;
use super::render::render_schema;
use crate::*;

/// 渲染当前档案并确保内核运行；替换运行中的内核使用 `core_restart`。
/// 安全模式（safe_mode）下跳过覆写链。
pub(crate) fn start_core(state: &AppState) -> Result<(), String> {
    start_core_checked(state).map_err(|error| error.message)
}

pub(crate) fn start_core_checked(
    state: &AppState,
) -> Result<(), crate::engine::manager::CoreStartError> {
    state.exit.ensure_open()?;
    let _op = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    start_core_holding_op(state)
}

/// 调用方已持有 core_op。需要把「改存储 + 启动」放进同一个临界区的路径
/// （安全模式恢复）直接调用它，不再取一次锁。
pub(crate) fn start_core_holding_op(
    state: &AppState,
) -> Result<(), crate::engine::manager::CoreStartError> {
    state.exit.ensure_open()?;
    // A diagnostic result can predate a successful rollback or another start.
    // Starting means ensure-running, never stop/reject an already healthy core.
    match state.core().status() {
        CoreStatus::Running => return Ok(()),
        CoreStatus::Starting => return wait_core_running(state).map_err(Into::into),
        _ => {}
    }
    start_core_locked_checked(state, None)
}

/// A successful spawn only means the process exists. Do not expose TUN or
/// system proxy as enabled until the controller confirms the core is ready.
pub(crate) fn wait_core_running(state: &AppState) -> Result<(), String> {
    wait_core_running_loop(
        || state.core().status(),
        || state.exit.ensure_open(),
        std::time::Duration::from_secs(120),
        std::time::Duration::from_millis(100),
    )
}

/// 轮询期间每轮都检查退出标志：关机/注销准备时不能被最长 120s 的启动
/// 等待拖住；错误立即可重试，内核由退出流程接手。
pub(super) fn wait_core_running_loop(
    mut status: impl FnMut() -> CoreStatus,
    mut ensure_open: impl FnMut() -> Result<(), String>,
    timeout: std::time::Duration,
    step: std::time::Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        ensure_open()?;
        match status() {
            CoreStatus::Running => return Ok(()),
            CoreStatus::Crashed(error) => return Err(error),
            CoreStatus::Stopped => return Err(tr_msg("内核已停止", "Core is stopped").into()),
            CoreStatus::Starting => {}
        }
        if std::time::Instant::now() >= deadline {
            return Err(tr_msg("等待内核启动超时", "Timed out waiting for core to start").into());
        }
        std::thread::sleep(step);
    }
}

/// 调用方必须已持有 core_op（start_core / restart_core 入口）。
pub(crate) fn start_core_locked(state: &AppState) -> Result<(), String> {
    start_core_locked_checked(state, None).map_err(|error| error.message)
}

/// `candidate` 是配置事务正在应用的草稿：内核按它渲染、启动。`None` 表示
/// 按已提交的存储启动。
pub(super) fn start_core_locked_checked(
    state: &AppState,
    candidate: Option<&mut crossbow_core::StoreSchema>,
) -> Result<(), crate::engine::manager::CoreStartError> {
    let safe = state.safe_mode.load(std::sync::atomic::Ordering::SeqCst);
    // 引擎设置跟内核要跑的那份配置走：应用草稿时，存储里还是旧状态。
    let engine = match &candidate {
        Some(draft) => draft.engine.clone(),
        None => {
            let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            if store.data().engine.allow_lan
                && store.data().engine.lan_auth_enabled
                && (store.data().engine.lan_auth_password.is_empty()
                    || store.data().engine.lan_auth_username.trim().is_empty())
            {
                let _ = store.transaction(|data| {
                    crossbow_core::model::ensure_lan_auth_credentials(&mut data.engine)?;
                    Ok(())
                });
            }
            store.data().engine.clone()
        }
    };
    let is_singbox = engine.engine == crossbow_core::Engine::SingBox;
    let need = if is_singbox { "sing-box" } else { "mihomo" };
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables, unused_mut))]
    let mut binary = ensure_engine_binary(state, need)?;
    let is_candidate = candidate.is_some();
    let rendered = match candidate {
        // 覆写错误记在草稿上，不进存储。
        Some(draft) => render_schema(draft, !safe)?,
        None => render_current(state, !safe)?,
    };
    // CoreManager::start synchronously notifies the status callback, which also
    // reads the store. No store guard may still be held here.
    let rt = runtime_from(&engine, 0, String::new());
    // TUN 模式：内核需 root 权限创建 utun。用 osascript 管理员授权把内核
    // 二进制 setuid root（一次性），再由应用正常拉起（子进程继承 root）。
    if rt.tun_enable {
        #[cfg(target_os = "macos")]
        {
            binary = crate::network::tun::ensure_root_binary(state, &binary)?;
            if binary != state.core().binary_path() {
                if !state.core().stop() {
                    return Err(tr_msg(
                        "旧内核未退出，已中止 TUN 内核切换",
                        "Previous core did not exit; TUN core switch aborted",
                    )
                    .into());
                }
                let rooted_core = CoreManager::new(binary, state.data_dir.join("runtime"));
                rooted_core.set_callback(core_status_callback(state.app.clone()));
                *state.core_slot.lock().unwrap_or_else(|e| e.into_inner()) = rooted_core;
            }
            // Preserve the path of any adopted legacy core until its stop
            // has been confirmed; recovery uses that path to identify it.
            crate::network::tun::cleanup_legacy_user_tun_binaries(&state.data_dir, None);
            // Keep Crossbow's own system proxy active; only a third-party
            // proxy would divert proxy-aware apps away from this TUN core.
            if !state.sysproxy.status().enabled {
                let _ = state.sysproxy.suspend_for_tun()?;
            }
            let res = state.core().start_checked(&rendered.config, &rt);
            if res.is_ok() && !is_candidate {
                publish_render_diagnostics(&state.app, &rendered.diagnostics);
            }
            return res;
        }
        #[cfg(target_os = "windows")]
        {
            // Windows TUN（#81）：内核须以 SYSTEM 运行创建 wintun 适配器，
            // GUI 无从提权——把「拉起进程」外包给特权服务（crossbow-service，
            // NSIS 注册开机自启），端口/密钥/配置注入/就绪探测仍由
            // CoreManager::start_with_spawner 统一簿记。
            // 服务只运行钉定的安装目录副本：引擎选中的是数据目录下载内核
            // 时（升级后常见），TUN 会话改用钉定副本，这里记录差异供诊断
            state.core().log_decision(&format!(
                "tun: engine core {} → service pinned sibling",
                binary.display()
            ));
            let spawner = crate::service_client::make_core_spawner(&binary)?;
            if !state.sysproxy.status().enabled {
                let _ = state.sysproxy.suspend_for_tun()?;
            }
            let res =
                state
                    .core()
                    .start_with_spawner_checked(&rendered.config, &rt, Box::new(spawner));
            if res.is_ok() && !is_candidate {
                publish_render_diagnostics(&state.app, &rendered.diagnostics);
            }
            return res;
        }
        #[cfg(target_os = "linux")]
        {
            if is_singbox {
                return Err(tr_msg(
                    "Linux TUN 当前仅支持 mihomo",
                    "Linux TUN currently only supports mihomo",
                )
                .into());
            }
            // Linux TUN 服务端永远跑安装时钉定的副本（linux_service::binary_path 的
            // CORE 常量，当前固定 mihomo）；非 TUN 模式直接跑用户空间副本，不在此限制（#560）。
            let service_core = crate::network::linux_service::binary_path();
            if !crate::engine::download::is_core_bin(&service_core, need) {
                return Err(trf!(
                    "Linux 系统服务当前固定运行 mihomo（{}），无法以 {need} 启动；请切回 mihomo 引擎后再启动",
                    "The Linux system service currently runs mihomo only ({}) and cannot start as {need}; switch back to mihomo first",
                    service_core.display()
                )
                .into());
            }
            crossbow_service::linux_network::ensure_available_with_wireguard(
                None,
                &[],
                engine.linux_wireguard_coexist,
            )?;
            let spawner =
                crate::network::linux_service::make_core_spawner(engine.linux_wireguard_coexist)?;
            let res =
                state
                    .core()
                    .start_with_spawner_checked(&rendered.config, &rt, Box::new(spawner));
            if res.is_ok() && !is_candidate {
                publish_render_diagnostics(&state.app, &rendered.diagnostics);
            }
            return res;
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            return Err(tr_msg(
                "当前平台暂不支持 TUN，请使用显式 HTTP/SOCKS 代理",
                "TUN is not yet supported on this platform; use explicit HTTP/SOCKS proxy",
            )
            .into());
        }
    }
    #[cfg(target_os = "macos")]
    {
        ensure_unprivileged_core_binary(state, need, binary)?;
    }
    let res = state.core().start_checked(&rendered.config, &rt);
    if res.is_ok() && !is_candidate {
        publish_render_diagnostics(&state.app, &rendered.diagnostics);
    }
    res
}

/// 内核重启窗口：控制接口暂时不可达时，节点操作最多等待的时长（#666）。
pub(crate) const CORE_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// 前端据此把「内核重启中」渲染成提示，而不是失败通知（#666）。
pub(crate) const CORE_RESTARTING_MARKER: &str = "core:restarting";

/// 控制接口是否应答。走 127.0.0.1，不需要系统网络，因此内核重启期间
/// （状态仍可能是 Running）也能分辨「还没起来」与「真的失败了」。
pub(crate) fn controller_answers(state: &AppState) -> bool {
    let Some(handle) = state.core().controller() else {
        return false;
    };
    crate::engine::api::probe_controller_version(
        &handle.endpoint,
        &handle.secret,
        handle.expected_pid,
        std::time::Duration::from_millis(800),
    )
}

/// 节点操作先执行；只有控制接口不可达（内核正在启动或重启）才等待就绪
/// 后重试一次。节点名不存在、控制器返回 4xx 等真实错误立即返回，不吞掉。
pub(crate) fn with_core_ready<T>(
    state: &AppState,
    op: impl Fn() -> Result<T, String>,
) -> Result<T, String> {
    use crate::engine::manager::CoreStatus;
    let waitable = matches!(
        state.core().status(),
        CoreStatus::Starting | CoreStatus::Running
    );
    if !waitable {
        return op();
    }
    retry_when_core_unready(
        op,
        || controller_answers(state),
        CORE_READY_TIMEOUT,
        std::time::Duration::from_millis(150),
    )
}

/// 可测试的重试骨架：第一次失败且控制接口不可达时轮询等待，重新就绪后
/// 重试一次；超时返回带 `CORE_RESTARTING_MARKER` 的错误。
pub(super) fn retry_when_core_unready<T>(
    op: impl Fn() -> Result<T, String>,
    ready: impl Fn() -> bool,
    timeout: std::time::Duration,
    step: std::time::Duration,
) -> Result<T, String> {
    match op() {
        Ok(value) => Ok(value),
        Err(first) if ready() => Err(first),
        Err(first) => {
            let started = std::time::Instant::now();
            while started.elapsed() < timeout {
                std::thread::sleep(step);
                if ready() {
                    return op();
                }
            }
            Err(format!("{CORE_RESTARTING_MARKER}: {first}"))
        }
    }
}

// ---------- 设置命令 ----------

#[derive(serde::Serialize)]
pub(crate) struct EngineView {
    pub(crate) engine: String,
    pub(crate) mixed_port: u16,
    pub(crate) allow_lan: bool,
    pub(crate) lan_auth_enabled: bool,
    pub(crate) lan_auth_username: String,
    pub(crate) lan_auth_password: String,
    pub(crate) lan_allowed_ips: Vec<String>,
    pub(crate) lan_port: u16,
    pub(crate) flag_emoji: bool,
    pub(crate) unified_delay: bool,
    pub(crate) linux_wireguard_coexist: bool,
    pub(crate) proxy_bypass: Vec<String>,
    /// 当前引擎对应内核是否已安装。
    pub(crate) core_installed: bool,
}
