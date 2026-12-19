//! 系统代理管理：按平台后端设置/还原系统级代理，带崩溃兜底 journal。
//!
//! 兜底思路（DESIGN §4.4 状态一致性守护）：开启成功后把状态写入 journal
//! 文件；正常关闭/退出时清除。若上次会话异常退出（journal 残留），本次启动
//! 先执行一次全量还原——保证「任何路径退出都不留脏系统代理」。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

use serde::{Deserialize, Serialize};

// 退出恢复（#519）校验快照端口存活用；exit_flow 反向依赖 sysproxy，
// 同 crate 内循环 use 可编译。
use crate::lifecycle::exit_flow::port_has_listener;

/// 与 TUN 开关共用操作锁，排队后重新读取开关，再执行只读检测。
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn check_external_proxy_for_tun(
    operation: &Mutex<()>,
    tun_enabled: impl FnOnce() -> bool,
    detect: impl FnOnce() -> bool,
) -> bool {
    let _operation = operation.lock().unwrap_or_else(|error| error.into_inner());
    tun_enabled() && detect()
}

/// 同一次外部代理冲突只展示一次提示，恢复后才允许提示新冲突。
#[derive(Default)]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) struct ExternalProxyNotice(bool);

#[cfg_attr(target_os = "linux", allow(dead_code))]
impl ExternalProxyNotice {
    /// Some(true) 展示、Some(false) 解除，None 表示提示状态无需变化。
    pub(crate) fn update(&mut self, conflict: bool) -> Option<bool> {
        if self.0 == conflict {
            return None;
        }
        self.0 = conflict;
        Some(conflict)
    }
}

/// 默认绕过列表（本机/局域网直连）。
#[cfg(target_os = "macos")]
const BYPASS_DOMAINS: &[&str] = &[
    "127.0.0.1",
    "localhost",
    "192.168.0.0/16",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "*.local",
    "*.crashlytics.com",
];

pub trait SysProxyBackend: Send + Sync {
    /// 枚举可设置代理的网络服务。
    fn list_services(&self) -> Result<Vec<String>, String>;
    /// Non-physical VPN/tunnel services (e.g. macOS NetworkExtension services
    /// with empty `Device:` such as Tailscale, or `utun*`/`ppp*`/`ipsec*`).
    /// Untouched (proxy-off) optional services are not required to hold Crossbow
    /// proxy endpoints and are skipped when enabling Crossbow's system proxy;
    /// if they DO carry an active proxy/PAC/WPAD, they are still inspected and
    /// surfaced as conflicts.
    fn optional_services(&self) -> Result<BTreeSet<String>, String> {
        Ok(BTreeSet::new())
    }
    /// 为单个服务开启代理（HTTP/HTTPS/SOCKS → 127.0.0.1:port + bypass）。
    fn enable_service(
        &self,
        service: &str,
        port: u16,
        extra_bypass: &[String],
    ) -> Result<(), String>;
    /// 为单个服务全量关闭三类代理（无快照时的兜底路径）。
    fn disable_service(&self, service: &str) -> Result<(), String>;
    /// 读取单个服务当前的三类代理设置（开启前快照用）。
    fn service_snapshot(&self, service: &str) -> Result<ServiceSnapshot, String>;
    /// Active PAC/WPAD is a separate path from the manual proxy endpoints.
    fn uses_automatic_proxy(&self, _: &str, snapshot: &ServiceSnapshot) -> Result<bool, String> {
        const AUTO_PROXY_URL_OR_DETECT: u32 = 4 | 8;
        Ok(snapshot
            .windows
            .as_ref()
            .is_some_and(|config| config.flags & AUTO_PROXY_URL_OR_DETECT != 0))
    }
    /// 只读检测单个服务是否存在任何活跃手动代理或自动代理（PAC / WPAD）。
    /// 平台后端可覆写以跳过绕过域名等无关查询、避免重复子进程调用。
    fn service_has_active_proxy(&self, service: &str) -> Result<bool, String> {
        let snapshot = self.service_snapshot(service)?;
        if snapshot.web.is_some() || snapshot.secure.is_some() || snapshot.socks.is_some() {
            return Ok(true);
        }
        self.uses_automatic_proxy(service, &snapshot)
    }
    /// 按快照还原单个服务设置。
    fn restore_service(&self, service: &str, snap: &ServiceSnapshot) -> Result<(), String>;

