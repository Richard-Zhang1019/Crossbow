# Privacy & Telemetry Disclosure / 隐私与数据披露说明

This disclosure describes Crossbow desktop builds from current `main` sources that the website is generated from. Released v0.16.3 still stores subscription URLs and node credentials as unencrypted JSON and does not perform the Fake-IP DNS verification described below. Current `main` encrypts those local copies as described in section 4. The anonymous reporting fields, endpoint and retention rules have not changed.

Crossbow is a local-first proxy desktop client. Subscription URLs, proxy nodes, routing rules, DNS settings, logs, and browsing traffic are stored on the device. Crossbow does not operate a user-account backend and does not upload those files to a Crossbow server.

本文对照当前 `main` 源码，记录 Crossbow 的外部网络处理、传输数据、处理方、凭据保存、保留/删除和用户控制。已发布的 v0.16.3 仍把订阅链接和节点凭据存成未加密 JSON，也不会执行下文的 Fake-IP DNS 核验。当前 `main` 按第 4 节加密这些本机副本。匿名上报字段、目的地和保留规则没有变化。

Crossbow 是本地优先的代理桌面客户端。订阅链接、节点、分流规则、DNS 设置、日志和访问流量保存在本机。Crossbow 没有用户账号后端，也不会把这些文件上传到 Crossbow 服务器。

Public pages / 公开页面:

- English: https://crossbow-client.netlify.app/guide/privacy/
- 中文: https://crossbow-client.netlify.app/zh/guide/privacy/

---

## 1. External processing / 外部处理

Crossbow itself performs these outbound requests. Destination servers, and any network path in between, can see the connecting IP address as with any HTTPS request.

Crossbow 自身会发出下列出站请求。与普通 HTTPS 请求一样，目标服务器及中间网络路径可以看到连接 IP。

| Processing / 处理 | When it happens / 何时发生 | Destination / 目的地 |
| --- | --- | --- |
| Anonymous usage statistics / 匿名使用统计 | Desktop, at most once per UTC+8 day, if the setting is on / 桌面端在开关开启时，每个北京时间自然日最多成功一次 | `POST https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active` |
| App update check and download / 应用更新检查与下载 | macOS and Windows: 30s after launch and every 6 hours when auto-check is on; also on manual check. Linux builds do not offer in-app updates / macOS 与 Windows：自动检查开启时，启动 30 秒后及之后每 6 小时；也可手动检查。Linux 构建不提供应用内更新 | `https://github.com/Richard-Zhang1019/Crossbow/releases/latest/download/latest.json`, then the release asset URL in that file / 随后下载该文件给出的 Release 资产地址 |
| Subscription fetch / 订阅拉取 | When you import or update a remote profile / 导入或更新远程配置时 | The subscription URL you entered / 你填写的订阅地址 |
| Rule-set fetch / 规则集拉取 | When you save or refresh a remote rule set / 保存或刷新远程规则集时 | The rule-set URL you entered / 你填写的规则集地址 |
| GeoIP / GeoSite and `sing-box` `.srs` downloads / 地理数据与 `sing-box` `.srs` 规则集下载 | When the core runtime is missing GeoIP/GeoSite files, or when `sing-box` uses geoip/geosite rules / 内核运行目录缺少地理数据文件，或 `sing-box` 配置使用 geoip/geosite 规则时 | `gh-proxy.com`, `cdn.jsdelivr.net`, `raw.githubusercontent.com`, and `github.com/MetaCubeX/meta-rules-dat` |
| Core binary download / 内核二进制下载 | Only when you install a missing core (`mihomo` or `sing-box`) in Settings / 仅当你在设置中主动下载缺失内核（`mihomo` 或 `sing-box`）时 | `gh-proxy.com`, `github.com/MetaCubeX/mihomo`, and `github.com/SagerNet/sing-box` |
| Fake-IP DNS verification / Fake-IP DNS 核验 | When protected subscription, rule-set, geo/`.srs`, or core downloads receive a Fake-IP DNS answer / 受保护的订阅、规则集、地理数据/`.srs` 或内核下载收到 Fake-IP DNS 应答时 | DNS over HTTPS to `1.1.1.1` (Cloudflare), with fallback to `8.8.8.8` (Google) or `223.5.5.5` (Alibaba Cloud DNS) on resolver failures / 通过 HTTPS 查询 DNS，解析服务出错时依次回退 |
| Latency tests & diagnostics probes / 测速与诊断探测 | When you run node latency tests, diagnostics, or reachability checks / 进行节点测速、网络诊断或连通性探测时 | `www.gstatic.com`, `cp.cloudflare.com`, or a URL-test target you configured / 或你自定义的测速目标 URL |
| Feedback entry / 反馈入口 | Only when you click the in-app button / 仅在你点击应用内按钮时 | Opens `https://github.com/Richard-Zhang1019/Crossbow/issues/new/choose` in the system browser / 用系统浏览器打开该页 |
| Website download metadata / 官网下载信息 | When a visitor opens the home or download page / 访客打开首页或下载页时 | The visitor's browser requests `https://api.github.com/repos/Richard-Zhang1019/Crossbow/releases/latest` |

