//! TUN 模式特权支撑（macOS）。
//!
//! 思路（对齐 ClashX/Clash Verge）：内核以内置 sing-tun 直接打开系统 utun
//! 接口需要 **root 权限**。不走 LaunchDaemon/SMJobBless 重方案，采用一次性
//! setuid：管理员授权后把内核二进制 chown root + chmod u+s（持久生效，重启
//! 不需要再次授权），应用此后正常拉起内核，子进程自动继承 root 身份。
//!
//! 授权后的版本化副本保留 setuid，关闭 TUN 时不重复请求管理员授权。
//! 仅 macOS；Windows 的 TUN 走 wintun + 服务，属 M1.5 后续。

use std::collections::BTreeSet;
use std::time::Instant;

use crate::AppState;

#[path = "tun_auth.rs"]
mod auth;
#[cfg(test)]
#[path = "tun_tests.rs"]
mod route_tests;
#[path = "tun_routes.rs"]
mod routes;

pub use auth::{authorized_copy_exists, ensure_root_binary, has_authorization_files};
pub(crate) use auth::{cleanup_legacy_user_tun_binaries, is_tun_binary_path, user_tun_root};
pub(crate) use routes::diagnostic_capture_route;
pub use routes::{has_native_ipv6, takeover_drift};

use routes::{ensure_route_available, tun_capture_routes};

/// Controller readiness alone does not prove that the TUN listener started.
/// Mihomo logs route and interface failures after the controller comes up.
fn wait_tun_listener(
    state: &AppState,
    previous_routes: &BTreeSet<(String, String)>,
) -> Result<(), String> {
    let deadline = Instant::now() + crate::engine::timing::TUN_LISTENER_DEADLINE;
    let log_path = state.data_dir.join("runtime/core-stdio.log");
    loop {
        // 内核日志无上限：只看末尾 256 KiB，别把整个文件读进内存。
        if let Ok(log) = crate::platform::fs_perms::read_tail_utf8(&log_path, 256 * 1024) {
            if let Some(line) = log
                .lines()
                .find(|line| line.contains("Start TUN listening error"))
            {
                let detail = line.split("msg=").last().unwrap_or(line).trim_matches('"');
                return Err(crate::trf!(
                    "TUN 接管失败：{detail}",
                    "TUN capture failed: {detail}"
                ));
            }
        }
        match state.core().status() {
            crate::CoreStatus::Crashed(error) => return Err(error),
            crate::CoreStatus::Stopped => {
                return Err(crate::tr_msg(
                    "TUN 内核在路由就绪前已停止",
                    "TUN core stopped before routes became ready",
                )
                .into())
            }
            _ => {}
        }
        // A ready controller does not prove that the virtual interface took
        // over traffic. Only non-IFSCOPE default/split routes on utun prove TUN capture
        // (dynamic Tailscale host/IFSCOPE routes must not cause false-positive readiness).
        if tun_capture_routes()?
            .difference(previous_routes)
            .next()
            .is_some()
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(crate::tr_msg(
                "TUN 内核已启动，但未检测到新的 utun 路由；请检查内核日志",
                "TUN core started, but no new utun route appeared; check core logs",
            )
            .into());
        }
        std::thread::sleep(crate::engine::timing::TUN_LISTENER_POLL);
    }
}

/// Crossbow's own system proxy may share the running core with TUN. A proxy
/// left by another client is still suspended so it cannot bypass this tunnel.
pub fn toggle_tun(state: &AppState, enable: bool) -> Result<(), String> {
    // Serialize the entire transition with core start/restart and the health
    // monitor. The saved flag must never get ahead of a failed stop.
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let _transition = state.begin_config_transition();
    toggle_tun_locked(state, enable)
}

/// 健康检查重建立。先拿到与开关相同的锁，再读标志。
/// 用户已经关掉时直接返回，避免「关了又被打开」。
pub fn reestablish_if_enabled(state: &AppState) -> Result<(), String> {
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let _transition = state.begin_config_transition();
    let enabled = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().engine.tun_enable
    };
    if !enabled {
        return Ok(());
    }
    state.sysproxy.ensure_unattended_tun_rebuild()?;
    ensure_unattended_root(state)?;
    toggle_tun_locked(state, false)?;
    toggle_tun_locked(state, true)
}

