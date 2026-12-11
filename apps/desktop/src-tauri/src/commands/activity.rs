// 自动生成自 lib.rs 的 command 分域提取（#423）。use crate::* 引入根模块项。
use crate::*;
use tauri::State;

#[tauri::command]
pub(crate) async fn set_activity_reporting(app: AppHandle, enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_activity_reporting_blocking(&app.state::<AppState>(), enabled)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn set_activity_reporting_blocking(state: &AppState, enabled: bool) -> Result<(), String> {
    state
        .activity_reporting
        .set_enabled(enabled)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(crate) fn get_activity_reporting(state: State<AppState>) -> bool {
    state.activity_reporting.enabled()
}
