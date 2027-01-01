//! Handle-based Windows ACL hardening, non-reparse file I/O, atomic writes,
//! and trusted `%ProgramData%\Crossbow` validation for `crossbow-service` (#984).

use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::FromRawHandle;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::UI::Shell::{SHGetFolderPathW, CSIDL_COMMON_APPDATA, SHGFP_TYPE_CURRENT};

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

pub(crate) struct Handle(pub(crate) HANDLE);
// Owned kernel handles can safely move to worker threads.
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub(crate) struct Local(pub(crate) *mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

pub(crate) fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

pub(crate) fn text(s: &str) -> Vec<u16> {
    wide(OsStr::new(s))
}

pub(crate) fn error() -> String {
    std::io::Error::last_os_error().to_string()
}

pub(crate) fn programdata_path() -> Result<PathBuf, String> {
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

/// canonicalize() produces verbatim (\\?\) paths. Win32 security APIs and
/// ancestor walks reject the bare \\?\ namespace root, so normalize once.
pub(crate) fn normal_path(path: &Path) -> PathBuf {
    let path = path.as_os_str().to_string_lossy();
    let normal = path
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| path.strip_prefix(r"\\?\").map(str::to_string))
        .unwrap_or_else(|| path.to_string());
    PathBuf::from(normal)
}

pub(crate) fn security_path(path: &Path) -> Vec<u16> {
    wide(normal_path(path).as_os_str())
}

fn long_path_spelling(path: &Path) -> Result<PathBuf, String> {
    // Expand 8.3 components without resolving the path to a reparse target.
    // GetFinalPathNameByHandleW returns long names even for a short-name open.
    let input = security_path(path);
    let needed = unsafe { GetLongPathNameW(input.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return Err(format!("GetLongPathNameW: {}", error()));
    }
    let mut buffer = vec![0; needed as usize];
    let len = unsafe { GetLongPathNameW(input.as_ptr(), buffer.as_mut_ptr(), needed) };
    if len == 0 || len >= needed {
        return Err(format!("GetLongPathNameW: {}", error()));
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..len as usize])))
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn path_starts_with_ci(path: &Path, base: &Path) -> bool {
    let mut p = path.components();
    for b in base.components() {
        let Some(pc) = p.next() else {
            return false;
        };
        if !pc
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        {
            return false;
        }
    }
    true
}

pub(crate) fn parse_sddl_descriptor(sddl: &str) -> Result<Local, String> {
    let mut descriptor = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text(sddl).as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(format!("parse SDDL: {}", error()));
    }
    Ok(Local(descriptor))
}

pub(crate) fn parse_sddl_dacl(sddl: &str) -> Result<(Local, *mut ACL), String> {
    let descriptor = parse_sddl_descriptor(sddl)?;
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut present = 0;
    let mut defaulted = 0;
    if unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted) }
        == 0
        || present == 0
        || dacl.is_null()
    {
        return Err("security descriptor has no DACL".into());
    }
    Ok((descriptor, dacl))
}

pub(crate) fn no_reparse(path: &Path) -> Result<(), String> {
    let path = normal_path(path);
    for part in path.ancestors() {
        if std::fs::symlink_metadata(part)
            .map_err(|e| e.to_string())?
            .file_attributes()
            & FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err("reparse points are not allowed in service paths".into());
        }
    }
    Ok(())
}

pub(crate) fn no_leaf_reparse(path: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .file_attributes()
        & FILE_ATTRIBUTE_REPARSE_POINT
        != 0
    {
        return Err("reparse points are not allowed".into());
    }
    Ok(())
}

fn verify_handle_no_reparse_and_type(handle: HANDLE, expect_dir: bool) -> Result<(), String> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(format!("GetFileInformationByHandle: {}", error()));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("reparse points are not allowed in service paths".into());
    }
    let is_dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if is_dir != expect_dir {
        return Err(if expect_dir {
            "expected directory handle".into()
        } else {
            "expected regular file handle".into()
        });
    }
    Ok(())
}