    /// 自动恢复绝不走交互授权入口。默认拒绝，平台/测试后端须显式实现。
    #[cfg(any(target_os = "macos", test))]
    fn enable_service_unattended(&self, _: &str, _: u16, _: &[String]) -> Result<(), String> {
        Err(crate::tr_msg(
            "后台系统代理恢复需要手动授权",
            "Background system proxy recovery requires manual authorization",
        )
        .into())
    }
    fn restore_service_unattended(&self, _: &str, _: &ServiceSnapshot) -> Result<(), String> {
        Err(crate::tr_msg(
            "后台系统代理恢复需要手动授权",
            "Background system proxy recovery requires manual authorization",
        )
        .into())
    }
    #[cfg(any(target_os = "macos", test))]
    fn disable_service_unattended(&self, _: &str) -> Result<(), String> {
        Err(crate::tr_msg(
            "后台系统代理关闭需要手动授权",
            "Disabling system proxy in the background requires manual authorization",
        )
        .into())
    }

    /// 交互授权后端在后台变更前预检，其他平台无需管理员弹窗。
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    fn restoration_requires_authorization(
        &self,
        _: &BTreeMap<String, ServiceSnapshot>,
    ) -> Result<bool, String> {
        Ok(false)
    }

    /// 一次开启全部服务；平台后端可合并管理员授权。
    fn enable_services(
        &self,
        services: &[String],
        port: u16,
        extra_bypass: &[String],
    ) -> Result<(), String> {
        for service in services {
            self.enable_service(service, port, extra_bypass)
                .map_err(|error| format!("{service}: {error}"))?;
        }
        Ok(())
    }

    /// 尽力关闭全部服务，汇总错误以保留恢复记录。
    fn disable_services(&self, services: &[String]) -> Result<(), String> {
        let errors: Vec<_> = services
            .iter()
            .filter_map(|service| {
                self.disable_service(service)
                    .err()
                    .map(|error| format!("{service}: {error}"))
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("；"))
        }
    }

    /// 尽力恢复全部快照，单个服务失败不阻止其他服务恢复。
    fn restore_services(
        &self,
        snapshots: &BTreeMap<String, ServiceSnapshot>,
    ) -> Result<(), String> {
        let errors: Vec<_> = snapshots
            .iter()
            .filter_map(|(service, snapshot)| {
                self.restore_service(service, snapshot)
                    .err()
                    .map(|error| format!("{service}: {error}"))
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("；"))
        }
    }
}

#[cfg(target_os = "macos")]
#[path = "sysproxy_macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::NetworkSetup;

#[cfg(windows)]
#[path = "sysproxy_windows.rs"]
mod windows;
#[cfg(windows)]
pub use windows::WinInet;

/// 非 macOS 且非 Windows 平台桩：保持编译通过。
#[cfg(not(any(target_os = "macos", windows)))]
pub struct UnsupportedBackend;

#[cfg(not(any(target_os = "macos", windows)))]
impl SysProxyBackend for UnsupportedBackend {
    fn list_services(&self) -> Result<Vec<String>, String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn enable_service(&self, _: &str, _: u16, _: &[String]) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn disable_service(&self, _: &str) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn service_snapshot(&self, _: &str) -> Result<ServiceSnapshot, String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn restore_service(&self, _: &str, _: &ServiceSnapshot) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
}

#[cfg(target_os = "macos")]
pub(crate) type PlatformBackend = NetworkSetup;
#[cfg(windows)]
pub(crate) type PlatformBackend = WinInet;
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) type PlatformBackend = UnsupportedBackend;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SysProxyStatus {
    pub enabled: bool,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProxyInspection {
    Off,
    Configured,
    PartialOwn {
        owned: Vec<String>,
        partial: Vec<String>,
        missing: Vec<String>,
    },
    Mismatch {
        http: bool,
        https: bool,
        socks: bool,
        auto_proxy_services: Vec<String>,
        foreign_services: Vec<String>,
    },
}

/// 单个代理槽位的原设置（HTTP/HTTPS/SOCKS 各一）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyEndpoint {
    pub host: String,
    pub port: u16,
}

/// Preserve Windows per-connection settings verbatim, including PAC/WPAD.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsProxyConfig {
    pub flags: u32,
    pub server: String,
    pub bypass: String,
    pub pac_url: String,
}

#[cfg(any(windows, test))]
impl WindowsProxyConfig {
    pub fn endpoint(&self, protocol: &str) -> Option<ProxyEndpoint> {
        if self.flags & 2 == 0 {
            return None;
        } // PROXY_TYPE_PROXY
        let raw = if self.server.contains('=') {
            self.server
                .split(';')
                .filter_map(|entry| entry.trim().split_once('='))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case(protocol))?
                .1
        } else {
            &self.server
        };
        let (host, port) = raw.trim().rsplit_once(':')?;
        Some(ProxyEndpoint {
            host: host.trim().trim_matches(['[', ']']).to_string(),
            port: port.parse().ok()?,
        })
    }
}

