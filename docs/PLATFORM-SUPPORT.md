# Platform Support Matrix / 平台支持矩阵

This document is the single source of truth for Crossbow platform support tiers, system requirements, known limitations, and the graduation criteria required before Linux can move from **Experimental** to **Stable**.

本文档是 Crossbow 各平台支持级别、系统要求、已知限制以及 Linux 从 **实验版** 升级为 **稳定版** 出口标准的唯一权威说明。

---

<a id="support-tiers"></a>
## 1. Support Tiers / 支持级别定义

| Tier / 级别 | Definition (EN) | 说明（中文） | Platforms / 平台 |
| --- | --- | --- | --- |
| **Stable / 稳定版** | Formal release artifacts published with automated CI and release verification. System proxy, TUN mode, dual cores (`mihomo` / `sing-box`), and in-app updates are supported. | 提供经 CI 与发布流程校验的正式安装包；支持系统代理、TUN 模式、双内核切换（`mihomo` / `sing-box`）与应用内更新。 | macOS (Apple Silicon), Windows (x64) |
| **Experimental / 实验版** | Community-oriented preview archive with partial desktop integration. Manual extraction and manual updates are required; not recommended for users expecting out-of-the-box system integration. | 面向测试者与社区的预览归档包，桌面集成尚未完整；需手动解压与更新，不建议期望开箱即用的普通用户使用。 | Linux (x86_64) |
| **In development / 开发中** | Internal and physical-device testing only. Not publicly distributed yet. | 仅限内部与真机开发验证，尚未公开分发。 | iOS (arm64) |

---

<a id="platform-matrix"></a>
## 2. Platform Support Matrix / 平台支持矩阵

| Capability / 能力 | macOS (`aarch64`) | Windows (`x64`) | Linux (`x86_64`) | iOS (`arm64`) |
| --- | --- | --- | --- | --- |
| **Support tier / 支持级别** | **Stable / 稳定版** | **Stable / 稳定版** | **Experimental / 实验版** | **In development / 开发中** |
| **Architecture / 架构** | Apple Silicon (`aarch64`) | `x64` | `x86_64` | `arm64` |
| **Minimum OS / 最低系统** | macOS 13.0 (Ventura)+ | Windows 10 / 11 x64 | Ubuntu 24.04 / `glibc 2.39+` baseline | iOS 17+ |
| **Distribution / 分发形式** | DMG (Developer ID signed & notarized) | NSIS EXE (optional Authenticode signing) | `TAR.GZ` archive (no AppImage / DEB / RPM) | Not publicly distributed yet |
| **System proxy / 系统代理** | Yes (automatic snapshot & restore) | Yes (automatic snapshot & restore) | No (manual explicit HTTP/SOCKS only) | N/A |
| **TUN mode / TUN 模式** | Yes (first-time admin authorization) | Yes (bundled `CrossbowService`) | Experimental (`systemd` / `polkit`, `mihomo` only) | In development (`PacketTunnel`) |
| **Dual cores / 双内核** | Yes (`mihomo` + `sing-box`) | Yes (`mihomo` + `sing-box`) | Yes (`mihomo` + `sing-box` explicit proxy; TUN `mihomo` only) | `sing-box` / `libbox` only |
| **In-app auto-update / 应用内更新** | Yes (`latest.json`, signed) | Yes (`latest.json`, signed) | No (manual archive download) | TestFlight / App Store (planned) |
| **Tray speed & node picker / 托盘速率与选节点** | Yes (menu bar rates + nodes + TUN) | Partial (tray menu; no taskbar rates) | No (window reopen, mode/profile switch, quit) | N/A |

---

<a id="system-requirements"></a>
## 3. System Requirements / 系统要求

### macOS (`Stable / 稳定版`)
- **OS**: macOS 13.0 (Ventura) or later, declared via `bundle.macOS.minimumSystemVersion = "13.0"` in `apps/desktop/src-tauri/tauri.conf.json` (aligned with `vite.config.ts` `build.target: "safari16"` and `WKWebView` API guards; macOS 14+ recommended for full visual fidelity).
- **Hardware**: Apple Silicon (M-series, `aarch64`). Intel (`x86_64`) Macs are not built or supported.
- **Permissions**: Standard user permissions for system proxy (no repeated admin prompt). Administrator authorization is required once when enabling TUN.

### Windows (`Stable / 稳定版`)
- **OS**: Windows 10 / 11 (`x64`).
- **Storage**: **NTFS** volume required for installation (the installer applies ACL hardening to protect `CrossbowService`; FAT32/exFAT volumes are rejected).
- **Permissions**: Administrator privilege during installation to register `CrossbowService`. Subsequent TUN toggles do not require repeated prompts.

### Linux (`Experimental / 实验版`)
- **Architecture & runtime baseline**: `x86_64` with `glibc 2.39+` (built on Ubuntu 24.04; older distributions may fail to launch).
- **Required desktop libraries**: GTK 3, WebKitGTK 4.1 (`libwebkit2gtk-4.1`), AppIndicator (`libayatana-appindicator3`), OpenSSL runtime libraries.
- **Optional TUN prerequisites**: `systemd`, `polkit`, `iproute2`, `/dev/net/tun`, and a running polkit authentication agent.
- **Primary validated environment**: CachyOS `x86_64` + `niri` / Wayland. Other distributions and desktop environments are not yet fully verified.

