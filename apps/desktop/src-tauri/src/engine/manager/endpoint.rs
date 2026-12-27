//! 控制器端点分配、Unix 私有目录校验与 Windows Named Pipe SDDL 构造。

use std::path::Path;

use crossbow_core::{ControllerEndpoint, Engine};
use uuid::Uuid;

use super::free_port;

/// macOS `sun_path` 上限 104 字节，Linux 108 字节；留出 NUL 终止余量。
#[cfg(unix)]
const MAX_UNIX_SOCKET_BYTES: usize = 100;
#[cfg(unix)]
const SAMPLE_SOCKET_NAME: &str = "c-0123456789ab.sock";

/// 为本次内核启动分配控制器端点：
/// - `sing-box` 与 Windows/Linux 特权服务托管内核固定走 TCP loopback（保留白名单代理）；
/// - macOS/Linux mihomo 优先使用 `0700` 非符号链接私有目录内的 Unix domain socket；
/// - Windows 用户态 mihomo 优先使用限定当前用户 SID 的 Named Pipe；
/// - 目录校验失败、路径超长或 SID 不可得时回退 TCP loopback。
pub(super) fn allocate_controller_endpoint(
    engine: Engine,
    service_managed: bool,
    work_dir: &Path,
    mixed_port: u16,
) -> Result<(ControllerEndpoint, Option<&'static str>), String> {
    if engine == Engine::SingBox || service_managed {
        return allocate_tcp_endpoint(mixed_port).map(|ep| (ep, None));
    }
    #[cfg(unix)]
    {
        match allocate_unix_endpoint(work_dir) {
            Ok(endpoint) => {
                if let Some(path) = endpoint.unix_path() {
                    if let Some(parent) = path.parent() {
                        cleanup_stale_sockets(parent, Some(path));
                    }
                }
                Ok((endpoint, None))
            }
            Err(reason) => {
                super::append_decision(
                    work_dir,
                    &format!("controller: unix socket unavailable ({reason}), falling back to TCP"),
                );
                allocate_tcp_endpoint(mixed_port).map(|ep| (ep, Some("unix-fallback")))
            }
        }
    }
    #[cfg(windows)]
    {
        if current_user_pipe_sddl().is_some() {
            let name = format!(r"\\.\pipe\crossbow-ctrl-{}", Uuid::new_v4().simple());
            return Ok((ControllerEndpoint::NamedPipe { name }, None));
        }
        super::append_decision(
            work_dir,
            "controller: current user SID unavailable for pipe SDDL, falling back to TCP",
        );
        allocate_tcp_endpoint(mixed_port).map(|ep| (ep, Some("pipe-fallback")))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = work_dir;
        allocate_tcp_endpoint(mixed_port).map(|ep| (ep, None))
    }
}

pub(super) fn allocate_tcp_endpoint(mixed_port: u16) -> Result<ControllerEndpoint, String> {
    for _ in 0..32 {
        let port = free_port().ok_or("no free port for controller")?;
        if port >= 1024 && port != mixed_port {
            return Ok(ControllerEndpoint::Tcp { port });
        }
    }
    Err("could not allocate free controller port >= 1024 distinct from mixed port".into())
}

#[cfg(unix)]
pub(super) fn verify_private_socket_dir(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    let euid = unsafe { libc::geteuid() };
    meta.uid() == euid && (meta.mode() & 0o777) == 0o700
}

