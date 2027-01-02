<div align="center">
  <a href="https://crossbow-client.netlify.app">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./design/logo/current/app-icon-dark.svg" />
      <img width="64" src="./design/logo/current/app-icon.svg" alt="Crossbow" />
    </picture>
  </a>
  <h1>Crossbow</h1>
  <p>See every connection clearly — an open-source proxy client for macOS and Windows (with experimental Linux support).</p>
  <p>
    <a href="https://crossbow-client.netlify.app">Website</a> ·
    <a href="https://crossbow-client.netlify.app/features">Features</a> ·
    <a href="https://crossbow-client.netlify.app/guide">Documentation</a> ·
    <a href="https://github.com/Richard-Zhang1019/Crossbow/releases/latest">Releases</a>
  </p>
  <p>English | <a href="./README.zh-CN.md">简体中文</a></p>
</div>

Crossbow is built with **Tauri 2**, **React**, and **Rust**, supporting the **mihomo** and **sing-box** dual cores. It brings subscriptions, node selection, system proxy, TUN, diagnostics, overrides, and live traffic monitoring into one clean interface, with real-time up/down speeds in the menu bar / tray.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-overview-en-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow Overview workbench" src="./apps/site/public/app-overview-en-light.png" />
</picture>

**Current version:** [v0.16.4](https://github.com/Richard-Zhang1019/Crossbow/releases/tag/v0.16.4).

Stable releases for macOS Apple Silicon (signed & notarized DMG) and Windows x64 (installer with a controlled TUN service), plus an experimental Linux x86_64 archive. See the [Platform support matrix](docs/PLATFORM-SUPPORT.md) for support tiers, system requirements, and known limitations.

## Highlights

- **Visible connection path & live workbench** — The Overview page displays the full route from your device through routing rules to the active exit node, alongside live traffic charts and independent System Proxy / TUN toggles.
- **7-step dependency diagnostics & self-healing** — Checks core, controller API, rendered config, mixed port, system proxy, connectivity, and DNS in dependency order, surfacing the first real blocker and recovering across Wi-Fi/hotspot switches and sleep/wake.
- **Dual cores & node probes** — Hot-switch between `mihomo` and `sing-box` with compatibility preflight; run cancellation-aware unified delay tests and probe YouTube / X / Google / GitHub reachability directly.
- **Sandboxed override chain & auto snapshots** — Transform subscriptions with pure JS scripts or Merge patches, dry-run on save, fall back safely on error, and keep the last 5 automatic snapshots for device migration or rollback.
- **System proxy snapshot guard** — Snapshots original network settings before takeover and restores them cleanly on exit, crash, or force-quit, with no repeated admin prompts when toggling the system proxy.
- **Quiet daily ergonomics** — Fixed-width up/down rates and quick node switching in the macOS menu bar / tray, lightweight mode to release WebView memory when closed, and an in-app feedback entry that opens the GitHub issue form.

<details>
<summary>More screenshots (Nodes, Diagnostics, Overrides)</summary>

**Nodes & reachability probes**
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-nodes-en-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow Nodes view" src="./apps/site/public/app-nodes-en-light.png" />
</picture>

**7-step diagnostics**
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-diagnostics-en-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow Diagnostics view" src="./apps/site/public/app-diagnostics-en-light.png" />
</picture>

**Overrides sandbox**
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-override-en-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow Configuration Overrides view" src="./apps/site/public/app-override-en-light.png" />
</picture>

</details>

## Install & use

| Platform | Status | Package | System requirements & notes |
|---|---|---|---|
| macOS Apple Silicon | ![Stable](https://img.shields.io/badge/status-stable-1b7247) | [Download DMG](https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_aarch64.dmg) | macOS 13.0+ (`arm64`); drag into Applications; Developer ID signed and notarized |
| Windows x64 | ![Stable](https://img.shields.io/badge/status-stable-1b7247) | [Download installer](https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_x64-setup.exe) | Windows 10 / 11 x64 (NTFS); optional Authenticode signing — otherwise unsigned, verify source and checksums |

### Experimental platforms

![Experimental](https://img.shields.io/badge/status-experimental-b45309) **Linux x86_64** — [Download tar.gz](https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_linux_x86_64.tar.gz)

Requires Ubuntu 24.04 (`glibc 2.39+`), GTK3, WebKitGTK 4.1, and AppIndicator; extract and run `run.sh` as a regular user (dependencies and optional TUN setup are in the bundled `README.txt`). System proxy toggle, AppImage/DEB/RPM packages, and in-app auto-update are not available yet — review [Linux known limitations](docs/PLATFORM-SUPPORT.md#linux-known-limitations) and the [Platform support matrix](docs/PLATFORM-SUPPORT.md) before installing.

> All official binaries and release notes are published on [GitHub Releases](https://github.com/Richard-Zhang1019/Crossbow/releases/latest) with `SHA256SUMS`. You can check for updates inside the app under **Settings → Logs & updates → Software update** (`main` may contain unreleased changes; third-party notices are in [THIRD-PARTY-NOTICES](docs/THIRD-PARTY-NOTICES.md)).

### Quick start

1. **Import & pick a node** — Import a subscription URL or local config file, then pick a node on the **Nodes** page (or switch nodes and check latency from the tray menu).
2. **Enable takeover** — Toggle **System proxy** on the **Overview** page for everyday browser/app traffic, or enable **TUN** to capture apps that ignore system proxy settings.
3. **Avoid conflicts** — System proxy and TUN can run together and are controlled independently. First-time TUN enablement requests admin authorization; turn off other proxies' or VPNs' TUN first to prevent routing conflicts.

### Platform notes

- **macOS (Stable)**: Requires **macOS 13.0+** on Apple Silicon (`aarch64`). Configs and logs are stored in `~/Library/Application Support/com.richard.crossbow/` (data from legacy `com.crossbow.app` migrates automatically; backing up before upgrading is recommended). Before testing advanced network changes, review [TUN offline recovery](docs/TUN-RECOVERY.md).
- **Windows (Stable)**: Requires **Windows 10 / 11 x64** (NTFS volume); TUN uses the controlled system service bundled with the installer. Trusted Authenticode code signing is not yet configured (`#847`), so unsigned installers trigger SmartScreen — verify the official GitHub Releases source and `SHA256SUMS`. Install details and regression checks are documented in [Windows install](docs/WINDOWS-INSTALL.md) and [Windows testing](docs/WINDOWS-TESTING.md).
- **Linux (Experimental)**: Staged adaptation for **CachyOS x86_64 + niri/Wayland** (HTTP/SOCKS works independently; optional mihomo TUN service refuses takeover when conflicting proxies, VPNs, or policy routes exist; system proxy, AppImage/DEB, and auto-update are not available yet). See [Linux known limitations](docs/PLATFORM-SUPPORT.md#linux-known-limitations), [Linux testing](docs/LINUX-TESTING.md), and [Linux network takeover](docs/LINUX-NETWORK.md).
- Full comparison and Linux Stable graduation criteria: [Platform support matrix](docs/PLATFORM-SUPPORT.md).

## Development

Requires **Node.js 22+**, **pnpm**, and **Rust stable** (local macOS builds also need Xcode Command Line Tools).

```bash
pnpm install
pnpm tauri dev
pnpm --filter @crossbow/site build
```

Point to a local core binary during desktop development if needed, or create a local unsigned bundle without release updater artifacts:

```bash
CROSSBOW_MIHOMO_BIN=/path/to/mihomo pnpm tauri dev

cd apps/desktop
pnpm tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

Repository layout:

```text
crates/crossbow-core  shared config, override, diagnostics, and storage logic
apps/desktop          macOS / Windows / Linux desktop app (Tauri 2 + React)
apps/service          privileged TUN helper service (Windows / Linux)
apps/site             product website & documentation (Astro / Netlify)
apps/ios              iOS project skeleton
docs                  architecture, verification, release, and recovery guides
```

Architecture and maintainer docs: [PLATFORM-SUPPORT](docs/PLATFORM-SUPPORT.md) · [DESIGN](docs/DESIGN.md) · [DESIGN-SYSTEM](docs/DESIGN-SYSTEM.md) · [MVP](docs/MVP.md) · [ROADMAP](docs/ROADMAP.md) · [RELEASE](docs/RELEASE.md) · [MIHOMO-CONTROL](docs/MIHOMO-CONTROL.md) · [PRIVACY](docs/PRIVACY.md).

## Anonymous usage statistics

On desktop versions that support usage statistics, this feature is enabled by default. Crossbow sends only the date, platform, app version, and a random identifier that changes daily. The identifier is used only to deduplicate daily reports and cannot track an installation across days.

Reports do not include subscription URLs, proxy nodes, browsing history, account details, or hardware identifiers. The metrics database does not store IP addresses. You can turn reporting off at any time in **Settings → General → Anonymous usage statistics**. See [docs/PRIVACY.md](docs/PRIVACY.md) for the exact payload fields, reporting endpoint, retry rules, and website privacy boundary.

## Thanks to all contributors

<a href="https://github.com/Richard-Zhang1019/Crossbow/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=Richard-Zhang1019/Crossbow" alt="Contributors" />
</a>

## License

MIT — see [LICENSE](LICENSE). On desktop, `mihomo` and `sing-box` run as separate sidecar processes (not linked) and remain under their own licenses. The in-development iOS app statically links sing-box/libbox under GPL-3.0-or-later — see the [iOS notices](apps/ios/Crossbow/Resources/THIRD-PARTY-NOTICES.txt).
