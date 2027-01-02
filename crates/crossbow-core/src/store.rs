//! 持久化存储：JSON 落盘 + 写前快照（升级不丢配置的兜底）。

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{StoreSchema, SCHEMA_VERSION};
use crate::{Error, Result};

/// 快照保留数量。
const MAX_SNAPSHOTS: usize = 5;
const LOCK_FILE_NAME: &str = ".store.lock";

struct StoreLock {
    #[cfg_attr(not(windows), allow(dead_code))]
    file: fs::File,
}

impl StoreLock {
    fn acquire(dir: &Path) -> Result<Self> {
        let lock_path = dir.join(LOCK_FILE_NAME);
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            let file = opts.open(&lock_path)?;
            let meta = file.metadata()?;
            if !meta.is_file() {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "expected a regular file",
                )));
            }
            if meta.permissions().mode() & 0o7777 != 0o600 {
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            Self::lock_exclusive(&file)?;
            Ok(Self { file })
        }
        #[cfg(not(unix))]
        {
            match lock_path.symlink_metadata() {
                Ok(meta) if !meta.is_file() => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "expected a regular file",
                    )));
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
            let file = opts.open(&lock_path)?;
            Self::lock_exclusive(&file)?;
            Ok(Self { file })
        }
    }

    #[cfg(unix)]
    fn lock_exclusive(file: &fs::File) -> std::io::Result<()> {
        use std::os::unix::io::AsRawFd;
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                return Ok(());
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }

    #[cfg(windows)]
    fn lock_exclusive(file: &fs::File) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            h_event: *mut std::ffi::c_void,
        }
        extern "system" {
            fn LockFileEx(
                h_file: *mut std::ffi::c_void,
                dw_flags: u32,
                dw_reserved: u32,
                n_number_of_bytes_to_lock_low: u32,
                n_number_of_bytes_to_lock_high: u32,
                lp_overlapped: *mut Overlapped,
            ) -> i32;
        }
        const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: std::ptr::null_mut(),
        };
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK,
                0,
                1,
                0,
                &mut overlapped,
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn lock_exclusive(_file: &fs::File) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for StoreLock {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            h_event: *mut std::ffi::c_void,
        }
        extern "system" {
            fn UnlockFileEx(
                h_file: *mut std::ffi::c_void,
                dw_reserved: u32,
                n_number_of_bytes_to_unlock_low: u32,
                n_number_of_bytes_to_unlock_high: u32,
                lp_overlapped: *mut Overlapped,
            ) -> i32;
        }
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: std::ptr::null_mut(),
        };
        unsafe {
            UnlockFileEx(self.file.as_raw_handle(), 0, 1, 0, &mut overlapped);
        }
    }
}

#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    data: StoreSchema,
    /// #594：启动恢复报告（主文件损坏时经快照/默认恢复的非空记录）。
    /// 桌面层据此向用户反馈恢复来源与原因；None = 正常加载。
    pub recovery: Option<RecoveryReport>,
}

/// #594 启动恢复报告：脱敏（只含文件名/来源/原因短语，不含配置内容）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RecoveryReport {
    /// 恢复来源：`"snapshot:<文件名>"` 或 `"default"`。
    pub source: String,
    /// 损坏主文件的隔离备份文件名（含扩展名），原件可追溯；None = 无隔离。
    pub quarantined_as: Option<String>,
    /// 原因短语（损坏/全坏/无快照），供通知展示。
    pub reason: String,
}

