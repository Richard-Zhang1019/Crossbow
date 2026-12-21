# Security Audit Report — Issue #855

- **Scope**: Linux TUN cleanup journal (`/run/crossbow-tun/network.json`) trust boundary, plus previously unaudited Rust modules listed in [#855](https://github.com/Richard-Zhang1019/Crossbow/issues/855):
  - `apps/service/src/linux_network.rs`
  - `apps/service/src/linux_resources.rs` (and `apps/service/src/linux.rs` lifecycle context)
  - `apps/service/src/core_process.rs`
  - `apps/desktop/src-tauri/src/network/tun_windows.rs`
  - `apps/desktop/src-tauri/src/lifecycle/authorization.rs`
  - `apps/desktop/src-tauri/src/commands/*` (16 files)
- **Baseline**: `origin/main` (`b38d770e`, v0.16.2)

## 1. Linux TUN Cleanup Journal (`/run/crossbow-tun/network.json`)

### Trust Boundary
`apps/service/src/linux.rs` starts `crossbow-tun.service` via `systemd-run` with `User={owner}`, `RuntimeDirectory=crossbow-tun`, `RuntimeDirectoryMode=0700`, `AmbientCapabilities=CAP_NET_ADMIN`, `CapabilityBoundingSet=CAP_NET_ADMIN`, and `ExecStopPost=/usr/lib/crossbow/crossbow-service --cleanup`. Because `/run/crossbow-tun` is owned by the desktop user (`{owner}`), an unprivileged same-UID process (which does **not** hold `CAP_NET_ADMIN`) can modify or replace `/run/crossbow-tun/network.json` before `ExecStopPost` runs with `CAP_NET_ADMIN`.

### Existing Mitigations Verified
- `Journal::decode` enforces `version ∈ {1, 2}`, `uid == geteuid()`, `ifindex > 0`, `resources.len() <= 256`, no duplicate resources, and strict canonical round-trip parsing via `Resource::parse`.
- `Resource::args("del")` never emits `flush` and restricts every delete operation to Crossbow's reserved tables (`TABLE = 20220`, `WIREGUARD_TABLE = 20221`), reserved protocol (`PROTOCOL = 242`), hardcoded TUN device (`Crossbow`), and validated WireGuard device/CIDR tokens.
- Before each delete, `Resource::exists()` queries the kernel via `ip -N -j` and requires an exact match on table, `protocol == 242`, and whitelisted JSON fields; duplicate matches abort cleanup.
- Therefore, a tampered `network.json` **cannot** induce deletion of arbitrary `main`-table routes, non-242 routes/rules, or non-Crossbow interfaces.

### Concrete Gaps Found & Fixed in This PR
1. **FIFO / Non-regular file & permission check missing on journal read (P2 — Fixed)**:
   - Previously `cleanup()` opened `network.json` with `O_NOFOLLOW` only, without `O_NONBLOCK` or `fstat` checks. A same-UID attacker could replace `network.json` with a FIFO (`mkfifo`), stalling `ExecStopPost` until `TimeoutStopSec=10` killed cleanup and leaving TUN/routes behind.
   - **Fix**: Added `read_private_journal()` opening with `O_NOFOLLOW | O_NONBLOCK` and verifying `meta.is_file() && meta.uid() == uid() && meta.mode() & 0o077 == 0` plus the 64 KiB cap. Also hardened `write_private()` (used by `Journal::save()` for `network.json.tmp` during `cleanup()`) with `O_NOFOLLOW | O_NONBLOCK`, and updated `cleanup()` to propagate non-`NotFound` `symlink_metadata` errors for `RUNTIME`, `JOURNAL`, and `SESSION`.
2. **Interface kind cross-check during cleanup (P3 — Fixed)**:
   - Previously `cleanup()` checked `interface_index` by `ifname` + `ifindex` without verifying `linkinfo.info_kind` (`"tun"` for `Crossbow`, `"wireguard"` for WireGuard coexistence routes).
   - **Fix**: Added `tun_device_index()` and `wireguard_interface_index()` in `linux_network.rs` checking `linkinfo.info_kind`, aligned `Session::start()` and `wireguard_plan()` to use them, and hardened `ip()` with `.env_clear()` (matching `wg_output()`).
3. **Strict schema checks in `Journal::decode` (P3 — Fixed)**:
   - Added top-level JSON object key whitelist (`version`, `uid`, `ifindex`, `resources`, `pending`) and rejected `pending` duplicating an entry in `resources`.
4. **Missing end-to-end cleanup tests for tampered journals (Fixed)**:
   - Extracted `cleanup_journal_with(...)` and added unit tests in `apps/service/src/linux_tests.rs` covering symlinks, FIFOs, loose permissions, oversize files, injected JSON fields, duplicate `pending`, mismatched `ifindex`, non-WireGuard interfaces, foreign kernel routes, and existing `pending` fail-closed behavior.

### Residual Architectural Note
- While a same-UID attacker can no longer stall `ExecStopPost` via FIFO or delete foreign routes/interfaces, they can still corrupt `network.json` to trigger a fail-closed abort (denial of automatic cleanup) or forge valid Crossbow-owned resource IDs targeting Crossbow's own `proto 242` entries in tables `20220`/`20221`. Eliminating same-UID write access entirely would require moving the journal to a root-owned directory or signing it with a root-held key (separate architectural change if stronger same-UID isolation is required).

## 2. Unaudited Modules Audit Summary

| Target | `unsafe` Review | `unwrap`/`expect`/Panic Paths | Path / Arg Injection & Rollback | Result |
| --- | --- | --- | --- | --- |
| `apps/service/src/linux_network.rs` | 3 blocks in `proxy_exited()` (`SYS_pidfd_open`, `OwnedFd::from_raw_fd`, `libc::poll`): fd `< 0` checked before wrapping, `OwnedFd` guarantees close, `pollfd` pointer valid. | 0 non-test `unwrap`/`expect`/`panic!` (`deny(clippy::unwrap_used, clippy::expect_used)` enforced at crate root). | `read_rp_filter` validates single procfs component; `wg_output` validates `valid_wireguard_device` + `env_clear()`; `ip()` hardened with `env_clear()` in this PR. | Pass (hardened) |
| `apps/service/src/linux_resources.rs` | 0 `unsafe` blocks. | 0 non-test `unwrap`/`expect`/`panic!`. | Hardened journal open (`O_NOFOLLOW \| O_NONBLOCK` + `fstat`), strict schema validation, `info_kind` cross-check, and tampered-journal unit tests. | Fixed in PR |
| `apps/service/src/core_process.rs` | 0 `unsafe` blocks. | 0 non-test `unwrap`/`expect`/`panic!`. | `core_path()` accepts only local absolute drive / `VerbatimDisk` paths; rejects `..`, UNC, `\\.\pipe\`, `\\?\GLOBALROOT\`; strips `SAFE_PATHS` / `SKIP_SAFE_PATH_CHECK`. | Pass |
| `apps/desktop/src-tauri/src/network/tun_windows.rs` | 4 blocks (`GetBestInterface`, `mem::zeroed::<MIB_IF_ROW2>()`, `ConvertInterfaceAliasToLuid`, `GetIfEntry2Ex`): NUL-terminated UTF-16 buffer stays alive, POD struct, Win32 status checked. | 0 non-test `unwrap`/`expect`/`panic!`; all mutex locks recover poison via `unwrap_or_else(PoisonError::into_inner)`. | Serialized via `state.core_op`; failures roll back `tun_enable`, previous core, and `sysproxy`. | Pass |
| `apps/desktop/src-tauri/src/lifecycle/authorization.rs` | 0 `unsafe` blocks. | 0 non-test `unwrap`/`expect`/`panic!`. | `BackgroundGuard` is `!Send` (`PhantomData<Rc<()>>`) and restores thread-local `INTERACTIVE` in `Drop` even on unwind; `spawn_background` enforces non-interactive guard. | Pass |
| `apps/desktop/src-tauri/src/commands/*` (16 files) | 0 `unsafe` blocks. | 0 non-test `unwrap`/`expect`/`panic!` across all 15 production command modules (`threading.rs` is `#[cfg(test)]`). | `profiles.rs` enforces 8 MiB regular-file UTF-8 reads (`read_bounded_regular_file`); `takeover.rs` & `profiles.rs` roll back `sysproxy`/`proxy_bypass` on failure; `threading.rs` statically guards async `spawn_blocking` isolation. | Pass |

No P0/P1 vulnerabilities requiring separate urgent issues were identified in the unaudited modules.
