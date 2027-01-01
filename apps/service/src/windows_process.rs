//! Restricted-token + High-integrity + Job Object launcher for `mihomo.exe` (#984).

use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;

use crate::windows_fs::{error, security_path, text, Handle};

// Standard Win32 mandatory integrity & group constants (Win32::System::SystemServices).
pub(crate) const SECURITY_MANDATORY_HIGH_RID: u32 = 0x3000;
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;

struct AllocatedSid(PSID);
impl Drop for AllocatedSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                FreeSid(self.0);
            }
        }
    }
}

struct ProcAttrList {
    buf: Vec<usize>,
    initialized: bool,
}
impl Drop for ProcAttrList {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                DeleteProcThreadAttributeList(self.buf.as_mut_ptr().cast());
            }
        }
    }
}

impl ProcAttrList {
    fn with_handle_list(handles: &[HANDLE]) -> Result<Self, String> {
        let mut size = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        }
        if size == 0 {
            return Err(format!(
                "InitializeProcThreadAttributeList(size): {}",
                error()
            ));
        }
        let words = size.div_ceil(std::mem::size_of::<usize>());
        let mut list = Self {
            buf: vec![0usize; words],
            initialized: false,
        };
        if unsafe {
            InitializeProcThreadAttributeList(list.buf.as_mut_ptr().cast(), 1, 0, &mut size)
        } == 0
        {
            return Err(format!("InitializeProcThreadAttributeList: {}", error()));
        }
        list.initialized = true;
        if unsafe {
            UpdateProcThreadAttribute(
                list.buf.as_mut_ptr().cast(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        } == 0
        {
            return Err(format!("UpdateProcThreadAttribute: {}", error()));
        }
        Ok(list)
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buf.as_mut_ptr().cast()
    }
}

pub(crate) fn query_token_integrity_rid(token: HANDLE) -> Result<u32, String> {
    let mut size = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &mut size,
        );
    }
    if size == 0 {
        return Err(format!(
            "GetTokenInformation(TokenIntegrityLevel size): {}",
            error()
        ));
    }
    let mut buf = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(format!(
            "GetTokenInformation(TokenIntegrityLevel): {}",
            error()
        ));
    }
    let label = unsafe { &*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>() };
    let count_ptr = unsafe { GetSidSubAuthorityCount(label.Label.Sid) };
    if count_ptr.is_null() {
        return Err(format!("GetSidSubAuthorityCount: {}", error()));
    }
    let count = unsafe { *count_ptr };
    if count == 0 {
        return Err("integrity SID has zero sub-authorities".into());
    }
    let rid_ptr = unsafe { GetSidSubAuthority(label.Label.Sid, (count - 1) as u32) };
    if rid_ptr.is_null() {
        return Err(format!("GetSidSubAuthority: {}", error()));
    }
    Ok(unsafe { *rid_ptr })
}

/// Create a restricted primary token derived from the current service token:
/// - `DISABLE_MAX_PRIVILEGE` strips all dangerous privileges except `SeChangeNotifyPrivilege`
///   while preserving `SY`/`BA` SIDs required by Wintun and IP Helper APIs.
/// - Caps mandatory integrity level to `High` (down from `System` `0x4000`).
pub(crate) fn create_restricted_core_token() -> Result<Handle, String> {
    let mut proc_token: HANDLE = std::ptr::null_mut();
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
            &mut proc_token,
        )
    } == 0
    {
        return Err(format!("OpenProcessToken: {}", error()));
    }
    let proc_token = Handle(proc_token);

    let mut restricted: HANDLE = std::ptr::null_mut();
    if unsafe {
        CreateRestrictedToken(
            proc_token.0,
            DISABLE_MAX_PRIVILEGE,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted,
        )
    } == 0
    {
        return Err(format!("CreateRestrictedToken: {}", error()));
    }
    let restricted = Handle(restricted);

    let current_rid = query_token_integrity_rid(restricted.0)?;
    if current_rid > SECURITY_MANDATORY_HIGH_RID {
        let mut high_sid: PSID = std::ptr::null_mut();
        if unsafe {
            AllocateAndInitializeSid(
                &SECURITY_MANDATORY_LABEL_AUTHORITY,
                1,
                SECURITY_MANDATORY_HIGH_RID,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &mut high_sid,
            )
        } == 0
        {
            return Err(format!("AllocateAndInitializeSid: {}", error()));
        }
        let _high_sid_guard = AllocatedSid(high_sid);
        let tml = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: high_sid,
                Attributes: SE_GROUP_INTEGRITY,
            },
        };
        let info_len =
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32 + unsafe { GetLengthSid(high_sid) };
        if unsafe {
            SetTokenInformation(
                restricted.0,
                TokenIntegrityLevel,
                (&tml as *const TOKEN_MANDATORY_LABEL).cast(),
                info_len,
            )
        } == 0
        {
            return Err(format!(
                "SetTokenInformation(TokenIntegrityLevel): {}",
                error()
            ));
        }
    }
    Ok(restricted)
}

