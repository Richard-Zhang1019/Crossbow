---
layout: ../../../layouts/DocsLayout.astro
lang: zh
slug: privacy
---

本页描述按当前源码构建的 Crossbow 桌面应用与官网。较早发布的桌面版本可能不具备下述全部行为。

## 本地优先原则

Crossbow 将订阅链接、节点、分流规则、覆写、DNS 配置、日志和流量统计保存在你的设备上。它没有用户账号后端，也不会把这些文件上传到 Crossbow 服务器。

## 外部处理

Crossbow 会发出下列出站请求。与普通 HTTPS 请求一样，目标服务器和网络路径可以看到连接 IP。

- **匿名使用统计**：开关开启时，桌面端向 `https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active` 发送每日上报。
- **应用更新**：在 macOS 与 Windows 上，自动检查开启时，启动 30 秒后以及之后每 6 小时，Crossbow 会请求 `https://github.com/Richard-Zhang1019/Crossbow/releases/latest/download/latest.json`；手动检查时也会请求。随后下载该文件给出的 Release 资产。Linux 构建不提供应用内更新。内核运行时，更新请求可以走本机混合端口。
- **订阅**：导入或更新远程配置时，向你填写的订阅地址发送 `GET`，User-Agent 为 `Crossbow/0.1 (clash-verge-compatible)`。
- **规则集**：保存或刷新远程规则集时，向你填写的地址发送 `GET`。
- **GeoIP / GeoSite 与 `sing-box` `.srs` 文件**：内核运行目录缺少 GeoIP/GeoSite 文件，或 `sing-box` 使用 geoip/geosite 规则时，Crossbow 会从 `gh-proxy.com`、`cdn.jsdelivr.net`、`raw.githubusercontent.com` 或 `github.com/MetaCubeX/meta-rules-dat` 下载（关闭环境代理自动探测）。
- **内核二进制下载**：仅当你在设置中主动下载缺失内核（`mihomo` 或 `sing-box`）时，Crossbow 会从 `gh-proxy.com`、`github.com/MetaCubeX/mihomo` 或 `github.com/SagerNet/sing-box` 下载经硬编码 SHA-256 校验的固定版本归档（关闭环境代理自动探测），不发送订阅或节点数据。
- **Fake-IP DNS 核验**：受保护的订阅、规则集、地理数据/`.srs` 或内核下载收到 TUN Fake-IP DNS 应答时，Crossbow 会通过 HTTPS 向 Cloudflare（`1.1.1.1`）核验目标主机名；解析服务出错时依次回退至 Google（`8.8.8.8`）或阿里云 DNS（`223.5.5.5`）。解析服务收到主机名、DNS 查询字段（A 或 AAAA）和连接 IP，不会收到完整 URL、路径、查询参数或凭据。
- **测速与诊断探测**：节点测速、网络诊断与连通性探测会向 `www.gstatic.com`、`cp.cloudflare.com` 或你自定义的测速目标 URL 发起轻量 `generate_204` HTTP 或 DNS 探测，不发送订阅链接、节点列表或账号数据。
- **反馈**：应用内按钮只会在浏览器中打开 GitHub Issue 模板选择页。
- **本官网**：首页和下载页由你的浏览器读取 GitHub 公共 Releases API。

统计 Worker 还会按日读取公开的 GitHub Star 与下载计数。该任务不接收桌面配置。

## 桌面端匿名使用统计

桌面客户端默认开启匿名使用统计，你可以随时在 **设置 → 常规 → 匿名使用统计** 关闭。

- **上报地址**：`https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active`（`POST`，JSON，5 秒超时，不跟随重定向）
- **上报频次**：每个北京时间（UTC+8）自然日最多成功上报 1 次。直连请求禁用环境代理自动探测（`.proxy(None)`），直连通道最多尝试 6 次（首次 + 5 次退避重试，间隔 `60s, 120s, 300s, 900s, 1800s`）；首次直连失败后，若内核正在运行且系统代理或 TUN 已开启，还会启用独立的本地混合端口代理预算，同样最多尝试 6 次（首次 + 5 次同间隔退避重试），经 `http://127.0.0.1:<mixed_port>` 上报。
- **本地状态文件**：保存于数据目录 `<data_dir>/activity-reporting.json`。Unix 下权限为 `0600`。Windows 继承用户数据目录 ACL。该文件不包含在配置包备份中。

