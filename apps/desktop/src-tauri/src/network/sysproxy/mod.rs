//! 系统代理管理：按平台后端设置/还原系统级代理，带崩溃兜底 journal。
//!
//! 兜底思路（DESIGN §4.4 状态一致性守护）：开启成功后把状态写入 journal
//! 文件；正常关闭/退出时清除。若上次会话异常退出（journal 残留），本次启动
//! 先执行一次全量还原——保证「任何路径退出都不留脏系统代理」。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Mutex};

use serde::{Deserialize, Serialize};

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
mod macos;
#[cfg(target_os = "macos")]
pub use macos::NetworkSetup;

#[cfg(windows)]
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
    fn restore_service_unattended(&self, _: &str, _: &ServiceSnapshot) -> Result<(), String> {
        Err("sysproxy: platform backend not implemented yet".into())
    }
    fn disable_service_unattended(&self, _: &str) -> Result<(), String> {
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

pub(super) const WININET_PROXY_TYPE_DIRECT: u32 = 1;
pub(super) const WININET_PROXY_TYPE_PROXY: u32 = 2;
pub(super) const WININET_PROXY_TYPE_AUTO_PROXY_URL: u32 = 4;
pub(super) const WININET_PROXY_TYPE_AUTO_DETECT: u32 = 8;

/// Preserve Windows per-connection settings verbatim, including PAC/WPAD.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsProxyConfig {
    pub flags: u32,
    pub server: String,
    pub bypass: String,
    pub pac_url: String,
}

impl WindowsProxyConfig {
    fn parse_host_port(raw: &str) -> Option<(String, u16)> {
        let trimmed = raw.trim();
        let addr = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
        let (host, port) = addr.rsplit_once(':')?;
        let host = host.trim().trim_matches(['[', ']']).to_string();
        let port = port.trim().parse().ok()?;
        Some((host, port))
    }

    pub(super) fn without_dead_loopback_proxies(
        &self,
        mut is_alive: impl FnMut(u16) -> bool,
    ) -> Self {
        if self.flags & WININET_PROXY_TYPE_PROXY == 0 {
            return self.clone();
        }
        let mut is_dead_loopback = |raw: &str| {
            Self::parse_host_port(raw)
                .is_some_and(|(host, port)| host == "127.0.0.1" && !is_alive(port))
        };
        let cleared = || Self {
            flags: (self.flags & !WININET_PROXY_TYPE_PROXY) | WININET_PROXY_TYPE_DIRECT,
            server: String::new(),
            bypass: self.bypass.clone(),
            pac_url: self.pac_url.clone(),
        };
        if self.server.contains('=') {
            let mut kept = Vec::new();
            let mut dropped_any = false;
            for segment in self.server.split(';') {
                let entry = segment.trim();
                if entry.is_empty() {
                    continue;
                }
                if let Some((_, addr)) = entry.split_once('=') {
                    if is_dead_loopback(addr) {
                        dropped_any = true;
                        continue;
                    }
                }
                kept.push(entry);
            }
            if !dropped_any {
                self.clone()
            } else if kept.is_empty() {
                cleared()
            } else {
                Self {
                    server: kept.join(";"),
                    ..self.clone()
                }
            }
        } else if is_dead_loopback(&self.server) {
            cleared()
        } else {
            self.clone()
        }
    }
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

mod enable_disable;
mod exit_restore;
#[cfg(any(target_os = "macos", test))]
mod parsers;
mod recovery;
mod tun_bridge;

#[cfg(any(target_os = "macos", test))]
use parsers::*;

#[cfg(test)]
mod tests;
