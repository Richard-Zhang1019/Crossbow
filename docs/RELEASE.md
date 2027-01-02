# 发版流程

## 正式 macOS 发布

正式产物统一由 `.github/workflows/release.yml` 生成，继续使用 Tauri 的 Developer ID 签名、公证与更新器。`scripts/release-macos.sh` 仅校验或调用此流程，不再本地重新签名后上传旧的更新归档。

1. 在仓库根目录运行交互式版本更新脚本：
   ```bash
   python3 scripts/ci/set_release_version.py
   ```
   脚本会显示当前应用版本，接收新稳定版本号（`X.Y.Z`，可带 `v` 前缀），预览并确认后更新 `Cargo.toml`、`Cargo.lock` 中所有 Crossbow workspace package（包括服务包）、`apps/desktop/package.json`、`apps/desktop/src-tauri/tauri.conf.json`，以及中英文 README 的当前版本和下载链接。它保留历史发布说明、依赖版本和 root `package.json`（该文件是私有工作区工具包元数据）。添加 `--dry-run` 可只预览文件范围，不写入。
2. 确认并提交版本变更后，离线校验（Python 3.11+）：
   ```bash
   VERSION=vX.Y.Z bash scripts/release-macos.sh --check
   ```
3. PR 通过并合并后，在明确准备发版时创建、推送对应的稳定版本 tag：
   ```bash
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```
   tag 推送会自动触发 release；无需再运行 dispatch。
4. 需要重试尚未发布的版本时，使用 Actions 的 Re-run jobs，或在对应 tag 的检出目录执行：
   ```bash
   VERSION=vX.Y.Z bash scripts/release-macos.sh --dispatch
   ```
   dispatch 要求远端 tag 存在、指向本地 HEAD，且本地已跟踪文件无未提交改动。脚本不自动提交、打 tag 或推送。已有 Release 拒绝覆盖；失败发布若留下不完整 Release，应先人工检查处理，不要改写已发布 tag。

### CI 门禁

- 开始构建前检查凭据是否存在，解析 tag 的不可变 commit，校验源码版本一致。
- 复用 build 工作流（`skip_build: true`），在同一 commit 上运行脚本回归、workflow 静态检查、`linux-foundation`、前端类型/构建/场景测试以及双平台 core/service clippy 与测试；无签名双平台构建跳过，改由签名构建（`release-windows` / `release-macos`）承担更强验证。
- 三个平台都等待同一 tag commit 的 `security-audit.yml` 通过后才构建正式产物。临时例外需记录在 `.github/security-audit-ignore.json`；PR 上的 GitHub Dependency Review 独立检查新依赖，不使用这份例外清单。
- `release-macos`、`release-windows`、`release-linux` 三端并行构建并各自完成独立验收；全部通过后由独立 `publish`（Ubuntu）任务汇总产物、生成中文更新日志与 `latest.json`、校验双端签名一致性与 `SHA256SUMS` 并创建 GitHub Release。
- PR/分支 CI 取消旧运行；正式发版不取消正在运行的同版本任务。
- Tauri 完成应用与 DMG 签名、应用公证；DMG 再独立提交公证和装订。
- 校验实际 `.app` 的版本、主程序和 sidecar 执行权限、arm64 架构、签名、公证票据和 Gatekeeper 接受状态。
- 只读挂载 DMG，将其中 `.app` 与更新归档逐文件比较（含符号链接、执行权限）；解压更新归档后再次验证签名、公证票据。
- 在临时 GitHub-hosted macOS runner 上，分别启动 DMG 和更新归档中的应用，用空 HOME/XDG 数据目录观察 15 秒；启动即退出或输出致命错误（包括弹出致命错误对话框）会阻止发布并上传日志。此检查不代表 WebView 已交互就绪，也不覆盖 UI 卡死、旧配置迁移、TUN 或实际联网，仍需人工验收。
- `latest.json` 必须匹配版本、平台、更新 URL 和签名文件；最终只发布检查后的文件，并附 `SHA256SUMS`。此处检查签名元数据一致性，更新器签名的密码学校验仍由 Tauri 更新器完成。
- 完整获取历史和 tag，使用当前 tag 的最近祖先 tag 生成中文更新日志。

### Secrets

在 GitHub → Settings → Secrets and variables → Actions 配置：

