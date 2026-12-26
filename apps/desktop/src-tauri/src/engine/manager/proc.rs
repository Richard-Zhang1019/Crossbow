//! 进程存活/身份校验、macOS AppleScript 提权清理与跨平台进程终止。

#[allow(unused_imports)]
use std::path::{Path, PathBuf};

use super::*;

#[cfg(unix)]
pub(crate) fn pid_is_alive(pid: u32) -> bool {
    // Never pass 0 (the caller's process group) or a wrapped negative value to
    // kill(2): PID 0 would probe every process in our group.
    let Some(pid) = i32::try_from(pid).ok().filter(|&pid| pid > 0) else {
        return false;
    };
    unsafe {
        let rc = libc::kill(pid, 0);
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(windows)]
pub(crate) fn pid_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let mut code = 0;
        let queried = GetExitCodeProcess(process, &mut code);
        CloseHandle(process);
        queried == 0 || code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn pid_is_alive(_pid: u32) -> bool {
    true // 无身份信息时宁可保留描述，也不把 PID 当作安全目标
}

/// 目标 PID 的可执行文件路径。查询失败（进程已退出、权限不足、平台
/// 不支持）返回 None；调用方必须按「身份未知」失败关闭，不能回退成
/// 「PID 存活 = 本应用」。
#[cfg(target_os = "macos")]
fn process_executable(pid: u32) -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::raw::{c_int, c_void};

    #[link(name = "proc")]
    unsafe extern "C" {
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    }

    let pid = i32::try_from(pid).ok().filter(|&pid| pid > 0)?;
    let mut buffer = [0_i8; 4096];
    let len = unsafe { proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if len <= 0 {
        return None;
    }
    let value = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_str().ok()?;
    Some(PathBuf::from(value))
}

#[cfg(target_os = "linux")]
fn process_executable(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(target_os = "windows")]
fn process_executable(pid: u32) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = [0_u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 || len == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn process_executable(_pid: u32) -> Option<PathBuf> {
    None
}

fn strip_deleted_suffix(name: &str) -> &str {
    name.strip_suffix(" (deleted)").unwrap_or(name)
}

/// 可执行路径是否属于当前 GUI。规范化后完全一致即匹配；否则退化为
/// 文件名 ASCII 大小写无关比较——macOS updater 会把旧 .app 移到临时
/// 目录再启动新副本，路径变化但可执行文件名不变；Linux 上已替换的
/// 可执行文件会在 `/proc/{pid}/exe` 末尾附带 `" (deleted)"`。
pub(crate) fn is_crossbow_gui_path(actual: &Path, current_exe: &Path) -> bool {
    let normalize =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let actual = normalize(actual);
    let current_exe = normalize(current_exe);
    if actual == current_exe {
        return true;
    }
    #[cfg(windows)]
    if actual
        .as_os_str()
        .eq_ignore_ascii_case(current_exe.as_os_str())
    {
        return true;
    }
    match (actual.file_name(), current_exe.file_name()) {
        (Some(actual), Some(expected)) => strip_deleted_suffix(&actual.to_string_lossy())
            .eq_ignore_ascii_case(&expected.to_string_lossy()),
        _ => false,
    }
}

/// 目标 PID 是否为当前用户的 Crossbow GUI。app.pid 仅凭 PID 存活会让
/// 崩溃/重启后的 PID 复用永久阻断启动，或让内核守护误判 GUI 仍在。
/// 权限不足（系统/他用户进程）与已退出都按「不是 GUI」处理；仅没有路径
/// 查询能力的平台回退到 pid_is_alive。
pub(crate) fn pid_is_crossbow_gui(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    if !pid_is_alive(pid) {
        return false;
    }
    let path_identity = std::env::current_exe()
        .ok()
        .zip(process_executable(pid))
        .is_some_and(|(current_exe, actual)| is_crossbow_gui_path(&actual, &current_exe));
    if path_identity {
        return true;
    }
    // Only platforms without any process-path query may fall back to liveness.
    cfg!(not(any(unix, windows))) && pid_is_alive(pid)
}

/// Escape a string for inclusion inside an AppleScript double-quoted string literal.
#[cfg(target_os = "macos")]
pub(crate) fn escape_applescript_string(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

/// AppleScript strings use double quotes; shell quotes do not delimit them.
#[cfg(target_os = "macos")]
pub(crate) fn privileged_shell_script(command: &str) -> String {
    format!(
        "do shell script \"{}\" with administrator privileges",
        escape_applescript_string(command)
    )
}

// Shared by the privileged PID and port cleanup paths. The expected executable
// and start time are checked again after the grace period before escalation.
#[cfg(target_os = "macos")]
pub(super) const ADMIN_STOP_FUNCTION: &str = r#"
process_path() { /bin/ps -p "$1" -o comm=; }
process_start() { LC_ALL=C /bin/ps -p "$1" -o lstart=; }
same_process() {
    [ "$(process_path "$1")" = "$2" ] && [ "$(process_start "$1")" = "$3" ]
}
stop_core() {
    [ -n "$3" ] && same_process "$1" "$2" "$3" || return 1
    /bin/kill -TERM "$1" || return 1
    i=0
    while [ "$i" -lt 20 ]; do
        same_process "$1" "$2" "$3" || { /bin/echo TERM; return 0; }
        /bin/sleep 0.25
        i=$((i + 1))
    done
    same_process "$1" "$2" "$3" || { /bin/echo TERM; return 0; }
    /bin/kill -KILL "$1" || return 1
    i=0
    while [ "$i" -lt 8 ]; do
        same_process "$1" "$2" "$3" || { /bin/echo KILL; return 0; }
        /bin/sleep 0.25
        i=$((i + 1))
    done
    return 1
}
"#;

#[cfg(target_os = "macos")]
pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
pub(super) fn run_admin_stop(script: &str) -> Option<String> {
    crate::lifecycle::authorization::require_interactive().ok()?;
    let out = crate::process::command("/usr/bin/osascript")
        .args(["-e", &privileged_shell_script(script)])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "macos")]
pub(super) fn process_start(pid: u32) -> Option<String> {
    let started = crate::process::command("/bin/ps")
        .env("LC_ALL", "C")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()
        .ok()?;
    let value = std::str::from_utf8(&started.stdout)
        .ok()?
        .trim_end_matches('\n');
    (started.status.success() && !value.trim().is_empty()).then(|| value.to_string())
}

#[cfg(target_os = "macos")]
pub(super) fn escalate_admin_stop(pid: u32, expected: &Path, started: &str) -> Option<StopOutcome> {
    let expected = std::fs::canonicalize(expected).ok()?;
    let script = format!(
        "{ADMIN_STOP_FUNCTION}\nstop_core {pid} {} {}",
        shell_quote(expected.to_str()?),
        shell_quote(started),
    );
    match run_admin_stop(&script).as_deref() {
        Some("TERM") => Some(StopOutcome::Terminated),
        Some("KILL") => Some(StopOutcome::Killed),
        _ => None,
    }
}

/// Stop a verified external process and preserve its descriptor on failure.
pub(super) fn kill_external_checked(
    pid: u32,
    expected: Option<&Path>,
    work_dir: Option<&Path>,
) -> bool {
    let Some(expected) = expected else {
        if !pid_is_alive(pid) {
            return true;
        }
        eprintln!("core kill: refusing to signal unverified external pid {pid}");
        return false;
    };
    // A permissions error is not proof that a privileged process has exited.
    #[cfg(target_os = "macos")]
    let started = process_start(pid);
    let gone = || process_matches_binary(pid, expected) == Some(false) || !pid_is_alive(pid);
    if gone() {
        return true;
    }
    if process_matches_binary(pid, expected) != Some(true)
        && !work_dir.is_some_and(|dir| verified_updated_core(pid, expected, dir))
    {
        eprintln!("core kill: cannot verify external process identity; retaining descriptor");
        return false;
    }
    #[cfg(unix)]
    {
        let verified = || {
            #[cfg(target_os = "macos")]
            if started.is_none() || process_start(pid) != started {
                return false;
            }
            process_matches_binary(pid, expected) == Some(true)
                || work_dir.is_some_and(|dir| verified_updated_core(pid, expected, dir))
        };
        let outcome = terminate_unix(pid, gone, verified, TERM_GRACE);
        #[cfg(target_os = "macos")]
        let outcome = if outcome == StopOutcome::PermissionDenied {
            match started
                .as_deref()
                .and_then(|started| escalate_admin_stop(pid, expected, started))
            {
                Some(admin) if wait_for_exit(gone, KILL_GRACE) => admin,
                _ => outcome,
            }
        } else {
            outcome
        };
        if let Some(dir) = work_dir {
            append_decision(
                dir,
                &format!("external core stop: pid={pid} outcome={outcome:?}"),
            );
        }
        outcome.confirmed()
    }
    #[cfg(not(unix))]
    {
        // #560：taskkill /PID 与身份校验之间存在 PID 复用窗口；改持句柄
        // 校验后终止。None（身份不符/查询失败）保留描述符走既有拒绝路径；
        // Some(false) 进程已不存在，交给 gone 判定自然确认。
        match terminate_verified_process(pid, expected) {
            None => {
                eprintln!(
                    "core kill: identity cannot be verified via handle; retaining descriptor"
                );
                false
            }
            _ => wait_for_exit(gone, KILL_GRACE),
        }
    }
}

// Tauri's macOS updater moves the running bundle into a temporary directory,
// then deletes it. proc_pidpath returns ENOENT for its still-running sidecar.
// Recover ONLY our persisted PID: a known updater text mapping, ownership of
// the recorded controller listener, and authenticated controller readiness must
// all agree. Never authorize a signal from the executable basename alone.
#[cfg(any(target_os = "macos", test))]
pub(super) fn updater_text_path(path: &Path, expected: &Path, temporary_root: &Path) -> bool {
    if !expected.ends_with("Crossbow.app/Contents/MacOS/mihomo")
        && !expected.ends_with("Crossbow.app/Contents/MacOS/sing-box")
    {
        return false;
    }
    let Some(name) = expected.file_name() else {
        return false;
    };
    let Ok(relative) = path.strip_prefix(temporary_root) else {
        return false;
    };
    let parts: Vec<_> = relative.components().collect();
    // Tauri 2's updater moves the old bundle to
    // <tmp>/tauri_updated_app<id>/Contents/MacOS/<binary>. Older Tauri
    // releases used <tmp>/tauri_current_app<id>/current_app/Contents/MacOS/<binary>.
    // Accept both shapes, but only when the bundle and binary names are exact.
    let updated_bundle = parts.len() == 4
        && parts[0].as_os_str().to_str().is_some_and(|v| {
            v.strip_prefix("tauri_updated_app").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_alphanumeric())
            })
        })
        && parts[1].as_os_str() == "Contents"
        && parts[2].as_os_str() == "MacOS"
        && parts[3].as_os_str() == name;
    let current_bundle = parts.len() == 5
        && parts[0].as_os_str().to_str().is_some_and(|v| {
            v.strip_prefix("tauri_current_app").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_alphanumeric())
            })
        })
        && parts[1].as_os_str() == "current_app"
        && parts[2].as_os_str() == "Contents"
        && parts[3].as_os_str() == "MacOS"
        && parts[4].as_os_str() == name;
    updated_bundle || current_bundle
}

