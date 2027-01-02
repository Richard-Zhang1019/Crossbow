//! A single-user TUN session. The system manager grants only CAP_NET_ADMIN;
//! the GUI owns a live socket, while this process owns the core and its routes.
use crate::linux_peer::{
    parse_proc_stat, parse_proc_status_uids, resolve_caller_pid_with, validate_caller_exe,
    AuthorizedCaller, CallerExeInfo, InstalledDesktopExe, PeerIdentity, ENV_CALLER_EXE_DEV,
    ENV_CALLER_EXE_INO, ENV_CALLER_PID, ENV_CALLER_STARTTIME, ERR_UNAUTHORIZED_CALLER,
};
use crossbow_service::linux_network::{
    self as network, NetworkSnapshot, WireguardPlan, DEVICE, MARK, PRIORITY, PROTOCOL, TABLE,
    WIREGUARD_PRIORITY, WIREGUARD_TABLE,
};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const INSTALL: &str = "/usr/lib/crossbow";
const SERVICE: &str = "/usr/lib/crossbow/crossbow-service";
const DESKTOP_INSTALL: &str = "/usr/lib/crossbow/crossbow-desktop";
const CORE: &str = "/usr/lib/crossbow/mihomo";
const PKEXEC: &str = "/usr/bin/pkexec";
const RUNTIME: &str = "/run/crossbow-tun";
const SOCKET: &str = "/run/crossbow-tun/control.sock";
const JOURNAL: &str = "/run/crossbow-tun/network.json";
const SESSION: &str = "/run/crossbow-tun/session";
const FRAME_LIMIT: usize = 4096;
const VERIFY_INTERVAL: Duration = Duration::from_secs(3);
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}
fn uid() -> u32 {
    unsafe { libc::geteuid() }
}

pub fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode] if mode == "--authorize" => authorize(),
        [mode] if mode == "--serve" => serve(),
        [mode] if mode == "--cleanup" => cleanup(),
        _ => Err("expected --authorize, --serve or --cleanup".into()),
    }
}

fn protected_install() -> Result<(), String> {
    for path in ["/usr", "/usr/lib", INSTALL, SERVICE, CORE] {
        let meta = fs::symlink_metadata(path).map_err(|e| format!("安装不完整：{path}: {e}"))?;
        if meta.file_type().is_symlink() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(format!(
                "安装路径必须由 root 管理且不可被普通用户改写：{path}"
            ));
        }
        if [SERVICE, CORE].contains(&path) && (!meta.is_file() || meta.mode() & 0o111 == 0) {
            return Err(format!("安装程序不可执行：{path}"));
        }
    }
    Ok(())
}

