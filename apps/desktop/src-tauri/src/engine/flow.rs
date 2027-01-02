// 内核启动/渲染/提交管线 helper（#423 Stage B 从 lib.rs 提取）。
use crate::*;

const CONFIG_OUTBOUND_PROBE_TARGETS: [&str; 2] = [
    "https://www.gstatic.com/generate_204",
    "https://cp.cloudflare.com/generate_204",
];
/// 渲染一份存储内容；覆写错误记在这份内容上，供 UI 展示。
fn render_schema(
    schema: &mut crossbow_core::StoreSchema,
    use_overrides: bool,
) -> Result<crossbow_core::Rendered, String> {
    match crossbow_core::render_config_with(schema, use_overrides) {
        Ok(r) => {
            platform::validate_config(schema.engine.engine, &r.config)?;
            // 不在这里落盘。配置事务确认之前，存储里只能有已提交的状态；
            // 渲染出来的覆写错误留在内存里，随下一次成功的保存写盘。
            schema.clear_override_errors();
            Ok(r)
        }
        Err(crossbow_core::RenderError::OverrideFailed { id, detail, .. }) => {
            schema.set_override_error(&id, Some(detail.clone()));
            Err(trf!("覆写执行失败：{detail}", "Override failed: {detail}"))
        }
        Err(e) => Err(e.to_string()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OverrideRenderStamp {
    id: String,
    kind: crossbow_core::OverrideKind,
    enabled: bool,
    content: String,
    last_error: Option<String>,
}

impl OverrideRenderStamp {
    fn capture(over: &crossbow_core::OverrideDef) -> Self {
        Self {
            id: over.id.clone(),
            kind: over.kind,
            enabled: over.enabled,
            content: over.content.clone(),
            last_error: over.last_error.clone(),
        }
    }

    fn matches_unchanged(&self, current: &crossbow_core::OverrideDef) -> bool {
        current.kind == self.kind
            && current.enabled == self.enabled
            && current.content == self.content
            && current.last_error == self.last_error
    }
}

fn apply_render_override_errors(
    data: &mut crossbow_core::StoreSchema,
    active_profile: &Option<String>,
    before: &[OverrideRenderStamp],
    after: &crossbow_core::StoreSchema,
) {
    if data.active_profile != *active_profile {
        return;
    }
    for stamp in before {
        let Some(rendered_over) = after.overrides.iter().find(|over| over.id == stamp.id) else {
            continue;
        };
        if rendered_over.last_error == stamp.last_error {
            continue;
        }
        // 渲染期间该 override 的内容/开关/类型/错误状态若被并发修改，保留新状态，不覆盖。
        let unchanged = data
            .overrides
            .iter()
            .find(|over| over.id == stamp.id)
            .is_some_and(|over| stamp.matches_unchanged(over));
        if unchanged {
            data.set_override_error(&stamp.id, rendered_over.last_error.clone());
        }
    }
}

/// 渲染已提交的当前配置（记录覆写错误到 store，供 UI 展示）。
///
/// 渲染可能执行外部覆写脚本，耗时不可控；锁内只克隆配置，渲染在锁外进行。
/// 完成后只按 override id 回写本次渲染真正改变的 last_error，期间并发写入
/// store 的其他修改（包括别的 override 错误）或新修改过的覆写脚本不会被旧报错覆盖。
pub(crate) fn render_current(
    state: &AppState,
    use_overrides: bool,
) -> Result<crossbow_core::Rendered, String> {
    let mut snapshot = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().clone()
    };
    let active_profile = snapshot.active_profile.clone();
    let before: Vec<OverrideRenderStamp> = snapshot
        .overrides
        .iter()
        .map(OverrideRenderStamp::capture)
        .collect();
    let rendered = render_schema(&mut snapshot, use_overrides);
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        apply_render_override_errors(store.data_mut(), &active_profile, &before, &snapshot);
    }
    rendered
}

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
fn wait_core_running_loop(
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
fn start_core_locked_checked(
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

pub(crate) fn missing_core_error(need: &str) -> String {
    trf!(
        "内核「{need}」未安装 — 到设置页下载对应内核后再启动",
        "Core \"{need}\" is not installed; download it in Settings before starting"
    )
}

/// 管理器持有的二进制与目标引擎不一致时（引擎切换、冷启动回退），就地换核。
/// 返回换核后实际使用的二进制路径。
pub(crate) fn ensure_engine_binary(state: &AppState, need: &str) -> Result<PathBuf, String> {
    let cur = state.core().binary_path();
    state.core().log_decision(&format!(
        "ensure: need={need} cur={} cur_exists={}",
        cur.display(),
        cur.exists()
    ));
    if cur.exists() && crate::engine::download::is_core_bin(&cur, need) {
        return Ok(cur);
    }
    let Some(p) = crate::engine::download::resolve_core_for(&state.data_dir, Some(need)) else {
        return Err(missing_core_error(need));
    };
    if !state.core().stop() {
        return Err(tr_msg(
            "旧内核未退出，已中止内核切换",
            "Previous core did not exit; core switch aborted",
        )
        .into());
    }
    let new_core = CoreManager::new(p.clone(), state.data_dir.join("runtime"));
    // 换核 = 新管理器：必须重挂状态回调（托盘速率/前端事件/崩溃守卫都靠它）
    new_core.set_callback(core_status_callback(state.app.clone()));
    *state.core_slot.lock().unwrap_or_else(|e| e.into_inner()) = new_core;
    state
        .core()
        .log_decision(&format!("ensure: swapped to {}", p.display()));
    Ok(p)
}

/// TUN 授权副本长期保留 setuid，但 TUN 关闭后切回普通内核副本，
/// 避免普通代理运行时也以 root 身份启动。
#[cfg(target_os = "macos")]
pub(crate) fn ensure_unprivileged_core_binary(
    state: &AppState,
    need: &str,
    current: PathBuf,
) -> Result<PathBuf, String> {
    if !crate::network::tun::is_tun_binary_path(&state.data_dir, &current) {
        return Ok(current);
    }
    let Some(binary) = crate::engine::download::resolve_core_for(&state.data_dir, Some(need))
    else {
        return Err(missing_core_error(need));
    };
    if !state.core().stop() {
        return Err(tr_msg(
            "TUN 内核未退出，已中止普通内核启动",
            "TUN core did not exit; regular core startup aborted",
        )
        .into());
    }
    let new_core = CoreManager::new(binary.clone(), state.data_dir.join("runtime"));
    new_core.set_callback(core_status_callback(state.app.clone()));
    *state.core_slot.lock().unwrap_or_else(|e| e.into_inner()) = new_core;
    Ok(binary)
}

/// 改存储里的配置，并让正在跑的内核跟上。
///
/// 修改先落在草稿上，内核用草稿渲染、启动（见 `StagedConfig`）。渲染失败、
/// 热重载失败、重启失败，或者新配置破坏了原本可用的出口，就把内核和系统
/// 代理退回改之前；已提交的存储从头到尾没动过。新状态只有在内核确认就绪
/// 且出口没有变差，或内核本来没在跑时，才写进存储。
///
/// `mutate` 会被调用两次：一次作用在草稿上，一次在提交时作用到当时最新的
/// 已提交状态上。它只改自己关心的字段，才能保住事务期间别的修改。
///
/// TUN 开关不走这里。它要换特权进程，仍由各平台 `toggle_tun` 处理。
pub(crate) fn commit_config_change(
    state: &AppState,
    mutate: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
) -> Result<(), String> {
    commit_config_change_inner(state, mutate, false)
}

pub(crate) fn commit_config_change_inner(
    state: &AppState,
    mutate: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
    exit_safe_mode: bool,
) -> Result<(), String> {
    let op = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    commit_config_change_locked(state, &op, mutate, exit_safe_mode)
}

/// 改动只写存储，但「要不要让内核跟上」取决于当前配置的命令走这里：
/// 判断和写入都在 core_op 里完成，当前配置不会在两者之间被别的事务换掉。
/// 影响正在运行的配置就走完整的配置事务，否则只写存储。
pub(crate) fn commit_config_edit(
    state: &AppState,
    affects_running: impl Fn(&crossbow_core::StoreSchema) -> bool,
    edit: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
) -> Result<(), String> {
    let op = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    let affects = affects_running(state.store.lock().unwrap_or_else(|e| e.into_inner()).data());
    if affects {
        commit_config_change_locked(state, &op, edit, false)
    } else {
        state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transaction(edit)
    }
}

pub(crate) fn commit_config_change_locked(
    state: &AppState,
    _op: &std::sync::MutexGuard<'_, ()>,
    mutate: impl Fn(&mut crossbow_core::StoreSchema) -> Result<(), String>,
    exit_safe_mode: bool,
) -> Result<(), String> {
    state.exit.ensure_open()?;
    crate::diagnostics::fault_evidence::invalidate();
    let _recovery = state.begin_config_transition();
    let before = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .clone();
    // 修改落在草稿上。确认之前存储不动，期间别的命令保存的仍是已提交的状态。
    let staged = crate::engine::config_transition::StagedConfig::stage(&before, &mutate)?;
    if staged.after.engine.tun_enable != before.engine.tun_enable {
        return Err(tr_msg(
            "TUN 开关不走配置切换",
            "TUN switch does not use configuration transactions",
        )
        .into());
    }
    let previous_safe = state.safe_mode.load(std::sync::atomic::Ordering::SeqCst);
    let proxy = state.sysproxy.status();
    if exit_safe_mode {
        state
            .safe_mode
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    let old_config = state.core().current_config();
    let status = state.core().status();
    let running = matches!(status, CoreStatus::Running | CoreStatus::Starting);
    let live = crate::engine::config_transition::LiveCore {
        running,
        mihomo: before.engine.engine == crossbow_core::Engine::Mihomo
            && status == CoreStatus::Running,
        controller: state.core().controller().is_some(),
        cached_config: old_config.is_some(),
        service_managed: cfg!(any(windows, target_os = "linux")) && before.engine.tun_enable,
    };
    let after = &staged.after;
    let lan_security_changed = before.engine.lan_auth_enabled != after.engine.lan_auth_enabled
        || before.engine.lan_auth_username != after.engine.lan_auth_username
        || before.engine.lan_auth_password != after.engine.lan_auth_password
        || before.engine.lan_allowed_ips != after.engine.lan_allowed_ips;
    // Older macOS releases could leave a privileged core running after turning
    // TUN off. Never reload regular-mode config into such an adopted process.
    #[cfg(target_os = "macos")]
    let leaving_privileged_core = !after.engine.tun_enable
        && crate::network::tun::is_tun_binary_path(&state.data_dir, &state.core().binary_path());
    #[cfg(not(target_os = "macos"))]
    let leaving_privileged_core = false;
    let plan = if leaving_privileged_core
        || crate::engine::config_transition::needs_new_process(
            before.engine.engine,
            after.engine.engine,
            before.engine.mixed_port,
            after.engine.mixed_port,
            before.engine.allow_lan,
            after.engine.allow_lan,
            lan_security_changed,
            before.engine.tun_enable,
            after.engine.tun_enable,
        ) {
        crate::engine::config_transition::plan_identity(live)
    } else {
        crate::engine::config_transition::plan_content(live)
    };
    state
        .core()
        .log_decision(&format!("config change: {plan:?}"));
    let verify_outbound = should_verify_outbound(live.mihomo, &before, after);
    let warn_switched_outbound = should_warn_switched_outbound(live.mihomo, &before, after);
    let switched_profile_id = after.active_profile.clone();
    let profile_changed = before.active_profile != after.active_profile;
    let engine_changed = before.engine.engine != after.engine.engine;
    let mut transaction = ConfigChange {
        state,
        before,
        staged,
        previous_safe,
        proxy,
        old_config,
        plan,
        verify_outbound,
        rendered: false,
        diagnostics: Vec::new(),
        touched_core: false,
        restarted: false,
        stopped: false,
    };
    let result = {
        // Serialize manual node selections with the pre/post measurements.
        let _selection =
            verify_outbound.then(|| state.proxy_op.lock().unwrap_or_else(|e| e.into_inner()));
        crate::engine::config_transition::execute(&mut transaction)
    };
    // Rollback may have changed the actual proxy state, even when it failed.
    let _ = state.app.emit("sysproxy://status", state.sysproxy.status());
    if result.is_ok() {
        if transaction.rendered {
            publish_render_diagnostics(&state.app, &transaction.diagnostics);
        }
        if running {
            // A successful reload does not produce a CoreManager Running callback.
            // Invalidate the old group's cache before fetching the new group order.
            state
                .node_menu
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .invalidate_config();
            #[cfg(target_os = "macos")]
            refresh_tray_nodes(&state.app, false);
        }
        if warn_switched_outbound && running {
            let probe_gen =
                PROFILE_SWITCH_PROBE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            notifications::resolve(&state.app, PROFILE_SWITCH_OUTBOUND_SOURCE);
            let expected_rev = state
                .node_delay_revision
                .load(std::sync::atomic::Ordering::SeqCst);
            let expected_pid = state.core().pid();
            spawn_profile_switch_outbound_check(
                state.app.clone(),
                switched_profile_id,
                probe_gen,
                expected_rev,
                expected_pid,
            );
        } else if profile_changed || engine_changed || verify_outbound {
            clear_profile_switch_outbound_notice(&state.app);
        }
    }
    let _ = state.app.emit("core://status", state.core().status());
    sync_tray_traffic(&state.app);
    sync_traffic_stats(&state.app);
    update_logs_persistence(&state.app);
    refresh_tray(&state.app);
    result
}

pub(crate) struct ConfigChange<'a> {
    state: &'a AppState,
    before: crossbow_core::StoreSchema,
    /// 本次修改和内核将要运行的草稿。提交时重新作用到最新的已提交状态上。
    staged: crate::engine::config_transition::StagedConfig<'a>,
    previous_safe: bool,
    proxy: SysProxyStatus,
    old_config: Option<String>,
    plan: crate::engine::config_transition::Plan,
    verify_outbound: bool,
    /// 草稿已渲染通过。内核本来没在跑的事务不渲染。
    rendered: bool,
    diagnostics: Vec<crossbow_core::ConfigDiagnostic>,
    touched_core: bool,
    restarted: bool,
    stopped: bool,
}

impl ConfigChange<'_> {
    /// `staged`：应用新配置，内核按草稿启动；否则是回退，内核按已提交的存储启动。
    fn restart(&mut self, staged: bool) -> Result<(), String> {
        self.restarted = true;
        if !self.state.core().stop() {
            return Err(tr_msg(
                "旧内核未退出，已中止切换",
                "Previous core did not exit; switch aborted",
            )
            .into());
        }
        self.stopped = true;
        self.touched_core = true;
        let candidate = staged.then_some(&mut self.staged.after);
        start_core_locked_checked(self.state, candidate)
            .map_err(|error| error.message)
            .and_then(|()| wait_core_running(self.state))
    }

    fn restore_runtime(&mut self) -> Result<(), String> {
        if self.restarted && !self.stopped {
            return Err(tr_msg(
                "无法确认旧内核已停止，保留现场供重试",
                "Could not confirm previous core stopped; preserving state for retry",
            )
            .into());
        }
        if !self.touched_core {
            return Ok(());
        }
        let mut reload_error = None;
        if !self.restarted {
            if let Some(old) = &self.old_config {
                match reload_final_config(self.state, old) {
                    Ok(()) => return Ok(()),
                    Err(error) => reload_error = Some(error),
                }
            }
        }
        // Stop failed candidates and their restart watchers before restoring.
        self.restart(false).map_err(|error| match reload_error {
            Some(reload) => trf!(
                "旧配置重载失败：{reload}；重启失败：{error}",
                "Reloading previous config failed: {reload}; restart failed: {error}"
            ),
            None => error,
        })
    }
}

impl crate::engine::config_transition::Transaction for ConfigChange<'_> {
    fn probe_outbound(&mut self) -> Option<bool> {
        if !self.verify_outbound {
            return None;
        }
        controller_client(self.state)
            .ok()?
            .probe_config_outbound(CONFIG_OUTBOUND_PROBE_TARGETS)
    }

    fn apply(&mut self) -> Result<(), String> {
        if self.plan == crate::engine::config_transition::Plan::PersistOnly {
            return Ok(());
        }
        // Render/validate before stopping a healthy core. A broken override must
        // not interrupt the current network merely to discover it cannot render.
        let use_overrides = !self
            .state
            .safe_mode
            .load(std::sync::atomic::Ordering::SeqCst);
        let rendered = render_schema(&mut self.staged.after, use_overrides)?;
        self.rendered = true;
        self.diagnostics = rendered.diagnostics.clone();
        // Only a hot reload keeps the current controller session. A restart
        // stops the old core and start_checked allocates a fresh endpoint;
        // carrying e.g. an old mihomo UDS/pipe endpoint into a sing-box
        // runtime would make apply_runtime_singbox reject the switch.
        let controller = controller_for_plan(self.plan, self.state.core().controller());
        let (endpoint, secret) = match controller {
            Some(handle) => (Some(handle.endpoint), handle.secret),
            None => (None, String::new()),
        };
        let mut rt = runtime_from(
            &self.staged.after.engine,
            endpoint.as_ref().and_then(|ep| ep.tcp_port()).unwrap_or(0),
            secret,
        );
        rt.controller = endpoint;
        let final_config = crossbow_core::apply_runtime(&rendered.config, &rt)?;
        if self.plan == crate::engine::config_transition::Plan::HotReload {
            self.touched_core = true;
            if let Err(error) = reload_final_config(self.state, &final_config) {
                self.state
                    .core()
                    .log_decision(&format!("hot reload failed, restarting: {error}"));
                self.restart(true).map_err(|restart| {
                    trf!(
                        "热重载失败：{error}；重启失败：{restart}",
                        "Hot reload failed: {error}; restart failed: {restart}"
                    )
                })?;
            }
        } else {
            self.restart(true)?;
        }
        // Proxy retargeting is part of the transaction, before persistence.
        if self.proxy.enabled {
            restore_config_proxy(
                self.state,
                SysProxyStatus {
                    enabled: true,
                    port: self.staged.after.engine.mixed_port,
                },
                self.staged.after.engine.tun_enable,
            )?;
        }
        Ok(())
    }

    fn persist(&mut self) -> Result<(), String> {
        self.staged.commit(&self.state.store, self.rendered)
    }

    fn rollback(&mut self) -> Result<(), String> {
        self.state
            .safe_mode
            .store(self.previous_safe, std::sync::atomic::Ordering::SeqCst);
        let mut errors = Vec::new();
        // The committed store was never modified; only the runtime needs restoring.
        let runtime_ok = match self.restore_runtime() {
            Ok(()) => true,
            Err(error) => {
                errors.push(trf!(
                    "旧内核恢复失败：{error}",
                    "Failed to restore previous core: {error}"
                ));
                false
            }
        };
        if runtime_ok {
            if let Err(error) =
                restore_config_proxy(self.state, self.proxy, self.before.engine.tun_enable)
            {
                errors.push(trf!(
                    "系统代理恢复失败：{error}",
                    "Failed to restore system proxy: {error}"
                ));
            }
        } else if self.stopped && self.state.core().stop() {
            // Only restore third-party TUN proxy settings once our routes are gone.
            if let Err(error) = recover_config_network(self.state) {
                errors.push(error);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(tr_msg("；", "; ")))
        }
    }
}

fn controller_for_plan(
    plan: crate::engine::config_transition::Plan,
    controller: Option<crate::engine::api::ControllerHandle>,
) -> Option<crate::engine::api::ControllerHandle> {
    if plan == crate::engine::config_transition::Plan::HotReload {
        controller
    } else {
        None
    }
}

pub(crate) fn reload_final_config(state: &AppState, config: &str) -> Result<(), String> {
    let handle = state.core().controller().ok_or_else(|| {
        tr_msg(
            "控制器不可用，无法热重载",
            "Controller unavailable; cannot hot-reload",
        )
    })?;
    let core = state.core();
    core.write_config_file(config)?;
    crate::engine::api::Controller::from_handle(&handle).reload_config(&core.config_path())?;
    if !core.is_current_generation(handle.generation) {
        return Err(tr_msg(
            "热重载期间内核会话已切换，已放弃写入旧配置缓存",
            "Core session changed during hot reload; skipped stale config cache update",
        )
        .into());
    }
    core.replace_cached_config(config.to_string());
    Ok(())
}

pub(crate) fn restore_config_proxy(
    state: &AppState,
    expected: SysProxyStatus,
    tun: bool,
) -> Result<(), String> {
    let actual = state.sysproxy.status();
    if actual.enabled == expected.enabled && (!expected.enabled || actual.port == expected.port) {
        return Ok(());
    }
    if expected.enabled {
        if tun {
            state.sysproxy.enable_during_tun(expected.port)
        } else {
            state.sysproxy.enable(expected.port)
        }
    } else if tun {
        state.sysproxy.disable_during_tun()
    } else {
        state.sysproxy.disable()
    }
}

/// 内核这次启动要用的运行参数。`engine` 取自内核将要运行的那份配置：配置
/// 事务应用草稿时，存储里还是旧状态。
fn runtime_from(
    engine: &crossbow_core::EngineConfig,
    controller_port: u16,
    controller_secret: String,
) -> RuntimeConfig {
    // v6 双栈注入与原生 v6 可达性联动（#136）：v4-only 网络上 DIRECT
    // 的 v6 目的地发不出去，只会在日志里刷 no route to host。
    #[cfg(target_os = "macos")]
    let native_ipv6 = !engine.tun_enable || crate::network::tun::has_native_ipv6();
    #[cfg(not(target_os = "macos"))]
    let native_ipv6 = true;
    runtime_from_engine(engine, controller_port, controller_secret, native_ipv6)
}

fn runtime_from_engine(
    engine: &crossbow_core::EngineConfig,
    controller_port: u16,
    controller_secret: String,
    native_ipv6: bool,
) -> RuntimeConfig {
    let lan_auth =
        (engine.allow_lan && engine.lan_auth_enabled).then(|| crossbow_core::runtime::LanAuth {
            username: engine.lan_auth_username.clone(),
            password: engine.lan_auth_password.clone(),
        });
    RuntimeConfig {
        engine: engine.engine,
        mixed_port: engine.mixed_port,
        allow_lan: engine.allow_lan,
        lan_auth,
        lan_allowed_ips: engine.lan_allowed_ips.clone(),
        controller: None,
        controller_port,
        controller_secret,
        log_level: "info".into(),
        tun_enable: engine.tun_enable,
        native_ipv6,
        unified_delay: engine.unified_delay,
    }
}

pub(crate) fn recover_config_network(state: &AppState) -> Result<(), String> {
    let tun = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let proxy = state.sysproxy.disable();
    let tun_proxy = if tun {
        state.sysproxy.recover_tun_without_core()
    } else {
        Ok(())
    };
    #[cfg(target_os = "macos")]
    if tun {
        state.core().log_decision(&format!(
            "tun cleanup: system_proxy_restored={} {}",
            proxy.is_ok() && tun_proxy.is_ok(),
            crate::engine::manager::tun_route_diagnostics(),
        ));
    }
    match (proxy, tun_proxy) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(a), Err(b)) => Err(trf!(
            "系统代理恢复失败：{a}；TUN 代理恢复失败：{b}",
            "System proxy restore failed: {a}; TUN proxy restore failed: {b}"
        )),
        (Err(error), _) | (_, Err(error)) => Err(error),
    }
}

