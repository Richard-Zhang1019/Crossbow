//! Crossbow 桌面壳层（macOS + Windows，Tauri 2）。
//!
//! M0-S4 职责：在 S3（系统代理/托盘/关窗驻留）之上加入 WS 数据桥
//! （traffic/connections/logs 节流聚合）、设置（端口/局域网/主题/自启/
//! 内核版本）、深链接导入与单实例。

// Windows/Linux builds intentionally omit macOS-only helpers; keep dead_code
// meaningful on the primary macOS target while allowing platform stubs elsewhere.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::path::PathBuf;

pub(crate) use crossbow_core::i18n::tr as tr_msg;
use crossbow_core::subscription::{now_secs, validate_profile_content};
pub(crate) use crossbow_core::trf;
use crossbow_core::{
    dns_settings::DnsSettings, Profile, ProfileKind, RuntimeConfig, Store, UiSettings,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as _};

// 子模块（commands/* 等）经 `use crate::*` 依赖这些名字——pub(crate) 重导出
// 保持旧路径可用（#423 拆分）。
pub(crate) use crate::engine::download::{
    resolve_core_binary, resolve_core_for, CoreBinaryInfo, InstallProgress,
};
pub(crate) use crate::engine::manager::{CoreManager, CoreStatus};
pub(crate) use crate::network::sysproxy::{SysProxyManager, SysProxyStatus};
pub(crate) use commands::helpers::*;
pub(crate) use engine::flow::*;
pub(crate) use lifecycle::exit_flow::*;
pub(crate) use tray::wiring::*;

mod app_state;
mod commands;
pub(crate) use app_state::*;
use commands::activity::*;
use commands::core::*;
use commands::feedback::*;
use commands::monitor::*;
use commands::overrides::*;
use commands::profiles::*;
use commands::proxies::*;
use commands::settings::*;
use commands::takeover::*;
use commands::update::*;
pub(crate) mod activity_reporting;
pub(crate) mod diagnostics;
pub(crate) mod engine;
pub(crate) mod lifecycle;
pub(crate) mod network;
pub(crate) mod notifications;
pub(crate) mod platform;
pub(crate) mod tray;

// 跨域单件：进程管理、调度、服务端 IPC、应用更新、维护命令。
mod deep_link;
pub(crate) mod hash;
pub(crate) mod process;
pub(crate) mod scheduler;
#[cfg(windows)]
pub(crate) mod service_client;
mod setup;
mod startup;
pub(crate) mod traffic_stats;
pub(crate) mod update_check;
pub(crate) mod workflow;
pub(crate) use deep_link::*;
pub(crate) use startup::*;

/// 首页速率图预填（#181）：返回最近 120 秒采样（旧 → 新）
#[derive(serde::Serialize)]
struct TrafficHistoryEntry {
    up: u64,
    down: u64,
}

/// 内核必须处于 Running 才允许接管系统代理；启用后复查内核是否仍存活，
/// 掉线时回滚系统代理，避免代理指向已停止的本地端口（#793 启动自动启用
/// 与手动总开关共用）。
pub(crate) fn enable_sysproxy_checked(
    state: &AppState,
    port: u16,
    tun_enabled: bool,
) -> Result<(), String> {
    if state.core().status() != CoreStatus::Running {
        return Err(tr_msg(
            "内核未运行，无法开启系统代理",
            "Core is not running; cannot enable system proxy",
        )
        .into());
    }
    if tun_enabled {
        state.sysproxy.enable_during_tun(port)?;
    } else {
        state.sysproxy.enable(port)?;
    }
    // 原生授权期间内核可能已退出；完成后复查，避免代理指向失效端口。
    if state.core().status() != CoreStatus::Running {
        let recovery = if tun_enabled {
            state.sysproxy.disable_during_tun()
        } else {
            state.sysproxy.disable()
        };
        return match recovery {
            Ok(()) => Err(tr_msg(
                "管理员授权期间内核已停止，系统代理已恢复",
                "Core stopped during administrator authorization; system proxy restored",
            )
            .into()),
            Err(error) => Err(trf!(
                "管理员授权期间内核已停止；代理恢复失败：{error}",
                "Core stopped during administrator authorization; failed to restore system proxy: {error}"
            )),
        };
    }
    Ok(())
}

