# 桌面验收：可复跑场景与实机记录

本文回答两个问题：**下次怎么用同一条命令复跑关键桌面场景**，以及**某个版本在真实机器上验收到了哪一步**。
模拟结果与原生结果按 [QUALITY.md §5](QUALITY.md) 分开记录，不相互替代。

## 1. 可复跑入口（模拟环境）

```sh
pnpm install --frozen-lockfile       # Node.js 22+、pnpm 9
pnpm verify:desktop                 # 全部场景（headless）
pnpm verify:desktop --scenario 2   # 只跑一个场景
pnpm verify:desktop --headed       # 显示浏览器
```

- 工作方式：vite dev 按生产代码原样渲染页面；`addInitScript` 注入
  `__TAURI_INTERNALS__` 桩（`scripts/dev/verify-lib.mjs`），IPC 夹具由场景通过
  `window.__cb` 控制迟到、失败与事件顺序。playwright-core 只驱动系统已装浏览器
  （`CB_CHROME_BIN` 可指定），不下载浏览器二进制。
- Vite 使用临时回环端口和独立缓存。模拟页面只允许连接该回环服务，夹具不调用真实订阅、内核、系统代理或 TUN。
- 未注册 IPC、页面异常和非回环请求会让场景失败。失败记录包含场景、提交、浏览器版本、视口、截图、IPC 计数和控制台错误。默认写入系统临时目录，可用 `CB_VERIFY_ARTIFACTS_ROOT` 指定目录。
- CI 在纯前端改动时用 frontend 作业，在同时有 Rust 和前端改动时用 Linux foundation 作业。两条路径共用命令，失败时上传 `desktop-scenario-evidence`。原生验收单独记录。

### 场景清单

| # | 场景 | 驱动点 | 固化的回归 |
| --- | --- | --- | --- |
| 1 | 配置快切忽略同名节点旧结果 | 从页头切换配置，新快照渲染后释放旧测速应答 | 同名节点保留新快照延迟，后端收到结束旧任务的请求 |
| 2 | 测速取消后停止派发 | 测速期间等待周期刷新，释放第一批、取消，再释放迟到结果 | 刷新后继续派发，取消后派发数冻结，已完成结果与未完成的取消状态保留 |
| 3 | 诊断原样本和恢复样本及导出白名单 | 故障证据、过期与复检事件、预览与复制按钮 | 两种故障状态正确展示，复制结果与白名单摘要一致 |
| 4 | 默认和最小窗口的焦点与滚动 | 使用 Tauri 配置的两种尺寸，遍历中英文和明暗主题的八种组合 | 导航可点，页脚可见；Tab 到端口编辑时滚动到视口，Enter 打开，Escape 恢复焦点 |

中英文与明暗主题经 `ui://lang` / `ui://theme` 事件热切换（设置页同一路径），无需重载。

- 专项生产组件检查（各自输出截图证据，CI 跑同一命令）：`scripts/dev/verify-dns-settings.mjs`（#598 DNS 设置）、
  `scripts/dev/verify-dns-probe.mjs`（#603 DNS 解析路径：折叠态、系统/内核两侧状态、未知字段、历史边界与清除、
  复制摘要脱敏、深色 + 英文 + 最小窗口）。

## 2. 实机验收记录

模板（追加新行，不改旧行；一条记录一个提交/构建号）：

```markdown
### YYYY-MM-DD · <场景/场景组>
- 提交/构建：<commit 短 hash 或安装包版本>
- 平台：<macOS 27.2 arm64 / Windows 11 x64 / …>
- 内核：<mihomo v1.19.x / sing-box 1.14.x；来源：内置下载/自带>
- 代理模式：<系统代理 / TUN / 直连；含端口>
- 操作：<按场景清单执行的步骤；网络矩阵沿用 #502/#503>
- 预期出口：<与场景清单逐条对应>
- 结果：<逐条通过/失败；失败附证据路径或 issue 链接>
- 与模拟覆盖差异：<真实系统代理、TUN、托盘、真实流量中本次覆盖了哪些>
```

### 2026-11-22 · #624 评审修订

DNS 专项补齐同地址族对比、配置代次/PID 归属、单条清除和取消/切换后迟到结果丢弃。控制器响应限制 256 KiB，阻塞 OS 查询最多一个。内核接口查询不等同逐连接业务路径，说明及证据见 [v02](designs/2026-11-22-dns-probe/v02/SPEC.md)。

