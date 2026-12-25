//! macOS gVisor TUN 路由自检与内核错误日志摘要。

#[cfg(target_os = "macos")]
use std::process::Child;
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

use super::*;

/// Only probe mihomo's gVisor automatic routing setup. A TUN setting in an
/// unrelated YAML block (or a sing-box JSON profile) must not start this worker.
#[cfg(target_os = "macos")]
pub(super) fn tun_health_port(cfg: &str) -> Option<u16> {
    let cfg: serde_yaml::Value = serde_yaml::from_str(cfg).ok()?;
    let tun = &cfg["tun"];
    if tun["enable"].as_bool() != Some(true)
        || tun["auto-route"].as_bool() != Some(true)
        || tun["stack"].as_str() != Some("gvisor")
    {
        return None;
    }
    u16::try_from(cfg["mixed-port"].as_u64()?)
        .ok()
        .filter(|&port| port != 0)
}

/// macOS 内核路径自检周期（#331）。
#[cfg(target_os = "macos")]
pub(super) const TUN_PATH_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// 连续多次仅 TUN 路径失败时，才请求重启内核（#331）。
#[cfg(target_os = "macos")]
pub(super) const TUN_PATH_FAILURE_BUDGET: u8 = 3;
/// 路径自检发起两次内核重启之间的冷却期（#331）。
#[cfg(target_os = "macos")]
pub(super) const TUN_PATH_RESTART_COOLDOWN: Duration = Duration::from_secs(900);

#[cfg(target_os = "macos")]
pub(super) const TUN_PROBE_HOSTS: [&str; 2] = ["1.1.1.1", "8.8.8.8"];

#[cfg(target_os = "macos")]
pub(super) fn route_fields(host: &str) -> Option<(String, String)> {
    let output = crate::process::command("/sbin/route")
        .args(["-n", "get", host])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let field = |name| {
        text.lines()
            .find_map(|line| line.trim().strip_prefix(name).map(str::trim))
    };
    Some((
        field("interface:")?.to_string(),
        field("gateway:").unwrap_or("").to_string(),
    ))
}

#[cfg(target_os = "macos")]
pub(super) fn capture_interface(host: &str) -> Option<String> {
    let (interface, gateway) = route_fields(host)?;
    let unit = interface.strip_prefix("utun")?;
    (!unit.is_empty() && unit.bytes().all(|c| c.is_ascii_digit()) && gateway == "198.18.0.1")
        .then_some(interface)
}

#[cfg(target_os = "macos")]
pub(crate) fn tun_route_diagnostics() -> String {
    let default = route_fields("default")
        .map(|(interface, _)| interface)
        .unwrap_or_else(|| "unavailable".into());
    let capture = capture_interface(TUN_PROBE_HOSTS[0]).unwrap_or_else(|| "none/unknown".into());
    format!("default_interface={default} sample_capture_interface={capture}")
}

#[cfg(target_os = "macos")]
pub(super) fn logged_tun_interface(log: &str) -> Option<&str> {
    log.lines().rev().find_map(|line| {
        let (_, adapter) = line.split_once("Tun adapter listening at: ")?;
        let (interface, address) = adapter.split_once('(')?;
        let unit = interface.strip_prefix("utun")?;
        (!unit.is_empty()
            && unit.bytes().all(|c| c.is_ascii_digit())
            && address.starts_with("[198.18.0.1/"))
        .then_some(interface)
    })
}

#[cfg(target_os = "macos")]
pub(super) fn tun_path_differs(mixed_port: u16, own_interface: &str) -> bool {
    let proxy_url = format!("http://127.0.0.1:{mixed_port}");
    let Ok(proxy) = ureq::Proxy::new(&proxy_url) else {
        return false;
    };
    let builder = || {
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(4)))
            .max_redirects(0)
    };
    let direct: ureq::Agent = builder().build().into();
    let mixed: ureq::Agent = builder().proxy(Some(proxy)).build().into();
    let reachable = |agent: &ureq::Agent, url: &str| {
        matches!(
            agent.head(url).call(),
            Ok(_) | Err(ureq::Error::StatusCode(_))
        )
    };
    TUN_PROBE_HOSTS.iter().all(|host| {
        let routed_here = || capture_interface(host).as_deref() == Some(own_interface);
        let url = format!("https://{host}/");
        routed_here() && !reachable(&direct, &url) && reachable(&mixed, &url) && routed_here()
    })
}

/// 监视线程的生命周期条件：仍是同一个运行中的子进程。
#[cfg(target_os = "macos")]
pub(super) fn same_tun_child(inner: &Inner, pid: u32) -> bool {
    !inner.stopping
        && inner.status == CoreStatus::Running
        && inner.child.as_ref().map(Child::id) == Some(pid)
}

/// 可以对它做 TUN 自检：轻量交接（没有主窗口）期间只暂停，不结束监视。
#[cfg(target_os = "macos")]
pub(super) fn current_tun_child(inner: &Inner, pid: u32) -> bool {
    !inner.detached && same_tun_child(inner, pid)
}