| Secret | 用途 |
|---|---|
| `APPLE_CERTIFICATE` | Developer ID Application 的 base64 `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | `.p12` 导出密码；空密码证书可留空 |
| `APPLE_ID` / `APPLE_PASSWORD` / `APPLE_TEAM_ID` | Apple ID、App 专用密码和 Team ID，用于公证 |
| `TAURI_SIGNING_PRIVATE_KEY` | Tauri 更新器私钥（须为带口令加密的私钥） |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Tauri 更新器私钥口令（`preflight` 必填，禁止空口令，#992） |
| `NETLIFY_BUILD_HOOK`（可选） | `https://api.netlify.com/build_hooks/...`；`publish` 创建 Release 后与 `site-deploy.yml` 并行触发官网重建（#990） |

为现有 Tauri 私钥补设口令时，不需要更换客户端公钥。`tauri signer` 生成的是 Base64 封装的 Minisign 密钥，不能直接交给 `minisign -C`。用支持 `-C` 的 Minisign 在本机私有目录里操作副本：

```bash
umask 077
keydir="$(mktemp -d)"
openssl base64 -d -A -in "$HOME/.tauri/crossbow.key" -out "$keydir/key.minisign"
minisign -C -s "$keydir/key.minisign"
minisign -R -s "$keydir/key.minisign" -p "$keydir/recovered.pub"
openssl base64 -A -in "$keydir/key.minisign" -out "$keydir/crossbow.key"
```

选择非空新口令，确认恢复的公钥与 `plugins.updater.pubkey` 解码后正文一致（忽略 `untrusted comment`），再同步更新两个 GitHub Secrets。不要把口令写入命令行或把私钥打印到终端；确认有受保护的备份后清理临时文件。单纯给私钥补口令不会撤销已泄露的旧副本；若确需更换签名密钥，需单独规划旧客户端的升级或手动重装路径。当前 Tauri 配置只有一个 `pubkey`，不支持直接配置新旧两把公钥。

证书导入和临时钥匙串由 Tauri bundler 管理，避免重复手动导入造成签名阻塞。凭据只存在检查不验证证书有效期/权限；实际签名与公证步骤会验证。

### 失败诊断与下载校验

- DMG 公证失败时保存提交结果，并按 submission id 获取 Apple 的详细日志；应用公证失败见 Tauri 构建步骤输出。
- `release-diagnostics-*` / `startup-diagnostics` artifact 保留 7 天；验证后的发布产物保留 30 天。
- 更新 sidecar 版本时，必须同步更新 `scripts/ci/download_sidecar.py` 的目标文件名、SHA-256 和 `src-tauri/src/engine/download.rs` 的版本。摘要来自上游对应 Release 的资产 digest；镜像也必须通过同一摘要校验。
- CI macOS `.app` 使用 tar 上传，以保留执行权限与符号链接；它是未正式签名的测试产物。
- 下载全部发布文件后可执行：`shasum -a 256 -c SHA256SUMS`。SHA-256 便于检测文件损坏，不替代 Developer ID 和更新器签名。

## Windows

正式 `release.yml` 在 `checks` 通过后与 macOS/Linux 并行构建 Windows x64 NSIS 安装程序及更新器签名，全部通过后由独立 `publish`（Ubuntu）任务统一附加到 Release，并写入 `latest.json` 与 `SHA256SUMS`。可选 `WINDOWS_PFX_BASE64` / `WINDOWS_PFX_PASSWORD` 用于 Authenticode，未配置时发布未签名安装包；更新器签名不等同于 Windows 代码签名。Windows 发布使用系统级 NSIS 安装器，同时打包服务与 wintun。

PR 的 build 工作流上传 NSIS 测试包，并在临时 Windows runner 上验证服务安装、升级、启停及拒绝非 GUI 调用。Windows 编译与后端测试通过 Actions 验证，GUI 和真实联网需按 [Windows 验收说明](WINDOWS-TESTING.md) 在实机测试。

## Linux（v0.11.5 起提供实验性 x86_64 压缩包）

`release-linux` 在 Ubuntu 24.04 上从同一不可变 tag commit 构建桌面程序与服务，使用经过摘要校验的 mihomo。Linux 打包显式关闭更新器产物，不加入 `latest.json`；macOS 和 Windows 的更新签名流程保持原有行为。

`package_linux.py` 检查三份 ELF 的 x86_64 架构、必需文件和执行权限，归档后逐项核对内容与权限。压缩包包含 `crossbow-desktop`、`mihomo`、`crossbow-service`、`run.sh`、服务安装脚本、polkit action 和 `README.txt`。安装服务仍需用户明确执行 sudo，解压或启动桌面不会自动提权。