本地后端 358 项、DNS 最终专项 9 项、前端 47 项及生产组件回归通过；隔离真实 mihomo 正常 A/NXDOMAIN 查询通过。本次未复验 sing-box、上游 TLS 故障及安装版真实业务链路，推送后 CI 状态未知。

### 2026-11-22 · #603 DNS 解析路径（模拟 + 隔离真实内核）

- 提交/构建：`feat/603-dns-probe`（基于 main `e068a68`，PR 提交时以分支 HEAD 为准）
- 平台：macOS 27.2 arm64，node v24.20.0，本机 Chrome，vite 临时回环端口
- 内核：mihomo v1.19.32、sing-box 1.14.2（隔离回环控制器；未改系统代理、TUN 或用户配置）
- 代理模式：直连；控制器为 `127.0.0.1` 临时端口，查询上游 1.1.1.1
- 操作：`node scripts/dev/verify-dns-probe.mjs`（生产组件 + IPC 桩，7 张截图）；
  `CROSSBOW_CORE_BIN=<mihomo> cargo test --lib --manifest-path apps/desktop/src-tauri/Cargo.toml real_core_dns_query -- --ignored`
- 结果：通过。UI 覆盖折叠、非法域名行内错误、系统成功/内核 NXDOMAIN、内核未运行、历史 5 条上限与清除、
  复制摘要与脱敏、深色最小窗口不横向溢出；真实 mihomo `/dns/query` 对 `example.com` 返回 Status 0 且有应答，
  对不存在域名返回 Status 3。
- 与模拟覆盖差异：sing-box 只手动验证了同形 JSON 应答（`Server: internal`，无上游信息），未接桌面 UI；
  未在安装版里点击验证，也未覆盖真实业务流量下的内核 DNS 查询（需系统代理/TUN 场景）。

### 2026-11-15 · 场景 1-4（模拟环境，框架首跑）

- 提交/构建：`6fc7b77`（feat/verify-scenarios，基于 main `ccc547d`）
- 平台：macOS 27.2 arm64，node v24.20.0，Google Chrome（本机），vite dev 5199
- 内核：不适用（IPC 桩；`core_status` 夹具恒 Running）
- 代理模式：不适用（`sysproxy_status` 夹具关、TUN 夹具关）
- 操作：`node scripts/dev/verify-scenarios.mjs` 连续两轮
- 预期出口：四场景全部通过（两轮均 4/4：5.2s / 3.4s / 1.4s / 1.7s）
- 结果：通过。两轮无未知 IPC 命令、无 pageerror；证据目录为临时目录（未留存，
  以 CI frontend job 的每次运行为准）
- 与模拟覆盖差异：真实系统代理/TUN 切换、托盘断链恢复、真实内核时序、
  真实出口流量**本次未覆盖**——按下述原生记录补齐

### 2026-11-16 · macOS 原生窗口端口编辑（场景 4 部分）

- 安装版 Crossbow v0.14.4，macOS 27.2 arm64，mihomo v1.19.32。
- 系统代理已启用，TUN 关闭。使用现有正常大小窗口、中文和浅色主题。
- 从概览进入「设置 → 网络与内核」，打开混合端口编辑，按 Escape 取消，再返回概览。
- 检查结果通过。打开编辑后原生 WebView 的焦点落在端口输入框，Escape 后回到「修改」按钮，原端口值保留。返回概览时系统代理与 TUN 状态符合原状态。
- 本次记录覆盖安装版的原生端口编辑焦点。最小窗拖拽、托盘关窗恢复、系统代理或 TUN 切换、真实出口流量均未执行。

### 2026-11-16 · 关窗后台恢复 + 恢复前换核 superseded（实机，#505/#502 部分）

- 提交/构建：本地 `tauri build --no-bundle`（main `2590924`）；已装 v0.14.4 作对照
  （无金丝雀功能——该功能随 #505 入 main，晚于 v0.14.4 发版）。
- 平台：macOS 27.2 arm64（Apple M2）；内核：mihomo v1.19.32（应用托管）。
- 代理模式：系统代理接管（混合端口 7898，Wi-Fi + Thunderbolt Bridge 双服务），
  TUN 关闭；真实出口（用户日常节点）。
