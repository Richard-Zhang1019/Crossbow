//! 通知相关的 Tauri IPC 命令与跳转/修复动作处理。

#[cfg(any(target_os = "macos", windows))]
use super::{publish, result, Kind};
use super::{resolve, result_with_action, Action, Notice, Notifications, Snapshot, OVERLAY};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

#[tauri::command]
pub fn notification_publish(service: State<Notifications>, mut notice: Notice) -> String {
    // Only the backend may offer a retry that changes the system proxy.
    notice
        .actions
        .retain(|action| !matches!(action, Action::RetrySystemProxy));
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(notice)
}
#[tauri::command]
pub fn notification_snapshot(window: WebviewWindow, service: State<Notifications>) -> Snapshot {
    let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
    queue.ready.insert(window.label().into());
    queue.snapshot()
}
#[tauri::command]
pub fn notification_dismiss(service: State<Notifications>, id: String) {
    let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = queue.entries.iter_mut().find(|n| n.id == id) {
        entry.dismissed = true;
    }
    queue.revision += 1;
}
#[tauri::command]
pub fn notification_mark_read(service: State<Notifications>, id: Option<String>) {
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mark_read(id.as_deref());
}
#[tauri::command]
pub fn notification_resolve(service: State<Notifications>, source: String, code: Option<String>) {
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .resolve_matching(&source, code.as_deref());
}
#[tauri::command]
pub fn notification_clear_completed(window: WebviewWindow, service: State<Notifications>) -> usize {
    if window.label() != "main" {
        return 0;
    }
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_completed()
}
#[tauri::command]
pub fn notification_restore_completed(
    window: WebviewWindow,
    service: State<Notifications>,
) -> usize {
    if window.label() != "main" {
        return 0;
    }
    service
        .queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .restore_completed()
}
#[tauri::command]
pub fn notification_pause(
    window: WebviewWindow,
    service: State<Notifications>,
    id: String,
    paused: bool,
) {
    let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
    if queue.target != window.label() {
        return;
    }
    if let Some(entry) = queue.entries.iter_mut().find(|n| n.id == id) {
        entry.paused = paused;
    }
}
pub(super) fn navigation_target(page: &str, source: &str) -> String {
    let mut target = serde_json::json!({"page":page});
    if page == "home" {
        if source.contains("tun") {
            target["control"] = "cb-setup-tun".into();
        } else {
            target["control"] = "cb-first-connection".into();
        }
    } else if page == "profiles" {
        if source.starts_with("snapshot") {
            target["control"] = "cb-config-recovery".into();
        }
        for prefix in [
            "profile-auto-update-",
            "profile-update-",
            "profile-activate-",
            "profile-rename-",
            "profile-interval-",
        ] {
            if let Some(id) = source.strip_prefix(prefix) {
                if !id.is_empty() {
                    target["profileId"] = id.into();
                    target["control"] = "cb-profile-detail".into();
                }
                break;
            }
        }
    } else if page == "settings" {
        if matches!(source, "core-download" | "system-proxy" | "tray-proxy") {
            target["settingSection"] = "network".into();
            target["control"] = "cb-core-download".into();
        } else {
            target["settingSection"] = if source.contains("port")
                || source.contains("tun")
                || source.contains("engine")
                || source.contains("dns")
                || source.contains("bypass")
            {
                "network"
            } else if source.contains("theme") || source.contains("lang") {
                "appearance"
            } else {
                "app"
            }
            .into();
            if source.contains("port") {
                target["control"] = "mixed-port".into();
            } else if source.contains("bypass") {
                target["control"] = "cb-proxy-bypass".into();
            } else if source.contains("update") || source.contains("download") {
                target["control"] = "cb-update-status".into();
            }
        }
    } else if page == "diagnostics" {
        target["checkId"] = "first-problem".into();
    } else if page == "logs" {
        target["control"] = "cb-log-search".into();
    }
    target.to_string()
}

/// #561：Action → 通知点击后的导航页。两个 Retry 动作在
/// notification_action 入口已单独处理（下载重试走后台任务、系统代理
/// 恢复走 restore 流程），此处返回 None 由调用方忽略——不用
/// unreachable!()，防止以后调整早退流程时意外 panic。当前两个分支
/// 被早退保护；原 match 已有穷尽检查，新函数同样不设 `_ =>` 通配。
pub(super) fn navigation_page(action: &Action) -> Option<&'static str> {
    match action {
        Action::Settings => Some("settings"),
        Action::Diagnostics => Some("diagnostics"),
        Action::Logs => Some("logs"),
        Action::Profiles => Some("profiles"),
        Action::Nodes => Some("proxies"),
        Action::ContinueSetup => Some("home"),
        Action::RetryDownload | Action::RetrySystemProxy => None,
    }
}