When the core is running, update checks and downloads can go through the local mixed port, so GitHub then sees the proxy path rather than a direct connection. Subscription, rule-set, geo/`.srs`, core binary download, and direct statistics requests disable environment-proxy auto-detection.

内核运行时，更新检查和下载可以走本机混合端口，此时 GitHub 看到的是代理路径上的连接。订阅、规则集、地理数据/`.srs`、内核下载和统计直连请求会关闭环境代理自动探测。

The metrics Worker also reads public GitHub repository and Release download counts on a daily schedule. That job does not receive desktop user profiles.

统计 Worker 还会按日读取公开的 GitHub 仓库与 Release 下载计数。该任务不接收桌面用户配置。

---

## 2. Data transmitted / 传输的数据

### 2.1 Anonymous usage statistics / 匿名使用统计

Source: `apps/desktop/src-tauri/src/activity_reporting.rs`, `infra/metrics/src/activity.mjs`

| Item / 项目 | Behavior / 实际行为 |
| --- | --- |
| **Default / 默认** | **Enabled** (`enabled: true`) when `activity-reporting.json` does not exist. If the file exists but cannot be read, reporting stays off. / 文件不存在时默认开启。文件存在但读失败时保持关闭。 |
| **Opt out / 关闭** | **Settings → General → Anonymous usage statistics**（设置 → 常规 → 匿名使用统计）. Takes effect immediately and persists. / 立即生效并在重启后保持。 |
| **Local state / 本地状态** | `<data_dir>/activity-reporting.json`. Unix files are `0600`. Windows inherits the user data-directory ACL. Excluded from config-package backups. / Unix 下为 `0600`；Windows 继承用户数据目录 ACL。不进入配置包备份。 |
| **Request / 请求** | `POST`, `Content-Type: application/json`, 5s timeout, no redirects, success is HTTP `204`. |
| **Frequency / 频次** | At most once per UTC+8 calendar day. Direct delivery allows 1 attempt + 5 retries at `60s, 120s, 300s, 900s, 1800s`. After a direct failure, if the core is running and TUN or system proxy is active, a separate local-proxy budget allows the same 6 attempts through `http://127.0.0.1:<mixed_port>`. |

Exact JSON body / 实际上报 JSON：

```json
{
  "day": 20500,
  "daily_id": "32-char lowercase hex UUID v4, rotated daily",
  "platform": "macos | windows | linux",
  "version": "<app version>"
}
```

- `day`: UTC+8 calendar day index `(unix_secs + 8 * 3600) / 86400`.
- `daily_id`: random 32-character hex ID regenerated every UTC+8 day, used only to drop same-day duplicates. It cannot link one installation across days.
- `platform`: `std::env::consts::OS`.
- `version`: desktop application version.

The report does **not** include subscription URLs, proxy addresses, credentials, node names, routing rules, DNS queries, connection history, traffic content, account names, hostnames, or persistent device IDs. The JSON has no IP field. The metrics database schema stores only `day`, `daily_id`, `platform`, and `version`. The Worker configuration turns off automatic invocation logs and traces.

