//! 系统代理生命周期、崩溃/退出恢复、构造与绕过列表维护。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

// 退出恢复（#519）校验快照端口存活用；exit_flow 反向依赖 sysproxy，
// 同 crate 内循环 use 可编译。
use crate::lifecycle::exit_flow::port_has_listener;

use super::{ProxyEndpoint, ServiceSnapshot, SysProxyBackend, SysProxyManager};

impl<B: SysProxyBackend> SysProxyManager<B> {
    /// 退出开始后拒绝新开启请求；已有授权完成后先回滚，退出清理才可继续。
    pub(crate) fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }

    /// 退出恢复失败后重新开放代理开关，内核仍由调用方保留。
    pub(crate) fn cancel_shutdown(&self) {
        self.shutting_down.store(false, Ordering::SeqCst);
    }

    /// Panic 兜底恢复：不弹管理员授权窗，也不在已持锁的 panic 线程上自死锁。
    /// 若 `operation` 锁空闲或已中毒则获取它，若已被当前/其它线程持有则直接进入
    /// 无人值守恢复路径，避免在 panic hook 中阻塞。
    pub(crate) fn recover_on_panic(&self) {
        self.begin_shutdown();
        // Panic 路径绝不允许唤起交互式管理员授权窗口。
        let _background = crate::lifecycle::authorization::BackgroundGuard::enter();
        let _operation = match self.operation.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        if let Err(error) = self.exit_restore_locked() {
            eprintln!("panic system proxy recovery failed: {error}");
        }
        if let Err(error) = self.recover_tun_without_core_unattended_locked() {
            eprintln!("panic TUN proxy recovery failed: {error}");
        }
    }

    /// 在内核仍运行时恢复原代理；失败保留日志并允许重新授权。
    pub(crate) fn prepare_exit(&self, tun_enabled: bool) -> Result<(), String> {
        self.begin_shutdown();
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        #[cfg(target_os = "macos")]
        let result = self.prepare_exit_unattended_locked(tun_enabled);
        #[cfg(not(target_os = "macos"))]
        let result = self.exit_restore_locked().and_then(|()| {
            if tun_enabled {
                self.recover_tun_without_core_unattended_locked()
            } else {
                Ok(())
            }
        });
        if result.is_err() {
            self.cancel_shutdown();
        }
        result
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn prepare_exit_unattended_locked(&self, tun_enabled: bool) -> Result<(), String> {
        // #519：退出恢复无人值守化——不弹管理员授权窗；失败保留 journal
        // 由下次启动的启动自愈兜底；恢复失败不能阻塞退出。
        if let Err(error) = self.exit_restore_locked() {
            eprintln!("unattended system proxy recovery deferred to next launch: {error}");
        }
        if tun_enabled {
            if let Err(error) = self.recover_tun_without_core_unattended_locked() {
                eprintln!("unattended TUN proxy recovery deferred to next launch: {error}");
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn prepare_exit_unattended_for_test(&self, tun_enabled: bool) -> Result<(), String> {
        self.begin_shutdown();
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.prepare_exit_unattended_locked(tun_enabled)
    }

    /// #519：快照写回前的死端口清理——127.0.0.1 目标端口已无监听时不写回
    /// 死端口（改为清空该槽位）；非本机目标不判死，按原样写回。
    pub(super) fn exit_snapshot_target(snapshot: &ServiceSnapshot) -> ServiceSnapshot {
        let mut cache = BTreeMap::new();
        Self::exit_snapshot_target_with(snapshot, |port| {
            *cache.entry(port).or_insert_with(|| port_has_listener(port))
        })
    }

    pub(super) fn exit_snapshot_target_with(
        snapshot: &ServiceSnapshot,
        mut is_alive: impl FnMut(u16) -> bool,
    ) -> ServiceSnapshot {
        let mut alive = |ep: &Option<ProxyEndpoint>| -> Option<ProxyEndpoint> {
            ep.as_ref()
                .filter(|e| e.host != "127.0.0.1" || is_alive(e.port))
                .cloned()
        };
        ServiceSnapshot {
            web: alive(&snapshot.web),
            secure: alive(&snapshot.secure),
            socks: alive(&snapshot.socks),
            windows: snapshot
                .windows
                .as_ref()
                .map(|cfg| cfg.without_dead_loopback_proxies(&mut is_alive)),
            bypass: snapshot.bypass.clone(),
        }
    }

    /// 退出恢复的无人值守版本：复用后台恢复通道（restore/disable 的
    /// unattended 变体），不弹授权窗；快照端口已无监听时不写回死端口，
    /// 改为关闭接管；失败保留 journal，由下次启动的启动自愈兜底。
    /// 归属核对与 `disable_locked` 同源（#458）：第三方接管的服务跳过。
    pub(super) fn exit_restore_locked(&self) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        let journal = self.read_journal();
        if self.journal_path.exists() && journal.is_none() {
            // 恢复日志损坏：无人值守不能盲改，保留日志并报告失败。
            return Err(crate::tr_msg(
                "系统代理恢复日志无法读取，未覆盖现有代理设置",
                "System proxy recovery journal could not be read; existing proxy settings left intact",
            )
            .into());
        }
        if journal.is_none()
            && self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
        {
            // Crossbow 不拥有当前代理（含 TUN 激活期间），退出不动别人的设置。
            return Ok(());
        }
        let result = match journal {
            Some(journal) if !journal.snapshot.is_empty() => {
                let owned_port = if journal.port != 0 {
                    journal.port
                } else {
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .unwrap_or(0)
                };
                let mut errors = Vec::new();
                for (service, snapshot_before) in &journal.snapshot {
                    let current = match self.backend.service_snapshot(service) {
                        Ok(current) => current,
                        Err(error) => {
                            errors.push(format!("{service}: {error}"));
                            continue;
                        }
                    };
                    if !Self::service_owned_by_crossbow(&current, owned_port) {
                        continue;
                    }
                    let snapshot = Self::exit_snapshot_target(snapshot_before);
                    if let Err(error) = self.backend.restore_service_unattended(service, &snapshot)
                    {
                        errors.push(format!("{service}: {error}"));
                    }
                }
                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors.join("；"))
                }
            }
            other => {
                let owned_port = other
                    .and_then(|j| (j.port != 0).then_some(j.port))
                    .or_else(|| *self.state.lock().unwrap_or_else(|e| e.into_inner()));
                let services = match self.backend.list_services() {
                    Ok(services) => services,
                    Err(error) => {
                        return Err(crate::trf!(
                            "列举网络服务失败：{error}",
                            "Failed to list network services: {error}"
                        ))
                    }
                };
                let mut errors = Vec::new();
                for service in &services {
                    let current = match self.backend.service_snapshot(service) {
                        Ok(current) => current,
                        Err(error) => {
                            errors.push(format!("{service}: {error}"));
                            continue;
                        }
                    };
                    // 无从判定归属（无快照旧格式）保持 v1 兜底全量关闭；
                    // 有归属端口时不碰第三方接管的服务（#458）。
                    if owned_port
                        .is_some_and(|port| !Self::service_owned_by_crossbow(&current, port))
                    {
                        continue;
                    }
                    if let Err(error) = self.backend.disable_service_unattended(service) {
                        errors.push(format!("{service}: {error}"));
                    }
                }
                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors.join("; "))
                }
            }
        };
        result.map_err(|error| {
            crate::trf!(
                "还原系统代理失败：{error}",
                "Failed to restore system proxy: {error}"
            )
        })?;
        if let Err(error) = std::fs::remove_file(&self.journal_path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(crate::trf!(
                    "清理系统代理恢复日志失败：{error}",
                    "Failed to clean up system proxy recovery journal: {error}"
                ));
            }
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    /// 读取退出状态，不在主事件循环上等待 core_op。
    pub(super) fn ensure_active(&self) -> Result<(), String> {
        if self.shutting_down.load(Ordering::SeqCst) {
            Err(crate::tr_msg(
                "应用正在退出，未开启系统代理",
                "Application is exiting; system proxy not enabled",
            )
            .into())
        } else {
            Ok(())
        }
    }

    pub(super) fn tun_journal_path(&self) -> PathBuf {
        self.journal_path.with_file_name("tun-proxy-journal.json")
    }

    pub fn new(backend: B, journal_path: PathBuf) -> Self {
        Self {
            backend,
            operation: Mutex::new(()),
            shutting_down: AtomicBool::new(false),
            state: Mutex::new(None),
            bypass: Mutex::new(Vec::new()),
            journal_path,
        }
    }

    pub fn set_bypass(&self, entries: Vec<String>) {
        let sanitized =
            crossbow_core::model::normalize_proxy_bypass(&entries).unwrap_or_else(|_| {
                entries
                    .iter()
                    .filter_map(|item| {
                        crossbow_core::model::normalize_proxy_bypass(std::slice::from_ref(item))
                            .ok()
                            .and_then(|mut list| list.pop())
                    })
                    .take(crossbow_core::model::MAX_PROXY_BYPASS_ENTRIES)
                    .collect()
            });
        *self.bypass.lock().unwrap_or_else(|e| e.into_inner()) = sanitized;
    }

    pub(super) fn bypass_entries(&self) -> Vec<String> {
        self.bypass
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 更新用户绕过列表；系统代理当前由 Crossbow 持有时热更新对应服务，
    /// 不覆写开启前恢复快照，写入失败时回滚已改服务并保持旧绕过配置。
    pub fn update_bypass(&self, entries: Vec<String>) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.ensure_active()?;
        let port = *self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = port {
            let services = self.backend.list_services()?;
            let mut owned_services = Vec::new();
            let mut owned_snapshots = BTreeMap::new();
            for service in services {
                let snapshot = self.backend.service_snapshot(&service)?;
                if Self::service_owned_by_crossbow(&snapshot, port)
                    && !self.backend.uses_automatic_proxy(&service, &snapshot)?
                {
                    owned_services.push(service.clone());
                    owned_snapshots.insert(service, snapshot);
                }
            }
            if !owned_services.is_empty() {
                crate::diagnostics::fault_evidence::invalidate();
                if let Err(error) = self
                    .backend
                    .enable_services(&owned_services, port, &entries)
                    .and_then(|()| self.ensure_active())
                {
                    let rollback_errors: Vec<_> = self
                        .backend
                        .restore_services(&owned_snapshots)
                        .err()
                        .into_iter()
                        .collect();
                    let detail = if rollback_errors.is_empty() {
                        String::new()
                    } else {
                        crate::trf!(
                            "；回滚未完成：{}",
                            "; rollback incomplete: {}",
                            rollback_errors.join(crate::tr_msg("；", "; "))
                        )
                    };
                    return Err(crate::trf!(
                        "更新系统代理绕过列表失败：{error}{detail}",
                        "Failed to update system proxy bypass list: {error}{detail}"
                    ));
                }
            }
        }
        *self.bypass.lock().unwrap_or_else(|e| e.into_inner()) = entries;
        Ok(())
    }

    /// #547：曾接管标记文件是否存在（设置丢失检测用）。
    /// 调用方在 macOS 门控的检测里（#540 同款 Linux dead_code 门禁）。
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub fn has_takeover_journal(&self) -> bool {
        self.journal_path.exists()
    }
}