| 字段 | 说明 |
| --- | --- |
| `day` | 北京时间（UTC+8）自然日序号 |
| `daily_id` | 每天重新生成的 32 位十六进制随机标识，仅用于当天去重 |
| `platform` | 操作系统标识（`macos`、`windows` 或 `linux`） |
| `version` | Crossbow 桌面应用版本号 |

上报内容不包含订阅链接、代理节点、访问或 DNS 记录、账号凭据及硬件标识。统计数据库只保存上述四个字段，不保存 IP 地址。普通 HTTPS 传输仍会到达 Cloudflare Workers 边缘节点，边缘在处理请求时会收到连接 IP。若上报经本机混合端口发出，该连接 IP 是代理路径上的地址。

更新检查请求的是公开的 GitHub 文件。Crossbow 不会把订阅数据、节点列表或匿名 `daily_id` 加入该请求。更新器插件的具体 User-Agent 未在 Crossbow 源码中设置，本页不填写该字符串。

订阅拉取会把你填写的地址发给对应订阅主机。若地址含令牌或密码，主机收到的 URL 中会包含该值。下载后的配置留在你的设备上。

## 处理方

| 处理方 | 角色 |
| --- | --- |
| Cloudflare Workers 与 D1 | 接收匿名活跃上报，并保存每日公开 GitHub 快照 |
| GitHub | 托管 Release、更新文件、公共 Releases API 和反馈 Issue |
| Netlify | 托管静态官网 `crossbow-client.netlify.app` |
| 你的订阅服务商 | 提供你导入的订阅地址 |
| 你的规则集托管方 | 提供你添加的远程规则集 |
| 地理数据、`.srs` 与内核发布源 | 提供公开 GeoIP / GeoSite、`.srs` 规则集与可选内核归档（`gh-proxy.com`、jsDelivr、`raw.githubusercontent.com`、GitHub MetaCubeX / SagerNet） |
| 连通性探测目标 | 响应测速、诊断与连通性探测（`www.gstatic.com` / Google、`cp.cloudflare.com` / Cloudflare） |
| Cloudflare、Google 与阿里云 DNS | 为 Fake-IP 核验解析主机名 |
| 你选用的代理节点 | 在你使用这些节点时转发流量 |

Crossbow 不会把订阅链接、节点凭据或访问历史发给统计 Worker、反馈入口或本官网。上述第三方按各自政策处理连接数据。本项目未设置这些服务商的数据保留期限。

## 凭据处理

桌面端用 AES-256-GCM 加密本机存储中的订阅链接、下载的订阅内容和节点凭据。数据密钥交给 Windows 当前用户的 DPAPI、macOS 钥匙串，或在可用时交给 Linux Secret Service（例如 GNOME Keyring 或 KWallet）。若 Linux Secret Service 无法保存该密钥，Crossbow 会保留权限受限的密钥文件，载荷仍加密。

