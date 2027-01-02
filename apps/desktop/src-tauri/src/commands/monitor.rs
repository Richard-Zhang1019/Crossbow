// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use tauri::{AppHandle, Emitter, Manager, State};

#[tauri::command]
pub(crate) fn traffic_history(state: State<AppState>) -> Vec<TrafficHistoryEntry> {
    state
        .traffic_history_snapshot()
        .into_iter()
        .map(|sample| TrafficHistoryEntry {
            up: sample.up,
            down: sample.down,
        })
        .collect()
}

/// #567：本地流量统计 TopN 查询（days 含今天，1=今日 / 7 / 30）。
#[tauri::command]
pub(crate) fn traffic_stats(
    state: State<AppState>,
    days: Option<u32>,
) -> traffic_stats::TrafficStatsReport {
    state.traffic_stats_topn(days.unwrap_or(7).clamp(1, 90))
}

/// #600：统计控制状态（暂停/恢复入口）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatsControl {
    pub paused: bool,
    pub warning: Option<String>,
}

#[tauri::command]
pub(crate) fn traffic_stats_control(state: State<AppState>) -> StatsControl {
    StatsControl {
        paused: state.traffic_stats_paused(),
        warning: state.traffic_stats_warning(),
    }
}

#[tauri::command]
pub(crate) async fn traffic_stats_set_paused(app: AppHandle, paused: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        traffic_stats_set_paused_blocking(&app.state::<AppState>(), paused)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn traffic_stats_set_paused_blocking(state: &AppState, paused: bool) -> Result<(), String> {
    state.traffic_stats_set_paused(paused)
}

/// #600：清除本地统计（内存与文件同步清空）。
#[tauri::command]
pub(crate) async fn traffic_stats_clear(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        traffic_stats_clear_blocking(&app.state::<AppState>())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn traffic_stats_clear_blocking(state: &AppState) -> Result<(), String> {
    state.traffic_stats_clear()
}

#[tauri::command]
pub(crate) async fn open_logs_dir(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open_logs_dir_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())?
}

fn open_logs_dir_blocking(state: &AppState) -> Result<(), String> {
    let dir = crate::diagnostics::log_files::logs_dir(&state.data_dir);
    let _ = crossbow_core::secure_write::ensure_private_dir(&dir);
    #[cfg(target_os = "macos")]
    {
        crate::process::command("open")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(windows)]
    {
        crate::process::command("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        crate::process::command("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    {
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        Err(crate::tr_msg(
            "当前平台不支持打开日志目录",
            "Opening the logs directory is not supported on this platform",
        )
        .to_string())
    }
}

#[tauri::command]
pub(crate) async fn set_logs_retention(app: AppHandle, days: u32) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_logs_retention_blocking(&app.state::<AppState>(), days)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_logs_retention_blocking(state: &AppState, days: u32) -> Result<(), String> {
    if ![1, 3, 5, 7, 15, 30].contains(&days) {
        return Err(format!("invalid retention days: {days}"));
    }
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.transaction(|data| {
            data.logs.retention_days = days;
            Ok(())
        })?;
    }
    // 立即按新保留期清理一次
    let dir = crate::diagnostics::log_files::logs_dir(&state.data_dir);
    crate::diagnostics::log_files::sweep(&dir, days);
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_logs_save(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_logs_save_blocking(&app, &app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_logs_save_blocking(app: &AppHandle, state: &AppState, enabled: bool) -> Result<(), String> {
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.transaction(|data| {
            data.logs.save_enabled = enabled;
            Ok(())
        })?;
    }
    update_logs_persistence(app);
    Ok(())
}

/// 日志保存设置（#29）。
#[tauri::command]
pub(crate) async fn logs_settings(
    app: AppHandle,
) -> Result<crossbow_core::model::LogSettings, String> {
    tauri::async_runtime::spawn_blocking(move || logs_settings_blocking(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())
}

fn logs_settings_blocking(state: &AppState) -> crossbow_core::model::LogSettings {
    state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .logs
        .clone()
}
/// 前端黑匣子：全局错误/心跳落盘，用于定位 webview 白屏类问题。
#[tauri::command]
pub(crate) async fn diag_log(app: AppHandle, line: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || diag_log_blocking(&app.state::<AppState>(), line))
        .await
        .map_err(|e| e.to_string())
}

const MAX_DIAG_LOG_LINE_BYTES: usize = 16 * 1024;

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// 串行化 webview.log 的「查大小 → 裁剪 → 追加」：并发上报若在裁剪后
/// 仍持有旧句柄追加，会绕开新文件把旧内容带回来。
static DIAG_LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn diag_log_blocking(state: &AppState, line: String) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = truncate_utf8(&line, MAX_DIAG_LOG_LINE_BYTES);
    let entry = format!("{ts} {line}\n");
    let _serial = DIAG_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = crate::platform::fs_perms::append_private_log_capped(
        &state.data_dir.join("webview.log"),
        entry.as_bytes(),
        512 * 1024,
    );
}

#[tauri::command]
pub(crate) async fn close_connection(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        close_connection_blocking(&app.state::<AppState>(), id)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn close_connection_blocking(state: &AppState, id: String) -> Result<(), String> {
    controller_client(state)?.close_connection(&id)?;
    state.ws.prune_connection(&id);
    Ok(())
}

#[tauri::command]
pub(crate) async fn current_outbound(
    app: AppHandle,
) -> Result<crate::engine::api::OutboundInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        current_outbound_blocking(&app.state::<AppState>())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn current_outbound_blocking(state: &AppState) -> Result<crate::engine::api::OutboundInfo, String> {
    let fallback = state
        .core()
        .current_config()
        .and_then(|c| extract_final_outbound(&c));
    let c = controller_client(state)?;
    c.current_outbound(fallback.as_deref())
}

#[tauri::command]
pub(crate) async fn run_diagnosis(
    app: AppHandle,
    run_id: String,
) -> Result<crate::diagnostics::diagnose::DiagnosticReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::diagnostics::diagnose::run(&state, &run_id, |progress| {
            let _ = app.emit("diagnosis://progress", progress);
        })
    })
    .await
    .map_err(|e| e.to_string())
}
/// #603：用户主动触发的一次 DNS 解析对比（系统解析 vs 内核真实业务解析）。
/// 只读：不改配置、不切换内核、不写磁盘。
#[tauri::command]
pub(crate) async fn diagnose_dns(
    app: AppHandle,
    domain: String,
    record_type: String,
) -> Result<crate::diagnostics::dns_probe::DnsProbeResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::diagnostics::dns_probe::run(&state, &domain, &record_type)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn open_diagnosis_guide(url: String) -> Result<(), String> {
    let url = url::Url::parse(&url).map_err(|_| "Invalid troubleshooting URL")?;
    if url.origin().ascii_serialization() != "https://crossbow-client.netlify.app"
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.path(), "/guide" | "/zh/guide")
        || url.query().is_some()
        || !matches!(
            url.fragment(),
            Some(
                "quick-start"
                    | "engines"
                    | "ports"
                    | "proxy-vs-tun"
                    | "windows"
                    | "troubleshooting"
            )
        )
    {
        return Err("Invalid troubleshooting URL".into());
    }
    open_in_system_browser(url.as_str(), "Could not open troubleshooting guide").await
}