impl Store {
    /// 从 `dir/store.json` 加载；不存在则创建默认存储。
    ///
    /// #594：主文件损坏（解析失败）时进入恢复路径——隔离损坏原件、
    /// 按时间倒序校验快照、恢复最近有效版本或回落默认；恢复全程使用
    /// 私有耐久写入（#595/#596），不直接清空成默认库。权限/IO 类错误
    /// （文件未坏只是读不了）不做恢复，错误向上传播以明确暴露。
    /// 未来 schema 同样向上传播——旧版本不得自动降级覆盖新数据。
    pub fn open(dir: &Path) -> Result<Self> {
        crate::secure_write::ensure_private_dir(dir)?;
        let _lock = StoreLock::acquire(dir)?;
        let _ = crate::secret_store::migrate_fallback_key_to_keyring(dir);
        let path = dir.join("store.json");
        let present = match crate::secure_write::ensure_private(&path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        let snapshots = dir.join("snapshots");
        match snapshots.symlink_metadata() {
            Ok(_) => {
                crate::secure_write::ensure_private_dir(&snapshots)?;
                for entry in fs::read_dir(&snapshots)? {
                    let entry = entry?;
                    if is_snapshot_name(&entry.file_name()) {
                        crate::secure_write::ensure_private(&entry.path())?;
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if present {
            let raw = crate::secure_write::read_regular_nofollow(&path)?;
            match Self::load_protected_migration(dir, &raw) {
                Ok(data) => {
                    // This is the primary store we have already loaded and
                    // validated. Do not apply a secondary-file size cap to it.
                    if !crate::secret_store::is_sealed(&raw) {
                        let sealed = crate::secret_store::seal(dir, &raw)?;
                        crate::secure_write::write_private_atomic(&path, &sealed)?;
                    }
                    Self::rewrite_legacy_secret_copies(dir);
                    return Ok(Self {
                        path,
                        data,
                        recovery: None,
                    });
                }
                Err(error @ Error::SchemaTooNew { .. }) => return Err(error),
                Err(error @ Error::Secret(_)) => return Err(error),
                Err(_) => {}
            }
        }

        let mut recovered = None;
        for snapshot in Self::snapshots_valid_sorted(dir)? {
            let raw = fs::read(&snapshot)?;
            match Self::load_protected_migration(dir, &raw) {
                Ok(data) => {
                    recovered = Some((
                        data,
                        format!(
                            "snapshot:{}",
                            snapshot
                                .file_name()
                                .map(|name| name.to_string_lossy())
                                .unwrap_or_default()
                        ),
                    ));
                    break;
                }
                Err(error @ Error::SchemaTooNew { .. }) => return Err(error),
                Err(error @ Error::Secret(_)) => return Err(error),
                Err(_) => {}
            }
        }
        // A previous attempt may have quarantined the primary and then failed
        // to write its replacement. Missing primary is not necessarily first run.
        let previous_quarantine = fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|name| name.into_string().ok())
            .filter(|name| name.starts_with("store.json.corrupt-"))
            .max();
        if !present && recovered.is_none() && previous_quarantine.is_none() {
            return Ok(Self {
                path,
                data: StoreSchema::default(),
                recovery: None,
            });
        }
        let quarantined = if present {
            Self::quarantine_corrupt(&path)?
        } else {
            previous_quarantine
        };
        let (data, source, reason) = match recovered {
            Some((data, source)) => (
                data,
                source,
                crate::i18n::tr(
                    "主文件不可用，已从快照恢复",
                    "Primary file unavailable; restored from a snapshot",
                ),
            ),
            None => (
                StoreSchema::default(),
                "default".to_string(),
                crate::i18n::tr(
                    "主文件不可用，无可用快照，已从默认配置启动",
                    "Primary file unavailable and no snapshot could be used; started with defaults",
                ),
            ),
        };
        Self::write_sealed(dir, &path, &data)?;
        Self::rewrite_legacy_secret_copies(dir);
        Ok(Self {
            path,
            data,
            recovery: Some(RecoveryReport {
                source,
                quarantined_as: quarantined,
                reason: reason.to_string(),
            }),
        })
    }

    /// 隔离损坏主文件：`store.json` → `store.json.corrupt-<20位纳秒>`（同目录
    /// 原子 rename，不删除；返回备份文件名）。已存在同名备份时追加递增序号。
    fn quarantine_corrupt(path: &Path) -> Result<Option<String>> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self::quarantine_corrupt_at(path, nanos)
    }

    fn quarantine_corrupt_at(path: &Path, nanos: u128) -> Result<Option<String>> {
        let base = format!("store.json.corrupt-{nanos:020}");
        let mut backup = path.with_file_name(&base);
        let mut seq = 1u32;
        while backup.symlink_metadata().is_ok() {
            backup = path.with_file_name(format!("{base}-{seq}"));
            seq = seq.checked_add(1).ok_or_else(|| {
                Error::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "corrupt backup sequence exhausted",
                ))
            })?;
        }
        fs::rename(path, &backup).map_err(Error::Io)?;
        let name = backup
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Some(name))
    }

    /// 数据目录下的快照列表，按时间戳数值倒序（兼容旧版未补零与新版 20 位补零命名）。
    fn snapshots_valid_sorted(dir: &Path) -> Result<Vec<PathBuf>> {
        let snap_dir = dir.join("snapshots");
        let mut snaps = Vec::new();
        match fs::read_dir(&snap_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if is_snapshot_name(&entry.file_name()) {
                        snaps.push(entry.path());
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        sort_snapshots_asc(&mut snaps);
        snaps.reverse();
        Ok(snaps)
    }

    /// 解析并迁移存储内容；未来版本直接拒绝（防止旧程序写坏新数据）。
    pub fn load_str(raw: &str) -> Result<StoreSchema> {
        Self::load_bytes(raw.as_bytes())
    }

    fn load_protected_migration(dir: &Path, raw: &[u8]) -> Result<StoreSchema> {
        let plain = crate::secret_store::decode_with_legacy_plaintext(dir, raw)?;
        Self::load_bytes(&plain)
    }

    fn load_protected(dir: &Path, raw: &[u8]) -> Result<StoreSchema> {
        let plain = crate::secret_store::decode(dir, raw)?;
        Self::load_bytes(&plain)
    }

    fn write_sealed(dir: &Path, path: &Path, data: &StoreSchema) -> Result<()> {
        let plain = serde_json::to_vec_pretty(data)?;
        let sealed = crate::secret_store::seal(dir, &plain)?;
        crate::secure_write::write_private_atomic(path, &sealed).map_err(Error::Io)
    }

    /// Rewrite leftover plaintext copies after a successful load. A decrypt
    /// failure never reaches this path, so user files stay untouched.
    fn rewrite_legacy_secret_copies(dir: &Path) {
        if let Ok(snapshots) = Self::snapshots_valid_sorted(dir) {
            for snapshot in snapshots {
                let _ = Self::seal_file_if_plaintext(dir, &snapshot);
            }
        }
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if name.starts_with("store.json.corrupt-") || name.starts_with("store.json.bak-") {
                    let _ = Self::seal_file_if_plaintext(dir, &entry.path());
                }
            }
        }
    }

    fn seal_file_if_plaintext(dir: &Path, path: &Path) -> Result<()> {
        crate::secret_store::seal_file_if_plaintext_with_purpose(
            dir,
            path,
            crate::secret_store::SealPurpose::Store,
        )
        .map(|_| ())
    }

