//! TUN 切换期间的系统代理挂起、外部代理冲突检测与恢复。

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use super::{Journal, SuspendedSysProxy, SysProxyBackend, SysProxyManager};

impl<B: SysProxyBackend> SysProxyManager<B> {
    /// TUN must leave every network service with its system proxy disabled.
    /// `disable` restores the pre-Crossbow snapshot, which may point to an old
    /// local proxy with no listener and keep browsers offline even while TUN
    /// itself is healthy.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub fn suspend_for_tun(&self) -> Result<SuspendedSysProxy, String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.suspend_for_tun_locked()
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(super) fn check_external_proxy_locked(&self) -> Result<bool, String> {
        let services = self.backend.list_services()?;
        let mut first_error = None;
        for service in &services {
            match self.backend.service_has_active_proxy(service) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(format!("{service}: {error}"));
                    }
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(false),
        }
    }

    /// 后台只检测外部代理，绝不修改网络或请求管理员授权。
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn external_proxy_conflict_for_tun(&self) -> bool {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        !self.shutting_down.load(Ordering::SeqCst)
            && self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
            && self.check_external_proxy_locked().unwrap_or(false)
    }

    /// 自动重建前检查外部代理与恢复权限，避免关闭后无法在后台再次挂起或还原代理。
    /// 读取失败时按 fail-closed 拦截，交由用户手动操作 TUN 开关。
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn ensure_unattended_tun_rebuild(&self) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.ensure_active()?;
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            match self.check_external_proxy_locked() {
                Ok(true) => {
                    return Err(crate::tr_msg(
                        "检测到外部系统代理，请手动操作 TUN 开关完成恢复",
                        "External system proxy detected; please toggle the TUN switch manually to recover",
                    )
                    .into());
                }
                Ok(false) => {}
                Err(error) => {
                    return Err(crate::trf!(
                        "检查外部系统代理失败，请手动操作 TUN 开关完成恢复：{error}",
                        "Failed to inspect external system proxy; please toggle the TUN switch manually to recover: {error}"
                    ));
                }
            }
        }
        self.ensure_unattended_tun_restore_locked()
    }

    /// 自动关停 TUN 前先检查恢复权限，不能停掉内核后才发现需要授权。
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn ensure_unattended_tun_restore(&self) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.ensure_unattended_tun_restore_locked()
    }

    pub(super) fn ensure_unattended_tun_restore_locked(&self) -> Result<(), String> {
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return Ok(());
        }
        let saved = match std::fs::read(self.tun_journal_path()) {
            Ok(saved) => saved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(crate::trf!(
                    "读取 TUN 代理恢复日志失败：{error}",
                    "Failed to read TUN proxy recovery journal: {error}"
                ))
            }
        };
        let suspended: SuspendedSysProxy =
            serde_json::from_slice(&saved).map_err(|error| error.to_string())?;
        if self
            .backend
            .restoration_requires_authorization(&suspended.snapshot)?
        {
            return Err(crate::tr_msg(
                "恢复原系统代理需要管理员授权，请手动操作 TUN 开关",
                "Administrator authorization is required to restore the previous system proxy; please toggle the TUN switch manually",
            )
            .into());
        }
        Ok(())
    }

    /// 已持有代理操作锁的内部实现。
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(super) fn suspend_for_tun_locked(&self) -> Result<SuspendedSysProxy, String> {
        crate::diagnostics::fault_evidence::invalidate();
        let tun_journal = self.tun_journal_path();
        match std::fs::read(&tun_journal) {
            Ok(saved) => {
                let suspended = serde_json::from_slice(&saved)
                    .map_err(|error| format!("read TUN proxy journal: {error}"))?;
                // Preserve the original snapshot across TUN restarts.
                self.backend
                    .disable_services(&self.backend.list_services()?)?;
                return Ok(suspended);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(crate::trf!(
                    "读取 TUN 代理恢复日志失败：{error}",
                    "Failed to read TUN proxy recovery journal: {error}"
                ))
            }
        }
        let services = self.backend.list_services()?;
        if services.is_empty() {
            return Err("no network services found".into());
        }
        let mut snapshot = BTreeMap::new();
        for service in &services {
            snapshot.insert(service.clone(), self.backend.service_snapshot(service)?);
        }
        let suspended = SuspendedSysProxy {
            snapshot,
            journal: std::fs::read(&self.journal_path).ok(),
            enabled_port: *self.state.lock().unwrap_or_else(|e| e.into_inner()),
            windows_suspended_from: BTreeMap::new(),
        };
        let journal = serde_json::to_vec(&suspended)
            .map_err(|error| format!("serialize TUN proxy journal: {error}"))?;
        crate::platform::fs_perms::write_private(&tun_journal, &journal)
            .map_err(|error| format!("save TUN proxy journal: {error}"))?;
        if let Err(error) = self.backend.disable_services(&services) {
            let rollback = self.backend.restore_services(&suspended.snapshot);
            if rollback.is_ok() {
                let _ = std::fs::remove_file(&tun_journal);
            }
            let detail = rollback
                .err()
                .map(|error| crate::trf!("；回滚未完成：{error}", "; rollback incomplete: {error}"))
                .unwrap_or_default();
            return Err(crate::trf!(
                "暂停系统代理失败：{error}{detail}",
                "Failed to suspend system proxy: {error}{detail}"
            ));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = std::fs::remove_file(&self.journal_path);
        Ok(suspended)
    }

    /// Restore the exact pre-TUN settings after either a failed start or a
    /// successful exit from TUN. Keep the journal if restoration fails.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub fn restore_after_failed_tun(&self, suspended: SuspendedSysProxy) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.restore_suspended_proxy_locked(suspended, false, false)
    }

    /// 已持有代理操作锁的内部实现。
    pub(super) fn restore_suspended_proxy_locked(
        &self,
        mut suspended: SuspendedSysProxy,
        core_down: bool,
        unattended: bool,
    ) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        // #458：逐服务归属核对——被其他客户端接管的服务跳过还原（其当前
        // 配置即最新事实，快照已过期）；挂起未清干净的 Crossbow 残留端点
        // 仍按快照还原，避免退出后指向失效端口。读取当前设置失败视为整体
        // 失败：保留双 journal 供重试，绝不静默丢弃用户原设置。
        let original = if core_down && suspended.enabled_port.is_some() {
            let raw = suspended.journal.as_deref().ok_or(crate::tr_msg(
                "TUN 恢复日志缺少原系统代理快照",
                "TUN recovery journal is missing the original system proxy snapshot",
            ))?;
            Some(serde_json::from_slice::<Journal>(raw).map_err(|error| {
                crate::trf!(
                    "读取原系统代理快照失败：{error}",
                    "Failed to read original system proxy snapshot: {error}"
                )
            })?)
        } else {
            None
        };
        let mut errors = Vec::new();
        let target = original
            .as_ref()
            .map_or(&suspended.snapshot, |journal| &journal.snapshot);
        for (service, snapshot_before) in target {
            let current = match self.backend.service_snapshot(service) {
                Ok(current) => current,
                Err(error) => {
                    errors.push(format!("{service}: {error}"));
                    continue;
                }
            };
            let crossbow_residue = suspended
                .enabled_port
                .is_some_and(|port| Self::service_owned_by_crossbow(&current, port));
            let suspended_from = suspended.windows_suspended_from.get(service).or_else(|| {
                suspended
                    .snapshot
                    .get(service)
                    .and_then(|snapshot| snapshot.windows.as_ref())
            });
            if current == *snapshot_before
                || (!Self::service_untouched_since_suspend(&current, suspended_from)
                    && !crossbow_residue)
            {
                continue;
            }
            let restore_snapshot = if unattended {
                Self::exit_snapshot_target(snapshot_before)
            } else {
                snapshot_before.clone()
            };
            let restored = if unattended {
                self.backend
                    .restore_service_unattended(service, &restore_snapshot)
            } else {
                self.backend.restore_service(service, snapshot_before)
            };
            if let Err(error) = restored {
                errors.push(format!("{service}: {error}"));
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        if original.is_some() {
            suspended.journal = None;
            suspended.enabled_port = None;
        }
        match suspended.journal {
            Some(journal) => crate::platform::fs_perms::write_private(&self.journal_path, &journal)
                .map_err(|error| format!("restore system proxy journal: {error}"))?,
            None => {
                let _ = std::fs::remove_file(&self.journal_path);
            }
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = suspended.enabled_port;
        std::fs::remove_file(self.tun_journal_path())
            .map_err(|error| format!("remove TUN proxy journal: {error}"))?;
        Ok(())
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub fn restore_after_tun(&self) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.restore_after_tun_locked()
    }

    pub(crate) fn has_pending_tun_restore(&self) -> bool {
        // Report unreadable journals as pending, so an explicit retry can explain the error.
        !self
            .tun_journal_path()
            .try_exists()
            .is_ok_and(|exists| !exists)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn has_pending_proxy_restore(&self) -> bool {
        self.status().enabled || !self.journal_path.try_exists().is_ok_and(|exists| !exists)
    }

    /// Callers hold core_op and have already confirmed that TUN is off.
    pub(crate) fn retry_restore(&self, core_running: bool, after_tun: bool) -> Result<(), String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        if core_running {
            if !after_tun {
                return Err(crate::tr_msg(
                    "内核已恢复运行，无需关闭系统代理",
                    "Core is running again; no need to disable system proxy",
                )
                .into());
            }
            if !self.has_pending_tun_restore() {
                return Ok(());
            }
            if self.status().enabled {
                return Err(crate::tr_msg(
                    "系统代理正在使用，请先关闭系统代理再恢复 TUN 前的设置",
                    "System proxy is currently in use; disable it before restoring pre-TUN settings",
                )
                .into());
            }
            return self.restore_after_tun_locked();
        }
        self.disable_locked()?;
        if after_tun {
            self.recover_tun_without_core_locked()?;
        }
        Ok(())
    }

    /// 已持有代理操作锁的内部实现。
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(super) fn restore_after_tun_locked(&self) -> Result<(), String> {
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return Ok(());
        }
        let path = self.tun_journal_path();
        let saved = match std::fs::read(path) {
            Ok(saved) => saved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(crate::trf!(
                    "读取 TUN 代理恢复日志失败：{error}",
                    "Failed to read TUN proxy recovery journal: {error}"
                ))
            }
        };
        let suspended = serde_json::from_slice(&saved)
            .map_err(|error| format!("read TUN proxy journal: {error}"))?;
        self.restore_suspended_proxy_locked(suspended, false, false)
    }

    /// A cold launch has no Crossbow listener yet. If Crossbow owned the
    /// pre-TUN proxy, restore the settings that preceded Crossbow instead of
    /// pointing the system at its now-dead mixed port.
    pub fn recover_tun_without_core(&self) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.recover_tun_without_core_locked()
    }

    /// 已持有代理操作锁的内部实现。
    pub(super) fn recover_tun_without_core_locked(&self) -> Result<(), String> {
        let path = self.tun_journal_path();
        let saved = match std::fs::read(path) {
            Ok(saved) => saved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(crate::trf!(
                    "读取 TUN 代理恢复日志失败：{error}",
                    "Failed to read TUN proxy recovery journal: {error}"
                ))
            }
        };
        let suspended: SuspendedSysProxy = serde_json::from_slice(&saved)
            .map_err(|error| format!("read TUN proxy journal: {error}"))?;
        self.restore_suspended_proxy_locked(suspended, true, false)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn recover_tun_without_core_unattended_locked(&self) -> Result<(), String> {
        let path = self.tun_journal_path();
        let saved = match std::fs::read(path) {
            Ok(saved) => saved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(crate::trf!(
                    "读取 TUN 代理恢复日志失败：{error}",
                    "Failed to read TUN proxy recovery journal: {error}"
                ))
            }
        };
        let suspended: SuspendedSysProxy = serde_json::from_slice(&saved)
            .map_err(|error| format!("read TUN proxy journal: {error}"))?;
        self.restore_suspended_proxy_locked(suspended, true, true)
    }
}