pub(crate) fn quote_windows_arg(arg: &OsStr) -> OsString {
    let units: Vec<u16> = arg.encode_wide().collect();
    let needs_quotes = units.is_empty()
        || units
            .iter()
            .any(|&u| u == b' ' as u16 || u == b'\t' as u16 || u == b'"' as u16);
    if !needs_quotes {
        return arg.to_os_string();
    }
    let mut out = vec![b'"' as u16];
    let mut backslashes = 0usize;
    for u in units {
        if u == b'\\' as u16 {
            backslashes += 1;
        } else if u == b'"' as u16 {
            out.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2 + 1));
            out.push(b'"' as u16);
            backslashes = 0;
        } else {
            out.extend(std::iter::repeat_n(b'\\' as u16, backslashes));
            out.push(u);
            backslashes = 0;
        }
    }
    out.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2));
    out.push(b'"' as u16);
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(&out)
}

pub(crate) fn build_sanitized_env_block() -> Vec<u16> {
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| {
            let key = k.to_string_lossy();
            !key.eq_ignore_ascii_case("SAFE_PATHS")
                && !key.eq_ignore_ascii_case("SKIP_SAFE_PATH_CHECK")
        })
        .collect();
    vars.sort_by(|(a, _), (b, _)| {
        let fold = |c: u16| {
            if (b'a' as u16..=b'z' as u16).contains(&c) {
                c - 32
            } else {
                c
            }
        };
        let au: Vec<u16> = a.encode_wide().map(fold).collect();
        let bu: Vec<u16> = b.encode_wide().map(fold).collect();
        au.cmp(&bu)
    });
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend(k.encode_wide());
        block.push(b'=' as u16);
        block.extend(v.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn duplicate_inheritable(handle: HANDLE) -> Result<Handle, String> {
    let mut dup: HANDLE = std::ptr::null_mut();
    let current = unsafe { GetCurrentProcess() };
    if unsafe {
        DuplicateHandle(
            current,
            handle,
            current,
            &mut dup,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(format!("DuplicateHandle: {}", error()));
    }
    Ok(Handle(dup))
}

fn open_nul_handle(access: u32) -> Result<Handle, String> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let h = unsafe {
        CreateFileW(
            text("NUL").as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(format!("CreateFileW(NUL): {}", error()));
    }
    Ok(Handle(h))
}

fn create_kill_on_close_job() -> Result<Handle, String> {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(format!("CreateJobObjectW: {}", error()));
    }
    let job = Handle(job);
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(format!("SetInformationJobObject: {}", error()));
    }
    Ok(job)
}

pub(crate) struct ManagedProcess {
    job: Handle,
    process: Handle,
    pid: u32,
}

impl ManagedProcess {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn has_exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.process.0, 0) == WAIT_OBJECT_0 }
    }

    pub(crate) fn terminate_and_wait(&mut self) {
        unsafe {
            TerminateJobObject(self.job.0, 1);
            WaitForSingleObject(self.process.0, 5000);
        }
    }

    #[cfg(test)]
    pub(crate) fn close_job_for_test(&mut self) {
        let dummy = Handle(std::ptr::null_mut());
        let old = std::mem::replace(&mut self.job, dummy);
        drop(old);
    }

    #[cfg(test)]
    pub(crate) fn wait_for_exit_ms(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.process.0, timeout_ms) == WAIT_OBJECT_0 }
    }
}

