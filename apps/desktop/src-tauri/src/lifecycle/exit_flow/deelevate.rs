// Windows 管理员降权重启（拆分自 lifecycle/exit_flow.rs）。

#[cfg(target_os = "windows")]
mod deelevate_fs {
    use std::ffi::{c_void, OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::UI::Shell::{
        SHGetFolderPathW, CSIDL_COMMON_APPDATA, SHGFP_TYPE_CURRENT,
    };

    const SERVICE_ONLY_DIR_SDDL: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

    pub(super) struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    pub(super) fn programdata_path() -> Result<PathBuf, String> {
        let mut buffer = [0; MAX_PATH as usize];
        let result = unsafe {
            SHGetFolderPathW(
                std::ptr::null_mut(),
                CSIDL_COMMON_APPDATA as i32,
                std::ptr::null_mut(),
                SHGFP_TYPE_CURRENT as u32,
                buffer.as_mut_ptr(),
            )
        };
        if result < 0 {
            return Err(format!("SHGetFolderPathW(ProgramData): {result:#x}"));
        }
        let len = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        if len == 0 {
            return Err("ProgramData path is empty".into());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..len])))
    }

    fn normal_path(path: &Path) -> PathBuf {
        let s = path.as_os_str().to_string_lossy();
        let normal = s
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| s.strip_prefix(r"\\?\").map(str::to_string))
            .unwrap_or_else(|| s.to_string());
        PathBuf::from(normal)
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }

    fn long_path_spelling(path: &Path) -> Result<PathBuf, String> {
        // Match the handle's long spelling without resolving reparse targets.
        let input = wide(normal_path(path).as_os_str());
        let needed = unsafe { GetLongPathNameW(input.as_ptr(), std::ptr::null_mut(), 0) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut buffer = vec![0; needed as usize];
        let len = unsafe { GetLongPathNameW(input.as_ptr(), buffer.as_mut_ptr(), needed) };
        if len == 0 || len >= needed {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..len as usize])))
    }

    fn open_nofollow(
        path: &Path,
        access: u32,
        share: u32,
        disposition: u32,
        flags: u32,
    ) -> Result<Handle, std::io::Error> {
        let target = wide(normal_path(path).as_os_str());
        let h = unsafe {
            CreateFileW(
                target.as_ptr(),
                access,
                share,
                std::ptr::null(),
                disposition,
                flags | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Handle(h))
    }

    fn handle_info(handle: HANDLE, expect_dir: bool) -> Result<BY_HANDLE_FILE_INFORMATION, String> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("reparse point rejected".into());
        }
        let is_dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if is_dir != expect_dir {
            return Err("unexpected file type".into());
        }
        Ok(info)
    }

    fn handle_final_path(handle: HANDLE) -> Result<PathBuf, String> {
        let needed = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let len =
            unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
        if len == 0 || len as usize >= buf.len() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(normal_path(&PathBuf::from(OsString::from_wide(
            &buf[..len as usize],
        ))))
    }

    fn mark_delete(handle: HANDLE) -> Result<(), String> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        if unsafe {
            SetFileInformationByHandle(
                handle,
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(())
    }

    fn no_reparse_ancestors(path: &Path) -> Result<(), String> {
        for part in normal_path(path).ancestors() {
            if std::fs::symlink_metadata(part)
                .map_err(|e| e.to_string())?
                .file_attributes()
                & FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err("reparse point rejected".into());
            }
        }
        Ok(())
    }

    fn well_known_sid(sid_type: WELL_KNOWN_SID_TYPE) -> Result<Vec<u8>, String> {
        let mut size = SECURITY_MAX_SID_SIZE;
        let mut buf = vec![0u8; size as usize];
        if unsafe {
            CreateWellKnownSid(
                sid_type,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        buf.truncate(size as usize);
        Ok(buf)
    }

    fn is_trusted_sid(sid: PSID, sy_sid: &[u8], ba_sid: &[u8]) -> bool {
        !sid.is_null()
            && unsafe {
                EqualSid(sid, sy_sid.as_ptr().cast_mut().cast()) != 0
                    || EqualSid(sid, ba_sid.as_ptr().cast_mut().cast()) != 0
            }
    }

    fn verify_dir_acl(handle: HANDLE) -> Result<(), String> {
        handle_info(handle, true)?;
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let code = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if code != 0 {
            return Err(std::io::Error::from_raw_os_error(code as i32).to_string());
        }
        let _sd_guard = Local(sd);
        if dacl.is_null() {
            return Err("null DACL".into());
        }
        let sy_sid = well_known_sid(WinLocalSystemSid)?;
        let ba_sid = well_known_sid(WinBuiltinAdministratorsSid)?;
        if !is_trusted_sid(owner, &sy_sid, &ba_sid) {
            return Err("untrusted directory owner".into());
        }
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if control & SE_DACL_PROTECTED == 0 {
            return Err("directory DACL is not protected".into());
        }
        let mut acl_info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut acl_info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        for idx in 0..acl_info.AceCount {
            let mut ace_ptr: *mut c_void = std::ptr::null_mut();
            if unsafe { GetAce(dacl, idx, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let header = unsafe { &*ace_ptr.cast::<ACE_HEADER>() };
            if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
                return Err("unexpected ACE type on service-only directory".into());
            }
            let ace = unsafe { &*ace_ptr.cast::<ACCESS_ALLOWED_ACE>() };
            let ace_sid = (&ace.SidStart as *const u32).cast_mut().cast::<c_void>();
            if !is_trusted_sid(ace_sid, &sy_sid, &ba_sid) {
                return Err("service-only directory grants access to an untrusted SID".into());
            }
        }
        Ok(())
    }

    pub(super) fn ensure_trusted_deelevate_dir(base: &Path) -> Result<(Handle, PathBuf), String> {
        no_reparse_ancestors(base)?;
        let expected = long_path_spelling(base)?.join("Crossbow");
        let dir = normal_path(&base.join("Crossbow"));
        let mut descriptor: *mut c_void = std::ptr::null_mut();
        let sddl = wide(OsStr::new(SERVICE_ONLY_DIR_SDDL));
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let sd = Local(descriptor);
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let dir_wide = wide(dir.as_os_str());
        if unsafe { CreateDirectoryW(dir_wide.as_ptr(), &sa) } == 0 {
            let last = unsafe { GetLastError() };
            if last != ERROR_ALREADY_EXISTS {
                return Err(std::io::Error::from_raw_os_error(last as i32).to_string());
            }
        }
        let handle = open_nofollow(
            &dir,
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
        .map_err(|e| e.to_string())?;
        verify_dir_acl(handle.0)?;
        let final_dir = handle_final_path(handle.0)?;
        if !same_path(&final_dir, &expected) {
            return Err("deelevate directory escaped expected path".into());
        }
        Ok((handle, final_dir))
    }

    fn filetime_to_system_time(ft: FILETIME) -> Option<SystemTime> {
        const WINDOWS_TICK_SECS: u64 = 10_000_000;
        const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
        let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        let secs = ticks / WINDOWS_TICK_SECS;
        let nanos = (ticks % WINDOWS_TICK_SECS) * 100;
        let unix_secs = secs.checked_sub(EPOCH_DIFF_SECS)?;
        UNIX_EPOCH.checked_add(Duration::new(unix_secs, nanos as u32))
    }

    pub(super) fn consume_fresh_marker_nofollow(
        dir: &Path,
        max_age: Duration,
    ) -> Result<bool, String> {
        let marker = dir.join("deelevate.marker");
        let handle = match open_nofollow(
            &marker,
            FILE_READ_ATTRIBUTES | DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            0,
        ) {
            Ok(h) => h,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        let info = handle_info(handle.0, false)?;
        let fresh = filetime_to_system_time(info.ftLastWriteTime)
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|elapsed| elapsed < max_age);
        if fresh {
            mark_delete(handle.0)?;
        }
        Ok(fresh)
    }

    pub(super) fn delete_marker_nofollow(path: &Path) {
        if let Ok(handle) = open_nofollow(
            path,
            DELETE | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            0,
        ) {
            if handle_info(handle.0, false).is_ok() {
                let _ = mark_delete(handle.0);
            }
        }
    }

    pub(super) fn write_marker_atomic_nofollow(dir: &Path) -> Result<PathBuf, String> {
        let marker = dir.join("deelevate.marker");
        match open_nofollow(
            &marker,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            0,
        ) {
            Ok(existing) => {
                handle_info(existing.0, false)?;
            }
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {}
            Err(e) => return Err(e.to_string()),
        }
        let tmp_path = dir.join(format!(".deelevate-tmp-{}.tmp", std::process::id()));
        let tmp_handle = open_nofollow(
            &tmp_path,
            GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES,
            0,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
        )
        .map_err(|e| e.to_string())?;
        if let Err(err) = (|| -> Result<(), String> {
            handle_info(tmp_handle.0, false)?;
            let mut written = 0u32;
            let data = b"1";
            if unsafe {
                WriteFile(
                    tmp_handle.0,
                    data.as_ptr(),
                    data.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            } == 0
                || written as usize != data.len()
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            Ok(())
        })() {
            let _ = mark_delete(tmp_handle.0);
            return Err(err);
        }
        drop(tmp_handle);
        let tmp_wide = wide(tmp_path.as_os_str());
        let marker_wide = wide(marker.as_os_str());
        if unsafe {
            MoveFileExW(
                tmp_wide.as_ptr(),
                marker_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING,
            )
        } == 0
        {
            let err = std::io::Error::last_os_error().to_string();
            delete_marker_nofollow(&tmp_path);
            return Err(err);
        }
        Ok(marker)
    }
}

/// Windows：更新安装器以提权 token 重启应用；若 UAC 中选择了另一个
/// 管理员账号，提权实例会读那个账号的 AppData，订阅等数据看似全丢（#252）。
/// GUI 不需要管理员（TUN 由 LocalSystem 服务承载），发现被提权就用
/// explorer.exe 派生交互用户会话的降权实例并退出。
#[cfg(target_os = "windows")]
pub(crate) fn deelevate_if_needed() {
    const SKIP_ENV: &str = "CROSSBOW_DEELEVATED";
    if std::env::var_os(SKIP_ENV).is_some() || !is_elevated() {
        return;
    }
    // explorer.exe 转交启动请求给常驻 shell 时环境变量不会传给目标进程
    // （UAC 关闭的机器上目标仍带完整管理员令牌），单靠 env 防循环会无限
    // 重启（#325）。改用受 SY/BA ACL 保护的 ProgramData 标记 + 时间窗兜底（#984）。
    let (_dir_handle, dir) = match deelevate_fs::programdata_path()
        .and_then(|base| deelevate_fs::ensure_trusted_deelevate_dir(&base))
    {
        Ok(trusted) => trusted,
        Err(err) => {
            eprintln!("deelevate skipped: untrusted ProgramData directory: {err}");
            return;
        }
    };
    let fresh = match deelevate_fs::consume_fresh_marker_nofollow(
        &dir,
        std::time::Duration::from_secs(120),
    ) {
        Ok(fresh) => fresh,
        Err(err) => {
            eprintln!("deelevate skipped: marker check failed: {err}");
            return;
        }
    };
    if fresh {
        // 刚降权过仍被提权（UAC 关闭环境）：不再循环，直接运行。
        eprintln!("elevated again within deelevate window; continuing as-is");
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok(marker) = deelevate_fs::write_marker_atomic_nofollow(&dir) else {
        return; // 标记写不进去就无法防循环，宁可直接提权运行
    };
    let spawned = std::process::Command::new("explorer.exe")
        .arg(&exe)
        .env(SKIP_ENV, "1")
        .spawn()
        .is_ok();
    if spawned {
        eprintln!(
            "elevated process detected; relaunched de-elevated via explorer to keep the interactive user's data dir"
        );
        // 不做清理直接退出：pidfile 里是已死 pid，降权实例的保险检查能放行；
        // 本实例尚未打开 store/内核，无孤儿资源。
        std::process::exit(0);
    }
    // explorer 派生失败（shell 未运行等）→ 回滚标记，继续提权运行，可用性优先。
    deelevate_fs::delete_marker_nofollow(&marker);
    eprintln!("deelevate relaunch failed; continuing elevated");
}

#[cfg(target_os = "windows")]
pub(crate) fn is_elevated() -> bool {
    // windows-sys 0.59 未导出 OpenProcessToken；IsUserAnAdmin（shell32）判定
    // 当前令牌是否处于管理员组——UAC 拆分令牌（未提权）会正确返回 false。
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}
