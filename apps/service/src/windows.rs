use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::EventLog::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::Threading::*;

use crate::windows_fs::{
    append_trusted_startup_log, apply_protected_dacl, delete_file_nofollow, ensure_dir_no_reparse,
    error, no_leaf_reparse, no_reparse, open_truncated_log_nofollow, parse_sddl_descriptor,
    read_limited_nofollow, same_path, text, write_service_file, Handle, Local,
};

const PIPE: &str = "\\\\.\\pipe\\crossbow-service";
const MIHOMO_BIN: &str = "mihomo.exe";
const INSTALL_DIR_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)";
const INSTALL_FILE_SDDL: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;BU)";
const SERVICE_ONLY_DIR_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";
const MAX_PIPE_INSTANCES: u32 = 8;
const PIPE_BUFFER_SIZE: u32 = 64 * 1024;
const MAX_UNAUTHORIZED_GRACE: usize = 2;
static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

struct Impersonation;
impl Impersonation {
    fn enter(pipe: HANDLE) -> Result<Self, String> {
        if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
            return Err(error());
        }
        Ok(Self)
    }
}
impl Drop for Impersonation {
    fn drop(&mut self) {
        // Continuing as SYSTEM after a failed revert is unsafe.
        if unsafe { RevertToSelf() } == 0 {
            std::process::abort();
        }
    }
}

struct GraceGuard<'a>(&'a AtomicUsize);
impl Drop for GraceGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn report(state: u32) {
    report_status(state, 0, 0);
}

fn report_failed_start(error_code: u32) {
    report_status(SERVICE_STOPPED, ERROR_SERVICE_SPECIFIC_ERROR, error_code);
}

fn report_status(state: u32, win32_exit_code: u32, service_exit_code: u32) {
    let handle = STATUS.load(Ordering::SeqCst);
    if handle.is_null() {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: win32_exit_code,
        dwServiceSpecificExitCode: service_exit_code,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            5000
        } else {
            0
        },
    };
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

fn log_startup_failure(code: u32, message: &str) {
    let line = format!("{code}: {message}\r\n");
    let result = crate::windows_fs::programdata_path().and_then(|base| {
        let sddl = format!("O:BA{SERVICE_ONLY_DIR_SDDL}");
        append_trusted_startup_log(&base, &sddl, &line)
    });
    if let Err(err) = result {
        log_service_error(
            1004,
            &format!("Refused to write startup log under ProgramData\\Crossbow: {err}"),
        );
    }
}

fn log_service_error(event_id: u32, message: &str) {
    let source = text("CrossbowService");
    let event_log = unsafe { RegisterEventSourceW(std::ptr::null(), source.as_ptr()) };
    if event_log.is_null() {
        return;
    }

    let message = text(message);
    let strings = [message.as_ptr()];
    unsafe {
        ReportEventW(
            event_log,
            EVENTLOG_ERROR_TYPE,
            0,
            event_id,
            std::ptr::null_mut(),
            strings.len() as u16,
            0,
            strings.as_ptr(),
            std::ptr::null(),
        );
        DeregisterEventSource(event_log);
    }
}

unsafe extern "system" fn handler(control: u32) {
    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        STOP.store(true, Ordering::SeqCst);
        report(SERVICE_STOP_PENDING);
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let handle = RegisterServiceCtrlHandlerW(text("CrossbowService").as_ptr(), Some(handler));
    if handle.is_null() {
        log_service_error(
            1001,
            &format!("RegisterServiceCtrlHandlerW failed: {}", error()),
        );
        return;
    }
    STATUS.store(handle, Ordering::SeqCst);
    report(SERVICE_START_PENDING);
    let broker = match Broker::new() {
        Ok(broker) => broker,
        Err(err) => {
            log_service_error(
                1002,
                &format!(
                    "Broker initialization failed at stage {}: {}",
                    err.code, err.message
                ),
            );
            log_startup_failure(err.code, &err.message);
            report_failed_start(err.code);
            return;
        }
    };
    let expected_gui = broker.dir.join("crossbow-desktop.exe");
    let broker = Arc::new(Mutex::new(broker));
    // The SCM entry point must stay alive until STOP; no detached server thread.
    let result = serve(broker.clone(), expected_gui);
    if let Ok(mut guard) = broker.lock() {
        guard.stop();
    };
    match result {
        Ok(()) => report(SERVICE_STOPPED),
        Err(err) => {
            log_service_error(
                1003,
                &format!("Broker listener initialization failed: {err}"),
            );
            report_failed_start(2);
        }
    }
}

