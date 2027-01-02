//! Authorized caller identity parsing and verification for the Linux TUN control socket.
//! Kept free of Linux syscalls so identity rules are unit-tested on every OS.

use std::path::Path;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const ENV_CALLER_PID: &str = "CROSSBOW_CALLER_PID";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const ENV_CALLER_STARTTIME: &str = "CROSSBOW_CALLER_STARTTIME";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const ENV_CALLER_EXE_DEV: &str = "CROSSBOW_CALLER_EXE_DEV";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const ENV_CALLER_EXE_INO: &str = "CROSSBOW_CALLER_EXE_INO";

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const ERR_OTHER_USER: &str = "service belongs to another user";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const ERR_UNAUTHORIZED_CALLER: &str =
    "only the authorized Crossbow desktop process may use this service";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct AuthorizedCaller {
    pub uid: u32,
    pub pid: u32,
    pub starttime: u64,
    pub exe_dev: u64,
    pub exe_ino: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct PeerIdentity {
    pub uid: u32,
    pub pid: u32,
    pub starttime: u64,
    pub exe_dev: u64,
    pub exe_ino: u64,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl AuthorizedCaller {
    pub fn from_env_with<F>(uid: u32, mut get: F) -> Result<Self, String>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let mut parse_u64 = |key: &str| -> Result<u64, String> {
            let raw = get(key).ok_or_else(|| format!("missing {key}"))?;
            raw.parse::<u64>().map_err(|_| format!("invalid {key}"))
        };
        let pid_u64 = parse_u64(ENV_CALLER_PID)?;
        let pid = u32::try_from(pid_u64).map_err(|_| format!("invalid {ENV_CALLER_PID}"))?;
        if pid <= 1 {
            return Err("invalid authorized caller pid".into());
        }
        let starttime = parse_u64(ENV_CALLER_STARTTIME)?;
        if starttime == 0 {
            return Err("invalid authorized caller starttime".into());
        }
        let exe_dev = parse_u64(ENV_CALLER_EXE_DEV)?;
        let exe_ino = parse_u64(ENV_CALLER_EXE_INO)?;
        if exe_ino == 0 {
            return Err("invalid authorized caller exe inode".into());
        }
        Ok(Self {
            uid,
            pid,
            starttime,
            exe_dev,
            exe_ino,
        })
    }

    pub fn verify_ucred(&self, peer_uid: u32, peer_pid: i32) -> Result<u32, &'static str> {
        if peer_uid != self.uid {
            return Err(ERR_OTHER_USER);
        }
        if peer_pid <= 1 || peer_pid as u32 != self.pid {
            return Err(ERR_UNAUTHORIZED_CALLER);
        }
        Ok(peer_pid as u32)
    }

    pub fn verify_identity(&self, peer: &PeerIdentity) -> Result<(), &'static str> {
        if peer.uid != self.uid {
            return Err(ERR_OTHER_USER);
        }
        if peer.pid != self.pid
            || peer.starttime != self.starttime
            || peer.exe_dev != self.exe_dev
            || peer.exe_ino != self.exe_ino
        {
            return Err(ERR_UNAUTHORIZED_CALLER);
        }
        Ok(())
    }
}

/// Parses `/proc/<pid>/stat`, returning `(ppid, starttime)` (fields 4 and 22).
/// Handles `comm` names containing spaces or parentheses via `rfind(')')`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_proc_stat(stat: &str) -> Result<(u32, u64), String> {
    let close = stat.rfind(')').ok_or("malformed /proc stat")?;
    let tail = stat.get(close + 1..).ok_or("malformed /proc stat")?;
    let fields: Vec<&str> = tail.split_ascii_whitespace().collect();
    // Tail starts at field 3 (state); ppid is field 4 (index 1), starttime is field 22 (index 19).
    let ppid = fields
        .get(1)
        .ok_or("missing ppid in /proc stat")?
        .parse::<u32>()
        .map_err(|_| "invalid ppid in /proc stat")?;
    let starttime = fields
        .get(19)
        .ok_or("missing starttime in /proc stat")?
        .parse::<u64>()
        .map_err(|_| "invalid starttime in /proc stat")?;
    if starttime == 0 {
        return Err("invalid zero starttime in /proc stat".into());
    }
    Ok((ppid, starttime))
}

