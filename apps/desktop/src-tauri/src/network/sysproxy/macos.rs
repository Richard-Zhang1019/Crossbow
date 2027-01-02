//! macOS `networksetup` 系统代理后端实现。

use std::collections::{BTreeMap, BTreeSet};

use super::*;

/// macOS `networksetup` 实现。
#[cfg(target_os = "macos")]
pub struct NetworkSetup;

#[cfg(target_os = "macos")]
impl NetworkSetup {
    /// 只读命令无需提权，固定系统路径以避免 PATH 劫持。
    pub(super) fn run(args: &[&str]) -> Result<String, String> {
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
    pub(super) fn error_detail(out: &std::process::Output) -> String {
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

    /// 原始 Enabled 位与端点都一致才可跳过恢复，避免漏掉已开启但端口无效的槽位。
    pub(super) fn slot_matches(output: &str, expected: &Option<ProxyEndpoint>) -> bool {
        parse_proxy_enabled(output) == expected.is_some() && parse_endpoint(output) == *expected
    }

    /// 任一槽位只要显示 Enabled: Yes（即使 Port: 0）或解析出端点即视为活跃代理。
    pub(super) fn parse_slot_active(output: &str) -> bool {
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

    /// 使用当前进程已有权限直接执行 `/usr/sbin/networksetup`，不调用 shell 或 osascript。
    pub(super) fn run_unattended(commands: &[Vec<String>], restoring: bool) -> Result<(), String> {
        Self::run_unattended_until(commands, restoring, std::time::Duration::from_secs(10))
    }

    pub(super) fn run_unattended_until(
        commands: &[Vec<String>],
        restoring: bool,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        let batch: Vec<(&str, &[String])> = commands
            .iter()
            .map(|args| ("/usr/sbin/networksetup", args.as_slice()))
            .collect();
        Self::run_commands_until(&batch, restoring, timeout)
    }

    pub(super) fn run_commands_until(
        commands: &[(&str, &[String])],
        restoring: bool,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        use std::io::{Read, Seek, SeekFrom};
        use std::os::unix::process::CommandExt;
        if commands.is_empty() {
            return Ok(());
        }
        let output = tempfile::tempfile().map_err(|e| e.to_string())?;
        let mut reader = output.try_clone().map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + timeout;
        let mut last_failure: Option<std::process::ExitStatus> = None;
        for (program, args) in commands {
            if std::time::Instant::now() >= deadline {
                return Err(crate::tr_msg(
                    "后台系统代理恢复超时，请手动重新开启系统代理",
                    "Background system proxy recovery timed out; re-enable system proxy manually",
                )
                .into());
            }
            let stdout = output.try_clone().map_err(|e| e.to_string())?;
            let stderr = output.try_clone().map_err(|e| e.to_string())?;
            let mut child = std::process::Command::new(program)
                .args(*args)
                .process_group(0)
                .stdout(stdout)
                .stderr(stderr)
                .spawn()
                .map_err(|error| {
                    crate::trf!(
                        "后台系统代理恢复失败：{error}",
                        "Background system proxy recovery failed: {error}"
                    )
                })?;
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
            if !status.success() {
                last_failure = Some(status);
                if !restoring {
                    break;
                }
            }
        }
        if let Some(status) = last_failure {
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
        } else {
            Ok(())
        }
    }

    /// 生成单个服务的开启命令，供整批执行与单服务调用共用。
    pub(super) fn enable_commands(
        service: &str,
        port: u16,
        extra_bypass: &[String],
    ) -> Vec<Vec<String>> {
        let port = port.to_string();
        let mut commands: Vec<Vec<String>> = [
            "-setwebproxy",
            "-setsecurewebproxy",
            "-setsocksfirewallproxy",
        ]
        .iter()
        .map(|setter| {
            vec![
                (*setter).to_string(),
                service.to_string(),
                "127.0.0.1".to_string(),
                port.clone(),
            ]
        })
        .collect();
        let merged = crossbow_core::model::merge_bypass_domains(BYPASS_DOMAINS, extra_bypass);
        let mut bypass = vec!["-setproxybypassdomains".to_string(), service.to_string()];
        bypass.extend(merged);
        commands.push(bypass);
        commands
    }

    /// 生成三个代理槽位的关闭命令。
    fn disable_commands(service: &str) -> Vec<Vec<String>> {
        [
            "-setwebproxystate",
            "-setsecurewebproxystate",
            "-setsocksfirewallproxystate",
        ]
        .iter()
        .map(|setter| {
            vec![
                (*setter).to_string(),
                service.to_string(),
                "off".to_string(),
            ]
        })
        .collect()
    }

    /// 按快照生成恢复命令，保留原代理端点与绕过列表。
    fn restore_commands(service: &str, snapshot: &ServiceSnapshot) -> Vec<Vec<String>> {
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
                Some(endpoint) => vec![
                    setter.to_string(),
                    service.to_string(),
                    endpoint.host.clone(),
                    endpoint.port.to_string(),
                ],
                None => vec![
                    state_setter.to_string(),
                    service.to_string(),
                    "off".to_string(),
                ],
            });
        }
        if let Some(bypass) = &snapshot.bypass {
            let mut args = vec!["-setproxybypassdomains".to_string(), service.to_string()];
            args.extend(bypass.lines().map(str::to_string));
            if args.len() == 2 {
                args.push("Empty".to_string());
            }
            commands.push(args);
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