- 操作：关闭主窗口进托盘待机 → `SIGSTOP` 内核注入代理超时（超时类故障；
  TLS 失败类未做实机注入，模拟已覆盖）→ 等金丝雀捕获（120s 节奏）→ `SIGCONT`
  → 等恢复记录 → 重开主窗口核对诊断页故障卡。变体：二次故障捕获后、恢复前
  `kill -9` 内核（上下文变更）→ 验证 superseded。
- 预期出口：故障证据含主探针超时 + 独立复核超时、直连基准双 204（定位故障在
  代理层）、恢复探针 204、系统代理指向逐服务记录、无凭据泄露；变体中旧故障
  标记 superseded 不被误标恢复，previous 保留可展开。
- 结果：通过。STOP 12:10:51 → 捕获 12:12:11（primary/review 均 timeout）→
  CONT 12:12:31 → 恢复 12:14:13（ok/204）；重开后诊断卡与文件证据逐字段一致
  （窗口截图核对）。变体：二次捕获 12:27:55 → kill 12:28:05 → 换核后下一轮
  金丝雀将 latest 标记 superseded=True（resolved 保持 None），previous（已验证
  恢复）保留。CONT 后首个请求失败约一次（冻结期上游连接被对端断开），数秒内
  自愈——已知语义，与证据模型一致。
- 与模拟覆盖差异：本次为真实内核 + 真实系统代理 + 托盘待机 + 真实出口流量；
  未覆盖：真实 Wi-Fi↔热点切网、睡眠唤醒、IPv6-only（#502 主服务识别缺口待修）、
  双接管、Windows。
- 附带实测缺陷（已立 issue）：#518 收养内核死亡不自愈且重启陷入收养循环；
  #519 退出恢复系统代理触发管理员授权弹窗并阻塞退出。恢复服务时确认：手动
  spawn 内核 + 写入描述符后应用可正常收养（收养装配路径可用）。

### 2026-11-16 · IPv6-only 宿主实测（#502 主服务识别修复）

- 提交/构建：`b940f17` + 宿主 ignored 测试（accept/502-ipv6-primary）。
- 平台：macOS 27.2 arm64；网络：Wi-Fi 双栈（IPv4 192.168.2.x + 全局 IPv6
  2408:8340::/64，两族默认路由均在 en0）→ 临时 `networksetup -setv4off Wi-Fi`
  进入真 IPv6-only（IPv4 默认路由消失，IPv6 默认路由仍 en0）→ 自包含脚本
  自动恢复 DHCP（一次授权，窗口约 15 秒）。
- 操作：宿主 ignored 测试（`cargo test -- --ignored`，直接调用生产
  `primary_service()`）分别在双栈基线与 IPv6-only 窗口内运行。
- 预期出口：IPv6-only 下 `primary_service()` 经 IPv6 默认路由解析出主服务，
  不得返回 None（修复前行为）。
- 结果：通过。双栈基线 ok；IPv6-only 窗口内 ok（`primary_service_resolves_
  the_host_default_service ... ok`）；窗口结束后 DHCP 自动恢复（新租约）、
  代理 204、直连正常。用户侧 IPv4 流量中断约 15 秒（预期内，已事先确认）。
- 剩余待验：IPv6-only 下**完整恢复链路**（断连事件 → 恢复任务不再退出 →
  实际 Reapply 成功）需要更长时间窗口的切网场景；本次覆盖的是识别层在真实
  IPv6-only 路由表下的行为（修复前该层直接返回空）。

### 2026-11-16 · 切网矩阵三模式（实机，#502）

- 提交/构建：同窗口（main `2590924` 本地构建）。平台/内核同上；出口：用户
  日常节点，热点为 iPhone 个人热点（172.20.10.1）。
- 操作：三模式各做「原 Wi-Fi → 热点 → 原 Wi-Fi」双向切换，每次切完立即核对
  路由/系统代理/内核/连通性/故障记录；TUN 轮以 2 秒采样记录路由轨迹。
- 结果：**三轮双向全部通过**。
  ① 仅系统代理：双向无缝，网关切换后代理指向不变、内核无重启、无故障记录
  （恢复任务判定 Keep，无活可干——正确行为）。
  ② 仅 TUN：TUN 内核来自 `tun-binaries/`（pid 24657）；utun6（198.18.0.1）
  的 41 条细分前缀劫持路由在两次接口切换中**全程未被清除**，default 平滑迁移，
  劫持路径 204 正常。路由轨迹含完整切换瞬间（18:27:46→18:27:48 两采样间完成）。
  ③ 双接管：系统代理 7898 保持 Enable 无漂移（系统代理事件恢复被门控跳过，
  正确）；utun 路由无残留/无重复劫持；单内核实例同时服务 mixed-port 与 TUN
  入站，decision.log 零新行（零重启），两条路径分别 204。
