//! 系统代理诊断、部分状态自愈与 journal 持久化恢复。

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use super::*;

impl<B: SysProxyBackend> SysProxyManager<B> {
    /// Diagnostic reads fail closed if any service cannot be inspected.
    pub(crate) fn inspect(&self, port: u16) -> Result<ProxyInspection, String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        self.inspect_locked(port)
    }

    pub(super) fn endpoint_matches_crossbow(endpoint: &Option<ProxyEndpoint>, port: u16) -> bool {
        endpoint
            .as_ref()
            .is_some_and(|ep| ep.host == "127.0.0.1" && ep.port == port)
    }

    fn inspect_locked(&self, port: u16) -> Result<ProxyInspection, String> {
        let services = self.backend.list_services()?;
        if services.is_empty() {
            return Err(crate::tr_msg(
                "未找到可检查的网络服务",
                "No network services found to inspect",
            )
            .into());
        }
        let optional = self.backend.optional_services().unwrap_or_default();
        let has_required = services.iter().any(|service| !optional.contains(service));
        let mut owned = Vec::new();
        let mut partial = Vec::new();
        let mut missing = Vec::new();
        let mut auto_proxy_services = Vec::new();
        let mut foreign_services = Vec::new();
        let mut required_correct = [true; 3];
        let mut any_foreign_slot = [false; 3];
        for service in &services {
            let is_optional = has_required && optional.contains(service);
            let snapshot = self.backend.service_snapshot(service)?;
            let automatic = self.backend.uses_automatic_proxy(service, &snapshot)?;
            let slots = [&snapshot.web, &snapshot.secure, &snapshot.socks];
            let own_count = slots
                .iter()
                .filter(|endpoint| Self::endpoint_matches_crossbow(endpoint, port))
                .count();
            for i in 0..3 {
                if slots[i].is_some() && !Self::endpoint_matches_crossbow(slots[i], port) {
                    any_foreign_slot[i] = true;
                }
                if !is_optional {
                    required_correct[i] &= Self::endpoint_matches_crossbow(slots[i], port);
                }
            }
            let has_foreign_manual =
                slots.iter().any(|endpoint| {
                    endpoint.is_some() && !Self::endpoint_matches_crossbow(endpoint, port)
                }) || (!Self::proxy_is_disabled(&snapshot) && own_count == 0 && !automatic);
            if automatic {
                auto_proxy_services.push(service.clone());
            }
            if has_foreign_manual {
                foreign_services.push(service.clone());
            }
            if automatic || has_foreign_manual {
                continue;
            }
            if Self::service_owned_by_crossbow(&snapshot, port) {
                owned.push(service.clone());
            } else if own_count > 0 {
                partial.push(service.clone());
            } else if !is_optional {
                missing.push(service.clone());
            }
        }
        Ok(
            if !auto_proxy_services.is_empty() || !foreign_services.is_empty() {
                ProxyInspection::Mismatch {
                    http: required_correct[0] && !any_foreign_slot[0],
                    https: required_correct[1] && !any_foreign_slot[1],
                    socks: required_correct[2] && !any_foreign_slot[2],
                    auto_proxy_services,
                    foreign_services,
                }
            } else if owned.is_empty() && partial.is_empty() {
                ProxyInspection::Off
            } else if partial.is_empty() && missing.is_empty() {
                ProxyInspection::Configured
            } else {
                ProxyInspection::PartialOwn {
                    owned,
                    partial,
                    missing,
                }
            },
        )
    }

    pub(super) fn proxy_is_disabled(snapshot: &ServiceSnapshot) -> bool {
        const MANUAL_OR_AUTOMATIC_PROXY: u32 = 2 | 4 | 8;
        snapshot.web.is_none()
            && snapshot.secure.is_none()
            && snapshot.socks.is_none()
            && snapshot
                .windows
                .as_ref()
                .is_none_or(|config| config.flags & MANUAL_OR_AUTOMATIC_PROXY == 0)
    }

    /// A stale diagnostic can never toggle off a valid proxy or overwrite another client.
    pub(crate) fn enable_from_diagnosis(&self, port: u16) -> Result<(), String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_active()?;
        match self.inspect_locked(port)? {
            ProxyInspection::Configured => Ok(()),
            ProxyInspection::Off => self.enable_locked(port, true),
            ProxyInspection::PartialOwn { owned, partial, .. } => {
                self.repair_partial_own_enable_locked(port, &owned, &partial)
            }
            ProxyInspection::Mismatch { .. } => Err(crate::tr_msg(
                "代理设置已变化，请检查系统代理归属后重新诊断",
                "Proxy settings changed; check system proxy ownership and diagnose again",
            )
            .into()),
        }
    }

    fn repair_partial_own_enable_locked(
        &self,
        port: u16,
        owned: &[String],
        partial: &[String],
    ) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        if self.journal_path.exists() {
            let previous_journal = std::fs::read(&self.journal_path).ok();
            let mut journal = self.read_journal().ok_or(crate::tr_msg(
                "系统代理恢复日志无法读取，未覆盖现有代理设置",
                "System proxy recovery journal could not be read; existing proxy settings left intact",
            ))?;
            if journal.port == port && !journal.snapshot.is_empty() {
                let all_services = self.backend.list_services()?;
                let services = self.target_services_for_enable(&all_services);
                let stale_optional: Vec<String> = partial
                    .iter()
                    .filter(|svc| !services.contains(svc))
                    .cloned()
                    .collect();
                let mut rollback_current = BTreeMap::new();
                for svc in &services {
                    let current = self.backend.service_snapshot(svc)?;
                    rollback_current.insert(svc.clone(), current.clone());
                    journal
                        .snapshot
                        .entry(svc.clone())
                        .or_insert_with(|| Self::strip_own_endpoints(&current, port));
                }
                for svc in &stale_optional {
                    rollback_current.insert(svc.clone(), self.backend.service_snapshot(svc)?);
                }
                self.write_journal(port, &journal.snapshot)?;
                let extra_bypass = self.bypass_entries();
                if let Err(error) = self
                    .backend
                    .enable_services(&services, port, &extra_bypass)
                    .and_then(|()| {
                        if stale_optional.is_empty() {
                            Ok(())
                        } else {
                            self.backend.disable_services(&stale_optional)
                        }
                    })
                    .and_then(|()| self.ensure_active())
                {
                    let mut rollback_errors: Vec<_> = self
                        .backend
                        .restore_services(&rollback_current)
                        .err()
                        .into_iter()
                        .collect();
                    if rollback_errors.is_empty() {
                        if let Some(bytes) = previous_journal {
                            if let Err(restore_err) =
                                crate::platform::fs_perms::write_private(&self.journal_path, &bytes)
                            {
                                rollback_errors.push(crate::trf!(
                                    "恢复代理日志失败: {restore_err}",
                                    "Failed to restore recovery journal: {restore_err}"
                                ));
                            }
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
                return Ok(());
            }
            let mut own_active = owned.to_vec();
            own_active.extend(partial.iter().cloned());
            if !own_active.is_empty() {
                self.backend.disable_services(&own_active)?;
            }
            if let Err(error) = std::fs::remove_file(&self.journal_path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(crate::trf!(
                        "清理系统代理恢复日志失败：{error}",
                        "Failed to clean up system proxy recovery journal: {error}"
                    ));
                }
            }
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return self.enable_locked(port, true);
        }
        let mut own_active = owned.to_vec();
        own_active.extend(partial.iter().cloned());
        if !own_active.is_empty() {
            self.backend.disable_services(&own_active)?;
        }
        self.enable_locked(port, true)
    }

    pub(crate) fn disable_from_diagnosis(
        &self,
        port: u16,
        tun_enabled: bool,
    ) -> Result<(), String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_active()?;
        match self.inspect_locked(port)? {
            ProxyInspection::Off => {
                let state_enabled = self
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some();
                if tun_enabled {
                    if state_enabled {
                        self.disable_during_tun_locked()?;
                    } else if self.journal_path.exists() {
                        self.clear_partial_own_locked(port, true, &[], &[])?;
                    }
                } else if state_enabled || self.journal_path.exists() {
                    self.disable_locked()?;
                }
                Ok(())
            }
            ProxyInspection::PartialOwn { owned, partial, .. } => {
                self.clear_partial_own_locked(port, tun_enabled, &owned, &partial)
            }
            ProxyInspection::Configured | ProxyInspection::Mismatch { .. } => Err(crate::tr_msg(
                "代理设置已变化，请检查系统代理归属后重新诊断",
                "Proxy settings changed; check system proxy ownership and diagnose again",
            )
            .into()),
        }
    }

    fn clear_partial_own_locked(
        &self,
        port: u16,
        tun_enabled: bool,
        owned: &[String],
        partial: &[String],
    ) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        let mut own_active = owned.to_vec();
        own_active.extend(partial.iter().cloned());
        if tun_enabled {
            if self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
            {
                return self.disable_during_tun_locked();
            }
            let tun_journal = self.tun_journal_path();
            let journal = if self.journal_path.exists() {
                Some(self.read_journal().ok_or(crate::tr_msg(
                    "系统代理恢复日志无法读取，未覆盖现有代理设置",
                    "System proxy recovery journal could not be read; existing proxy settings left intact",
                ))?)
            } else {
                None
            };
            let mut current = BTreeMap::new();
            for service in &own_active {
                current.insert(service.clone(), self.backend.service_snapshot(service)?);
            }
            let mut created_tun_journal = false;
            if let Some(journal) = journal {
                if !tun_journal.exists()
                    && journal
                        .snapshot
                        .values()
                        .any(|snap| !Self::proxy_is_disabled(snap))
                {
                    let mut windows_suspended_from = BTreeMap::new();
                    for (service, snapshot) in &current {
                        if let Some(config) = &snapshot.windows {
                            windows_suspended_from.insert(service.clone(), config.clone());
                        }
                    }
                    for service in journal.snapshot.keys() {
                        if !current.contains_key(service) {
                            if let Some(config) = self.backend.service_snapshot(service)?.windows {
                                windows_suspended_from.insert(service.clone(), config);
                            }
                        }
                    }
                    let suspended = SuspendedSysProxy {
                        snapshot: journal.snapshot,
                        journal: None,
                        enabled_port: None,
                        windows_suspended_from,
                    };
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
                    created_tun_journal = true;
                }
            }
            let result = if own_active.is_empty() {
                Ok(())
            } else {
                self.backend.disable_services(&own_active)
            }
            .and_then(|()| match std::fs::remove_file(&self.journal_path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(crate::trf!(
                    "清理系统代理恢复日志失败：{error}",
                    "Failed to clean up system proxy recovery journal: {error}"
                )),
            });
            if let Err(error) = result {
                let mut rollback_errors: Vec<_> = if current.is_empty() {
                    Vec::new()
                } else {
                    self.backend
                        .restore_services(&current)
                        .err()
                        .into_iter()
                        .collect()
                };
                if created_tun_journal && rollback_errors.is_empty() {
                    if let Err(remove_err) = std::fs::remove_file(&tun_journal) {
                        if remove_err.kind() != std::io::ErrorKind::NotFound {
                            rollback_errors.push(crate::trf!(
                                "清理 TUN 代理恢复日志失败：{remove_err}",
                                "Failed to clean up TUN proxy recovery journal: {remove_err}"
                            ));
                        }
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
            return Ok(());
        }
        let state_enabled = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if state_enabled || self.journal_path.exists() {
            let journal = if self.journal_path.exists() {
                Some(self.read_journal().ok_or(crate::tr_msg(
                    "系统代理恢复日志无法读取，未覆盖现有代理设置",
                    "System proxy recovery journal could not be read; existing proxy settings left intact",
                ))?)
            } else {
                None
            };
            if let Some(journal) = journal.as_ref().filter(|j| j.port == port) {
                let partial_restore: BTreeMap<String, ServiceSnapshot> = partial
                    .iter()
                    .filter_map(|svc| {
                        journal
                            .snapshot
                            .get(svc)
                            .map(|snap| (svc.clone(), snap.clone()))
                    })
                    .collect();
                if !partial_restore.is_empty() {
                    self.backend.restore_services(&partial_restore)?;
                }
            }
            self.disable_locked()?;
            let mut remaining = Vec::new();
            for svc in &own_active {
                let current = self.backend.service_snapshot(svc)?;
                let slots = [&current.web, &current.secure, &current.socks];
                let has_own = slots
                    .iter()
                    .any(|ep| Self::endpoint_matches_crossbow(ep, port));
                let has_foreign = slots
                    .iter()
                    .any(|ep| ep.is_some() && !Self::endpoint_matches_crossbow(ep, port))
                    || self.backend.uses_automatic_proxy(svc, &current)?;
                if has_own && !has_foreign {
                    remaining.push(svc.clone());
                }
            }
            if !remaining.is_empty() {
                self.backend.disable_services(&remaining)?;
            }
            return Ok(());
        }
        if !own_active.is_empty() {
            self.backend.disable_services(&own_active)?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn external_endpoints(&self) -> Vec<(String, ProxyEndpoint)> {
        let mut out = Vec::new();
        if let Ok(services) = self.backend.list_services() {
            for service in &services {
                if let Ok(snapshot) = self.backend.service_snapshot(service) {
                    out.extend(
                        [snapshot.web, snapshot.secure, snapshot.socks]
                            .into_iter()
                            .flatten()
                            .map(|endpoint| (service.clone(), endpoint)),
                    );
                }
            }
        }
        out
    }

    /// 正在交接系统代理时，不发布跨越交接边界的诊断结果。
    #[cfg(target_os = "macos")]
    pub(crate) fn observation_ready(&self) -> bool {
        self.operation.try_lock().is_ok()
    }

    pub fn status(&self) -> SysProxyStatus {
        match *self.state.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(port) => SysProxyStatus {
                enabled: true,
                port,
            },
            None => SysProxyStatus {
                enabled: false,
                port: 0,
            },
        }
    }

    /// 收养场景：轻量交接退出时系统代理保持开启（journal 留存），
    /// 本次启动若内核被成功收养，则从 journal 恢复内存状态而不是还原设置。
    /// 返回收养的端口。
    pub fn adopt_from_journal(&self) -> Option<u16> {
        let j = self.read_journal()?;
        if j.port == 0 {
            return None; // v1 兼容格式无端口信息，走 recover_stale 路径
        }
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(j.port);
        Some(j.port)
    }

    /// 启动时兜底：上次会话残留的开启状态 → 还原原设置。返回是否发生了还原。
    pub fn recover_stale(&self) -> bool {
        if !self.journal_path.exists() {
            return false;
        }
        if let Err(error) = self.disable() {
            eprintln!("sysproxy stale recovery failed: {error}");
            false
        } else {
            true
        }
    }

    pub(super) fn read_journal(&self) -> Option<Journal> {
        let raw = std::fs::read_to_string(&self.journal_path).ok()?;
        // 兼容 v1（enabled+port，无 snapshot）：退化到全量关闭路径。
        if let Ok(j) = serde_json::from_str::<Journal>(&raw) {
            return Some(j);
        }
        serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .map(|_| Journal {
                port: 0,
                snapshot: BTreeMap::new(),
            })
    }

    pub(super) fn write_journal(
        &self,
        port: u16,
        snapshot: &BTreeMap<String, ServiceSnapshot>,
    ) -> Result<(), String> {
        let j = Journal {
            port,
            snapshot: snapshot.clone(),
        };
        if let Some(parent) = self.journal_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                crate::trf!(
                    "创建代理恢复目录失败: {e}",
                    "Failed to create proxy recovery directory: {e}"
                )
            })?;
        }
        crate::platform::fs_perms::write_private(
            &self.journal_path,
            &serde_json::to_vec(&j).map_err(|e| {
                crate::trf!(
                    "序列化代理恢复日志失败: {e}",
                    "Failed to serialize proxy recovery journal: {e}"
                )
            })?,
        )
        .map_err(|e| {
            crate::trf!(
                "写入代理恢复日志失败: {e}",
                "Failed to write proxy recovery journal: {e}"
            )
        })
    }
}
