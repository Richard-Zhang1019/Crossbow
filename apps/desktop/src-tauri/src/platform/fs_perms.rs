//! Private files written by the desktop. Windows uses the user's directory ACL.

#[cfg(unix)]
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

fn open_private(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    #[cfg(unix)]
    options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o7777 != 0o600 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

pub(crate) fn open_private_append(path: &Path) -> io::Result<File> {
    open_private(path, OpenOptions::new().create(true).append(true))
}

/// Preserve the file handle used for child stdout/stderr.
pub(crate) fn open_private_truncate(path: &Path) -> io::Result<File> {
    let file = open_private(path, OpenOptions::new().create(true).write(true))?;
    file.set_len(0)?;
    Ok(file)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundedReadError {
    TooLarge,
    Read,
}

/// Read up to `max_bytes` from a non-blocking regular file (rejecting FIFOs,
/// device nodes, directories, and payloads exceeding `max_bytes`).
pub(crate) fn read_bounded_regular_file(
    path: &Path,
    max_bytes: usize,
) -> Result<Vec<u8>, BoundedReadError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK);
    let file = options.open(path).map_err(|_| BoundedReadError::Read)?;
    let metadata = file.metadata().map_err(|_| BoundedReadError::Read)?;
    if !metadata.is_file() {
        return Err(BoundedReadError::Read);
    }
    if metadata.len() > max_bytes as u64 {
        return Err(BoundedReadError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BoundedReadError::Read)?;
    if bytes.len() > max_bytes {
        return Err(BoundedReadError::TooLarge);
    }
    Ok(bytes)
}

/// Replace a snapshot or recovery journal only after writing its full contents.
/// 实现已下沉 crossbow-core::secure_write（#595/#596 统一平台边界），
/// 本封装保留 desktop 调用点与 O_NOFOLLOW 打开家族的桌面差异。
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    crossbow_core::secure_write::write_private_atomic(path, contents)
}

/// Tighten legacy files without following symlinks. Startup treats failure as best effort.
pub(crate) fn ensure_private(path: &Path) {
    let _ = tighten_private(path);
}

/// Tighten an existing regular file to 0600 and report the previous mode when
/// it changed. Unlike `open_private`, this must not chmod before reading the
/// current mode, so the startup sweep can log what it actually fixed (#665).
pub(crate) fn tighten_private(path: &Path) -> io::Result<Option<u32>> {
    #[cfg(unix)]
    {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        let mode = metadata.permissions().mode() & 0o7777;
        if mode == 0o600 {
            return Ok(None);
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(Some(mode))
    }
    #[cfg(not(unix))]
    {
        if !path.symlink_metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        Ok(None)
    }
}

/// Call only when no process can be writing the log.
pub(crate) fn trim_private_log(path: &Path) -> io::Result<()> {
    const LIMIT: usize = 256 * 1024;
    trim_private_log_to(path, LIMIT)
}

/// Keep the newest `limit` bytes. A byte offset may land in the middle of a
/// UTF-8 character, so the leading continuation bytes are skipped.
fn trim_private_log_to(path: &Path, limit: usize) -> io::Result<()> {
    let mut file = open_private(path, OpenOptions::new().read(true))?;
    if file.metadata()?.len() <= limit as u64 {
        return Ok(());
    }
    file.seek(SeekFrom::End(-(limit as i64)))?;
    let mut tail = vec![0; limit];
    file.read_exact(&mut tail)?;
    drop(file);
    let partial = utf8_continuation_prefix(&tail);
    write_private(path, &tail[partial..])
}

/// Number of leading UTF-8 continuation bytes (a truncated multi-byte
/// character, at most 3 bytes) to drop from a byte window.
fn utf8_continuation_prefix(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take(3)
        .take_while(|&&byte| byte & 0xc0 == 0x80)
        .count()
}

/// Append one log line while keeping the file bounded. The size check happens
/// before every write; an oversized file is first rewritten to its newest
/// `max_bytes / 2` bytes so appends stay cheap and the file can never grow
/// without bound. Must be serialized by the caller when several threads write
/// the same path.
pub(crate) fn append_private_log_capped(
    path: &Path,
    line: &[u8],
    max_bytes: u64,
) -> io::Result<()> {
    if max_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "log byte cap must be positive",
        ));
    }
    if path
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() > max_bytes)
    {
        // Keep half the cap so the next rotation is not triggered immediately.
        trim_private_log_to(path, (max_bytes / 2).max(1) as usize)?;
    }
    let mut file = open_private_append(path)?;
    file.write_all(line)
}