- 观察：TUN 模式内核与显式代理内核不同目录（`tun-binaries/`），核对内核存活
  时两者都要查。
- 还原核对：关闭 TUN 只拆网络面（utun 接口与劫持路由全部移除），
  tun-binaries 内核进程**复用**、继续以显式代理模式服务（零中断、不换二进制），
  系统代理保持接管——「运行中」语义与用户预期一致。
- 剩余待验：双接管下长时间睡眠唤醒、事件密集（快速反复切网）、第三方 VPN/
  PAC 介入、登录门户场景。

### 2026-11-16 · 睡眠唤醒恢复（实机，#502 第一轮）

- 提交/构建：同上窗口（本地 `tauri build --no-bundle`，main `2590924`）。
- 平台/内核/代理模式：同上（系统代理接管 7898，TUN 关）。
- 操作：锁屏合盖睡眠数分钟 → 唤醒后不开窗口直接访问代理站点（第一轮）；
  再次锁屏合盖 → 唤醒后打开主窗口（第二轮）。
- 预期出口：唤醒后代理自动恢复；故障证据正确记录唤醒期失败；无 webview
  崩溃。
- 结果：通过。第一轮故障证据精确对应体感：主探针 TLS 失败（16:12:59，唤醒
  期网络栈恢复中）→ 独立复核 ok（16:13:17）→「采集时代理路径可达」自动恢复
  （约 18 秒，用户体感「十几秒」）。第二轮主窗口白屏 3-4 秒后 UI 正常、代理
  可用；webview 心跳无 >5s 间隙、无 JS 错误——定性为待机销毁后窗口重建 +
  唤醒期冷渲染耗时（观察项：若日常非唤醒场景复现白屏再立 issue）。
- 附带确认：15:39 双 TLS 失败旧记录（服务手动恢复期间捕获）被正确标记
  superseded，未污染当前态——上下文变更语义在唤醒场景同样成立。
- 剩余：唤醒双接管、切网矩阵（Wi-Fi↔热点/有线）、事件密集与第三方 VPN/
  PAC/登录门户场景待验。

### 2026-11-17 · IPv6-only 完整恢复链路（实机，#502 识别层修复后的全链验证）

- 提交/构建：安装版 v0.15.0 + 验证构建（含 #502/#518/#526/#519 修复）。
- 场景：一条授权脚本在 Wi-Fi 上同时制造「IPv6-only（setv4off）+ 系统代理
  Missing（清空三槽位）」——比真实切网更严苛：代理设置丢失 + 无 IPv4 默认
  路由并存。窗口约 3.5 分钟后自动恢复 DHCP；脚本本身不含任何恢复代理的命令。
- 预期出口：恢复任务在 IPv6-only 下识别主服务（#502 修复前该层直接返回空）→
  发现代理 Missing → 实际 Reapply 写回混合端口。
- 结果：**通过**。决定性证据：脚本无恢复命令，而窗口结束后（及窗口内）scutil
  恢复为 127.0.0.1:7898 enabled、sysproxy journal 更新为 port 7898 双服务快照
  ——代理写回只能来自应用恢复任务的 Reapply。内核日志在窗口内持续报
  「自动选择 failed multiple times, activate health check」（IPv6-only 下
  IPv4 节点出口不可达的真实故障环境）。系统 DNS 为 IPv6 链路本地地址
  （fe80::5%en0），直连基准域名探测在 IPv6-only 下可用，恢复链未卡在
  evidence 环节。
- 附带取证（#518 第二次实机闭环，自然死亡非注入）：00:27:12
  adopted-watch 报收养内核 67050 真实死亡（原因未明，非验收注入）→ 2 秒内
  #518 自愈自动 spawn 10536 → 服务无中断。至此 #518 有一次注入（23:57）+
  一次自然死亡（00:27）两次完整闭环。
- 口径说明：窗口内故障取证 canary 无新增记录——系统代理被清空后 canary 的
  active 判定不成立（代理未开启不属于代理故障，按设计不记录）；「断连事件
  被记录」的载体是恢复任务的实际执行（Reapply 已发生），非故障证据卡。