    fn load_bytes(raw: &[u8]) -> Result<StoreSchema> {
        #[derive(serde::Deserialize)]
        struct Version {
            #[serde(default)]
            schema_version: u32,
        }
        // Inspect the version before interpreting fields that may have changed
        // type or acquired new enum variants in a newer application.
        let version: Version = serde_json::from_slice(raw)?;
        if version.schema_version > SCHEMA_VERSION {
            return Err(Error::SchemaTooNew {
                found: version.schema_version,
                supported: SCHEMA_VERSION,
            });
        }
        let mut data: StoreSchema = serde_json::from_slice(raw)?;
        data.migrate();
        Ok(data)
    }

    pub fn data(&self) -> &StoreSchema {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut StoreSchema {
        &mut self.data
    }

    /// Apply a non-runtime change under the caller's existing store lock.
    /// Candidate state is published only after persistence. If replacement
    /// happened before an error, attempt restoration and read the actual disk
    /// state back, so an error never leaves a fictitious in-memory rollback.
    fn parent_dir(&self) -> Result<&Path> {
        self.path.parent().ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Store path has no parent directory",
            ))
        })
    }

    pub fn transaction<T>(
        &mut self,
        edit: impl FnOnce(&mut StoreSchema) -> std::result::Result<T, String>,
    ) -> std::result::Result<T, String> {
        let _lock = StoreLock::acquire(self.parent_dir().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut candidate = Self {
            path: self.path.clone(),
            data: self.data.clone(),
            recovery: None,
        };
        let result = edit(&mut candidate.data)?;
        if let Err(error) = candidate.save_unlocked() {
            let expected =
                serde_json::to_vec_pretty(&candidate.data).map_err(|error| error.to_string())?;
            let parent = self.parent_dir().map_err(|error| error.to_string())?;
            let disk = fs::read(&self.path);
            let mut detail = crate::trf!("保存失败：{error}", "Save failed: {error}");
            let disk_plain = disk
                .as_deref()
                .ok()
                .and_then(|raw| crate::secret_store::decode(parent, raw).ok());
            if disk_plain.as_deref() == Some(expected.as_slice()) {
                if let Err(restore) = Self::write_sealed(parent, &self.path, &self.data) {
                    detail.push_str(&crate::trf!(
                        "；恢复写入未能确认完成：{restore}",
                        "; rollback write could not be verified: {restore}"
                    ));
                }
            }
            match fs::read(&self.path) {
                Ok(raw) => match Self::load_protected(parent, &raw) {
                    Ok(actual) => self.data = actual,
                    Err(_) => detail.push_str(crate::i18n::tr(
                        "；磁盘配置无法解析，请重新加载后确认状态",
                        "; on-disk configuration is unreadable, reload to confirm state",
                    )),
                },
                Err(read) if read.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => detail.push_str(crate::i18n::tr(
                    "；无法核实磁盘状态，请重新加载后确认",
                    "; could not verify on-disk state, reload to confirm",
                )),
            }
            return Err(detail);
        }
        self.data = candidate.data;
        Ok(result)
    }

    /// 保存：先把现有文件轮转为快照，再原子写入（tmp + rename）。
    pub fn save(&mut self) -> Result<()> {
        let _lock = StoreLock::acquire(self.parent_dir()?)?;
        self.save_unlocked()
    }

    fn save_unlocked(&mut self) -> Result<()> {
        self.data.schema_version = SCHEMA_VERSION;
        if self.path.exists() {
            self.rotate_snapshot()?;
        }
        // #595/#596：私有原子写入（0600 + 独占临时文件 + 文件/父目录 sync
        // + 失败清理），替代固定名 tmp 的裸 write+rename。
        Self::write_sealed(self.parent_dir()?, &self.path, &self.data)
    }

    fn rotate_snapshot(&self) -> Result<()> {
        let snap_dir = self.parent_dir()?.join("snapshots");
        // 专用目录 0700（#595）：快照含订阅内容，与主文件同一私有边界。
        crate::secure_write::ensure_private_dir(&snap_dir)?;
        // 20 位补零 + 单调递增：避免 Windows 粗粒度时钟碰撞与跨位数排序错乱。
        let mut ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let existing = self.snapshots()?;
        if let Some(max_ts) = existing.iter().filter_map(|p| snapshot_timestamp(p)).max() {
            if ts <= max_ts {
                ts = max_ts.saturating_add(1);
            }
        }
        let mut snap_path = snap_dir.join(format!("store-{ts:020}.json"));
        while snap_path.symlink_metadata().is_ok() {
            ts = ts.checked_add(1).ok_or_else(|| {
                Error::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "snapshot timestamp sequence exhausted",
                ))
            })?;
            snap_path = snap_dir.join(format!("store-{ts:020}.json"));
        }
        // fs::copy 不设权限（umask 下落 0644），改为读 + 私有安全写入。
        let contents = fs::read(&self.path)?;
        crate::secure_write::write_private_atomic(&snap_path, &contents)?;
        let mut snaps = self.snapshots()?;
        while snaps.len() > MAX_SNAPSHOTS {
            let oldest = snaps.remove(0);
            let _ = fs::remove_file(oldest);
        }
        Ok(())
    }

    pub fn snapshot_data(&self, id: &str) -> Result<StoreSchema> {
        let path = self
            .snapshots()?
            .into_iter()
            .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(id))
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "Snapshot not found")
            })?;
        let raw = fs::read(&path)?;
        Self::load_protected(self.parent_dir()?, &raw)
    }

    /// 列出可用快照（设置页「回滚配置」用）。
    pub fn snapshots(&self) -> Result<Vec<PathBuf>> {
        let snap_dir = self.parent_dir()?.join("snapshots");
        if !snap_dir.exists() {
            return Ok(Vec::new());
        }
        crate::secure_write::ensure_private_dir(&snap_dir)?;
        let mut snaps: Vec<PathBuf> = fs::read_dir(&snap_dir)?
            .filter_map(|e| e.ok())
            .filter(|e| is_snapshot_name(&e.file_name()))
            .filter(|e| e.file_type().is_ok_and(|kind| kind.is_file()))
            .map(|e| e.path())
            .collect();
        sort_snapshots_asc(&mut snaps);
        Ok(snaps)
    }
}