fn handle_final_path(handle: HANDLE) -> Result<PathBuf, String> {
    let needed = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
    if needed == 0 {
        return Err(format!("GetFinalPathNameByHandleW: {}", error()));
    }
    let mut buf = vec![0u16; needed as usize + 1];
    let len = unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
    if len == 0 || len as usize >= buf.len() {
        return Err(format!("GetFinalPathNameByHandleW: {}", error()));
    }
    Ok(normal_path(&PathBuf::from(OsString::from_wide(
        &buf[..len as usize],
    ))))
}

fn open_nofollow(
    path: &Path,
    access: u32,
    share: u32,
    disposition: u32,
    flags: u32,
) -> Result<Handle, std::io::Error> {
    let target = security_path(path);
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

fn mark_delete_on_close(handle: HANDLE) -> Result<(), String> {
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
        return Err(format!("SetFileInformationByHandle(delete): {}", error()));
    }
    Ok(())
}

fn write_all_handle(handle: HANDLE, mut bytes: &[u8]) -> Result<(), String> {
    while !bytes.is_empty() {
        let chunk = bytes.len().min(u32::MAX as usize);
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                bytes.as_ptr(),
                chunk as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || written == 0 {
            return Err(format!("WriteFile: {}", error()));
        }
        bytes = &bytes[written as usize..];
    }
    Ok(())
}

/// Apply a protected DACL via an already-opened non-reparse handle so path swaps
/// between validation and `SetSecurityInfo` cannot redirect the ACL write.
pub(crate) fn apply_protected_dacl(
    path: &Path,
    sddl: &str,
    expect_dir: bool,
) -> Result<(), String> {
    no_reparse(path)?;
    // Keep the intended path as the comparison target. Canonicalizing it
    // here could bless a newly redirected ancestor before opening the handle.
    let expected = long_path_spelling(path)?;
    let flags = if expect_dir {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        0
    };
    let handle = open_nofollow(
        path,
        WRITE_DAC | READ_CONTROL | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        OPEN_EXISTING,
        flags,
    )
    .map_err(|e| e.to_string())?;
    verify_handle_no_reparse_and_type(handle.0, expect_dir)?;
    let final_path = handle_final_path(handle.0)?;
    if !same_path(&final_path, &expected) {
        return Err(format!(
            "path changed during ACL update: {}",
            path.display()
        ));
    }
    let (_descriptor, dacl) = parse_sddl_dacl(sddl)?;
    let code = unsafe {
        SetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl.cast_const(),
            std::ptr::null(),
        )
    };
    if code != 0 {
        return Err(format!(
            "SetSecurityInfo: {}",
            std::io::Error::from_raw_os_error(code as i32)
        ));
    }
    Ok(())
}

pub(crate) fn read_limited_nofollow(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let handle = open_nofollow(
        path,
        GENERIC_READ | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        OPEN_EXISTING,
        0,
    )
    .map_err(|e| e.to_string())?;
    verify_handle_no_reparse_and_type(handle.0, false)?;
    let raw = handle.0;
    std::mem::forget(handle);
    let file = unsafe { std::fs::File::from_raw_handle(raw) };
    crossbow_service::read_limited_file(file, max)
}

pub(crate) fn open_truncated_log_nofollow(path: &Path) -> Result<Handle, String> {
    let handle = open_nofollow(
        path,
        GENERIC_WRITE | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        OPEN_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
    )
    .map_err(|e| e.to_string())?;
    verify_handle_no_reparse_and_type(handle.0, false)?;
    if unsafe { SetFilePointerEx(handle.0, 0, std::ptr::null_mut(), FILE_BEGIN) } == 0 {
        return Err(format!("SetFilePointerEx: {}", error()));
    }
    if unsafe { SetEndOfFile(handle.0) } == 0 {
        return Err(format!("SetEndOfFile: {}", error()));
    }
    Ok(handle)
}