/// 健康监测持有 core_op，且已确认当前会话与失败探测一致。
pub(crate) fn disable_for_health_locked(state: &AppState) -> Result<(), String> {
    let _transition = state.begin_config_transition();
    state.sysproxy.ensure_unattended_tun_restore()?;
    ensure_unattended_root(state)?;
    toggle_tun_locked(state, false)
}

fn has_managed_tun_config(cfg: &str) -> bool {
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(cfg) else {
        return false;
    };
    doc["tun"]["auto-route"].as_bool() == Some(true)
        && doc["tun"]["stack"].as_str() == Some("gvisor")
        && doc["tun"]["dns-mode"].as_str() == Some("native")
        && doc["dns"]["enable"].as_bool() == Some(true)
        && doc["dns"]["enhanced-mode"].as_str() == Some("fake-ip")
        && doc["sniffer"]["enable"].as_bool() == Some(true)
}

fn set_yaml_tun_enable(cfg: &str, enable: bool) -> Option<String> {
    let mut doc: serde_yaml::Value = serde_yaml::from_str(cfg).ok()?;
    let tun = doc.get_mut("tun")?.as_mapping_mut()?;
    tun.insert(
        serde_yaml::Value::from("enable"),
        serde_yaml::Value::from(enable),
    );
    serde_yaml::to_string(&doc).ok()
}

fn may_hot_toggle_tun(enable: bool, privileged: bool, scoped_and_managed: bool) -> bool {
    if enable {
        privileged && scoped_and_managed
    } else {
        !privileged
    }
}

/// 自检不能触发新授权，预检必须发生在关闭 TUN 或停止内核之前。
fn ensure_unattended_root(state: &AppState) -> Result<(), String> {
    if !auth::is_current_system_copy(&state.core().binary_path()) {
        return Err(crate::tr_msg(
            "TUN 内核需要重新授权，请手动操作 TUN 开关",
            "TUN core requires re-authorization; toggle TUN manually",
        )
        .into());
    }
    Ok(())
}