- Windows：`%APPDATA%\com.richard.crossbow\`
- macOS：`~/Library/Application Support/com.richard.crossbow/`
- Linux：`~/.local/share/com.richard.crossbow/`（若设置了 `XDG_DATA_HOME`，则为该目录下的 `com.richard.crossbow/`）

该目录中的 `store.json` 保存配置 URL、下载的订阅内容、内容中的节点凭据、覆写和规则集 URL。Crossbow 会密封该文件、快照，以及遗留的损坏备份或旧备份副本。旧的明文文件仍可加载，随后会被改写成密封形式。解密失败时保留原文件。Unix 下自有目录权限为 `0700`、文件为 `0600`。Windows 下文件继承父目录 ACL。

配置包导出使用你设置的密码加密。旧的未加密配置包仍可导入。内核运行期间，`runtime/config.yaml` 保持明文，因为内核直接读取该文件；内核停止后 Crossbow 会密封它。Windows 服务只在其内核运行期间写入 `$INSTDIR\service-runtime`，停止时删除该运行时副本。目录结构见 [数据与日志位置](/guide/data-locations)。

这些凭据只用于本机拉取订阅和运行代理内核，不会上传到统计 Worker 或 Crossbow 账号服务器。订阅或规则集主机仍会收到你让 Crossbow 去拉取的那个地址。

## 保留与删除

统计服务：

- 匿名上报原始记录（`day`、`daily_id`、`platform`、`version`）保留最近 **7 个北京时间自然日**，之后由每日清理任务删除。
- 按平台和版本汇总的每日计数 **不会** 被该任务删除。**本仓库没有为这些汇总配置保留期限。**
- 公开 GitHub 快照行在 **本仓库中没有配置删除任务或保留期限。**
- Worker 日志仅记录定时快照和清理结果。自动请求日志和跟踪已关闭。**Cloudflare 自身的日志保留期限未在本仓库配置。**
- 因为每日标识每个北京时间自然日更换，且不绑定账号，Crossbow 无法查出某一安装的历史原始上报并应请求删除。

本机：

- 本地流量统计保留 30 个本地自然日，文件上限 4 MiB，数据留在本机。
- 本地日志默认保留 7 天，可选 1、3、5、7、15、30 天。
- Windows 卸载会删除程序目录和服务运行缓存，并 **保留** `%APPDATA%\com.richard.crossbow`，因此重装后订阅和设置仍在。
- 本仓库没有会删除数据目录的 macOS 或 Linux 卸载程序。

若要删除本机 Crossbow 数据，先退出应用，再删除上述数据目录。在 Windows 上，若还要去掉程序文件和服务，请先卸载。

## 用户控制

- 在 **设置 → 常规 → 匿名使用统计** 开关匿名统计。
- 在 **设置 → 日志与更新** 关闭自动检查更新。自动下载默认关闭。
- 在配置卡片上选择远程配置是否自动更新及间隔。默认关闭。
- 在「统计」页暂停或清除本地流量统计。
- 在 **设置 → 日志与更新** 更改日志保存和保留天数。
- 仅在你选择时打开反馈表单；粘贴到 GitHub 前先核对诊断或日志。
- 在应用内删除配置、规则集或覆写，或删除数据目录，以去掉本地文件。
- 在浏览器中清除本站数据，可去掉 GitHub Release 缓存以及主题或语言偏好。

## 应用内「反馈问题」入口

点击 **设置 → 日志与更新 → 反馈问题 → 打开反馈表单** 仅会在系统默认浏览器中打开 GitHub Issue 模板选择页（`https://github.com/Richard-Zhang1019/Crossbow/issues/new/choose`），**不会**自动附带日志、诊断信息或任何用户数据。

如需在提交问题时附带排查信息，可在「诊断」页复制白名单脱敏摘要，或在「日志」页导出脱敏日志，自行核对后再手动粘贴。

## 官网隐私与访问统计

本官网为静态站点，当前**未接入**任何第三方统计脚本、广告追踪器或追踪 Cookie。首页与下载页会在浏览器端直接请求 GitHub 公共 Releases API（`https://api.github.com/repos/Richard-Zhang1019/Crossbow/releases/latest`）以获取安装包链接，并将该公开元数据在 `localStorage`（`crossbow-release-cache-v1`）中缓存 10 分钟；主题与语言偏好同样仅保存在浏览器的 `localStorage` 中。Netlify 托管这些静态页面，并接收普通网站请求元数据，包括访客 IP。

未来若计划接入隐私友好的无 Cookie 访问统计，将在上线前先在本页与仓库的 [docs/PRIVACY.md](https://github.com/Richard-Zhang1019/Crossbow/blob/main/docs/PRIVACY.md) 中完整披露服务商、统计维度与留存策略。