fn snapshot_timestamp(path: &Path) -> Option<u128> {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(|name| name.strip_prefix("store-"))
        .and_then(|name| name.strip_suffix(".json"))
        .and_then(|ts| ts.parse::<u128>().ok())
}

fn sort_snapshots_asc(snaps: &mut [PathBuf]) {
    snaps.sort_by(|a, b| {
        snapshot_timestamp(a)
            .cmp(&snapshot_timestamp(b))
            .then_with(|| a.cmp(b))
    });
}

fn is_snapshot_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix("store-"))
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(|timestamp| {
            !timestamp.is_empty() && timestamp.bytes().all(|b| b.is_ascii_digit())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = tmp_dir();
        let mut store = Store::open(dir.path()).unwrap();
        store.data_mut().active_profile = Some("p1".into());
        store.save().unwrap();

        let reloaded = Store::open(dir.path()).unwrap();
        assert_eq!(reloaded.data().active_profile.as_deref(), Some("p1"));
    }

    #[test]
    fn open_handles_primary_store_beyond_secondary_file_limit() {
        let dir = tmp_dir();
        let path = dir.path().join("store.json");
        let mut plain = serde_json::to_vec(&StoreSchema {
            active_profile: Some("p1".into()),
            ..StoreSchema::default()
        })
        .unwrap();
        // The primary store can aggregate multiple individually bounded profiles.
        plain.resize(16 * 1024 * 1024 + 1, b' ');
        crate::secure_write::write_private_atomic(&path, &plain).unwrap();
        drop(plain);

        let migrated = Store::open(dir.path()).unwrap();
        assert_eq!(migrated.data().active_profile.as_deref(), Some("p1"));
        let sealed = fs::read(&path).unwrap();
        assert!(crate::secret_store::is_sealed_v2(&sealed));

        let reopened = Store::open(dir.path()).unwrap();
        assert_eq!(reopened.data().active_profile.as_deref(), Some("p1"));
        assert_eq!(fs::read(path).unwrap(), sealed);
    }

    #[test]
    fn save_keeps_snapshots_and_caps_count() {
        let dir = tmp_dir();
        let mut store = Store::open(dir.path()).unwrap();
        for i in 0..8 {
            store.data_mut().active_profile = Some(format!("p{i}"));
            store.save().unwrap();
        }
        let snaps = store.snapshots().unwrap();
        assert_eq!(snaps.len(), MAX_SNAPSHOTS);
        // 快照内容是上一次保存前的状态。
        let raw = fs::read(snaps.last().unwrap()).unwrap();
        assert!(crate::secret_store::is_sealed(&raw));
        let plain = crate::secret_store::unseal(dir.path(), &raw).unwrap();
        assert!(String::from_utf8(plain).unwrap().contains("\"p6\""));
        assert!(!raw.windows(4).any(|window| window == b"\"p6\""));
    }

    #[cfg(unix)]
    #[test]
    fn open_migrates_owned_legacy_snapshots_only() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(root.path()).unwrap();
        store.save().unwrap();
        store.save().unwrap();
        let snapshot = store.snapshots().unwrap().pop().unwrap();
        let snapshots = root.path().join("snapshots");
        let unrelated = snapshots.join("notes.txt");
        fs::write(&unrelated, b"unrelated").unwrap();
        for path in [&root.path().join("store.json"), &snapshot, &unrelated] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fs::set_permissions(&snapshots, fs::Permissions::from_mode(0o755)).unwrap();
        Store::open(root.path()).unwrap();
        assert_eq!(
            snapshot.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            snapshots.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            unrelated.metadata().unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated");
        for _ in 0..8 {
            store.save().unwrap();
        }
        assert_eq!(store.snapshots().unwrap().len(), MAX_SNAPSHOTS);
        assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated");
    }

    #[cfg(unix)]
    #[test]
    fn open_rejects_linked_store_and_snapshot_directories() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
        let linked_store = root.path().join("linked-store");
        symlink(&outside, &linked_store).unwrap();
        assert!(Store::open(&linked_store).is_err());
        let local = root.path().join("local");
        fs::create_dir(&local).unwrap();
        symlink(&outside, local.join("snapshots")).unwrap();
        assert!(Store::open(&local).is_err());
        assert_eq!(
            outside.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn primary_file_failures_preserve_saved_data_and_completed_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("store.json");
        let mut store = Store::open(root.path()).unwrap();
        store.data_mut().active_profile = Some("previous".into());
        store.save().unwrap();
        let before = fs::read(&path).unwrap();
        store.data_mut().active_profile = Some("candidate".into());
        for stage in 1..=4 {
            let guard = crate::secure_write::inject_path_at(&path, stage);
            assert!(store.save().is_err());
            drop(guard);
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(store.snapshots().unwrap().len(), stage);
            for snapshot in store.snapshots().unwrap() {
                assert_eq!(fs::read(snapshot).unwrap(), before);
            }
            let visible = fs::read_dir(root.path())
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| {
                    let name = e.file_name();
                    name != LOCK_FILE_NAME
                        && name != crate::secret_store::KEY_FILE
                        && name != crate::secret_store::KEY_ID_FILE
                })
                .count();
            assert_eq!(visible, 2);
        }
        store.save().unwrap();
        assert_eq!(
            Store::open(root.path())
                .unwrap()
                .data()
                .active_profile
                .as_deref(),
            Some("candidate")
        );
    }

    #[test]
    fn future_schema_rejected() {
        let err = Store::load_str(r#"{"schema_version":99,"profiles":[],"overrides":[]}"#);
        assert!(matches!(err, Err(Error::SchemaTooNew { .. })));
    }

    /// #594 五场景：主文件损坏+有效快照 / 最新快照也坏+更早有效 / 全坏 /
    /// 无快照 / 权限与 IO 类错误。脱敏断言（只查来源与隔离文件名）。
    #[cfg(test)]
    mod recovery {
        use super::*;

        fn seed_snapshots(dir: &Path, contents: &[(&str, String)]) {
            let snap_dir = dir.join("snapshots");
            fs::create_dir_all(&snap_dir).unwrap();
            for (name, content) in contents {
                fs::write(snap_dir.join(name), content).unwrap();
            }
        }

        fn valid_schema_json(active: &str) -> String {
            format!(
                r#"{{"schema_version":2,"profiles":[{{"id":"{a}","name":"{a}","kind":"local"}}],"overrides":[],"active_profile":"{a}"}}"#,
                a = active
            )
        }

        #[test]
        fn corrupt_primary_with_valid_snapshot_recovers_newest() {
            let dir = tempfile::tempdir().unwrap();
            seed_snapshots(
                dir.path(),
                &[
                    ("store-100.json", valid_schema_json("older")),
                    ("store-200.json", valid_schema_json("newest")),
                ],
            );
            fs::write(dir.path().join("store.json"), "{broken").unwrap();

            let store = Store::open(dir.path()).unwrap();
            let report = store.recovery.as_ref().expect("must report recovery");
            assert_eq!(report.source, "snapshot:store-200.json", "倒序取最新有效");
            assert_eq!(store.data().active_profile.as_deref(), Some("newest"));
            // 损坏原件可追溯（隔离备份落盘）
            let quarantined = report.quarantined_as.as_ref().unwrap();
            assert!(dir.path().join(quarantined).is_file());
            // 恢复后的主文件与内存一致（下次启动不再走恢复）
            let reopened = Store::open(dir.path()).unwrap();
            assert!(reopened.recovery.is_none());
            assert_eq!(reopened.data().active_profile.as_deref(), Some("newest"));
        }

        #[test]
        fn newest_broken_snapshot_falls_back_to_older_valid_one() {
            let dir = tempfile::tempdir().unwrap();
            seed_snapshots(
                dir.path(),
                &[
                    ("store-100.json", valid_schema_json("older")),
                    ("store-200.json", "{broken-newest".to_string()),
                ],
            );
            fs::write(dir.path().join("store.json"), "{broken").unwrap();

            let store = Store::open(dir.path()).unwrap();
            let report = store.recovery.as_ref().unwrap();
            assert_eq!(report.source, "snapshot:store-100.json");
            assert_eq!(store.data().active_profile.as_deref(), Some("older"));
        }

        #[test]
        fn all_broken_falls_back_to_default_and_keeps_evidence() {
            let dir = tempfile::tempdir().unwrap();
            seed_snapshots(
                dir.path(),
                &[
                    ("store-100.json", "{bad-1".to_string()),
                    ("store-200.json", "{bad-2".to_string()),
                ],
            );
            fs::write(dir.path().join("store.json"), "{broken").unwrap();

            let store = Store::open(dir.path()).unwrap();
            let report = store.recovery.as_ref().unwrap();
            assert_eq!(report.source, "default");
            assert!(store.data().profiles.is_empty());
            // 原件与损坏快照都保留（可追溯、未自动清空成默认库覆盖）
            assert!(report.quarantined_as.is_some());
            assert!(dir
                .path()
                .join("snapshots")
                .join("store-100.json")
                .is_file());
        }

        #[test]
        fn no_snapshot_starts_from_default_with_report() {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("store.json"), "{broken").unwrap();

            let store = Store::open(dir.path()).unwrap();
            let report = store.recovery.as_ref().unwrap();
            assert_eq!(report.source, "default");
            assert!(report.quarantined_as.is_some());
        }

        /// IO/权限类错误（此处用「store.json 是目录」模拟读失败——文件
        /// 未损坏只是读不了）：不做恢复、明确暴露，不隔离不覆盖。
        #[test]
        fn io_error_kind_surfaces_instead_of_recovering() {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("store.json")).unwrap();
            seed_snapshots(
                dir.path(),
                &[("store-100.json", valid_schema_json("older"))],
            );

            let err = Store::open(dir.path()).unwrap_err();
            assert!(matches!(err, Error::Io(_)));
            // 快照未被消费或覆盖
            assert!(dir
                .path()
                .join("snapshots")
                .join("store-100.json")
                .is_file());
        }

        /// 未来 schema：显示升级/兼容信息，不自动降级写回。
        #[test]
        fn schema_too_new_surfaces_and_never_downgrades() {
            let dir = tempfile::tempdir().unwrap();
            fs::write(
                dir.path().join("store.json"),
                r#"{"schema_version":99,"profiles":[],"overrides":[]}"#,
            )
            .unwrap();
            seed_snapshots(
                dir.path(),
                &[("store-100.json", valid_schema_json("older"))],
            );

            let err = Store::open(dir.path()).unwrap_err();
            assert!(matches!(err, Error::SchemaTooNew { .. }));
            // 主文件原样保留（未被降级写回），快照未被消费
            assert!(dir.path().join("store.json").is_file());
            assert!(dir
                .path()
                .join("snapshots")
                .join("store-100.json")
                .is_file());
        }

        #[test]
        fn future_schema_with_unknown_fields_is_not_quarantined() {
            let dir = tempfile::tempdir().unwrap();
            let raw = r#"{"schema_version":99,"engine":{"engine":"future-engine"}}"#;
            fs::write(dir.path().join("store.json"), raw).unwrap();
            assert!(matches!(
                Store::open(dir.path()),
                Err(Error::SchemaTooNew { .. })
            ));
            assert_eq!(
                fs::read_to_string(dir.path().join("store.json")).unwrap(),
                raw
            );
        }

        #[test]
        fn future_snapshot_blocks_downgrade_and_preserves_primary() {
            let dir = tempfile::tempdir().unwrap();
            seed_snapshots(
                dir.path(),
                &[
                    (
                        "store-200.json",
                        r#"{"schema_version":99,"engine":{"engine":"future-engine"}}"#.into(),
                    ),
                    ("store-100.json", valid_schema_json("older")),
                ],
            );
            fs::write(dir.path().join("store.json"), "{broken").unwrap();
            assert!(matches!(
                Store::open(dir.path()),
                Err(Error::SchemaTooNew { .. })
            ));
            assert_eq!(
                fs::read_to_string(dir.path().join("store.json")).unwrap(),
                "{broken"
            );
        }

        #[test]
        fn recovery_report_does_not_include_invalid_field_values() {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("store.json"),
                r#"{"schema_version":2,"profiles":[],"overrides":[],"engine":{"engine":"PRIVATE-TOKEN"}}"#).unwrap();
            let store = Store::open(dir.path()).unwrap();
            let report = serde_json::to_string(&store.recovery).unwrap();
            assert!(!report.contains("PRIVATE-TOKEN"));
            assert_eq!(store.recovery.as_ref().unwrap().source, "default");
            assert!(Store::open(dir.path()).unwrap().recovery.is_none());
        }

        #[test]
        fn non_utf8_corruption_recovers_from_snapshot() {
            let dir = tempfile::tempdir().unwrap();
            seed_snapshots(
                dir.path(),
                &[("store-100.json", valid_schema_json("older"))],
            );
            fs::write(dir.path().join("store.json"), [0xff, 0xfe]).unwrap();
            let store = Store::open(dir.path()).unwrap();
            assert_eq!(store.data().active_profile.as_deref(), Some("older"));
            assert!(store.recovery.is_some());
        }

        #[test]
        fn unreadable_snapshot_is_not_treated_as_missing() {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("store.json"), "{broken").unwrap();
            fs::create_dir_all(dir.path().join("snapshots/store-200.json")).unwrap();
            assert!(matches!(Store::open(dir.path()), Err(Error::Io(_))));
            assert_eq!(
                fs::read_to_string(dir.path().join("store.json")).unwrap(),
                "{broken"
            );
        }

        /// 恢复写回失败（注入 rename 阶段）不破坏原件与快照；重启可重复恢复。
        #[test]
        fn recovery_write_failure_is_retryable_and_non_destructive() {
            let dir = tempfile::tempdir().unwrap();
            seed_snapshots(
                dir.path(),
                &[("store-100.json", valid_schema_json("older"))],
            );
            fs::write(dir.path().join("store.json"), "{broken").unwrap();

            let _inject = crate::secure_write::inject_at(4); // rename 阶段
            let result = Store::open(dir.path());
            drop(_inject);
            // 恢复写回失败 → Store::open 报错（不吞），数据仍在快照里
            assert!(result.is_err());
            let reopened = Store::open(dir.path()).unwrap();
            assert_eq!(reopened.data().active_profile.as_deref(), Some("older"));
            assert!(reopened.recovery.is_some());
            // 原件已被隔离（第一次尝试的正常行为），快照完好——重启可重复恢复
            assert!(dir
                .path()
                .join("snapshots")
                .join("store-100.json")
                .is_file());
        }

        #[test]
        fn snapshots_sort_numerically_across_digit_widths_and_rapid_saves() {
            let dir = tempfile::tempdir().unwrap();
            seed_snapshots(
                dir.path(),
                &[
                    ("store-99.json", valid_schema_json("ninety-nine")),
                    ("store-100.json", valid_schema_json("hundred")),
                ],
            );
            fs::write(dir.path().join("store.json"), "{broken").unwrap();
            let store = Store::open(dir.path()).unwrap();
            assert_eq!(store.data().active_profile.as_deref(), Some("hundred"));

            let mut store = Store::open(dir.path()).unwrap();
            for i in 0..6 {
                store.data_mut().active_profile = Some(format!("rapid-{i}"));
                store.save().unwrap();
            }
            let snaps = store.snapshots().unwrap();
            assert_eq!(snaps.len(), MAX_SNAPSHOTS);
            let timestamps: Vec<u128> =
                snaps.iter().filter_map(|p| snapshot_timestamp(p)).collect();
            assert!(timestamps.windows(2).all(|w| w[0] < w[1]));
        }

        #[test]
        fn quarantine_corrupt_deduplicates_existing_backup_names() {
            let dir = tempfile::tempdir().unwrap();
            let primary = dir.path().join("store.json");
            fs::write(&primary, "{bad-1").unwrap();
            let first = Store::quarantine_corrupt_at(&primary, 12345)
                .unwrap()
                .unwrap();
            fs::write(&primary, "{bad-2").unwrap();
            let second = Store::quarantine_corrupt_at(&primary, 12345)
                .unwrap()
                .unwrap();
            fs::write(&primary, "{bad-3").unwrap();
            let third = Store::quarantine_corrupt_at(&primary, 12345)
                .unwrap()
                .unwrap();
            assert_eq!(first, "store.json.corrupt-00000000000000012345");
            assert_eq!(second, "store.json.corrupt-00000000000000012345-1");
            assert_eq!(third, "store.json.corrupt-00000000000000012345-2");
            assert!(dir.path().join(&first).is_file());
            assert!(dir.path().join(&second).is_file());
            assert!(dir.path().join(&third).is_file());
        }

        #[cfg(unix)]
        #[test]
        fn open_rejects_symlinked_store_lock() {
            use std::os::unix::fs::{symlink, PermissionsExt};
            let root = tempfile::tempdir().unwrap();
            let outside = root.path().join("outside.txt");
            fs::write(&outside, b"keep-me").unwrap();
            fs::set_permissions(&outside, fs::Permissions::from_mode(0o644)).unwrap();
            let local = root.path().join("local");
            fs::create_dir(&local).unwrap();
            symlink(&outside, local.join(LOCK_FILE_NAME)).unwrap();
            assert!(Store::open(&local).is_err());
            assert_eq!(
                outside.metadata().unwrap().permissions().mode() & 0o777,
                0o644
            );
            assert_eq!(fs::read(&outside).unwrap(), b"keep-me");
        }

        #[test]
        fn store_lock_serializes_concurrent_acquisitions() {
            let dir = tempfile::tempdir().unwrap();
            let lock = StoreLock::acquire(dir.path()).unwrap();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
            let path = dir.path().to_path_buf();
            let handle = std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                let _second = StoreLock::acquire(&path).unwrap();
                acquired_tx.send(()).unwrap();
            });
            started_rx.recv().unwrap();
            assert!(matches!(
                acquired_rx.recv_timeout(std::time::Duration::from_millis(50)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            drop(lock);
            acquired_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            handle.join().unwrap();
        }
    }
}