fn toggle_tun_locked(state: &AppState, enable: bool) -> Result<(), String> {
    let previous_tun = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().engine.tun_enable
    };
    if previous_tun == enable {
        return Ok(());
    }
    let previous_routes = if enable {
        ensure_route_available()?
    } else {
        BTreeSet::new()
    };
    let was_running = matches!(
        state.core().status(),
        crate::CoreStatus::Running | crate::CoreStatus::Starting
    );
    let previous_proxy = state.sysproxy.status();
    // Preserve Crossbow's own proxy when both switches are on. If another
    // client owns the proxy, keep its exact settings for rollback/TUN exit.
    let suspended_proxy = if enable && !previous_proxy.enabled {
        Some(state.sysproxy.suspend_for_tun()?)
    } else {
        None
    };
    // 热切换优先（#23 关闭链路根治）：内核在跑、控制器可用且当前是
    // mihomo（sing-box 的 clash_api 不支持 tun 热更新）时，直接
    // PATCH /configs 切换 tun。关闭时不得保留一个以 root 运行的普通代理，
    // 否则后续配置更新可能把未经过特权策略净化的配置重载到该进程。
    let core_binary = state.core().binary_path();
    let hot_capable = was_running
        && state.core().controller().is_some()
        && crate::engine::download::is_core_bin(&core_binary, "mihomo")
        // 热开启要求内核已是 root 授权副本，且缓存配置仍包含 Crossbow 托管 TUN/sniffer 段；
        // 普通内核或无 TUN 注入配置时回落重启链完整注入并拉起特权副本。
        && may_hot_toggle_tun(
            enable,
            auth::is_setuid(&core_binary) || is_tun_binary_path(&state.data_dir, &core_binary),
            enable
                && auth::is_current_system_copy(&core_binary)
                && state
                    .core()
                    .current_config()
                    .as_deref()
                    .is_some_and(has_managed_tun_config),
        );
    if hot_capable {
        if let Some(handle) = state.core().controller() {
            let client = crate::engine::api::Controller::from_handle(&handle);
            match client.patch_tun_enable(enable) {
                Ok(()) if enable => {
                    if let Err(error) = wait_tun_listener(state, &previous_routes) {
                        // 回退热开并落回重启链换 root 副本重试（保留已挂起的
                        // 系统代理快照，由重启链继续管理）
                        let _ = client.patch_tun_enable(false);
                        eprintln!("tun hot-enable failed to take effect, falling back to restart: {error}");
                    } else {
                        let save_result = {
                            let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                            store.data_mut().engine.tun_enable = enable;
                            if let Err(error) = store.save() {
                                store.data_mut().engine.tun_enable = previous_tun;
                                Err(error.to_string())
                            } else {
                                Ok(())
                            }
                        };
                        if let Err(error) = save_result {
                            let _ = client.patch_tun_enable(previous_tun);
                            let rollback_proxy = suspended_proxy.and_then(|suspended| {
                                state.sysproxy.restore_after_failed_tun(suspended).err()
                            });
                            return Err(match rollback_proxy {
                                Some(proxy_err) => crate::trf!(
                                    "{error}；恢复原系统代理失败：{proxy_err}",
                                    "{error}; failed to restore previous system proxy: {proxy_err}"
                                ),
                                None => error,
                            });
                        }
                        if let Some(updated) = state
                            .core()
                            .current_config()
                            .and_then(|cfg| set_yaml_tun_enable(&cfg, true))
                        {
                            state.core().replace_cached_config(updated);
                        }
                        return Ok(());
                    }
                    // 热开失败：落回下方重启链换 root 副本重试
                }
                Ok(()) => {
                    let save_result = {
                        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                        store.data_mut().engine.tun_enable = enable;
                        if let Err(error) = store.save() {
                            store.data_mut().engine.tun_enable = previous_tun;
                            Err(error.to_string())
                        } else {
                            Ok(())
                        }
                    };
                    if let Err(error) = save_result {
                        let _ = client.patch_tun_enable(previous_tun);
                        return Err(error);
                    }
                    if let Some(updated) = state
                        .core()
                        .current_config()
                        .and_then(|cfg| set_yaml_tun_enable(&cfg, false))
                    {
                        state.core().replace_cached_config(updated);
                    }
                    state.sysproxy.restore_after_tun()?;
                    return Ok(());
                }
                Err(error) => {
                    eprintln!("tun hot-toggle via controller failed, fallback to restart: {error}");
                }
            }
        }
    }
    if was_running && !state.core().stop() {
        if let Some(suspended) = suspended_proxy {
            state.sysproxy.restore_after_failed_tun(suspended)?;
        }
        return Err(crate::tr_msg(
            "旧内核未退出，TUN 状态未改变；请重试切换",
            "Previous core did not exit; TUN state unchanged; retry toggling",
        )
        .into());
    }
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data_mut().engine.tun_enable = enable;
        if let Err(error) = store.save() {
            store.data_mut().engine.tun_enable = previous_tun;
            drop(store);
            if was_running {
                let _ = crate::start_core_locked(state);
            }
            if let Some(suspended) = suspended_proxy {
                state.sysproxy.restore_after_failed_tun(suspended)?;
            }
            return Err(error.to_string());
        }
    }
    // 开启 TUN 时即使核心原本停止，也必须启动核心，否则 UI 会显示 TUN 已开，
    // 但实际没有 utun、DNS 或日志；核心已运行时则重启以应用新配置。
    // On exit from TUN, start a regular core before restoring a proxy that
    // may point at Crossbow's mixed port, even if the TUN core already died.
    let should_start = was_running || enable || previous_tun;
    if should_start {
        let start_result = crate::start_core_locked(state)
            .and_then(|()| crate::wait_core_running(state))
            .and_then(|()| {
                if enable {
                    wait_tun_listener(state, &previous_routes)
                } else {
                    Ok(())
                }
            });
        if let Err(start_error) = start_result {
            if !enable {
                // The old TUN core has already exited. Rolling the preference
                // back to true would claim a tunnel exists when there is no
                // route or process. Restore a safe external proxy instead.
                let _ = state.core().stop();
                let proxy_result = if previous_proxy.enabled {
                    state.sysproxy.disable()
                } else {
                    state.sysproxy.recover_tun_without_core()
                };
                return Err(match proxy_result {
                    Ok(()) => crate::trf!(
                        "TUN 已关闭，但普通内核启动失败；已恢复原系统代理：{start_error}",
                        "TUN disabled, but regular core failed to start; previous system proxy restored: {start_error}"
                    ),
                    Err(error) => crate::trf!(
                        "TUN 已关闭，但普通内核启动失败：{start_error}；恢复原系统代理失败：{error}",
                        "TUN disabled, but regular core failed to start: {start_error}; failed to restore system proxy: {error}"
                    ),
                });
            }
            // A failed TUN restart (most commonly a cancelled macOS admin
            // prompt) must not leave the saved toggle enabled while the core
            // is stopped. Restore the previous setting and bring the previous
            // non-TUN core/proxy state back whenever possible.
            let rollback_error = {
                let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                store.data_mut().engine.tun_enable = previous_tun;
                store.save().err().map(|e| e.to_string())
            };
            let recovery_error = (was_running || previous_proxy.enabled)
                .then(|| {
                    crate::start_core_locked(state)
                        .and_then(|()| crate::wait_core_running(state))
                        .err()
                })
                .flatten();
            let proxy_rollback_error = if previous_proxy.enabled && recovery_error.is_some() {
                // A proxy pointing at a stopped core would leave the system
                // offline. Restore the settings from before Crossbow instead.
                state.sysproxy.disable().err()
            } else {
                suspended_proxy
                    .and_then(|suspended| state.sysproxy.restore_after_failed_tun(suspended).err())
            };
            let details = [rollback_error, recovery_error, proxy_rollback_error]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            if details.is_empty() {
                return Err(crate::trf!(
                    "TUN 切换失败，已恢复之前的运行状态：{start_error}",
                    "TUN switch failed; restored previous running state: {start_error}"
                ));
            }
            return Err(crate::trf!(
                "TUN 切换失败：{start_error}；恢复旧状态时遇到问题：{}",
                "TUN switch failed: {start_error}; issues while restoring previous state: {}",
                details.join(crate::tr_msg("；", "; "))
            ));
        }
    }
    if !enable {
        state.sysproxy.restore_after_tun()?;
    }
    Ok(())
}

