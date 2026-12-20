//! 系统代理启停、主服务重应用、归属核对与 TUN 期间系统代理切换。

#[cfg(windows)]
use super::windows;
#[cfg(any(target_os = "macos", test))]
use super::RecoveryProxyState;
use super::{
    Journal, ProxyEndpoint, ServiceSnapshot, SuspendedSysProxy, SysProxyBackend, SysProxyManager,
    WindowsProxyConfig,
};
use std::collections::BTreeMap;

impl<B: SysProxyBackend> SysProxyManager<B> {
    /// 对所有网络服务开启代理。先保存完整快照与恢复日志；任一服务设置
    /// 失败时回滚全部服务，避免留下 HTTP/HTTPS/SOCKS 半配置状态。
    pub fn enable(&self, port: u16) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.ensure_active()?;
        self.enable_locked(port, false)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn recovery_state_locked(
        &self,
        service: &str,
        port: u16,
    ) -> Result<(RecoveryProxyState, ServiceSnapshot), String> {
        self.ensure_active()?;
        if *self.state.lock().unwrap_or_else(|e| e.into_inner()) != Some(port) {
            return Err(crate::tr_msg(
                "系统代理接管意图已变化",
                "System proxy takeover state changed",
            )
            .into());
        }
        if !self.backend.list_services()?.iter().any(|s| s == service) {
            return Err(
                crate::tr_msg("主网络服务已变化", "Primary network service changed").into(),
            );
        }
        let snapshot = self.backend.service_snapshot(service)?;
        let automatic = self.backend.uses_automatic_proxy(service, &snapshot)?;
        let foreign = automatic
            || [&snapshot.web, &snapshot.secure, &snapshot.socks]
                .into_iter()
                .flatten()
                .any(|ep| ep.host != "127.0.0.1" || ep.port != port);
        let state = if foreign {
            RecoveryProxyState::Foreign
        } else if Self::service_owned_by_crossbow(&snapshot, port) {
            RecoveryProxyState::Owned
        } else {
            RecoveryProxyState::Missing
        };
        Ok((state, snapshot))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn recovery_state(
        &self,
        service: &str,
        port: u16,
    ) -> Result<RecoveryProxyState, String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        self.recovery_state_locked(service, port)
            .map(|(state, _)| state)
    }