#[cfg(test)]
mod transaction_tests {
    use super::*;

    fn profile(id: &str) -> crate::Profile {
        crate::Profile {
            id: id.into(),
            name: id.into(),
            kind: crate::ProfileKind::Local,
            url: None,
            content: "proxies: []".into(),
            update_interval_min: 0,
            override_ids: Vec::new(),
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        }
    }

    #[test]
    fn failed_import_preserves_active_profile_and_retry_has_no_ghosts() {
        for create_primary in [false, true] {
            let last_stage = if cfg!(unix) { 5 } else { 4 };
            for stage in 1..=last_stage {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("store.json");
                let mut store = Store::open(dir.path()).unwrap();
                if create_primary {
                    store.save().unwrap();
                }
                let before = serde_json::to_value(store.data()).unwrap();
                let injection = crate::secure_write::inject_path_at(&path, stage);
                assert!(store
                    .transaction(|data| data.add_profile(profile("failed")))
                    .is_err());
                drop(injection);
                assert_eq!(serde_json::to_value(store.data()).unwrap(), before);
                let disk = Store::open(dir.path()).unwrap();
                assert_eq!(serde_json::to_value(disk.data()).unwrap(), before);

                store
                    .transaction(|data| data.add_profile(profile("retry")))
                    .unwrap();
                assert_eq!(store.data().profiles.len(), 1);
                assert_eq!(store.data().active_profile.as_deref(), Some("retry"));
                assert!(store.data().profile("failed").is_none());
                assert_eq!(
                    serde_json::to_value(Store::open(dir.path()).unwrap().data()).unwrap(),
                    serde_json::to_value(store.data()).unwrap()
                );
            }
        }
    }