/// #544：系统默认浏览器打开 URL（open/rundll32/xdg-open），供带白名单
/// 校验的命令共用；阻塞在 blocking 线程，不占 async 运行时。
pub(crate) async fn open_in_system_browser(url: &str, failure_prefix: &str) -> Result<(), String> {
    let url = url.to_string();
    let prefix = failure_prefix.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "macos")]
        let mut command = crate::process::command("/usr/bin/open");
        #[cfg(windows)]
        let mut command = {
            let mut command = crate::process::command("rundll32.exe");
            command.arg("url.dll,FileProtocolHandler");
            command
        };
        #[cfg(not(any(target_os = "macos", windows)))]
        let mut command = crate::process::command("xdg-open");
        let status = command
            .arg(url.as_str())
            .status()
            .map_err(|error| error.to_string())?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| format!("{prefix}: {status}"))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) fn unsubscribe_logs(state: State<AppState>, subscriber: String) -> Result<(), String> {
    state.ws.end_log_view(&subscriber);
    Ok(())
}
#[tauri::command]
pub(crate) fn clear_logs(state: State<AppState>) -> crate::diagnostics::log_cache::Snapshot {
    state.ws.clear_logs()
}
#[tauri::command]
pub(crate) fn subscribe_logs(
    app: AppHandle,
    state: State<AppState>,
    subscriber: String,
) -> Result<crate::diagnostics::log_cache::Snapshot, String> {
    state.ws.begin_log_view(subscriber);
    if let Some(handle) = state.core().controller() {
        let h = app.clone();
        state
            .ws
            .subscribe_logs(&handle, move |ev, payload: serde_json::Value| {
                let _ = h.emit(ev, payload);
            })?;
    }
    Ok(state.ws.logs_snapshot())
}
#[tauri::command]
pub(crate) fn unsubscribe_connections(
    state: State<AppState>,
    subscriber: String,
) -> Result<(), String> {
    state.ws.release("connections", &subscriber);
    Ok(())
}
#[tauri::command]
pub(crate) fn query_connections(
    state: State<AppState>,
    query: crate::engine::bridge::ConnQuery,
    paused: Option<bool>,
) -> Option<crate::engine::bridge::ConnPayload> {
    state.ws.query_connections(query, paused.unwrap_or(false))
}
#[tauri::command]
pub(crate) fn subscribe_connections(
    app: AppHandle,
    state: State<AppState>,
    subscriber: String,
    include_processes: Option<bool>,
) -> Result<(), String> {
    state
        .ws
        .want_connections(&subscriber, include_processes.unwrap_or(false));
    let handle = require_controller(&state)?;
    let h = app.clone();
    state
        .ws
        .subscribe_connections(&handle, move |ev, payload: serde_json::Value| {
            let _ = h.emit(ev, payload);
        })
}
#[tauri::command]
pub(crate) fn unsubscribe_traffic(
    state: State<AppState>,
    subscriber: String,
) -> Result<(), String> {
    state.ws.release("traffic", &subscriber);
    Ok(())
}
#[tauri::command]
pub(crate) fn subscribe_traffic(
    app: AppHandle,
    state: State<AppState>,
    subscriber: String,
) -> Result<(), String> {
    state.ws.want_channel("traffic", &subscriber);
    let handle = require_controller(&state)?;
    let h = app.clone();
    state.ws.subscribe_traffic(&handle, move |ev, payload| {
        let _ = h.emit(ev, payload);
    })
}

#[cfg(test)]
mod diag_log_tests {
    use super::*;

    #[test]
    fn truncate_utf8_respects_char_boundaries_and_cap() {
        assert_eq!(truncate_utf8("abc", 10), "abc");
        let text = "中文".repeat(5000);
        let clipped = truncate_utf8(&text, MAX_DIAG_LOG_LINE_BYTES);
        assert!(clipped.len() <= MAX_DIAG_LOG_LINE_BYTES);
        assert!(clipped.is_char_boundary(clipped.len()));
    }
}