/// Read at most the newest `max_bytes` of a regular file. Large logs are
/// never loaded whole: the handle seeks to the tail first, then the leading
/// truncated UTF-8 bytes are dropped before lossy decoding.
pub(crate) fn read_tail_utf8(path: &Path, max_bytes: usize) -> io::Result<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let take = metadata.len().min(max_bytes as u64).min(i64::MAX as u64);
    file.seek(SeekFrom::End(-(take as i64)))?;
    let mut tail = Vec::with_capacity(take as usize);
    file.take(take).read_to_end(&mut tail)?;
    let partial = utf8_continuation_prefix(&tail);
    Ok(String::from_utf8_lossy(&tail[partial..]).into_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn write_private_creates_and_replaces_with_600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        write_private(&path, b"{}").unwrap();
        assert_eq!(mode(&path), 0o600);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"[1]").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"[1]");
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn tighten_private_reports_only_actual_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity-reporting.json");
        std::fs::write(&path, b"{}").unwrap();
        std::fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        assert_eq!(tighten_private(&path).unwrap(), Some(0o644));
        assert_eq!(mode(&path), 0o600);
        assert_eq!(tighten_private(&path).unwrap(), None);
    }

    #[test]
    fn append_tightens_legacy_file_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("append.log");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let mut file = open_private_append(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        file.write_all(b" new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old new");
    }

    #[test]
    fn append_private_log_capped_rotates_and_keeps_the_newest_valid_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("panic.log");
        let line = "线程 panic 记录：中文内容\n".as_bytes();
        for _ in 0..64 {
            append_private_log_capped(&path, line, 512).unwrap();
        }
        append_private_log_capped(&path, "最新一行\n".as_bytes(), 512).unwrap();

        let bytes = fs::read(&path).unwrap();
        assert!(
            bytes.len() <= 512 + 64,
            "rotated log must stay near the cap: {}",
            bytes.len()
        );
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.ends_with("最新一行\n"), "{text}");
        assert!(
            !text.contains('\u{fffd}'),
            "trim must not split UTF-8: {text}"
        );
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn read_tail_utf8_reads_only_the_tail_on_a_character_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core-stdio.log");
        fs::write(&path, format!("{}{}", "x".repeat(4096), "中文字符边界")).unwrap();

        // 8 bytes back from EOF starts inside 符: its two continuation bytes
        // must be skipped so the decoded tail begins at 边.
        let tail = read_tail_utf8(&path, 8).unwrap();
        assert_eq!(tail, "边界");

        let bounded = read_tail_utf8(&path, 18).unwrap();
        assert_eq!(bounded, "中文字符边界");
        assert!(
            bounded.len() < 4096,
            "must not decode the whole file: {}",
            bounded.len()
        );
        let window = read_tail_utf8(&path, 64).unwrap();
        assert_eq!(window.len(), 64, "reading must stop at the byte budget");
        assert!(read_tail_utf8(&dir.path().join("missing.log"), 16).is_err());
    }

    #[test]
    fn read_tail_utf8_tolerates_invalid_bytes_and_empty_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core-stdio.log");
        fs::write(&path, b"ok\n\xffbad\n").unwrap();
        assert!(read_tail_utf8(&path, 1024).unwrap().ends_with("bad\n"));
        fs::write(&path, b"").unwrap();
        assert_eq!(read_tail_utf8(&path, 1024).unwrap(), "");
    }

    #[test]
    fn private_file_operations_leave_symlink_target_alone() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        fs::write(&target, vec![b'x'; 300 * 1024]).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        ensure_private(&link);
        assert!(open_private_append(&link).is_err());
        assert!(open_private_truncate(&link).is_err());
        assert!(write_private(&link, b"replacement").is_err());
        assert!(trim_private_log(&link).is_err());
        assert_eq!(mode(&target), 0o644);
        assert_eq!(target.metadata().unwrap().len(), 300 * 1024);
    }
}

#[cfg(test)]
mod bounded_read_tests {
    use super::*;

    #[test]
    fn read_bounded_regular_file_rejects_oversized_and_non_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        let regular = dir.path().join("ok.yaml");
        std::fs::write(&regular, b"proxies: []\n").unwrap();
        assert_eq!(
            read_bounded_regular_file(&regular, 64).unwrap(),
            b"proxies: []\n"
        );
        assert_eq!(
            read_bounded_regular_file(&regular, 4).unwrap_err(),
            BoundedReadError::TooLarge
        );
        assert_eq!(
            read_bounded_regular_file(dir.path(), 64).unwrap_err(),
            BoundedReadError::Read
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_bounded_regular_file_rejects_fifo_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(
            read_bounded_regular_file(&fifo, 64).unwrap_err(),
            BoundedReadError::Read
        );
    }
}
