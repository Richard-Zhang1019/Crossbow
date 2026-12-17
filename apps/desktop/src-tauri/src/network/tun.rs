//! TUN 模式特权支撑（macOS）。
//!
//! 思路（对齐 ClashX/Clash Verge）：内核以内置 sing-tun 直接打开系统 utun
//! 接口需要 **root 权限**。不走 LaunchDaemon/SMJobBless 重方案，采用一次性
//! setuid：管理员授权后把内核二进制 chown root + chmod u+s（持久生效，重启
//! 不需要再次授权），应用此后正常拉起内核，子进程自动继承 root 身份。
//!
//! 授权后的版本化副本保留 setuid，关闭 TUN 时不重复请求管理员授权。
//! 仅 macOS；Windows 的 TUN 走 wintun + 服务，属 M1.5 后续。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::AppState;

/// 内核二进制的 setuid 状态（必须为 root 属主、非符号链接、常规文件、无组写/其他用户写/全局可执行）。
fn current_uid() -> u32 {
    unsafe { libc::geteuid() }
}

fn current_gid() -> u32 {
    unsafe { libc::getegid() }
}

fn is_root_setuid_mode(
    is_symlink: bool,
    is_file: bool,
    uid: u32,
    gid: u32,
    expected_gid: u32,
    mode: u32,
) -> bool {
    !is_symlink
        && is_file
        && uid == 0
        && gid == expected_gid
        && (mode & 0o7027) == 0o4000
        && (mode & 0o550) == 0o550
}

pub fn is_setuid(bin: &std::path::Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(meta) = std::fs::symlink_metadata(bin) else {
        return false;
    };
    is_root_setuid_mode(
        meta.file_type().is_symlink(),
        meta.is_file(),
        meta.uid(),
        meta.gid(),
        current_gid(),
        meta.permissions().mode(),
    )
}

fn is_private_owned_dir(dir: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    !meta.file_type().is_symlink()
        && meta.is_dir()
        && meta.uid() == current_uid()
        && (meta.permissions().mode() & 0o7777) == 0o700
}

/// 路径是否指向 `data_dir/tun-binaries/`（兼容 `data_dir` 或目标路径祖先含符号链接的规范化路径）。
pub(crate) fn is_tun_binary_path(data_dir: &Path, path: &Path) -> bool {
    let raw_tun_dir = data_dir.join("tun-binaries");
    if path.starts_with(&raw_tun_dir) {
        return true;
    }
    let Ok(canonical_tun_dir) = std::fs::canonicalize(data_dir).map(|d| d.join("tun-binaries"))
    else {
        return false;
    };
    path.starts_with(&canonical_tun_dir)
        || std::fs::canonicalize(path)
            .ok()
            .is_some_and(|canon| canon.starts_with(&canonical_tun_dir))
}

fn verify_private_owned_dir(dir: &Path) -> Result<(), String> {
    if is_private_owned_dir(dir) {
        Ok(())
    } else {
        Err(crate::trf!(
            "TUN 目录权限或属主无效：{}",
            "TUN directory ownership or permissions are invalid: {}",
            dir.display()
        ))
    }
}

fn safe_path_str(path: &Path) -> Result<&str, String> {
    let text = path.to_str().ok_or_else(|| {
        crate::tr_msg(
            "TUN 路径包含无效 UTF-8 字符",
            "TUN path contains invalid UTF-8",
        )
        .to_string()
    })?;
    if text.is_empty()
        || !path.is_absolute()
        || text.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n'))
    {
        return Err(crate::tr_msg(
            "TUN 路径必须是绝对路径且不能包含控制字符",
            "TUN path must be an absolute path without control characters",
        )
        .to_string());
    }
    Ok(text)
}