上报**不包含**订阅链接、代理地址、凭据、节点名、分流规则、DNS 查询、连接历史、流量内容、账号名、主机名或持久设备 ID。JSON 没有 IP 字段。统计库表只保存 `day`、`daily_id`、`platform`、`version`。Worker 配置关闭了自动调用日志和跟踪。

### 2.2 Other desktop requests / 其他桌面请求

- **Update check / 更新检查**: the updater requests the public `latest.json` URL above. The Crossbow source does not add subscription data, node lists, or the anonymous `daily_id` to that request. GitHub still receives ordinary HTTPS metadata, including the connecting IP. This document does not list the updater plugin's exact User-Agent string, because that string is not set in Crossbow source.
- **Update download / 更新下载**: after a new version is found and a download starts, the client fetches the release asset named by `latest.json`. Auto-download is off by default.
- **Subscription fetch / 订阅拉取**: `GET` of the URL you entered, with User-Agent `Crossbow/0.1 (clash-verge-compatible)`. If the URL contains a token or password, that value is sent to the subscription host as part of the URL. The response body and `subscription-userinfo` header stay on the device.
- **Rule-set fetch / 规则集拉取**: `GET` of the URL you entered. Crossbow source passes no custom User-Agent on this call.
- **Geo & `.srs` download / 地理数据与 `.srs` 下载**: `GET` of the public GeoIP/GeoSite and `sing-box` `.srs` files listed above. These requests do not include subscription URLs or node credentials.
- **Core binary download / 内核下载**: `GET` of pinned `mihomo` or `sing-box` release archives only when you install a missing core in Settings, verified against hardcoded SHA-256 digests. No subscription or node data is sent.
- **Fake-IP DNS verification / Fake-IP DNS 核验**: direct HTTPS DNS queries send only the download hostname and DNS query fields (A or AAAA); they do not include the full URL, URL path, query parameters, or credentials. The resolver also sees the connecting IP. If the hostname cannot be verified as public, the client does not connect to that destination.
- **Latency tests & diagnostics probes / 测速与诊断探测**: lightweight `generate_204` HTTP or DNS probes to `www.gstatic.com`, `cp.cloudflare.com`, or a user-configured URL-test target. No subscription URLs, node lists, or account data are sent.
- **Feedback / 反馈**: opening the form sends no logs or diagnostics. GitHub sees the browser request if you continue.

- **更新检查**：更新器请求上述公开 `latest.json`。Crossbow 源码没有把订阅、节点列表或匿名 `daily_id` 加入该请求。GitHub 仍会收到普通 HTTPS 元数据，包括连接 IP。更新器插件的具体 User-Agent 未在 Crossbow 源码中设置，本文不填写该字符串。
- **更新下载**：发现新版本并开始下载后，客户端获取 `latest.json` 给出的 Release 资产。自动下载默认关闭。
- **订阅拉取**：对你填写的地址发 `GET`，User-Agent 为 `Crossbow/0.1 (clash-verge-compatible)`。若地址含令牌或密码，该值会随 URL 发给订阅主机。响应正文和 `subscription-userinfo` 头留在本机。
- **规则集拉取**：对你填写的地址发 `GET`。Crossbow 源码在这次调用中不设置自定义 User-Agent。
- **地理数据与 `.srs` 下载**：`GET` 上述公开 GeoIP/GeoSite 与 `sing-box` `.srs` 文件。请求不包含订阅链接或节点凭据。
- **内核下载**：仅在设置中主动下载缺失的 `mihomo` 或 `sing-box` 时发起 `GET`，并按硬编码 SHA-256 校验。不发送订阅或节点数据。
- **Fake-IP DNS 核验**：直连的 HTTPS DNS 请求仅包含下载目标主机名及 DNS 查询字段（A 或 AAAA），不发送完整 URL、路径、查询参数或凭据。解析服务也会看到连接 IP。无法验证目标为公网地址时，客户端不会连接该目标。
- **测速与诊断探测**：向 `www.gstatic.com`、`cp.cloudflare.com` 或用户配置的测速目标 URL 发起轻量 `generate_204` HTTP 或 DNS 探测。不发送订阅链接、节点列表或账号数据。
- **反馈**：打开表单时不附带日志或诊断。若你继续访问，GitHub 会看到浏览器请求。