#[cfg(target_os = "macos")]
pub(super) fn tun_health_monitor(weak: std::sync::Weak<Shared>, pid: u32, mixed_port: u16) {
    use std::io::Read;
    let mut failures = 0;
    loop {
        std::thread::sleep(TUN_PATH_CHECK_INTERVAL);
        let Some(shared) = weak.upgrade() else {
            return;
        };
        {
            let inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !same_tun_child(&inner, pid) {
                return;
            }
            // 窗口回来、归属恢复（resume_ownership）后自检随即继续，
            // 不必等到内核下次重启才重新监视。
            if inner.detached {
                failures = 0;
                continue;
            }
        }

        // Both endpoints must fail only over the captured path. Outages that
        // affect the mixed port too, network changes and missing routes reset
        // the streak rather than causing a restart.
        let mut startup_log = Vec::new();
        let differs = std::fs::File::open(shared.work_dir.join("core-stdio.log"))
            .and_then(|file| file.take(128 * 1024).read_to_end(&mut startup_log))
            .is_ok()
            && logged_tun_interface(&String::from_utf8_lossy(&startup_log))
                .is_some_and(|interface| tun_path_differs(mixed_port, interface));
        failures = if differs { failures + 1 } else { 0 };
        if failures < TUN_PATH_FAILURE_BUDGET {
            continue;
        }
        failures = 0;

        let outcome = {
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !same_tun_child(&inner, pid) {
                return;
            }
            // 探测期间进入了轻量交接：结果作废，等归属恢复后重新计数。
            if inner.detached {
                failures = 0;
                continue;
            }
            if inner
                .tun_health_restart
                .is_some_and(|(_, when)| when.elapsed() < TUN_PATH_RESTART_COOLDOWN)
            {
                continue;
            }
            // try_wait also catches an exit that the watcher has already reaped.
            let Some(child) = inner.child.as_mut() else {
                return;
            };
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            // Hold the ownership lock through the signal so a manual stop or
            // handoff cannot race a probe result. Never force-kill automatically.
            let result = signal_pid(pid, libc::SIGTERM);
            if result.is_ok() {
                inner.tun_health_restart = Some((pid, Instant::now()));
            }
            result
        };
        match outcome {
            Ok(()) => {
                append_decision(
                    &shared.work_dir,
                    &format!("tun health: pid={pid} capture probes failed; sent SIGTERM"),
                );
                drop(shared);
                std::thread::sleep(TERM_GRACE);
                if let Some(shared) = weak.upgrade() {
                    if current_tun_child(
                        &shared.inner.lock().unwrap_or_else(|e| e.into_inner()),
                        pid,
                    ) {
                        append_decision(
                            &shared.work_dir,
                            &format!(
                                "tun health: pid={pid} did not exit in time; no automatic SIGKILL"
                            ),
                        );
                    }
                }
                return;
            }
            Err(error) => {
                append_decision(
                    &shared.work_dir,
                    &format!("tun health: pid={pid} SIGTERM failed: {error}"),
                );
                return;
            }
        }
    }
}

/// 判断内核日志行是否为错误/致命级别
/// （mihomo logfmt、sing-box JSON、大写 FATAL、panic）。
pub(super) fn is_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("level=error")
        || lower.contains("level=fatal")
        || lower.contains("\"level\":\"error\"")
        || lower.contains("\"level\":\"fatal\"")
        || lower.contains("fatal")
        || lower.contains("panic")
}

/// 提炼单行摘要：logfmt 行取 msg 内容，去掉 time=/level= 前缀，
/// 压平空白并截断。绝不保留换行——Crashed 消息会流进首页状态徽标。
pub(super) fn sanitize_log_line(line: &str, max_chars: usize) -> String {
    let mut owned = line.trim().to_string();
    if let Some(start) = owned.find("msg=\"") {
        let rest = owned[start + 5..].to_string();
        if let Some(end) = rest.rfind('"') {
            owned = rest[..end].trim().to_string();
        }
    } else {
        let kept: Vec<&str> = owned
            .split_whitespace()
            .filter(|token| {
                let lower = token.to_ascii_lowercase();
                !lower.starts_with("time=") && !lower.starts_with("level=")
            })
            .collect();
        owned = kept.join(" ");
    }
    let mut out = owned.split_whitespace().collect::<Vec<&str>>().join(" ");
    if out.chars().count() > max_chars {
        out = out.chars().take(max_chars).collect::<String>() + "…";
    }
    out
}

/// 崩溃/超时原因摘要：只取内核输出里最后一条错误/致命级行，
/// 单行、截断。找不到错误行时返回 None（调用方给通用文案）——
/// 绝不把 info 级连接日志原文塞进 UI（#250）。
pub(super) fn core_error_summary(work_dir: &std::path::Path, max_chars: usize) -> Option<String> {
    // 内核日志可能很大：只读末尾 256 KiB，避免崩溃路径上整文件读入内存。
    let raw = fs_perms::read_tail_utf8(&work_dir.join("core-stdio.log"), 256 * 1024).ok()?;
    let line = raw
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .find(|l| is_error_line(l))?;
    Some(sanitize_log_line(line, max_chars))
}