/// 服务目录可能位于用户自选盘符（非管理员可写）：启动即收紧安装目录与
/// 安全关键二进制的 DACL——非管理员只读可执行，封死换文件/DLL 劫持提权。
fn restrict_write_acl(path: &Path, is_dir: bool) -> Result<(), String> {
    let sddl = if is_dir {
        INSTALL_DIR_SDDL
    } else {
        INSTALL_FILE_SDDL
    };
    apply_protected_dacl(path, sddl, is_dir)
}

fn restrict_service_only_acl(path: &Path) -> Result<(), String> {
    apply_protected_dacl(path, SERVICE_ONLY_DIR_SDDL, true)
}

fn process_path(pid: u32) -> Result<(Handle, PathBuf), String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err(error());
    }
    let handle = Handle(handle);
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    if unsafe { QueryFullProcessImageNameW(handle.0, 0, buffer.as_mut_ptr(), &mut len) } == 0 {
        return Err(error());
    }
    let path = PathBuf::from(OsString::from_wide(&buffer[..len as usize]));
    Ok((handle, path.canonicalize().map_err(|e| e.to_string())?))
}

fn sid() -> Result<String, String> {
    let mut token = std::ptr::null_mut();
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
        return Err(error());
    }
    let token = Handle(token);
    let mut size = 0;
    unsafe {
        GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut size);
    }
    // Aligned storage is required for TOKEN_USER, not Vec<u8>.
    let mut storage = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            storage.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(error());
    }
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    let mut value = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut value) } == 0 {
        return Err(error());
    }
    let _allocation = Local(value.cast());
    let mut len = 0;
    unsafe {
        while *value.add(len) != 0 {
            len += 1;
        }
    }
    Ok(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(value, len)
    }))
}

fn remove_leftover_runtime_configs(runtime: &Path) {
    let Ok(entries) = std::fs::read_dir(runtime) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if no_leaf_reparse(&path).is_err() {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_dir() {
            continue;
        }
        let leftover = path.join("runtime.yaml");
        let _ = delete_file_nofollow(&leftover);
    }
}

struct Managed {
    core: crate::windows_process::ManagedProcess,
    owner: String,
    runtime_config: PathBuf,
    _proxy: crate::controller_proxy::ControllerProxy,
}

impl Managed {
    fn cleanup_files(&self) {
        let _ = delete_file_nofollow(&self.runtime_config);
    }
}

enum CoreState {
    Idle,
    Starting { owner: String },
    Running(Managed),
    Stopping { owner: String },
}

impl CoreState {
    fn begin_start(&mut self, owner: &str) -> Result<(), &'static str> {
        match self {
            Self::Running(c) if c.owner != owner => return Err("core belongs to another user"),
            Self::Starting { owner: current } | Self::Stopping { owner: current }
                if current != owner =>
            {
                return Err("core belongs to another user");
            }
            Self::Running(_) => return Err("core already running"),
            Self::Starting { .. } => return Err("core start already in progress"),
            Self::Stopping { .. } => return Err("core is stopping"),
            Self::Idle => {}
        }
        *self = Self::Starting {
            owner: owner.to_owned(),
        };
        Ok(())
    }
}

struct Broker {
    dir: PathBuf,
    runtime: PathBuf,
    state: CoreState,
}

struct StartGuard<'a> {
    broker: &'a Mutex<Broker>,
    armed: bool,
}

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(mut guard) = self.broker.lock() {
                if matches!(guard.state, CoreState::Starting { .. }) {
                    guard.state = CoreState::Idle;
                }
            }
        }
    }
}

struct BrokerInitError {
    code: u32,
    message: String,
}