fn authorize() -> Result<(), String> {
    if uid() != 0 {
        return Err("请通过系统授权启动 Crossbow TUN 服务".into());
    }
    let owner = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|owner| *owner > 0)
        .ok_or("缺少有效的 pkexec 调用用户")?;
    protected_install()?;
    let caller = resolve_authorized_caller(owner)?;
    if Path::new(JOURNAL).symlink_metadata().is_ok() {
        return Err("上次 TUN 清理尚未完成，请先由原用户恢复网络；没有覆盖残留记录".into());
    }
    if let Ok(meta) = fs::symlink_metadata(RUNTIME) {
        if !meta.is_dir() || meta.file_type().is_symlink() || meta.uid() != owner {
            return Err("TUN 运行目录属于其他用户或状态异常，请管理员核查；没有接管该目录".into());
        }
    }
    let result = Command::new("/usr/bin/systemd-run")
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin")
        .env("LC_ALL", "C")
        .args([
            "--unit=crossbow-tun",
            "--collect",
            "--quiet",
            "--service-type=exec",
        ])
        .arg(format!("--property=User={owner}"))
        .args([
            "--property=AmbientCapabilities=CAP_NET_ADMIN",
            "--property=CapabilityBoundingSet=CAP_NET_ADMIN",
            "--property=NoNewPrivileges=yes",
            "--property=ProtectSystem=full",
            "--property=PrivateTmp=yes",
            "--property=RuntimeDirectory=crossbow-tun",
            "--property=RuntimeDirectoryMode=0700",
            "--property=RuntimeDirectoryPreserve=yes",
            "--property=KillMode=control-group",
            "--property=TimeoutStopSec=10",
            "--property=UMask=0077",
            "--property=ExecStopPost=/usr/lib/crossbow/crossbow-service --cleanup",
        ])
        .arg(format!(
            "--property=Environment={ENV_CALLER_PID}={}",
            caller.pid
        ))
        .arg(format!(
            "--property=Environment={ENV_CALLER_STARTTIME}={}",
            caller.starttime
        ))
        .arg(format!(
            "--property=Environment={ENV_CALLER_EXE_DEV}={}",
            caller.exe_dev
        ))
        .arg(format!(
            "--property=Environment={ENV_CALLER_EXE_INO}={}",
            caller.exe_ino
        ))
        .args([SERVICE, "--serve"])
        .output()
        .map_err(|e| format!("启动系统服务失败：{e}"))?;
    if !result.status.success() {
        return Err(format!(
            "启动系统服务失败：{}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(())
}

fn own_directory(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || meta.uid() != uid()
        || meta.mode() & 0o077 != 0
    {
        return Err(format!("运行目录权限不正确：{}", path.display()));
    }
    Ok(())
}

fn read_proc_stat(pid: u32) -> Result<(u32, u64), String> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_err(|e| format!("读取进程状态失败：{e}"))?;
    parse_proc_stat(&text)
}

fn read_proc_uids(pid: u32) -> Result<(u32, u32), String> {
    let text = fs::read_to_string(format!("/proc/{pid}/status"))
        .map_err(|e| format!("读取进程用户身份失败：{e}"))?;
    parse_proc_status_uids(&text)
}

fn read_proc_exe_identity(pid: u32) -> Result<(u64, u64), String> {
    let meta = fs::metadata(format!("/proc/{pid}/exe"))
        .map_err(|e| format!("读取进程程序身份失败：{e}"))?;
    Ok((meta.dev(), meta.ino()))
}

fn resolve_authorized_caller(owner: u32) -> Result<AuthorizedCaller, String> {
    let immediate_ppid = unsafe { libc::getppid() };
    if immediate_ppid <= 1 {
        return Err("无法确认发起授权的桌面进程身份".into());
    }
    let pkexec_exe = fs::canonicalize(PKEXEC).map_err(|e| format!("无法定位 pkexec：{e}"))?;
    let caller_pid = resolve_caller_pid_with(
        owner,
        immediate_ppid as u32,
        &pkexec_exe,
        read_proc_uids,
        |pid| {
            fs::read_link(format!("/proc/{pid}/exe"))
                .and_then(fs::canonicalize)
                .map_err(|e| e.to_string())
        },
        |pid| read_proc_stat(pid).map(|(ppid, _)| ppid),
    )?;
    let (_, starttime) = read_proc_stat(caller_pid)?;
    let exe_path = fs::read_link(format!("/proc/{caller_pid}/exe"))
        .map_err(|e| format!("读取进程程序路径失败：{e}"))?;
    let exe_meta = fs::metadata(format!("/proc/{caller_pid}/exe"))
        .map_err(|e| format!("读取进程程序身份失败：{e}"))?;
    let caller_exe = CallerExeInfo {
        path: exe_path,
        uid: exe_meta.uid(),
        mode: exe_meta.mode(),
        is_file: exe_meta.is_file(),
        nlink: exe_meta.nlink(),
        dev: exe_meta.dev(),
        ino: exe_meta.ino(),
    };
    let installed_desktop = match fs::symlink_metadata(DESKTOP_INSTALL) {
        Ok(meta) => {
            if meta.file_type().is_symlink()
                || !meta.is_file()
                || meta.uid() != 0
                || meta.mode() & 0o022 != 0
                || meta.mode() & 0o111 == 0
            {
                return Err(format!(
                    "桌面安装路径必须由 root 管理且不可被普通用户改写：{DESKTOP_INSTALL}"
                ));
            }
            Some(InstalledDesktopExe {
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("检查桌面安装路径失败：{error}")),
    };
    validate_caller_exe(owner, &caller_exe, installed_desktop)?;
    let (exe_dev, exe_ino) = (caller_exe.dev, caller_exe.ino);
    if unsafe { libc::getppid() } != immediate_ppid
        || (caller_pid != immediate_ppid as u32
            && read_proc_stat(immediate_ppid as u32)?.0 != caller_pid)
        || read_proc_uids(caller_pid)? != (owner, owner)
        || read_proc_stat(caller_pid)?.1 != starttime
    {
        return Err("授权调用进程在认证期间发生变化".into());
    }
    Ok(AuthorizedCaller {
        uid: owner,
        pid: caller_pid,
        starttime,
        exe_dev,
        exe_ino,
    })
}

fn caller_is_alive(caller: &AuthorizedCaller) -> bool {
    read_proc_stat(caller.pid).is_ok_and(|(_, st)| st == caller.starttime)
        && read_proc_exe_identity(caller.pid)
            .is_ok_and(|(dev, ino)| dev == caller.exe_dev && ino == caller.exe_ino)
}

fn peer_credentials(stream: &UnixStream) -> Result<libc::ucred, String> {
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut len,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if len as usize != std::mem::size_of::<libc::ucred>() {
        return Err("invalid peer credentials".into());
    }
    Ok(credentials)
}

fn verify_peer(stream: &UnixStream, caller: &AuthorizedCaller) -> Result<(), String> {
    let ucred = peer_credentials(stream)?;
    let pid = caller
        .verify_ucred(ucred.uid, ucred.pid)
        .map_err(str::to_string)?;
    let (_, starttime) = read_proc_stat(pid).map_err(|_| ERR_UNAUTHORIZED_CALLER.to_string())?;
    let (exe_dev, exe_ino) =
        read_proc_exe_identity(pid).map_err(|_| ERR_UNAUTHORIZED_CALLER.to_string())?;
    caller
        .verify_identity(&PeerIdentity {
            uid: ucred.uid,
            pid,
            starttime,
            exe_dev,
            exe_ino,
        })
        .map_err(str::to_string)
}

fn reply(stream: &mut UnixStream, value: Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    stream.write_all(&bytes).map_err(|e| e.to_string())
}

/// Preserve partial frames across the short socket timeout used by the watchdog.
fn read_frame(stream: &mut UnixStream, buffer: &mut Vec<u8>) -> Result<Option<Value>, String> {
    loop {
        let mut byte = [0];
        match stream.read(&mut byte) {
            Ok(0) => return Err("desktop disconnected".into()),
            Ok(_) if byte[0] == b'\n' => {
                let value = serde_json::from_slice(buffer).map_err(|_| "invalid request JSON")?;
                buffer.clear();
                return Ok(Some(value));
            }
            Ok(_) => {
                if buffer.len() >= FRAME_LIMIT {
                    return Err("request too large".into());
                }
                buffer.push(byte[0]);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(None)
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    crossbow_service::read_limited_file(file, limit)
}

fn controlled_config(
    bytes: &[u8],
    wireguard_coexist: bool,
) -> Result<crate::policy::SanitizedConfig, String> {
    let mut sanitized = crate::policy::parse_and_sanitize(bytes)?;
    let root = sanitized
        .document
        .as_mapping_mut()
        .ok_or("config must be a mapping")?;
    let key = serde_yaml::Value::from;
    root.insert(key("routing-mark"), serde_yaml::Value::from(MARK));
    root.insert(key("ipv6"), serde_yaml::Value::Bool(true));
    // Match the desktop runtime and initialize the shared cache before readiness.
    root.entry(key("profile"))
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()))
        .as_mapping_mut()
        .ok_or("profile must be a mapping")?
        .insert(key("store-selected"), serde_yaml::Value::Bool(true));
    // mihomo 1.19.32 / sing-tun 0.4.27 installs IPv6 routes and an oif rule even
    // with auto-route=false if Inet6Address is nonempty. gvisor still forwards
    // IPv6 with an empty list; this service owns both families' routes instead.
    let mut tun = json!({"enable":true,"device":DEVICE,"stack":"gvisor","auto-route":false,
        "auto-redirect":false,"auto-detect-interface":true,"dns-mode":"disabled",
        "dns-hijack":["any:53","tcp://any:53"],"inet6-address":[]});
    if wireguard_coexist {
        tun["dns-hijack"] = json!([]);
    }
    root.insert(
        key("tun"),
        serde_yaml::to_value(tun).map_err(|e| e.to_string())?,
    );
    // Keep upstream DNS choices, but never let the service bind another DNS listener.
    let dns = root
        .entry(key("dns"))
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
    let Some(dns) = dns.as_mapping_mut() else {
        return Err("dns must be a mapping".into());
    };
    dns.remove(key("listen"));
    dns.insert(key("enable"), serde_yaml::Value::Bool(true));
    dns.insert(
        key("enhanced-mode"),
        key(if wireguard_coexist {
            "redir-host"
        } else {
            "fake-ip"
        }),
    );
    dns.entry(key("nameserver")).or_insert_with(|| {
        serde_yaml::Value::Sequence(vec![serde_yaml::Value::String(
            "https://1.1.1.1/dns-query".into(),
        )])
    });
    Ok(sanitized)
}

fn create_sealed_config_memfd(yaml: &[u8]) -> Result<OwnedFd, String> {
    let fd = unsafe {
        libc::memfd_create(
            c"crossbow-runtime.yaml".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(format!(
            "创建隔离配置内存文件失败：{}",
            std::io::Error::last_os_error()
        ));
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut file = File::from(owned);
    file.write_all(yaml).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    file.rewind().map_err(|e| e.to_string())?;
    if unsafe { libc::fchmod(file.as_raw_fd(), 0o400) } != 0 {
        return Err(format!(
            "设置隔离配置权限失败：{}",
            std::io::Error::last_os_error()
        ));
    }
    let seals = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(format!(
            "锁定隔离配置失败：{}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(OwnedFd::from(file))
}

fn deny_same_uid_inspection() -> Result<(), String> {
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) } != 0 {
        return Err(format!(
            "禁止同用户进程检查服务内存失败：{}",
            std::io::Error::last_os_error()
        ));
    }
    if unsafe { libc::prctl(libc::PR_GET_DUMPABLE) } != 0 {
        return Err("服务进程仍允许内存检查".into());
    }
    Ok(())
}

fn ensure_owned_subdir(session: &Path, target_dir: &Path) -> Result<(), String> {
    let rel = target_dir
        .strip_prefix(session)
        .map_err(|_| "asset path escapes session directory".to_string())?;
    let mut cur = session.to_path_buf();
    own_directory(&cur)?;
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|e| e.to_string())?;
                fs::set_permissions(&cur, fs::Permissions::from_mode(0o700))
                    .map_err(|e| e.to_string())?;
            }
            Err(e) => return Err(e.to_string()),
        }
        own_directory(&cur)?;
    }
    Ok(())
}

fn ensure_ports_available(addresses: &[SocketAddr]) -> Result<(), String> {
    let mut listeners = Vec::with_capacity(addresses.len());
    for address in addresses {
        listeners.push(
            TcpListener::bind(address)
                .map_err(|e| format!("内核监听端口 {address} 已被占用或不可用：{e}"))?,
        );
    }
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    // O_NOFOLLOW blocks symlink redirection; O_NONBLOCK prevents a same-UID
    // FIFO replacement (e.g. network.json.tmp) from blocking Journal::save()
    // during ExecStopPost cleanup.
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err("runtime file has unsafe permissions".into());
    }
    file.set_len(0)
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())
}

