//! macOS TUN 授权与版本化 setuid 内核副本管理。

use std::path::{Path, PathBuf};

use crate::AppState;

/// 内核二进制的 setuid 状态（必须为 root 属主、非符号链接、常规文件、无组写/其他用户写/全局可执行）。
pub(super) fn current_uid() -> u32 {
    unsafe { libc::geteuid() }
}

pub(super) fn current_gid() -> u32 {
    unsafe { libc::getegid() }
}

pub(super) fn is_root_setuid_mode(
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

pub(super) fn is_private_owned_dir(dir: &Path) -> bool {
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

pub(super) fn verify_private_owned_dir(dir: &Path) -> Result<(), String> {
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

pub(super) fn safe_path_str(path: &Path) -> Result<&str, String> {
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

pub(super) fn sha256_file_nofollow(path: &Path) -> Result<String, String> {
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

pub(super) fn validate_sha256_hex(hex: &str) -> Result<(), String> {
    if hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(crate::tr_msg("无效的 SHA-256 摘要格式", "Invalid SHA-256 digest").to_string())
    }
}

pub(super) struct TunTarget {
    canonical_data_dir: PathBuf,
    source: PathBuf,
    source_sha256: String,
    tun_binaries_dir: PathBuf,
    version_dir: PathBuf,
    target: PathBuf,
}

/// 解析要授权的权威源内核并确定版本化目标路径（仅读取摘要与版本号，不在用户目录预先落盘）。
pub(super) fn resolve_tun_target(data_dir: &Path, source: &Path) -> Result<TunTarget, String> {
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

pub(super) fn build_authorize_script(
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
pub(super) fn cleanup_stale_tun_binaries(data_dir: &Path, current_bin: &Path) {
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