#[cfg(target_os = "macos")]
fn verified_updated_core(pid: u32, expected: &Path, work_dir: &Path) -> bool {
    let Some(d) = Shared::read_descriptor(work_dir) else {
        return false;
    };
    if d.pid != pid || d.binary_path.as_deref() != Some(expected) || d.secret.is_empty() {
        return false;
    }
    let Ok(text) = crate::process::command("/usr/sbin/lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "txt", "-Fn"])
        .output()
    else {
        return false;
    };
    let root = std::fs::canonicalize(std::env::temp_dir()).ok();
    let mapped = String::from_utf8_lossy(&text.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .any(|name| {
            // The mapped file can be deleted, so normalize only the existing temp root.
            root.as_ref()
                .is_some_and(|root| updater_text_path(Path::new(name), expected, root))
        });
    if !text.status.success() || !mapped {
        return false;
    }
    let Some(endpoint) = d.resolved_endpoint() else {
        return false;
    };
    let listener = match &endpoint {
        ControllerEndpoint::Tcp { port } => crate::process::command("/usr/sbin/lsof")
            .args([
                "-nP",
                "-a",
                "-p",
                &pid.to_string(),
                "-i",
                &format!("TCP:{port}"),
                "-sTCP:LISTEN",
                "-Fp",
            ])
            .output(),
        ControllerEndpoint::Unix { path } => {
            let parent_ok = Path::new(path)
                .parent()
                .is_some_and(verify_private_socket_dir);
            if !parent_ok {
                return false;
            }
            crate::process::command("/usr/sbin/lsof")
                .args(["-nP", "-a", "-p", &pid.to_string(), "-U", "-Fpn"])
                .output()
        }
        ControllerEndpoint::NamedPipe { .. } => return false,
    };
    let Ok(listener) = listener else {
        return false;
    };
    let stdout = String::from_utf8_lossy(&listener.stdout);
    let owns_endpoint = match &endpoint {
        ControllerEndpoint::Tcp { .. } => stdout.lines().any(|line| line == format!("p{pid}")),
        ControllerEndpoint::Unix { path } => {
            stdout.lines().any(|line| line == format!("p{pid}"))
                && stdout
                    .lines()
                    .any(|line| line.strip_prefix('n') == Some(path.as_str()))
        }
        ControllerEndpoint::NamedPipe { .. } => false,
    };
    if !listener.status.success() || !owns_endpoint {
        return false;
    }
    let probe = ControllerProbe {
        endpoint,
        secret: d.secret,
        expected_pid: Some(pid),
    };
    probe.wait_ready(Duration::from_secs(2), || false, || !pid_is_alive(pid))
}
#[cfg(not(target_os = "macos"))]
fn verified_updated_core(_pid: u32, _expected: &Path, _work_dir: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
pub(crate) fn process_matches_binary(pid: u32, expected: &Path) -> Option<bool> {
    use std::ffi::CStr;
    use std::os::raw::{c_int, c_void};

    #[link(name = "proc")]
    unsafe extern "C" {
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    }

    let mut buffer = [0_i8; 4096];
    let len = unsafe {
        proc_pidpath(
            pid as c_int,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    };
    if len <= 0 {
        return None;
    }
    let Ok(actual) = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_str() else {
        return None;
    };
    match (
        std::fs::canonicalize(actual),
        std::fs::canonicalize(expected),
    ) {
        (Ok(actual), Ok(expected)) => Some(actual == expected),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
pub(super) fn process_matches_binary(pid: u32, expected: &Path) -> Option<bool> {
    match (
        std::fs::canonicalize(format!("/proc/{pid}/exe")),
        std::fs::canonicalize(expected),
    ) {
        (Ok(actual), Ok(expected)) => Some(actual == expected),
        _ => None,
    }
}

#[cfg(any(target_os = "windows", test))]
pub(super) fn windows_path_matches_expected(actual: &Path, expected: &Path) -> bool {
    let exact = match (
        std::fs::canonicalize(actual),
        std::fs::canonicalize(expected),
    ) {
        (Ok(actual), Ok(expected)) => actual
            .as_os_str()
            .eq_ignore_ascii_case(expected.as_os_str()),
        _ => actual
            .as_os_str()
            .eq_ignore_ascii_case(expected.as_os_str()),
    };
    exact || crate::engine::download::is_staged_backup_of(actual, expected)
}

#[cfg(target_os = "windows")]
pub(super) fn process_matches_binary(pid: u32, expected: &Path) -> Option<bool> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return if GetLastError() == ERROR_INVALID_PARAMETER {
                Some(false)
            } else {
                None
            };
        }
        let mut buf = [0_u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let actual = String::from_utf16_lossy(&buf[..len as usize]);
        Some(windows_path_matches_expected(Path::new(&actual), expected))
    }
}

/// #560：`taskkill /F /PID` 与身份校验之间存在 PID 复用窗口——校验通过后
/// 进程退出、PID 被系统分配给无关进程，taskkill 就会误杀。改为持句柄校验
/// 后终止：OpenProcess 的句柄引用内核对象，持有期间 PID 不会复用，
/// QueryFullProcessImageNameW 与 TerminateProcess 作用于同一对象。
/// 返回 Some(true)=已终止；Some(false)=进程已不存在；None=身份不符或查询
/// 失败，调用方按既有拒绝路径保留描述符。
#[cfg(target_os = "windows")]
pub(super) fn terminate_verified_process(pid: u32, expected: &Path) -> Option<bool> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    unsafe {
        let handle = OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            return if GetLastError() == ERROR_INVALID_PARAMETER {
                Some(false)
            } else {
                None
            };
        }
        let mut buf = [0_u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        if ok == 0 {
            CloseHandle(handle);
            return None;
        }
        let actual = String::from_utf16_lossy(&buf[..len as usize]);
        let verified = windows_path_matches_expected(Path::new(&actual), expected);
        if !verified {
            CloseHandle(handle);
            return None;
        }
        let terminated = TerminateProcess(handle, 1) != 0;
        CloseHandle(handle);
        Some(terminated)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub(super) fn process_matches_binary(_pid: u32, _expected: &Path) -> Option<bool> {
    None
}