#[derive(serde::Serialize)]
// 前端 ipc.ts 的类型是 { enabled, ready, coreRunning }（camelCase）：缺这个重命名时
// core_running 会发出而 coreRunning 恒为 undefined（#753）。
#[serde(rename_all = "camelCase")]
pub(crate) struct TunStatus {
    pub(crate) enabled: bool,
    /// 内核二进制已 setuid root（可无感开 TUN）
    pub(crate) ready: bool,
    #[cfg(target_os = "macos")]
    pub(crate) can_revoke: bool,
    pub(crate) core_running: bool,
}

// ---------- 内核与系统代理命令 ----------

// ---------- WS 数据桥命令（页面挂载订阅、卸载退订） ----------

pub(crate) fn require_controller(
    state: &AppState,
) -> Result<crate::engine::api::ControllerHandle, String> {
    state
        .core()
        .controller()
        .ok_or_else(|| tr_msg("内核未运行", "Core is not running").to_string())
}

// ---------- 诊断 ----------

/// 从最终配置提取兜底出口目标：mihomo YAML 取 MATCH 行的 target；
/// sing-box JSON 取 route.final。/rules 无 MATCH 规则时（sing-box）用它。
pub(crate) fn extract_final_outbound(cfg: &str) -> Option<String> {
    if cfg.trim_start().starts_with('{') {
        let v: serde_json::Value = serde_json::from_str(cfg).ok()?;
        v.get("route")?.get("final")?.as_str().map(String::from)
    } else {
        cfg.lines()
            .rev()
            .find(|l| l.trim_start().to_lowercase().starts_with("match,"))
            .and_then(|l| l.split(',').nth(1))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

// ---------- 内核安装命令 ----------

pub(crate) fn core_install_inner(
    app: AppHandle,
    engine: Option<String>,
) -> Result<CoreBinaryInfo, String> {
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let kind = match engine.as_deref() {
        Some("singbox") => crate::engine::download::CoreKind::SingBox,
        _ => crate::engine::download::CoreKind::Mihomo,
    };
    let h = app.clone();
    let info =
        crate::engine::download::install_core(&data_dir, kind, &move |p: InstallProgress| {
            let mut notice = notifications::Notice::new(
                notifications::Kind::Progress,
                "core.install",
                "core-download",
            );
            notice.description = p.stage.clone();
            notifications::publish(&h, notice);
        })?;
    // #466：下载只暂存二进制，不停当前内核、不替换管理器——启用动作
    // 交给 set_engine 的可回滚切换事务（needs_new_process + 运行时就绪
    // 检查）。旧实现在此提前停核并替换管理器，前端随后 setEngine 时
    // 事务看到内核已停止会选 PersistOnly，混合端口无内核监听。
    // 新二进制由切换事务的 ensure_engine_binary 从数据目录解析。
    Ok(CoreBinaryInfo {
        path: info.display().to_string(),
        source: "data".into(),
        version: core_version_of(&info).unwrap_or_default(),
    })
}

/// 内核版本（执行 `<bin> -v` 首行）；sing-box 只认 `version` 子命令，依次尝试。
pub(crate) fn core_version_of(bin: &PathBuf) -> Option<String> {
    for flag in ["-v", "version"] {
        let Ok(out) = crate::process::command(bin).arg(flag).output() else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let first = String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_string();
        if !first.is_empty() {
            return Some(first);
        }
    }
    None
}

// ---------- 代理组命令（代理页） ----------

pub(crate) fn controller_client(
    state: &AppState,
) -> Result<crate::engine::api::Controller, String> {
    let handle = state
        .core()
        .controller()
        .ok_or_else(|| tr_msg("内核未运行", "Core is not running").to_string())?;
    Ok(crate::engine::api::Controller::from_handle(&handle))
}

/// 同 profile_group_order，但直接吃配置文本。
pub fn profile_group_order_str(content: &str) -> Vec<String> {
    serde_yaml::from_str::<serde_yaml::Value>(content)
        .ok()
        .and_then(|v| {
            v.get("proxy-groups")
                .and_then(|g| g.as_sequence())
                .map(|seq| {
                    seq.iter()
                        .filter_map(|g| g.get("name").and_then(|n| n.as_str()).map(String::from))
                        .collect()
                })
        })
        .unwrap_or_default()
}

pub(crate) fn select_proxy_inner(state: &AppState, group: &str, name: &str) -> Result<(), String> {
    let _op = state.proxy_op.lock().unwrap_or_else(|e| e.into_inner());
    controller_client(state)?.select_proxy(group, name)?;
    clear_profile_switch_outbound_notice(&state.app);
    let _ = state.app.emit("proxy://selection-changed", ());
    Ok(())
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
fn retry_when_core_unready<T>(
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

// Network probes run off the GUI thread with bounded timeouts.

// 必须异步 + spawn_blocking：detect 内部跑 ps/netstat 子进程（秒级），
// 同步命令会在主线程执行直接卡死整个 UI（实测 hang 1.07s 报告）。

// ---------- 深链接 ----------

const PROFILE_SWITCH_OUTBOUND_SOURCE: &str = "profile-switch-outbound";
static PROFILE_SWITCH_PROBE_GEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(crate) fn clear_profile_switch_outbound_notice(app: &AppHandle) {
    PROFILE_SWITCH_PROBE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    notifications::resolve(app, PROFILE_SWITCH_OUTBOUND_SOURCE);
}

fn profile_switch_probe_is_current(
    expected_gen: u64,
    current_gen: u64,
    session_current: bool,
    expected_rev: u64,
    current_rev: u64,
    expected_profile: &Option<String>,
    current_profile: &Option<String>,
) -> bool {
    expected_gen == current_gen
        && session_current
        && expected_rev == current_rev
        && expected_profile == current_profile
}

/// #451 的出口连通性回滚门控仅用于「同配置内容更新 / DNS 变更」，
/// 用户主动切换 `active_profile` 时不因新配置默认出口不可达而阻断并回滚（#836）。
pub(crate) fn should_verify_outbound(
    live_mihomo: bool,
    before: &crossbow_core::StoreSchema,
    after: &crossbow_core::StoreSchema,
) -> bool {
    if !live_mihomo || after.engine.engine != crossbow_core::Engine::Mihomo {
        return false;
    }
    if before.active_profile != after.active_profile {
        return false;
    }
    if before.dns != after.dns {
        return true;
    }
    let old_content = before
        .active_profile
        .as_deref()
        .and_then(|id| before.profile(id))
        .map(|p| p.content.as_str());
    let new_content = after
        .active_profile
        .as_deref()
        .and_then(|id| after.profile(id))
        .map(|p| p.content.as_str());
    old_content != new_content
}

/// 切换配置成功后若在运行 mihomo，后台异步复核默认出口并发非阻断告警（#836）。
pub(crate) fn should_warn_switched_outbound(
    live_mihomo: bool,
    before: &crossbow_core::StoreSchema,
    after: &crossbow_core::StoreSchema,
) -> bool {
    live_mihomo
        && after.engine.engine == crossbow_core::Engine::Mihomo
        && before.active_profile != after.active_profile
        && after.active_profile.is_some()
}

fn format_outbound_unreachable_details(
    outcome: &crate::engine::api::OutboundProbeOutcome,
) -> String {
    let mut route_parts = Vec::new();
    if let Some(group) = &outcome.target_group {
        route_parts.push(group.as_str());
    }
    if let Some(auto) = &outcome.auto_group {
        if outcome.target_group.as_deref() != Some(auto.as_str()) {
            route_parts.push(auto.as_str());
        }
    }
    if let Some(node) = &outcome.node {
        if route_parts.last().copied() != Some(node.as_str()) {
            route_parts.push(node.as_str());
        }
    }
    let route = if route_parts.is_empty() {
        "unknown".to_string()
    } else {
        route_parts.join(" -> ")
    };
    match outcome.last_error.as_deref() {
        Some(reason) if !reason.is_empty() => format!("{route} ({reason})"),
        _ => route,
    }
}

struct ProbeWorkerState<J> {
    running: bool,
    pending: Option<J>,
}

struct CoalescingProbeWorker<J> {
    state: std::sync::Mutex<ProbeWorkerState<J>>,
}

struct ProbeWorkerGuard<'a, J> {
    worker: &'a CoalescingProbeWorker<J>,
    armed: bool,
}

impl<J> Drop for ProbeWorkerGuard<'_, J> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.worker.state.lock().unwrap_or_else(|e| e.into_inner());
            state.running = false;
        }
    }
}