pub(crate) fn delete_file_nofollow(path: &Path) -> Result<(), String> {
    let handle = open_nofollow(
        path,
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        OPEN_EXISTING,
        0,
    )
    .map_err(|e| e.to_string())?;
    verify_handle_no_reparse_and_type(handle.0, false)?;
    mark_delete_on_close(handle.0)
}

pub(crate) fn ensure_dir_no_reparse(base: &Path, target: &Path) -> Result<PathBuf, String> {
    let base = normal_path(base);
    let target = normal_path(target);
    no_reparse(&base)?;
    let base_handle = open_nofollow(
        &base,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
    )
    .map_err(|e| e.to_string())?;
    verify_handle_no_reparse_and_type(base_handle.0, true)?;
    let canon_base = handle_final_path(base_handle.0)?;

    let rel = target
        .strip_prefix(&base)
        .map_err(|_| "path escapes service directory".to_string())?;
    let mut current = base;
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                current.push(part);
                let cur_wide = security_path(&current);
                if unsafe { CreateDirectoryW(cur_wide.as_ptr(), std::ptr::null()) } == 0 {
                    let last = unsafe { GetLastError() };
                    if last != ERROR_ALREADY_EXISTS {
                        return Err(format!(
                            "CreateDirectoryW: {}",
                            std::io::Error::from_raw_os_error(last as i32)
                        ));
                    }
                }
                let dir_handle = open_nofollow(
                    &current,
                    FILE_READ_ATTRIBUTES,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                )
                .map_err(|e| e.to_string())?;
                verify_handle_no_reparse_and_type(dir_handle.0, true)?;
                let final_dir = handle_final_path(dir_handle.0)?;
                if !path_starts_with_ci(&final_dir, &canon_base) {
                    return Err("reparse escape detected in service directory".into());
                }
            }
            _ => return Err("unsafe component in service path".into()),
        }
    }
    Ok(canon_base)
}

pub(crate) fn write_service_file(
    root: &Path,
    relative: impl AsRef<Path>,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let mut saw_normal = false;
    for component in relative.as_ref().components() {
        match component {
            Component::CurDir => {}
            Component::Normal(_) => saw_normal = true,
            _ => return Err("unsafe component in service path".into()),
        }
    }
    if !saw_normal {
        return Err("invalid service output path".into());
    }
    let root = normal_path(root);
    let output = root.join(relative.as_ref());
    let parent = output.parent().ok_or("invalid service output path")?;
    let canon_root = ensure_dir_no_reparse(&root, parent)?;

    match open_nofollow(
        &output,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        OPEN_EXISTING,
        0,
    ) {
        Ok(existing) => verify_handle_no_reparse_and_type(existing.0, false)?,
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {}
        Err(e) => return Err(e.to_string()),
    }

    let tmp_name = format!(
        ".crossbow-tmp-{}-{}.tmp",
        std::process::id(),
        NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let tmp_path = parent.join(tmp_name);
    let tmp_handle = open_nofollow(
        &tmp_path,
        GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES,
        0,
        CREATE_NEW,
        FILE_ATTRIBUTE_NORMAL,
    )
    .map_err(|e| e.to_string())?;
    let write_res = (|| -> Result<(), String> {
        verify_handle_no_reparse_and_type(tmp_handle.0, false)?;
        let final_tmp = handle_final_path(tmp_handle.0)?;
        if !path_starts_with_ci(&final_tmp, &canon_root) {
            return Err("temp file escaped service directory".into());
        }
        write_all_handle(tmp_handle.0, bytes)
    })();
    if let Err(err) = write_res {
        let _ = mark_delete_on_close(tmp_handle.0);
        return Err(err);
    }
    drop(tmp_handle);

    let tmp_wide = security_path(&tmp_path);
    let out_wide = security_path(&output);
    if unsafe {
        MoveFileExW(
            tmp_wide.as_ptr(),
            out_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING,
        )
    } == 0
    {
        let err = error();
        let _ = delete_file_nofollow(&tmp_path);
        return Err(format!("MoveFileExW: {err}"));
    }
    Ok(output)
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
        return Err(format!("CreateWellKnownSid: {}", error()));
    }
    buf.truncate(size as usize);
    Ok(buf)
}