/// 并发切换的收敛判定：目标状态在进入 core_op 前算好，但拿到锁后必须
/// 以实时状态为准。两个「开启」并发时都算出 true，先到者执行，后到者
/// 看到已经开启就应当 no-op，而不是把它反向关掉。
fn sysproxy_transition(current: bool, wanted: bool) -> Option<bool> {
    (current != wanted).then_some(wanted)
}

/// 总开关：开启 = 确保内核运行 + 设置系统代理；关闭 = 还原系统代理（内核保持）。
pub(crate) fn toggle_sysproxy_state(state: &AppState) -> Result<(), String> {
    state.exit.ensure_open()?;
    // Reject before starting a core or changing any persistent state.
    if !platform::capabilities().system_proxy {
        return Err(tr_msg(
            "当前平台仅支持显式 HTTP/SOCKS 代理，尚未支持系统代理接管",
            "Only explicit HTTP/SOCKS proxy is supported on this platform; system proxy takeover is unavailable",
        )
        .into());
    }
    // 目标状态必须在取 core_op 之前确定：等锁期间另一次切换可能已经完成。
    let want_enable = !state.sysproxy.status().enabled;
    if want_enable && state.core().status() != CoreStatus::Running {
        start_core(state)?;
        wait_core_running(state)?;
    }
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let current = state.sysproxy.status().enabled;
    let Some(enable) = sysproxy_transition(current, want_enable) else {
        return Ok(());
    };
    let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
    let port = store.data().engine.mixed_port;
    let tun_enabled = store.data().engine.tun_enable;
    drop(store);
    if !enable {
        if tun_enabled {
            state.sysproxy.disable_during_tun()
        } else {
            state.sysproxy.disable()
        }
    } else {
        enable_sysproxy_checked(state, port, tun_enabled)
    }
}

fn publish_proxy_toggle_result(app: &AppHandle, source: &str, result: Result<(), String>) {
    if result.is_ok()
        && app
            .try_state::<AppState>()
            .is_some_and(|state| state.sysproxy.status().enabled)
    {
        notifications::resolve(app, "sysproxy-auto-enable");
    }
    if let Err(error) = &result {
        if ["mihomo", "sing-box"]
            .iter()
            .any(|engine| *error == missing_core_error(engine))
        {
            let mut notice =
                notifications::Notice::new(notifications::Kind::Error, "core.missing", source);
            notice.details = error.clone();
            notice.actions = vec![notifications::Action::Settings];
            notifications::publish(app, notice);
            return;
        }
    }
    notifications::result(app, source, "tray.proxy", result);
}

// ---------- 托盘 ----------

/// 托盘文案的双语标签（语言跟随设置页）。
fn tr(lang: &str, zh: &str, en: &str) -> String {
    if lang == "en" {
        en.to_string()
    } else {
        zh.to_string()
    }
}

/// #518：被收养的交接内核意外死亡时，后台受控重建内核。收养态只存在于
/// 「上一实例退出但内核继续服务」的交接场景，死亡意味着服务中断，与用户
/// 手动停止不同，按运行态自愈。系统代理设置不会被后台守护改写（守护在
/// 后台线程同样被 require_interactive 拒绝），指向 7898 的配置保持不变，
/// 新内核监听同一混合端口后代理自动恢复，无需重新写入。注入为回调而非
/// 走 core_status_callback，绕开其 config-transition 早退（交接场景不受
/// 配置事务影响），也避免在状态回调栈内重入 core_op。TUN 交接态的死亡
/// 重建涉及提权（osascript），按授权模型不在后台自动执行，仍走通知与
/// 用户手动恢复。
fn restart_adopted_core_death(handle: AppHandle) -> impl Fn() + Send + 'static {
    move || {
        eprintln!("[518] adopted core death callback fired");
        let tun_enabled = handle
            .state::<AppState>()
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .data()
            .engine
            .tun_enable;
        eprintln!("[518] tun_enabled={tun_enabled}");
        if tun_enabled {
            return;
        }
        let handle = handle.clone();
        crate::lifecycle::authorization::spawn_background(move || {
            // 等 Crashed 状态通知与其守护在后台线程走完（守护同样无法改写
            // 系统代理），再占用 core_op 重建内核。
            std::thread::sleep(std::time::Duration::from_millis(300));
            let state = handle.state::<AppState>();
            let _core = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
            if state.exit.ensure_open().is_err()
                || state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .data()
                    .engine
                    .tun_enable
            {
                return;
            }
            let result = match state.core().status() {
                CoreStatus::Running => Ok(()),
                CoreStatus::Starting => crate::engine::flow::wait_core_running(&state),
                _ => crate::engine::flow::start_core_locked(&state)
                    .and_then(|()| crate::engine::flow::wait_core_running(&state)),
            };
            match result {
                Ok(()) => eprintln!("[518] core rebuilt"),
                Err(error) => eprintln!("[518] core rebuild failed: {error}"),
            }
            let _ = handle.emit("sysproxy://status", state.sysproxy.status());
        });
    }
}

