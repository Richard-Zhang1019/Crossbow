# Windows 服务信任模型

关联 Issue #854。核心实现位于 `apps/service/src/windows.rs`、`apps/service/src/policy.rs` 和 `apps/service/src/controller_proxy/`。

## 服务定位与运行身份

- `CrossbowService` 由安装器以 `LocalSystem` 注册，仅用于托管同安装目录下的 `mihomo.exe`，使普通交互用户在开启 TUN 时无需重复提权弹窗。
- 服务启动时通过 `restrict_write_acl` 对安装目录及 `crossbow-service.exe`、`mihomo.exe`、`wintun.dll`、`crossbow-desktop.exe` 施加受保护 DACL：`SYSTEM`（`SY`）与 `Administrators`（`BA`）完全控制，普通用户（`BU`）仅只读可执行（`FRFX`）。

## 谁能连接（准入边界与设计取舍）

- 命名管道 `\\.\pipe\crossbow-service` 使用 `PIPE_SDDL = D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)` 并开启 `PIPE_REJECT_REMOTE_CLIENTS`，拒绝远程客户端及非交互账户。
- 客户端连接后、读取任何请求字节之前，服务调用 `verify_client_gui`：
  - 通过 `GetNamedPipeClientProcessId` 获取对端 PID，用 `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, ...)` 与 `QueryFullProcessImageNameW` 获取规范化镜像路径，校验其与无 reparse point 的安装目录内 `crossbow-desktop.exe` 完全一致（忽略 ASCII 大小写）。
  - 持有客户端进程句柄期间再次调用 `GetNamedPipeClientProcessId` 与 `GetExitCodeProcess`，确认 PID 未变化且进程仍处于 `STILL_ACTIVE`，收敛 PID 复用 TOCTOU 窗口；该进程句柄保持到本次 `serve_one` 请求处理结束。
- **明确的设计取舍**：管道允许所有本机交互用户（`IU`），不强绑物理控制台会话（`WTSGetActiveConsoleSessionId`），避免破坏 RDP 交互会话及无头测试环境。因此，任意本机交互用户启动官方安装目录中的 `crossbow-desktop.exe` 均可调用服务。托管内核和运行目录按调用方 SID 隔离（`service-runtime\<SID>`，DACL 仅限 `SY`/`BA`），其他用户无法读取或操作他人运行中的内核与配置。同一用户上下文内的恶意代码注入属于已失陷用户态，不在本服务边界保护范围内。

## 能做什么

- 仅处理 `status`、`start`、`stop` 三条命令。
- `start` 仅启动同安装目录下经 `no_reparse` 校验的 `mihomo.exe`，启动前清除 `SAFE_PATHS` 与 `SKIP_SAFE_PATH_CHECK` 环境变量。
- 仅接受经 `apps/service/src/policy.rs` 顶层键白名单清洗后的 YAML 配置。
- 控制器不直接向客户端暴露，仅通过 `apps/service/src/controller_proxy/` 代理：仅监听回环地址、要求 Bearer token、校验 `Host`（仅 `127.0.0.1` / `localhost` / `[::1]`）并拒绝 `Origin` 头、限制 WebSocket `?token=` 仅用于升级且拒绝非 WS 查询 token、按路由白名单转发并脱敏 `/configs` 响应。

## 不能做什么

- 不能执行任意可执行文件、加载任意 DLL 或通过控制器热加载未清洗 YAML。
- 服务在读取用户配置、Provider 资源与打开日志文件时始终处于 `ImpersonateNamedPipeClient` 调用方令牌下，并校验路径不是 reparse point 且目标是普通文件；绝不以 `SYSTEM` 身份打开调用方指定的日志路径。
- 服务侧创建运行目录（`ensure_dir_no_reparse`）与写入资源/配置（`write_service_file`）在创建与写入前均逐级校验路径组件不包含 `..`、盘符逃逸或 reparse point（含 NTFS junction / 符号链接），作为目录权限之外的纵深防御。
- 未授权客户端不能长期占满管道槽位：服务端常驻 8 个管道实例，鉴权先于读取请求体，且对未授权回复的宽限等待受 `MAX_UNAUTHORIZED_GRACE = 2` 限制。
- 不能跨用户读取、停止或接管其他 SID 账号正在运行的内核。

## 深链接导入边界

- `crossbow://import?url=...` 仅接受 `http`/`https` 目标，并在确认弹窗中仅展示目标 `origin`。
- 默认开启 `deep_link_import_confirm` 二次确认。即使用户手动关闭该开关，当当前不存在激活配置（导入后会被自动设为当前配置并可能改变流量走向）时，后端仍强制要求 60 秒内完成确认；已有激活配置且用户显式关闭确认开关时，导入不会切换当前激活配置。

## 验证边界

- **CI 自动验证**：
  - `cargo test -p crossbow-service`：覆盖 SDDL 解析、真实目录/文件 ACL 收紧、`normal_path`、`write_service_file` 拒绝 NTFS junction 与父目录逃逸、`policy` 白名单清洗、`controller_proxy` 鉴权与 `Host`/`Origin` 校验。
  - `scripts/ci/smoke_windows_service.ps1`：在 Windows runner 验证真实 NSIS 安装/升级钩子、非 GUI 客户端在打开文件前被拒绝（错误包含 `only the installed Crossbow GUI`），以及空闲连接不阻塞 SCM 停止服务。
- **实机验证状态**：单用户 Windows 11 x64 日常使用已由维护者于 2026-12-23 确认验收通过（Refs #914）；**多用户切换与 RDP 交互会话**等边缘场景仍保留为待验项，详见 [Windows 验收说明](WINDOWS-TESTING.md) 与 [平台支持矩阵](PLATFORM-SUPPORT.md)。