/// 一个网络服务的代理设置快照；None = 该槽位原本关闭。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<WindowsProxyConfig>,
    pub web: Option<ProxyEndpoint>,
    pub secure: Option<ProxyEndpoint>,
    pub socks: Option<ProxyEndpoint>,
    /// Windows：ProxyOverride 原文；macOS：逐行保存的绕过域名。
    #[serde(default)]
    pub bypass: Option<String>,
}

/// 当前主服务的所有槽位与自动代理共同决定归属；未知/读取失败由 Result 保留。
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryProxyState {
    Owned,
    Missing,
    Foreign,
}

/// journal v2：开启前的原设置快照，disable 时优先还原快照（保住第三方客户端
/// 的配置），无快照才退回全量关闭。
#[derive(Debug, Serialize, Deserialize)]
struct Journal {
    port: u16,
    snapshot: BTreeMap<String, ServiceSnapshot>,
}

pub struct SysProxyManager<B: SysProxyBackend = PlatformBackend> {
    backend: B,
    // 只串行化代理操作，不持锁调用内核或主线程，避免退出时跨线程死锁。
    operation: Mutex<()>,
    shutting_down: AtomicBool,
    /// Some(port) = 已开启。
    state: Mutex<Option<u16>>,
    /// 用户自定义系统代理绕过列表（合并在平台内置列表之后）。
    bypass: Mutex<Vec<String>>,
    journal_path: PathBuf,
}