/// 同步托盘速率显示与内核状态：Running 订阅 /traffic 更新标题；
/// 其他状态退订并清空标题。收养（adopt）路径在托盘创建后也要调一次。
/// 内核状态回调：UI 事件、托盘速率联动、崩溃时系统代理一致性守护。
/// 换核/重装创建新 CoreManager 后必须重新挂载（ensure_engine_binary / core_install）。
pub fn run() {
    // #592 脚本覆写的工作进程模式：本二进制以 --script-worker 参数重入
    // 自身，stdin 收 payload、stdout 出结果（见
    // crossbow_core::script_override），不进入正常应用启动。
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            crossbow_core::script_override::WORKER_ARG,
        ))
    {
        crossbow_core::script_override::script_worker_entry();
    }
    // #601 轻量退出后的内核守护模式：LaunchAgent 以 --kernel-guard 重入
    // 自身（macOS），周期探活并在内核死亡时仅恢复系统代理。
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(lifecycle::kernel_guard::GUARD_ARG))
    {
        lifecycle::kernel_guard::guard_main();
    }
    // The tray helper only hosts AppKit. Startup diagnostics and proxy
    // recovery belong to the desktop process that owns the app state.
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(crate::tray::helper::ARG))
    {
        if let Err(error) = crate::tray::helper::run() {
            eprintln!("macOS tray helper: {error}");
            std::process::exit(1);
        }
        return;
    }
    install_panic_hook();
    clear_stale_system_proxy_early();
    #[cfg(target_os = "windows")]
    deelevate_if_needed();
    tauri::Builder::default()
        // 单实例必须最先注册：二次启动的 argv 里可能带 crossbow:// 深链接。
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(url) = argv
                .iter()
                .skip(1)
                .find(|arg| url::Url::parse(arg).is_ok_and(|url| url.scheme() == "crossbow"))
            {
                handle_crossbow_url(app, url);
            } else {
                show_main_window(app);
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_ARG]),
        ))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(setup::setup_app)
        .on_window_event(setup::handle_window_event)
        .invoke_handler(tauri::generate_handler![
            platform_capabilities,
            commands::rule_sets::rule_sets_get,
            commands::rule_sets::rule_set_save,
            commands::rule_sets::rule_set_update,
            commands::rule_sets::rule_set_change,
            commands::rules::user_rules_get,
            commands::rules::user_rules_set,
            commands::custom_groups::custom_groups_get,
            commands::custom_groups::preview_custom_group,
            commands::custom_groups::custom_groups_set,
            commands::rules::process_rules_get,
            commands::rules::process_rule_set,
            commands::rules::process_rule_remove,
            notifications::notification_publish,
            notifications::notification_snapshot,
            notifications::notification_dismiss,
            notifications::notification_pause,
            notifications::notification_mark_read,
            notifications::notification_resolve,
            notifications::notification_clear_completed,
            notifications::notification_restore_completed,
            notifications::notification_action,
            notifications::notification_ack_navigation,
            notifications::notification_resize,
            list_profiles,
            active_profile_id,
            import_profile_url,
            import_profile_content,
            inspect_profile_import,
            pick_profile_files,
            import_profile_token,
            update_profile,
            set_profile_interval,
            set_profile_trust_inbounds,
            rename_profile,
            open_feedback_page,
            create_override,
            update_override,
            remove_override,
            toggle_override_binding,
            validate_overrides,
            apply_overrides,
            set_override_enabled,
            list_overrides,
            set_active_profile,
            remove_profile,
            core_start,
            core_restart,
            core_stop,
            core_status,
            sysproxy_status,
            sysproxy_fault_evidence,
            sysproxy_toggle,
            set_proxy_bypass,
            diagnosis_enable_sysproxy,
            diagnosis_disable_sysproxy,
            diagnose_dns,
            core_mode,
            set_core_mode,
            subscribe_traffic,
            unsubscribe_traffic,
            traffic_history,
            traffic_stats,
            commands::monitor::traffic_stats_control,
            commands::monitor::traffic_stats_set_paused,
            commands::monitor::traffic_stats_clear,
            get_dns_settings,
            set_dns_settings,
            subscribe_connections,
            unsubscribe_connections,
            query_connections,
            subscribe_logs,
            clear_logs,
            unsubscribe_logs,
            get_ui_settings,
            get_engine_config,
            lan_addresses,
            set_theme,
            logs_settings,
            set_logs_save,
            set_logs_retention,
            open_logs_dir,
            update_state_get,
            coexist_detect,
            update_check_now,
            update_start_download,
            update_install,
            set_update_auto_check,
            update_settings_get,
            set_update_auto_download,
            set_lang,
            set_lightweight_close,
            set_auto_start_core,
            set_auto_enable_sysproxy,
            set_silent_start,
            set_deep_link_import_confirm,
            get_activity_reporting,
            set_activity_reporting,
            set_mixed_port,
            set_allow_lan,
            set_lan_security,
            autostart_status,
            autostart_set,
            core_binary_info_for,
            core_install,
            set_engine,
            engine_preflight,
            set_tun,
            revoke_tun_authorization,
            tun_status,
            set_linux_wireguard_coexist,
            diag_log,
            run_diagnosis,
            open_diagnosis_guide,
            workflow::profile_statuses,
            workflow::config_snapshots,
            workflow::restore_config_snapshot,
            workflow::export_config_package,
            workflow::preview_config_package,
            workflow::cancel_config_package,
            workflow::cancel_pending_config_package,
            workflow::import_config_package,
            workflow::redact_log_lines,
            workflow::export_log_lines,
            test_site,
            current_outbound,
            close_connection,
            proxies_snapshot,
            select_proxy,
            reset_proxy_selection,
            test_node_delay_structured,
            begin_node_delay_test,
            end_node_delay_test,
            proxies_test_snapshot,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            // 启动失败必须可见（setup 报错最终走到这里）：Windows 上静默退出＝
            // 闪现即退，无从排查。弹窗给出原因。
            show_fatal(&e.to_string());
            panic!("error while building tauri application: {e}");
        })
        .run(|app, event| {
            match event {
                tauri::RunEvent::Ready => {
                    #[cfg(target_os = "macos")]
                    if let Err(error) = crate::tray::icon::install() {
                        // Cosmetic fallback: keep the system icon, never fail startup.
                        eprintln!("[crossbow] {error}");
                    }
                }
                // 轻量待机：最后一个窗口销毁会触发 ExitRequested，
                // handoff 时阻止退出（进程保留、托盘常驻、内核照跑）。
                // swap 一次性消费：只拦截「轻量关窗」这一次请求，用完即复位，
                // 否则粘性标志会连后续 cmd-Q / quit 事件一起拦死，进程永远杀不掉。
                tauri::RunEvent::ExitRequested { code, api, .. } => {
                    if let Some(state) = app.try_state::<AppState>() {
                        if code.is_none()
                            && state
                                .handoff
                                .swap(false, std::sync::atomic::Ordering::SeqCst)
                        {
                            api.prevent_exit();
                        } else if !state.exit.ready() {
                            api.prevent_exit();
                            request_process_exit(app, code);
                        }
                    }
                }
                // macOS：Spotlight/访达/Dock 对已运行应用再次「打开」不会产生
                // 第二个进程，LaunchServices 只激活现有实例并投递 reopen 事件
                // （single-instance 插件拦截的是真第二进程，macOS 上沾不上边）。
                // 轻量待机中主窗口已销毁，必须在这里重建/呈现，否则 Dock 图标
                // 弹一下就没了下文（与托盘「打开主界面」同一条路径）。
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => {
                    show_main_window(app);
                }
                // 所有可失败的网络恢复都已在 ExitRequested 前置阶段完成。
                tauri::RunEvent::Exit => {
                    #[cfg(target_os = "linux")]
                    notifications::shutdown(app);
                    if let Some(state) = app.try_state::<AppState>() {
                        state.exit.notify_exiting();
                        // Tauri can launch the replacement process immediately
                        // after this callback returns, before this process exits.
                        state
                            .instance_lock
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .take();
                    }
                }
                _ => {}
            }
        });
}

/// 集成测试入口（`tests/macos_tray_menu.rs`，`harness = false`）：进程 main
/// 天然在 macOS 主线程上，因此能真实执行 AppKit 菜单布局断言。
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn verify_macos_tray_menu() -> Result<String, String> {
    crate::tray::speed::verify_root_inline_check_menu_layout()
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