Linux job 失败会阻止整个 Release 发布。通过的归档汇入统一的 `SHA256SUMS` 和 Release 下载列表。发布包需要 GTK3、WebKitGTK 4.1、AppIndicator，glibc 基线为 Ubuntu 24.04；不是自包含 AppImage，也不声称支持旧发行版或完成 niri/Wayland 实网 TUN 验收。升级服务前须关闭 TUN，待空闲服务退出，再运行新包内的安装脚本同时替换服务和内核。

本地打包脚本测试：`python3 -m unittest discover -s scripts/ci/tests -v`；真实 Linux 构建由 Actions 验证。运行及网络验收见 [Linux 网络接管](LINUX-NETWORK.md)。

## iOS

iOS 分发与桌面 `release.yml` 分开。开发签名安装仍用 `scripts/ios/build-app.sh --device`。TestFlight / App Store Connect 上传走手动工作流 `.github/workflows/ios-release.yml`，由 `scripts/ios/distribute.py` 完成 Release 归档、导出 IPA，并在上传密钥齐全时提交到 App Store Connect。Pull Request 的 `ios-ci` 不读取签名私钥。

### 触发

在仓库已合并的提交上打开 Actions → **ios-release** → Run workflow：

- `archive`：只归档并导出签名 IPA，产物保留 14 天。
- `testflight`：导出后上传 App Store Connect。处理完成后可在 TestFlight 做内部测试；外部测试仍要走 Beta App Review。
- `appstore`：同样上传构建。提交商店审核仍需在 App Store Connect 填写元数据、隐私和出口合规，并手动送审。

可选填写 `marketing_version`（`X.Y.Z`）和 `build_number`。未填时营销版本取自 `apps/ios/project.yml`，build 号取自本次 workflow run number。每次上传的 `CFBundleVersion` 必须递增。

### Secrets

在 GitHub → Settings → Secrets and variables → Actions 配置。密钥缺失时预检失败，并列出下列名称。不要把 `.p12`、描述文件或 `.p8` 提交进仓库。

| Secret | 用途 |
|---|---|
| `APPLE_TEAM_ID` | 付费开发者 Team ID；可与 macOS 公证共用 |
| `IOS_DISTRIBUTION_CERTIFICATE` | Apple Distribution 证书 `.p12` 的 base64 |
| `IOS_DISTRIBUTION_CERTIFICATE_PASSWORD` | `.p12` 密码；空密码证书可留空 |
| `IOS_APPSTORE_PROFILE` | 主 App `com.richard.crossbow.ios` 的 App Store 描述文件 base64 |
| `IOS_TUNNEL_APPSTORE_PROFILE` | 扩展 `com.richard.crossbow.ios.PacketTunnel` 的 App Store 描述文件 base64 |
| `APP_STORE_CONNECT_API_KEY_ID` | App Store Connect API Key ID；`testflight` / `appstore` 需要 |
| `APP_STORE_CONNECT_ISSUER_ID` | API Issuer ID |
| `APP_STORE_CONNECT_API_KEY` | `.p8` 原文或 base64 |

两个描述文件都必须包含 App Group `group.com.richard.crossbow.ios` 和 Network Extensions 的 Packet Tunnel 权限，且不能是带设备列表的开发或 Ad Hoc 描述文件。主 App ID 与扩展 App ID 需先在同一团队下登记。

本机有完整 Xcode 与上述环境变量时，也可运行：

```bash
scripts/ios/build-core.sh
python3 scripts/ios/distribute.py preflight --mode upload
python3 scripts/ios/distribute.py all --destination testflight --build-number 1
```

脚本测试：`python3 -m unittest discover -s scripts/ios/tests -v`。

### 上传之后仍要在 Apple 侧完成的事项

流水线只负责签名归档、导出和上传构建。下面这些不由仓库脚本代替：

- App Store Connect 里已有对应 App 记录、隐私政策 URL、测试说明和反馈邮箱。
- 出口合规问卷。代理客户端使用加密，不能在仓库里擅自把 `ITSAppUsesNonExemptEncryption` 写成豁免。
- 内部 TestFlight 验证，以及外部测试所需的 Beta App Review。
- Apple 审核指南 5.4 对 VPN 类 App 可能要求组织账号；个人开发签名可自用，不等于 TestFlight 外测或商店已获准。
- 固定版本 libbox 的许可证与第三方声明是否满足预定分发条件。

当前 iOS 仍处于开发中。流水线落地不等于已经通过 TestFlight 或 App Store 分发。