### iOS (`In development / 开发中`)
- **OS**: iOS 17+ (`arm64` physical device testing only; see [IOS-MVP.md](IOS-MVP.md)).

---

<a id="known-limitations"></a>
## 4. Known Limitations / 已知限制

<a id="linux-known-limitations"></a>
### Linux (`Experimental / 实验版`)

- **No system proxy toggle / 无系统代理开关**: Users must manually configure browser or terminal `HTTP`/`SOCKS` proxy settings to the mixed port shown in Crossbow (`127.0.0.1:<port>`).
- **TUN requires manual service installation / TUN 需手动安装特权服务**: Requires `sudo ./install-service.sh "$PWD/crossbow-service" "$PWD/mihomo"` using `systemd`, `polkit`, and `iproute2`. Only `mihomo` is supported for TUN (not `sing-box`). Takeover is refused if conflicting proxy/VPN routes or strict `rp_filter=1` are detected. Full host `niri`/Wayland real-network TUN and suspend/resume remain unverified.
- **No distro packages / 无发行版安装包**: Distributed only as a `tar.gz` archive built against Ubuntu 24.04 (`glibc 2.39`); AppImage, DEB, and RPM packages are not available yet.
- **No in-app auto-update / 无应用内自动更新**: Linux is excluded from `latest.json`. Upgrades require manually downloading the new archive; when upgrading the TUN service, disable TUN, wait for `crossbow-tun.service` to stop (up to 30 seconds), and re-run `install-service.sh` from the new archive.
- **Limited tray controls / 托盘能力受限**: Menu bar/tray live speeds, node switcher submenu, and TUN submenu are not implemented on Linux.
- **Validation references / 相关文档**: [LINUX-TESTING.md](LINUX-TESTING.md), [LINUX-NETWORK.md](LINUX-NETWORK.md), and [RELEASE.md](RELEASE.md).

### macOS (`Stable / 稳定版`)
- Apple Silicon (`aarch64`) only; no Intel (`x86_64`) build.
- Before experimenting with complex routing or recovery scenarios, review [TUN-RECOVERY.md](TUN-RECOVERY.md).

### Windows (`Stable / 稳定版`)
- Single-user Windows 11 `x64` daily-use acceptance confirmed by the maintainer on 2026-12-23 (`Refs #914`); historical TUN implementation issue `#81` closed on 2026-10-29.
- Authenticode signing is optional depending on release certificate secrets (`#847`); unsigned installers trigger Windows SmartScreen — verify the official GitHub Releases source and `SHA256SUMS`.
- Custom install directories must be NTFS volumes and may fall back to `C:\Program Files\Crossbow` during silent upgrades.
- Multi-user switching and RDP interactive session edge cases remain unverified beyond single-user daily use.
- See [WINDOWS-INSTALL.md](WINDOWS-INSTALL.md), [WINDOWS-TESTING.md](WINDOWS-TESTING.md), and [WINDOWS-SERVICE-TRUST-MODEL.md](WINDOWS-SERVICE-TRUST-MODEL.md).

### iOS (`In development / 开发中`)
- Currently limited to local physical-device testing; not yet distributed via TestFlight or the App Store. Archive, export, and App Store Connect upload are available through the manual `ios-release` workflow once Apple distribution secrets are configured; see [RELEASE.md](RELEASE.md#ios) and [IOS-MVP.md](IOS-MVP.md).

---

<a id="linux-graduation-criteria"></a>
## 5. Linux Graduation Criteria (Experimental → Stable) / Linux 升级为「稳定版」的出口标准

Linux x86_64 remains **Experimental / 实验版** until all four release gates below are met and recorded in `docs/LINUX-TESTING.md`:

在同时满足以下四项门槛并将验证记录写入 `docs/LINUX-TESTING.md` 之前，Linux x86_64 保持 **实验版 / Experimental** 定位：

1. **CI & E2E Reliability Gate / CI 与端到端稳定性门槛**
   - `.github/workflows/linux-e2e.yml` (`scripts/linux/e2e_vm.py`) plus `scripts/linux/smoke_network.py`, `scripts/linux/smoke_desktop.py`, and `scripts/linux/smoke_daily.py` pass **100%** on release candidates across at least **2 consecutive releases** with zero unexplained flakes.
   - `linux-e2e.yml` is wired as a required pre-release gate in `.github/workflows/release.yml` (rather than manual/path-filtered PR-only execution).
2. **Network Takeover Coverage / 网络接管覆盖**
   - Real-host TUN lifecycle (enable, traffic verification, sleep/wake, network change, disable/restore, and uninstall) is verified on target desktop sessions.
   - Desktop system-proxy integration (GNOME / KDE / XDG) is implemented with snapshot-and-restore protection equivalent to macOS and Windows.
3. **Standard Packaging & Upgrade Path / 标准安装包与升级链路**
   - Official distribution-friendly packages are published and install/upgrade/uninstall verified: at least **AppImage** plus **DEB** and/or **RPM**.
   - An automated update mechanism (in-app updater or verified package-repository channel) with SHA-256/signature verification is available and documented.
4. **Multi-Distro & Desktop Field Acceptance / 多发行版与桌面实机验收**
   - Recorded native acceptance covering at least **2 major distribution families** (for example, Ubuntu 24.04 LTS / Debian and Arch / CachyOS or Fedora) across both **Wayland and X11**, including GUI polkit authentication dialogs (GNOME / KDE).
