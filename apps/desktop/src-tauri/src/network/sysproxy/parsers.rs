//! macOS `networksetup` 输出解析辅助函数。

#[cfg(any(target_os = "macos", test))]
use std::collections::BTreeSet;

use super::ProxyEndpoint;

/// 解析 `-listallnetworkservices` 输出：跳过说明行，跳过禁用（`*`）服务。
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(super) fn parse_services(output: &str) -> Vec<String> {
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
pub(super) fn parse_optional_vpn_services(output: &str) -> BTreeSet<String> {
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
pub(super) fn parse_bypass_domains(output: &str) -> Vec<String> {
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
pub(super) fn parse_endpoint(output: &str) -> Option<ProxyEndpoint> {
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
pub(super) fn parse_proxy_enabled(output: &str) -> bool {
    output.lines().any(|l| {
        let l = l.trim();
        l.starts_with("Enabled:") && l.ends_with("Yes")
    })
}