    /// 只修复新主服务的缺失槽位；不重新 enable 全部服务、不覆盖原始恢复快照。
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn reapply_primary(
        &self,
        service: &str,
        port: u16,
    ) -> Result<RecoveryProxyState, String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        let (ownership, before) = self.recovery_state_locked(service, port)?;
        if ownership != RecoveryProxyState::Missing {
            return Ok(ownership);
        }
        let mut journal = self
            .read_journal()
            .filter(|j| j.port == port)
            .ok_or(crate::tr_msg(
            "系统代理恢复快照不可用，请手动重新开启系统代理",
            "System proxy recovery snapshot unavailable; please re-enable system proxy manually",
        ))?;
        journal
            .snapshot
            .entry(service.to_string())
            .or_insert_with(|| before.clone());
        self.write_journal(port, &journal.snapshot)?;
        let extra_bypass = self.bypass_entries();
        let result = self
            .backend
            .enable_service_unattended(service, port, &extra_bypass)
            .and_then(|()| self.ensure_active())
            .and_then(|()| {
                let (state, _) = self.recovery_state_locked(service, port)?;
                if state == RecoveryProxyState::Owned {
                    Ok(())
                } else {
                    Err(crate::tr_msg(
                        "后台代理写入后状态不一致",
                        "System proxy state mismatch after background write",
                    )
                    .into())
                }
            });
        if let Err(error) = result {
            // 只回滚本次主服务。外部客户端已写入任一槽位时不再覆盖它。
            let current = self.backend.service_snapshot(service)?;
            let foreign = [&current.web, &current.secure, &current.socks]
                .into_iter()
                .flatten()
                .any(|ep| ep.host != "127.0.0.1" || ep.port != port);
            if !foreign && !self.backend.uses_automatic_proxy(service, &current)? {
                if let Err(rollback) = self.backend.restore_service_unattended(service, &before) {
                    return Err(crate::trf!(
                        "{error}；回滚失败：{rollback}",
                        "{error}; rollback failed: {rollback}"
                    ));
                }
            }
            return Err(error);
        }
        Ok(RecoveryProxyState::Owned)
    }

    pub(super) fn target_services_for_enable(&self, services: &[String]) -> Vec<String> {
        let optional = self.backend.optional_services().unwrap_or_default();
        let required: Vec<String> = services
            .iter()
            .filter(|service| !optional.contains(service.as_str()))
            .cloned()
            .collect();
        if required.is_empty() {
            services.to_vec()
        } else {
            required
        }
    }

    pub(super) fn strip_own_endpoints(snapshot: &ServiceSnapshot, port: u16) -> ServiceSnapshot {
        let stripped = [&snapshot.web, &snapshot.secure, &snapshot.socks]
            .iter()
            .any(|ep| Self::endpoint_matches_crossbow(ep, port));
        let clean = |ep: &Option<ProxyEndpoint>| {
            ep.as_ref()
                .filter(|ep| !(ep.host == "127.0.0.1" && ep.port == port))
                .cloned()
        };
        let web = clean(&snapshot.web);
        let secure = clean(&snapshot.secure);
        let socks = clean(&snapshot.socks);
        let all_stripped_to_off = stripped && web.is_none() && secure.is_none() && socks.is_none();
        ServiceSnapshot {
            windows: (!stripped).then(|| snapshot.windows.clone()).flatten(),
            web,
            secure,
            socks,
            bypass: if all_stripped_to_off {
                None
            } else {
                snapshot.bypass.clone()
            },
        }
    }

    /// 已持有代理操作锁的内部实现。
    pub(super) fn enable_locked(&self, port: u16, require_off: bool) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        // A previous attempt may have changed some services before its
        // rollback failed. Recover that snapshot before taking a new one;
        // otherwise the original settings would be overwritten permanently.
        if self.journal_path.exists() {
            self.disable_locked()?;
        }
        let all_services = self.backend.list_services()?;
        if all_services.is_empty() {
            return Err("no network services found".into());
        }
        let services = self.target_services_for_enable(&all_services);
        let mut snapshot = BTreeMap::new();
        for svc in &services {
            let current = self.backend.service_snapshot(svc)?;
            if require_off
                && (!Self::proxy_is_disabled(&current)
                    || self.backend.uses_automatic_proxy(svc, &current)?)
            {
                return Err(crate::tr_msg(
                    "代理设置已变化，请重新诊断",
                    "Proxy settings changed; please diagnose again",
                )
                .into());
            }
            snapshot.insert(svc.clone(), current);
        }
        // 写盘必须发生在任何 networksetup 修改之前，异常退出也能恢复。
        self.write_journal(port, &snapshot)?;
        let extra_bypass = self.bypass_entries();
        if let Err(error) = self
            .backend
            .enable_services(&services, port, &extra_bypass)
            .and_then(|()| self.ensure_active())
        {
            let mut rollback_errors: Vec<_> = self
                .backend
                .restore_services(&snapshot)
                .err()
                .into_iter()
                .collect();
            if rollback_errors.is_empty() {
                if let Err(remove_error) = std::fs::remove_file(&self.journal_path) {
                    rollback_errors.push(crate::trf!(
                        "清理恢复日志失败: {remove_error}",
                        "Failed to clean up recovery journal: {remove_error}"
                    ));
                }
            }
            let detail = if rollback_errors.is_empty() {
                String::new()
            } else {
                crate::trf!(
                    "；回滚未完成：{}",
                    "; rollback incomplete: {}",
                    rollback_errors.join(crate::tr_msg("；", "; "))
                )
            };
            return Err(format!("{error}{detail}"));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(port);
        Ok(())
    }

    /// When TUN suspended another client's proxy, transfer that original
    /// snapshot to Crossbow's proxy journal without briefly re-enabling it.
    /// The two Crossbow switches can then be controlled independently.
    pub fn enable_during_tun(&self, port: u16) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.ensure_active()?;
        self.enable_during_tun_locked(port)
    }

    /// 已持有代理操作锁的内部实现。
    pub(super) fn enable_during_tun_locked(&self, port: u16) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        let tun_journal = self.tun_journal_path();
        let saved = match std::fs::read(&tun_journal) {
            Ok(saved) => saved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self.enable_locked(port, false);
            }
            Err(error) => {
                return Err(crate::trf!(
                    "读取 TUN 代理恢复日志失败：{error}",
                    "Failed to read TUN proxy recovery journal: {error}"
                ))
            }
        };
        if self.journal_path.exists() {
            return Err(crate::tr_msg(
                "系统代理恢复日志已存在，无法接管 TUN 暂停的代理",
                "System proxy recovery journal already exists; cannot take over proxy suspended by TUN",
            )
            .into());
        }
        let suspended: SuspendedSysProxy = serde_json::from_slice(&saved)
            .map_err(|error| format!("read TUN proxy journal: {error}"))?;
        let original = if suspended.enabled_port.is_some() {
            let raw = suspended.journal.as_deref().ok_or(crate::tr_msg(
                "TUN 代理恢复日志缺少原始系统代理快照",
                "TUN proxy recovery journal is missing the original system proxy snapshot",
            ))?;
            serde_json::from_slice::<Journal>(raw)
                .map_err(|error| {
                    crate::trf!(
                        "解析原始系统代理快照失败：{error}",
                        "Failed to parse original system proxy snapshot: {error}"
                    )
                })?
                .snapshot
        } else {
            suspended.snapshot
        };
        let all_services = self.backend.list_services()?;
        if all_services.is_empty() {
            return Err("no network services found".into());
        }
        let services = self.target_services_for_enable(&all_services);
        let mut current = BTreeMap::new();
        for service in &services {
            current.insert(service.clone(), self.backend.service_snapshot(service)?);
        }
        self.write_journal(port, &original)?;
        let extra_bypass = self.bypass_entries();
        let result = self
            .backend
            .enable_services(&services, port, &extra_bypass)
            .and_then(|()| self.ensure_active())
            .and_then(|()| {
                std::fs::remove_file(&tun_journal).map_err(|error| {
                    crate::trf!(
                        "清理 TUN 代理恢复日志失败：{error}",
                        "Failed to clean up TUN proxy recovery journal: {error}"
                    )
                })
            });
        if let Err(error) = result {
            let rollback_errors: Vec<_> = self
                .backend
                .restore_services(&current)
                .err()
                .into_iter()
                .collect();
            if rollback_errors.is_empty() {
                let _ = std::fs::remove_file(&self.journal_path);
            }
            let rollback = if rollback_errors.is_empty() {
                String::new()
            } else {
                crate::trf!(
                    "；回滚未完成：{}",
                    "; rollback incomplete: {}",
                    rollback_errors.join(crate::tr_msg("；", "; "))
                )
            };
            return Err(crate::trf!(
                "开启系统代理失败：{error}{rollback}",
                "Failed to enable system proxy: {error}{rollback}"
            ));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(port);
        Ok(())
    }

    /// While TUN remains on, disabling Crossbow's proxy must leave macOS
    /// proxy settings off. Defer the pre-Crossbow snapshot until TUN exits.
    pub fn disable_during_tun(&self) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.disable_during_tun_locked()
    }

    /// 已持有代理操作锁的内部实现。
    pub(super) fn disable_during_tun_locked(&self) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            return Ok(());
        }
        let journal = self.read_journal().ok_or(crate::tr_msg(
            "系统代理恢复日志无法读取，未覆盖现有代理设置",
            "System proxy recovery journal could not be read; existing proxy settings left intact",
        ))?;
        let tun_journal = self.tun_journal_path();
        let previous_tun_journal = match std::fs::read(&tun_journal) {
            Ok(saved) => Some(saved),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(crate::trf!(
                    "读取 TUN 代理恢复日志失败：{error}",
                    "Failed to read TUN proxy recovery journal: {error}"
                ))
            }
        };
        let services = self.backend.list_services()?;
        let mut current = BTreeMap::new();
        for service in &services {
            current.insert(service.clone(), self.backend.service_snapshot(service)?);
        }
        let suspended = SuspendedSysProxy {
            snapshot: journal.snapshot,
            journal: None,
            enabled_port: None,
            windows_suspended_from: current
                .iter()
                .filter_map(|(service, snapshot)| {
                    snapshot
                        .windows
                        .clone()
                        .map(|config| (service.clone(), config))
                })
                .collect(),
        };
        if previous_tun_journal.is_none() {
            crate::platform::fs_perms::write_private(
                &tun_journal,
                &serde_json::to_vec(&suspended).map_err(|error| error.to_string())?,
            )
            .map_err(|error| {
                crate::trf!(
                    "保存 TUN 代理恢复日志失败：{error}",
                    "Failed to save TUN proxy recovery journal: {error}"
                )
            })?;
        }
        let result = self.backend.disable_services(&services).and_then(|()| {
            std::fs::remove_file(&self.journal_path).map_err(|error| {
                crate::trf!(
                    "清理系统代理恢复日志失败：{error}",
                    "Failed to clean up system proxy recovery journal: {error}"
                )
            })
        });
        if let Err(error) = result {
            let rollback_errors: Vec<_> = self
                .backend
                .restore_services(&current)
                .err()
                .into_iter()
                .collect();
            if previous_tun_journal.is_none() && rollback_errors.is_empty() {
                let _ = std::fs::remove_file(&tun_journal);
            }
            let rollback = if rollback_errors.is_empty() {
                String::new()
            } else {
                crate::trf!(
                    "；回滚未完成：{}",
                    "; rollback incomplete: {}",
                    rollback_errors.join(crate::tr_msg("；", "; "))
                )
            };
            return Err(crate::trf!(
                "关闭系统代理失败：{error}{rollback}",
                "Failed to disable system proxy: {error}{rollback}"
            ));
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    /// #458：单服务当前设置是否仍由 Crossbow 持有——三类端点都指向
    /// 127.0.0.1:{port}，且 Windows 侧无 PAC/自动探测被第三方写入。
    pub(super) fn service_owned_by_crossbow(current: &ServiceSnapshot, port: u16) -> bool {
        fn endpoint_owned(endpoint: &Option<ProxyEndpoint>, port: u16) -> bool {
            endpoint
                .as_ref()
                .is_some_and(|ep| ep.host == "127.0.0.1" && ep.port == port)
        }
        let endpoints_owned = endpoint_owned(&current.web, port)
            && endpoint_owned(&current.secure, port)
            && endpoint_owned(&current.socks, port);
        #[cfg(windows)]
        {
            endpoints_owned
                && current.windows.as_ref().is_none_or(|config| {
                    config.pac_url.is_empty()
                        && config.flags & windows::PROXY_TYPE_AUTO_PROXY_URL == 0
                        && config.flags & windows::PROXY_TYPE_AUTO_DETECT == 0
                })
        }
        #[cfg(not(windows))]
        {
            endpoints_owned
        }
    }

    pub(super) fn service_untouched_since_suspend(
        current: &ServiceSnapshot,
        suspended_from: Option<&WindowsProxyConfig>,
    ) -> bool {
        if let Some(config) = &current.windows {
            // WinInet suspends the flags and retains the inactive server and PAC values.
            const WININET_DIRECT_ONLY: u32 = 1; // PROXY_TYPE_DIRECT
            return config.flags == WININET_DIRECT_ONLY
                && suspended_from.is_none_or(|before| {
                    config.server == before.server
                        && config.pac_url == before.pac_url
                        && config.bypass == before.bypass
                });
        }
        current.web.is_none() && current.secure.is_none() && current.socks.is_none()
    }

    /// #458：恢复前按服务归属核对。仍归 Crossbow 的服务按快照还原；
    /// 已被其他客户端接管的跳过（其当前配置即最新事实，旧快照已过期）。
    /// 返回 (还原的服务数, 跳过的服务名)。restore 失败即传播错误，
    /// 调用方保留 journal 供重试。
    pub(super) fn restore_owned_services(
        &self,
        snapshot: &BTreeMap<String, ServiceSnapshot>,
        port: u16,
    ) -> Result<(usize, Vec<String>), String> {
        let mut restored = 0usize;
        let mut skipped = Vec::new();
        for (service, snapshot_before) in snapshot {
            let current = self.backend.service_snapshot(service)?;
            if !Self::service_owned_by_crossbow(&current, port) {
                skipped.push(service.clone());
                continue;
            }
            self.backend.restore_service(service, snapshot_before)?;
            restored += 1;
        }
        Ok((restored, skipped))
    }

    /// 还原代理设置：优先按 journal 里的原设置快照逐服务恢复；无快照（老格式
    /// 或快照失败）退回全量关闭。幂等，用于退出兜底。
    pub fn disable(&self) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.disable_locked()
    }

    /// 已持有代理操作锁的内部实现。
    pub(super) fn disable_locked(&self) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        let journal = self.read_journal();
        if self.journal_path.exists() && journal.is_none() {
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
            // Crossbow does not own the current proxy. In particular, exiting
            // while TUN is active must not clear another client's settings.
            return Ok(());
        }
        // #458：恢复前按服务归属核对——其他客户端接管的服务跳过还原，
        // 其当前配置就是最新事实；快照在此之后已过期。无快照可还原时
        // （v1 旧格式 / 快照缺失 / 无 journal）：能确定归属端口则只关闭
        // 归属服务；无法确定时退回全量关闭（v1 既有兜底，避免残留代理
        // 指向已退出的实例悬空）。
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
                self.restore_owned_services(&journal.snapshot, owned_port)?;
                Ok(())
            }
            other => {
                let owned_port = other
                    .and_then(|j| (j.port != 0).then_some(j.port))
                    .or_else(|| *self.state.lock().unwrap_or_else(|e| e.into_inner()));
                let services = self.backend.list_services()?;
                let mut errors = Vec::new();
                match owned_port {
                    Some(port) => {
                        for service in &services {
                            let Ok(current) = self.backend.service_snapshot(service) else {
                                continue;
                            };
                            if !Self::service_owned_by_crossbow(&current, port) {
                                continue;
                            }
                            if let Err(error) = self.backend.disable_service(service) {
                                errors.push(format!("{service}: {error}"));
                            }
                        }
                    }
                    None => {
                        if let Err(error) = self.backend.disable_services(&services) {
                            errors.push(error);
                        }
                    }
                }
                if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors.join("; "))
                }
            }
        };
        // 失败时保留恢复记录和内存状态，后续可重试。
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
}