### 2.3 Website / 官网

The website is a static Astro site. The repository currently includes no third-party analytics scripts, advertising trackers, or tracking cookies. Home and download pages request GitHub's public Releases API from the visitor's browser and cache that public metadata for 10 minutes in `localStorage` (`crossbow-release-cache-v1`). Theme and language preferences stay in the browser's `localStorage`.

官网是静态 Astro 站点。仓库当前未接入第三方统计脚本、广告追踪器或追踪 Cookie。首页和下载页由访客浏览器请求 GitHub 公共 Releases API，并把该公开元数据在 `localStorage`（`crossbow-release-cache-v1`）中缓存 10 分钟。主题和语言偏好只保存在浏览器 `localStorage`。

Before any cookie-free website analytics is added, this document and the website privacy pages will be updated first.

若以后接入无 Cookie 的官网访问统计，会先更新本文和官网隐私页。

---

## 3. Processors / 处理方

| Processor / 处理方 | Role / 角色 | Data involved / 涉及数据 |
| --- | --- | --- |
| Cloudflare Workers and D1 (`crossbow-metrics` / `crossbow-stats`) | Receives anonymous activity reports; stores daily GitHub snapshots / 接收匿名活跃上报；保存 GitHub 日快照 | The four report fields; connecting IP at the HTTPS edge; public GitHub counts / 上述四个上报字段；HTTPS 边缘上的连接 IP；公开 GitHub 计数 |
| GitHub | Hosts source, Releases, update files, the Releases API, and the feedback issue forms / 托管源码、Release、更新文件、Releases API 和反馈 Issue 表单 | Ordinary HTTPS metadata for those requests; any text you submit in a GitHub issue / 这些请求的普通 HTTPS 元数据；你在 Issue 中自行提交的文本 |
| Netlify | Hosts the static website at `crossbow-client.netlify.app` / 托管静态官网 | Ordinary website request metadata, including visitor IP / 普通网站请求元数据，包括访客 IP |
| Your subscription provider / 你的订阅服务商 | Serves the subscription you imported / 提供你导入的订阅 | The subscription URL, including any embedded credential, plus connecting IP / 订阅地址（含其中的凭据）以及连接 IP |
| Your rule-set host / 你的规则集托管方 | Serves a remote rule set you added / 提供你添加的远程规则集 | The rule-set URL and connecting IP / 规则集地址和连接 IP |
| Geo, `.srs`, and core release hosts (`gh-proxy.com`, jsDelivr, `raw.githubusercontent.com`, GitHub MetaCubeX / SagerNet) | Serve public GeoIP/GeoSite, `.srs` rule sets, and optional core archives / 提供公开地理数据、`.srs` 规则集与可选内核归档 | Connecting IP for those downloads / 这些下载的连接 IP |
| Connectivity probe hosts (`www.gstatic.com` / Google, `cp.cloudflare.com` / Cloudflare) / 连通性探测目标 | Answer latency tests, diagnostics, and reachability probes / 响应测速、诊断与连通性探测 | Connecting IP and lightweight probe request (no subscription or account data) / 连接 IP 与轻量探测请求（不含订阅或账号数据） |
| Cloudflare, Google and Alibaba Cloud DNS / Cloudflare、Google 与阿里云 DNS | Resolve hostnames for Fake-IP verification / 为 Fake-IP 核验解析主机名 | Queried hostname, DNS query fields and connecting IP / 查询的主机名、DNS 查询字段与连接 IP |
| Your selected proxy nodes / 你选用的代理节点 | Carry proxied traffic when you use them / 在你使用代理时转发流量 | Traffic handled by that node under the provider's own policy / 该节点按其自身政策处理的流量 |

Crossbow does not send subscription URLs, node credentials, or browsing history to the metrics Worker, GitHub feedback entry, or the website.

Crossbow 不会把订阅链接、节点凭据或访问历史发给统计 Worker、GitHub 反馈入口或官网。

These third parties process connection data under their own policies. This repository does not set their retention periods.