#[cfg(unix)]
fn ensure_private_socket_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {
            if !verify_private_socket_dir(dir) {
                return Err(format!(
                    "socket dir {} is not user-owned 0700",
                    dir.display()
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(dir)
                .map_err(|e| format!("create socket dir {}: {e}", dir.display()))?;
            if !verify_private_socket_dir(dir) {
                return Err(format!(
                    "created socket dir {} failed 0700 ownership check",
                    dir.display()
                ));
            }
            Ok(())
        }
        Err(err) => Err(format!("stat socket dir {}: {err}", dir.display())),
    }
}

#[cfg(unix)]
fn socket_path_fits(dir: &Path, name: &str) -> bool {
    use std::os::unix::ffi::OsStrExt;
    dir.join(name).as_os_str().as_bytes().len() <= MAX_UNIX_SOCKET_BYTES
}

#[cfg(unix)]
fn allocate_unix_endpoint(work_dir: &Path) -> Result<ControllerEndpoint, String> {
    let euid = unsafe { libc::geteuid() };
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if socket_path_fits(work_dir, SAMPLE_SOCKET_NAME) && verify_private_socket_dir(work_dir) {
        candidates.push(work_dir.to_path_buf());
    }
    #[cfg(target_os = "linux")]
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        let expected = format!("/run/user/{euid}");
        if xdg == expected {
            candidates.push(std::path::PathBuf::from(xdg).join(format!("cb-{euid}")));
        }
    }
    candidates.push(std::path::PathBuf::from(format!("/tmp/cb-{euid}")));

    let sock_name = format!("c-{}.sock", &Uuid::new_v4().simple().to_string()[..12]);
    let mut last_err = "no candidate socket directory fits sun_path".to_string();
    for dir in candidates {
        if !socket_path_fits(&dir, &sock_name) {
            last_err = format!("path too long under {}", dir.display());
            continue;
        }
        match ensure_private_socket_dir(&dir) {
            Ok(()) => {
                let path = dir.join(&sock_name);
                return Ok(ControllerEndpoint::Unix {
                    path: path.to_string_lossy().into_owned(),
                });
            }
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

#[cfg(unix)]
pub(super) fn cleanup_unix_socket(endpoint: &ControllerEndpoint) {
    use std::os::unix::fs::FileTypeExt;
    let Some(path) = endpoint.unix_path() else {
        return;
    };
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(not(unix))]
pub(super) fn cleanup_unix_socket(_endpoint: &ControllerEndpoint) {}

#[cfg(unix)]
pub(super) fn cleanup_stale_sockets(dir: &Path, keep: Option<&Path>) {
    use std::os::unix::fs::FileTypeExt;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.is_some_and(|k| k == path) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("c-") || !name.ends_with(".sock") {
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_socket() {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

/// 构造 mihomo `LISTEN_NAMEDPIPE_SDDL`：仅允许 SYSTEM、Administrators 与当前用户读写。
#[cfg(windows)]
pub(super) fn current_user_pipe_sddl() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return None;
        }
        let mut buffer = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut str_sid: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut str_sid) == 0 || str_sid.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *str_sid.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(str_sid, len));
        LocalFree(str_sid.cast());
        if sid.is_empty() || !sid.starts_with("S-1-") {
            return None;
        }
        Some(format!("D:PAI(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})"))
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn verify_private_socket_dir_accepts_0700_and_rejects_loose_or_symlink() {
        let dir = tempfile::Builder::new()
            .prefix("cb")
            .tempdir_in("/tmp")
            .unwrap();
        let priv_dir = dir.path().join("priv");
        std::fs::create_dir(&priv_dir).unwrap();
        std::fs::set_permissions(&priv_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(verify_private_socket_dir(&priv_dir));

        let loose_dir = dir.path().join("loose");
        std::fs::create_dir(&loose_dir).unwrap();
        std::fs::set_permissions(&loose_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!verify_private_socket_dir(&loose_dir));

        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&priv_dir, &link).unwrap();
        assert!(!verify_private_socket_dir(&link));
    }

    #[test]
    fn allocate_endpoint_uses_unix_for_mihomo_and_tcp_for_singbox_or_service() {
        let dir = tempfile::Builder::new()
            .prefix("cb")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();

        let (mihomo_ep, _) =
            allocate_controller_endpoint(Engine::Mihomo, false, dir.path(), 7897).unwrap();
        assert!(
            matches!(mihomo_ep, ControllerEndpoint::Unix { .. }),
            "{mihomo_ep:?}"
        );
        assert!(mihomo_ep.unix_path().unwrap().to_string_lossy().len() <= MAX_UNIX_SOCKET_BYTES);

        let (sb_ep, _) =
            allocate_controller_endpoint(Engine::SingBox, false, dir.path(), 7897).unwrap();
        assert!(matches!(sb_ep, ControllerEndpoint::Tcp { .. }), "{sb_ep:?}");

        let (svc_ep, _) =
            allocate_controller_endpoint(Engine::Mihomo, true, dir.path(), 7897).unwrap();
        assert!(
            matches!(svc_ep, ControllerEndpoint::Tcp { .. }),
            "{svc_ep:?}"
        );
    }

    #[test]
    fn cleanup_stale_sockets_only_removes_other_c_sockets() {
        use std::os::unix::net::UnixListener;

        let dir = tempfile::Builder::new()
            .prefix("cb")
            .tempdir_in("/tmp")
            .unwrap();
        let stale = dir.path().join("c-old000000001.sock");
        let keep = dir.path().join("c-new000000002.sock");
        let regular = dir.path().join("c-not-a-socket.sock");
        let _l1 = UnixListener::bind(&stale).unwrap();
        let _l2 = UnixListener::bind(&keep).unwrap();
        std::fs::write(&regular, b"keep").unwrap();

        cleanup_stale_sockets(dir.path(), Some(&keep));
        assert!(!stale.exists());
        assert!(keep.exists());
        assert!(regular.exists());

        cleanup_unix_socket(&ControllerEndpoint::Unix {
            path: keep.to_string_lossy().into_owned(),
        });
        assert!(!keep.exists());
    }

    #[test]
    fn long_work_dir_falls_back_to_short_unix_dir() {
        let dir = tempfile::Builder::new()
            .prefix("cb")
            .tempdir_in("/tmp")
            .unwrap();
        let deep = dir
            .path()
            .join("a".repeat(40))
            .join("b".repeat(40))
            .join("c".repeat(40));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::set_permissions(&deep, std::fs::Permissions::from_mode(0o700)).unwrap();

        let ep = allocate_unix_endpoint(&deep).unwrap();
        let p = ep.unix_path().unwrap();
        assert!(
            !p.starts_with(&deep),
            "long work_dir should not be used: {}",
            p.display()
        );
        assert!(p.to_string_lossy().len() <= MAX_UNIX_SOCKET_BYTES);
    }

    #[test]
    fn allocate_tcp_endpoint_returns_non_privileged_port_distinct_from_mixed_port() {
        let ep = allocate_tcp_endpoint(7897).unwrap();
        let port = ep.tcp_port().expect("expected TCP endpoint");
        assert!(port >= 1024, "port must be >= 1024, got {port}");
        assert_ne!(port, 7897);
    }
}