/// 撤销 macOS TUN 管理员授权：先关闭 TUN 并切回非特权内核，再删除系统级与遗留用户目录副本。
pub fn revoke_authorization(state: &AppState) -> Result<(), String> {
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let _transition = state.begin_config_transition();
    let tun_enabled = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().engine.tun_enable
    };
    if tun_enabled {
        toggle_tun_locked(state, false)?;
    }
    let current = state.core().binary_path();
    let was_running = matches!(
        state.core().status(),
        crate::CoreStatus::Running | crate::CoreStatus::Starting
    );
    if is_tun_binary_path(&state.data_dir, &current) {
        let need = if crate::engine::download::is_core_bin(&current, "sing-box") {
            "sing-box"
        } else {
            "mihomo"
        };
        crate::engine::flow::ensure_unprivileged_core_binary(state, need, current)?;
        if was_running {
            if let Err(error) =
                crate::start_core_locked(state).and_then(|()| crate::wait_core_running(state))
            {
                let _ = state.core().stop();
                let restore = if state.sysproxy.status().enabled {
                    state.sysproxy.disable()
                } else {
                    state.sysproxy.recover_tun_without_core()
                };
                return Err(match restore {
                    Ok(()) => error,
                    Err(restore) => crate::trf!(
                        "{error}；恢复系统代理失败：{restore}",
                        "{error}; failed to restore system proxy: {restore}"
                    ),
                });
            }
        }
    }
    auth::revoke_authorized_copies(&state.data_dir)
}