pub(super) fn proxy_restore_after_tun(source: &str) -> Result<bool, String> {
    match source {
        "tun-switch" | "tray-tun" | "tun-health" => Ok(true),
        "sysproxy-core-recovery" => Ok(false),
        _ => Err(crate::tr_msg(
            "该通知不支持重试系统代理恢复",
            "This notification does not support retrying system proxy recovery",
        )
        .into()),
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn tun_restore_pending_notice(source: &str) -> Notice {
    let mut notice = Notice::new(Kind::Error, "sysproxy.restorePending", source);
    notice.actions = vec![Action::RetrySystemProxy, Action::Diagnostics];
    notice
}

#[tauri::command]
pub async fn notification_action(
    app: AppHandle,
    service: State<'_, Notifications>,
    action: Action,
    id: Option<String>,
) -> Result<(), String> {
    if matches!(&action, Action::RetrySystemProxy) {
        return tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<crate::AppState>();
            let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
            state.exit.ensure_open()?;
            let source = {
                let service = app.state::<Notifications>();
                let queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
                let notice = id
                    .as_ref()
                    .and_then(|id| queue.entries.iter().find(|notice| &notice.id == id))
                    .filter(|notice| notice.is_pending())
                    .ok_or_else(|| {
                        crate::tr_msg(
                            "系统代理恢复通知已失效",
                            "System proxy recovery notification is no longer active",
                        )
                    })?;
                if !notice
                    .actions
                    .iter()
                    .any(|action| matches!(action, Action::RetrySystemProxy))
                {
                    return Err(crate::tr_msg(
                        "该通知不支持重试系统代理恢复",
                        "This notification does not support retrying system proxy recovery",
                    )
                    .into());
                }
                notice.source.clone()
            };
            let after_tun = proxy_restore_after_tun(&source)?;
            if state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data()
                .engine
                .tun_enable
            {
                return Err(crate::tr_msg(
                    "TUN 正在使用，请先关闭 TUN 再恢复系统代理",
                    "TUN is active; turn off TUN before restoring system proxy",
                )
                .into());
            }
            let core_running = match state.core().status() {
                crate::CoreStatus::Running => true,
                crate::CoreStatus::Stopped | crate::CoreStatus::Crashed(_) => false,
                crate::CoreStatus::Starting => {
                    return Err(crate::tr_msg(
                        "内核正在启动，请稍后重试",
                        "Core is starting; try again shortly",
                    )
                    .into())
                }
            };
            if core_running && !after_tun {
                // The old listener is no longer down. Retire the obsolete action quietly.
                resolve(&app, &source);
                return Ok(());
            }
            let result = state.sysproxy.retry_restore(core_running, after_tun);
            let _ = app.emit("sysproxy://status", state.sysproxy.status());
            crate::refresh_tray(&app);
            match &result {
                Ok(()) => resolve(&app, &source),
                Err(error) => result_with_action(
                    &app,
                    &source,
                    "sysproxy.restoreFailed",
                    Err(error.clone()),
                    Action::RetrySystemProxy,
                ),
            }
            result
        })
        .await
        .map_err(|error| error.to_string())?;
    }
    if matches!(action, Action::RetryDownload) {
        std::thread::spawn(move || {
            let _ = crate::update_check::download_and_prepare(&app);
        });
        return Ok(());
    }
    let Some(page) = navigation_page(&action) else {
        // RetryDownload/RetrySystemProxy 在入口已处理；走到这里说明早退
        // 分支被后续改动遗漏——留痕忽略，不 panic（#561）。
        eprintln!("notification action {action:?} requires no navigation; ignored");
        return Ok(());
    };
    {
        let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
        let source = id
            .as_ref()
            .and_then(|id| queue.entries.iter().find(|n| &n.id == id))
            .map(|n| n.source.clone())
            .unwrap_or_default();
        queue.navigate_to = Some(navigation_target(page, &source));
        queue.revision += 1;
    }
    crate::show_main_window(&app);
    Ok(())
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn tun_result(
    app: &AppHandle,
    state: &crate::AppState,
    source: &str,
    code: &str,
    outcome: Result<(), String>,
) {
    let tun_enabled = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let core_down = matches!(
        state.core().status(),
        crate::CoreStatus::Stopped | crate::CoreStatus::Crashed(_)
    );
    // Settings and tray operations share the same pending-restore result.
    // Retain the original source so retry routing and resolution match the operation.
    if outcome.is_ok() && !tun_enabled && state.sysproxy.has_pending_tun_restore() {
        publish(app, tun_restore_pending_notice(source));
        return;
    }
    if outcome.is_err()
        && !tun_enabled
        && (state.sysproxy.has_pending_tun_restore()
            || (core_down && state.sysproxy.has_pending_proxy_restore()))
    {
        result_with_action(app, source, code, outcome, Action::RetrySystemProxy);
    } else {
        result(app, source, code, outcome);
    }
}
#[tauri::command]
pub fn notification_ack_navigation(window: WebviewWindow, service: State<Notifications>) {
    if window.label() == "main" {
        let mut queue = service.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.navigate_to = None;
        queue.revision += 1;
    }
}

#[tauri::command]
pub fn notification_resize(window: WebviewWindow, height: f64) {
    if window.label() != OVERLAY || !height.is_finite() {
        return;
    }
    if let Ok(size) = window.inner_size() {
        let scale = window.scale_factor().unwrap_or(1.0);
        let max = window
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| m.work_area().size.height as f64 / m.scale_factor() - 32.0)
            .unwrap_or(640.0);
        let _ = window.set_size(tauri::LogicalSize::new(
            size.width as f64 / scale,
            height.clamp(60.0, max.max(60.0)),
        ));
    }
}
