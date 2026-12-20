//! macOS TUN 路由检测与默认路由占用检查。

use std::collections::BTreeSet;

/// 物理网络是否有原生（非隧道）IPv6 默认路由。TUN 的 inet6 地址/分流
/// 路由注入与 dns.ipv6 仅在原生 v6 可达时才有意义：v4-only 网络上
/// DIRECT 的 v6 目的地从物理网卡发不出去（#136 实测 no route to host）。
/// netstat 失败按「有 v6」处理（fail-open 保持现行为）。
pub fn has_native_ipv6() -> bool {
    let Ok(output) = std::process::Command::new("netstat")
        .args(["-rn", "-f", "inet6"])
        .output()
    else {
        return true;
    };
    native_v6_default(&String::from_utf8_lossy(&output.stdout))
}

/// netstat -rn -f inet6 行解析：存在 default 路由且出口接口不是 utun
/// 即为原生 v6（fe80 网关经物理口也算——路由器通告的原生 v6 常见形态）。
/// 列结构复用 coexist 的按空白切列模式：Dest Gateway Flags Netif [Expire]。
pub(super) fn native_v6_default(text: &str) -> bool {
    text.lines().any(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        match cols.as_slice() {
            [dest, _gateway, _flags, netif, ..] => *dest == "default" && !netif.starts_with("utun"),
            _ => false,
        }
    })
}

/// TUN 接管漂移检测（#154）：捕获路由在位是唯一不变量。系统 DNS 停在
/// 路由器/公共 DNS 是健康稳态——dns-hijack any:53 会在捕获路由把 :53
/// 查询带进 TUN 时劫持返回 fake-ip，DNS 指向哪与接管无关（把 DNS 纳入
/// 检查曾造成永久误判漂移、TUN 每 15 秒重建立一次，#163）。
/// netstat 失败按「在位」处理（fail-open 保持现行为）。
#[cfg(target_os = "macos")]
pub fn takeover_drift() -> bool {
    !capture_route_present()
}

/// v4 捕获路由在位：default 或分片默认路由经全局（非 IFSCOPE）TUN 接口
#[cfg(target_os = "macos")]
pub(super) fn capture_route_present() -> bool {
    let Ok(output) = std::process::Command::new("netstat")
        .args(["-rn", "-f", "inet"])
        .output()
    else {
        return true;
    };
    capture_route_present_in(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(target_os = "macos")]
pub(super) fn capture_route_present_in(table: &str) -> bool {
    parse_ipv4_routes(table)
        .iter()
        .any(is_global_tunnel_default)
}

/// Verify only routes on the device identified by Crossbow's live controller.
#[cfg(target_os = "macos")]
pub(crate) fn diagnostic_capture_route(device: &str) -> Option<bool> {
    ipv4_routes().ok().map(|routes| {
        routes
            .iter()
            .any(|route| route.interface == device && is_global_tunnel_default(route))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ipv4Route {
    pub(super) destination: String,
    pub(super) flags: String,
    pub(super) interface: String,
}

pub(super) fn parse_ipv4_routes(table: &str) -> Vec<Ipv4Route> {
    table
        .lines()
        .filter_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            let (Some(destination), Some(flags), Some(interface)) =
                (fields.first(), fields.get(2), fields.get(3))
            else {
                return None;
            };
            if *destination == "Destination" {
                return None;
            }
            Some(Ipv4Route {
                destination: (*destination).to_string(),
                flags: (*flags).to_string(),
                interface: (*interface).to_string(),
            })
        })
        .collect()
}

/// macOS `I`（RTF_IFSCOPE）为接口限定路由（如 Tailscale 纯组网），不接管全局默认流量。
pub(super) fn is_global_tunnel_default(route: &Ipv4Route) -> bool {
    is_default_route(&route.destination)
        && !route.flags.contains('I')
        && route.interface.starts_with("utun")
}

/// Mihomo's macOS auto-route installs the 1.0.0.0/8 route. If another tunnel
/// already owns it, mihomo can report a healthy controller while its TUN
/// listener failed. Catch this before changing the saved switch or proxy.
pub(super) fn ipv4_routes() -> Result<Vec<Ipv4Route>, String> {
    let output = std::process::Command::new("netstat")
        .args(["-rn", "-f", "inet"])
        .output()
        .map_err(|e| crate::trf!("检查 TUN 路由失败：{e}", "Failed to check TUN routes: {e}"))?;
    if !output.status.success() {
        return Err(crate::tr_msg("检查 TUN 路由失败", "Failed to check TUN routes").into());
    }
    Ok(parse_ipv4_routes(&String::from_utf8_lossy(&output.stdout)))
}

pub(super) fn global_tunnel_default_routes_in(routes: &[Ipv4Route]) -> BTreeSet<(String, String)> {
    routes
        .iter()
        .filter(|route| is_global_tunnel_default(route))
        .map(|route| (route.destination.clone(), route.interface.clone()))
        .collect()
}

pub(super) fn tun_capture_routes() -> Result<BTreeSet<(String, String)>, String> {
    Ok(global_tunnel_default_routes_in(&ipv4_routes()?))
}

/// macOS renders a full-default route as 1, 2/7, 4/6, ..., 128.0/1 instead of
/// a literal 0.0.0.0/0. Treat any utun-owned prefix in that set as a tunnel.
pub(super) fn is_default_route(destination: &str) -> bool {
    matches!(destination, "0" | "0/0" | "0/1" | "0.0.0.0/0" | "default")
        || matches!(destination, "1" | "1/8" | "1.0.0.0/8")
        || matches!(
            destination,
            "2/7" | "4/6" | "8/5" | "16/4" | "32/3" | "64/2" | "128.0/1"
        )
}

pub(super) fn ensure_route_available_in(
    routes: &[Ipv4Route],
) -> Result<BTreeSet<(String, String)>, String> {
    for route in routes {
        // 只有非 scoped（全局）utun 默认路由才是"其他隧道"——物理网卡默认网关与
        // Tailscale 纯组网的 IFSCOPE(I) 路由不占用全局默认流量。
        if is_global_tunnel_default(route) {
            return Err(crate::trf!(
                "已有其他隧道占用默认路由（{}）。请关闭其他代理或 VPN 的 TUN 模式后重试",
                "Another tunnel owns the default route ({}). Turn off TUN in the other proxy/VPN and retry",
                route.interface
            ));
        }
    }
    Ok(global_tunnel_default_routes_in(routes))
}

pub(super) fn ensure_route_available() -> Result<BTreeSet<(String, String)>, String> {
    ensure_route_available_in(&ipv4_routes()?)
}