- 剩余待验（#502 全局）：事件密集切网、第三方 VPN/PAC 介入、登录门户、
  双接管下睡眠唤醒。

### 2026-11-18 · 双接管睡眠唤醒 + 事件密集切网（实机，#502）

- 提交/构建：安装版 v0.15.1（含 #518/#519/#526/#536 全部修复）。
- 平台/内核/代理模式：macOS 27.2 arm64；TUN（tun-binaries 内核）+ 系统代理
  双接管，混合端口 7898；出口：用户日常订阅。
- 操作 D：17:20 切双接管 → 17:20:30 合盖睡眠（中途 DarkWake 一次）→
  17:25:48 唤醒 → 立即核对。
- 操作 E：随后多轮 Wi-Fi ↔ 热点快速切换（间隔约 10 秒），停热点后核对。
- 预期出口：唤醒后双接管完整保持、无重复重启；密集切网无失败重试循环、
  路由无残留、无通知轰炸；最终态正确。
- 结果：**两项通过**。
  D：唤醒后 utun 设备重建（utun6 → utun7，内核重建设备的自愈行为），
  41 条细分劫持路由完整；系统代理 7898 无漂移；内核 48484 零重启；
  唤醒后 37 秒内核对双路径均 204。金丝雀未捕获唤醒期故障（恢复窗口短于
  120s 轮询间隔，无失败暴露）。
  E：内核同一 pid 贯穿多轮切换（零重启）；decision.log 密集切换期无新行
  （无重启循环）；恢复失败/健康检查告警 0 条（无通知轰炸）；劫持路由 41
  条在位；双路径 204（热点链路 2.3s/1.6s 属链路本身延迟）；金丝雀未捕获
  新故障——切换足够快，每次都在探针窗口内恢复（Keep，正确行为）。
- 对照证据：昨晚（11-17 20:37）有一条真实故障记录（主探针/复核双 TLS
  失败，2 分钟后自愈恢复 204）——用户当时报告的「无法连接网络」即该次；
  证据卡正确捕获并展示，随后自动恢复。说明故障取证与自愈在真实故障下
  工作正常，本次验收的切换/唤醒未暴露失败窗口属更好结果而非缺测。
- 剩余待验（#502）：第三方 VPN/PAC 介入、登录门户、事件等待期切换配置
  或关闭接管、缺少后台写权限。

### 2026-11-18 · 事件等待期 UI 操作（实机，#502 清单收官）

- 提交/构建：安装版 v0.15.1；双接管（TUN + 系统代理），热点环境。
- 操作：切网事件触发后，在恢复任务 SETTLE（8s）窗口内经 AXPress 关闭
  系统代理；同窗口后段重新开启；周期结束后核对终态。
- 预期出口：恢复任务被 current() 检查作废、不覆盖用户的关闭动作；
  手动开启不被 Reapply 冲突；周期结束终态一致；无恢复失败通知。
- 结果：**通过**。关闭态 HTTPEnable=0（恢复任务作废 ✓）；重开
  HTTPEnable=1:7898；15 秒后终态保持开启；decision.log 无冲突痕迹；
  recovery failed 0 条。窗口内的 UI 操作与恢复任务互不干扰。
- #502 清单至此全部覆盖：双接管切网/睡眠、事件密集、事件等待期 UI 操作、
  仅系统代理/仅 TUN 各轮、IPv6-only（识别层 #521 + 全链语义决策 #547）。
  未覆盖且需要特定环境的：第三方 VPN/PAC 介入、登录门户（环境不具备）。
- 附带：#547 决策（选项 1）已落地为 sysproxy-lost 检测 + Home 横幅引导
  （PR #550）；TUN 吞吐基准（mixed-port 8.85/8.68 MB/s 双采样 + TUN 路径
  证据，直连归因需内核级抓包标待验）待归档进 #503。

### 2026-12-06 · macOS 切网与唤醒恢复边界场景验收及 #738 / #739 修复验证（#704 第 1 项 / 原 #502）