impl BrokerInitError {
    fn new(code: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl Broker {
    fn new() -> Result<Self, BrokerInitError> {
        let dir = std::env::current_exe()
            .map_err(|e| BrokerInitError::new(10, format!("resolve service executable: {e}")))?
            .parent()
            .ok_or_else(|| BrokerInitError::new(10, "service executable has no parent directory"))?
            .to_path_buf();
        no_reparse(&dir).map_err(|e| BrokerInitError::new(10, e))?;
        let dir = dir.canonicalize().map_err(|e| {
            BrokerInitError::new(10, format!("canonicalize install directory: {e}"))
        })?;
        // 位置无关前提（#191/#745）：安装目录及关键程序/DLL 均收紧为非管理员只读（失败中止）
        restrict_write_acl(&dir, true)
            .map_err(|e| BrokerInitError::new(20, format!("secure install directory: {e}")))?;
        for (code, name) in [
            (21, "crossbow-service.exe"),
            (22, MIHOMO_BIN),
            (23, "wintun.dll"),
            (24, "crossbow-desktop.exe"),
        ] {
            restrict_write_acl(&dir.join(name), false)
                .map_err(|e| BrokerInitError::new(code, format!("secure {name}: {e}")))?;
        }
        let runtime = dir.join("service-runtime");
        ensure_dir_no_reparse(&dir, &runtime).map_err(|e| {
            BrokerInitError::new(30, format!("create service runtime directory: {e}"))
        })?;
        restrict_service_only_acl(&runtime).map_err(|e| {
            BrokerInitError::new(31, format!("secure service runtime directory: {e}"))
        })?;
        // A previous crash can leave runtime.yaml with node credentials.
        // The core needs that file in plaintext while it runs, so leftovers
        // are removed instead of kept on disk.
        remove_leftover_runtime_configs(&runtime);
        Ok(Self {
            dir,
            runtime,
            state: CoreState::Idle,
        })
    }

    fn reap(&mut self) {
        let exited =
            matches!(&self.state, CoreState::Running(managed) if managed.core.has_exited());
        if exited {
            if let CoreState::Running(managed) = std::mem::replace(&mut self.state, CoreState::Idle)
            {
                managed.cleanup_files();
            }
        }
    }

    fn stop(&mut self) {
        if matches!(self.state, CoreState::Running(_)) {
            if let CoreState::Running(mut managed) =
                std::mem::replace(&mut self.state, CoreState::Idle)
            {
                managed.core.terminate_and_wait();
                managed.cleanup_files();
            }
        }
    }
}

fn handle_authorized(
    broker: &Mutex<Broker>,
    pipe: HANDLE,
    request: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let impersonation = Impersonation::enter(pipe)?;
    let owner = sid()?;
    match request.get("cmd").and_then(|c| c.as_str()) {
        Some("status") => {
            drop(impersonation);
            let mut guard = broker.lock().map_err(|_| "service state poisoned")?;
            guard.reap();
            match &guard.state {
                CoreState::Running(c) if c.owner != owner => {
                    Err("core belongs to another user".into())
                }
                CoreState::Starting { owner: o } | CoreState::Stopping { owner: o }
                    if o != &owner =>
                {
                    Err("core belongs to another user".into())
                }
                CoreState::Running(c) => Ok(serde_json::json!({
                    "ok": true,
                    "running": true,
                    "starting": false,
                    "pid": c.core.pid(),
                })),
                CoreState::Starting { .. } => Ok(serde_json::json!({
                    "ok": true,
                    "running": false,
                    "starting": true,
                    "pid": null,
                })),
                CoreState::Stopping { .. } => Ok(serde_json::json!({
                    "ok": true,
                    "running": false,
                    "starting": false,
                    "stopping": true,
                    "pid": null,
                })),
                CoreState::Idle => Ok(serde_json::json!({
                    "ok": true,
                    "running": false,
                    "starting": false,
                    "pid": null,
                })),
            }
        }
        Some("stop") => {
            drop(impersonation);
            let managed = {
                let mut guard = broker.lock().map_err(|_| "service state poisoned")?;
                guard.reap();
                match &guard.state {
                    CoreState::Running(c) if c.owner != owner => {
                        return Err("core belongs to another user".into());
                    }
                    CoreState::Starting { owner: o } | CoreState::Stopping { owner: o }
                        if o != &owner =>
                    {
                        return Err("core belongs to another user".into());
                    }
                    CoreState::Starting { .. } => {
                        return Err("core is starting".into());
                    }
                    CoreState::Stopping { .. } => {
                        return Err("core is stopping".into());
                    }
                    CoreState::Idle => {
                        return Err("no core".into());
                    }
                    CoreState::Running(_) => {
                        let stopping = CoreState::Stopping { owner };
                        match std::mem::replace(&mut guard.state, stopping) {
                            CoreState::Running(m) => m,
                            _ => return Err("no core".into()),
                        }
                    }
                }
            };
            // Keep the reservation until the process, runtime config and proxy
            // are gone; the next start may reuse all three resources.
            let mut managed = managed;
            managed.core.terminate_and_wait();
            managed.cleanup_files();
            drop(managed);
            broker.lock().map_err(|_| "service state poisoned")?.state = CoreState::Idle;
            Ok(serde_json::json!({"ok": true}))
        }
        Some("start") => {
            let (dir, runtime_root) = {
                let mut guard = broker.lock().map_err(|_| "service state poisoned")?;
                guard.reap();
                guard.state.begin_start(&owner)?;
                (guard.dir.clone(), guard.runtime.clone())
            };
            let mut start_guard = StartGuard {
                broker,
                armed: true,
            };

            let field = |key| {
                request
                    .get(key)
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .ok_or_else(|| format!("missing {key}"))
            };
            let binary = field("binary")?.canonicalize().map_err(|e| e.to_string())?;
            let allowed_raw = dir.join(MIHOMO_BIN);
            no_reparse(&allowed_raw)?;
            no_reparse(&dir.join("wintun.dll"))?;
            let allowed = allowed_raw.canonicalize().map_err(|e| e.to_string())?;
            if !same_path(&binary, &allowed) {
                return Err(format!("only the installed {MIHOMO_BIN} is allowed"));
            }

            let source = field("config")?;
            let base = source.parent().ok_or("invalid config path")?;
            let bytes = read_limited_nofollow(&source, crate::policy::MAX_CONFIG)?;
            let sanitized = crate::policy::parse_and_sanitize(&bytes)?;
            let mut paths = sanitized.provider_paths.clone();
            paths.extend(
                [
                    "GeoIP.dat",
                    "GeoSite.dat",
                    "geoip.metadb",
                    "geosite.db",
                    "country.mmdb",
                    "Country.mmdb",
                    "ASN.mmdb",
                ]
                .map(str::to_string),
            );
            paths.sort();
            paths.dedup();
            let mut assets = Vec::new();
            let mut total = 0usize;
            for path in paths {
                let input = base.join(&path);
                match std::fs::symlink_metadata(&input) {
                    Ok(_) => {
                        let bytes = read_limited_nofollow(&input, crate::policy::MAX_ASSET)?;
                        total += bytes.len();
                        if total > 128 * 1024 * 1024 {
                            return Err("provider assets too large".into());
                        }
                        assets.push((path, bytes));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            // The supplied path is opened and truncated via a non-reparse handle
            // while impersonating the caller, never as SYSTEM.
            let log_path = field("log")?;
            let log = open_truncated_log_nofollow(&log_path)?;
            drop(impersonation);

            let internal_port = crate::controller_proxy::reserve_internal_port(&[
                sanitized.mixed_port,
                sanitized.client_controller.port(),
            ])?;
            let internal_addr = internal_port.addr();
            let internal_secret = crate::controller_proxy::generate_secret()?;
            let client_controller = sanitized.client_controller;
            let client_secret = sanitized.client_secret.clone();
            let proxy = crate::controller_proxy::ControllerProxy::start(
                client_controller,
                client_secret,
                internal_addr,
                internal_secret.clone(),
            )?;
            let yaml = sanitized.into_yaml_with_controller(internal_addr, &internal_secret)?;

            // A second Windows account must not inherit another user's
            // provider/cache data or controller configuration.
            let runtime = runtime_root.join(&owner);
            ensure_dir_no_reparse(&runtime_root, &runtime)?;
            restrict_service_only_acl(&runtime)?;
            for (path, bytes) in assets {
                write_service_file(&runtime, &path, &bytes)?;
            }
            let config = write_service_file(&runtime, "runtime.yaml", yaml.as_bytes())?;
            drop(internal_port);
            let core = match crate::windows_process::spawn_restricted_core(
                &allowed, &runtime, &config, log.0,
            ) {
                Ok(core) => core,
                Err(e) => {
                    let _ = delete_file_nofollow(&config);
                    return Err(e);
                }
            };
            let pid = core.pid();
            let mut guard = broker.lock().map_err(|_| "service state poisoned")?;
            guard.state = CoreState::Running(Managed {
                core,
                owner,
                runtime_config: config,
                _proxy: proxy,
            });
            start_guard.armed = false;
            Ok(serde_json::json!({"ok": true, "pid": pid}))
        }
        _ => Err("unknown command".into()),
    }
}

fn serve(broker: Arc<Mutex<Broker>>, expected_gui: PathBuf) -> Result<(), String> {
    // Interactive local users only. Remote pipe clients are rejected separately.
    let descriptor = parse_sddl_descriptor(PIPE_SDDL)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };

    // Retain all instance handles for the broker's lifetime so no process can squat
    // between disconnects and concurrent unauthorized clients cannot DoS the pipe.
    let mut pipes = Vec::with_capacity(MAX_PIPE_INSTANCES as usize);
    for idx in 0..MAX_PIPE_INSTANCES {
        let open_mode = if idx == 0 {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            PIPE_ACCESS_DUPLEX
        };
        let pipe = unsafe {
            CreateNamedPipeW(
                text(PIPE).as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                MAX_PIPE_INSTANCES,
                PIPE_BUFFER_SIZE,
                PIPE_BUFFER_SIZE,
                0,
                &attributes,
            )
        };
        if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
            return Err(error());
        }
        pipes.push(Handle(pipe));
    }

    report(SERVICE_RUNNING);
    let unauthorized_grace = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for (idx, pipe) in pipes.into_iter().enumerate() {
            let broker = &broker;
            let expected_gui = &expected_gui;
            let unauthorized_grace = &unauthorized_grace;
            scope.spawn(move || {
                pipe_worker(idx, pipe, broker, expected_gui, unauthorized_grace);
            });
        }
    });
    Ok(())
}

fn pipe_worker(
    idx: usize,
    pipe: Handle,
    broker: &Mutex<Broker>,
    expected_gui: &Path,
    unauthorized_grace: &AtomicUsize,
) {
    let mut reap_ticks = 0u32;
    while !STOP.load(Ordering::SeqCst) {
        loop {
            if STOP.load(Ordering::SeqCst) {
                break;
            }
            let connected = unsafe { ConnectNamedPipe(pipe.0, std::ptr::null_mut()) } != 0;
            let code = unsafe { GetLastError() };
            if connected || code == ERROR_PIPE_CONNECTED {
                serve_one(pipe.0, broker, expected_gui, unauthorized_grace);
                break;
            }
            if code != ERROR_PIPE_LISTENING && code != ERROR_NO_DATA {
                return;
            }
            if idx == 0 {
                reap_ticks = reap_ticks.wrapping_add(1);
                if reap_ticks.is_multiple_of(25) {
                    if let Ok(mut guard) = broker.try_lock() {
                        guard.reap();
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        unsafe {
            DisconnectNamedPipe(pipe.0);
        }
    }
}

fn verify_client_gui(pipe: HANDLE, expected_gui: &Path) -> Result<Handle, String> {
    let mut pid = 0;
    if unsafe { GetNamedPipeClientProcessId(pipe, &mut pid) } == 0 {
        return Err(error());
    }
    let (process, path) = process_path(pid)?;
    let mut confirmed_pid = 0;
    if unsafe { GetNamedPipeClientProcessId(pipe, &mut confirmed_pid) } == 0 {
        return Err(error());
    }
    let mut exit_code = 0u32;
    if unsafe { GetExitCodeProcess(process.0, &mut exit_code) } == 0 {
        return Err(error());
    }
    if confirmed_pid != pid || exit_code != STILL_ACTIVE as u32 {
        return Err("client process changed during authentication".into());
    }
    no_reparse(expected_gui)?;
    let expected = expected_gui.canonicalize().map_err(|e| e.to_string())?;
    if !same_path(&path, &expected) {
        return Err("only the installed Crossbow GUI may use this service".into());
    }
    Ok(process)
}

fn write_pipe_reply(pipe: HANDLE, reply: &serde_json::Value) -> bool {
    let out = format!("{reply}\n");
    let mut written = 0;
    let ok = unsafe {
        WriteFile(
            pipe,
            out.as_ptr(),
            out.len() as u32,
            &mut written,
            std::ptr::null_mut(),
        )
    };
    ok != 0 && written as usize == out.len()
}

fn serve_one(
    pipe: HANDLE,
    broker: &Mutex<Broker>,
    expected_gui: &Path,
    unauthorized_grace: &AtomicUsize,
) {
    // Authenticate caller process image BEFORE reading from the pipe so unauthorized
    // clients cannot pin pipe slots with a slow 5s read timeout. Keep the handle alive
    // for the duration of this request to reduce PID-reuse TOCTOU.
    let _client_process = match verify_client_gui(pipe, expected_gui) {
        Ok(handle) => handle,
        Err(err) => {
            let reply = serde_json::json!({"ok": false, "error": err});
            if write_pipe_reply(pipe, &reply) {
                let prev = unauthorized_grace.fetch_add(1, Ordering::AcqRel);
                let _grace_guard = GraceGuard(unauthorized_grace);
                if prev < MAX_UNAUTHORIZED_GRACE {
                    let deadline = Instant::now() + Duration::from_millis(500);
                    while !STOP.load(Ordering::SeqCst) && Instant::now() < deadline {
                        let mut avail = 0u32;
                        if unsafe {
                            PeekNamedPipe(
                                pipe,
                                std::ptr::null_mut(),
                                0,
                                std::ptr::null_mut(),
                                &mut avail,
                                std::ptr::null_mut(),
                            )
                        } == 0
                        {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            return;
        }
    };

    let reply = (|| -> Result<serde_json::Value, String> {
        let line = read_line(pipe, 4096, Duration::from_secs(5))?;
        let request: serde_json::Value =
            serde_json::from_slice(&line).map_err(|_| "invalid request")?;
        handle_authorized(broker, pipe, &request)
    })()
    .unwrap_or_else(|error| serde_json::json!({"ok": false, "error": error}));

    if write_pipe_reply(pipe, &reply) {
        // Client ACK avoids discarding a buffered reply on DisconnectNamedPipe;
        // unlike FlushFileBuffers, a silent client cannot hang SCM shutdown.
        let _ = read_line(pipe, 8, Duration::from_secs(2));
    }
}

fn read_line(pipe: HANDLE, limit: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + timeout;
    let mut line = Vec::new();
    let mut buf = [0u8; 4096];
    let mut backoff_ms = 1u64;
    loop {
        if STOP.load(Ordering::SeqCst) || Instant::now() >= deadline {
            return Err("service pipe timeout".into());
        }
        let max_peek = buf.len().min(limit.saturating_sub(line.len()) + 1);
        let mut peeked = 0u32;
        let mut avail = 0u32;
        let ok = unsafe {
            PeekNamedPipe(
                pipe,
                buf.as_mut_ptr().cast(),
                max_peek as u32,
                &mut peeked,
                &mut avail,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            if unsafe { GetLastError() } == ERROR_NO_DATA {
                std::thread::sleep(Duration::from_millis(backoff_ms));
                backoff_ms = (backoff_ms * 2).min(5);
                continue;
            }
            return Err(error());
        }
        if peeked == 0 {
            std::thread::sleep(Duration::from_millis(backoff_ms));
            backoff_ms = (backoff_ms * 2).min(5);
            continue;
        }
        backoff_ms = 1;
        let slice = &buf[..peeked as usize];
        let nl = slice.iter().position(|&b| b == b'\n');
        let to_read = nl.map_or(slice.len(), |idx| idx + 1);
        let payload_len = nl.unwrap_or(slice.len());
        if line.len().saturating_add(payload_len) > limit {
            return Err("request too large".into());
        }
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                pipe,
                buf.as_mut_ptr(),
                to_read as u32,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(error());
        }
        let got = &buf[..read as usize];
        if let Some(idx) = got.iter().position(|&b| b == b'\n') {
            line.extend_from_slice(&got[..idx]);
            return Ok(line);
        }
        line.extend_from_slice(got);
        if line.len() > limit {
            return Err("request too large".into());
        }
    }
}

pub fn run() -> i32 {
    let mut name = text("CrossbowService");
    let mut table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    if unsafe { StartServiceCtrlDispatcherW(table.as_mut_ptr()) } == 0 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows_fs::{normal_path, parse_sddl_dacl};
    use std::sync::atomic::AtomicU64;
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

    struct AclScratch {
        raw_root: PathBuf,
        canon_root: PathBuf,
        canon_file: PathBuf,
        canon_runtime: PathBuf,
    }

    impl AclScratch {
        fn new() -> Self {
            let raw_root = std::env::temp_dir().join(format!(
                "crossbow-win-acl-{}-{}-{}",
                std::process::id(),
                NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let runtime = raw_root.join("service-runtime");
            std::fs::create_dir_all(&runtime).unwrap();
            let file = raw_root.join(MIHOMO_BIN);
            std::fs::write(&file, b"fixture").unwrap();
            let canon_root = raw_root.canonicalize().unwrap();
            let canon_file = file.canonicalize().unwrap();
            let canon_runtime = runtime.canonicalize().unwrap();
            Self {
                raw_root,
                canon_root,
                canon_file,
                canon_runtime,
            }
        }
    }

    impl Drop for AclScratch {
        fn drop(&mut self) {
            let writable_dir = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;WD)";
            let writable_file = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;WD)";
            let _ = apply_protected_dacl(&self.canon_runtime, writable_dir, true);
            let _ = apply_protected_dacl(&self.canon_file, writable_file, false);
            let _ = apply_protected_dacl(&self.canon_root, writable_dir, true);
            let _ = std::fs::remove_dir_all(&self.raw_root);
        }
    }

    #[test]
    fn sddl_strings_parse_valid_dacls() {
        for sddl in [
            INSTALL_DIR_SDDL,
            INSTALL_FILE_SDDL,
            SERVICE_ONLY_DIR_SDDL,
            PIPE_SDDL,
        ] {
            assert!(
                parse_sddl_dacl(sddl).is_ok(),
                "failed to parse SDDL: {sddl}"
            );
        }
        assert!(parse_sddl_dacl("D:P(A;OICI;RX;;;BU)").is_err());
    }

    #[test]
    fn restrict_acl_helpers_apply_to_real_directory_and_file() {
        let scratch = AclScratch::new();
        // Use the original temp path, which on hosted Windows runners
        // contains an 8.3 account name, for both directory and file opens.
        assert_eq!(restrict_write_acl(&scratch.raw_root, true), Ok(()));
        assert_eq!(
            restrict_write_acl(&scratch.raw_root.join(MIHOMO_BIN), false),
            Ok(())
        );
        assert_eq!(
            restrict_service_only_acl(&scratch.raw_root.join("service-runtime")),
            Ok(())
        );
    }

    #[test]
    fn normal_path_strips_verbatim_prefixes() {
        assert_eq!(
            normal_path(Path::new(r"\\?\C:\Program Files\Crossbow")),
            PathBuf::from(r"C:\Program Files\Crossbow")
        );
        assert_eq!(
            normal_path(Path::new(r"\\?\UNC\server\share\x")),
            PathBuf::from(r"\\server\share\x")
        );
        assert_eq!(
            normal_path(Path::new(r"C:\Program Files\Crossbow")),
            PathBuf::from(r"C:\Program Files\Crossbow")
        );
    }

    struct JunctionScratch {
        raw_root: PathBuf,
        canon_runtime: PathBuf,
        canon_outside: PathBuf,
        junction: PathBuf,
    }

    impl JunctionScratch {
        fn new() -> Self {
            let raw_root = std::env::temp_dir().join(format!(
                "crossbow-win-reparse-{}-{}-{}",
                std::process::id(),
                NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let runtime = raw_root.join("runtime");
            let outside = raw_root.join("outside");
            std::fs::create_dir_all(&runtime).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            let canon_runtime = runtime.canonicalize().unwrap();
            let canon_outside = outside.canonicalize().unwrap();
            let junction = normal_path(&canon_runtime).join("linked");
            let outside_normal = normal_path(&canon_outside);
            let output = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&junction)
                .arg(&outside_normal)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "mklink /J failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            Self {
                raw_root,
                canon_runtime,
                canon_outside,
                junction,
            }
        }
    }

    impl Drop for JunctionScratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.junction);
            let _ = std::fs::remove_dir_all(&self.raw_root);
        }
    }

    #[test]
    fn write_service_file_rejects_reparse_directory_and_nested_junction() {
        let scratch = JunctionScratch::new();
        assert!(no_reparse(&scratch.junction).is_err());
        assert!(write_service_file(&scratch.canon_runtime, "linked/payload.yaml", b"bad").is_err());
        assert!(!scratch.canon_outside.join("payload.yaml").exists());
        assert!(
            write_service_file(&scratch.canon_runtime, "linked/nested/payload.yaml", b"bad")
                .is_err()
        );
        assert!(!scratch.canon_outside.join("nested").exists());
        assert!(write_service_file(&scratch.canon_runtime, "../escape.yaml", b"bad").is_err());
        let ok = write_service_file(&scratch.canon_runtime, "safe/sub/payload.yaml", b"ok")
            .expect("safe nested write should succeed");
        assert_eq!(std::fs::read(ok).unwrap(), b"ok");
    }

    #[test]
    fn apply_protected_dacl_rejects_junction_and_file_mismatch() {
        let scratch = JunctionScratch::new();
        assert!(apply_protected_dacl(&scratch.junction, SERVICE_ONLY_DIR_SDDL, true).is_err());
        assert!(apply_protected_dacl(&scratch.canon_runtime, INSTALL_FILE_SDDL, false).is_err());
    }

    #[test]
    fn append_trusted_startup_log_rejects_junction_and_untrusted_dacl() {
        let scratch = JunctionScratch::new();
        let junction_base = scratch.raw_root.join("jbase");
        std::fs::create_dir_all(&junction_base).unwrap();
        let cross_junction = normal_path(&junction_base.canonicalize().unwrap()).join("Crossbow");
        let outside_normal = normal_path(&scratch.canon_outside);
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&cross_junction)
            .arg(&outside_normal)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(
            append_trusted_startup_log(&junction_base, SERVICE_ONLY_DIR_SDDL, "bad\r\n").is_err()
        );
        assert!(!scratch.canon_outside.join("service-startup.log").exists());
        let _ = std::fs::remove_dir(&cross_junction);

        let open_base = scratch.raw_root.join("obase");
        let open_dir = open_base.join("Crossbow");
        std::fs::create_dir_all(&open_dir).unwrap();
        let writable_dir = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;WD)";
        apply_protected_dacl(&open_dir, writable_dir, true).unwrap();
        assert!(append_trusted_startup_log(&open_base, SERVICE_ONLY_DIR_SDDL, "bad\r\n").is_err());
        assert!(!open_dir.join("service-startup.log").exists());
    }

    #[test]
    fn restricted_core_token_strips_dangerous_privileges_and_caps_integrity() {
        let token = crate::windows_process::create_restricted_core_token().unwrap();
        let rid = crate::windows_process::query_token_integrity_rid(token.0).unwrap();
        assert!(
            rid <= crate::windows_process::SECURITY_MANDATORY_HIGH_RID,
            "expected integrity <= High, got {rid:#x}"
        );
        let mut size = 0u32;
        unsafe {
            GetTokenInformation(token.0, TokenPrivileges, std::ptr::null_mut(), 0, &mut size);
        }
        let mut buf = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
        assert_ne!(
            unsafe {
                GetTokenInformation(
                    token.0,
                    TokenPrivileges,
                    buf.as_mut_ptr().cast(),
                    size,
                    &mut size,
                )
            },
            0
        );
        let privs = unsafe { &*buf.as_ptr().cast::<TOKEN_PRIVILEGES>() };
        let entries = unsafe {
            std::slice::from_raw_parts(privs.Privileges.as_ptr(), privs.PrivilegeCount as usize)
        };
        for name in [
            "SeDebugPrivilege",
            "SeTcbPrivilege",
            "SeBackupPrivilege",
            "SeRestorePrivilege",
            "SeTakeOwnershipPrivilege",
            "SeLoadDriverPrivilege",
            "SeImpersonatePrivilege",
        ] {
            let mut luid = LUID {
                LowPart: 0,
                HighPart: 0,
            };
            if unsafe { LookupPrivilegeValueW(std::ptr::null(), text(name).as_ptr(), &mut luid) }
                == 0
            {
                continue;
            }
            let found = entries.iter().any(|entry| {
                entry.Luid.LowPart == luid.LowPart
                    && entry.Luid.HighPart == luid.HighPart
                    && (entry.Attributes & SE_PRIVILEGE_REMOVED) == 0
            });
            assert!(!found, "restricted token still contains {name}");
        }
    }

    #[test]
    fn job_object_terminates_child_when_handle_closes() {
        let scratch = AclScratch::new();
        let exe = Path::new(r"C:\Windows\System32\cmd.exe");
        let mut proc = crate::windows_process::spawn_restricted_command(
            exe,
            &["/C", "ping -n 30 127.0.0.1 >nul"],
            &scratch.canon_root,
        )
        .unwrap();
        assert!(!proc.has_exited());
        assert!(
            proc.is_in_job_for_test(),
            "child did not join the expected job"
        );
        proc.close_job_for_test();
        assert!(
            proc.wait_for_exit_ms(5000),
            "child survived Job Object close"
        );
    }

    #[test]
    fn stopping_blocks_start_until_cleanup_releases_the_slot() {
        let owner = "S-1-5-21-1";
        let mut state = CoreState::Stopping {
            owner: owner.into(),
        };
        assert_eq!(state.begin_start(owner), Err("core is stopping"));
        assert_eq!(
            state.begin_start("S-1-5-21-2"),
            Err("core belongs to another user")
        );
        assert!(matches!(state, CoreState::Stopping { .. }));

        state = CoreState::Idle;
        assert_eq!(state.begin_start(owner), Ok(()));
        assert!(matches!(state, CoreState::Starting { owner: current } if current == owner));
    }

    #[test]
    fn start_guard_keeps_status_nonblocking_and_resets_to_idle_on_drop() {
        let scratch = AclScratch::new();
        let broker = Mutex::new(Broker {
            dir: scratch.canon_root.clone(),
            runtime: scratch.canon_root.clone(),
            state: CoreState::Starting {
                owner: "S-1-5-21-1".into(),
            },
        });
        {
            let guard = StartGuard {
                broker: &broker,
                armed: true,
            };
            let lock = broker.try_lock().unwrap();
            assert!(matches!(lock.state, CoreState::Starting { .. }));
            drop(lock);
            drop(guard);
        }
        let lock = broker.lock().unwrap();
        assert!(matches!(lock.state, CoreState::Idle));
    }
}
