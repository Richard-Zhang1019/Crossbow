// 进程退出、更新重启与轻量待机流程（拆分自 lifecycle/exit_flow.rs）。
use crate::*;
use tauri::{AppHandle, Manager};

/// 可取消的退出准备；只从工作线程调用，恢复成功前保留内核和会话资源。
pub(crate) fn cleanup_before_process_exit(
    app: &AppHandle,
    preserve_handoff: bool,
) -> Result<(), String> {
    let Some(state) = app.try_state::<AppState>() else {
        return Ok(());
    };
    if state.exit.ready() {
        return Ok(());
    }
    state.exit.begin();
    let _operation = state
        .core_op
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if state.exit.ready() {
        return Ok(());
    }
    let handed_off = preserve_handoff
        && (state.handoff.load(std::sync::atomic::Ordering::SeqCst)
            || state
                .update_handoff
                .load(std::sync::atomic::Ordering::SeqCst));
    let tun_enabled = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let result = state.exit.finish(
        handed_off,
        || state.sysproxy.prepare_exit(tun_enabled),
        || {
            // 用户主动退出允许完成关闭 root 内核所需的授权，拒绝则取消退出。
            if !state.core().stop_for_exit() {
                return Err(crate::tr_msg(
                    "内核未能停止，已取消退出，请重试",
                    "Core could not be stopped; exit canceled, please retry",
                )
                .into());
            }
            Ok(())
        },
        || {
            state.ws.unsubscribe_all();
            let _ = std::fs::remove_file(state.data_dir.join("app.pid"));
        },
    );
    if result.is_err() {
        state.sysproxy.cancel_shutdown();
    }
    result
}

/// 安装器尚未启动就先恢复网络，因为 Windows updater 的退出回调不能取消退出。
#[cfg(windows)]
pub(crate) fn prepare_windows_update_exit(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if !state.exit.begin() {
        return Err(crate::tr_msg(
            "应用已经在准备退出",
            "Application is already preparing to exit",
        )
        .into());
    }
    let _operation = state
        .core_op
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let tun_enabled = state
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data()
        .engine
        .tun_enable;
    let result = state.sysproxy.prepare_exit(tun_enabled);
    if result.is_err() {
        state.exit.cancel();
    }
    result
}

/// 安装器启动失败时保留运行中的内核，恢复操作与退出重试入口。
#[cfg(windows)]
pub(crate) fn cancel_windows_update_exit(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.sysproxy.cancel_shutdown();
    state.exit.cancel();
}

/// 更新接力保留内核；没有可接力的内核时必须在不可取消的 restart 前恢复网络。
pub(crate) fn prepare_update_restart(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if !state.exit.begin() {
        return Err(crate::tr_msg(
            "应用已经在准备退出",
            "Application is already preparing to exit",
        )
        .into());
    }
    let handed_off = {
        let _operation = state
            .core_op
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.core().prepare_handoff()
    };
    let handed_off = match handed_off {
        Ok(value) => value.is_some(),
        Err(error) => {
            state.exit.cancel();
            return Err(error);
        }
    };
    state
        .update_handoff
        .store(handed_off, std::sync::atomic::Ordering::SeqCst);
    let result = cleanup_before_process_exit(app, true);
    if result.is_err() {
        // 更新重启取消后应用继续运行：交接没有成立，收回内核归属。
        state.exit.cancel();
        state.core().resume_ownership();
    }
    result
}