fn sha256_file_nofollow(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| {
            crate::trf!(
                "读取 TUN 内核以校验 SHA-256 失败：{e}",
                "Failed to open TUN core binary for SHA-256 verification: {e}"
            )
        })?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(crate::tr_msg(
            "TUN 内核必须为非空常规文件",
            "TUN core binary must be a non-empty regular file",
        )
        .to_string());
    }
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).map_err(|e| {
        crate::trf!(
            "计算 TUN 内核 SHA-256 失败：{e}",
            "Failed to compute TUN core SHA-256: {e}"
        )
    })?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn validate_sha256_hex(hex: &str) -> Result<(), String> {
    if hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(crate::tr_msg("无效的 SHA-256 摘要格式", "Invalid SHA-256 digest").to_string())
    }
}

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
fn native_v6_default(text: &str) -> bool {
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
fn capture_route_present() -> bool {
    let Ok(output) = std::process::Command::new("netstat")
        .args(["-rn", "-f", "inet"])
        .output()
    else {
        return true;
    };
    capture_route_present_in(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(target_os = "macos")]
fn capture_route_present_in(table: &str) -> bool {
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

struct TunTarget {
    canonical_data_dir: PathBuf,
    source: PathBuf,
    source_sha256: String,
    tun_binaries_dir: PathBuf,
    version_dir: PathBuf,
    target: PathBuf,
}

/// 解析要授权的权威源内核并确定版本化目标路径（仅读取摘要与版本号，不在用户目录预先落盘）。
fn resolve_tun_target(data_dir: &Path, source: &Path) -> Result<TunTarget, String> {
    let need = if crate::engine::download::is_core_bin(source, "sing-box") {
        "sing-box"
    } else if crate::engine::download::is_core_bin(source, "mihomo") {
        "mihomo"
    } else {
        return Err(crate::tr_msg(
            "不支持的 TUN 内核可执行文件名",
            "Unsupported TUN core binary filename",
        )
        .to_string());
    };
    let canonical_data_dir = std::fs::canonicalize(data_dir).map_err(|e| {
        crate::trf!(
            "解析应用数据目录失败：{e}",
            "Failed to canonicalize app data directory: {e}"
        )
    })?;
    safe_path_str(&canonical_data_dir)?;
    let tun_binaries_dir = canonical_data_dir.join("tun-binaries");
    let source_is_tun_copy = is_tun_binary_path(data_dir, source);
    let effective_source = if source_is_tun_copy {
        crate::engine::download::resolve_core_for(&canonical_data_dir, Some(need))
            .ok_or_else(|| crate::engine::flow::missing_core_error(need))?
    } else {
        source.to_path_buf()
    };

    let source_meta = std::fs::symlink_metadata(&effective_source).map_err(|e| {
        crate::trf!(
            "检查 TUN 源内核失败：{e}",
            "Failed to inspect source TUN core binary: {e}"
        )
    })?;
    if source_meta.file_type().is_symlink() || !source_meta.is_file() {
        return Err(crate::tr_msg(
            "TUN 源内核必须是常规文件，不能为符号链接",
            "Source TUN core must be a regular file, not a symlink",
        )
        .to_string());
    }
    let canonical_source = std::fs::canonicalize(&effective_source).map_err(|e| {
        crate::trf!(
            "解析 TUN 源内核路径失败：{e}",
            "Failed to canonicalize source TUN core binary: {e}"
        )
    })?;
    safe_path_str(&canonical_source)?;
    let source_sha256 = sha256_file_nofollow(&canonical_source)?;

    let output = crate::process::command(&canonical_source)
        .arg(if need == "sing-box" { "version" } else { "-v" })
        .output()
        .map_err(|e| crate::trf!("读取内核版本失败：{e}", "Failed to read core version: {e}"))?;
    if !output.status.success() {
        return Err(crate::tr_msg("读取内核版本失败", "Failed to read core version").into());
    }
    let version = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(128)
        .collect::<String>();
    if version.is_empty() {
        return Err(crate::tr_msg("内核未返回版本信息", "Core did not return version info").into());
    }
    let name = canonical_source.file_name().ok_or_else(|| {
        crate::tr_msg("内核路径缺少文件名", "Core path is missing a filename").to_string()
    })?;
    let version_dir = tun_binaries_dir.join(&version);
    let target = version_dir.join(name);
    Ok(TunTarget {
        canonical_data_dir,
        source: canonical_source,
        source_sha256,
        tun_binaries_dir,
        version_dir,
        target,
    })
}

fn build_authorize_script(
    source: &Path,
    tun_binaries_dir: &Path,
    version_dir: &Path,
    target: &Path,
    expected_sha256: &str,
    owner_uid: u32,
    owner_gid: u32,
) -> Result<String, String> {
    let src = crate::engine::manager::shell_quote(safe_path_str(source)?);
    let root_dir = crate::engine::manager::shell_quote(safe_path_str(tun_binaries_dir)?);
    let ver_dir = crate::engine::manager::shell_quote(safe_path_str(version_dir)?);
    let dst = crate::engine::manager::shell_quote(safe_path_str(target)?);
    validate_sha256_hex(expected_sha256)?;
    let expected = crate::engine::manager::shell_quote(expected_sha256);
    Ok(format!(
        "set -eu\n\
umask 077\n\
export PATH=/usr/bin:/bin:/usr/sbin:/sbin\n\
unset PERL5OPT PERL5LIB PERLLIB ENV BASH_ENV IFS\n\
src={src}\n\
root_dir={root_dir}\n\
ver_dir={ver_dir}\n\
target={dst}\n\
expected={expected}\n\
owner_uid={owner_uid}\n\
owner_gid={owner_gid}\n\
stage=$(/usr/bin/mktemp -d /private/tmp/crossbow-tun-auth.XXXXXX)\n\
trap '/bin/rm -rf -- \"$stage\"' EXIT\n\
trap 'exit 130' INT\n\
trap 'exit 143' TERM\n\
trap 'exit 129' HUP\n\
[ ! -L \"$src\" ] || exit 1\n\
[ -f \"$src\" ] || exit 1\n\
/bin/cp -- \"$src\" \"$stage/core\"\n\
[ ! -L \"$stage/core\" ] || exit 1\n\
[ -f \"$stage/core\" ] || exit 1\n\
actual=$(/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin /usr/bin/shasum -a 256 < \"$stage/core\" | /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin /usr/bin/awk '{{print $1}}')\n\
[ \"$actual\" = \"$expected\" ] || exit 1\n\
/usr/sbin/chown -- \"0:$owner_gid\" \"$stage/core\"\n\
/bin/chmod -- 4750 \"$stage/core\"\n\
for d in \"$root_dir\" \"$ver_dir\"; do\n\
  [ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$d\")\" = \"Directory:$owner_uid:700\" ] || exit 1\n\
done\n\
[ ! -L \"$target\" ] || exit 1\n\
[ ! -d \"$target\" ] || exit 1\n\
/bin/mv -f -- \"$stage/core\" \"$target\"\n\
[ ! -L \"$target\" ] || exit 1\n\
[ -f \"$target\" ] || exit 1"
    ))
}

/// Remove authorized kernel copies for older versions once the current copy is
/// ready. Version directories are created by this app under data_dir, and the
/// current version is retained so a failed/partial upgrade cannot delete the
/// binary that is about to be launched.
fn cleanup_stale_tun_binaries(data_dir: &Path, current_bin: &Path) {
    let binaries_dir = data_dir.join("tun-binaries");
    let Ok(meta) = std::fs::symlink_metadata(&binaries_dir) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    let current_version_dir = current_bin.parent();
    let Ok(entries) = std::fs::read_dir(&binaries_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let version_dir = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if current_version_dir == Some(version_dir.as_path()) || kind.is_symlink() || !kind.is_dir()
        {
            continue;
        }
        if let Err(error) = std::fs::remove_dir_all(&version_dir) {
            eprintln!(
                "tun: failed to remove stale authorized kernel copy {}: {error}",
                version_dir.display()
            );
        }
    }
}

/// 确保 TUN 目标内核是受限的 setuid root（`04750`、用户私有 `0700` 目录且 SHA-256 一致），并返回持久化副本路径。
pub fn ensure_root_binary(state: &AppState, source: &Path) -> Result<PathBuf, String> {
    let plan = resolve_tun_target(&state.data_dir, source)?;
    crossbow_core::secure_write::ensure_private_dir(&plan.tun_binaries_dir)
        .map_err(|e| format!("prepare tun-binaries directory: {e}"))?;
    crossbow_core::secure_write::ensure_private_dir(&plan.version_dir)
        .map_err(|e| format!("prepare tun version directory: {e}"))?;
    verify_private_owned_dir(&plan.tun_binaries_dir)?;
    verify_private_owned_dir(&plan.version_dir)?;

    if let Ok(meta) = std::fs::symlink_metadata(&plan.target) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(crate::tr_msg(
                "TUN 授权内核目标路径异常（不能是符号链接或目录）",
                "Authorized TUN core target cannot be a symlink or directory",
            )
            .to_string());
        }
    }

    let already_valid = is_setuid(&plan.target)
        && sha256_file_nofollow(&plan.target).is_ok_and(|hash| hash == plan.source_sha256);
    if !already_valid {
        crate::lifecycle::authorization::require_interactive()?;
        let script = build_authorize_script(
            &plan.source,
            &plan.tun_binaries_dir,
            &plan.version_dir,
            &plan.target,
            &plan.source_sha256,
            current_uid(),
            current_gid(),
        )?;
        let applescript = crate::engine::manager::privileged_shell_script(&script);
        let out = crate::process::command("/usr/bin/osascript")
            .args(["-e", &applescript])
            .output()
            .map_err(|e| format!("run osascript: {e}"))?;
        if !out.status.success() {
            return Err(crate::trf!(
                "管理员授权失败：{}",
                "Administrator authorization failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        verify_private_owned_dir(&plan.tun_binaries_dir)?;
        verify_private_owned_dir(&plan.version_dir)?;
        if !is_setuid(&plan.target) {
            return Err(crate::tr_msg(
                "提权后 root setuid (04750) 校验未通过",
                "root setuid (04750) verification failed after authorization",
            )
            .into());
        }
        let actual_sha256 = sha256_file_nofollow(&plan.target)?;
        if actual_sha256 != plan.source_sha256 {
            return Err(crate::tr_msg(
                "提权后的 TUN 内核 SHA-256 与源内核不一致",
                "Authorized TUN core SHA-256 mismatch",
            )
            .into());
        }
    }
    cleanup_stale_tun_binaries(&plan.canonical_data_dir, &plan.target);
    Ok(plan.target)
}

/// 是否存在已授权（root `04750`、位于私有 `0700` 目录树内且非符号链接）的 TUN 内核副本。
pub fn authorized_copy_exists(data_dir: &std::path::Path, need: &str) -> bool {
    let bin_name = crate::engine::download::core_bin_file(need);
    let tun_binaries = data_dir.join("tun-binaries");
    if !is_private_owned_dir(&tun_binaries) {
        return false;
    }
    let Ok(versions) = std::fs::read_dir(&tun_binaries) else {
        return false;
    };
    for version in versions.flatten() {
        let Ok(kind) = version.file_type() else {
            continue;
        };
        if kind.is_symlink() || !kind.is_dir() {
            continue;
        }
        let version_dir = version.path();
        if !is_private_owned_dir(&version_dir) {
            continue;
        }
        if is_setuid(&version_dir.join(&bin_name)) {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ipv4Route {
    destination: String,
    flags: String,
    interface: String,
}

fn parse_ipv4_routes(table: &str) -> Vec<Ipv4Route> {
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
fn is_global_tunnel_default(route: &Ipv4Route) -> bool {
    is_default_route(&route.destination)
        && !route.flags.contains('I')
        && route.interface.starts_with("utun")
}

/// Mihomo's macOS auto-route installs the 1.0.0.0/8 route. If another tunnel
/// already owns it, mihomo can report a healthy controller while its TUN
/// listener failed. Catch this before changing the saved switch or proxy.
fn ipv4_routes() -> Result<Vec<Ipv4Route>, String> {
    let output = std::process::Command::new("netstat")
        .args(["-rn", "-f", "inet"])
        .output()
        .map_err(|e| crate::trf!("检查 TUN 路由失败：{e}", "Failed to check TUN routes: {e}"))?;
    if !output.status.success() {
        return Err(crate::tr_msg("检查 TUN 路由失败", "Failed to check TUN routes").into());
    }
    Ok(parse_ipv4_routes(&String::from_utf8_lossy(&output.stdout)))
}

fn global_tunnel_default_routes_in(routes: &[Ipv4Route]) -> BTreeSet<(String, String)> {
    routes
        .iter()
        .filter(|route| is_global_tunnel_default(route))
        .map(|route| (route.destination.clone(), route.interface.clone()))
        .collect()
}

fn tun_capture_routes() -> Result<BTreeSet<(String, String)>, String> {
    Ok(global_tunnel_default_routes_in(&ipv4_routes()?))
}

/// macOS renders a full-default route as 1, 2/7, 4/6, ..., 128.0/1 instead of
/// a literal 0.0.0.0/0. Treat any utun-owned prefix in that set as a tunnel.
fn is_default_route(destination: &str) -> bool {
    matches!(destination, "0" | "0/0" | "0/1" | "0.0.0.0/0" | "default")
        || matches!(destination, "1" | "1/8" | "1.0.0.0/8")
        || matches!(
            destination,
            "2/7" | "4/6" | "8/5" | "16/4" | "32/3" | "64/2" | "128.0/1"
        )
}

fn ensure_route_available_in(routes: &[Ipv4Route]) -> Result<BTreeSet<(String, String)>, String> {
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

fn ensure_route_available() -> Result<BTreeSet<(String, String)>, String> {
    ensure_route_available_in(&ipv4_routes()?)
}

/// Controller readiness alone does not prove that the TUN listener started.
/// Mihomo logs route and interface failures after the controller comes up.
fn wait_tun_listener(
    state: &AppState,
    previous_routes: &BTreeSet<(String, String)>,
) -> Result<(), String> {
    let deadline = Instant::now() + crate::engine::timing::TUN_LISTENER_DEADLINE;
    let log_path = state.data_dir.join("runtime/core-stdio.log");
    loop {
        // 内核日志无上限：只看末尾 256 KiB，别把整个文件读进内存。
        if let Ok(log) = crate::platform::fs_perms::read_tail_utf8(&log_path, 256 * 1024) {
            if let Some(line) = log
                .lines()
                .find(|line| line.contains("Start TUN listening error"))
            {
                let detail = line.split("msg=").last().unwrap_or(line).trim_matches('"');
                return Err(crate::trf!(
                    "TUN 接管失败：{detail}",
                    "TUN capture failed: {detail}"
                ));
            }
        }
        match state.core().status() {
            crate::CoreStatus::Crashed(error) => return Err(error),
            crate::CoreStatus::Stopped => {
                return Err(crate::tr_msg(
                    "TUN 内核在路由就绪前已停止",
                    "TUN core stopped before routes became ready",
                )
                .into())
            }
            _ => {}
        }
        // A ready controller does not prove that the virtual interface took
        // over traffic. Only non-IFSCOPE default/split routes on utun prove TUN capture
        // (dynamic Tailscale host/IFSCOPE routes must not cause false-positive readiness).
        if tun_capture_routes()?
            .difference(previous_routes)
            .next()
            .is_some()
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(crate::tr_msg(
                "TUN 内核已启动，但未检测到新的 utun 路由；请检查内核日志",
                "TUN core started, but no new utun route appeared; check core logs",
            )
            .into());
        }
        std::thread::sleep(crate::engine::timing::TUN_LISTENER_POLL);
    }
}

/// Crossbow's own system proxy may share the running core with TUN. A proxy
/// left by another client is still suspended so it cannot bypass this tunnel.
pub fn toggle_tun(state: &AppState, enable: bool) -> Result<(), String> {
    // Serialize the entire transition with core start/restart and the health
    // monitor. The saved flag must never get ahead of a failed stop.
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let _transition = state.begin_config_transition();
    toggle_tun_locked(state, enable)
}

/// 健康检查重建立。先拿到与开关相同的锁，再读标志。
/// 用户已经关掉时直接返回，避免「关了又被打开」。
pub fn reestablish_if_enabled(state: &AppState) -> Result<(), String> {
    let _operation = state.core_op.lock().unwrap_or_else(|e| e.into_inner());
    state.exit.ensure_open()?;
    let _transition = state.begin_config_transition();
    let enabled = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().engine.tun_enable
    };
    if !enabled {
        return Ok(());
    }
    state.sysproxy.ensure_unattended_tun_rebuild()?;
    ensure_unattended_root(state)?;
    toggle_tun_locked(state, false)?;
    toggle_tun_locked(state, true)
}

/// 健康监测持有 core_op，且已确认当前会话与失败探测一致。
pub(crate) fn disable_for_health_locked(state: &AppState) -> Result<(), String> {
    let _transition = state.begin_config_transition();
    state.sysproxy.ensure_unattended_tun_restore()?;
    ensure_unattended_root(state)?;
    toggle_tun_locked(state, false)
}

fn has_managed_tun_config(cfg: &str) -> bool {
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(cfg) else {
        return false;
    };
    doc["tun"]["auto-route"].as_bool() == Some(true)
        && doc["tun"]["stack"].as_str() == Some("gvisor")
        && doc["tun"]["dns-mode"].as_str() == Some("native")
        && doc["dns"]["enable"].as_bool() == Some(true)
        && doc["dns"]["enhanced-mode"].as_str() == Some("fake-ip")
        && doc["sniffer"]["enable"].as_bool() == Some(true)
}

fn set_yaml_tun_enable(cfg: &str, enable: bool) -> Option<String> {
    let mut doc: serde_yaml::Value = serde_yaml::from_str(cfg).ok()?;
    let tun = doc.get_mut("tun")?.as_mapping_mut()?;
    tun.insert(
        serde_yaml::Value::from("enable"),
        serde_yaml::Value::from(enable),
    );
    serde_yaml::to_string(&doc).ok()
}

/// 自检不能触发新授权，预检必须发生在关闭 TUN 或停止内核之前。
fn ensure_unattended_root(state: &AppState) -> Result<(), String> {
    if !is_setuid(&state.core().binary_path()) {
        return Err(crate::tr_msg(
            "TUN 内核需要重新授权，请手动操作 TUN 开关",
            "TUN core requires re-authorization; toggle TUN manually",
        )
        .into());
    }
    Ok(())
}

fn toggle_tun_locked(state: &AppState, enable: bool) -> Result<(), String> {
    let previous_tun = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data().engine.tun_enable
    };
    if previous_tun == enable {
        return Ok(());
    }
    let previous_routes = if enable {
        ensure_route_available()?
    } else {
        BTreeSet::new()
    };
    let was_running = matches!(
        state.core().status(),
        crate::CoreStatus::Running | crate::CoreStatus::Starting
    );
    let previous_proxy = state.sysproxy.status();
    // Preserve Crossbow's own proxy when both switches are on. If another
    // client owns the proxy, keep its exact settings for rollback/TUN exit.
    let suspended_proxy = if enable && !previous_proxy.enabled {
        Some(state.sysproxy.suspend_for_tun()?)
    } else {
        None
    };
    // 热切换优先（#23 关闭链路根治）：内核在跑、控制器可用且当前是
    // mihomo（sing-box 的 clash_api 不支持 tun 热更新）时，直接
    // PATCH /configs 切换 tun——内核不重启，没有杀 root 内核/端口
    // 交接/重启探测，毫秒级完成。关闭后内核继续以授权副本运行
    // （非 TUN 模式），下次开 TUN 也可直接热开。
    let core_binary = state.core().binary_path();
    let hot_capable = was_running
        && state.core().controller().is_some()
        && crate::engine::download::is_core_bin(&core_binary, "mihomo")
        // 热开启要求内核已是 root 授权副本，且缓存配置仍包含 Crossbow 托管 TUN/sniffer 段；
        // 普通内核或无 TUN 注入配置时回落重启链完整注入并拉起特权副本。
        && (!enable
            || (crate::network::tun::is_setuid(&core_binary)
                && state
                    .core()
                    .current_config()
                    .as_deref()
                    .is_some_and(has_managed_tun_config)));
    if hot_capable {
        if let Some((port, secret)) = state.core().controller() {
            let client = crate::engine::api::Controller { port, secret };
            match client.patch_tun_enable(enable) {
                Ok(()) if enable => {
                    if let Err(error) = wait_tun_listener(state, &previous_routes) {
                        // 回退热开并落回重启链换 root 副本重试（保留已挂起的
                        // 系统代理快照，由重启链继续管理）
                        let _ = client.patch_tun_enable(false);
                        eprintln!("tun hot-enable failed to take effect, falling back to restart: {error}");
                    } else {
                        let save_result = {
                            let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                            store.data_mut().engine.tun_enable = enable;
                            if let Err(error) = store.save() {
                                store.data_mut().engine.tun_enable = previous_tun;
                                Err(error.to_string())
                            } else {
                                Ok(())
                            }
                        };
                        if let Err(error) = save_result {
                            let _ = client.patch_tun_enable(previous_tun);
                            let rollback_proxy = suspended_proxy.and_then(|suspended| {
                                state.sysproxy.restore_after_failed_tun(suspended).err()
                            });
                            return Err(match rollback_proxy {
                                Some(proxy_err) => crate::trf!(
                                    "{error}；恢复原系统代理失败：{proxy_err}",
                                    "{error}; failed to restore previous system proxy: {proxy_err}"
                                ),
                                None => error,
                            });
                        }
                        if let Some(updated) = state
                            .core()
                            .current_config()
                            .and_then(|cfg| set_yaml_tun_enable(&cfg, true))
                        {
                            state.core().replace_cached_config(updated);
                        }
                        return Ok(());
                    }
                    // 热开失败：落回下方重启链换 root 副本重试
                }
                Ok(()) => {
                    let save_result = {
                        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                        store.data_mut().engine.tun_enable = enable;
                        if let Err(error) = store.save() {
                            store.data_mut().engine.tun_enable = previous_tun;
                            Err(error.to_string())
                        } else {
                            Ok(())
                        }
                    };
                    if let Err(error) = save_result {
                        let _ = client.patch_tun_enable(previous_tun);
                        return Err(error);
                    }
                    if let Some(updated) = state
                        .core()
                        .current_config()
                        .and_then(|cfg| set_yaml_tun_enable(&cfg, false))
                    {
                        state.core().replace_cached_config(updated);
                    }
                    state.sysproxy.restore_after_tun()?;
                    return Ok(());
                }
                Err(error) => {
                    eprintln!("tun hot-toggle via controller failed, fallback to restart: {error}");
                }
            }
        }
    }
    if was_running && !state.core().stop() {
        if let Some(suspended) = suspended_proxy {
            state.sysproxy.restore_after_failed_tun(suspended)?;
        }
        return Err(crate::tr_msg(
            "旧内核未退出，TUN 状态未改变；请重试切换",
            "Previous core did not exit; TUN state unchanged; retry toggling",
        )
        .into());
    }
    {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.data_mut().engine.tun_enable = enable;
        if let Err(error) = store.save() {
            store.data_mut().engine.tun_enable = previous_tun;
            drop(store);
            if was_running {
                let _ = crate::start_core_locked(state);
            }
            if let Some(suspended) = suspended_proxy {
                state.sysproxy.restore_after_failed_tun(suspended)?;
            }
            return Err(error.to_string());
        }
    }
    // 开启 TUN 时即使核心原本停止，也必须启动核心，否则 UI 会显示 TUN 已开，
    // 但实际没有 utun、DNS 或日志；核心已运行时则重启以应用新配置。
    // On exit from TUN, start a regular core before restoring a proxy that
    // may point at Crossbow's mixed port, even if the TUN core already died.
    let should_start = was_running || enable || previous_tun;
    if should_start {
        let start_result = crate::start_core_locked(state)
            .and_then(|()| crate::wait_core_running(state))
            .and_then(|()| {
                if enable {
                    wait_tun_listener(state, &previous_routes)
                } else {
                    Ok(())
                }
            });
        if let Err(start_error) = start_result {
            if !enable {
                // The old TUN core has already exited. Rolling the preference
                // back to true would claim a tunnel exists when there is no
                // route or process. Restore a safe external proxy instead.
                let _ = state.core().stop();
                let proxy_result = if previous_proxy.enabled {
                    state.sysproxy.disable()
                } else {
                    state.sysproxy.recover_tun_without_core()
                };
                return Err(match proxy_result {
                    Ok(()) => crate::trf!(
                        "TUN 已关闭，但普通内核启动失败；已恢复原系统代理：{start_error}",
                        "TUN disabled, but regular core failed to start; previous system proxy restored: {start_error}"
                    ),
                    Err(error) => crate::trf!(
                        "TUN 已关闭，但普通内核启动失败：{start_error}；恢复原系统代理失败：{error}",
                        "TUN disabled, but regular core failed to start: {start_error}; failed to restore system proxy: {error}"
                    ),
                });
            }
            // A failed TUN restart (most commonly a cancelled macOS admin
            // prompt) must not leave the saved toggle enabled while the core
            // is stopped. Restore the previous setting and bring the previous
            // non-TUN core/proxy state back whenever possible.
            let rollback_error = {
                let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                store.data_mut().engine.tun_enable = previous_tun;
                store.save().err().map(|e| e.to_string())
            };
            let recovery_error = (was_running || previous_proxy.enabled)
                .then(|| crate::start_core_locked(state).err())
                .flatten();
            let proxy_rollback_error = if previous_proxy.enabled && recovery_error.is_some() {
                // A proxy pointing at a stopped core would leave the system
                // offline. Restore the settings from before Crossbow instead.
                state.sysproxy.disable().err()
            } else {
                suspended_proxy
                    .and_then(|suspended| state.sysproxy.restore_after_failed_tun(suspended).err())
            };
            let details = [rollback_error, recovery_error, proxy_rollback_error]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            if details.is_empty() {
                return Err(crate::trf!(
                    "TUN 切换失败，已恢复之前的运行状态：{start_error}",
                    "TUN switch failed; restored previous running state: {start_error}"
                ));
            }
            return Err(crate::trf!(
                "TUN 切换失败：{start_error}；恢复旧状态时遇到问题：{}",
                "TUN switch failed: {start_error}; issues while restoring previous state: {}",
                details.join(crate::tr_msg("；", "; "))
            ));
        }
    }
    if !enable {
        state.sysproxy.restore_after_tun()?;
    }
    Ok(())
}

#[cfg(test)]
mod route_tests {
    /// #136：netstat -f inet6 解析——fe80/utun 噪音不算原生 v6；
    /// 经物理口的 default（fe80 网关或全局网关）算；空表不算；
    /// 残行（列数不足）不 panic 也不误判。
    /// #154：接管漂移解析——分片/完整 default 经 utun 即捕获在位；
    /// 只有 fe80/物理口路由 = 漂移；scutil 输出含 198.18.0.x = DNS 接管。
    #[test]
    fn capture_route_detection() {
        let captured = concat!(
            "Routing tables\n",
            "Destination Gateway Flags Netif Expire\n",
            "default 192.168.31.1 UGScg en0\n",
            "default link#24 UCSIg utun8\n",
            "0/1 198.18.0.1 UGScg utun4\n",
            "128.0/1 198.18.0.1 UGScg utun4\n",
        );
        let lost_with_ifscope = concat!(
            "Routing tables\n",
            "Destination Gateway Flags Netif Expire\n",
            "default 192.168.31.1 UGScg en0\n",
            "default link#24 UCSIg utun8\n",
        );
        assert!(capture_route_present_in(captured));
        assert!(!capture_route_present_in(lost_with_ifscope));
    }

    #[test]
    fn native_v6_default_needs_physical_default_route() {
        let noise = concat!(
            "Internet6 Destination Gateway Flags Netif Expire\n",
            "default fe80::%utun0 UGcIg utun0\n",
            "default fe80::%utun1 UGcIg utun1\n",
            "::/1 fdfe:dcba:9876::1 UGScg utun4\n",
            "8000::/1 fdfe:dcba:9876::1 UGScg utun4\n",
        );
        assert!(!native_v6_default(noise));
        assert!(native_v6_default(&format!(
            "{noise}default fe80::1@en0 UGcI en0\n"
        )));
        assert!(native_v6_default(&format!(
            "{noise}default 2408:80f1:21:c07f::1 UGSc en0\n"
        )));
        assert!(!native_v6_default(""));
        assert!(!native_v6_default("default fe80::1@en0\n"));
    }

    use super::*;

    #[test]
    fn detects_mihomo_default_route_shards() {
        for route in [
            "0/1", "1", "2/7", "4/6", "8/5", "16/4", "32/3", "64/2", "128.0/1",
        ] {
            assert!(is_default_route(route), "missing {route}");
        }
    }

    #[test]
    fn ignores_private_lan_routes() {
        assert!(!is_default_route("192.168.0/16"));
        assert!(!is_default_route("192.168.31"));
    }

    /// 回归（#738）：Tailscale 纯组网的 IFSCOPE(I) 路由不阻断 TUN 启动且不掩盖漂移，
    /// 非 scoped 的外部全流量 utun 路由仍精准报错。
    #[test]
    fn ifscope_utun_default_route_does_not_block_tun_startup() {
        let tailscale_mesh = parse_ipv4_routes(concat!(
            "Destination        Gateway            Flags               Netif Expire\n",
            "default            192.168.2.1        UGScg                 en0\n",
            "default            link#24            UCSIg               utun8\n",
            "100.100.100.100/32 link#24            UCS                 utun8\n",
        ));
        let prev =
            ensure_route_available_in(&tailscale_mesh).expect("IFSCOPE utun8 must not block");
        assert!(prev.is_empty());

        let exit_node = parse_ipv4_routes(concat!(
            "default            192.168.2.1        UGScg                 en0\n",
            "default            100.64.0.1         UGScg               utun8\n",
        ));
        let err = ensure_route_available_in(&exit_node).unwrap_err();
        assert!(err.contains("utun8"), "{err}");

        let split_tunnel = parse_ipv4_routes("1 198.18.0.1 UGSc utun4\n");
        let err = ensure_route_available_in(&split_tunnel).unwrap_err();
        assert!(err.contains("utun4"), "{err}");
    }

    /// 回归（#738）：wait_tun_listener 等待期间 Tailscale 动态生成主机路由或 IFSCOPE 路由，
    /// 不得误判 Crossbow TUN 已就绪；只有出现全局 utun 默认/分片路由才算就绪。
    #[test]
    fn tailscale_dynamic_host_route_does_not_satisfy_wait_tun_listener() {
        let before = parse_ipv4_routes(concat!(
            "Destination        Gateway            Flags               Netif Expire\n",
            "default            192.168.2.1        UGScg                 en0\n",
            "default            link#24            UCSIg               utun8\n",
        ));
        let previous = ensure_route_available_in(&before).unwrap();
        assert!(previous.is_empty());

        let tailscale_dynamic = parse_ipv4_routes(concat!(
            "Destination        Gateway            Flags               Netif Expire\n",
            "default            192.168.2.1        UGScg                 en0\n",
            "default            link#24            UCSIg               utun8\n",
            "100.100.100.100    link#24            UHWIi               utun8\n",
            "100.117.232.50/32  link#24            UCS                 utun8\n",
        ));
        assert!(global_tunnel_default_routes_in(&tailscale_dynamic)
            .difference(&previous)
            .next()
            .is_none());

        let mut with_crossbow_capture = tailscale_dynamic;
        with_crossbow_capture.extend(parse_ipv4_routes(
            "0/1 198.18.0.1 UGSc utun7\n1 198.18.0.1 UGSc utun7\n",
        ));
        let added: Vec<_> = global_tunnel_default_routes_in(&with_crossbow_capture)
            .difference(&previous)
            .cloned()
            .collect();
        assert!(!added.is_empty());
        assert!(added.iter().all(|(_, iface)| iface == "utun7"));
    }

    #[test]
    #[ignore = "依赖宿主机实时 netstat 路由表验证 Tailscale IFSCOPE 不阻塞 TUN 且不掩盖漂移"]
    fn host_ifscope_utun_allows_tun_startup_and_does_not_mask_drift() {
        let output = std::process::Command::new("/usr/sbin/netstat")
            .args(["-rn", "-f", "inet"])
            .output()
            .expect("netstat -rn -f inet");
        assert!(output.status.success());
        let table = String::from_utf8_lossy(&output.stdout);
        let routes = parse_ipv4_routes(&table);
        let ifscope_count = routes
            .iter()
            .filter(|r| {
                is_default_route(&r.destination)
                    && r.flags.contains('I')
                    && r.interface.starts_with("utun")
            })
            .count();
        assert!(
            ifscope_count > 0,
            "expected at least one IFSCOPE(I) utun default route sample on host"
        );
        let own_utun = routes
            .iter()
            .find(|r| r.destination == "1" && r.interface.starts_with("utun"))
            .map(|r| r.interface.clone());
        let without_own: Vec<_> = routes
            .iter()
            .filter(|r| Some(&r.interface) != own_utun.as_ref())
            .cloned()
            .collect();
        let prev = ensure_route_available_in(&without_own)
            .expect("Tailscale IFSCOPE routes must allow TUN startup/re-establish");
        assert!(prev.is_empty());
        assert!(!without_own.iter().any(is_global_tunnel_default));
        if own_utun.is_some() {
            assert!(capture_route_present_in(&table));
        }
        println!(
            "[HOST #738 tun] own_utun={own_utun:?}, ifscope_utun_count={ifscope_count}, capture_routes_without_own={}",
            prev.len()
        );
    }

    /// 回归（实测踩坑）：en0 上的正常网关默认路由不是"其他隧道"，
    /// 小写 i（RTF_IFREF）不同于大写 I（RTF_IFSCOPE）。
    #[test]
    fn physical_default_route_is_not_a_conflict() {
        let ok = parse_ipv4_routes(concat!(
            "default 192.168.31.1 UGScg en0\n",
            "128.0/1 192.168.31.1 UGSc en0\n",
            "default link#24 UCSIg utun8\n",
        ));
        assert!(ensure_route_available_in(&ok).is_ok());

        for line in [
            "default 198.18.0.1 UGSc utun7\n",
            "128.0/1 198.18.0.1 UGSc utun1024\n",
            "default 100.64.0.1 UGScig utun8\n",
        ] {
            let routes = parse_ipv4_routes(line);
            assert!(ensure_route_available_in(&routes).is_err(), "{line}");
        }
    }

    #[test]
    fn managed_tun_config_requires_gvisor_auto_route_and_sniffer() {
        let valid = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
        assert!(has_managed_tun_config(valid));

        let no_sniffer =
            "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\n";
        assert!(!has_managed_tun_config(no_sniffer));

        let disabled_sniffer = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: false\n";
        assert!(!has_managed_tun_config(disabled_sniffer));

        let missing_dns_mode = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
        assert!(!has_managed_tun_config(missing_dns_mode));

        let wrong_enhanced_mode = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: redir-host\nsniffer:\n  enable: true\n";
        assert!(!has_managed_tun_config(wrong_enhanced_mode));

        let wrong_stack = "mixed-port: 7897\ntun:\n  enable: true\n  stack: system\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
        assert!(!has_managed_tun_config(wrong_stack));
    }

    #[test]
    fn set_yaml_tun_enable_flips_flag_and_preserves_managed_fields() {
        let initial = "mixed-port: 7897\ntun:\n  enable: true\n  stack: gvisor\n  auto-route: true\n  dns-mode: native\ndns:\n  enable: true\n  enhanced-mode: fake-ip\nsniffer:\n  enable: true\n";
        let disabled = set_yaml_tun_enable(initial, false).unwrap();
        assert!(has_managed_tun_config(&disabled));
        let parsed_disabled: serde_yaml::Value = serde_yaml::from_str(&disabled).unwrap();
        assert_eq!(parsed_disabled["tun"]["enable"].as_bool(), Some(false));

        let re_enabled = set_yaml_tun_enable(&disabled, true).unwrap();
        assert!(has_managed_tun_config(&re_enabled));
        let parsed_enabled: serde_yaml::Value = serde_yaml::from_str(&re_enabled).unwrap();
        assert_eq!(parsed_enabled["tun"]["enable"].as_bool(), Some(true));
    }

    #[test]
    fn root_setuid_mode_requires_root_regular_non_world_executable_file() {
        assert!(is_root_setuid_mode(false, true, 0, 20, 20, 0o104750));
        assert!(is_root_setuid_mode(false, true, 0, 20, 20, 0o104550));
        for (is_symlink, is_file, uid, gid, expected_gid, mode) in [
            (false, true, 501, 20, 20, 0o104750),
            (false, true, 0, 0, 20, 0o104750),
            (true, false, 0, 20, 20, 0o124750),
            (false, false, 0, 20, 20, 0o044750),
            (false, true, 0, 20, 20, 0o104755),
            (false, true, 0, 20, 20, 0o104770),
            (false, true, 0, 20, 20, 0o104775),
            (false, true, 0, 20, 20, 0o104711),
            (false, true, 0, 20, 20, 0o100750),
            (false, true, 0, 20, 20, 0o104640),
            (false, true, 0, 20, 20, 0o106750),
            (false, true, 0, 20, 20, 0o105750),
        ] {
            assert!(
                !is_root_setuid_mode(is_symlink, is_file, uid, gid, expected_gid, mode),
                "unexpectedly accepted symlink={is_symlink} file={is_file} uid={uid} gid={gid} expected_gid={expected_gid} mode={mode:#o}"
            );
        }
    }

    #[test]
    fn is_setuid_rejects_non_root_setuid_symlinks_and_world_executable_system_binaries() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let own_setuid = dir.path().join("mihomo");
        std::fs::write(&own_setuid, b"fixture").unwrap();
        std::fs::set_permissions(&own_setuid, std::fs::Permissions::from_mode(0o4750)).unwrap();
        assert!(!is_setuid(&own_setuid));

        let sudo_path = Path::new("/usr/bin/sudo");
        assert!(!is_setuid(sudo_path));

        let link = dir.path().join("mihomo-link");
        std::os::unix::fs::symlink(sudo_path, &link).unwrap();
        assert!(!is_setuid(&link));
    }

    #[test]
    fn authorized_copy_exists_rejects_symlinks_loose_dirs_and_non_root_copies() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();

        // Non-root 04750 inside private 0700 dirs is rejected because uid != 0.
        let version_dir = data.join("tun-binaries/v1");
        std::fs::create_dir_all(&version_dir).unwrap();
        std::fs::set_permissions(
            data.join("tun-binaries"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let copy = version_dir.join("mihomo");
        std::fs::write(&copy, b"core").unwrap();
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o4750)).unwrap();
        assert!(!authorized_copy_exists(data, "mihomo"));

        // Symlink inside version dir -> /usr/bin/sudo is rejected.
        std::fs::remove_file(&copy).unwrap();
        std::os::unix::fs::symlink("/usr/bin/sudo", &copy).unwrap();
        assert!(!authorized_copy_exists(data, "mihomo"));

        // Symlinked version dir or loose 0755 tun-binaries is rejected.
        std::fs::set_permissions(
            data.join("tun-binaries"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(!authorized_copy_exists(data, "mihomo"));

        std::fs::remove_dir_all(data.join("tun-binaries")).unwrap();
        let real_outside = dir.path().join("outside");
        std::fs::create_dir(&real_outside).unwrap();
        std::os::unix::fs::symlink(&real_outside, data.join("tun-binaries")).unwrap();
        assert!(!authorized_copy_exists(data, "mihomo"));
    }

    #[test]
    fn sha256_file_nofollow_hashes_regular_file_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let regular = dir.path().join("mihomo");
        std::fs::write(&regular, b"crossbow-core-bytes").unwrap();
        let digest = sha256_file_nofollow(&regular).unwrap();
        assert_eq!(digest.len(), 64);
        assert!(validate_sha256_hex(&digest).is_ok());

        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert!(sha256_file_nofollow(&link).is_err());

        let empty = dir.path().join("empty");
        std::fs::write(&empty, b"").unwrap();
        assert!(sha256_file_nofollow(&empty).is_err());
    }

    #[test]
    fn authorize_script_escapes_special_paths_and_compiles_with_osacompile() {
        let dir = tempfile::tempdir().unwrap();
        let weird_dir = dir.path().join("u's\"e\\r $(touch pwned) `id` ; 中文");
        let src = weird_dir.join("bin/mihomo");
        let root_dir = weird_dir.join("tun-binaries");
        let ver_dir = root_dir.join("v1_19_32");
        let target = ver_dir.join("mihomo");
        let digest = "a".repeat(64);

        let shell_script = build_authorize_script(
            &src,
            &root_dir,
            &ver_dir,
            &target,
            &digest,
            current_uid(),
            current_gid(),
        )
        .unwrap();
        let applescript = crate::engine::manager::privileged_shell_script(&shell_script);

        let compiled = dir.path().join("auth.scpt");
        let compile_out = std::process::Command::new("/usr/bin/osacompile")
            .args(["-e", &applescript, "-o"])
            .arg(&compiled)
            .output()
            .unwrap();
        assert!(
            compile_out.status.success(),
            "osacompile failed: {}",
            String::from_utf8_lossy(&compile_out.stderr)
        );

        let eval_expr = format!(
            "return \"{}\"",
            crate::engine::manager::escape_applescript_string(&shell_script)
        );
        let eval_out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &eval_expr])
            .output()
            .unwrap();
        assert!(
            eval_out.status.success(),
            "osascript eval failed: {}",
            String::from_utf8_lossy(&eval_out.stderr)
        );
        let returned = String::from_utf8_lossy(&eval_out.stdout);
        assert_eq!(returned.trim_end_matches('\n'), shell_script);

        assert!(build_authorize_script(
            Path::new("/tmp/bad\nline"),
            &root_dir,
            &ver_dir,
            &target,
            &digest,
            501,
            20
        )
        .is_err());
        assert!(build_authorize_script(
            Path::new("relative/mihomo"),
            &root_dir,
            &ver_dir,
            &target,
            &digest,
            501,
            20
        )
        .is_err());
        assert!(
            build_authorize_script(&src, &root_dir, &ver_dir, &target, "not-hex", 501, 20).is_err()
        );
    }

    #[test]
    fn authorize_script_staging_checks_sha256_and_rejects_symlinks_under_real_sh() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let pwned = base.path().join("pwned");
        let weird_name = format!(
            "dir'\"\\ space $(touch {}) `echo pwn` ; end",
            pwned.display()
        );
        let root_space = base.path().join(weird_name);
        std::fs::create_dir_all(root_space.join("src")).unwrap();
        let src = root_space.join("src/mihomo");
        std::fs::write(&src, b"real-mihomo-payload").unwrap();
        let digest = sha256_file_nofollow(&src).unwrap();

        let tun_binaries_dir = root_space.join("tun-binaries");
        let version_dir = tun_binaries_dir.join("v1_19_32");
        let target = version_dir.join("mihomo");

        let uid = current_uid();
        let gid = current_gid();
        let unprivileged_variant = |script: String| -> String {
            assert!(!script.contains("chown -- \"$owner_uid"));
            assert!(!script.contains("/bin/mkdir"));
            assert!(script.contains(
                "/usr/sbin/chown -- \"0:$owner_gid\" \"$stage/core\"\n/bin/chmod -- 4750 \"$stage/core\""
            ));
            script.replace(
                "/usr/sbin/chown -- \"0:$owner_gid\" \"$stage/core\"\n/bin/chmod -- 4750 \"$stage/core\"",
                "/bin/chmod -- 0750 \"$stage/core\"",
            )
        };

        // 1. Missing tun_binaries_dir/version_dir fails and root script never mkdirs them.
        let valid_script = unprivileged_variant(
            build_authorize_script(
                &src,
                &tun_binaries_dir,
                &version_dir,
                &target,
                &digest,
                uid,
                gid,
            )
            .unwrap(),
        );
        let missing_dir_res = std::process::Command::new("/bin/sh")
            .args(["-c", &valid_script])
            .output()
            .unwrap();
        assert!(!missing_dir_res.status.success());
        assert!(!tun_binaries_dir.exists());
        assert!(!version_dir.exists());

        // Pre-create private 0700 directories as non-privileged ensure_root_binary does.
        crossbow_core::secure_write::ensure_private_dir(&tun_binaries_dir).unwrap();
        crossbow_core::secure_write::ensure_private_dir(&version_dir).unwrap();

        // 2. Loose 0755 version_dir fails non-zero and mode remains 0755 (never chmodded by root).
        std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let loose_res = std::process::Command::new("/bin/sh")
            .args(["-c", &valid_script])
            .output()
            .unwrap();
        assert!(!loose_res.status.success());
        assert_eq!(
            std::fs::symlink_metadata(&version_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert!(!target.exists());
        std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        // 3. Matching SHA-256 succeeds even with poisoned PERL5OPT, installing 0750 without injection.
        let res = std::process::Command::new("/bin/sh")
            .env("PERL5OPT", "-e'die \"poisoned\"'")
            .args(["-c", &valid_script])
            .output()
            .unwrap();
        assert!(
            res.status.success(),
            "staging sh failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
        assert!(!pwned.exists(), "shell injection executed!");
        assert_eq!(std::fs::read(&target).unwrap(), b"real-mihomo-payload");
        assert!(is_private_owned_dir(&tun_binaries_dir));
        assert!(is_private_owned_dir(&version_dir));
        assert_eq!(
            std::fs::symlink_metadata(&target)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );

        // 4. Mismatched SHA-256 fails and removes/never creates new target.
        std::fs::remove_file(&target).unwrap();
        let wrong_digest = "0".repeat(64);
        let bad_hash_script = unprivileged_variant(
            build_authorize_script(
                &src,
                &tun_binaries_dir,
                &version_dir,
                &target,
                &wrong_digest,
                uid,
                gid,
            )
            .unwrap(),
        );
        let bad_res = std::process::Command::new("/bin/sh")
            .args(["-c", &bad_hash_script])
            .output()
            .unwrap();
        assert!(!bad_res.status.success());
        assert!(!target.exists());

        // 5. Symlink at target fails, preserves symlink, and leaves decoy untouched.
        let decoy = base.path().join("decoy");
        std::fs::write(&decoy, b"untouched").unwrap();
        std::os::unix::fs::symlink(&decoy, &target).unwrap();
        let link_target_res = std::process::Command::new("/bin/sh")
            .args(["-c", &valid_script])
            .output()
            .unwrap();
        assert!(!link_target_res.status.success());
        assert!(std::fs::symlink_metadata(&target)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&decoy).unwrap(), b"untouched");

        // 6. Symlink at source fails before copy.
        std::fs::remove_file(&target).unwrap();
        let link_src = root_space.join("src/mihomo-link");
        std::os::unix::fs::symlink(&src, &link_src).unwrap();
        let bad_src_script = unprivileged_variant(
            build_authorize_script(
                &link_src,
                &tun_binaries_dir,
                &version_dir,
                &target,
                &digest,
                uid,
                gid,
            )
            .unwrap(),
        );
        let link_src_res = std::process::Command::new("/bin/sh")
            .args(["-c", &bad_src_script])
            .output()
            .unwrap();
        assert!(!link_src_res.status.success());
        assert!(!target.exists());

        // 7. Directory at target fails non-zero and directory stays intact.
        std::fs::create_dir(&target).unwrap();
        let dir_target_res = std::process::Command::new("/bin/sh")
            .args(["-c", &valid_script])
            .output()
            .unwrap();
        assert!(!dir_target_res.status.success());
        assert!(std::fs::symlink_metadata(&target).unwrap().is_dir());
        std::fs::remove_dir(&target).unwrap();

        // 8. Symlink at version_dir fails non-zero and leaves outside dir untouched.
        std::fs::remove_dir(&version_dir).unwrap();
        let outside_dir = base.path().join("outside-dir");
        std::fs::create_dir(&outside_dir).unwrap();
        std::os::unix::fs::symlink(&outside_dir, &version_dir).unwrap();
        let link_ver_res = std::process::Command::new("/bin/sh")
            .args(["-c", &valid_script])
            .output()
            .unwrap();
        assert!(!link_ver_res.status.success());
        assert!(std::fs::symlink_metadata(&version_dir)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!outside_dir.join("mihomo").exists());
    }

    #[test]
    fn is_private_owned_dir_requires_exact_0700_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("private");
        std::fs::create_dir(&target).unwrap();

        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(is_private_owned_dir(&target));

        for mode in [0o755, 0o500, 0o2700, 0o1700, 0o000] {
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(
                !is_private_owned_dir(&target),
                "unexpectedly accepted dir mode {mode:#o}"
            );
        }
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();

        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(!is_private_owned_dir(&link));
    }

    #[test]
    fn is_tun_binary_path_handles_symlinked_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let real_data = dir.path().join("real-data");
        let version_dir = real_data.join("tun-binaries/v1");
        std::fs::create_dir_all(&version_dir).unwrap();
        let tun_bin = version_dir.join("mihomo");
        std::fs::write(&tun_bin, b"tun-core").unwrap();

        let binaries_dir = real_data.join("binaries");
        std::fs::create_dir_all(&binaries_dir).unwrap();
        let normal_bin = binaries_dir.join("mihomo");
        std::fs::write(&normal_bin, b"normal-core").unwrap();

        let link_data = dir.path().join("link-data");
        std::os::unix::fs::symlink(&real_data, &link_data).unwrap();

        let canonical_tun_bin = std::fs::canonicalize(&tun_bin).unwrap();
        let canonical_normal_bin = std::fs::canonicalize(&normal_bin).unwrap();
        assert!(is_tun_binary_path(&link_data, &canonical_tun_bin));
        assert!(is_tun_binary_path(
            &link_data,
            &link_data.join("tun-binaries/v1/mihomo")
        ));
        assert!(!is_tun_binary_path(&link_data, &normal_bin));
        assert!(!is_tun_binary_path(&link_data, &canonical_normal_bin));
    }

    #[test]
    fn resolve_tun_target_rejects_tun_copy_without_authoritative_core_and_symlink_source() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();

        let tun_ver = data_dir.join("tun-binaries/v1");
        std::fs::create_dir_all(&tun_ver).unwrap();
        let tun_copy = tun_ver.join("sing-box");
        std::fs::write(&tun_copy, b"rogue-sing-box").unwrap();
        assert!(resolve_tun_target(data_dir, &tun_copy).is_err());

        let src_dir = dir.path().join("src");
        let link_dir = dir.path().join("link-src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&link_dir).unwrap();
        let regular = src_dir.join("mihomo");
        std::fs::write(&regular, b"fixture").unwrap();
        let link_src = link_dir.join("mihomo");
        std::os::unix::fs::symlink(&regular, &link_src).unwrap();
        assert!(resolve_tun_target(data_dir, &link_src).is_err());
    }

    #[test]
    fn cleanup_stale_tun_binaries_preserves_current_and_skips_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let tun_binaries = data_dir.join("tun-binaries");
        let stale_dir = tun_binaries.join("v1");
        let current_dir = tun_binaries.join("v2");
        std::fs::create_dir_all(&stale_dir).unwrap();
        std::fs::create_dir_all(&current_dir).unwrap();
        let current_bin = current_dir.join("mihomo");
        std::fs::write(stale_dir.join("mihomo"), b"old").unwrap();
        std::fs::write(&current_bin, b"current").unwrap();

        let outside_dir = dir.path().join("outside");
        std::fs::create_dir(&outside_dir).unwrap();
        let outside_marker = outside_dir.join("keep");
        std::fs::write(&outside_marker, b"untouched").unwrap();
        let symlink_ver = tun_binaries.join("v-link");
        std::os::unix::fs::symlink(&outside_dir, &symlink_ver).unwrap();

        cleanup_stale_tun_binaries(data_dir, &current_bin);

        assert!(!stale_dir.exists());
        assert!(current_bin.exists());
        assert!(std::fs::symlink_metadata(&symlink_ver)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(outside_marker.exists());

        std::fs::remove_dir_all(&tun_binaries).unwrap();
        let target_root = dir.path().join("target-root");
        std::fs::create_dir_all(target_root.join("v1")).unwrap();
        std::fs::write(target_root.join("v1/mihomo"), b"keep").unwrap();
        std::os::unix::fs::symlink(&target_root, &tun_binaries).unwrap();

        cleanup_stale_tun_binaries(data_dir, &target_root.join("v2/mihomo"));

        assert!(target_root.join("v1/mihomo").exists());
    }
}