- 提交/构建：`main` `37e1325` 基线（对应已安装 Crossbow v0.15.7）+ PR `#740` 修复改动（`coexist.rs`、`tun.rs`、`sysproxy.rs`）；验收过程中使用的临时跨文件测试导出已全部清理，回归单测与宿主实测均固化至对应模块 `mod tests`。本次 `#738` / `#739` 修复仅在工作区 `cargo test` 与 `NetworkSetup` / 路由表层复测，尚未重打包 `.app` 做端到端 UI/托盘实机验收。
- 平台与内核：macOS 27.2（Build 26B123）arm64；隔离实测内核 `mihomo` v1.19.32；宿主机活跃环境含已安装的 Crossbow TUN（`utun7`）及 Tailscale 纯组网（`utun8`，未开出口节点）。
- 代理模式：全程未干扰活体 `Wi-Fi` 与活体 Crossbow TUN 会话；真实 `networksetup` 写入实测限定于非活跃服务 `Thunderbolt Bridge`（`ifconfig bridge0` 为 `inactive`），测后还原 `web`/`secure`/`socks`/`bypass`、`Auto Proxy Discovery: Off` 与 PAC `Enabled: No`（macOS `networksetup` 无删除 PAC URL 子命令，原未设 URL 的服务清理后会保留停用态空字符串 URL），并核对 `Wi-Fi` 与 `scutil --proxy` 未变。

#### 分层验证结果（按 QUALITY.md §5 区分口径）

1. **真实宿主实测（`--ignored`，最终改动后复测 4/4 通过）**
   - `primary_service_resolves_the_host_default_service`：宿主机同时存在 `utun7` 与 `utun8` 时仍正确返回 `Some("Wi-Fi")`。
   - `#738` 共存检测宿主实测（`host_ifscope_utun_does_not_trigger_foreign_tunnel`）：确认宿主机实时 `netstat -rn -f inet` 至少含 1 条 `IFSCOPE(I)` `utun` 默认路由样本后，排除本机 `own_utun=Some("utun7")` 时 `foreign_tunnel` 返回 `None`（不再误报外部隧道）。
   - `#738` TUN 路由与漂移宿主实测（`host_ifscope_utun_allows_tun_startup_and_does_not_mask_drift`）：确认宿主机含 `IFSCOPE(I)` `utun` 默认路由并从实时路由表剥离 `utun7` 模拟 TUN 停用时，`ensure_route_available_in` 返回空捕获集 `Ok`（不再被 `utun8` `UCSIg` 阻塞开启或重建立），且 `is_global_tunnel_default` 为 `false`（不再掩盖自身捕获路由漂移）；含 `utun7` 时 `capture_route_present_in` 返回 `true`。
   - `#739` 真实 `NetworkSetup` TUN 外部代理冲突实测（`host_tun_external_proxy_conflict_detects_real_pac_and_wpad`）：在非活跃 `Thunderbolt Bridge` 上先后单独开启 PAC（`-setautoproxyurl`）与 WPAD（`-setproxyautodiscovery on`），`external_proxy_conflict_for_tun()` 均返回 `true` 且 `ensure_unattended_tun_rebuild()` 拒绝后台无交互重建立；关闭后恢复 `false`，测后还原并校验 `Wi-Fi`、`scutil --proxy` 与 `Thunderbolt Bridge` 的手动代理、绕过域名、WPAD 及 PAC `Enabled`/`uses_automatic_proxy` 状态一致。
2. **#704 第 1 项前置验收实测与隔离内核验证（于 `37e1325` 基线完成；`#739` 仅改动 `service_has_active_proxy` / `check_external_proxy_locked` / `external_proxy_conflict_for_tun` / `ensure_unattended_tun_rebuild`，未触及 `recovery_state`、`reapply_primary`、`disable`、`network_watch.rs`、`tun_health.rs`、`fault_evidence.rs`）**
   - 真实 `NetworkSetup` 系统代理边界（`Thunderbolt Bridge`）：PAC、WPAD 与第三方手动代理（`127.0.0.1:7890`）均被 `recovery_state` 判为 `Foreign` 且 `reapply_primary` / `disable` 不覆盖；Missing 态在 `BackgroundGuard` 下走无人值守 `reapply_primary` 写回 `127.0.0.1:7898`（三槽位均还原 `Owned`，零 `osascript`）。
   - 真实 `SCDynamicStore` 与非 `setuid` 后台守卫：`SCDynamicStoreBuilder` 订阅 IPv4/IPv6/DNS 全局键并建立 `CFRunLoopSource` 成功；非 `setuid` 内核副本在 `spawn_background` 下调用 `require_interactive()` 立即拒绝。
   - 隔离真实 `mihomo` v1.19.32：接入本地 Captive Portal（`302 -> /trap_204` 与 `200` 登录页）时，`tun_health` 归因 `FailureLayer::Upstream`、`fault_evidence` 保持 `!reachable()` 且同 PID 零重启；经 `Controller::reload_config`（`PUT /configs?force=true`）与 `fault_evidence::invalidate()` 热切换配置后，同 PID 不重启、`REVISION` 递增、旧故障记录正确标记 `superseded=true`。