impl<J: Send + 'static> CoalescingProbeWorker<J> {
    const fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(ProbeWorkerState {
                running: false,
                pending: None,
            }),
        }
    }

    fn submit(&'static self, job: J, mut run_job: impl FnMut(J) + Send + 'static) {
        let should_spawn = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = Some(job);
            if state.running {
                false
            } else {
                state.running = true;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("outbound-probe".into())
            .spawn(move || {
                let mut guard = ProbeWorkerGuard {
                    worker: self,
                    armed: true,
                };
                loop {
                    let next = {
                        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        match state.pending.take() {
                            Some(job) => Some(job),
                            None => {
                                state.running = false;
                                guard.armed = false;
                                None
                            }
                        }
                    };
                    let Some(job) = next else {
                        break;
                    };
                    run_job(job);
                }
            });
        if spawned.is_err() {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.running = false;
        }
    }
}

struct ProfileSwitchProbeJob {
    app: AppHandle,
    expected_profile: Option<String>,
    probe_gen: u64,
    expected_rev: u64,
    expected_pid: Option<u32>,
}

fn profile_switch_probe_worker() -> &'static CoalescingProbeWorker<ProfileSwitchProbeJob> {
    static WORKER: std::sync::OnceLock<CoalescingProbeWorker<ProfileSwitchProbeJob>> =
        std::sync::OnceLock::new();
    WORKER.get_or_init(CoalescingProbeWorker::new)
}

