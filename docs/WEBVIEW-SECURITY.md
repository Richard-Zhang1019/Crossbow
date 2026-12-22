# WebView 内容安全策略

关联 Issue #602、PR #620。策略入口是 `apps/desktop/src-tauri/tauri.conf.json`。
这是一项防御加固，基线缺少显式 CSP，并不代表已发现可利用的 XSS。

## 生产资源与边界

| 资源 | 来源与策略 |
| --- | --- |
| 脚本 | Vite bundle 与 index.html 的启动脚本。`script-src 'self'`，由 Tauri 自动补哈希/nonce。禁止任意内联脚本、外部脚本与 eval。 |
| 样式 | 本地 CSS、启动骨架 style 标签与 style 属性、React 动态样式。保留 `style-src 'self' 'unsafe-inline'` 作为无 nonce/hash 时的样式兼容；Tauri 注入 nonce 后，现代引擎忽略这一 unsafe-inline。另设 `style-src-attr 'unsafe-inline'`，只允许样式属性，不放宽脚本。 |
| 图片/字体 | 本地资源与打包后的 data URL，允许 self/data，不允许远程 CDN。 |
| IPC | `connect-src 'self' ipc: http://ipc.localhost`。macOS/Linux 使用 IPC 自定义协议，Windows 使用 ipc.localhost；不扩张 capabilities。 |
| 订阅、内核连接、更新、匿名统计 | Rust 后端负责网络请求，通过 IPC 提供数据，WebView 不直接连接外部服务，不需要加入 connect-src。CSP 也不限制后端请求。 |

Tauri 的编译与运行时会为合法脚本/样式补充来源，不能只把 JSON 字符串当成最终响应策略。
尤其是 `style-src` 出现 nonce/hash 时，其 unsafe-inline 不再允许 HTML 的 style 属性；单独的 style-src-attr 用于保留骨架中的变量与间距。

## 开发策略

`devCsp: null` 会被反序列化为 None，Tauri 会回退到生产 csp，并非禁用 CSP。
本项目明确配置 devCsp：允许 Vite/React refresh 的内联前导脚本和开发样式，以及 localhost/127.0.0.1:5173 的 HMR WebSocket；无 unsafe-eval 或任意外部来源。
生产 csp 不包含开发脚本豁免和 WebSocket 来源。

桌面 devUrl 通常直接由 Vite 提供响应，浏览器预览也不经过 Tauri 的本地资源协议，不能用它们证明生产 CSP 已生效。

## 回归验证

先运行 `pnpm --filter @crossbow/desktop build`，再运行 `node scripts/dev/verify-csp.mjs`。
脚本使用现有 playwright-core 与本机 Chrome/Chromium，在独立 loopback 端口提供真实 dist：

- 模拟 Tauri 的启动脚本哈希和样式 nonce，验证合法资源无 CSP violation、骨架 style 属性保留。
- 动态插入未批准的内联与外部脚本，以及外部 fetch，验证被 CSP 拒绝且未进入网络。
- 将 devCsp 实际作为响应头施加于 Vite 页面，验证 React refresh 前导脚本、应用与样式可加载。

该脚本是手动运行的浏览器回归入口，目前未接入 CI，也不下载浏览器。
IPC 使用脱敏替身。它不替代三平台原生打包验收：

| 平台 | 原生需核对 |
| --- | --- |
| macOS / WKWebView | tauri 自定义协议响应头、IPC，主窗口/通知独立窗口、拖动、深链接导入、更新。 |
| Windows / WebView2 | tauri.localhost / ipc.localhost、IPC，以及同一功能链路。 |
| Linux / WebKitGTK | Tauri 的 HTML CSP meta 注入、自定义协议、IPC，以及同一功能链路。 |

原生受控探针应记录 securitypolicyviolation 事件，确认合法资源不报错、未批准脚本和外部连接被拦截；仅构建成功不等于完成这项验收。

## 新增资源流程

1. 确认资源来自 WebView 还是 Rust 后端，先考虑打包到本地。
2. 必须外连时，仅在对应指令加入必要协议和域名，在 PR 中说明来源与理由。
3. 不加入通配符、生产 unsafe-eval 或生产脚本 unsafe-inline，不关闭 Tauri 的自动 CSP 修改。
4. 重跑浏览器回归，并在受影响的原生平台检查实际响应策略与 CSP violation。

参考：[Tauri CSP](https://v2.tauri.app/security/csp/)、[SecurityConfig](https://v2.tauri.app/reference/config/#securityconfig)。

## CSP 内联样式豁免记录（#862）

当前生产 CSP 保留 `style-src 'self' 'unsafe-inline'` 与 `style-src-attr 'unsafe-inline'`，属于**有边界的显式豁免**：

- **`style-src 'self' 'unsafe-inline'`**：Tauri 在打包/运行时会为受控 `<style>` 标签注入 nonce/hash；现代 WebView 引擎在出现 nonce/hash 时会自动忽略 `style-src` 中的 `'unsafe-inline'`，该指令仅作为无 nonce/hash 场景的兼容回退。
- **`style-src-attr 'unsafe-inline'`**：当前桌面端存在两类无法用静态 CSP hash 覆盖的内联 `style` 属性：
  1. `apps/desktop/index.html` 启动骨架屏的 CSS 变量（`style="--i: 1..5"`，由 `scripts/dev/verify-csp.mjs` 与 `cssCascade.test.mjs` 回归验证）。
  2. React 运行时计算的动态布局样式（如 `VirtualList` 的滚动容器总高度与行偏移、`SegmentedControl` 的滑块像素位置、`ProgressRing` 尺寸、`Modal` 多层 `zIndex`、`FitItems` 网格列宽与 `SiteConnectivity` 状态色）。
- **安全边界**：`script-src 'self'` 严格禁止内联脚本、外部脚本与 `eval`；`style-src-attr 'unsafe-inline'` 仅作用于元素的 `style` 属性，不放宽脚本执行或外部资源加载。
- **后续收紧路径**：当启动骨架迁至纯 CSS 类（如 `:nth-child`）且动态布局组件改为通过 CSSOM（`element.style.setProperty`）或预定义状态类驱动后，即可移除 `style-src-attr 'unsafe-inline'` 并重跑 `node scripts/dev/verify-csp.mjs` 验证。

## `macOSPrivateApi: true` 使用原因与替代方案（#862）

- **配置位置**：`apps/desktop/src-tauri/tauri.conf.json`（`"macOSPrivateApi": true`），随会话级通知服务引入（提交 `d9d16b33`）。
- **使用原因**：`apps/desktop/src-tauri/src/notifications/overlay.rs` 创建的无边框、全透明悬浮通知窗口调用了 `.transparent(true)`；Tauri 2 在 macOS（WKWebView）上启用透明窗口必须开启 `macOSPrivateApi: true`（使用 WebKit 私有透明背景开关）。
- **分发影响（有意选择）**：启用 `macOSPrivateApi: true` 会导致应用无法通过 Mac App Store（MAS）审核。Crossbow 桌面端当前通过 GitHub Releases 分发签名公证 DMG（不走 MAS，且侧载 `mihomo`/`sing-box` 内核与系统代理/TUN 接管本身也不适配 MAS 沙盒），因此该配置为有意启用。
- **替代方案**：若未来需要面向 MAS 分发，可关闭 `macOSPrivateApi`，移除透明 WebView 悬浮通知窗口，改用 macOS 原生 `UNUserNotificationCenter` 通知或非透明原生 `NSPanel`。