fn is_trusted_sid(sid: PSID, sy_sid: &[u8], ba_sid: &[u8]) -> bool {
    if sid.is_null() {
        return false;
    }
    unsafe {
        EqualSid(sid, sy_sid.as_ptr().cast_mut().cast()) != 0
            || EqualSid(sid, ba_sid.as_ptr().cast_mut().cast()) != 0
    }
}

fn verify_trusted_sy_ba_dir_handle(handle: HANDLE) -> Result<(), String> {
    verify_handle_no_reparse_and_type(handle, true)?;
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
        return Err(format!(
            "GetSecurityInfo: {}",
            std::io::Error::from_raw_os_error(code as i32)
        ));
    }
    let _sd_guard = Local(sd);
    if dacl.is_null() {
        return Err("directory has null DACL".into());
    }
    let sy_sid = well_known_sid(WinLocalSystemSid)?;
    let ba_sid = well_known_sid(WinBuiltinAdministratorsSid)?;
    if !is_trusted_sid(owner, &sy_sid, &ba_sid) {
        return Err("directory owner is not SYSTEM or Administrators".into());
    }
    let mut control: u16 = 0;
    let mut revision: u32 = 0;
    if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
        return Err(format!("GetSecurityDescriptorControl: {}", error()));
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
        return Err(format!("GetAclInformation: {}", error()));
    }
    for idx in 0..acl_info.AceCount {
        let mut ace_ptr: *mut c_void = std::ptr::null_mut();
        if unsafe { GetAce(dacl, idx, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
            return Err(format!("GetAce({idx}): {}", error()));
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

fn ensure_trusted_programdata_dir(base: &Path, sddl: &str) -> Result<(Handle, PathBuf), String> {
    no_reparse(base)?;
    let expected = long_path_spelling(base)?.join("Crossbow");
    let dir = normal_path(&base.join("Crossbow"));
    let sd = parse_sddl_descriptor(sddl)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let dir_wide = security_path(&dir);
    if unsafe { CreateDirectoryW(dir_wide.as_ptr(), &sa) } == 0 {
        let last = unsafe { GetLastError() };
        if last != ERROR_ALREADY_EXISTS {
            return Err(format!(
                "CreateDirectoryW: {}",
                std::io::Error::from_raw_os_error(last as i32)
            ));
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
    verify_trusted_sy_ba_dir_handle(handle.0)?;
    let final_dir = handle_final_path(handle.0)?;
    if !same_path(&final_dir, &expected) {
        return Err("ProgramData\\Crossbow resolved outside expected path".into());
    }
    Ok((handle, final_dir))
}

pub(crate) fn append_trusted_startup_log(
    base: &Path,
    sddl: &str,
    line: &str,
) -> Result<(), String> {
    let (_dir_handle, dir) = ensure_trusted_programdata_dir(base, sddl)?;
    let log_path = dir.join("service-startup.log");
    let handle = open_nofollow(
        &log_path,
        FILE_APPEND_DATA | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        OPEN_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
    )
    .map_err(|e| e.to_string())?;
    verify_handle_no_reparse_and_type(handle.0, false)?;
    let final_log = handle_final_path(handle.0)?;
    if !same_path(&final_log, &log_path) {
        return Err("service-startup.log escaped trusted directory".into());
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0 || info.nNumberOfLinks != 1 {
        return Err("service-startup.log must have exactly one link".into());
    }
    write_all_handle(handle.0, line.as_bytes())
}
