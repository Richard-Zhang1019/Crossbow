//! macOS TUN 授权与系统级 root 持有目录内的版本化 setuid 内核管理（#983）。

use std::path::{Path, PathBuf};

use crate::AppState;

pub(crate) const SYSTEM_TUN_APP_ROOT: &str = "/Library/Application Support/Crossbow";
pub(crate) const SYSTEM_TUN_ROOT: &str = "/Library/Application Support/Crossbow/core";

pub(crate) fn system_tun_root() -> &'static Path {
    Path::new(SYSTEM_TUN_ROOT)
}

pub(super) fn current_uid() -> u32 {
    unsafe { libc::geteuid() }
}

pub(crate) fn user_tun_root() -> PathBuf {
    system_tun_root().join(current_uid().to_string())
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

pub(super) fn is_owned_dir_mode(
    dir: &Path,
    expected_uid: u32,
    expected_gid: Option<u32>,
    expected_mode: u32,
) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    !meta.file_type().is_symlink()
        && meta.is_dir()
        && meta.uid() == expected_uid
        && expected_gid.is_none_or(|g| meta.gid() == g)
        && (meta.permissions().mode() & 0o7777) == expected_mode
}

pub(super) fn is_root_owned_dir(dir: &Path, expected_gid: Option<u32>, expected_mode: u32) -> bool {
    is_owned_dir_mode(dir, 0, expected_gid, expected_mode)
}

#[cfg(test)]
pub(super) fn is_private_owned_dir(dir: &Path) -> bool {
    is_owned_dir_mode(dir, current_uid(), None, 0o700)
}

fn path_under_dir(dir: &Path, path: &Path) -> bool {
    if path.starts_with(dir) {
        return true;
    }
    let Ok(canon_dir) = std::fs::canonicalize(dir) else {
        return false;
    };
    path.starts_with(&canon_dir)
        || std::fs::canonicalize(path)
            .ok()
            .is_some_and(|canon| canon.starts_with(&canon_dir))
}

/// 路径是否指向系统级 `/Library/Application Support/Crossbow/core/` 或遗留 `data_dir/tun-binaries/`。
pub(crate) fn is_tun_binary_path(data_dir: &Path, path: &Path) -> bool {
    path_under_dir(system_tun_root(), path) || path_under_dir(&data_dir.join("tun-binaries"), path)
}

pub(super) fn is_current_system_copy(path: &Path) -> bool {
    path.parent().and_then(Path::parent) == Some(user_tun_root().as_path()) && is_setuid(path)
}

fn safe_path_str(path: &Path) -> Result<&str, String> {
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
    crate::hash::sha256_hex_reader(&mut file).map_err(|e| {
        crate::trf!(
            "计算 TUN 内核 SHA-256 失败：{e}",
            "Failed to compute TUN core SHA-256: {e}"
        )
    })
}

pub(super) fn validate_sha256_hex(hex: &str) -> Result<(), String> {
    if hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(crate::tr_msg("无效的 SHA-256 摘要格式", "Invalid SHA-256 digest").to_string())
    }
}

pub(super) struct TunTarget {
    source: PathBuf,
    source_sha256: String,
    app_root: PathBuf,
    core_dir: PathBuf,
    user_dir: PathBuf,
    version_dir: PathBuf,
    target: PathBuf,
}

/// 解析要授权的权威源内核并确定系统级版本化目标路径（仅读取摘要与版本号，不写入用户目录）。
pub(super) fn resolve_tun_target(data_dir: &Path, source: &Path) -> Result<TunTarget, String> {
    resolve_tun_target_in(
        data_dir,
        Path::new(SYSTEM_TUN_APP_ROOT),
        system_tun_root(),
        source,
    )
}

pub(super) fn resolve_tun_target_in(
    data_dir: &Path,
    app_root: &Path,
    core_dir: &Path,
    source: &Path,
) -> Result<TunTarget, String> {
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
    safe_path_str(app_root)?;
    safe_path_str(core_dir)?;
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
    let user_dir = core_dir.join(current_uid().to_string());
    let version_dir = user_dir.join(&version);
    let target = version_dir.join(name);
    Ok(TunTarget {
        source: canonical_source,
        source_sha256,
        app_root: app_root.to_path_buf(),
        core_dir: core_dir.to_path_buf(),
        user_dir,
        version_dir,
        target,
    })
}