fn spawn_with_restricted_token(
    binary: &Path,
    args: &[OsString],
    cwd: &Path,
    stdout_stderr: Option<HANDLE>,
) -> Result<ManagedProcess, String> {
    let token = create_restricted_core_token()?;
    let app_wide = security_path(binary);
    let cwd_wide = security_path(cwd);
    let mut cmdline_units: Vec<u16> = quote_windows_arg(binary.as_os_str())
        .encode_wide()
        .collect();
    for arg in args {
        cmdline_units.push(b' ' as u16);
        cmdline_units.extend(quote_windows_arg(arg).encode_wide());
    }
    cmdline_units.push(0);

    let nul_stdin = open_nul_handle(GENERIC_READ)?;
    let dup_log = match stdout_stderr {
        Some(h) => Some(duplicate_inheritable(h)?),
        None => None,
    };
    let nul_out = if dup_log.is_none() {
        Some(open_nul_handle(GENERIC_WRITE)?)
    } else {
        None
    };
    let out_handle = dup_log
        .as_ref()
        .map(|h| h.0)
        .or_else(|| nul_out.as_ref().map(|h| h.0))
        .ok_or("missing child stdout handle")?;
    let mut inherit_handles = vec![nul_stdin.0];
    if out_handle != nul_stdin.0 {
        inherit_handles.push(out_handle);
    }
    let mut attr_list = ProcAttrList::with_handle_list(&inherit_handles)?;

    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = nul_stdin.0;
    si.StartupInfo.hStdOutput = out_handle;
    si.StartupInfo.hStdError = out_handle;
    si.lpAttributeList = attr_list.as_ptr();

    let env_block = build_sanitized_env_block();
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessAsUserW(
            token.0,
            app_wide.as_ptr(),
            cmdline_units.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            CREATE_NO_WINDOW
                | CREATE_SUSPENDED
                | CREATE_UNICODE_ENVIRONMENT
                | EXTENDED_STARTUPINFO_PRESENT,
            env_block.as_ptr().cast::<c_void>(),
            cwd_wide.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(format!("CreateProcessAsUserW: {}", error()));
    }
    let process = Handle(pi.hProcess);
    let thread = Handle(pi.hThread);
    let job = match create_kill_on_close_job() {
        Ok(job) => job,
        Err(err) => {
            unsafe {
                TerminateProcess(process.0, 1);
            }
            return Err(err);
        }
    };
    if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
        let err = format!("AssignProcessToJobObject: {}", error());
        unsafe {
            TerminateProcess(process.0, 1);
        }
        return Err(err);
    }
    if unsafe { ResumeThread(thread.0) } == u32::MAX {
        let err = format!("ResumeThread: {}", error());
        unsafe {
            TerminateProcess(process.0, 1);
        }
        return Err(err);
    }
    Ok(ManagedProcess {
        job,
        process,
        pid: pi.dwProcessId,
    })
}

pub(crate) fn spawn_restricted_core(
    binary: &Path,
    runtime: &Path,
    config: &Path,
    log_handle: HANDLE,
) -> Result<ManagedProcess, String> {
    let runtime_arg = crate::core_process::core_path(runtime)?;
    let config_arg = crate::core_process::core_path(config)?;
    let args = vec![
        OsString::from("-d"),
        runtime_arg.into_os_string(),
        OsString::from("-f"),
        config_arg.into_os_string(),
    ];
    spawn_with_restricted_token(binary, &args, runtime, Some(log_handle))
}

#[cfg(test)]
pub(crate) fn spawn_restricted_command(
    exe: &Path,
    args: &[&str],
    cwd: &Path,
) -> Result<ManagedProcess, String> {
    let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
    spawn_with_restricted_token(exe, &os_args, cwd, None)
}