fn run_profile_switch_outbound_check(job: ProfileSwitchProbeJob) {
    let ProfileSwitchProbeJob {
        app,
        expected_profile,
        probe_gen,
        expected_rev,
        expected_pid,
    } = job;
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let still_current = |state: &AppState| -> bool {
        let current_profile = state
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .active_profile
            .clone();
        profile_switch_probe_is_current(
            probe_gen,
            PROFILE_SWITCH_PROBE_GEN.load(std::sync::atomic::Ordering::SeqCst),
            state.node_delay_session_current(expected_pid),
            expected_rev,
            state
                .node_delay_revision
                .load(std::sync::atomic::Ordering::SeqCst),
            &expected_profile,
            &current_profile,
        )
    };
    if !still_current(&state) {
        return;
    }
    let Ok(client) = controller_client(&state) else {
        return;
    };
    let outcome = client.probe_config_outbound_detailed(CONFIG_OUTBOUND_PROBE_TARGETS);
    if !still_current(&state) {
        return;
    }
    match outcome.reachable {
        Some(true) => notifications::resolve(&app, PROFILE_SWITCH_OUTBOUND_SOURCE),
        Some(false) => {
            let mut notice = notifications::Notice::new(
                notifications::Kind::Warning,
                "profile.outboundUnreachable",
                PROFILE_SWITCH_OUTBOUND_SOURCE,
            );
            notice.details = format_outbound_unreachable_details(&outcome);
            notice.actions = vec![
                notifications::Action::Nodes,
                notifications::Action::Diagnostics,
            ];
            notifications::publish(&app, notice);
        }
        None => {}
    }
}

