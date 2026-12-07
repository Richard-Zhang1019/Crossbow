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

/// macOS `networksetup` 实现。
#[cfg(target_os = "macos")]
pub struct NetworkSetup;

#[cfg(target_os = "macos")]
impl NetworkSetup {
    /// 只读命令无需提权，固定系统路径以避免 PATH 劫持。
    fn run(args: &[&str]) -> Result<String, String> {
        let out = std::process::Command::new("/usr/sbin/networksetup")
            .args(args)
            .output()
            .map_err(|e| format!("run networksetup: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "networksetup {}: {}",
                args.join(" "),
                Self::error_detail(&out)
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// 保留两条输出流与退出码，系统工具可能将错误写入 stdout。
    fn error_detail(out: &std::process::Output) -> String {
        crate::trf!(
            "{}\n{}\n退出状态：{}",
            "{}\n{}\nExit status: {}",
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim(),
            out.status
        )
        .trim()
        .to_string()
    }

    /// 将每个参数作为独立 shell 字面量，网卡名称和快照内容不可成为命令。
    fn command(args: &[&str]) -> String {
        std::iter::once("/usr/sbin/networksetup")
            .chain(args.iter().copied())
            .map(|arg| format!("'{}'", arg.replace('\'', "'\\''")))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// 原始 Enabled 位与端点都一致才可跳过恢复，避免漏掉已开启但端口无效的槽位。
    fn slot_matches(output: &str, expected: &Option<ProxyEndpoint>) -> bool {
        parse_proxy_enabled(output) == expected.is_some() && parse_endpoint(output) == *expected
    }

    /// 任一槽位只要显示 Enabled: Yes（即使 Port: 0）或解析出端点即视为活跃代理。
    fn parse_slot_active(output: &str) -> bool {
        parse_proxy_enabled(output) || parse_endpoint(output).is_some()
    }

    /// 按三类代理的真实开关位判断是否需要关闭。
    fn service_enabled(service: &str) -> Result<bool, String> {
        let mut enabled = false;
        for getter in [
            "-getwebproxy",
            "-getsecurewebproxy",
            "-getsocksfirewallproxy",
        ] {
            enabled |= parse_proxy_enabled(&Self::run(&[getter, service])?);
        }
        Ok(enabled)
    }

    /// 逐槽位和绕过列表核对快照，未提交的授权无需额外回滚授权。
    fn snapshot_matches(service: &str, snapshot: &ServiceSnapshot) -> Result<bool, String> {
        let mut matches = true;
        for (getter, expected) in [
            ("-getwebproxy", &snapshot.web),
            ("-getsecurewebproxy", &snapshot.secure),
            ("-getsocksfirewallproxy", &snapshot.socks),
        ] {
            matches &= Self::slot_matches(&Self::run(&[getter, service])?, expected);
        }
        if let Some(bypass) = &snapshot.bypass {
            matches &= parse_bypass_domains(&Self::run(&["-getproxybypassdomains", service])?)
                .join("\n")
                == *bypass;
        }
        Ok(matches)
    }

    /// 一次原生授权执行整批写入；恢复时尽力处理所有命令。
    fn batch_script(commands: &[String], restoring: bool) -> String {
        let mut script = String::from("exec 1>&2\n");
        if restoring {
            script.push_str("status=0\n");
            for command in commands {
                script.push_str(&format!("{command} || status=$?\n"));
            }
            script.push_str("exit \"$status\"");
        } else {
            script.push_str("set -e\n");
            script.push_str(&commands.join("\n"));
        }
        script
    }

    /// 使用当前进程已有权限，不调用 osascript、不提示授权。
    fn run_unattended(commands: &[String], restoring: bool) -> Result<(), String> {
        Self::run_unattended_until(commands, restoring, std::time::Duration::from_secs(10))
    }

    fn run_unattended_until(
        commands: &[String],
        restoring: bool,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        use std::io::{Read, Seek, SeekFrom};
        use std::os::unix::process::CommandExt;
        let output = tempfile::tempfile().map_err(|e| e.to_string())?;
        let mut reader = output.try_clone().map_err(|e| e.to_string())?;
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", &Self::batch_script(commands, restoring)])
            .process_group(0)
            .stdout(output.try_clone().map_err(|e| e.to_string())?)
            .stderr(output)
            .spawn()
            .map_err(|error| {
                crate::trf!(
                    "后台系统代理恢复失败：{error}",
                    "Background system proxy recovery failed: {error}"
                )
            })?;
        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Err(_) => break None,
                _ if std::time::Instant::now() >= deadline => break None,
                _ => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        };
        let Some(status) = status else {
            // SAFETY: 子进程由本函数创建独立进程组，杀死整组避免超时后迟到写入。
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            return Err(crate::tr_msg(
                "后台系统代理恢复超时，请手动重新开启系统代理",
                "Background system proxy recovery timed out; re-enable system proxy manually",
            )
            .into());
        };
        if status.success() {
            Ok(())
        } else {
            reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            let mut detail = String::new();
            reader
                .take(8192)
                .read_to_string(&mut detail)
                .map_err(|e| e.to_string())?;
            Err(crate::trf!(
                "请手动重新开启系统代理以授权恢复：{status} {detail}",
                "Re-enable system proxy manually to authorize recovery: {status} {detail}"
            ))
        }
    }

    /// 生成单个服务的开启命令，供整批执行与单服务调用共用。
    fn enable_commands(service: &str, port: u16, extra_bypass: &[String]) -> Vec<String> {
        let port = port.to_string();
        let mut commands: Vec<_> = [
            "-setwebproxy",
            "-setsecurewebproxy",
            "-setsocksfirewallproxy",
        ]
        .iter()
        .map(|setter| Self::command(&[setter, service, "127.0.0.1", &port]))
        .collect();
        let merged = crossbow_core::model::merge_bypass_domains(BYPASS_DOMAINS, extra_bypass);
        let mut bypass = vec!["-setproxybypassdomains", service];
        bypass.extend(merged.iter().map(String::as_str));
        commands.push(Self::command(&bypass));
        commands
    }

    /// 生成三个代理槽位的关闭命令。
    fn disable_commands(service: &str) -> Vec<String> {
        [
            "-setwebproxystate",
            "-setsecurewebproxystate",
            "-setsocksfirewallproxystate",
        ]
        .iter()
        .map(|setter| Self::command(&[setter, service, "off"]))
        .collect()
    }

    /// 按快照生成恢复命令，保留原代理端点与绕过列表。
    fn restore_commands(service: &str, snapshot: &ServiceSnapshot) -> Vec<String> {
        let mut commands = Vec::new();
        for (setter, state_setter, endpoint) in [
            ("-setwebproxy", "-setwebproxystate", &snapshot.web),
            (
                "-setsecurewebproxy",
                "-setsecurewebproxystate",
                &snapshot.secure,
            ),
            (
                "-setsocksfirewallproxy",
                "-setsocksfirewallproxystate",
                &snapshot.socks,
            ),
        ] {
            commands.push(match endpoint {
                Some(endpoint) => {
                    Self::command(&[setter, service, &endpoint.host, &endpoint.port.to_string()])
                }
                None => Self::command(&[state_setter, service, "off"]),
            });
        }
        if let Some(bypass) = &snapshot.bypass {
            let mut args = vec!["-setproxybypassdomains", service];
            args.extend(bypass.lines());
            if args.len() == 2 {
                args.push("Empty");
            }
            commands.push(Self::command(&args));
        }
        commands
    }
}

#[cfg(target_os = "macos")]
impl SysProxyBackend for NetworkSetup {
    fn enable_service_unattended(
        &self,
        service: &str,
        port: u16,
        extra_bypass: &[String],
    ) -> Result<(), String> {
        Self::run_unattended(&Self::enable_commands(service, port, extra_bypass), false)
    }
    fn restore_service_unattended(
        &self,
        service: &str,
        snapshot: &ServiceSnapshot,
    ) -> Result<(), String> {
        if Self::snapshot_matches(service, snapshot)? {
            return Ok(());
        }
        Self::run_unattended(&Self::restore_commands(service, snapshot), true)
    }
    fn disable_service_unattended(&self, service: &str) -> Result<(), String> {
        let enabled = Self::service_enabled(service)?;
        if !enabled {
            return Ok(());
        }
        Self::run_unattended(&Self::disable_commands(service), true)
    }
    fn restoration_requires_authorization(
        &self,
        snapshots: &BTreeMap<String, ServiceSnapshot>,
    ) -> Result<bool, String> {
        for (service, snapshot) in snapshots {
            if !Self::snapshot_matches(service, snapshot)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn list_services(&self) -> Result<Vec<String>, String> {
        let out = Self::run(&["-listallnetworkservices"])?;
        Ok(parse_services(&out))
    }

    fn optional_services(&self) -> Result<BTreeSet<String>, String> {
        let out = Self::run(&["-listnetworkserviceorder"])?;
        Ok(parse_optional_vpn_services(&out))
    }

    fn enable_service(
        &self,
        service: &str,
        port: u16,
        extra_bypass: &[String],
    ) -> Result<(), String> {
        self.enable_services(&[service.to_string()], port, extra_bypass)
    }

    fn disable_service(&self, service: &str) -> Result<(), String> {
        self.disable_services(&[service.to_string()])
    }

    fn enable_services(
        &self,
        services: &[String],
        port: u16,
        extra_bypass: &[String],
    ) -> Result<(), String> {
        let commands: Vec<_> = services
            .iter()
            .flat_map(|service| Self::enable_commands(service, port, extra_bypass))
            .collect();
        // #526：管理员用户免 sudo 的 networksetup 写可用（实测 exit 0），
        // 开关不再走 osascript 提权弹窗；失败走既有错误路径。
        Self::run_unattended(&commands, false)
    }

    fn disable_services(&self, services: &[String]) -> Result<(), String> {
        let mut commands = Vec::new();
        let mut errors = Vec::new();
        for service in services {
            let enabled = match Self::service_enabled(service) {
                Ok(enabled) => enabled,
                Err(error) => {
                    errors.push(format!("{service}: {error}"));
                    continue;
                }
            };
            if enabled {
                commands.extend(Self::disable_commands(service));
            }
        }
        // #526：关闭同走无人值守通道（原 run_batch 的提权弹窗移除）。
        if let Err(error) = Self::run_unattended(&commands, true) {
            errors.push(error);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("；"))
        }
    }

    fn restore_services(
        &self,
        snapshots: &BTreeMap<String, ServiceSnapshot>,
    ) -> Result<(), String> {
        let mut commands = Vec::new();
        let mut errors = Vec::new();
        let mut changed = Vec::new();
        for (service, snapshot) in snapshots {
            // 取消授权没有写入；相同状态直接跳过，回滚不再重复弹授权窗口。
            let matches = match Self::snapshot_matches(service, snapshot) {
                Ok(matches) => matches,
                Err(error) => {
                    errors.push(format!("{service}: {error}"));
                    continue;
                }
            };
            if !matches {
                commands.extend(Self::restore_commands(service, snapshot));
                changed.push((service, snapshot));
            }
        }
        // #526：还原走无人值守通道（快照不匹配跳过的预检保留）。
        if let Err(error) = Self::run_unattended(&commands, true) {
            errors.push(error);
        } else {
            for (service, snapshot) in changed {
                match Self::snapshot_matches(service, snapshot) {
                    Ok(true) => {}
                    Ok(false) => errors.push(crate::trf!(
                        "{service}: 系统代理恢复结果与快照不一致",
                        "{service}: system proxy restore did not match saved snapshot"
                    )),
                    Err(error) => errors.push(format!("{service}: {error}")),
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(crate::tr_msg("；", "; ")))
        }
    }

    fn service_snapshot(&self, service: &str) -> Result<ServiceSnapshot, String> {
        Ok(ServiceSnapshot {
            windows: None,
            web: parse_endpoint(&Self::run(&["-getwebproxy", service])?),
            secure: parse_endpoint(&Self::run(&["-getsecurewebproxy", service])?),
            socks: parse_endpoint(&Self::run(&["-getsocksfirewallproxy", service])?),
            bypass: Some(
                parse_bypass_domains(&Self::run(&["-getproxybypassdomains", service])?).join("\n"),
            ),
        })
    }

    fn uses_automatic_proxy(
        &self,
        service: &str,
        snapshot: &ServiceSnapshot,
    ) -> Result<bool, String> {
        let pac = Self::run(&["-getautoproxyurl", service])?;
        let discovery = Self::run(&["-getproxyautodiscovery", service])?;
        let discovery = discovery
            .lines()
            .find_map(|line| line.trim().strip_prefix("Auto Proxy Discovery: "))
            .ok_or_else(|| {
                crate::tr_msg(
                    "无法读取自动代理发现状态",
                    "Failed to read auto proxy discovery state",
                )
            })?;
        if snapshot.web.is_none()
            && snapshot.secure.is_none()
            && snapshot.socks.is_none()
            && Self::service_enabled(service)?
        {
            return Err(crate::tr_msg(
                "已开启的系统代理端点无法读取",
                "Enabled system proxy endpoints could not be read",
            )
            .into());
        }
        Ok(parse_proxy_enabled(&pac) || discovery.eq_ignore_ascii_case("On"))
    }

    fn service_has_active_proxy(&self, service: &str) -> Result<bool, String> {
        for getter in [
            "-getwebproxy",
            "-getsecurewebproxy",
            "-getsocksfirewallproxy",
        ] {
            if Self::parse_slot_active(&Self::run(&[getter, service])?) {
                return Ok(true);
            }
        }
        let pac = Self::run(&["-getautoproxyurl", service])?;
        if parse_proxy_enabled(&pac) {
            return Ok(true);
        }
        let discovery = Self::run(&["-getproxyautodiscovery", service])?;
        let discovery = discovery
            .lines()
            .find_map(|line| line.trim().strip_prefix("Auto Proxy Discovery: "))
            .ok_or_else(|| {
                crate::tr_msg(
                    "无法读取自动代理发现状态",
                    "Failed to read auto proxy discovery state",
                )
            })?;
        Ok(discovery.eq_ignore_ascii_case("On"))
    }

    fn restore_service(&self, service: &str, snap: &ServiceSnapshot) -> Result<(), String> {
        self.restore_services(&BTreeMap::from([(service.to_string(), snap.clone())]))
    }
}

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

    /// Diagnostic reads fail closed if any service cannot be inspected.
    pub(crate) fn inspect(&self, port: u16) -> Result<ProxyInspection, String> {
        let _operation = self.operation.lock().unwrap_or_else(|e| e.into_inner());
        self.inspect_locked(port)
    }

    fn endpoint_matches_crossbow(endpoint: &Option<ProxyEndpoint>, port: u16) -> bool {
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

    fn proxy_is_disabled(snapshot: &ServiceSnapshot) -> bool {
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

    fn read_journal(&self) -> Option<Journal> {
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

    fn write_journal(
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
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;

    /// TUN 关闭在前一个锁持有者完成，排队的检测必须跳过外部代理。
    #[test]
    fn queued_background_check_rechecks_tun_after_lock() {
        use std::sync::mpsc;
        use std::time::Duration;
        let operation = Arc::new(Mutex::new(()));
        let enabled = Arc::new(AtomicBool::new(true));
        let detected = Arc::new(AtomicBool::new(false));
        let lock = operation.lock().unwrap_or_else(|e| e.into_inner());
        let (started_tx, started_rx) = mpsc::channel();
        let queued_op = operation.clone();
        let queued_flag = enabled.clone();
        let queued_detected = detected.clone();
        let check = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            check_external_proxy_for_tun(
                &queued_op,
                || queued_flag.load(Ordering::SeqCst),
                || {
                    queued_detected.store(true, Ordering::SeqCst);
                    true
                },
            )
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        enabled.store(false, Ordering::SeqCst);
        drop(lock);
        assert!(!check.join().unwrap());
        assert!(!detected.load(Ordering::SeqCst));
        assert!(check_external_proxy_for_tun(&operation, || true, || true));
    }

    /// 用户关闭提示后重复检测不再次展示，只有冲突解除后才重新提示。
    #[test]
    fn external_proxy_notice_is_once_per_conflict() {
        let mut notice = ExternalProxyNotice::default();
        assert_eq!(notice.update(false), None);
        assert_eq!(notice.update(true), Some(true));
        for _ in 0..20 {
            assert_eq!(notice.update(true), None);
        }
        assert_eq!(notice.update(false), Some(false));
        assert_eq!(notice.update(false), None);
        assert_eq!(notice.update(true), Some(true));
    }

    #[test]
    fn windows_protocol_map_and_single_server_are_parsed_exactly() {
        let settings = WindowsProxyConfig {
            flags: 3,
            server: "http=127.0.0.1:7897;https=127.0.0.1:7898;socks=[::1]:7899".into(),
            ..WindowsProxyConfig::default()
        };
        assert_eq!(
            settings.endpoint("https"),
            Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: 7898
            })
        );
        assert_eq!(
            settings.endpoint("socks"),
            Some(ProxyEndpoint {
                host: "::1".into(),
                port: 7899
            })
        );
        let single = WindowsProxyConfig {
            server: "localhost:7897".into(),
            ..settings.clone()
        };
        assert_eq!(single.endpoint("https").unwrap().port, 7897);
        let off = WindowsProxyConfig {
            flags: 1,
            ..settings
        };
        assert_eq!(off.endpoint("https"), None);
    }

    #[test]
    fn windows_pac_and_bypass_survive_proxy_journal_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let original = ServiceSnapshot {
            windows: Some(WindowsProxyConfig {
                flags: 13,
                server: "http=proxy.example:8080;https=secure.example:8443".into(),
                bypass: "<local>;*.example;host with spaces".into(),
                pac_url: "https://config.example/proxy.pac".into(),
            }),
            ..ServiceSnapshot::default()
        };
        let backend = FakeBackend::new(&["Windows"]).with_preset("Windows", original.clone());
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7897).unwrap();
        manager.disable().unwrap();
        assert_eq!(
            backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("Windows"),
            Some(&original)
        );
        let legacy: ServiceSnapshot =
            serde_json::from_str(r#"{"web":null,"secure":null,"socks":null,"bypass":"<local>"}"#)
                .unwrap();
        assert!(legacy.windows.is_none());
    }

    #[test]
    fn parses_service_list_skipping_disabled() {
        let out = "An asterisk (*) denotes that a network service is disabled.\nWi-Fi\n*Disabled LAN\nThunderbolt Bridge\n\n";
        assert_eq!(
            parse_services(out),
            vec!["Wi-Fi".to_string(), "Thunderbolt Bridge".to_string()]
        );
    }

    #[test]
    fn parses_enabled_flag() {
        assert!(parse_proxy_enabled(
            "Enabled: Yes\nServer: 127.0.0.1\nPort: 7897\n"
        ));
        assert!(!parse_proxy_enabled("Enabled: No\nServer: \nPort: 0\n"));
    }

    #[test]
    fn parses_endpoint_from_getwebproxy_output() {
        let ep = parse_endpoint(
            "Enabled: Yes\nServer: 127.0.0.1\nPort: 7890\nAuthenticated Proxy Enabled: 0\n",
        )
        .unwrap();
        assert_eq!(ep.host, "127.0.0.1");
        assert_eq!(ep.port, 7890);
        assert!(parse_endpoint("Enabled: No\nServer: \nPort: 0\n").is_none());
    }

    #[derive(Clone)]
    struct FakeBackend {
        inner: Arc<FakeState>,
    }

    struct FakeState {
        services: Vec<String>,
        optional_services: Mutex<BTreeSet<String>>,
        enabled: Mutex<HashSet<String>>,
        fail_on: Mutex<Vec<String>>,
        disable_fail_on: Mutex<Vec<String>>,
        restore_fail_on: Mutex<Vec<String>>,
        snapshot_fail_on: Mutex<Vec<String>>,
        unattended_restore_on: Mutex<Vec<String>>,
        restore_needs_auth: AtomicBool,
        before_enable: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
        /// 各服务 enable 前的原设置（模拟第三方客户端已配置的场景）。
        presets: Mutex<BTreeMap<String, ServiceSnapshot>>,
        /// restore_service 调用记录（断言还原内容用）。
        restored: Mutex<BTreeMap<String, ServiceSnapshot>>,
        /// 各服务现行设置（enable 写入 / restore 写回 / disable 清空）——
        /// #458 归属核对的读取源。
        current: Mutex<BTreeMap<String, ServiceSnapshot>>,
    }

    impl FakeBackend {
        fn new(services: &[&str]) -> Self {
            Self {
                inner: Arc::new(FakeState {
                    services: services.iter().map(|s| s.to_string()).collect(),
                    optional_services: Mutex::new(BTreeSet::new()),
                    enabled: Mutex::new(HashSet::new()),
                    fail_on: Mutex::new(vec![]),
                    disable_fail_on: Mutex::new(vec![]),
                    restore_fail_on: Mutex::new(vec![]),
                    snapshot_fail_on: Mutex::new(vec![]),
                    unattended_restore_on: Mutex::new(vec![]),
                    restore_needs_auth: AtomicBool::new(false),
                    before_enable: Mutex::new(None),
                    presets: Mutex::new(BTreeMap::new()),
                    restored: Mutex::new(BTreeMap::new()),
                    current: Mutex::new(BTreeMap::new()),
                }),
            }
        }

        fn with_preset(self, service: &str, snap: ServiceSnapshot) -> Self {
            self.inner
                .presets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string(), snap);
            self
        }

        fn with_optional(self, services: &[&str]) -> Self {
            {
                let mut optional = self
                    .inner
                    .optional_services
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for service in services {
                    optional.insert((*service).to_string());
                }
            }
            self
        }
    }

    impl SysProxyBackend for FakeBackend {
        fn optional_services(&self) -> Result<BTreeSet<String>, String> {
            Ok(self
                .inner
                .optional_services
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone())
        }
        fn enable_service_unattended(
            &self,
            service: &str,
            port: u16,
            extra_bypass: &[String],
        ) -> Result<(), String> {
            self.enable_service(service, port, extra_bypass)
        }
        fn restore_service_unattended(
            &self,
            service: &str,
            snap: &ServiceSnapshot,
        ) -> Result<(), String> {
            self.inner
                .unattended_restore_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(service.to_string());
            self.restore_service(service, snap)
        }
        fn disable_service_unattended(&self, service: &str) -> Result<(), String> {
            self.disable_service(service)
        }
        fn restoration_requires_authorization(
            &self,
            _: &BTreeMap<String, ServiceSnapshot>,
        ) -> Result<bool, String> {
            Ok(self.inner.restore_needs_auth.load(Ordering::SeqCst))
        }
        fn list_services(&self) -> Result<Vec<String>, String> {
            Ok(self.inner.services.clone())
        }
        fn enable_service(
            &self,
            service: &str,
            port: u16,
            extra_bypass: &[String],
        ) -> Result<(), String> {
            let endpoint = Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port,
            });
            let merged_bypass = crossbow_core::model::merge_bypass_domains(
                &["127.0.0.1", "localhost"],
                extra_bypass,
            )
            .join("\n");
            self.inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    service.to_string(),
                    ServiceSnapshot {
                        web: endpoint.clone(),
                        secure: endpoint.clone(),
                        socks: endpoint,
                        bypass: Some(merged_bypass),
                        windows: None,
                    },
                );
            let before_enable = self
                .inner
                .before_enable
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(before_enable) = before_enable {
                before_enable();
            }
            if self
                .inner
                .fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|s| s == service)
            {
                return Err(format!("boom on {service}"));
            }
            self.inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string());
            Ok(())
        }
        fn disable_service(&self, service: &str) -> Result<(), String> {
            if self
                .inner
                .disable_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|s| s == service)
            {
                return Err(format!("disable failed on {service}"));
            }
            self.inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(service);
            self.inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(service);
            Ok(())
        }
        fn service_snapshot(&self, service: &str) -> Result<ServiceSnapshot, String> {
            if self
                .inner
                .snapshot_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|name| name == service)
            {
                return Err(format!("snapshot failed on {service}"));
            }
            if let Some(current) = self
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(service)
            {
                return Ok(current.clone());
            }
            Ok(self
                .inner
                .presets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(service)
                .cloned()
                .unwrap_or_default())
        }
        fn restore_service(&self, service: &str, snap: &ServiceSnapshot) -> Result<(), String> {
            self.inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string(), snap.clone());
            self.inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(service.to_string(), snap.clone());
            if self
                .inner
                .restore_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|name| name == service)
            {
                return Err(format!("restore failed on {service}"));
            }
            self.inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(service);
            Ok(())
        }
    }

    type FakeManager = SysProxyManager<FakeBackend>;

    /// 后台检测只观察第三方代理，不应关闭它或生成恢复日志。
    #[test]
    fn background_detection_does_not_change_external_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]).with_preset(
            "Wi-Fi",
            ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7890,
                }),
                ..ServiceSnapshot::default()
            },
        );
        backend.enable_service("Wi-Fi", 7890, &[]).unwrap();
        let manager = manager_with(backend.clone(), &dir);
        for _ in 0..3 {
            assert!(manager.external_proxy_conflict_for_tun());
        }
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains("Wi-Fi"));
        assert!(!manager.tun_journal_path().exists());
        assert!(!dir.path().join("journal.json").exists());
    }

    /// 回归（#739）：仅开启 PAC 或 WPAD（手动槽位全关）时也必须识别为 TUN 外部代理冲突；
    /// Crossbow 自身持有系统代理时不误报。
    #[test]
    fn tun_external_proxy_conflict_detects_pac_and_wpad_without_manual_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);

        assert!(!manager.external_proxy_conflict_for_tun());
        assert!(manager.ensure_unattended_tun_rebuild().is_ok());

        // 仅 PAC（flags=4, manual slots = None）
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "Wi-Fi".into(),
                ServiceSnapshot {
                    windows: Some(WindowsProxyConfig {
                        flags: 4,
                        pac_url: "http://127.0.0.1:18080/proxy.pac".into(),
                        ..Default::default()
                    }),
                    ..ServiceSnapshot::default()
                },
            );
        assert!(manager.external_proxy_conflict_for_tun());
        assert!(manager.ensure_unattended_tun_rebuild().is_err());

        // 仅 WPAD（flags=8, manual slots = None）
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "Wi-Fi".into(),
                ServiceSnapshot {
                    windows: Some(WindowsProxyConfig {
                        flags: 8,
                        ..Default::default()
                    }),
                    ..ServiceSnapshot::default()
                },
            );
        assert!(manager.external_proxy_conflict_for_tun());
        assert!(manager.ensure_unattended_tun_rebuild().is_err());

        // 恢复直连（flags=1）后冲突解除
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "Wi-Fi".into(),
                ServiceSnapshot {
                    windows: Some(WindowsProxyConfig {
                        flags: 1,
                        ..Default::default()
                    }),
                    ..ServiceSnapshot::default()
                },
            );
        assert!(!manager.external_proxy_conflict_for_tun());
        assert!(manager.ensure_unattended_tun_rebuild().is_ok());

        // Crossbow 自己持有系统代理（state = Some(7898)）时不误报冲突
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("Wi-Fi".into(), ServiceSnapshot::default());
        manager.enable(7898).unwrap();
        assert!(!manager.external_proxy_conflict_for_tun());
    }

    /// 回归（#739）：部分服务读取失败时：
    /// - 若其他健康服务存在 PAC/代理，仍准确报出冲突；
    /// - 若其他健康服务均无代理，5s 看门狗 fail-open 不误报警，但重建前预检必须 fail-closed；
    /// - 正在退出时看门狗返回 false，预检返回退出报错。
    #[test]
    fn tun_external_proxy_conflict_separates_watchdog_and_rebuild_on_errors_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Broken", "Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);

        backend
            .inner
            .snapshot_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Broken".into());

        // Broken 读取报错 + Wi-Fi 干净：看门狗 fail-open (false)，重建预检 fail-closed (Err)
        assert!(!manager.external_proxy_conflict_for_tun());
        assert!(manager.ensure_unattended_tun_rebuild().is_err());

        // Broken 读取报错 + Wi-Fi 开 PAC：健康服务冲突不被错误掩盖
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "Wi-Fi".into(),
                ServiceSnapshot {
                    windows: Some(WindowsProxyConfig {
                        flags: 4,
                        pac_url: "http://127.0.0.1:18080/proxy.pac".into(),
                        ..Default::default()
                    }),
                    ..ServiceSnapshot::default()
                },
            );
        assert!(manager.external_proxy_conflict_for_tun());
        assert!(manager.ensure_unattended_tun_rebuild().is_err());

        // 正在退出：看门狗停止冲突检测，重建预检拒绝操作
        backend
            .inner
            .snapshot_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        manager.begin_shutdown();
        assert!(!manager.external_proxy_conflict_for_tun());
        assert!(manager.ensure_unattended_tun_rebuild().is_err());
    }

    fn manager_with(backend: FakeBackend, dir: &tempfile::TempDir) -> FakeManager {
        SysProxyManager::new(backend, dir.path().join("journal.json"))
    }

    #[test]
    fn poisoned_proxy_state_allows_status_and_exit_restore() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7898).unwrap();
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = manager.state.lock().unwrap_or_else(|e| e.into_inner());
            panic!("poison proxy state");
        }));
        assert!(poisoned.is_err());
        assert!(manager.state.is_poisoned());
        assert!(manager.status().enabled);
        manager.prepare_exit(false).unwrap();
        assert!(!manager.status().enabled);
        assert!(backend
            .inner
            .restored
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key("Wi-Fi"));
    }

    #[test]
    fn diagnostic_enable_is_idempotent_and_preserves_foreign_or_unreadable_settings() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
        let manager = manager_with(backend.clone(), &dir);
        assert_eq!(manager.inspect(7898).unwrap(), ProxyInspection::Off);
        manager.enable_from_diagnosis(7898).unwrap();
        let journal = std::fs::read(&manager.journal_path).unwrap();
        manager.enable_from_diagnosis(7898).unwrap();
        assert_eq!(std::fs::read(&manager.journal_path).unwrap(), journal);

        let mut current = backend.service_snapshot("Wi-Fi").unwrap();
        current.secure.as_mut().unwrap().port = 8989;
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("Wi-Fi".into(), current.clone());
        assert_eq!(
            manager.inspect(7898).unwrap(),
            ProxyInspection::Mismatch {
                http: true,
                https: false,
                socks: true,
                auto_proxy_services: vec![],
                foreign_services: vec!["Wi-Fi".into()],
            }
        );
        assert!(manager.enable_from_diagnosis(7898).is_err());
        assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), current);

        backend
            .inner
            .snapshot_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Ethernet".into());
        assert!(manager.inspect(7898).is_err());
        assert!(manager.enable_from_diagnosis(7898).is_err());
    }

    #[test]
    fn network_reapply_only_changes_primary_and_retains_original_journal() {
        let dir = tempfile::tempdir().unwrap();
        let original = ServiceSnapshot {
            bypass: Some("corp.example".into()),
            ..Default::default()
        };
        let backend = FakeBackend::new(&["Office WLAN", "Ethernet"])
            .with_preset("Office WLAN", original.clone());
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7898).unwrap();
        let saved = std::fs::read(&manager.journal_path).unwrap();
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("Office WLAN".into(), ServiceSnapshot::default());
        backend.enable_service("Ethernet", 9000, &[]).unwrap();
        let foreign = backend.service_snapshot("Ethernet").unwrap();
        assert_eq!(
            manager.reapply_primary("Office WLAN", 7898).unwrap(),
            RecoveryProxyState::Owned
        );
        assert_eq!(std::fs::read(&manager.journal_path).unwrap(), saved);
        assert_eq!(backend.service_snapshot("Ethernet").unwrap(), foreign);
        manager.disable().unwrap();
        assert_eq!(backend.service_snapshot("Office WLAN").unwrap(), original);
        assert_eq!(backend.service_snapshot("Ethernet").unwrap(), foreign);
    }

    #[test]
    fn network_reapply_checks_every_slot_and_automatic_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7898).unwrap();
        let owned = backend.service_snapshot("Wi-Fi").unwrap();
        for slot in 0..3 {
            let mut mixed = owned.clone();
            let ep = Some(ProxyEndpoint {
                host: "proxy.example".into(),
                port: 9000,
            });
            match slot {
                0 => mixed.web = ep,
                1 => mixed.secure = ep,
                _ => mixed.socks = ep,
            }
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Wi-Fi".into(), mixed.clone());
            assert_eq!(
                manager.reapply_primary("Wi-Fi", 7898).unwrap(),
                RecoveryProxyState::Foreign
            );
            assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), mixed);
        }
        let pac = ServiceSnapshot {
            windows: Some(WindowsProxyConfig {
                flags: 4,
                pac_url: "http://pac.example/pac".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("Wi-Fi".into(), pac.clone());
        assert_eq!(
            manager.reapply_primary("Wi-Fi", 7898).unwrap(),
            RecoveryProxyState::Foreign
        );
        assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), pac);
    }

    #[test]
    fn network_reapply_failure_rolls_back_only_primary_and_preserves_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7898).unwrap();
        let ethernet = backend.service_snapshot("Ethernet").unwrap();
        let mut partial = backend.service_snapshot("Wi-Fi").unwrap();
        partial.secure = None;
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("Wi-Fi".into(), partial.clone());
        backend
            .inner
            .fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());
        let journal = std::fs::read(&manager.journal_path).unwrap();
        assert!(manager
            .reapply_primary("Wi-Fi", 7898)
            .unwrap_err()
            .contains("boom"));
        assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), partial);
        assert_eq!(backend.service_snapshot("Ethernet").unwrap(), ethernet);
        assert_eq!(std::fs::read(&manager.journal_path).unwrap(), journal);
        assert!(manager.status().enabled);
        backend
            .inner
            .fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        assert_eq!(
            manager.reapply_primary("Wi-Fi", 7898).unwrap(),
            RecoveryProxyState::Owned
        );
    }

    #[test]
    fn network_reapply_aborts_on_disabled_shutdown_unreadable_or_wrong_port() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);
        assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
        assert!(!manager.journal_path.exists());
        manager.enable(7898).unwrap();
        assert!(manager.reapply_primary("Wi-Fi", 7899).is_err());
        assert!(manager.reapply_primary("Unknown", 7898).is_err());
        backend
            .inner
            .snapshot_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());
        assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
        backend
            .inner
            .snapshot_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        manager.shutting_down.store(true, Ordering::SeqCst);
        assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
        manager.shutting_down.store(false, Ordering::SeqCst);
        manager.disable().unwrap();
        assert!(manager.reapply_primary("Wi-Fi", 7898).is_err());
        assert_eq!(
            backend.service_snapshot("Wi-Fi").unwrap(),
            ServiceSnapshot::default()
        );
    }

    #[test]
    fn queued_network_reapply_cannot_resurrect_disabled_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = Arc::new(manager_with(backend.clone(), &dir));
        manager.enable(7898).unwrap();
        let operation = manager.operation.lock().unwrap_or_else(|e| e.into_inner());
        let queued = manager.clone();
        let worker = std::thread::spawn(move || queued.reapply_primary("Wi-Fi", 7898));
        // 模拟先取得操作锁的关闭事务；后来的恢复必须在锁内重新读取意图。
        manager.disable_locked().unwrap();
        drop(operation);
        assert!(worker.join().unwrap().is_err());
        assert!(!manager.status().enabled);
        assert!(!manager.journal_path.exists());
        assert_eq!(
            backend.service_snapshot("Wi-Fi").unwrap(),
            ServiceSnapshot::default()
        );
    }

    #[test]
    fn new_primary_is_added_without_replacing_other_original_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi", "New Ethernet"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7898).unwrap();
        let mut old = manager.read_journal().unwrap();
        old.snapshot.remove("New Ethernet");
        manager.write_journal(7898, &old.snapshot).unwrap();
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("New Ethernet".into(), ServiceSnapshot::default());
        manager.reapply_primary("New Ethernet", 7898).unwrap();
        let new = manager.read_journal().unwrap();
        assert_eq!(new.snapshot["Wi-Fi"], old.snapshot["Wi-Fi"]);
        assert_eq!(new.snapshot["New Ethernet"], ServiceSnapshot::default());
        manager.disable().unwrap();
        assert_eq!(
            backend.service_snapshot("New Ethernet").unwrap(),
            ServiceSnapshot::default()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unattended_timeout_kills_children_before_they_can_write_late() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("late-write");
        let script = format!("sleep 0.2; touch '{}'", marker.display());
        assert!(NetworkSetup::run_unattended_until(
            &[script],
            false,
            std::time::Duration::from_millis(20)
        )
        .is_err());
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(!marker.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unattended_shell_does_not_require_interactive_authorization() {
        let _guard = crate::lifecycle::authorization::BackgroundGuard::enter();
        assert!(crate::lifecycle::authorization::require_interactive().is_err());
        assert!(NetworkSetup::run_unattended(&["true".into()], false).is_ok());
        assert!(NetworkSetup::run_unattended(&["false".into()], false).is_err());
    }

    #[test]
    fn enable_writes_journal_disable_clears() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = manager_with(FakeBackend::new(&["Wi-Fi", "Ethernet"]), &dir);
        mgr.enable(7897).unwrap();
        assert!(mgr.status().enabled);
        assert_eq!(mgr.status().port, 7897);
        assert!(dir.path().join("journal.json").exists());

        mgr.disable().unwrap();
        assert!(!mgr.status().enabled);
        assert!(!dir.path().join("journal.json").exists());
    }

    #[test]
    fn enable_all_failed_is_error() {
        let dir = tempfile::tempdir().unwrap();
        let b = FakeBackend::new(&["Wi-Fi"]);
        b.inner
            .fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());
        let mgr = manager_with(b, &dir);
        assert!(mgr.enable(7897).is_err());
        assert!(!mgr.status().enabled);
    }

    /// 部分网卡开启失败时，已修改与未修改的服务都应恢复原快照。
    #[test]
    fn partial_enable_failure_restores_all_services() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Ethernet", "Wi-Fi"]);
        backend
            .inner
            .fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());
        let mgr = manager_with(backend.clone(), &dir);
        assert!(mgr.enable(7897).is_err());
        assert!(!mgr.status().enabled);
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert_eq!(
            backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            2
        );
        assert!(!dir.path().join("journal.json").exists());
    }

    /// 恢复失败须保留日志并继续其他服务；修复权限后同一实例可重试。
    #[test]
    fn failed_rollback_keeps_journal_and_retry_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Ethernet", "Wi-Fi"]);
        backend
            .inner
            .fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());
        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Ethernet".into());
        let mgr = manager_with(backend.clone(), &dir);
        assert!(mgr.enable(7897).unwrap_err().contains("回滚未完成"));
        assert!(dir.path().join("journal.json").exists());
        assert_eq!(
            backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            2
        );
        backend
            .inner
            .fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        mgr.enable(7897).unwrap();
        assert!(mgr.status().enabled);
        mgr.disable().unwrap();
        assert!(!mgr.status().enabled);
        assert!(!dir.path().join("journal.json").exists());
    }

    #[test]
    fn failed_tun_proxy_restore_keeps_journal_for_user_retry() {
        let dir = tempfile::tempdir().unwrap();
        let original = ServiceSnapshot {
            web: Some(ProxyEndpoint {
                host: "proxy.example".into(),
                port: 8888,
            }),
            ..Default::default()
        };
        let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", original.clone());
        let manager = manager_with(backend.clone(), &dir);
        let suspended = manager.suspend_for_tun().unwrap();
        backend
            .inner
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("Wi-Fi".into(), ServiceSnapshot::default());
        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());

        assert!(manager.restore_after_failed_tun(suspended).is_err());
        assert!(dir.path().join("tun-proxy-journal.json").exists());

        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        manager.retry_restore(false, true).unwrap();
        assert!(!dir.path().join("tun-proxy-journal.json").exists());
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), original);
    }

    #[test]
    fn old_recovery_action_preserves_a_running_cores_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend, &dir);
        manager.enable(7897).unwrap();
        assert!(manager.retry_restore(true, false).is_err());
        manager.retry_restore(true, true).unwrap();
        assert_eq!(manager.status().port, 7897);
        assert!(dir.path().join("journal.json").exists());
    }

    #[test]
    fn wininet_suspension_retains_inactive_settings_without_claiming_new_ones() {
        let before = ServiceSnapshot {
            windows: Some(WindowsProxyConfig {
                flags: 1 | 2 | 4,
                server: "proxy.example:8888".into(),
                pac_url: "https://proxy.example/settings.pac".into(),
                bypass: "<local>".into(),
            }),
            ..Default::default()
        };
        let mut suspended = before.clone();
        suspended.windows.as_mut().unwrap().flags = 1;
        assert!(FakeManager::service_untouched_since_suspend(
            &suspended,
            before.windows.as_ref()
        ));
        suspended.windows.as_mut().unwrap().flags |= 4;
        assert!(!FakeManager::service_untouched_since_suspend(
            &suspended,
            before.windows.as_ref()
        ));
        suspended.windows.as_mut().unwrap().flags = 1;
        suspended.windows.as_mut().unwrap().pac_url = "https://other.example/settings.pac".into();
        assert!(!FakeManager::service_untouched_since_suspend(
            &suspended,
            before.windows.as_ref()
        ));
    }

    #[test]
    fn user_retry_restores_proxy_journal_after_failure() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7897).unwrap();
        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());

        assert!(manager.retry_restore(false, false).is_err());
        assert!(dir.path().join("journal.json").exists());
        assert!(manager.status().enabled);

        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        manager.retry_restore(false, false).unwrap();
        assert!(!dir.path().join("journal.json").exists());
        assert!(!manager.status().enabled);
    }

    /// 退出清理必须等待尚未完成的授权写入，不能提前删除恢复日志。
    #[test]
    fn cleanup_waits_for_pending_enable_before_clearing_journal() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        *backend
            .inner
            .before_enable
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv()
                .unwrap();
        }));
        let manager = Arc::new(manager_with(backend.clone(), &dir));
        let enabling = manager.clone();
        let enable = std::thread::spawn(move || enabling.enable(7897));
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let (cleanup_tx, cleanup_rx) = mpsc::channel();
        let cleaning = manager.clone();
        let cleanup = std::thread::spawn(move || {
            let result = cleaning.disable();
            cleanup_tx.send(()).unwrap();
            result
        });
        let completed_early = cleanup_rx.recv_timeout(Duration::from_millis(100)).is_ok();
        let journal_preserved = dir.path().join("journal.json").exists();
        release_tx.send(()).unwrap();
        enable.join().unwrap().unwrap();
        cleanup.join().unwrap().unwrap();
        assert!(!completed_early, "清理不能越过等待中的授权");
        assert!(journal_preserved, "授权结束前必须保留恢复快照");
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert!(!manager.status().enabled);
        assert!(!dir.path().join("journal.json").exists());
    }

    /// 已进入退出流程的实例不能再次开启代理。
    #[test]
    fn shutdown_rejects_new_enable_requests() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.begin_shutdown();
        assert!(manager.enable(7897).unwrap_err().contains("正在退出"));
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert!(!dir.path().join("journal.json").exists());
    }

    /// 退出恢复被取消时保留代理与恢复日志，授权修复后可继续使用并重新退出。
    #[test]
    fn failed_exit_restore_reopens_proxy_operations_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.enable(7897).unwrap();
        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("Wi-Fi".into());
        if cfg!(target_os = "macos") {
            manager.prepare_exit(false).unwrap();
            assert!(manager.status().enabled);
            assert!(dir.path().join("journal.json").exists());
            assert!(manager.shutting_down.load(Ordering::SeqCst));
            return;
        }
        assert!(manager.prepare_exit(false).is_err());
        assert!(manager.status().enabled);
        assert!(dir.path().join("journal.json").exists());
        assert!(!manager.shutting_down.load(Ordering::SeqCst));
        backend
            .inner
            .restore_fail_on
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        manager.enable(7897).unwrap();
        manager.prepare_exit(false).unwrap();
        assert!(!manager.status().enabled);
        assert!(!dir.path().join("journal.json").exists());
    }

    /// 自动恢复预检需要授权时只返回提示，原 TUN 快照与当前代理不得被改写。
    #[test]
    fn unattended_restore_preflight_keeps_saved_state() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let manager = manager_with(backend.clone(), &dir);
        manager.suspend_for_tun().unwrap();
        let before = std::fs::read(manager.tun_journal_path()).unwrap();
        backend
            .inner
            .restore_needs_auth
            .store(true, Ordering::SeqCst);
        assert!(manager
            .ensure_unattended_tun_restore()
            .unwrap_err()
            .contains("手动"));
        assert_eq!(std::fs::read(manager.tun_journal_path()).unwrap(), before);
        assert!(backend
            .inner
            .restored
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        backend
            .inner
            .restore_needs_auth
            .store(false, Ordering::SeqCst);
        assert!(manager.ensure_unattended_tun_restore().is_ok());
    }

    /// 恢复无需授权也可能需要重新挂起外部代理，后台重建应提前拒绝。
    #[test]
    fn unattended_rebuild_rejects_external_proxy_even_when_restore_needs_no_auth() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = ServiceSnapshot {
            web: Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: 7890,
            }),
            ..ServiceSnapshot::default()
        };
        let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", snapshot);
        let manager = manager_with(backend.clone(), &dir);
        manager.suspend_for_tun().unwrap();
        let before = std::fs::read(manager.tun_journal_path()).unwrap();
        backend.enable_service("Wi-Fi", 7890, &[]).unwrap();
        assert!(manager.ensure_unattended_tun_restore().is_ok());
        assert!(manager
            .ensure_unattended_tun_rebuild()
            .unwrap_err()
            .contains("手动"));
        assert_eq!(std::fs::read(manager.tun_journal_path()).unwrap(), before);
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains("Wi-Fi"));
        assert!(backend
            .inner
            .restored
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
    }

    /// 授权等待期间开始退出，稍后成功的写入须回滚而不能报告已开启。
    #[test]
    fn shutdown_during_authorization_rolls_back_late_enable() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        *backend
            .inner
            .before_enable
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv()
                .unwrap();
        }));
        let manager = Arc::new(manager_with(backend.clone(), &dir));
        let enabling = manager.clone();
        let enable = std::thread::spawn(move || enabling.enable(7897));
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        manager.begin_shutdown();
        release_tx.send(()).unwrap();
        assert!(enable.join().unwrap().unwrap_err().contains("正在退出"));
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert!(!manager.status().enabled);
        assert!(!dir.path().join("journal.json").exists());
    }

    /// 健康检查排队期间用户已开启代理时，不得沿旧状态将其关闭。
    #[test]
    fn queued_tun_health_cleanup_preserves_newly_enabled_proxy() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]).with_preset(
            "Wi-Fi",
            ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7890,
                }),
                ..ServiceSnapshot::default()
            },
        );
        let manager = Arc::new(manager_with(backend.clone(), &dir));
        manager.suspend_for_tun().unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        *backend
            .inner
            .before_enable
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv()
                .unwrap();
        }));
        let enabling = manager.clone();
        let enable = std::thread::spawn(move || enabling.enable_during_tun(7897));
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let cleaning = manager.clone();
        let cleanup = std::thread::spawn(move || cleaning.external_proxy_conflict_for_tun());
        release_tx.send(()).unwrap();
        enable.join().unwrap().unwrap();
        assert!(!cleanup.join().unwrap());
        assert!(manager.status().enabled);
        assert!(backend
            .inner
            .enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains("Wi-Fi"));
        assert!(dir.path().join("journal.json").exists());
        assert!(!manager.tun_journal_path().exists());
    }

    #[test]
    fn stale_journal_triggers_restore() {
        let dir = tempfile::tempdir().unwrap();
        // 第一次会话：开启后「崩溃」（manager 直接丢弃，journal 残留）。
        {
            let mgr = manager_with(FakeBackend::new(&["Wi-Fi"]), &dir);
            let _ = mgr.enable(7897);
        }
        assert!(dir.path().join("journal.json").exists());

        // 第二次会话启动：识别残留并还原。
        let mgr = manager_with(FakeBackend::new(&["Wi-Fi"]), &dir);
        assert!(mgr.recover_stale());
        assert!(!dir.path().join("journal.json").exists());
    }

    /// 关闭时按快照还原第三方客户端的原设置（而不是一刀切关掉）。
    #[test]
    fn disable_restores_original_settings() {
        let dir = tempfile::tempdir().unwrap();
        let preset = ServiceSnapshot {
            windows: None,
            bypass: None,
            web: Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: 7890,
            }),
            secure: None,
            socks: None,
        };
        let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", preset.clone());
        let mgr = manager_with(backend.clone(), &dir);
        mgr.enable(7897).unwrap();
        mgr.disable().unwrap();

        let restored = backend
            .inner
            .restored
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let snap = restored.get("Wi-Fi").expect("restore called");
        assert_eq!(
            snap.web,
            Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: 7890,
            })
        );
        assert_eq!(snap.secure, None);
    }

    /// 无原设置（原本全关）时，关闭走逐服务还原路径且各槽位归零（等价全关）。
    #[test]
    fn disable_with_empty_preset_restores_off() {
        let dir = tempfile::tempdir().unwrap();
        let backend = FakeBackend::new(&["Wi-Fi"]);
        let mgr = manager_with(backend.clone(), &dir);
        mgr.enable(7897).unwrap();
        mgr.disable().unwrap();
        let restored = backend
            .inner
            .restored
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let snap = restored.get("Wi-Fi").expect("restore called");
        assert_eq!(*snap, ServiceSnapshot::default());
        assert!(!dir.path().join("journal.json").exists());
    }

    /// macOS 专属测试（networksetup 后端）——测试模块需在 Windows 上
    /// 编译（统一通知的 CI 回归步骤跨平台跑），此处的 NetworkSetup
    /// 引用必须随平台门控，否则 Windows 编译失败。
    #[cfg(target_os = "macos")]
    mod macos_networksetup {
        use super::*;

        /// 开启位为 Yes 的无效端点不能被误认为已经关闭。
        #[test]
        fn enabled_invalid_endpoint_does_not_match_disabled_slot() {
            let invalid = "Enabled: Yes\nServer: \nPort: 0\n";
            assert!(parse_proxy_enabled(invalid));
            assert!(!NetworkSetup::slot_matches(invalid, &None));
            assert!(NetworkSetup::slot_matches(
                "Enabled: No\nServer: \nPort: 0\n",
                &None
            ));
        }

        /// 真实系统工具把部分错误写在 stdout，通知必须保留该原因。
        #[test]
        fn networksetup_stdout_error_is_preserved() {
            let error = NetworkSetup::run(&["-getwebproxy", "__crossbow_nonexistent_service__"])
                .expect_err("虚构服务应失败");
            assert!(error.contains("** Error:"), "{error}");
        }

        /// 引号、换行与 shell 元字符必须原样传递，不能形成额外命令。
        #[test]
        fn networksetup_arguments_cannot_inject_shell_commands() {
            let arguments = [
                "Wi-Fi",
                "USB LAN's \"bridge\"\n$(printf injected); `printf injected`",
                "*.local",
            ];
            let command = NetworkSetup::command(&arguments).replacen(
                "'/usr/sbin/networksetup'",
                "/usr/bin/printf '%s\\0'",
                1,
            );
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &command])
                .output()
                .unwrap();
            assert!(out.status.success());
            let expected = arguments
                .iter()
                .flat_map(|value| value.as_bytes().iter().copied().chain([0]))
                .collect::<Vec<_>>();
            assert_eq!(out.stdout, expected);
        }

        /// 开启失败立即停止，恢复失败继续；两条路径都保留原退出码和原因。
        #[test]
        fn batch_stops_enable_but_continues_recovery_after_failure() {
            let commands = vec![
                "/bin/sh -c 'printf \"Command requires admin privileges\"; exit 14'".into(),
                "printf 'next-service'".into(),
            ];
            for restoring in [false, true] {
                let script = NetworkSetup::batch_script(&commands, restoring);
                let out = std::process::Command::new("/bin/sh")
                    .args(["-c", &script])
                    .output()
                    .unwrap();
                assert_eq!(out.status.code(), Some(14));
                let error = NetworkSetup::error_detail(&out);
                assert!(
                    error.contains("Command requires admin privileges"),
                    "{error}"
                );
                assert_eq!(error.contains("next-service"), restoring, "{error}");
            }
        }

        /// 相同状态的回滚不应再次请求管理员权限或修改系统。
        #[test]
        fn restoring_unchanged_state_needs_no_authorization() {
            let services = NetworkSetup.list_services().unwrap();
            let snapshots = services
                .iter()
                .map(|service| {
                    (
                        service.clone(),
                        NetworkSetup.service_snapshot(service).unwrap(),
                    )
                })
                .collect();
            NetworkSetup.restore_services(&snapshots).unwrap();
        }

        /// 真实切换一次系统代理并还原（改动本机 networksetup 设置，测试结束即还原）。
        /// 防护：若当前已有任何服务开启了代理（用户可能在用别的客户端），直接跳过。
        #[test]
        #[ignore = "touches real system proxy settings"]
        fn live_networksetup_toggle_and_restore() {
            let services = NetworkSetup.list_services().unwrap();
            assert!(!services.is_empty(), "no network services found");
            let already_on = services.iter().any(|svc| {
                NetworkSetup::run(&["-getwebproxy", svc])
                    .map(|out| parse_proxy_enabled(&out))
                    .unwrap_or(false)
            });
            if already_on {
                eprintln!("skip: system proxy already in use by another client");
                return;
            }

            let dir = tempfile::tempdir().unwrap();
            let mgr = SysProxyManager::new(NetworkSetup, dir.path().join("journal.json"));
            mgr.enable(17899).unwrap();
            assert!(mgr.status().enabled);
            let out = NetworkSetup::run(&["-getwebproxy", &services[0]]).unwrap();
            assert!(parse_proxy_enabled(&out), "proxy should be enabled");

            mgr.disable().unwrap();
            let out = NetworkSetup::run(&["-getwebproxy", &services[0]]).unwrap();
            assert!(!parse_proxy_enabled(&out), "proxy should be restored");
        }

        /// 开启位为 Yes 的无效端点（Port: 0）在快速冲突检测里也必须视为活跃代理。
        #[test]
        fn invalid_enabled_endpoint_counts_as_active_slot_for_conflict_detection() {
            let invalid = "Enabled: Yes\nServer: \nPort: 0\n";
            assert!(NetworkSetup::parse_slot_active(invalid));
            assert_eq!(parse_endpoint(invalid), None);
            assert!(!NetworkSetup::parse_slot_active(
                "Enabled: No\nServer: \nPort: 0\n"
            ));
        }

        /// 回归（#739）：在真实 macOS NetworkSetup 下验证仅 PAC / 仅 WPAD 均可触发
        /// `external_proxy_conflict_for_tun()` 并阻断后台无交互重建立，仅触碰非活跃
        /// Thunderbolt Bridge 并在退出时恢复原状。
        #[test]
        #[ignore = "macOS 真实 NetworkSetup 非活跃服务实测 TUN PAC/WPAD 冲突检测"]
        fn host_tun_external_proxy_conflict_detects_real_pac_and_wpad() {
            let target = "Thunderbolt Bridge";
            let bridge = std::process::Command::new("/sbin/ifconfig")
                .arg("bridge0")
                .output()
                .expect("ifconfig bridge0");
            assert!(bridge.status.success());
            assert!(
                String::from_utf8_lossy(&bridge.stdout).contains("status: inactive"),
                "safety abort: bridge0 is not inactive"
            );
            let default_route = std::process::Command::new("/sbin/route")
                .args(["-n", "get", "default"])
                .output()
                .expect("route get default");
            assert!(
                !String::from_utf8_lossy(&default_route.stdout).contains("interface: bridge0"),
                "safety abort: default route uses bridge0"
            );

            let services = NetworkSetup.list_services().unwrap();
            assert!(
                services.iter().any(|s| s == target),
                "Thunderbolt Bridge not found in {services:?}"
            );
            for svc in &services {
                if svc == target {
                    continue;
                }
                assert!(
                    !NetworkSetup.service_has_active_proxy(svc).unwrap(),
                    "precondition failed: service {svc} already has active proxy settings; cannot isolate host test"
                );
            }

            let pre_wifi = NetworkSetup.service_snapshot("Wi-Fi").ok();
            let pre_scutil = std::process::Command::new("/usr/sbin/scutil")
                .arg("--proxy")
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap();

            struct RestoreGuard {
                service: &'static str,
                snapshot: ServiceSnapshot,
                auto_proxy_raw: String,
                auto_discovery_raw: String,
            }
            impl Drop for RestoreGuard {
                fn drop(&mut self) {
                    let _ = std::process::Command::new("/usr/sbin/networksetup")
                        .args(["-setautoproxystate", self.service, "off"])
                        .output();
                    let _ = std::process::Command::new("/usr/sbin/networksetup")
                        .args(["-setproxyautodiscovery", self.service, "off"])
                        .output();
                    let _ = NetworkSetup.restore_service_unattended(self.service, &self.snapshot);
                    if let Some(url) = self
                        .auto_proxy_raw
                        .lines()
                        .find_map(|l| l.trim().strip_prefix("URL:"))
                        .map(str::trim)
                        .filter(|u| !u.is_empty() && *u != "(null)")
                    {
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxyurl", self.service, url])
                            .output();
                        let state = if parse_proxy_enabled(&self.auto_proxy_raw) {
                            "on"
                        } else {
                            "off"
                        };
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxystate", self.service, state])
                            .output();
                    } else {
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxyurl", self.service, " "])
                            .output();
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setautoproxystate", self.service, "off"])
                            .output();
                    }
                    if self
                        .auto_discovery_raw
                        .lines()
                        .any(|l| l.trim() == "Auto Proxy Discovery: On")
                    {
                        let _ = std::process::Command::new("/usr/sbin/networksetup")
                            .args(["-setproxyautodiscovery", self.service, "on"])
                            .output();
                    }
                }
            }

            let pre_target = NetworkSetup.service_snapshot(target).unwrap();
            let pre_auto_raw = NetworkSetup::run(&["-getautoproxyurl", target]).unwrap();
            let pre_disc_raw = NetworkSetup::run(&["-getproxyautodiscovery", target]).unwrap();
            let guard = RestoreGuard {
                service: target,
                snapshot: pre_target.clone(),
                auto_proxy_raw: pre_auto_raw.clone(),
                auto_discovery_raw: pre_disc_raw.clone(),
            };

            let dir = tempfile::tempdir().unwrap();
            let mgr = SysProxyManager::new(NetworkSetup, dir.path().join("journal.json"));

            // 暂时关闭 Thunderbolt Bridge 手动槽位及可能存在的 PAC/WPAD 以测纯 PAC / 纯 WPAD
            NetworkSetup.disable_service_unattended(target).unwrap();
            assert!(std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setautoproxystate", target, "off"])
                .status()
                .unwrap()
                .success());
            assert!(std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setproxyautodiscovery", target, "off"])
                .status()
                .unwrap()
                .success());
            assert!(!mgr.external_proxy_conflict_for_tun());
            assert!(mgr.ensure_unattended_tun_rebuild().is_ok());

            // 1) 仅 PAC
            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args([
                    "-setautoproxyurl",
                    target,
                    "http://127.0.0.1:18080/proxy.pac",
                ])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(mgr.external_proxy_conflict_for_tun());
            assert!(mgr.ensure_unattended_tun_rebuild().is_err());

            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setautoproxystate", target, "off"])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(!mgr.external_proxy_conflict_for_tun());

            // 2) 仅 WPAD
            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setproxyautodiscovery", target, "on"])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(mgr.external_proxy_conflict_for_tun());
            assert!(mgr.ensure_unattended_tun_rebuild().is_err());

            let out = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setproxyautodiscovery", target, "off"])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(!mgr.external_proxy_conflict_for_tun());

            drop(guard);
            if let Some(pre_wifi) = pre_wifi {
                assert_eq!(NetworkSetup.service_snapshot("Wi-Fi").unwrap(), pre_wifi);
            }
            let post_scutil = std::process::Command::new("/usr/sbin/scutil")
                .arg("--proxy")
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap();
            assert_eq!(post_scutil, pre_scutil);
            let post_target = NetworkSetup.service_snapshot(target).unwrap();
            assert_eq!(post_target, pre_target);
            assert_eq!(
                NetworkSetup::run(&["-getproxyautodiscovery", target]).unwrap(),
                pre_disc_raw
            );
            let post_auto_raw = NetworkSetup::run(&["-getautoproxyurl", target]).unwrap();
            assert_eq!(
                parse_proxy_enabled(&post_auto_raw),
                parse_proxy_enabled(&pre_auto_raw)
            );
            assert_eq!(
                NetworkSetup
                    .uses_automatic_proxy(target, &post_target)
                    .unwrap(),
                NetworkSetup
                    .uses_automatic_proxy(target, &pre_target)
                    .unwrap()
            );
            println!("[HOST #739 sysproxy] PAC & WPAD conflict detection verified on real NetworkSetup; host state unchanged");
        }
    }

    /// ===== #458：恢复前归属核对 =====
    mod ownership_tests {
        use super::*;

        fn owned_snapshot(port: u16) -> ServiceSnapshot {
            let ep = Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port,
            });
            ServiceSnapshot {
                web: ep.clone(),
                secure: ep.clone(),
                socks: ep,
                bypass: None,
                windows: None,
            }
        }

        fn external_snapshot(port: u16) -> ServiceSnapshot {
            let ep = Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port,
            });
            ServiceSnapshot {
                web: ep.clone(),
                secure: ep.clone(),
                socks: ep,
                bypass: None,
                windows: None,
            }
        }

        /// 正常退出：仍归 Crossbow → 按快照还原（快照端口存活时写回原端口）。
        #[test]
        fn exit_restores_owned_settings() {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let live_port = listener.local_addr().unwrap().port();
            let dir = tempfile::tempdir().unwrap();
            let backend =
                FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(live_port));
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            assert!(dir.path().join("journal.json").exists());

            mgr.prepare_exit(false).unwrap();

            let restored = backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let snap = restored.get("Wi-Fi").unwrap();
            assert_eq!(snap.web.as_ref().unwrap().port, live_port);
            assert!(!dir.path().join("journal.json").exists());
            assert!(!mgr.status().enabled);
        }

        /// #519：快照端口已无监听 → 退出写回改为关闭接管，不写回死端口。
        #[test]
        fn exit_clears_dead_snapshot_ports() {
            let dir = tempfile::tempdir().unwrap();
            // 动态确定一个当下确认无监听的端口：硬编码端口在本机可能恰好
            // 被其他代理实例占用（port_has_listener 为真时按语义写回，测试
            // 就失去了确定性）。
            let dead_port = {
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
                let port = listener.local_addr().unwrap().port();
                drop(listener);
                port
            };
            let backend =
                FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(dead_port));
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();

            mgr.prepare_exit_unattended_for_test(false).unwrap();

            let restored = backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let snap = restored.get("Wi-Fi").unwrap();
            assert!(
                snap.web.is_none() && snap.secure.is_none() && snap.socks.is_none(),
                "死端口快照应清空而非写回：{snap:?}"
            );
            assert!(!dir.path().join("journal.json").exists());
        }

        /// #519：无人值守恢复失败时保留 journal，且不阻塞本次退出。
        #[test]
        fn exit_restore_failure_keeps_journal_without_blocking_exit() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
            backend
                .inner
                .restore_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push("Wi-Fi".into());
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();

            mgr.prepare_exit_unattended_for_test(false).unwrap();

            assert!(
                dir.path().join("journal.json").exists(),
                "失败时 journal 应保留"
            );
        }

        #[test]
        fn exit_snapshot_read_failure_keeps_journal_without_blocking_exit() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            backend
                .inner
                .snapshot_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push("Wi-Fi".into());

            mgr.prepare_exit_unattended_for_test(false).unwrap();

            assert!(
                dir.path().join("journal.json").exists(),
                "读取服务状态失败时必须保留 journal 供下次恢复"
            );
        }

        #[test]
        fn exit_restores_tun_snapshot_without_interactive_authorization() {
            let dir = tempfile::tempdir().unwrap();
            let original = ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "proxy.example".into(),
                    port: 8888,
                }),
                ..Default::default()
            };
            let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", original.clone());
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            mgr.suspend_for_tun().unwrap();
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Wi-Fi".into(), ServiceSnapshot::default());

            mgr.prepare_exit_unattended_for_test(true).unwrap();

            assert_eq!(
                backend
                    .inner
                    .unattended_restore_on
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_slice(),
                ["Wi-Fi"]
            );
            assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), original);
            assert!(!mgr.tun_journal_path().exists());
        }

        /// 正常退出：其他客户端接管 → 不还原，保留其配置，journal 清理。
        #[test]
        fn exit_keeps_settings_taken_over_by_another_client() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();

            // 另一个客户端把 Wi-Fi 改写为自己的 7890
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Wi-Fi".into(), external_snapshot(7890));

            mgr.prepare_exit(false).unwrap();

            // restore_service 未被调用——第三方配置保留
            assert!(backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty());
            assert_eq!(
                backend
                    .inner
                    .current
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get("Wi-Fi")
                    .unwrap()
                    .web
                    .as_ref()
                    .unwrap()
                    .port,
                7890
            );
            assert!(!dir.path().join("journal.json").exists());
            assert!(!mgr.status().enabled);
        }

        /// 崩溃重启兜底（recover_stale）：同样按归属核对。
        #[test]
        fn recover_stale_respects_ownership() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
            {
                let mgr = manager_with(backend.clone(), &dir);
                mgr.enable(7898).unwrap();
                // 模拟崩溃：mgr 直接丢弃，journal 留在盘上
            }

            // 被接管场景
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Wi-Fi".into(), external_snapshot(7890));
            {
                let mgr = manager_with(backend.clone(), &dir);
                mgr.recover_stale();
            }
            assert!(backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty());
            assert!(!dir.path().join("journal.json").exists());

            // 归属未变场景：重建 journal 再 recover → 还原
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove("Wi-Fi");
            {
                let mgr = manager_with(backend.clone(), &dir);
                mgr.enable(7898).unwrap();
            }
            {
                let mgr = manager_with(backend.clone(), &dir);
                mgr.recover_stale();
            }
            let restored = backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                restored.get("Wi-Fi").unwrap().web.as_ref().unwrap().port,
                7890
            );
        }

        /// 部分接管：归属的还原、被接管的跳过。
        #[test]
        fn partial_takeover_restores_only_owned() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"])
                .with_preset("Wi-Fi", owned_snapshot(7890))
                .with_preset("Ethernet", owned_snapshot(7890));
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();

            // Ethernet 被其他客户端接管
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Ethernet".into(), external_snapshot(7890));

            mgr.prepare_exit(false).unwrap();

            let restored = backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(restored.contains_key("Wi-Fi"));
            assert!(!restored.contains_key("Ethernet"));
        }

        /// TUN 挂起恢复：TUN 期间被其他客户端接管 → 不还原其配置。
        #[test]
        fn tun_restore_keeps_settings_taken_over_during_tun() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi"]).with_preset("Wi-Fi", owned_snapshot(7890));
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            let suspended = mgr.suspend_for_tun().unwrap();

            // TUN 期间其他客户端开启自己的代理
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Wi-Fi".into(), external_snapshot(7890));

            mgr.restore_after_failed_tun(suspended).unwrap();

            assert!(backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty());
            assert_eq!(
                backend
                    .inner
                    .current
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get("Wi-Fi")
                    .unwrap()
                    .web
                    .as_ref()
                    .unwrap()
                    .port,
                7890
            );
        }

        /// v1 旧格式 journal（enabled+port，无快照）：崩溃重启兜底退回
        /// 全量关闭——不能让指向已退出实例的残留代理悬空（#33/#356 回归防护）。
        #[test]
        fn recover_stale_v1_journal_falls_back_to_full_disable() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
            {
                let mgr = manager_with(backend.clone(), &dir);
                mgr.enable(7898).unwrap();
            }
            std::fs::write(
                dir.path().join("journal.json"),
                r#"{"enabled":true,"port":7898}"#,
            )
            .unwrap();
            let mgr = manager_with(backend.clone(), &dir);
            assert!(mgr.recover_stale());
            assert!(backend
                .inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty());
            assert!(backend
                .inner
                .restored
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty());
            assert!(!dir.path().join("journal.json").exists());
        }

        /// v2 journal 快照为空（快照捕获失败的残留）：按 journal 端口只关闭
        /// 仍归属 Crossbow 的服务，被接管的保留。
        #[test]
        fn exit_with_empty_snapshot_disables_only_owned() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi", "Ethernet"]);
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            std::fs::write(
                dir.path().join("journal.json"),
                r#"{"port":7898,"snapshot":{}}"#,
            )
            .unwrap();
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Ethernet".into(), external_snapshot(7890));

            mgr.prepare_exit(false).unwrap();

            let enabled = backend
                .inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(!enabled.contains("Wi-Fi"));
            assert!(enabled.contains("Ethernet"));
        }

        /// TUN 恢复：读取当前设置失败 → 整体失败并保留 TUN journal 供重试，
        /// 不静默清掉双 journal 丢失用户原设置。
        #[test]
        fn tun_restore_keeps_journal_when_snapshot_read_fails() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi"]);
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            let suspended = mgr.suspend_for_tun().unwrap();
            backend
                .inner
                .snapshot_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push("Wi-Fi".into());

            assert!(mgr.restore_after_failed_tun(suspended).is_err());
            assert!(dir.path().join("tun-proxy-journal.json").exists());
        }

        #[test]
        fn custom_bypass_applies_on_enable_updates_live_without_clobbering_journal_and_rolls_back()
        {
            let dir = tempfile::tempdir().unwrap();
            let original = ServiceSnapshot {
                bypass: Some("preexisting.example".into()),
                ..Default::default()
            };
            let backend =
                FakeBackend::new(&["Wi-Fi", "Ethernet"]).with_preset("Wi-Fi", original.clone());
            let mgr = manager_with(backend.clone(), &dir);

            mgr.set_bypass(vec!["*.corp.local".into(), "10.20.0.0/16".into()]);
            mgr.enable(7897).unwrap();
            let journal_before = std::fs::read(dir.path().join("journal.json")).unwrap();
            let wifi = backend.service_snapshot("Wi-Fi").unwrap();
            assert_eq!(
                wifi.bypass.as_deref(),
                Some("127.0.0.1\nlocalhost\n*.corp.local\n10.20.0.0/16")
            );

            // Live update while enabled updates owned services without replacing the original journal snapshot.
            mgr.update_bypass(vec!["git.internal".into()]).unwrap();
            assert_eq!(
                std::fs::read(dir.path().join("journal.json")).unwrap(),
                journal_before
            );
            assert_eq!(
                backend.service_snapshot("Wi-Fi").unwrap().bypass.as_deref(),
                Some("127.0.0.1\nlocalhost\ngit.internal")
            );

            // Failure on second service rolls back the first service and keeps the previous bypass list.
            backend
                .inner
                .fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push("Ethernet".into());
            assert!(mgr.update_bypass(vec!["broken.internal".into()]).is_err());
            assert_eq!(
                backend.service_snapshot("Wi-Fi").unwrap().bypass.as_deref(),
                Some("127.0.0.1\nlocalhost\ngit.internal")
            );
            assert_eq!(mgr.bypass_entries(), vec!["git.internal".to_string()]);

            backend
                .inner
                .fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            mgr.disable().unwrap();
            assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), original);
        }

        #[test]
        fn set_bypass_sanitizes_invalid_entries() {
            let dir = tempfile::tempdir().unwrap();
            let mgr = manager_with(FakeBackend::new(&["Wi-Fi"]), &dir);
            mgr.set_bypass(vec![
                " *.corp.local ".into(),
                "-flag".into(),
                "Empty".into(),
                "bad host".into(),
                "10.20.0.0/16".into(),
            ]);
            assert_eq!(
                mgr.bypass_entries(),
                vec!["*.corp.local".to_string(), "10.20.0.0/16".to_string()]
            );
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn networksetup_enable_commands_merges_custom_bypass() {
            let commands = NetworkSetup::enable_commands(
                "Wi-Fi",
                7897,
                &["*.corp.local".into(), "localhost".into()],
            );
            let bypass_cmd = commands.last().unwrap();
            assert!(bypass_cmd.contains("-setproxybypassdomains"));
            assert!(bypass_cmd.contains("'*.corp.local'"));
            assert_eq!(bypass_cmd.matches("'localhost'").count(), 1);
        }

        #[test]
        fn english_errors_contain_no_cjk_characters() {
            let has_cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
            crossbow_core::i18n::with_lang(crossbow_core::i18n::Lang::En, || {
                let dir = tempfile::tempdir().unwrap();
                let mgr = manager_with(FakeBackend::new(&[]), &dir);
                let mut samples = vec![
                    mgr.inspect(7897).unwrap_err(),
                    mgr.retry_restore(true, false).unwrap_err(),
                ];
                mgr.begin_shutdown();
                samples.push(mgr.enable(7897).unwrap_err());
                for msg in &samples {
                    assert!(
                        !has_cjk(msg),
                        "expected English-only error without CJK characters, got: {msg}"
                    );
                }
            });
        }
    }

    mod issue_743_tests {
        use super::*;

        #[test]
        fn parse_optional_vpn_services_distinguishes_virtual_vpn_from_physical_and_bridge() {
            let output = "\
An asterisk (*) denotes that a network service is disabled.
(1) Wi-Fi
(Hardware Port: Wi-Fi, Device: en0)

(2) Thunderbolt Bridge
(Hardware Port: Thunderbolt Bridge, Device: bridge0)

(3) Tailscale
(Hardware Port: io.tailscale.ipn.macsys, Device: )

(4) Corporate VPN
(Hardware Port: VPN, Device: utun9)

(*) Disabled Tunnel
(Hardware Port: VPN, Device: utun4)

(5) Dialup
(Hardware Port: PPP, Device: ppp0)

(6) IPSec
(Hardware Port: IPSec, Device: ipsec0)
";
            let optional = parse_optional_vpn_services(output);
            assert_eq!(
                optional,
                BTreeSet::from([
                    "Tailscale".to_string(),
                    "Corporate VPN".to_string(),
                    "Dialup".to_string(),
                    "IPSec".to_string(),
                ])
            );
        }

        #[test]
        fn optional_vpn_service_does_not_cause_mismatch_when_off_but_still_flags_active_conflict() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge", "Tailscale"])
                .with_optional(&["Tailscale"]);
            let manager = manager_with(backend.clone(), &dir);

            manager.enable(7898).unwrap();
            assert_eq!(manager.inspect(7898).unwrap(), ProxyInspection::Configured);
            assert!(!backend
                .inner
                .enabled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains("Tailscale"));

            // Foreign manual proxy on Tailscale still triggers Mismatch naming Tailscale.
            backend.enable_service("Tailscale", 7890, &[]).unwrap();
            assert_eq!(
                manager.inspect(7898).unwrap(),
                ProxyInspection::Mismatch {
                    http: false,
                    https: false,
                    socks: false,
                    auto_proxy_services: vec![],
                    foreign_services: vec!["Tailscale".into()],
                }
            );

            // PAC on Tailscale also triggers Mismatch naming Tailscale.
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    "Tailscale".into(),
                    ServiceSnapshot {
                        windows: Some(WindowsProxyConfig {
                            flags: 4,
                            pac_url: "http://127.0.0.1:18080/proxy.pac".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                );
            assert_eq!(
                manager.inspect(7898).unwrap(),
                ProxyInspection::Mismatch {
                    http: true,
                    https: true,
                    socks: true,
                    auto_proxy_services: vec!["Tailscale".into()],
                    foreign_services: vec![],
                }
            );
        }

        #[test]
        fn partial_own_inspection_and_diagnosis_disable_under_tun_clears_residue_and_preserves_foreign(
        ) {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge", "Tailscale"])
                .with_optional(&["Tailscale"]);
            let manager = manager_with(backend.clone(), &dir);

            manager.enable(7898).unwrap();
            // Wi-Fi externally cleared while Thunderbolt Bridge retains :7898 and Tailscale is off.
            backend.disable_service("Wi-Fi").unwrap();

            assert_eq!(
                manager.inspect(7898).unwrap(),
                ProxyInspection::PartialOwn {
                    owned: vec!["Thunderbolt Bridge".into()],
                    partial: vec![],
                    missing: vec!["Wi-Fi".into()],
                }
            );

            // Simulate restart + journal adoption while TUN is active.
            let adopted = manager_with(backend.clone(), &dir);
            assert_eq!(adopted.adopt_from_journal(), Some(7898));
            adopted.disable_from_diagnosis(7898, true).unwrap();

            assert_eq!(adopted.inspect(7898).unwrap(), ProxyInspection::Off);
            assert!(!adopted.status().enabled);
            assert!(!adopted.journal_path.exists());

            // Single-slot Crossbow residue without journal or in-memory state under TUN.
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    "Thunderbolt Bridge".into(),
                    ServiceSnapshot {
                        web: Some(ProxyEndpoint {
                            host: "127.0.0.1".into(),
                            port: 7898,
                        }),
                        ..Default::default()
                    },
                );
            assert_eq!(
                adopted.inspect(7898).unwrap(),
                ProxyInspection::PartialOwn {
                    owned: vec![],
                    partial: vec!["Thunderbolt Bridge".into()],
                    missing: vec!["Wi-Fi".into()],
                }
            );
            adopted.disable_from_diagnosis(7898, true).unwrap();
            assert_eq!(adopted.inspect(7898).unwrap(), ProxyInspection::Off);

            // Non-TUN disable_from_diagnosis restores Wi-Fi's pre-Crossbow preset without wiping it
            // when clearing a partial Crossbow slot on another service.
            let dir2 = tempfile::tempdir().unwrap();
            let preset_9000 = ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                secure: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                socks: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                ..Default::default()
            };
            let backend2 = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
                .with_preset("Wi-Fi", preset_9000.clone());
            let mgr2 = manager_with(backend2.clone(), &dir2);
            mgr2.enable(7898).unwrap();
            backend2
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    "Thunderbolt Bridge".into(),
                    ServiceSnapshot {
                        web: Some(ProxyEndpoint {
                            host: "127.0.0.1".into(),
                            port: 7898,
                        }),
                        ..Default::default()
                    },
                );
            mgr2.disable_from_diagnosis(7898, false).unwrap();
            assert_eq!(backend2.service_snapshot("Wi-Fi").unwrap(), preset_9000);
            assert!(SysProxyManager::<FakeBackend>::proxy_is_disabled(
                &backend2.service_snapshot("Thunderbolt Bridge").unwrap()
            ));

            // Foreign proxy / PAC must be rejected without modification.
            backend.enable_service("Wi-Fi", 7890, &[]).unwrap();
            let before_foreign = backend.service_snapshot("Wi-Fi").unwrap();
            assert!(adopted.disable_from_diagnosis(7898, true).is_err());
            assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), before_foreign);
        }

        #[test]
        fn diagnosis_enable_repairs_partial_own_without_saving_crossbow_port_as_snapshot() {
            // Part A: With pre-existing journal, preserve pre-Crossbow Wi-Fi preset (:9000).
            let dir = tempfile::tempdir().unwrap();
            let preset_9000 = ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                secure: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                socks: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                ..Default::default()
            };
            let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
                .with_preset("Wi-Fi", preset_9000.clone());
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Wi-Fi".into(), ServiceSnapshot::default());

            mgr.enable_from_diagnosis(7898).unwrap();
            assert_eq!(mgr.inspect(7898).unwrap(), ProxyInspection::Configured);
            mgr.disable().unwrap();
            assert_eq!(backend.service_snapshot("Wi-Fi").unwrap(), preset_9000);

            // Part B: Without journal, leftover Crossbow :7898 must not be recorded as pre-Crossbow snapshot.
            let dir_no_journal = tempfile::tempdir().unwrap();
            let backend_no_journal = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"]);
            backend_no_journal
                .enable_service("Thunderbolt Bridge", 7898, &[])
                .unwrap();
            let mgr_no_journal = manager_with(backend_no_journal.clone(), &dir_no_journal);

            mgr_no_journal.enable_from_diagnosis(7898).unwrap();
            assert_eq!(
                mgr_no_journal.inspect(7898).unwrap(),
                ProxyInspection::Configured
            );
            mgr_no_journal.disable().unwrap();
            assert_eq!(mgr_no_journal.inspect(7898).unwrap(), ProxyInspection::Off);
        }

        #[test]
        fn tun_clear_partial_own_rolls_back_tun_journal_on_disable_failure_and_tracks_windows_suspend(
        ) {
            let dir = tempfile::tempdir().unwrap();
            let preset_9000 = ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                secure: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                socks: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                ..Default::default()
            };
            let backend = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
                .with_preset("Wi-Fi", preset_9000.clone());
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();

            // Simulate restart + TUN active without memory state, Wi-Fi cleared, Thunderbolt Bridge leftover.
            let win_cfg = WindowsProxyConfig {
                flags: 3,
                server: "http=127.0.0.1:7898;https=127.0.0.1:7898;socks=127.0.0.1:7898".into(),
                bypass: "<local>".into(),
                pac_url: String::new(),
            };
            let leftover_tb = ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                windows: Some(win_cfg.clone()),
                ..Default::default()
            };
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Wi-Fi".into(), ServiceSnapshot::default());
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("Thunderbolt Bridge".into(), leftover_tb.clone());
            backend
                .inner
                .disable_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push("Thunderbolt Bridge".into());

            let mgr_restarted = manager_with(backend.clone(), &dir);
            assert!(mgr_restarted.disable_from_diagnosis(7898, true).is_err());
            assert!(
                !mgr_restarted.tun_journal_path().exists(),
                "tun-proxy-journal.json must be rolled back on disable failure"
            );
            assert!(
                mgr_restarted.journal_path.exists(),
                "sysproxy-journal.json must remain for retry"
            );
            assert_eq!(
                backend.service_snapshot("Thunderbolt Bridge").unwrap(),
                leftover_tb
            );

            // Retry after clearing failure: succeeds and records windows_suspended_from.
            backend
                .inner
                .disable_fail_on
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            mgr_restarted.disable_from_diagnosis(7898, true).unwrap();
            assert!(!mgr_restarted.journal_path.exists());
            assert!(mgr_restarted.tun_journal_path().exists());
            let saved: SuspendedSysProxy =
                serde_json::from_slice(&std::fs::read(mgr_restarted.tun_journal_path()).unwrap())
                    .unwrap();
            assert_eq!(
                saved.windows_suspended_from.get("Thunderbolt Bridge"),
                Some(&win_cfg)
            );
        }

        #[test]
        fn diagnosis_enable_clears_partial_optional_vpn_service_without_looping() {
            let dir = tempfile::tempdir().unwrap();
            let backend = FakeBackend::new(&["Wi-Fi", "Tailscale"]).with_optional(&["Tailscale"]);
            let mgr = manager_with(backend.clone(), &dir);
            mgr.enable(7898).unwrap();
            backend
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    "Tailscale".into(),
                    ServiceSnapshot {
                        web: Some(ProxyEndpoint {
                            host: "127.0.0.1".into(),
                            port: 7898,
                        }),
                        ..Default::default()
                    },
                );

            assert!(matches!(
                mgr.inspect(7898).unwrap(),
                ProxyInspection::PartialOwn { ref partial, .. } if partial == &vec!["Tailscale".to_string()]
            ));
            mgr.enable_from_diagnosis(7898).unwrap();
            assert_eq!(mgr.inspect(7898).unwrap(), ProxyInspection::Configured);
            assert!(SysProxyManager::<FakeBackend>::proxy_is_disabled(
                &backend.service_snapshot("Tailscale").unwrap()
            ));
        }

        #[test]
        fn non_tun_clear_partial_own_handles_stale_journal_port_and_restores_partial_preset() {
            // Part A: journal.port (7897) differs from current inspected port (7898).
            let dir_a = tempfile::tempdir().unwrap();
            let backend_a = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"]);
            let mgr_old = manager_with(backend_a.clone(), &dir_a);
            mgr_old.enable(7897).unwrap();
            backend_a.enable_service("Wi-Fi", 7898, &[]).unwrap();
            backend_a.disable_service("Thunderbolt Bridge").unwrap();

            let mgr_new = manager_with(backend_a.clone(), &dir_a);
            mgr_new.disable_from_diagnosis(7898, false).unwrap();
            assert_eq!(mgr_new.inspect(7898).unwrap(), ProxyInspection::Off);
            assert!(!mgr_new.journal_path.exists());

            // Part B: partial service with pre-Crossbow preset in journal is restored, not wiped.
            let dir_b = tempfile::tempdir().unwrap();
            let preset_9000 = ServiceSnapshot {
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                secure: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                socks: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                ..Default::default()
            };
            let backend_b = FakeBackend::new(&["Wi-Fi", "Thunderbolt Bridge"])
                .with_preset("Wi-Fi", preset_9000.clone())
                .with_preset("Thunderbolt Bridge", preset_9000.clone());
            let mgr_b = manager_with(backend_b.clone(), &dir_b);
            mgr_b.enable(7898).unwrap();
            backend_b
                .inner
                .current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    "Thunderbolt Bridge".into(),
                    ServiceSnapshot {
                        web: Some(ProxyEndpoint {
                            host: "127.0.0.1".into(),
                            port: 7898,
                        }),
                        ..Default::default()
                    },
                );

            mgr_b.disable_from_diagnosis(7898, false).unwrap();
            assert_eq!(backend_b.service_snapshot("Wi-Fi").unwrap(), preset_9000);
            assert_eq!(
                backend_b.service_snapshot("Thunderbolt Bridge").unwrap(),
                preset_9000
            );
        }

        #[test]
        fn strip_own_endpoints_clears_windows_config_when_crossbow_port_is_stripped() {
            let win_cfg = WindowsProxyConfig {
                flags: 3,
                server: "http=127.0.0.1:7898;https=127.0.0.1:9000;socks=127.0.0.1:7898".into(),
                bypass: "localhost".into(),
                pac_url: String::new(),
            };
            let mixed = ServiceSnapshot {
                windows: Some(win_cfg.clone()),
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                secure: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                socks: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                bypass: Some("localhost".into()),
            };
            let stripped = SysProxyManager::<FakeBackend>::strip_own_endpoints(&mixed, 7898);
            assert!(stripped.windows.is_none());
            assert!(stripped.web.is_none());
            assert_eq!(
                stripped.secure,
                Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                })
            );
            assert!(stripped.socks.is_none());
            assert_eq!(stripped.bypass.as_deref(), Some("localhost"));

            let all_own = ServiceSnapshot {
                windows: Some(win_cfg.clone()),
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7898,
                }),
                secure: None,
                socks: None,
                bypass: Some("localhost".into()),
            };
            let stripped_off = SysProxyManager::<FakeBackend>::strip_own_endpoints(&all_own, 7898);
            assert_eq!(stripped_off, ServiceSnapshot::default());

            let untouched = ServiceSnapshot {
                windows: Some(win_cfg.clone()),
                web: Some(ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 9000,
                }),
                secure: None,
                socks: None,
                bypass: Some("localhost".into()),
            };
            let kept = SysProxyManager::<FakeBackend>::strip_own_endpoints(&untouched, 7898);
            assert_eq!(kept.windows, Some(win_cfg));
        }
    }
}
