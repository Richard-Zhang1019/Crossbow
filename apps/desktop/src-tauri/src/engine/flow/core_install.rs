// 内核二进制定位、安装、版本检查与代理组辅助（拆分自 engine/flow.rs）。
use crate::*;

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