/// Parses `(real_uid, effective_uid)` from the `Uid:` line of `/proc/<pid>/status`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_proc_status_uids(status: &str) -> Result<(u32, u32), String> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut parts = rest.split_ascii_whitespace();
            let ruid = parts
                .next()
                .ok_or("missing real uid in /proc status")?
                .parse::<u32>()
                .map_err(|_| "invalid real uid in /proc status")?;
            let euid = parts
                .next()
                .ok_or("missing effective uid in /proc status")?
                .parse::<u32>()
                .map_err(|_| "invalid effective uid in /proc status")?;
            return Ok((ruid, euid));
        }
    }
    Err("missing Uid line in /proc status".into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct CallerExeInfo {
    pub path: std::path::PathBuf,
    pub uid: u32,
    pub mode: u32,
    pub is_file: bool,
    pub nlink: u64,
    pub dev: u64,
    pub ino: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct InstalledDesktopExe {
    pub dev: u64,
    pub ino: u64,
}

/// Validates the authorizing caller's executable against basic tamper guards.
/// When a root-owned installed desktop binary exists at `/usr/lib/crossbow/crossbow-desktop`,
/// strictly pins the caller to that exact `(dev, ino)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn validate_caller_exe(
    owner_uid: u32,
    exe: &CallerExeInfo,
    installed_desktop: Option<InstalledDesktopExe>,
) -> Result<(), String> {
    if !exe.is_file || exe.nlink == 0 {
        return Err("授权调用程序必须是已落盘的普通文件".into());
    }
    if exe.mode & 0o111 == 0 {
        return Err("授权调用程序必须具有可执行权限".into());
    }
    if exe.mode & 0o022 != 0 {
        return Err("授权调用程序不能被同组或其他用户写入".into());
    }
    let path_str = exe.path.to_string_lossy();
    if path_str.ends_with(" (deleted)")
        || path_str.starts_with("memfd:")
        || ["/tmp/", "/var/tmp/", "/dev/shm/", "/run/shm/"]
            .iter()
            .any(|prefix| path_str.starts_with(prefix))
    {
        return Err("拒绝来自临时目录或已删除/内存文件的授权请求".into());
    }
    if exe.uid != 0 && exe.uid != owner_uid {
        return Err("授权调用程序属主异常".into());
    }
    if let Some(installed) = installed_desktop {
        if exe.uid != 0 || exe.dev != installed.dev || exe.ino != installed.ino {
            return Err("授权调用程序必须是已安装的 Crossbow 桌面程序".into());
        }
    }
    Ok(())
}

/// Resolves the Polkit-authorized caller PID from `--authorize`.
/// Standard `pkexec` uses `execv` so `immediate_ppid` is directly owned by `owner_uid`.
/// If a parent wrapper left a root `pkexec` process in between, walks one hop to its parent.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn resolve_caller_pid_with<FUid, FExe, FPpid>(
    owner_uid: u32,
    immediate_ppid: u32,
    pkexec_exe: &Path,
    mut read_uids: FUid,
    mut read_exe: FExe,
    mut read_ppid: FPpid,
) -> Result<u32, String>
where
    FUid: FnMut(u32) -> Result<(u32, u32), String>,
    FExe: FnMut(u32) -> Result<std::path::PathBuf, String>,
    FPpid: FnMut(u32) -> Result<u32, String>,
{
    if immediate_ppid <= 1 {
        return Err("无法确认发起授权的桌面进程身份".into());
    }
    let (ruid, euid) = read_uids(immediate_ppid)?;
    if ruid == owner_uid && euid == owner_uid {
        return Ok(immediate_ppid);
    }
    if euid == 0 && read_exe(immediate_ppid)? == pkexec_exe {
        let gp = read_ppid(immediate_ppid)?;
        if gp > 1 {
            let (gp_ruid, gp_euid) = read_uids(gp)?;
            if gp_ruid == owner_uid && gp_euid == owner_uid {
                return Ok(gp);
            }
        }
    }
    Err("无法确认发起授权的桌面进程身份".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn sample_stat(pid: u32, comm: &str, ppid: u32, starttime: u64) -> String {
        // Fields 3..=22 (20 tokens): state, ppid, then 17 zeros, then starttime.
        let mut fields = vec!["S".to_string(), ppid.to_string()];
        fields.extend(std::iter::repeat_n("0".to_string(), 17));
        fields.push(starttime.to_string());
        fields.extend(std::iter::repeat_n("0".to_string(), 4));
        format!("{pid} ({comm}) {}", fields.join(" "))
    }

    fn base_caller() -> AuthorizedCaller {
        AuthorizedCaller {
            uid: 1000,
            pid: 4242,
            starttime: 987654,
            exe_dev: 2050,
            exe_ino: 123456,
        }
    }

    #[test]
    fn parses_proc_stat_with_spaces_and_nested_parens_in_comm() {
        let normal = sample_stat(4242, "crossbow-desktop", 100, 987654);
        assert_eq!(parse_proc_stat(&normal).unwrap(), (100, 987654));

        let tricky = sample_stat(4242, "crossbow (desktop) 1", 200, 555666);
        assert_eq!(parse_proc_stat(&tricky).unwrap(), (200, 555666));

        let zero_start = sample_stat(4242, "crossbow", 200, 0);
        assert!(parse_proc_stat(&zero_start).is_err());
        assert!(parse_proc_stat("4242 no-parens S 1").is_err());
        assert!(parse_proc_stat("4242 (short) S 1").is_err());
    }

    #[test]
    fn parses_proc_status_uids_and_rejects_malformed() {
        let status = "Name:\tcrossbow\nState:\tS (sleeping)\nUid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_proc_status_uids(status).unwrap(), (1000, 1000));
        assert!(parse_proc_status_uids("Name:\tcrossbow\n").is_err());
        assert!(parse_proc_status_uids("Uid:\t1000\n").is_err());
        assert!(parse_proc_status_uids("Uid:\troot\t0\n").is_err());
    }

    #[test]
    fn loads_authorized_caller_from_env_fail_closed() {
        let mut env = HashMap::from([
            (ENV_CALLER_PID, "4242".to_string()),
            (ENV_CALLER_STARTTIME, "987654".to_string()),
            (ENV_CALLER_EXE_DEV, "2050".to_string()),
            (ENV_CALLER_EXE_INO, "123456".to_string()),
        ]);
        let caller = AuthorizedCaller::from_env_with(1000, |k| env.get(k).cloned()).unwrap();
        assert_eq!(caller, base_caller());

        for missing in [
            ENV_CALLER_PID,
            ENV_CALLER_STARTTIME,
            ENV_CALLER_EXE_DEV,
            ENV_CALLER_EXE_INO,
        ] {
            let mut copy = env.clone();
            copy.remove(missing);
            assert!(
                AuthorizedCaller::from_env_with(1000, |k| copy.get(k).cloned()).is_err(),
                "expected missing {missing} to fail"
            );
        }

        for (key, bad) in [
            (ENV_CALLER_PID, "0"),
            (ENV_CALLER_PID, "1"),
            (ENV_CALLER_PID, "abc"),
            (ENV_CALLER_STARTTIME, "0"),
            (ENV_CALLER_EXE_INO, "0"),
            (ENV_CALLER_EXE_DEV, "not-a-number"),
        ] {
            env.insert(key, bad.to_string());
            assert!(
                AuthorizedCaller::from_env_with(1000, |k| env.get(k).cloned()).is_err(),
                "expected {key}={bad} to fail"
            );
            env.insert(
                key,
                match key {
                    ENV_CALLER_PID => "4242",
                    ENV_CALLER_STARTTIME => "987654",
                    ENV_CALLER_EXE_DEV => "2050",
                    _ => "123456",
                }
                .to_string(),
            );
        }
    }

    #[test]
    fn verifies_ucred_and_full_peer_identity() {
        let caller = base_caller();
        assert_eq!(caller.verify_ucred(1000, 4242), Ok(4242));
        assert_eq!(caller.verify_ucred(1001, 4242), Err(ERR_OTHER_USER));
        assert_eq!(
            caller.verify_ucred(1000, 4243),
            Err(ERR_UNAUTHORIZED_CALLER)
        );
        assert_eq!(caller.verify_ucred(1000, 0), Err(ERR_UNAUTHORIZED_CALLER));
        assert_eq!(caller.verify_ucred(1000, 1), Err(ERR_UNAUTHORIZED_CALLER));

        let matching = PeerIdentity {
            uid: 1000,
            pid: 4242,
            starttime: 987654,
            exe_dev: 2050,
            exe_ino: 123456,
        };
        assert!(caller.verify_identity(&matching).is_ok());
        assert_eq!(
            caller.verify_identity(&PeerIdentity {
                uid: 1001,
                ..matching
            }),
            Err(ERR_OTHER_USER)
        );
        assert_eq!(
            caller.verify_identity(&PeerIdentity {
                pid: 4243,
                ..matching
            }),
            Err(ERR_UNAUTHORIZED_CALLER)
        );
        assert_eq!(
            caller.verify_identity(&PeerIdentity {
                starttime: 987655,
                ..matching
            }),
            Err(ERR_UNAUTHORIZED_CALLER)
        );
        assert_eq!(
            caller.verify_identity(&PeerIdentity {
                exe_dev: 2051,
                ..matching
            }),
            Err(ERR_UNAUTHORIZED_CALLER)
        );
        assert_eq!(
            caller.verify_identity(&PeerIdentity {
                exe_ino: 999999,
                ..matching
            }),
            Err(ERR_UNAUTHORIZED_CALLER)
        );
    }

    #[test]
    fn resolves_direct_and_one_hop_pkexec_caller_and_rejects_invalid_parents() {
        let pkexec = Path::new("/usr/bin/pkexec");

        // Direct execv: ppid is already owned by PKEXEC_UID.
        let pid = resolve_caller_pid_with(
            1000,
            4242,
            pkexec,
            |_| Ok((1000, 1000)),
            |_| panic!("must not inspect exe when parent already matches owner"),
            |_| panic!("must not walk grandparent when parent already matches owner"),
        )
        .unwrap();
        assert_eq!(pid, 4242);

        // One-hop root pkexec -> grandparent owned by PKEXEC_UID.
        let pid = resolve_caller_pid_with(
            1000,
            3000,
            pkexec,
            |p| {
                if p == 3000 {
                    Ok((1000, 0))
                } else {
                    Ok((1000, 1000))
                }
            },
            |p| {
                assert_eq!(p, 3000);
                Ok(PathBuf::from("/usr/bin/pkexec"))
            },
            |p| {
                assert_eq!(p, 3000);
                Ok(4242)
            },
        )
        .unwrap();
        assert_eq!(pid, 4242);

        // Wrong UID parent rejected.
        assert!(resolve_caller_pid_with(
            1000,
            4242,
            pkexec,
            |_| Ok((1001, 1001)),
            |_| Ok(PathBuf::from("/usr/bin/pkexec")),
            |_| Ok(999),
        )
        .is_err());

        // Non-pkexec root parent rejected.
        assert!(resolve_caller_pid_with(
            1000,
            3000,
            pkexec,
            |_| Ok((0, 0)),
            |_| Ok(PathBuf::from("/usr/bin/sudo")),
            |_| Ok(4242),
        )
        .is_err());

        // Reparented to PID 1 rejected.
        assert!(resolve_caller_pid_with(
            1000,
            1,
            pkexec,
            |_| Ok((1000, 1000)),
            |_| Ok(PathBuf::from("/usr/bin/pkexec")),
            |_| Ok(4242),
        )
        .is_err());
        assert!(resolve_caller_pid_with(
            1000,
            3000,
            pkexec,
            |p| if p == 3000 {
                Ok((1000, 0))
            } else {
                Ok((1000, 1000))
            },
            |_| Ok(PathBuf::from("/usr/bin/pkexec")),
            |_| Ok(1),
        )
        .is_err());
    }

    #[test]
    fn validates_caller_executable_policy_and_installed_desktop_pin() {
        let base = CallerExeInfo {
            path: PathBuf::from("/usr/lib/crossbow/crossbow-desktop"),
            uid: 0,
            mode: 0o755,
            is_file: true,
            nlink: 1,
            dev: 2050,
            ino: 123456,
        };
        let pin = InstalledDesktopExe {
            dev: 2050,
            ino: 123456,
        };

        assert!(validate_caller_exe(1000, &base, Some(pin)).is_ok());
        assert!(validate_caller_exe(1000, &base, None).is_ok());

        // Portable tarball user-owned non-writable exe allowed only when no root desktop pin exists.
        let portable = CallerExeInfo {
            path: PathBuf::from("/home/user/Crossbow/crossbow-desktop"),
            uid: 1000,
            ..base.clone()
        };
        assert!(validate_caller_exe(1000, &portable, None).is_ok());
        assert!(validate_caller_exe(1000, &portable, Some(pin)).is_err());

        // Mismatched root binary rejected when installed desktop pin exists.
        let other_root = CallerExeInfo {
            ino: 999,
            ..base.clone()
        };
        assert!(validate_caller_exe(1000, &other_root, Some(pin)).is_err());

        for bad in [
            CallerExeInfo {
                is_file: false,
                ..base.clone()
            },
            CallerExeInfo {
                nlink: 0,
                ..base.clone()
            },
            CallerExeInfo {
                mode: 0o644,
                ..base.clone()
            },
            CallerExeInfo {
                mode: 0o775,
                ..base.clone()
            },
            CallerExeInfo {
                mode: 0o757,
                ..base.clone()
            },
            CallerExeInfo {
                uid: 1001,
                ..base.clone()
            },
            CallerExeInfo {
                path: PathBuf::from("/tmp/evil"),
                ..base.clone()
            },
            CallerExeInfo {
                path: PathBuf::from("/var/tmp/evil"),
                ..base.clone()
            },
            CallerExeInfo {
                path: PathBuf::from("/dev/shm/evil"),
                ..base.clone()
            },
            CallerExeInfo {
                path: PathBuf::from("/usr/bin/app (deleted)"),
                ..base.clone()
            },
            CallerExeInfo {
                path: PathBuf::from("memfd:evil"),
                ..base.clone()
            },
        ] {
            assert!(
                validate_caller_exe(1000, &bad, None).is_err(),
                "expected reject for {bad:?}"
            );
        }
    }
}