上述第三方按各自政策处理连接数据。本仓库未设置这些服务商的数据保留期限。

---

## 4. Credential handling / 凭据处理

Desktop Crossbow encrypts subscription URLs, downloaded subscription content, node credentials, and other secrets in local store files with AES-256-GCM. The data key is protected with the operating system where that is the normal method: Windows DPAPI for the current user, macOS Keychain, and Linux Secret Service (for example, GNOME Keyring or KWallet) when it is available. If Linux Secret Service cannot store the key, Crossbow keeps a `0600` key file beside the data directory and still encrypts the payloads. Crossbow does not use a home-made cipher.

桌面端用 AES-256-GCM 加密本机存储中的订阅链接、下载的订阅内容、节点凭据和其他秘密。数据密钥在系统提供常规保护时交给操作系统：Windows 使用当前用户的 DPAPI，macOS 使用钥匙串，Linux 在可用时使用 Linux Secret Service（例如 GNOME Keyring 或 KWallet）。若 Linux Secret Service 无法保存该密钥，Crossbow 会在数据目录旁保留权限为 `0600` 的密钥文件，载荷仍加密。Crossbow 不使用自制密码算法。

Actual storage / 实际保存方式:

- Remote profile URLs, downloaded subscription content, node credentials inside that content, overrides, and rule-set URLs are stored in local `store.json`.
- Data directories:
  - Windows: `%APPDATA%\com.richard.crossbow\`
  - macOS: `~/Library/Application Support/com.richard.crossbow/`
  - Linux: `~/.local/share/com.richard.crossbow/`, or `$XDG_DATA_HOME/com.richard.crossbow/` when `XDG_DATA_HOME` is set
- `store.json`, its snapshots, and leftover `store.json.corrupt-*` / `store.json.bak-*` copies are sealed. Existing plaintext files still load, then Crossbow rewrites them in the sealed form. A failed decrypt leaves the file unchanged and does not replace it with defaults.
- Before each save, Crossbow keeps up to 5 snapshots under `snapshots/`. Those snapshots use the same protection as `store.json`.
- Unix: owned directories `0700`, files `0600`. Windows: files inherit the parent directory ACL; the code does not apply a separate Windows ACL migration.
- Config-package export is encrypted with a password you choose, using PBKDF2-SHA256 and AES-256-GCM. Older unencrypted packages can still be imported. The package has to stay portable across machines, so it is not bound to this computer's DPAPI, Keychain, or Secret Service.
- While the proxy core is running, `runtime/config.yaml` must stay plaintext because mihomo and sing-box read that file directly. After the core stops, and on the next start if no core was adopted, Crossbow seals that runtime copy. The Windows service writes `$INSTDIR\service-runtime\<SID>\runtime.yaml` only while the service-managed core is running and deletes it on stop; leftover copies from a crash are removed the next time the service starts.

- 远程配置 URL、下载的订阅内容、内容中的节点凭据、覆写和规则集 URL 保存在本机 `store.json`。
- 数据目录：Windows 为 `%APPDATA%\com.richard.crossbow\`；macOS 为 `~/Library/Application Support/com.richard.crossbow/`；Linux 为 `~/.local/share/com.richard.crossbow/`（若设置了 `XDG_DATA_HOME`，则为该目录下的 `com.richard.crossbow/`）。
- `store.json`、快照，以及遗留的 `store.json.corrupt-*` / `store.json.bak-*` 副本都会密封保存。旧的明文文件仍可加载，随后会被改写成密封形式。解密失败时保留原文件，不会改写成默认配置。
- 每次保存前最多保留 5 份 `snapshots/` 快照，保护方式与 `store.json` 相同。
- Unix：自有目录 `0700`、文件 `0600`。Windows：文件继承父目录 ACL；代码不做单独的 Windows ACL 迁移。
- 配置包导出使用你设置的密码加密，算法为 PBKDF2-SHA256 与 AES-256-GCM。旧的未加密配置包仍可导入。配置包需要能在另一台机器上打开，因此不绑定本机的 DPAPI、钥匙串或 Secret Service。
- 代理内核运行期间，`runtime/config.yaml` 必须保持明文，因为 mihomo 和 sing-box 直接读取该文件。内核停止后，以及下次启动且没有收养到仍在运行的内核时，Crossbow 会密封这份运行时副本。Windows 服务只在服务托管内核运行期间写入 `$INSTDIR\service-runtime\<SID>\runtime.yaml`，停止时删除；崩溃留下的副本会在服务下次启动时删除。

These credentials are used locally to fetch subscriptions and to run the proxy core. They are not sent to the metrics Worker or to a Crossbow account server. A subscription or rule-set host necessarily receives the URL you asked Crossbow to fetch.

这些凭据只用于本机拉取订阅和运行代理内核，不会发给统计 Worker 或 Crossbow 账号服务器。订阅或规则集主机必然会收到你让 Crossbow 去拉取的那个地址。

The local controller channel uses a random secret on a Unix domain socket or Windows named pipe, or on loopback for service-managed cores. That secret stays on the device.

本机控制通道在 Unix domain socket 或 Windows named pipe 上使用随机 secret；服务托管内核走 loopback。该 secret 留在本机。

---

## 5. Retention and deletion / 保留与删除

### 5.1 Metrics service / 统计服务

Sources: `infra/metrics/src/activity.mjs`, `infra/metrics/src/worker.mjs`, `infra/metrics/migrations/0002_activity_reports.sql`, `infra/metrics/wrangler.jsonc`

- `activity_reports` keeps the most recent **7 Beijing calendar days**. The daily prune job runs at Beijing 00:05 and deletes rows whose `day` is older than that window. Tests confirm that totals remain after raw rows are pruned.
- `activity_daily_totals` stores only `(day, platform, version, devices)` counts. The prune job does not delete this table. **No retention period for these aggregate totals is configured in the repository.**
- `github_daily_snapshots` stores public GitHub star and download-count snapshots. **No deletion job or retention period for this table is configured in the repository.**
- Worker logs are enabled for scheduled snapshot and prune results. Automatic invocation logs and traces are disabled. **Cloudflare's own log retention period is not configured in this repository.**
- Because `daily_id` changes every UTC+8 day and is not tied to an account, Crossbow cannot look up one person's historical reports in order to delete them on request. After 7 Beijing days, the raw report rows for that window are removed by the prune job. Aggregate counts remain.

- `activity_reports` 保留最近 **7 个北京时间自然日**。每日北京时间 00:05 的清理任务会删除窗口之外的行。测试确认原始行清理后汇总计数仍在。
- `activity_daily_totals` 只保存 `(day, platform, version, devices)` 计数。清理任务不删除这张表。**仓库没有为这些汇总计数配置保留期限。**
- `github_daily_snapshots` 保存公开的 GitHub Star 与下载计数快照。**仓库没有为这张表配置删除任务或保留期限。**
- Worker 日志用于记录定时快照和清理结果。自动调用日志和跟踪已关闭。**Cloudflare 自身的日志保留期限未在本仓库配置。**
- 因为 `daily_id` 每个北京时间自然日更换，且不绑定账号，Crossbow 无法按人查出历史原始上报并应请求删除。满 7 个北京时间自然日后，该窗口的原始行由清理任务删除。汇总计数仍保留。

This disclosure follows the metrics code in the repository. It does not independently inspect the live Cloudflare D1 database.

本文依据仓库中的统计代码。本次没有单独检查线上 Cloudflare D1 数据库内容。

### 5.2 Local device / 本机

- Anonymous-reporting state remains in `activity-reporting.json` until you delete the data directory.
- Local traffic statistics stay in `traffic-stats.json` for 30 local days, with a 4 MiB file cap that can drop older days sooner. They stay on the device.
- Local logs default to 7 days; you can choose 1, 3, 5, 7, 15, or 30 days. Turning log saving off stops new writes and does not delete existing files.
- `store.json` and its snapshots remain until you delete profiles in the app or delete the data directory.
- Windows uninstall removes the install directory and `$INSTDIR\service-runtime`. The uninstaller intentionally leaves `%APPDATA%\com.richard.crossbow` in place, including recovery journals. Reinstalling therefore keeps subscriptions and settings.
- This repository does not contain a macOS or Linux uninstaller that deletes the data directory. Removing the application files does not by itself document deletion of that directory.

- 匿名统计状态留在 `activity-reporting.json`，直到你删除数据目录。
- 本地流量统计保存在 `traffic-stats.json`，保留 30 个本地自然日；文件上限 4 MiB，超限时可能更早丢掉较旧日期。这些数据留在本机。
- 本地日志默认保留 7 天，可选 1、3、5、7、15、30 天。关闭日志保存只停止新写入，不删除已有文件。
- `store.json` 及其快照一直保留，直到你在应用内删除配置或删除数据目录。
- Windows 卸载会删除安装目录和 `$INSTDIR\service-runtime`。卸载程序有意保留 `%APPDATA%\com.richard.crossbow`，其中包括恢复用 journal。因此重装后订阅和设置仍在。
- 本仓库没有会删除数据目录的 macOS 或 Linux 卸载程序。只移除应用程序文件，并不等于删除该数据目录。

To delete local Crossbow data, quit the app and delete the data directory listed above. On Windows, uninstall first if you also want the program files and service removed.

若要删除本机 Crossbow 数据，先退出应用，再删除上述数据目录。在 Windows 上，若还要去掉程序文件和服务，请先卸载。

---

## 6. User controls / 用户控制

- Turn anonymous statistics off or on: **Settings → General → Anonymous usage statistics**.
- Turn automatic update checks off: **Settings → Logs & updates → Check for updates automatically**. Manual **Check for updates** remains available on macOS and Windows.
- Leave automatic update download off, or turn it on, in the same Logs & updates section. Default is off.
- Choose whether a remote profile updates itself, and the interval, on the profile card. Default interval is off (`0`).
- Pause or clear local traffic statistics on the **Stats** page.
- Change log saving and retention under **Settings → Logs & updates**.
- Open feedback only if you choose to: **Settings → Logs & updates → Feedback → Open feedback form**. Review any diagnostics or logs locally before pasting them into GitHub.
- Delete a profile, rule set, or override in the app to remove it from the local store. Delete the data directory to remove remaining local files.
- Website theme and language stay in the browser; clearing site data removes the GitHub release cache and those preferences.

- 开关匿名统计：**设置 → 常规 → 匿名使用统计**。
- 关闭自动检查更新：**设置 → 日志与更新 → 自动检查更新**。macOS 与 Windows 仍可手动检查更新。
- 同一「日志与更新」页可保持或打开自动下载更新。默认关闭。
- 在配置卡片上选择远程配置是否自动更新及间隔。默认关闭（`0`）。
- 在「统计」页暂停或清除本地流量统计。
- 在 **设置 → 日志与更新** 更改日志保存和保留天数。
- 仅在你选择时打开反馈：**设置 → 日志与更新 → 反馈问题 → 打开反馈表单**。粘贴到 GitHub 前先在本地核对诊断或日志。
- 在应用内删除配置、规则集或覆写，即可从本地库移除。删除数据目录可去掉剩余本地文件。
- 官网主题和语言保存在浏览器中；清除站点数据会去掉 GitHub Release 缓存和这些偏好。

---

## 7. In-app feedback / 应用内反馈

Source: `apps/desktop/src-tauri/src/commands/feedback.rs`

**Settings → Logs & updates → Feedback → Open feedback form** only opens `https://github.com/Richard-Zhang1019/Crossbow/issues/new/choose` in the system browser. The action adds no query parameters, logs, or diagnostic data, and it does not pass through a Crossbow backend.

If you want troubleshooting text in an issue, copy the whitelist-sanitized summary from **Diagnostics** or export sanitized logs from **Logs**, review the text locally, and paste it yourself.

**设置 → 日志与更新 → 反馈问题 → 打开反馈表单** 只会用系统浏览器打开上述 GitHub 页面。该动作不附加查询参数、日志或诊断数据，也不经过 Crossbow 后端。

若要在 Issue 中附带排查信息，可在「诊断」页复制白名单脱敏摘要，或在「日志」页导出脱敏日志，自行核对后再粘贴。