/// 第一阶段阻止退出，后台完成恢复；失败时回到可重试状态并展示统一通知。
///
/// 返回准备线程，供原生退出请求的看门狗判断准备是否还在进行。`None` 表示没有
/// 发起：应用状态不可用，或者已经有一轮退出准备在进行。
pub(crate) fn request_process_exit(
    app: &AppHandle,
    code: Option<i32>,
) -> Option<std::thread::JoinHandle<()>> {
    let state = app.try_state::<AppState>()?;
    if !state.exit.begin() {
        return None;
    }
    let handle = app.clone();
    Some(std::thread::spawn(move || {
        let result = cleanup_before_process_exit(&handle, false);
        let callback_handle = handle.clone();
        if let Err(error) = handle.run_on_main_thread(move || {
            finish_process_exit(&callback_handle, code, result);
        }) {
            eprintln!("交付退出准备结果失败：{error}");
        }
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LightweightExitPrep {
    HandedOff,
    NoCore,
    AlreadyExiting,
    Failed(String),
}

pub(super) fn prepare_lightweight_exit_with(
    exit: &crate::lifecycle::shutdown::ExitState,
    handoff: &std::sync::atomic::AtomicBool,
    prepare_handoff: impl FnOnce() -> Result<Option<u32>, String>,
    cleanup: impl FnOnce() -> Result<(), String>,
    resume_ownership: impl FnOnce(),
) -> LightweightExitPrep {
    if !exit.begin() {
        // 已有退出或轻量退出在进行中：保持现有 handoff 与内核归属，避免
        // 错误分支弹窗把正在交接的内核抢回并销毁。
        return LightweightExitPrep::AlreadyExiting;
    }
    match prepare_handoff() {
        Ok(Some(_)) => {}
        Ok(None) => {
            // 内核未运行：没有可保留的东西，回退普通退出语义
            exit.cancel();
            return LightweightExitPrep::NoCore;
        }
        Err(error) => {
            exit.cancel();
            return LightweightExitPrep::Failed(error);
        }
    }
    // handoff 置位供 cleanup 判定交接（app.exit(0) 的 code=Some 分支
    // 不会消费它，不与轻量关窗的一次性拦截冲突）。
    handoff.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Err(error) = cleanup() {
        // 交接没有成立：先撤销 handoff 与内核归属，再重新开放 exit 状态，
        // 避免并发触发在 cancel() 后仍读到残留的 handoff == true。
        handoff.store(false, std::sync::atomic::Ordering::SeqCst);
        resume_ownership();
        exit.cancel();
        return LightweightExitPrep::Failed(error);
    }
    LightweightExitPrep::HandedOff
}

/// #572 轻量退出交接准备：内核 detach（描述符留档，进程继续跑）、跳过
/// sysproxy 还原与内核停止——与更新接力同一条 handoff 链路，但交接后
/// 由本进程直接退出，无安装器接力。
fn prepare_lightweight_exit(app: &AppHandle) -> LightweightExitPrep {
    let state = app.state::<AppState>();
    prepare_lightweight_exit_with(
        &state.exit,
        &state.handoff,
        || {
            let _operation = state
                .core_op
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.core().prepare_handoff()
        },
        || cleanup_before_process_exit(app, true),
        || state.core().resume_ownership(),
    )
}

/// #572 轻量退出入口：进程完全退出，内核与代理保持运行，下次启动
/// adopt_external 收养（PID 不变、连接不断）。内核未运行时回退普通退出；
/// 交接准备遇到瞬时错误时中止退出并保留运行中的内核与代理。
pub(crate) fn lightweight_process_exit(app: &AppHandle) {
    match prepare_lightweight_exit(app) {
        LightweightExitPrep::HandedOff => {}
        LightweightExitPrep::NoCore => {
            // 没有可交接的内核：回退普通退出（失败已 cancel，可重试）。
            request_process_exit(app, None);
            return;
        }
        LightweightExitPrep::AlreadyExiting => return,
        LightweightExitPrep::Failed(error) => {
            // 瞬时错误（如系统调用失败）：不退出、不销毁内核/代理，复用
            // 既有退出阻塞通知与诊断入口，避免引入私有 toast 或新文案 key。
            if let Some(state) = app.try_state::<AppState>() {
                let _ = app.emit("sysproxy://status", state.sysproxy.status());
            }
            refresh_tray(app);
            show_main_window(app);
            let mut notice = notifications::Notice::new(
                notifications::Kind::Error,
                "app.exitBlocked",
                "app-exit",
            );
            notice.details = error;
            notice.actions = vec![notifications::Action::Diagnostics];
            notifications::publish(app, notice);
            return;
        }
    }
    // #601：注册内核守护（macOS LaunchAgent，轻量期探活——内核死亡时
    // 仅恢复系统代理；失败只留日志不阻塞退出）
    #[cfg(target_os = "macos")]
    if let Some(state) = app.try_state::<AppState>() {
        crate::lifecycle::kernel_guard::register_and_start(&state.data_dir);
    }
    notify_lightweight_exit(app);
    // 交给独立线程延后退出：给系统通知一点投递时间，也不阻塞菜单线程
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        handle.exit(0);
    });
}

/// 轻量退出后托盘图标随进程消失，系统通知明确告知内核与代理仍在运行
///（避免「应用崩了」误读）。Linux 走桌面通知服务，首发 macOS，差异记录。
#[cfg(any(target_os = "macos", windows))]
fn notify_lightweight_exit(app: &AppHandle) {
    let english = app
        .try_state::<AppState>()
        .map(|state| {
            state
                .store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .data()
                .ui
                .lang
                == "en"
        })
        .unwrap_or(false);
    let mut notification = notify_rust::Notification::new();
    if english {
        notification
            .summary("Crossbow quit (proxy still running)")
            .body("Core and proxy keep running. Reopen Crossbow to manage again.");
    } else {
        notification
            .summary("Crossbow 已退出（保留代理运行）")
            .body("内核与代理仍在运行，重新打开应用即可恢复管理。");
    }
    let _ = notification.show();
}

#[cfg(not(any(target_os = "macos", windows)))]
fn notify_lightweight_exit(app: &AppHandle) {
    let _ = app;
}

/// 主线程交付结果后才重新开放退出，避免旧失败结果取消新一轮原生请求。
pub(crate) fn finish_process_exit(
    handle: &AppHandle,
    code: Option<i32>,
    result: Result<(), String>,
) {
    match result {
        Ok(()) => {
            #[cfg(target_os = "macos")]
            if crate::lifecycle::macos_shutdown::complete(true) {
                return;
            }
            handle.exit(code.unwrap_or(0));
        }
        Err(error) => {
            let state = handle.state::<AppState>();
            let _ = handle.emit("sysproxy://status", state.sysproxy.status());
            refresh_tray(handle);
            show_main_window(handle);
            let mut notice = notifications::Notice::new(
                notifications::Kind::Error,
                "app.exitBlocked",
                "app-exit",
            );
            notice.details = error;
            notice.actions = vec![notifications::Action::Diagnostics];
            notifications::publish(handle, notice);
            #[cfg(target_os = "macos")]
            crate::lifecycle::macos_shutdown::complete(false);
            state.exit.cancel();
        }
    }
}

/// 系统代理总开关（托盘与首页共用）。
pub(crate) fn toggle_sysproxy(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    state.core().log_decision(&format!(
        "toggle_sysproxy: enabled={} status={:?}",
        state.sysproxy.status().enabled,
        state.core().status()
    ));
    toggle_sysproxy_state(&state)?;
    let _ = app.emit("sysproxy://status", state.sysproxy.status());
    refresh_tray(app);
    Ok(())
}

/// 轻量模式关窗：内核交接留核（GUI 进程保留，托盘常驻可唤醒）。
/// 主窗口销毁以释放 webview 内存；ws 订阅随窗口销毁一并退订。
pub(crate) fn lightweight_quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.exit.ensure_open().is_err() {
        return;
    }
    let Some(_pid) = state.core().detach() else {
        // 内核未运行：没有可交接的东西，等价于普通关窗（隐藏到托盘）
        show_no_more(app);
        return;
    };
    // A retained notification window means this is no longer the last
    // window. Do not leave the one-shot exit guard armed for the next Cmd-Q.
    state.handoff.store(
        app.get_webview_window("notifications").is_none(),
        std::sync::atomic::Ordering::SeqCst,
    );
    // Page subscriptions belong to the destroyed WebView. Keep the independent
    // traffic history and log writer running while the core stays in the tray.
    for channel in ["traffic", "connections", "logs"] {
        state.ws.unsubscribe(channel);
    }
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.destroy(); // 直接销毁，绕过 CloseRequested 防递归
    }
    // Dock 图标隐藏（仅剩顶部状态栏托盘）；cmd+tab 切换能力保留
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}