fn spawn_profile_switch_outbound_check(
    app: AppHandle,
    expected_profile: Option<String>,
    probe_gen: u64,
    expected_rev: u64,
    expected_pid: Option<u32>,
) {
    profile_switch_probe_worker().submit(
        ProfileSwitchProbeJob {
            app,
            expected_profile,
            probe_gen,
            expected_rev,
            expected_pid,
        },
        run_profile_switch_outbound_check,
    );
}

#[cfg(test)]
mod restart_window_tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    #[test]
    fn fast_path_does_not_wait() {
        let calls = Cell::new(0);
        let out = retry_when_core_unready(
            || {
                calls.set(calls.get() + 1);
                Ok::<u8, String>(7)
            },
            || false,
            Duration::from_millis(50),
            Duration::from_millis(1),
        );
        assert_eq!(out.unwrap(), 7);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn real_error_is_not_swallowed() {
        let calls = Cell::new(0);
        let out = retry_when_core_unready(
            || {
                calls.set(calls.get() + 1);
                Err::<(), String>("节点不存在".into())
            },
            || true,
            Duration::from_millis(50),
            Duration::from_millis(1),
        );
        assert_eq!(out.unwrap_err(), "节点不存在");
        assert_eq!(calls.get(), 1, "真实错误不重试");
    }

    #[test]
    fn waits_for_restarting_core_then_retries() {
        let attempts = Cell::new(0);
        let checks = Cell::new(0);
        let out = retry_when_core_unready(
            || {
                attempts.set(attempts.get() + 1);
                if attempts.get() == 1 {
                    Err("Connection refused".into())
                } else {
                    Ok(())
                }
            },
            || {
                checks.set(checks.get() + 1);
                checks.get() >= 3
            },
            Duration::from_millis(200),
            Duration::from_millis(1),
        );
        assert!(out.is_ok(), "内核重新就绪后重试成功");
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn timeout_reports_restarting_marker() {
        let out = retry_when_core_unready(
            || Err::<(), String>("Connection refused".into()),
            || false,
            Duration::from_millis(20),
            Duration::from_millis(1),
        );
        let error = out.unwrap_err();
        assert!(error.starts_with(CORE_RESTARTING_MARKER));
        assert!(error.contains("Connection refused"));
    }

    #[test]
    fn core_wait_returns_as_soon_as_exit_begins() {
        let started = std::time::Instant::now();
        let error = wait_core_running_loop(
            || CoreStatus::Starting,
            || Err("application is exiting".into()),
            Duration::from_secs(120),
            Duration::from_millis(10),
        )
        .unwrap_err();
        assert_eq!(error, "application is exiting");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "exit must not wait for the 120s core deadline"
        );
    }

    #[test]
    fn core_wait_still_returns_ok_when_already_running() {
        wait_core_running_loop(
            || CoreStatus::Running,
            || Ok(()),
            Duration::from_secs(120),
            Duration::from_millis(10),
        )
        .unwrap();
    }

    #[test]
    fn runtime_from_engine_forwards_unified_delay() {
        let engine = crossbow_core::EngineConfig {
            unified_delay: false,
            mixed_port: 8899,
            allow_lan: true,
            lan_auth_enabled: true,
            lan_auth_username: "crossbow".into(),
            lan_auth_password: "StrongPassword123456".into(),
            lan_allowed_ips: vec!["192.168.1.0/24".into()],
            ..crossbow_core::EngineConfig::default()
        };
        let rt = super::runtime_from_engine(&engine, 9090, "secret".into(), false);
        assert!(!rt.unified_delay);
        assert_eq!(rt.mixed_port, 8899);
        assert!(rt.allow_lan);
        assert_eq!(
            rt.lan_auth,
            Some(crossbow_core::runtime::LanAuth {
                username: "crossbow".into(),
                password: "StrongPassword123456".into(),
            })
        );
        assert_eq!(rt.lan_allowed_ips, vec!["192.168.1.0/24"]);
        assert_eq!(rt.controller_port, 9090);
        assert!(!rt.native_ipv6);
    }

    #[test]
    fn runtime_from_engine_computes_singbox_lan_port_when_auth_enabled() {
        let engine = crossbow_core::EngineConfig {
            engine: crossbow_core::Engine::SingBox,
            mixed_port: 7897,
            allow_lan: true,
            lan_auth_enabled: true,
            lan_auth_username: "crossbow".into(),
            lan_auth_password: "StrongPassword123456".into(),
            ..crossbow_core::EngineConfig::default()
        };
        let rt = super::runtime_from_engine(&engine, 9090, "secret".into(), true);
        assert_eq!(rt.effective_lan_port(), 7898);
        let rt_no_auth = super::runtime_from_engine(
            &crossbow_core::EngineConfig {
                lan_auth_enabled: false,
                ..engine
            },
            9090,
            "secret".into(),
            true,
        );
        assert!(rt_no_auth.lan_auth.is_none());
        assert_eq!(rt_no_auth.effective_lan_port(), 7897);
    }
    #[test]
    fn profile_switch_skips_blocking_outbound_rollback_but_triggers_warning_check() {
        let before = crossbow_core::StoreSchema {
            active_profile: Some("p1".into()),
            profiles: vec![
                crossbow_core::Profile {
                    id: "p1".into(),
                    name: "P1".into(),
                    kind: crossbow_core::ProfileKind::Local,
                    url: None,
                    content: "proxies: []".into(),
                    update_interval_min: 0,
                    override_ids: vec![],
                    last_updated: None,
                    traffic: None,
                    last_update: None,
                    trust_inbounds: false,
                },
                crossbow_core::Profile {
                    id: "p2".into(),
                    name: "P2".into(),
                    kind: crossbow_core::ProfileKind::Local,
                    url: None,
                    content: "proxies: []".into(),
                    update_interval_min: 0,
                    override_ids: vec![],
                    last_updated: None,
                    traffic: None,
                    last_update: None,
                    trust_inbounds: false,
                },
            ],
            ..crossbow_core::StoreSchema::default()
        };

        let mut switched = before.clone();
        switched.active_profile = Some("p2".into());
        assert!(!should_verify_outbound(true, &before, &switched));
        assert!(should_warn_switched_outbound(true, &before, &switched));
        assert!(!should_warn_switched_outbound(false, &before, &switched));

        // Same-profile DNS or content updates still keep #451 rollback verification.
        let mut dns_changed = before.clone();
        dns_changed.dns.mode = crossbow_core::dns_settings::DnsMode::Custom;
        assert!(should_verify_outbound(true, &before, &dns_changed));
        assert!(!should_warn_switched_outbound(true, &before, &dns_changed));

        let mut content_changed = before.clone();
        content_changed.profiles[0].content = "proxies: [{name: A}]".into();
        assert!(should_verify_outbound(true, &before, &content_changed));
        assert!(!should_warn_switched_outbound(
            true,
            &before,
            &content_changed
        ));
    }

    #[test]
    fn outbound_unreachable_details_include_chain_and_error() {
        let outcome = crate::engine::api::OutboundProbeOutcome {
            reachable: Some(false),
            target_group: Some("PROXY".into()),
            auto_group: Some("AUTO".into()),
            node: Some("JP-01".into()),
            last_error: Some("HTTP 504".into()),
        };
        let details = format_outbound_unreachable_details(&outcome);
        assert_eq!(details, "PROXY -> AUTO -> JP-01 (HTTP 504)");

        let direct_leaf = crate::engine::api::OutboundProbeOutcome {
            reachable: Some(false),
            target_group: Some("JP-01".into()),
            auto_group: None,
            node: Some("JP-01".into()),
            last_error: Some("HTTP 503".into()),
        };
        assert_eq!(
            format_outbound_unreachable_details(&direct_leaf),
            "JP-01 (HTTP 503)"
        );
    }

    #[test]
    fn restart_plan_discards_old_engines_controller_endpoint() {
        let handle = crate::engine::api::ControllerHandle {
            endpoint: crossbow_core::ControllerEndpoint::Unix {
                path: "/tmp/cb-old.sock".into(),
            },
            secret: "old".into(),
            generation: 7,
            expected_pid: None,
        };
        assert!(
            controller_for_plan(
                crate::engine::config_transition::Plan::Restart,
                Some(handle.clone()),
            )
            .is_none(),
            "a restart must let start_checked allocate a new controller endpoint"
        );
        assert_eq!(
            controller_for_plan(
                crate::engine::config_transition::Plan::HotReload,
                Some(handle.clone()),
            )
            .unwrap()
            .endpoint,
            handle.endpoint
        );
    }

    #[test]
    fn profile_switch_probe_guard_rejects_stale_generation_revision_session_or_profile() {
        let p2 = Some("p2".to_string());
        let p1 = Some("p1".to_string());
        assert!(profile_switch_probe_is_current(5, 5, true, 9, 9, &p2, &p2));
        assert!(!profile_switch_probe_is_current(5, 6, true, 9, 9, &p2, &p2));
        assert!(!profile_switch_probe_is_current(
            5, 5, false, 9, 9, &p2, &p2
        ));
        assert!(!profile_switch_probe_is_current(
            5, 5, true, 9, 10, &p2, &p2
        ));
        assert!(!profile_switch_probe_is_current(5, 5, true, 9, 9, &p2, &p1));
    }

    #[test]
    fn render_current_skips_stale_error_when_override_content_or_enabled_changed() {
        let make_override =
            |content: &str, enabled: bool, err: Option<&str>| crossbow_core::OverrideDef {
                id: "ov1".into(),
                name: "Test".into(),
                kind: crossbow_core::OverrideKind::Script,
                enabled,
                content: content.into(),
                last_error: err.map(str::to_string),
            };
        let before_schema = crossbow_core::StoreSchema {
            active_profile: Some("p1".into()),
            overrides: vec![make_override("old script", true, None)],
            ..crossbow_core::StoreSchema::default()
        };
        let before: Vec<OverrideRenderStamp> = before_schema
            .overrides
            .iter()
            .map(OverrideRenderStamp::capture)
            .collect();

        let mut after = before_schema.clone();
        after.set_override_error("ov1", Some("old syntax error".into()));

        // 并发修改内容后不得回写旧错误。
        let mut edited = before_schema.clone();
        edited.overrides[0].content = "fixed script".into();
        apply_render_override_errors(&mut edited, &Some("p1".into()), &before, &after);
        assert!(edited.overrides[0].last_error.is_none());

        // 并发禁用后不得回写旧错误。
        let mut disabled = before_schema.clone();
        disabled.overrides[0].enabled = false;
        apply_render_override_errors(&mut disabled, &Some("p1".into()), &before, &after);
        assert!(disabled.overrides[0].last_error.is_none());

        // 激活档案切换后不得回写。
        let mut switched = before_schema.clone();
        switched.active_profile = Some("p2".into());
        apply_render_override_errors(&mut switched, &Some("p1".into()), &before, &after);
        assert!(switched.overrides[0].last_error.is_none());

        // 仅未变化时正常写回。
        let mut unchanged = before_schema;
        apply_render_override_errors(&mut unchanged, &Some("p1".into()), &before, &after);
        assert_eq!(
            unchanged.overrides[0].last_error.as_deref(),
            Some("old syntax error")
        );
    }

    #[test]
    fn coalescing_probe_worker_bounds_concurrency_and_drops_stale_jobs() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        static WORKER: CoalescingProbeWorker<usize> = CoalescingProbeWorker::new();

        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let ran = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let (done_tx, done_rx) = mpsc::channel();

        let make_runner = |active: Arc<AtomicUsize>,
                           max_active: Arc<AtomicUsize>,
                           ran: Arc<Mutex<Vec<usize>>>,
                           entered_tx: mpsc::Sender<usize>,
                           release_rx: Arc<Mutex<mpsc::Receiver<()>>>,
                           done_tx: mpsc::Sender<usize>| {
            move |job: usize| {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(now, Ordering::SeqCst);
                ran.lock().unwrap().push(job);
                if job == 1 {
                    entered_tx.send(job).unwrap();
                    release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                } else {
                    let _ = done_tx.send(job);
                }
                active.fetch_sub(1, Ordering::SeqCst);
            }
        };

        WORKER.submit(
            1,
            make_runner(
                Arc::clone(&active),
                Arc::clone(&max_active),
                Arc::clone(&ran),
                entered_tx.clone(),
                Arc::clone(&release_rx),
                done_tx.clone(),
            ),
        );
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        for job in 2..=10 {
            WORKER.submit(
                job,
                make_runner(
                    Arc::clone(&active),
                    Arc::clone(&max_active),
                    Arc::clone(&ran),
                    entered_tx.clone(),
                    Arc::clone(&release_rx),
                    done_tx.clone(),
                ),
            );
        }

        release_tx.send(()).unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 10);

        let wait_start = std::time::Instant::now();
        while WORKER.state.lock().unwrap().running {
            assert!(wait_start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        assert_eq!(*ran.lock().unwrap(), vec![1, 10]);

        // Panic recovery resets running flag so subsequent jobs still execute.
        static PANIC_WORKER: CoalescingProbeWorker<usize> = CoalescingProbeWorker::new();
        let (panic_done_tx, panic_done_rx) = mpsc::channel();
        PANIC_WORKER.submit(1, move |_| {
            let _ = panic_done_tx.send(1);
            panic!("simulated probe panic");
        });
        assert_eq!(
            panic_done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            1
        );
        let wait_start = std::time::Instant::now();
        while PANIC_WORKER.state.lock().unwrap().running {
            assert!(wait_start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
        let (recover_tx, recover_rx) = mpsc::channel();
        PANIC_WORKER.submit(2, move |job| {
            recover_tx.send(job).unwrap();
        });
        assert_eq!(recover_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 2);
    }
}
