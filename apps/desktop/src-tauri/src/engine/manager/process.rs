//! 端口探活、进程优雅终止、残留内核发现与端口升级清理。

use super::*;

/// Probe the same address the core will use. macOS needs SO_REUSEADDR when a
/// previous listener has just exited but its accepted connections linger.
pub(super) fn check_mixed_port_available(address: SocketAddr) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        socket.set_reuse_address(true)?;
        socket.bind(&address.into())?;
        socket.listen(1)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        TcpListener::bind(address).map(|_| ())
    }
}

pub(super) fn wait_for_mixed_port(
    probe: &impl Fn() -> std::io::Result<()>,
    timeout: Duration,
) -> std::io::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut result = probe();
    while result.is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        result = probe();
    }
    result
}

pub(super) fn port_has_listener(address: SocketAddr) -> bool {
    let address = if address.ip().is_unspecified() {
        SocketAddr::from(([127, 0, 0, 1], address.port()))
    } else {
        address
    };
    TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok()
}

/// 活性探测：进程是否存在（kill 0）。
#[cfg(all(unix, test))]
pub(super) fn kill_pid_probe(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(all(not(unix), test))]
pub(super) fn kill_pid_probe(_pid: u32) -> bool {
    false
}

pub(super) const KILL_GRACE: Duration = Duration::from_secs(2);
#[cfg(unix)]
pub(super) const TERM_GRACE: Duration = Duration::from_secs(5);