3. **本地构建、格式化、Clippy 与全量桌面后端单测（#738/#739 最终改动后于本地 macOS arm64 实跑通过；Linux / Windows 远端 CI 待推送重跑后确认）**
   - `cargo fmt --all --check`：通过。
   - 本地 macOS arm64 `cargo clippy --locked --workspace --all-targets -- -D warnings`：通过（0 warning / 0 error）。
   - 本地 macOS arm64 `crossbow-desktop --lib` 全量测试：**402 passed, 0 failed, 8 ignored**（含 `#738` 的 `ifscope_utun_default_route_does_not_report_foreign_tunnel`、`non_scoped_utun_default_route_still_reports_conflict`、`ifscope_utun_default_route_does_not_block_tun_startup`、`tailscale_dynamic_host_route_does_not_satisfy_wait_tun_listener`，以及 `#739` 的 `tun_external_proxy_conflict_detects_pac_and_wpad_without_manual_endpoints`、`tun_external_proxy_conflict_separates_watchdog_and_rebuild_on_errors_and_shutdown`、`invalid_enabled_endpoint_counts_as_active_slot_for_conflict_detection` 等）。

#### 缺陷处置与环境覆盖边界

- 本轮验收暴露并已在 PR `#740` 修复两项真实缺陷：[#738](https://github.com/Richard-Zhang1019/Crossbow/issues/738)（Tailscale `RTF_IFSCOPE`/`UCSIg` 误判）与 [#739](https://github.com/Richard-Zhang1019/Crossbow/issues/739)（TUN 外部代理冲突遗漏 PAC/WPAD）。`#704` 第 1 项待 `#740` 通过跨平台 CI、合入并由用户确认后再勾选闭环。
- 仍待独立物理环境实测的边界：公共 Wi-Fi 物理 Captive Portal 实机热点认证恢复、macOS 非管理员标准账户实机后台写权限拦截交互、活跃物理网卡下开启第三方全流量 VPN（如 Tailscale Exit Node 或仅靠 NECP 接管的 `NEPacketTunnelProvider`）实网往返切换。

#### 可复跑命令

```sh
# 1) 格式与 Clippy 门禁
cargo fmt --all --check
TAURI_CONFIG='{"bundle":{"externalBin":[]}}' cargo clippy --locked --workspace --all-targets -- -D warnings

# 2) 全量桌面后端单测（含 #738/#739 及切网恢复/权限/Captive Portal 回归）
TAURI_CONFIG='{"bundle":{"externalBin":[]}}' cargo test --locked --lib --manifest-path apps/desktop/src-tauri/Cargo.toml

# 3) 真实 macOS 宿主机实测（含 #738 Tailscale IFSCOPE 审计与 #739 NetworkSetup PAC/WPAD 实测）
TAURI_CONFIG='{"bundle":{"externalBin":[]}}' cargo test --locked --lib --manifest-path apps/desktop/src-tauri/Cargo.toml -- \
  --ignored --nocapture --test-threads=1 \
  network::network_watch::runtime::host::primary_service_resolves_the_host_default_service \
  network::coexist::tests::host_ifscope_utun_does_not_trigger_foreign_tunnel \
  network::tun::route_tests::host_ifscope_utun_allows_tun_startup_and_does_not_mask_drift \
  network::sysproxy::tests::macos_networksetup::host_tun_external_proxy_conflict_detects_real_pac_and_wpad
```

### 原生环境验证（待验）

| 平台 | 待验内容 | 触发条件 |
| --- | --- | --- |
| macOS arm64 | 最小尺寸钳制、Overlay 标题栏拖拽、诊断真实探针、系统代理开关回归 | 下次实机验收（安装版 v0.14.4+，避免干扰当前代理状态，由用户确认时机） |
| Windows x64 | 场景 1-4（WebView2 渲染 + 旗标剥名展示差异）、卸载/升级双路径回归（#457/#462） | Windows 实机或 CI 冒烟之外的手动验收 |

> 模拟结果证明页面交互与状态机逻辑；真实内核、系统代理与权限交接以本节记录为准，
> 不得用模拟结论替代（QUALITY.md §5）。
