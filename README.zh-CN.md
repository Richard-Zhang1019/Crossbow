<div align="center">
  <a href="https://crossbow-client.netlify.app/zh/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./design/logo/current/app-icon-dark.svg" />
      <img width="64" src="./design/logo/current/app-icon.svg" alt="Crossbow" />
    </picture>
  </a>
  <h1>Crossbow</h1>
  <p>让连接，清晰可见 —— 面向 macOS 与 Windows 的开源桌面代理客户端（提供实验性 Linux 支持）。</p>
  <p>
    <a href="https://crossbow-client.netlify.app/zh/">官网</a> ·
    <a href="https://crossbow-client.netlify.app/zh/features">功能详解</a> ·
    <a href="https://crossbow-client.netlify.app/zh/guide">使用文档</a> ·
    <a href="https://github.com/Richard-Zhang1019/Crossbow/releases/latest">发布版本</a>
  </p>
  <p><a href="./README.md">English</a> | 简体中文</p>
</div>

Crossbow 使用 **Tauri 2**、**React** 与 **Rust** 构建，支持 **mihomo** 与 **sing-box** 双内核。它把订阅管理、节点选择、系统代理、TUN、7 步诊断、配置覆写与实时观测放进同一个简洁工作台，并在菜单栏 / 托盘实时显示上下行速率。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-overview-zh-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow 概览工作台" src="./apps/site/public/app-overview-zh-light.png" />
</picture>