    #[test]
    fn mutation_error_never_publishes_partial_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let result: std::result::Result<(), String> = store.transaction(|data| {
            data.add_profile(profile("partial"))?;
            Err("validation failed".into())
        });
        assert!(result.is_err());
        assert!(store.data().profiles.is_empty());
        assert!(!dir.path().join("store.json").exists());
    }

    #[test]
    fn plaintext_store_loads_then_rewrites_sealed() {
        let dir = tempfile::tempdir().unwrap();
        let raw = r#"{"schema_version":2,"profiles":[{"id":"p1","name":"p1","kind":"remote","url":"https://example.invalid/sub?token=legacy-secret","content":"proxies:\n- name: n\n  type: ss\n  password: node-secret"}],"overrides":[],"active_profile":"p1"}"#;
        fs::write(dir.path().join("store.json"), raw).unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.data().active_profile.as_deref(), Some("p1"));
        assert_eq!(
            store.data().profiles[0].url.as_deref(),
            Some("https://example.invalid/sub?token=legacy-secret")
        );
        let sealed = fs::read(dir.path().join("store.json")).unwrap();
        assert!(crate::secret_store::is_sealed(&sealed));
        assert!(!sealed
            .windows(b"legacy-secret".len())
            .any(|window| window == b"legacy-secret"));
        assert!(!sealed
            .windows(b"node-secret".len())
            .any(|window| window == b"node-secret"));
        let reopened = Store::open(dir.path()).unwrap();
        assert_eq!(
            reopened.data().profiles[0].url.as_deref(),
            Some("https://example.invalid/sub?token=legacy-secret")
        );
    }

    #[test]
    fn sealed_round_trip_keeps_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.data_mut().profiles.push(crate::model::Profile {
            id: "p1".into(),
            name: "p1".into(),
            kind: crate::ProfileKind::Remote,
            url: Some("https://example.invalid/sub?token=round-trip-secret".into()),
            content: "password: node-round-trip".into(),
            update_interval_min: 0,
            override_ids: Vec::new(),
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        });
        store.data_mut().active_profile = Some("p1".into());
        store.save().unwrap();
        let sealed = fs::read(dir.path().join("store.json")).unwrap();
        assert!(crate::secret_store::is_sealed(&sealed));
        assert!(!sealed
            .windows(b"round-trip-secret".len())
            .any(|window| window == b"round-trip-secret"));
        let reopened = Store::open(dir.path()).unwrap();
        assert_eq!(
            reopened.data().profiles[0].url.as_deref(),
            Some("https://example.invalid/sub?token=round-trip-secret")
        );
        assert!(reopened.data().profiles[0]
            .content
            .contains("node-round-trip"));
    }

    #[test]
    fn decrypt_failure_does_not_wipe_or_replace_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.data_mut().active_profile = Some("keep-me".into());
        store.save().unwrap();
        let path = dir.path().join("store.json");
        let mut sealed = fs::read(&path).unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 0xff;
        fs::write(&path, &sealed).unwrap();
        let before = fs::read(&path).unwrap();
        let err = Store::open(dir.path()).unwrap_err();
        assert!(matches!(err, Error::Secret(_)));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(dir.path().read_dir().unwrap().flatten().all(|entry| !entry
            .file_name()
            .to_string_lossy()
            .starts_with("store.json.corrupt-")));
    }

    #[test]
    fn missing_key_does_not_wipe_store_or_generate_replacement_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        store.data_mut().active_profile = Some("keep-me".into());
        store.save().unwrap();
        let path = dir.path().join("store.json");
        let before = fs::read(&path).unwrap();
        let key_file = dir.path().join(crate::secret_store::KEY_FILE);
        if key_file.exists() {
            fs::remove_file(&key_file).unwrap();
        }
        let err = Store::open(dir.path()).unwrap_err();
        assert!(matches!(err, Error::Secret(_)));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!key_file.exists());
    }

    #[test]
    fn legacy_v1_sealed_store_loads_and_upgrades_to_v2_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let plain = br#"{"schema_version":2,"profiles":[{"id":"p1","name":"p1","kind":"remote","url":"https://example.invalid/sub?token=v1-secret","content":"password: x"}],"overrides":[],"active_profile":"p1"}"#;
        let legacy = crate::secret_store::seal_v1_for_tests(dir.path(), plain).unwrap();
        assert!(crate::secret_store::is_sealed(&legacy));
        assert!(!crate::secret_store::is_sealed_v2(&legacy));
        crate::secure_write::write_private_atomic(&dir.path().join("store.json"), &legacy).unwrap();

        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(store.data().active_profile.as_deref(), Some("p1"));
        assert_eq!(
            store.data().profiles[0].url.as_deref(),
            Some("https://example.invalid/sub?token=v1-secret")
        );
        store.save().unwrap();
        let upgraded = fs::read(dir.path().join("store.json")).unwrap();
        assert!(crate::secret_store::is_sealed_v2(&upgraded));
        let reopened = Store::open(dir.path()).unwrap();
        assert_eq!(
            reopened.data().profiles[0].url.as_deref(),
            Some("https://example.invalid/sub?token=v1-secret")
        );
        // Plaintext downgrade is rejected by strict load_protected / decode.
        assert!(matches!(
            Store::load_protected(dir.path(), plain),
            Err(Error::Secret(_))
        ));
    }

    #[test]
    fn override_bindings_and_preferences_roll_back_together() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        let mut store = Store::open(dir.path()).unwrap();
        store
            .transaction(|data| data.add_profile(profile("active")))
            .unwrap();
        let before = serde_json::to_value(store.data()).unwrap();
        let injection = crate::secure_write::inject_path_at(&path, 4);
        let result = store.transaction(|data| {
            data.overrides.push(crate::OverrideDef {
                id: "override".into(),
                name: "test".into(),
                kind: crate::OverrideKind::Merge,
                content: "{}".into(),
                enabled: true,
                last_error: None,
            });
            data.profiles[0].override_ids.push("override".into());
            data.ui.lang = "en".into();
            data.logs.save_enabled = !data.logs.save_enabled;
            data.update.auto_check = !data.update.auto_check;
            Ok(())
        });
        drop(injection);
        assert!(result.is_err());
        assert_eq!(serde_json::to_value(store.data()).unwrap(), before);
        assert_eq!(
            serde_json::to_value(Store::open(dir.path()).unwrap().data()).unwrap(),
            before
        );
    }
}