pub(super) fn wait_for_exit(mut exited: impl FnMut() -> bool, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        if exited() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopOutcome {
    AlreadyGone,
    Terminated,
    Killed,
    PermissionDenied,
    Unconfirmed,
}

#[cfg(unix)]
impl StopOutcome {
    pub(super) fn confirmed(self) -> bool {
        matches!(self, Self::AlreadyGone | Self::Terminated | Self::Killed)
    }
}

#[cfg(unix)]
pub(super) fn signal_pid(pid: u32, signal: libc::c_int) -> std::io::Result<()> {
    let pid = i32::try_from(pid)
        .ok()
        .filter(|&pid| pid > 0)
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
pub(super) fn terminate_unix(
    pid: u32,
    mut exited: impl FnMut() -> bool,
    verified: impl Fn() -> bool,
    term_grace: Duration,
) -> StopOutcome {
    if exited() {
        return StopOutcome::AlreadyGone;
    }
    for (signal, grace, outcome) in [
        (libc::SIGTERM, term_grace, StopOutcome::Terminated),
        (libc::SIGKILL, KILL_GRACE, StopOutcome::Killed),
    ] {
        if exited() {
            return StopOutcome::AlreadyGone;
        }
        if !verified() {
            return if exited() {
                StopOutcome::AlreadyGone
            } else {
                StopOutcome::Unconfirmed
            };
        }
        match signal_pid(pid, signal) {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
                return StopOutcome::PermissionDenied;
            }
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => {
                return if exited() {
                    StopOutcome::AlreadyGone
                } else {
                    StopOutcome::Unconfirmed
                };
            }
            Err(_) => return StopOutcome::Unconfirmed,
        }
        if wait_for_exit(&mut exited, grace) {
            return outcome;
        }
    }
    StopOutcome::Unconfirmed
}

/// 内核进程识别候选：当前内核 + 应用包内内核 + 数据目录内核 + tun-binaries
/// 各版本副本（实测踩坑：测试用 bundle 内核占端口时，仅 tun-binaries 候选会
/// 漏匹配）。端口占用预检与 geo 文件占用清理共用。
pub(super) fn core_binary_candidates(binary_path: &Path, work_dir: &Path) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![binary_path.to_path_buf()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["mihomo", "sing-box"] {
                candidates.push(dir.join(crate::engine::download::core_bin_file(name)));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(versions) = std::fs::read_dir(crate::network::tun::system_tun_root()) {
            for v in versions.flatten() {
                for name in ["mihomo", "sing-box"] {
                    candidates.push(v.path().join(crate::engine::download::core_bin_file(name)));
                }
            }
        }
    }
    if let Some(data_dir) = work_dir.parent() {
        let tb = data_dir.join("tun-binaries");
        if let Ok(versions) = std::fs::read_dir(&tb) {
            for v in versions.flatten() {
                for name in ["mihomo", "sing-box"] {
                    candidates.push(v.path().join(crate::engine::download::core_bin_file(name)));
                }
            }
        }
        for name in ["mihomo", "sing-box"] {
            // Must match the cache path used by engine::download::install_core
            // (data_dir/binaries/<name>); without it a running cache core is
            // invisible to port/geo-file cleanup.
            candidates.push(
                data_dir
                    .join("binaries")
                    .join(crate::engine::download::core_bin_file(name)),
            );
            candidates.push(data_dir.join(crate::engine::download::core_bin_file(name)));
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

/// 清理可能持有 geo 数据文件句柄的本应用残留内核，返回清理数。
/// Windows 上运行中的内核以独占方式持有 geoip.metadb，rename 覆盖会报
/// ACCESS_DENIED（os error 5）——先清残留再重试（#676）。
pub(super) fn kill_geo_file_holders(
    binary_path: &Path,
    work_dir: &Path,
    exclude: Option<u32>,
) -> usize {
    let candidates = core_binary_candidates(binary_path, work_dir);
    find_leftover_core_pids(&candidates)
        .into_iter()
        // 绝不清理本批次正在拉起/已拉起的子进程：它也会以候选路径匹配，
        // 误杀后 rename 虽能成功，但就绪探测只会得到「内核已退出」。
        .filter(|(pid, _)| Some(*pid) != exclude)
        .filter(|(pid, path)| kill_external_checked(*pid, Some(path), Some(work_dir)))
        .count()
}

/// 规范化后匹配候选路径，解析 /var -> /private/var 与符号链接别名。
/// canonicalize 失败（并发删除/权限）时回退原路径，绝不因规范化失败
/// 就把本应用残留内核当成第三方进程漏清理。
#[cfg(any(target_os = "macos", test))]
pub(super) fn match_candidate_path(actual: &Path, candidates: &[PathBuf]) -> Option<PathBuf> {
    let normalize =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let actual = normalize(actual);
    candidates
        .iter()
        .find(|candidate| normalize(candidate) == actual)
        .cloned()
}

/// 枚举可执行路径与任一候选完全一致的进程（识别本应用残留内核，
/// 避免误伤系统里无关的 mihomo/sing-box）。非 macOS 平台返回空——
/// Windows/Linux 的进程路径枚举在各自移植时补齐。
#[cfg(target_os = "macos")]
pub(super) fn find_leftover_core_pids(candidates: &[PathBuf]) -> Vec<(u32, PathBuf)> {
    use std::ffi::CStr;
    use std::os::raw::{c_int, c_void};

    #[link(name = "proc")]
    unsafe extern "C" {
        fn proc_listallpids(pids: *mut c_void, size: c_int) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    }

    let mut out = Vec::new();
    unsafe {
        let n = proc_listallpids(std::ptr::null_mut(), 0);
        if n < 1 {
            return out;
        }
        let mut pids = vec![0_i32; n as usize + 16];
        let n = proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<i32>()) as c_int,
        );
        if n < 1 {
            return out;
        }
        for pid in &pids[..n as usize] {
            let mut buf = [0_i8; 4096];
            let len = proc_pidpath(*pid, buf.as_mut_ptr().cast(), buf.len() as u32);
            if len <= 0 {
                continue;
            }
            let Ok(path) = CStr::from_ptr(buf.as_ptr()).to_str() else {
                continue;
            };
            if let Some(candidate) = match_candidate_path(Path::new(path), candidates) {
                out.push((*pid as u32, candidate));
            }
        }
    }
    out
}

/// Windows：Toolhelp32 进程快照枚举。快照只给图像名（无完整路径），
/// 因此按「图像文件名 ∈ 候选路径的文件名集合」粗匹配（核心文件名
/// mihomo/sing-box 在 Windows 上不与本应用冲突——本应用侧车为
/// mihomo-x86_64-pc-windows-msvc.exe 全名），完整路径身份校验由
/// kill_external 的 process_matches_binary 二次确认。
#[cfg(target_os = "windows")]
pub(super) fn find_leftover_core_pids(candidates: &[PathBuf]) -> Vec<(u32, PathBuf)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let names: std::collections::HashSet<String> = candidates
        .iter()
        .filter_map(|c| c.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(u32, PathBuf)> = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let image = String::from_utf16_lossy(
                    &entry.szExeFile[..entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)],
                );
                let image_lower = image.to_lowercase();
                let image_matches = names.contains(&image_lower)
                    || names
                        .iter()
                        .any(|name| crate::engine::download::is_staged_backup_name(&image, name));
                if image_matches {
                    // Pick the actual full-path match, not the first same-named candidate.
                    // kill_external rechecks identity immediately before signalling.
                    if let Some(matched) = candidates.iter().find(|candidate| {
                        process_matches_binary(entry.th32ProcessID, candidate) == Some(true)
                    }) {
                        out.push((entry.th32ProcessID, matched.clone()));
                    }
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    out
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) fn find_leftover_core_pids(_candidates: &[PathBuf]) -> Vec<(u32, PathBuf)> {
    Vec::new()
}

/// 解析 netstat -ano 输出：本地地址列（第 2 列）最后一个冒号后的端口
/// 必须精确等于 port，状态列必须精确为 LISTENING。不能做子串匹配——
/// 否则 :789 会命中 :7890，远端地址列也会误伤。
#[cfg(any(target_os = "windows", test))]
pub(super) fn parse_netstat_listening_pids(text: &str, port: u16) -> Vec<u32> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() != 5 || !columns[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        if !columns[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        let Some((_, local_port)) = columns[1].rsplit_once(':') else {
            continue;
        };
        if local_port.parse::<u16>() != Ok(port) {
            continue;
        }
        let Ok(pid) = columns[4].parse::<u32>() else {
            continue;
        };
        if pid == 0 || !seen.insert(pid) {
            continue;
        }
        out.push(pid);
    }
    out
}

/// Windows 端口监听者的清理结论。
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CandidateTermination {
    Terminated,
    AlreadyGone,
    Unverified,
    External,
}

#[cfg(any(target_os = "windows", test))]
pub(super) fn image_matches_candidate(image: &str, candidate: &Path) -> bool {
    candidate.file_name().is_some_and(|name| {
        let expected = name.to_string_lossy();
        image.eq_ignore_ascii_case(&expected)
            || crate::engine::download::is_staged_backup_name(image, &expected)
    })
}

/// 同一镜像名可能对应多个候选路径（exe_dir、binaries、tun-binaries、data_dir）。
/// 必须逐个用持句柄的终止器核验，不能只试第一个——否则第一个路径不匹配
/// 时返回 None，会漏掉真正运行中的后续候选。`image` 不可信（如 `tasklist`
/// 失败或非 CSV 本地化输出）时直接逐一校验全部候选，未能验证返回
/// `Unverified`，绝不跳过校验或误标为 `External`。
#[cfg(any(target_os = "windows", test))]
pub(super) fn terminate_matching_candidates(
    pid: u32,
    image: &str,
    candidates: &[PathBuf],
    terminator: &dyn Fn(u32, &Path) -> Option<bool>,
) -> CandidateTermination {
    if image.is_empty() {
        for candidate in candidates {
            match terminator(pid, candidate) {
                Some(true) => return CandidateTermination::Terminated,
                Some(false) => return CandidateTermination::AlreadyGone,
                None => {}
            }
        }
        return CandidateTermination::Unverified;
    }
    let matched: Vec<&Path> = candidates
        .iter()
        .filter(|candidate| image_matches_candidate(image, candidate))
        .map(PathBuf::as_path)
        .collect();
    if matched.is_empty() {
        return CandidateTermination::External;
    }
    for candidate in matched {
        match terminator(pid, candidate) {
            Some(true) => return CandidateTermination::Terminated,
            Some(false) => return CandidateTermination::AlreadyGone,
            None => {}
        }
    }
    CandidateTermination::Unverified
}

/// 严格解析 `tasklist /FI ... /FO CSV /NH` 的首列镜像名：非英文 Windows 下
/// 失败或无匹配会输出本地化 OEM 编码提示，若直接按逗号切分会把 `\u{fffd}`
/// 乱码展示给用户并导致后续跳过校验。
#[cfg(any(target_os = "windows", test))]
pub(super) fn parse_tasklist_csv_image(status_ok: bool, stdout: &[u8]) -> String {
    if !status_ok {
        return String::new();
    }
    let text = String::from_utf8_lossy(stdout);
    let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return String::new();
    };
    let Some(rest) = line.strip_prefix('"') else {
        return String::new();
    };
    let Some((image, _)) = rest.split_once("\",") else {
        return String::new();
    };
    if image.is_empty() || image.contains('\u{fffd}') {
        return String::new();
    }
    image.to_string()
}

/// Windows：解析 netstat -ano 找出端口 LISTENING 的 pid，配 tasklist 取
/// 进程镜像名。内核以管理员/SYSTEM 运行时同样可见（netstat 读内核表）。
/// 两条命令都走 crate::process::command，避免 GUI 下弹出控制台黑窗。
#[cfg(target_os = "windows")]
pub(super) fn windows_port_listeners(port: u16) -> Vec<(u32, String)> {
    let Ok(out) = crate::process::command("netstat")
        .args(["-ano", "-p", "tcp"])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    parse_netstat_listening_pids(&text, port)
        .into_iter()
        .map(|pid| {
            let image = crate::process::command("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()
                .map(|o| parse_tasklist_csv_image(o.status.success(), &o.stdout))
                .unwrap_or_default();
            (pid, image)
        })
        .collect()
}

/// The privileged port lookup may see listeners hidden from the GUI user.
/// Only exact executable paths from this installation are eligible.
#[cfg(target_os = "macos")]
pub(super) fn escalate_clear_port(port: u16, candidates: &[PathBuf], work_dir: &Path) -> bool {
    let paths = candidates
        .iter()
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .filter_map(|path| path.to_str().map(shell_quote))
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return false;
    }
    let script = format!(
        r#"{ADMIN_STOP_FUNCTION}
pids=$(/usr/sbin/lsof -t -nP -i TCP:{port} -sTCP:LISTEN 2>/dev/null)
stopped=0
for p in $pids; do
    case "$p" in ''|*[!0-9]*) continue ;; esac
    actual=$(process_path "$p")
    case "$actual" in
        {paths})
            started=$(process_start "$p")
            /usr/sbin/lsof -t -nP -a -p "$p" -i TCP:{port} -sTCP:LISTEN 2>/dev/null | /usr/bin/grep -Fxq "$p" || continue
            stop_core "$p" "$actual" "$started" && stopped=1
            ;;
    esac
done
test "$stopped" -eq 1
"#,
        paths = paths.join("|")
    );
    let result = run_admin_stop(&script);
    if let Some(outcomes) = &result {
        for outcome in outcomes
            .lines()
            .filter(|line| matches!(*line, "TERM" | "KILL"))
        {
            append_decision(
                work_dir,
                &format!("port cleanup: port={port} outcome={outcome}"),
            );
        }
    }
    result.is_some()
}

#[cfg(not(target_os = "macos"))]
pub(super) fn escalate_clear_port(_port: u16, _candidates: &[PathBuf], _work_dir: &Path) -> bool {
    false
}

/// lsof 列出端口监听者的 (pid, 命令行)——仅当前用户可见的范围；
/// root 进程对普通权限不可见（由 escalate_clear_port 兜底）。
#[cfg(unix)]
pub(super) fn port_listeners_via_lsof(port: u16) -> Vec<(u32, String)> {
    let Ok(out) = crate::process::command("lsof")
        .args(["-n", "-P", "-i", &format!("TCP:{port}"), "-sTCP:LISTEN"])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() > 1 {
            if let Ok(pid) = cols[1].parse::<u32>() {
                let cmd = crate::process::command("ps")
                    .args(["-p", &pid.to_string(), "-o", "command="])
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default();
                out.push((pid, cmd));
            }
        }
    }
    out
}

#[cfg(not(unix))]
pub(super) fn port_listeners_via_lsof(_port: u16) -> Vec<(u32, String)> {
    Vec::new()
}