struct PreparedSession {
    internal_port: crate::controller_proxy::ReservedPort,
    secret: String,
    config_memfd: OwnedFd,
    proxy: crate::controller_proxy::ControllerProxy,
    log: File,
}

fn prepare(request: &Value, wireguard_coexist: bool) -> Result<PreparedSession, String> {
    let config = request["config"]
        .as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or("config must be an absolute path")?;
    let log = request["log"]
        .as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or("log must be an absolute path")?;
    let bytes = read_limited(config, crate::policy::MAX_CONFIG)?;
    let sanitized = controlled_config(&bytes, wireguard_coexist)?;
    let internal_port = crate::controller_proxy::reserve_internal_port(&[
        sanitized.mixed_port,
        sanitized.client_controller.port(),
    ])?;
    let internal_addr = internal_port.addr();
    let internal_secret = crate::controller_proxy::generate_secret()?;
    ensure_ports_available(&[SocketAddr::from((
        Ipv4Addr::LOCALHOST,
        sanitized.mixed_port,
    ))])?;
    let client_controller = sanitized.client_controller;
    let client_secret = sanitized.client_secret.clone();
    let provider_paths = sanitized.provider_paths.clone();
    let proxy = crate::controller_proxy::ControllerProxy::start(
        client_controller,
        client_secret,
        internal_addr,
        internal_secret.clone(),
    )?;
    let yaml = sanitized.into_yaml_with_controller(internal_addr, &internal_secret)?;
    let config_memfd = create_sealed_config_memfd(yaml.as_bytes())?;

    fs::create_dir(SESSION).map_err(|e| format!("建立 TUN 工作目录失败：{e}"))?;
    fs::set_permissions(SESSION, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    own_directory(Path::new(SESSION))?;
    let base = config.parent().ok_or("missing configuration directory")?;
    copy_assets(base, Path::new(SESSION), provider_paths)?;
    link_cache(base, Path::new(SESSION))?;
    // This process has the requesting user's filesystem privileges, never root's.
    let log = OpenOptions::new()
        .create(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(log)
        .map_err(|e| e.to_string())?;
    let meta = log.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.uid() != uid() {
        return Err("log must be a user-owned regular file".into());
    }
    log.set_len(0).map_err(|e| e.to_string())?;
    Ok(PreparedSession {
        internal_port,
        secret: internal_secret,
        config_memfd,
        proxy,
        log,
    })
}

fn copy_assets(base: &Path, session: &Path, mut paths: Vec<String>) -> Result<(), String> {
    paths.extend(
        [
            // The desktop downloads these lowercase names (core_manager::GEO_FILES).
            "geoip.metadb",
            "geosite.dat",
            "GeoIP.dat",
            "GeoSite.dat",
            "geosite.db",
            "country.mmdb",
            "Country.mmdb",
            "ASN.mmdb",
        ]
        .map(str::to_string),
    );
    paths.sort();
    paths.dedup();
    let mut total = 0usize;
    for relative in paths {
        let source = base.join(&relative);
        let bytes = match fs::symlink_metadata(&source) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err("source cannot be a symlink".into());
                }
                read_limited(&source, crate::policy::MAX_ASSET)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        total += bytes.len();
        if total > 128 * 1024 * 1024 {
            return Err("provider assets too large".into());
        }
        let output = session.join(relative);
        ensure_owned_subdir(session, output.parent().ok_or("invalid asset path")?)?;
        write_private(&output, &bytes)?;
    }
    Ok(())
}

fn link_cache(base: &Path, session: &Path) -> Result<(), String> {
    let target = fs::canonicalize(base)
        .map_err(|e| e.to_string())?
        .join("cache.db");
    let cache = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&target)
        .map_err(|e| format!("无法打开节点选择缓存：{e}"))?;
    let meta = cache.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.uid() != uid() {
        return Err("节点选择缓存必须是当前用户的普通文件".into());
    }
    if unsafe { libc::flock(cache.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("节点选择缓存仍被占用，请等待原内核退出后重试".into());
    }
    // Both modes use the same database. Removing SESSION only removes this link,
    // so selection writes survive service/core crashes without a copy-back step.
    std::os::unix::fs::symlink(target, session.join("cache.db"))
        .map_err(|e| format!("无法共享节点选择缓存：{e}"))
}

fn verify_cache_link(session: &Path) -> Result<(), String> {
    if !fs::symlink_metadata(session.join("cache.db"))
        .map_err(|e| e.to_string())?
        .file_type()
        .is_symlink()
    {
        // The pinned core replaces a corrupt database by unlinking its path.
        return Err("mihomo 未使用共享节点缓存；请先在显式代理模式修复缓存后重试".into());
    }
    Ok(())
}

fn cache_ready(session: &Path) -> Result<bool, String> {
    verify_cache_link(session)?;
    let target = fs::read_link(session.join("cache.db")).map_err(|e| e.to_string())?;
    let cache = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&target)
        .map_err(|e| e.to_string())?;
    let meta = cache.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.uid() != uid() {
        return Err("节点选择缓存必须是当前用户的普通文件".into());
    }
    if unsafe { libc::flock(cache.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        // Dropping this descriptor releases the probe lock. /version can be
        // available before providers and the selected-node cache have loaded.
        return Ok(false);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock {
        Ok(true)
    } else {
        Err(format!("无法确认节点选择缓存就绪：{error}"))
    }
}

#[path = "linux_resources.rs"]
mod resources;
use resources::*;

enum VerifyFailure {
    Network(String),
    Session(String),
}

impl VerifyFailure {
    fn into_stage(self) -> (&'static str, String) {
        match self {
            Self::Network(error) => ("TUN network verification failed", error),
            Self::Session(error) => ("TUN session verification failed", error),
        }
    }
}

fn verify_due(last_verify: Instant, now: Instant, interval: Duration) -> bool {
    now.saturating_duration_since(last_verify) >= interval
}

struct Session {
    child: Option<Child>,
    proxy: Option<crate::controller_proxy::ControllerProxy>,
    ifindex: Option<u32>,
    wireguard: Option<WireguardPlan>,
    resources: Vec<Resource>,
}
impl Session {
    fn new() -> Self {
        Self {
            child: None,
            proxy: None,
            ifindex: None,
            wireguard: None,
            resources: Vec::new(),
        }
    }
    fn start(&mut self, request: &Value) -> Result<(), String> {
        let enabled = match request.get("wireguard_coexist") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or("invalid WireGuard coexistence setting")?,
        };
        let own_pids = [std::process::id()];
        self.wireguard = if enabled {
            Some(network::wireguard_plan(None, &own_pids)?)
        } else {
            network::ensure_available(None, &own_pids)?;
            None
        };
        self.resources = Resource::for_session(self.wireguard.as_ref());
        if self.resources.len() > MAX_RESOURCES {
            return Err("WireGuard 共存所需的路由资源过多".into());
        }
        let PreparedSession {
            internal_port,
            secret,
            config_memfd,
            proxy,
            log,
        } = prepare(request, enabled)?;
        let controller = internal_port.addr();
        self.proxy = Some(proxy);
        let stderr = log.try_clone().map_err(|e| e.to_string())?;
        let config_fd = config_memfd.as_raw_fd();
        let config_arg = format!("/proc/self/fd/{config_fd}");
        let mut command = Command::new(CORE);
        command
            .args(["-d", SESSION, "-f", &config_arg])
            .current_dir(SESSION)
            .env_clear()
            // Older pinned cores ignore dns-mode and discover resolvectl through
            // PATH. Only the two installed binaries are in this root-owned dir.
            .env("PATH", INSTALL)
            .env("HOME", SESSION)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(stderr);
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_DUMPABLE, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let flags = libc::fcntl(config_fd, libc::F_GETFD);
                if flags < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(config_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        drop(internal_port);
        let child = command
            .spawn()
            .map_err(|e| format!("启动 mihomo 失败：{e}"))?;
        drop(config_memfd);
        let child = self.child.insert(child);
        let deadline = Instant::now() + Duration::from_secs(20);
        let ifindex = loop {
            if STOP.load(Ordering::Relaxed) {
                return Err("服务正在停止".into());
            }
            if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                return Err("mihomo 在就绪前退出，请查看内核日志".into());
            }
            if let Some(index) = network::tun_device_index()? {
                if self.ifindex != Some(index) {
                    self.ifindex = Some(index);
                    // Record interface identity before waiting for the controller.
                    Journal {
                        ifindex: index,
                        resources: Vec::new(),
                        pending: None,
                    }
                    .save()?;
                }
                if controller_ready(controller, &secret) && cache_ready(Path::new(SESSION))? {
                    break index;
                }
            }
            if Instant::now() >= deadline {
                return Err("等待 TUN 设备、内核控制器和节点缓存超时".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        self.verify_network()?;
        Journal {
            ifindex,
            resources: Vec::new(),
            pending: None,
        }
        .install(&self.resources)?;
        self.verify_network()?;
        self.verify_session()
    }
    fn stop(&mut self) -> Result<(), String> {
        self.proxy.take();
        if let Some(child) = self.child.as_mut() {
            if child.try_wait().map_err(|e| e.to_string())?.is_none() {
                unsafe {
                    libc::kill(child.id() as i32, libc::SIGTERM);
                }
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                        break;
                    }
                    if Instant::now() >= deadline {
                        child.kill().map_err(|e| format!("停止内核失败：{e}"))?;
                        let deadline = Instant::now() + Duration::from_secs(2);
                        loop {
                            if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                                break;
                            }
                            if Instant::now() >= deadline {
                                return Err("内核未确认退出，保留会话和恢复记录".into());
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            self.child = None;
        }
        cleanup()?;
        self.ifindex = None;
        self.wireguard = None;
        self.resources.clear();
        Ok(())
    }
    fn network_context(&self) -> Result<(u32, [u32; 2]), String> {
        let child = self.child.as_ref().ok_or("TUN 会话缺少内核进程句柄")?;
        let ifindex = self.ifindex.ok_or("TUN 尚未就绪")?;
        Ok((ifindex, [std::process::id(), child.id()]))
    }
    fn verify_network(&self) -> Result<(), String> {
        self.network_context()?;
        self.verify_network_with_snapshot(&network::capture_snapshot()?)
    }
    fn verify_network_with_snapshot(&self, snapshot: &NetworkSnapshot) -> Result<(), String> {
        let (ifindex, pids) = self.network_context()?;
        if let Some(expected) = &self.wireguard {
            if network::wireguard_plan_with_snapshot(snapshot, Some(ifindex), &pids)? != *expected {
                return Err("WireGuard 接口、路由或固定端点发生变化，正在退出本次接管".into());
            }
            Ok(())
        } else {
            network::ensure_available_with_snapshot(snapshot, Some(ifindex), &pids, false)
        }
    }
    fn status(&self) -> Value {
        json!({"ok":true,"wireguard_coexist_supported":true,"active":self.child.is_some(),"pid":self.child.as_ref().map(Child::id),"ifindex":self.ifindex,"stopped":self.child.is_none() && self.ifindex.is_none()})
    }
    fn verify_session(&self) -> Result<(), String> {
        self.require_session_cache()?;
        self.verify_session_with_snapshot(&network::capture_snapshot()?)
    }
    fn require_session_cache(&self) -> Result<(), String> {
        if cache_ready(Path::new(SESSION))? {
            Ok(())
        } else {
            Err("内核节点缓存未保持打开，正在退出本次接管".into())
        }
    }
    fn verify_session_with_snapshot(&self, snapshot: &NetworkSnapshot) -> Result<(), String> {
        let expected = self.ifindex.ok_or("TUN 尚未就绪")?;
        if snapshot.device_index() != Some(expected) {
            return Err("TUN 接口已消失或身份发生变化".into());
        }
        for family in [4, 6] {
            let routes = snapshot.routes(family);
            let rules = snapshot.rules(family);
            let resources: Vec<_> = self
                .resources
                .iter()
                .filter(|r| r.family() == family)
                .collect();
            for resource in &resources {
                let rows = if resource.is_rule() { rules } else { routes };
                if !resource.exists_in(rows)? {
                    return Err("TUN 路由已变化，正在退出本次接管".into());
                }
            }
            if self.wireguard.is_some() {
                for (rows, is_rule) in [(routes, false), (rules, true)] {
                    if rows.iter().any(|row| {
                        (in_table(row, TABLE) || in_table(row, WIREGUARD_TABLE))
                            && !resources.iter().any(|resource| {
                                resource.is_rule() == is_rule
                                    && in_table(row, resource.table())
                                    && resource.matches(row)
                            })
                    }) {
                        return Err("Crossbow 路由表出现未登记的资源，正在退出本次接管".into());
                    }
                }
            }
        }
        Ok(())
    }
    fn verify_active(&self) -> Result<(), VerifyFailure> {
        let snapshot = network::capture_snapshot().map_err(VerifyFailure::Network)?;
        self.verify_network_with_snapshot(&snapshot)
            .map_err(VerifyFailure::Network)?;
        self.require_session_cache()
            .map_err(VerifyFailure::Session)?;
        self.verify_session_with_snapshot(&snapshot)
            .map_err(VerifyFailure::Session)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("TUN cleanup incomplete: {error}");
        }
    }
}

fn controller_ready(address: SocketAddr, secret: &str) -> bool {
    let Ok(mut socket) = TcpStream::connect_timeout(&address, Duration::from_millis(200)) else {
        return false;
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let _ = socket.set_write_timeout(Some(Duration::from_millis(200)));
    if write!(socket, "GET /version HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {secret}\r\nConnection: close\r\n\r\n").is_err() { return false; }
    let mut response = [0; 128];
    socket
        .read(&mut response)
        .ok()
        .is_some_and(|n| response[..n].starts_with(b"HTTP/1.1 200"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectionOutcome {
    /// Authorized normal stop or status: retain the authorized unit briefly for restart.
    Idle,
    /// Unauthorized peer rejected before reading any command; keep serving normally.
    Rejected,
    /// Connection-level error (bad JSON, timeout, disconnect, reply failure); keep serving.
    ClientError,
    /// Active session ended or service should shut down.
    Shutdown,
}

fn connection(
    mut stream: UnixStream,
    caller: &AuthorizedCaller,
) -> Result<ConnectionOutcome, String> {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    if let Err(error) = verify_peer(&stream, caller) {
        let _ = reply(&mut stream, json!({"ok": false, "error": error}));
        return Ok(ConnectionOutcome::Rejected);
    }
    if let Err(error) = stream.set_read_timeout(Some(Duration::from_millis(500))) {
        eprintln!("control connection read timeout setup failed: {error}");
        return Ok(ConnectionOutcome::ClientError);
    }
    if let Err(error) = stream.set_write_timeout(Some(Duration::from_secs(3))) {
        eprintln!("control connection write timeout setup failed: {error}");
        return Ok(ConnectionOutcome::ClientError);
    }
    let mut buffer = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let request = loop {
        if STOP.load(Ordering::Relaxed) || Instant::now() >= deadline {
            eprintln!("control connection first request timed out");
            let _ = reply(
                &mut stream,
                json!({"ok": false, "error": "first request timed out"}),
            );
            return Ok(ConnectionOutcome::ClientError);
        }
        match read_frame(&mut stream, &mut buffer) {
            Ok(Some(request)) => break request,
            Ok(None) => {}
            Err(error) => {
                eprintln!("control connection error: {error}");
                if error != "desktop disconnected" {
                    let _ = reply(&mut stream, json!({"ok": false, "error": error}));
                }
                return Ok(ConnectionOutcome::ClientError);
            }
        }
    };
    let mut session = Session::new();
    match request["cmd"].as_str() {
        Some("status") => {
            if let Err(error) = cleanup() {
                eprintln!("control status cleanup failed: {error}");
                let _ = reply(&mut stream, json!({"ok": false, "error": error}));
                return Ok(ConnectionOutcome::ClientError);
            }
            if let Err(error) = reply(&mut stream, session.status()) {
                eprintln!("control status reply failed: {error}");
                return Ok(ConnectionOutcome::ClientError);
            }
            return Ok(ConnectionOutcome::Idle);
        }
        Some("stop") => {
            session.stop()?;
            if let Err(error) = reply(&mut stream, json!({"ok":true,"stopped":true})) {
                eprintln!("control stop reply failed: {error}");
                return Ok(ConnectionOutcome::ClientError);
            }
            return Ok(ConnectionOutcome::Idle);
        }
        Some("start") => {}
        _ => {
            if let Err(error) = reply(
                &mut stream,
                json!({"ok":false,"error":"unknown command","stopped":true}),
            ) {
                eprintln!("control unknown command reply failed: {error}");
                return Ok(ConnectionOutcome::ClientError);
            }
            return Ok(ConnectionOutcome::Idle);
        }
    }
    if let Err(error) = session.start(&request) {
        let recovery = session.stop();
        let stopped = recovery.is_ok();
        let error = match recovery {
            Ok(()) => error,
            Err(recovery) => format!("{error}；清理尚未完成：{recovery}"),
        };
        let _ = reply(
            &mut stream,
            json!({"ok":false,"error":error,"stopped":stopped}),
        );
        if stopped {
            return Ok(ConnectionOutcome::Idle);
        }
    } else if let Err(error) = reply(&mut stream, session.status()) {
        eprintln!("control start reply failed: {error}");
        session.stop()?;
        return Ok(ConnectionOutcome::ClientError);
    }
    // session.start() has just completed its prechecks; defer the first
    // periodic verification by one full interval.
    let mut last_verify = Instant::now();
    loop {
        if STOP.load(Ordering::Relaxed) {
            eprintln!("TUN session stopping on service shutdown");
            session.stop()?;
            return Ok(ConnectionOutcome::Shutdown);
        }
        if let Some(child) = session.child.as_mut() {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                eprintln!("TUN session stopping because mihomo exited: {status}");
                session.stop()?;
                let _ = reply(
                    &mut stream,
                    json!({"ok":false,"error":"mihomo exited","stopped":true}),
                );
                return Ok(ConnectionOutcome::Shutdown);
            }
            if verify_due(last_verify, Instant::now(), VERIFY_INTERVAL) {
                last_verify = Instant::now();
                if let Err(failure) = session.verify_active() {
                    let (stage, error) = failure.into_stage();
                    eprintln!("{stage}: {error}");
                    let recovery = session.stop();
                    let _ = reply(
                        &mut stream,
                        json!({"ok":false,"error":error,"stopped":recovery.is_ok()}),
                    );
                    recovery?;
                    return Ok(ConnectionOutcome::Shutdown);
                }
            }
        }
        match read_frame(&mut stream, &mut buffer) {
            Ok(Some(request)) => match request["cmd"].as_str() {
                Some("status") => reply(&mut stream, session.status())?,
                Some("stop") => match session.stop() {
                    Ok(()) => {
                        reply(&mut stream, json!({"ok":true,"stopped":true}))?;
                        return Ok(ConnectionOutcome::Idle);
                    }
                    Err(error) => reply(
                        &mut stream,
                        json!({"ok":false,"error":error,"stopped":false}),
                    )?,
                },
                _ => reply(&mut stream, json!({"ok":false,"error":"unknown command"}))?,
            },
            Ok(None) => {}
            Err(error) => {
                eprintln!("TUN session stopping on control connection error: {error}");
                session.stop()?;
                return Ok(ConnectionOutcome::Shutdown);
            }
        }
    }
}

fn serve() -> Result<(), String> {
    deny_same_uid_inspection()?;
    let caller = AuthorizedCaller::from_env_with(uid(), |key| std::env::var(key).ok())?;
    own_directory(Path::new(RUNTIME))?;
    protected_install()?;
    cleanup()?;
    unsafe {
        libc::signal(
            libc::SIGTERM,
            stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(libc::SIGINT, stop_signal as *const () as libc::sighandler_t);
        libc::umask(0o077);
    }
    // A fixed systemd singleton owns this socket; never unlink another live server.
    if Path::new(SOCKET).symlink_metadata().is_ok() {
        if UnixStream::connect(SOCKET).is_ok() {
            return Err("TUN service already running".into());
        }
        let meta = fs::symlink_metadata(SOCKET).map_err(|e| e.to_string())?;
        if meta.uid() != uid() || meta.file_type().is_symlink() {
            return Err("invalid service socket".into());
        }
        fs::remove_file(SOCKET).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(SOCKET).map_err(|e| e.to_string())?;
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut idle = Instant::now();
    let result = loop {
        if STOP.load(Ordering::Relaxed)
            || idle.elapsed() >= Duration::from_secs(30)
            || !caller_is_alive(&caller)
        {
            break Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => match connection(stream, &caller) {
                Ok(ConnectionOutcome::Idle) => idle = Instant::now(),
                Ok(ConnectionOutcome::Rejected | ConnectionOutcome::ClientError) => {}
                Ok(ConnectionOutcome::Shutdown) => break Ok(()),
                Err(error) => break Err(error),
            },
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
                    || matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset
                    ) =>
            {
                eprintln!("control listener transient accept error: {error}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(error) => break Err(error.to_string()),
        }
    };
    let _ = fs::remove_file(SOCKET);
    let recovered = cleanup();
    result.and(recovered)
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