pub(super) fn build_authorize_script(
    source: &Path,
    app_root: &Path,
    core_dir: &Path,
    version_dir: &Path,
    target: &Path,
    expected_sha256: &str,
    owner_gid: u32,
) -> Result<String, String> {
    build_authorize_script_for_uid(
        source,
        app_root,
        core_dir,
        version_dir,
        target,
        expected_sha256,
        0,
        owner_gid,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_authorize_script_for_uid(
    source: &Path,
    app_root: &Path,
    core_dir: &Path,
    version_dir: &Path,
    target: &Path,
    expected_sha256: &str,
    root_uid: u32,
    owner_gid: u32,
) -> Result<String, String> {
    let user_dir = core_dir.join(current_uid().to_string());
    if core_dir.parent() != Some(app_root)
        || version_dir.parent() != Some(user_dir.as_path())
        || target.parent() != Some(version_dir)
    {
        return Err(crate::tr_msg(
            "TUN 授权目录层级无效",
            "Invalid TUN authorization directory hierarchy",
        )
        .to_string());
    }
    let src = crate::engine::manager::shell_quote(safe_path_str(source)?);
    let app_dir = crate::engine::manager::shell_quote(safe_path_str(app_root)?);
    let root_dir = crate::engine::manager::shell_quote(safe_path_str(core_dir)?);
    let user_dir = crate::engine::manager::shell_quote(safe_path_str(&user_dir)?);
    let ver_dir = crate::engine::manager::shell_quote(safe_path_str(version_dir)?);
    let dst = crate::engine::manager::shell_quote(safe_path_str(target)?);
    validate_sha256_hex(expected_sha256)?;
    let expected = crate::engine::manager::shell_quote(expected_sha256);
    let root_mode_cmd = if root_uid == 0 {
        "/usr/sbin/chown -- \"0:$owner_gid\" \"$stage/core\"\n/bin/chmod -- 4750 \"$stage/core\""
    } else {
        "/bin/chmod -- 0750 \"$stage/core\""
    };
    let app_chown = if root_uid == 0 {
        "/usr/sbin/chown -- 0:0 \"$app_dir\""
    } else {
        ":"
    };
    let dir_chown = if root_uid == 0 {
        "/usr/sbin/chown -- \"0:$owner_gid\""
    } else {
        ":"
    };
    let app_chown_core = if root_uid == 0 {
        "/usr/sbin/chown -- 0:0 \"$core_dir\""
    } else {
        ":"
    };
    let owner_uid = current_uid();
    Ok(format!(
        "set -eu\n\
umask 022\n\
export PATH=/usr/bin:/bin:/usr/sbin:/sbin\n\
unset PERL5OPT PERL5LIB PERLLIB ENV BASH_ENV IFS\n\
src={src}\n\
app_dir={app_dir}\n\
core_dir={root_dir}\n\
user_dir={user_dir}\n\
ver_dir={ver_dir}\n\
target={dst}\n\
expected={expected}\n\
root_uid={root_uid}\n\
owner_gid={owner_gid}\n\
owner_name=$(/usr/bin/id -un {owner_uid})\n\
parent_dir=$(/usr/bin/dirname -- \"$app_dir\")\n\
[ ! -L \"$parent_dir\" ] || exit 1\n\
[ \"$(/usr/bin/stat -f '%HT:%u' -- \"$parent_dir\")\" = \"Directory:$root_uid\" ] || exit 1\n\
parent_mode=$(/usr/bin/stat -f '%Lp' -- \"$parent_dir\")\n\
[ \"$((0$parent_mode & 022))\" -eq 0 ] || exit 1\n\
[ ! -L \"$app_dir\" ] || exit 1\n\
if [ ! -e \"$app_dir\" ]; then\n\
  /bin/mkdir -m 0755 -- \"$app_dir\"\n\
  /bin/chmod -N \"$app_dir\"\n\
  {app_chown}\n\
fi\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$app_dir\")\" = \"Directory:$root_uid:755\" ] || exit 1\n\
[ ! -L \"$core_dir\" ] || exit 1\n\
if [ ! -e \"$core_dir\" ]; then\n\
  /bin/mkdir -m 0755 -- \"$core_dir\"\n\
  /bin/chmod -N \"$core_dir\"\n\
  {app_chown_core}\n\
fi\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$core_dir\")\" = \"Directory:$root_uid:755\" ] || exit 1\n\
[ ! -L \"$user_dir\" ] || exit 1\n\
if [ ! -e \"$user_dir\" ]; then\n\
  /bin/mkdir -m 0700 -- \"$user_dir\"\n\
fi\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$user_dir\")\" = \"Directory:$root_uid:700\" ] || exit 1\n\
# Reset inherited ACLs to grant only this macOS account access to its binaries.\n\
/bin/chmod -N \"$user_dir\"\n\
/bin/chmod +a \"user:$owner_name allow list,search\" \"$user_dir\"\n\
[ ! -L \"$ver_dir\" ] || exit 1\n\
if [ ! -e \"$ver_dir\" ]; then\n\
  /bin/mkdir -m 0750 -- \"$ver_dir\"\n\
  {dir_chown} \"$ver_dir\"\n\
fi\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$ver_dir\")\" = \"Directory:$root_uid:750\" ] || exit 1\n\
stage=$(/usr/bin/mktemp -d \"$user_dir/.stage.XXXXXX\")\n\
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
/bin/chmod -N \"$stage/core\"\n\
{root_mode_cmd}\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$app_dir\")\" = \"Directory:$root_uid:755\" ] || exit 1\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$core_dir\")\" = \"Directory:$root_uid:755\" ] || exit 1\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$user_dir\")\" = \"Directory:$root_uid:700\" ] || exit 1\n\
[ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$ver_dir\")\" = \"Directory:$root_uid:750\" ] || exit 1\n\
[ ! -L \"$target\" ] || exit 1\n\
[ ! -d \"$target\" ] || exit 1\n\
/bin/mv -f -- \"$stage/core\" \"$target\"\n\
[ ! -L \"$target\" ] || exit 1\n\
[ -f \"$target\" ] || exit 1\n\
for old in \"$user_dir\"/*; do\n\
  [ -e \"$old\" ] || [ -L \"$old\" ] || continue\n\
  [ \"$old\" = \"$ver_dir\" ] && continue\n\
  [ ! -L \"$old\" ] || continue\n\
  [ -d \"$old\" ] || continue\n\
  /bin/rm -rf -- \"$old\"\n\
done"
    ))
}

pub(super) fn build_revoke_script(app_root: &Path, core_dir: &Path) -> Result<String, String> {
    build_revoke_script_for_uid(app_root, core_dir, 0)
}

pub(super) fn build_revoke_script_for_uid(
    app_root: &Path,
    core_dir: &Path,
    expected_uid: u32,
) -> Result<String, String> {
    if core_dir.parent() != Some(app_root) {
        return Err(crate::tr_msg(
            "TUN 撤销目录层级无效",
            "Invalid TUN revoke directory hierarchy",
        )
        .to_string());
    }
    let app_dir = crate::engine::manager::shell_quote(safe_path_str(app_root)?);
    let root_dir = crate::engine::manager::shell_quote(safe_path_str(core_dir)?);
    let user_dir = crate::engine::manager::shell_quote(safe_path_str(
        &core_dir.join(current_uid().to_string()),
    )?);
    Ok(format!(
        "set -eu\n\
export PATH=/usr/bin:/bin:/usr/sbin:/sbin\n\
app_dir={app_dir}\n\
core_dir={root_dir}\n\
user_dir={user_dir}\n\
expected_uid={expected_uid}\n\
[ ! -L \"$app_dir\" ] || exit 1\n\
[ ! -e \"$app_dir\" ] || [ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$app_dir\")\" = \"Directory:$expected_uid:755\" ] || exit 1\n\
[ ! -L \"$core_dir\" ] || exit 1\n\
[ ! -e \"$core_dir\" ] || [ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$core_dir\")\" = \"Directory:$expected_uid:755\" ] || exit 1\n\
[ ! -L \"$user_dir\" ] || exit 1\n\
if [ -e \"$user_dir\" ]; then\n\
  [ \"$(/usr/bin/stat -f '%HT:%u:%Lp' -- \"$user_dir\")\" = \"Directory:$expected_uid:700\" ] || exit 1\n\
  /bin/rm -rf -- \"$user_dir\"\n\
fi"
    ))
}

/// 清理遗留的用户目录 `<data_dir>/tun-binaries`，消除用户目录内残留 setuid 文件。
/// 若交接中的旧内核仍在其中某个版本子目录运行，则仅保留该活跃子目录。
pub fn cleanup_legacy_user_tun_binaries(data_dir: &Path, keep_binary: Option<&Path>) {
    let legacy_dir = data_dir.join("tun-binaries");
    let Ok(meta) = std::fs::symlink_metadata(&legacy_dir) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    // The adopted descriptor may spell data_dir differently (e.g. through a symlink).
    let keep_version_name = keep_binary
        .filter(|p| path_under_dir(&legacy_dir, p))
        .and_then(Path::parent)
        .and_then(Path::file_name);
    if keep_version_name.is_none() {
        if let Err(error) = std::fs::remove_dir_all(&legacy_dir) {
            eprintln!(
                "tun: failed to remove legacy user tun-binaries {}: {error}",
                legacy_dir.display()
            );
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(&legacy_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let version_dir = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if keep_version_name == Some(entry.file_name().as_os_str())
            || kind.is_symlink()
            || !kind.is_dir()
        {
            continue;
        }
        if let Err(error) = std::fs::remove_dir_all(&version_dir) {
            eprintln!(
                "tun: failed to remove legacy user tun version {}: {error}",
                version_dir.display()
            );
        }
    }
}

/// 确保 TUN 内核位于 root 持有、限当前账号访问的系统目录（`04750` 且 SHA-256 一致）。
pub fn ensure_root_binary(state: &AppState, source: &Path) -> Result<PathBuf, String> {
    let plan = resolve_tun_target(&state.data_dir, source)?;
    let gid = current_gid();

    if let Ok(meta) = std::fs::symlink_metadata(&plan.target) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(crate::tr_msg(
                "TUN 授权内核目标路径异常（不能是符号链接或目录）",
                "Authorized TUN core target cannot be a symlink or directory",
            )
            .to_string());
        }
    }

    let already_valid = is_root_owned_dir(&plan.app_root, None, 0o755)
        && is_root_owned_dir(&plan.core_dir, Some(0), 0o755)
        && is_root_owned_dir(&plan.user_dir, None, 0o700)
        && is_root_owned_dir(&plan.version_dir, Some(gid), 0o750)
        && is_setuid(&plan.target)
        && sha256_file_nofollow(&plan.target).is_ok_and(|hash| hash == plan.source_sha256);
    if !already_valid {
        crate::lifecycle::authorization::require_interactive()?;
        let script = build_authorize_script(
            &plan.source,
            &plan.app_root,
            &plan.core_dir,
            &plan.version_dir,
            &plan.target,
            &plan.source_sha256,
            gid,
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
        if !is_root_owned_dir(&plan.app_root, None, 0o755)
            || !is_root_owned_dir(&plan.core_dir, Some(0), 0o755)
            || !is_root_owned_dir(&plan.user_dir, None, 0o700)
            || !is_root_owned_dir(&plan.version_dir, Some(gid), 0o750)
        {
            return Err(crate::tr_msg(
                "提权后系统 TUN 目录属主或权限校验未通过",
                "System TUN directory ownership or permissions check failed after authorization",
            )
            .into());
        }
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
    Ok(plan.target)
}

pub(super) fn authorized_copy_exists_in(
    app_root: &Path,
    core_dir: &Path,
    expected_uid: u32,
    expected_gid: u32,
    need: &str,
) -> bool {
    let bin_name = crate::engine::download::core_bin_file(need);
    let user_dir = core_dir.join(current_uid().to_string());
    if !is_owned_dir_mode(app_root, expected_uid, None, 0o755)
        || !is_owned_dir_mode(core_dir, expected_uid, None, 0o755)
        || !is_owned_dir_mode(&user_dir, expected_uid, None, 0o700)
    {
        return false;
    }
    let Ok(versions) = std::fs::read_dir(user_dir) else {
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
        if !is_owned_dir_mode(&version_dir, expected_uid, Some(expected_gid), 0o750) {
            continue;
        }
        if is_setuid(&version_dir.join(&bin_name)) {
            return true;
        }
    }
    false
}

/// 仅信任系统级 root 持有目录 `/Library/Application Support/Crossbow/core/` 内的有效 setuid 副本。
pub fn authorized_copy_exists(_data_dir: &std::path::Path, need: &str) -> bool {
    authorized_copy_exists_in(
        Path::new(SYSTEM_TUN_APP_ROOT),
        system_tun_root(),
        0,
        current_gid(),
        need,
    )
}

pub fn has_authorization_files(data_dir: &Path) -> bool {
    [user_tun_root(), data_dir.join("tun-binaries")]
        .iter()
        .any(|path| !path_is_missing(path))
}

fn path_is_missing(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// 撤销系统级 TUN 授权副本并清理遗留的用户目录副本。
pub fn revoke_authorized_copies(data_dir: &Path) -> Result<(), String> {
    revoke_system_copies()?;
    cleanup_legacy_user_tun_binaries(data_dir, None);
    if path_is_missing(&data_dir.join("tun-binaries")) {
        return Ok(());
    }
    Err(crate::tr_msg(
        "遗留用户目录中的 TUN 授权副本未能清理",
        "Legacy TUN authorization copies could not be removed from the user directory",
    )
    .into())
}

fn revoke_system_copies() -> Result<(), String> {
    let user_dir = user_tun_root();
    match user_dir.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
        Ok(_) => {}
    }
    crate::lifecycle::authorization::require_interactive()?;
    let script = build_revoke_script(Path::new(SYSTEM_TUN_APP_ROOT), system_tun_root())?;
    let applescript = crate::engine::manager::privileged_shell_script(&script);
    let out = crate::process::command("/usr/bin/osascript")
        .args(["-e", &applescript])
        .output()
        .map_err(|e| format!("run osascript: {e}"))?;
    if !out.status.success() {
        return Err(crate::trf!(
            "撤销 TUN 授权失败：{}",
            "Failed to revoke TUN authorization: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    match user_dir.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
        Ok(_) => Err(crate::tr_msg(
            "撤销后当前账号的系统 TUN 目录仍然存在",
            "System TUN directory for this account still exists after revocation",
        )
        .into()),
    }
}