**当前版本：** [v0.16.4](https://github.com/Richard-Zhang1019/Crossbow/releases/tag/v0.16.4)。

提供正式稳定版的 macOS Apple Silicon DMG（已签名与公证）与 Windows x64 安装包（附带受控 TUN 服务），另提供实验性的 Linux x86_64 压缩包。支持级别、系统要求与已知限制见 [平台支持矩阵](docs/PLATFORM-SUPPORT.md)。

## 核心特性

- **清晰可见的连接工作台**：在「概览」页直观呈现「本机 → 规则分流 → 出口节点」完整路径与实时流量趋势，支持系统代理与 TUN 独立开关、同开共存。
- **7 步依赖诊断与自愈**：按内核、控制器、配置、端口、系统代理、连通性与 DNS 真实依赖链逐层校验，优先标出首个阻塞项；支持 Wi-Fi/热点切换及睡眠唤醒后的接管自愈。
- **双内核热切换与站点探测**：`mihomo` 与 `sing-box` 一键兼容预检与热重启切换；提供可随时取消的统一延迟测速（扣除握手开销、跨协议可比）及 YouTube / X / Google / GitHub 站点直测。
- **沙箱覆写链与自动快照**：通过纯 JS 脚本或 Merge 补丁过滤节点与改写规则，保存即试运行，报错自动进入安全模式保活并保留最近 5 份快照用于回滚或配置包迁移。
- **系统代理快照守护**：开启前自动存档各网络服务原设置，正常退出、崩溃甚至强杀均可全量还原告别断网；日常开关系统代理不再弹出管理员授权框。
- **克制安静的日常体验**：macOS 菜单栏等宽双行速率不左右抖动、托盘直切节点与查延迟、轻量模式关闭窗口释放 WebView 内存，以及内置「反馈问题」入口，一键打开 GitHub 反馈表单。

<details>
<summary>更多界面截图（节点 / 诊断 / 覆写）</summary>

**节点选择与站点探测**
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-nodes-zh-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow 节点页面" src="./apps/site/public/app-nodes-zh-light.png" />
</picture>

**7 步依赖诊断**
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-diagnostics-zh-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow 诊断页面" src="./apps/site/public/app-diagnostics-zh-light.png" />
</picture>

**JS 覆写沙盒**
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./apps/site/public/app-override-zh-dark.png" />
  <img style="border-radius: 8px" alt="Crossbow 配置覆写页面" src="./apps/site/public/app-override-zh-light.png" />
</picture>

</details>

## 安装与使用

| 平台 | 支持级别 | 安装包 | 系统要求与说明 |
|---|---|---|---|
| macOS Apple Silicon | ![稳定版](https://img.shields.io/badge/级别-稳定版-1b7247) | [下载 DMG](https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_aarch64.dmg) | macOS 13.0+（`arm64`）；拖入「应用程序」后启动；Developer ID 签名与公证 |
| Windows x64 | ![稳定版](https://img.shields.io/badge/级别-稳定版-1b7247) | [下载安装程序](https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_x64-setup.exe) | Windows 10 / 11 x64（NTFS）；可选 Authenticode 签名，未签名时请核对官方来源及校验文件 |

### 实验性平台

![实验版](https://img.shields.io/badge/级别-实验版-b45309) **Linux x86_64** — [下载 tar.gz](https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_linux_x86_64.tar.gz)

需 Ubuntu 24.04（`glibc 2.39+`）、GTK3、WebKitGTK 4.1 与 AppIndicator；解压后以普通用户运行 `run.sh`（依赖及可选 TUN 安装见包内 `README.txt`）。暂不支持系统代理开关、AppImage/DEB/RPM 与应用内自动更新；安装前请先阅读 [Linux 已知限制](docs/PLATFORM-SUPPORT.md#linux-known-limitations) 与 [平台支持矩阵](docs/PLATFORM-SUPPORT.md)。

> 正式安装包与更新说明均以 [GitHub Releases](https://github.com/Richard-Zhang1019/Crossbow/releases/latest) 为准（附 `SHA256SUMS` 校验文件）。应用内可在「设置 → 日志与更新 → 软件更新」检查并安装更新（`main` 分支可能包含尚未发布的改动；第三方许可见 [THIRD-PARTY-NOTICES](docs/THIRD-PARTY-NOTICES.md)）。

### 快速开始

1. **导入并选定节点**：导入订阅链接或本地配置文件，在 **节点** 页选择出口节点（也可在菜单栏 / 托盘菜单直接切换节点并查看延迟）。
2. **开启网络接管**：在 **概览** 页开启 **系统代理** 即可满足日常浏览；需要接管不走系统代理的应用时，可独立开启 **TUN 模式**。
3. **避免路由冲突**：系统代理与 TUN 可同时开启、互不干扰；TUN 首次开启需系统授权，开启前请先关闭其他代理或 VPN 的 TUN。

### 平台说明

- **macOS（稳定版）**：要求 **macOS 13.0+** 与 Apple Silicon（`arm64`）。配置和日志位于 `~/Library/Application Support/com.richard.crossbow/`（旧版 `com.crossbow.app` 数据会自动迁移，升级前仍建议备份）。调整复杂网络配置前建议先了解 [TUN 离线恢复说明](docs/TUN-RECOVERY.md)。
- **Windows（稳定版）**：要求 **Windows 10 / 11 x64**（NTFS 卷）；TUN 使用安装包附带的受控系统服务。受信任的 Authenticode 代码签名尚未配置（`#847`），未签名安装包会触发 SmartScreen 提示，请核对官方来源及 `SHA256SUMS`。安装与回归验收说明见 [Windows 安装说明](docs/WINDOWS-INSTALL.md) 与 [Windows 测试说明](docs/WINDOWS-TESTING.md)。
- **Linux（实验版）**：面向 **CachyOS x86_64 + niri/Wayland** 分阶段适配（显式 HTTP/SOCKS 代理可独立使用；可选 mihomo TUN 服务在检测到其他代理/VPN/策略路由时拒绝接管；系统代理、AppImage/DEB 与应用内更新暂未开放）。详情见 [Linux 已知限制](docs/PLATFORM-SUPPORT.md#linux-known-limitations)、[Linux 测试说明](docs/LINUX-TESTING.md) 与 [Linux 网络接管](docs/LINUX-NETWORK.md)。
- 完整能力对照与 Linux 稳定版出口标准见 [平台支持矩阵](docs/PLATFORM-SUPPORT.md)。

## 开发

依赖 **Node.js 22+**、**pnpm** 与 **Rust stable**（macOS 本地构建还需 Xcode Command Line Tools）。

```bash
pnpm install
pnpm tauri dev
pnpm --filter @crossbow/site build
```

桌面端开发可通过环境变量指定本地内核，或执行不含签名更新器产物的本地打包：

```bash
CROSSBOW_MIHOMO_BIN=/path/to/mihomo pnpm tauri dev

cd apps/desktop
pnpm tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

仓库结构：

```text
crates/crossbow-core  共享的配置、覆写、诊断与存储逻辑
apps/desktop          macOS / Windows / Linux 桌面客户端（Tauri 2 + React）
apps/service          受控特权 TUN 服务（Windows / Linux）
apps/site             产品官网与使用文档（Astro / Netlify）
apps/ios              iOS 工程骨架
docs                  架构设计、验证规范、发版与恢复说明
```

设计文档与维护规范：[PLATFORM-SUPPORT](docs/PLATFORM-SUPPORT.md) · [DESIGN](docs/DESIGN.md) · [DESIGN-SYSTEM](docs/DESIGN-SYSTEM.md) · [MVP](docs/MVP.md) · [ROADMAP](docs/ROADMAP.md) · [RELEASE](docs/RELEASE.md) · [MIHOMO-CONTROL](docs/MIHOMO-CONTROL.md) · [PRIVACY](docs/PRIVACY.md)。

## 匿名使用统计

支持使用统计的桌面版本默认开启此功能。Crossbow 仅上报日期、系统平台、应用版本和每天更换的随机标识。随机标识只用于当天去重，无法用于跨天追踪同一安装。

上报不包含订阅链接、代理节点、访问记录、账号信息或硬件标识。统计数据库不保存 IP 地址。你可以随时在「设置 → 常规 → 匿名使用统计」关闭。完整字段、上报地址、重试策略与官网隐私说明见 [docs/PRIVACY.md](docs/PRIVACY.md)。

## 感谢所有贡献者

<a href="https://github.com/Richard-Zhang1019/Crossbow/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=Richard-Zhang1019/Crossbow" alt="Contributors" />
</a>

## 许可

项目采用 [MIT](LICENSE) 许可证。桌面端的 `mihomo` 与 `sing-box` 作为独立内核进程运行（sidecar 外部进程调用，不链接），分别遵循其自身许可；开发中的 iOS 应用静态链接 sing-box/libbox（GPL-3.0-or-later），详见 [iOS 声明](apps/ios/Crossbow/Resources/THIRD-PARTY-NOTICES.txt)。