/// The exact system proxy state before TUN took ownership of routing. Persisted
/// until TUN is disabled so a restart or failed startup can restore it.
#[derive(Serialize, Deserialize)]
pub(crate) struct SuspendedSysProxy {
    snapshot: BTreeMap<String, ServiceSnapshot>,
    journal: Option<Vec<u8>>,
    enabled_port: Option<u16>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    windows_suspended_from: BTreeMap<String, WindowsProxyConfig>,
}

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
        let _operation = match self.operation.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        #[cfg(target_os = "macos")]
        {
            if let Err(error) = self.exit_restore_locked() {
                eprintln!("panic system proxy recovery failed: {error}");
            }
            if let Err(error) = self.recover_tun_without_core_unattended_locked() {
                eprintln!("panic TUN proxy recovery failed: {error}");
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Err(error) = self.disable_locked() {
                eprintln!("panic system proxy recovery failed: {error}");
            }
            if let Err(error) = self.recover_tun_without_core_locked() {
                eprintln!("panic TUN proxy recovery failed: {error}");
            }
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
        let result = self.disable_locked().and_then(|()| {
            if tun_enabled {
                self.recover_tun_without_core_locked()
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
    fn prepare_exit_unattended_locked(&self, tun_enabled: bool) -> Result<(), String> {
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
    fn prepare_exit_unattended_for_test(&self, tun_enabled: bool) -> Result<(), String> {
        self.begin_shutdown();
        let _operation = self
            .operation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.prepare_exit_unattended_locked(tun_enabled)
    }

    /// #519：快照写回前的死端口清理——127.0.0.1 目标端口已无监听时不写回
    /// 死端口（改为清空该槽位）；非本机目标不判死，按原样写回。
    fn exit_snapshot_target(snapshot: &ServiceSnapshot) -> ServiceSnapshot {
        let alive = |ep: &Option<ProxyEndpoint>| -> Option<ProxyEndpoint> {
            ep.as_ref()
                .filter(|e| e.host != "127.0.0.1" || port_has_listener(e.port))
                .cloned()
        };
        ServiceSnapshot {
            windows: snapshot.windows.clone(),
            web: alive(&snapshot.web),
            secure: alive(&snapshot.secure),
            socks: alive(&snapshot.socks),
            bypass: snapshot.bypass.clone(),
        }
    }

    /// 退出恢复的无人值守版本：复用后台恢复通道（restore/disable 的
    /// unattended 变体），不弹授权窗；快照端口已无监听时不写回死端口，
    /// 改为关闭接管；失败保留 journal，由下次启动的启动自愈兜底。
    /// 归属核对与 `disable_locked` 同源（#458）：第三方接管的服务跳过。
    #[cfg(any(target_os = "macos", test))]
    fn exit_restore_locked(&self) -> Result<(), String> {
        crate::diagnostics::fault_evidence::invalidate();
        let journal = self.read_journal();
        if self.journal_path.exists() && journal.is_none() {
            // 恢复日志损坏：无人值守不能盲改，保留日志交给启动自愈。
            eprintln!("system proxy recovery journal is unreadable; retaining it for next launch");
            return Ok(());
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
    fn ensure_active(&self) -> Result<(), String> {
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

    fn tun_journal_path(&self) -> PathBuf {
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

    fn bypass_entries(&self) -> Vec<String> {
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
    fn recovery_state_locked(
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

    fn target_services_for_enable(&self, services: &[String]) -> Vec<String> {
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

    fn strip_own_endpoints(snapshot: &ServiceSnapshot, port: u16) -> ServiceSnapshot {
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
    fn enable_locked(&self, port: u16, require_off: bool) -> Result<(), String> {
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
    fn enable_during_tun_locked(&self, port: u16) -> Result<(), String> {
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
    fn disable_during_tun_locked(&self) -> Result<(), String> {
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
    fn service_owned_by_crossbow(current: &ServiceSnapshot, port: u16) -> bool {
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

    fn service_untouched_since_suspend(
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
    fn restore_owned_services(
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
    fn disable_locked(&self) -> Result<(), String> {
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
    fn check_external_proxy_locked(&self) -> Result<bool, String> {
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

    fn ensure_unattended_tun_restore_locked(&self) -> Result<(), String> {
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
    fn suspend_for_tun_locked(&self) -> Result<SuspendedSysProxy, String> {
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
    fn restore_suspended_proxy_locked(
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
    fn restore_after_tun_locked(&self) -> Result<(), String> {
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
    fn recover_tun_without_core_locked(&self) -> Result<(), String> {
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
    fn recover_tun_without_core_unattended_locked(&self) -> Result<(), String> {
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

#[path = "sysproxy_recovery.rs"]
mod recovery;

/// 解析 `-listallnetworkservices` 输出：跳过说明行，跳过禁用（`*`）服务。
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_services(output: &str) -> Vec<String> {
    output
        .lines()
        .skip(1) // "An asterisk (*) denotes..."
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('*'))
        .map(str::to_string)
        .collect()
}

/// 解析 `-listnetworkserviceorder` 输出中的非物理/虚拟 VPN 服务（空设备名如 Tailscale，
/// 或 `utun*`/`ppp*`/`ipsec*`），避免与主网卡或物理桥接混淆。
#[cfg(any(target_os = "macos", test))]
fn parse_optional_vpn_services(output: &str) -> BTreeSet<String> {
    let mut optional = BTreeSet::new();
    let mut current_service: Option<String> = None;
    for line in output.lines().map(str::trim) {
        if line.starts_with("(*)") {
            current_service = None;
            continue;
        }
        if let Some(rest) = line.strip_prefix('(') {
            if let Some((number, name)) = rest.split_once(") ") {
                if number.parse::<usize>().is_ok() {
                    current_service = Some(name.trim().to_string());
                    continue;
                }
            }
        }
        if let Some(before_paren) = line.strip_suffix(')') {
            if let Some((_, device)) = before_paren.rsplit_once(", Device: ") {
                if let Some(service) = current_service.take() {
                    let device = device.trim();
                    if device.is_empty()
                        || device.starts_with("utun")
                        || device.starts_with("ppp")
                        || device.starts_with("ipsec")
                    {
                        optional.insert(service);
                    }
                }
            }
        }
    }
    optional
}

/// `networksetup -getproxybypassdomains` 在没有条目时输出一句说明，
/// 有条目时每行一个域名。空列表仍需作为快照保存，恢复时传入 Empty。
#[cfg(target_os = "macos")]
fn parse_bypass_domains(output: &str) -> Vec<String> {
    let lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    lines
        .filter(|line| {
            !line.starts_with("There aren't any bypass domains")
                && !line.starts_with("There are no bypass domains")
                && !line.starts_with("Domains bypassed by the proxy server:")
        })
        .map(str::to_string)
        .collect()
}

/// 解析 `-getwebproxy` 类输出为槽位设置；未启用返回 None。
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn parse_endpoint(output: &str) -> Option<ProxyEndpoint> {
    let mut enabled = false;
    let mut host = String::new();
    let mut port = 0u16;
    for line in output.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("Enabled:") {
            enabled = v.trim() == "Yes";
        } else if let Some(v) = line.strip_prefix("Server:") {
            host = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("Port:") {
            port = v.trim().parse().unwrap_or(0);
        }
    }
    (enabled && port > 0).then_some(ProxyEndpoint { host, port })
}

/// 解析 `-getwebproxy` 输出中的 Enabled 行。
#[cfg(any(target_os = "macos", test))]
fn parse_proxy_enabled(output: &str) -> bool {
    output.lines().any(|l| {
        let l = l.trim();
        l.starts_with("Enabled:") && l.ends_with("Yes")
    })
}

#[cfg(test)]
#[path = "sysproxy_tests.rs"]
mod tests;
