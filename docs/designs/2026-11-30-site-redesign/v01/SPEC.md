# 官网首页视觉与交互体系重构（v01）

- **状态**：已确认并已实现（本地构建、单元测试、`lint.mjs`、`inspect.mjs` 与文档/功能路由回归通过；线上 Pages 部署与 CI 待验）
- **关联 Issue**：#684
- **基线提交**：`9b48081`（`origin/main`）
- **正式实现位置**：
  - `apps/site/src/components/HomeBody.astro`
  - `apps/site/src/styles/home.css`
  - `apps/site/src/layouts/Layout.astro`（仅对 `/` 附加 `home-page` 类，保留 68px 导航与文档/独立下载页契约）
  - `apps/site/src/lib/client.js`（首屏舞台切换、7 步诊断故障模拟、滚动宣言与入场动效、OS 自适应下载与静默版本刷新）
  - `apps/site/src/i18n/zh.ts`、`apps/site/src/i18n/en.ts`、`apps/site/src/docs/features.ts`（新增首页双语文案，顺手修复 `features.107/108/110` 键名覆盖 bug）
  - `apps/site/public/app-{diagnostics,nodes,override}-{zh,en}-{light,dark}.png`（由生产桌面端渲染并脱敏补拍的 12 张 2332×1440 `@2x` 实图）

## 一、改前诊断与用户目标

改前（`9b48081`）在三端无头浏览器巡检（1440 / 768 / 390）下测得 `8 FAIL / 7 WARN`，主要瓶颈为：
1. 连续 4 屏三列描边卡片网格（`features-lead`、`features-compact`、`01/02/03 steps`、`download`），并带 13 个 1px 描边盒与主图紫色大弥散阴影。
2. 全页仅 1 张 `app-overview` 截图且在 1440×900 折线被腰斩，诊断/节点/JS 覆写缺少真实界面证据，两张特性卡图标雷同。
3. 正文 14px / 5.4:1 对比度偏弱、首屏顶栏与 Hero 双下载按钮竞争、全页 0 交互活部件。

用户确认采用 **方案 A（浅色默认为主 + 中段全宽深色技术展示带）** 从 0 重构首页，同时保留全部文档、功能详解与独立下载页路由、双语体系及完整暗色模式。

## 二、视觉体系与关键参数

- **风格配对**：`① 新极简 · 瑞士网格`（浅色默认主底 `#ffffff` / 柔灰阶面 `#f4f6fa` / 高对比主墨色 `#19202c`）× `② 深色科技极简`（中段全宽石板深色技术展示带 `#151922` 及完整 `data-theme="dark"` 模式）。无 1px 描边卡片盒、无紫色弥散阴影、无装饰性 `01/02/03` 编号、无眉标胶囊。
- **严谨 5 级瑞士字阶**：
  - 桌面端：`14px`（控件与元信息）/ `16px`（正文）/ `18px`（导语与小标题）/ `34px`（区块标题与宣言）/ `58px`（Hero 展示标题与收束品牌字）
  - 平板（≤1024px）：`14 / 16 / 18 / 30 / 44px`
  - 移动端（≤560px）：`14 / 16 / 18 / 24 / 36px`（宣言带 `22px`）
- **1240px 对称网格**：`.h-shell`、`body.home-page .nav-shell` 与 `.site-footer .shell` 共享同一 1240px 网格，严格控制对齐轴线。
- **6 段异构页面节奏**：
  1. **编辑感 Hero + 交互式真实桌面工作台**（顶栏下载按钮首屏隐藏、滚过 Hero 后浮现；产品舞台支持点击与键盘方向键切换「概览工作台 / 7 步诊断 / 节点与质检 / JS 覆写沙盒」4 套真实中英文明暗桌面截图）。
  2. **滚动点亮宣言带**（`<blockquote>` 渐进显影，尊重 `prefers-reduced-motion`）。
  3. **真实证据能力三段叙事**：
     - **3A（5:7 诊断分栏）**：真实 7 步诊断截图 + 可交互 7 步故障归因模拟器（可切换「端口 7897 冲突 / 正常连通 / 代理被外部清除 / 覆写脚本异常」实时观察通过/阻塞/跳过链条）。
     - **3B（全宽深石板色技术带）**：`mihomo ↔ sing-box` 双内核、系统代理 + TUN 独立共存与实时观测清单 + 深色节点质检实图。
     - **3C（7:5 覆写与日常细节分栏）**：真实 JS 覆写编辑器截图 + 可复制 `function main(config)` 代码块 + 订阅变更摘要 / 菜单栏等宽速率 / 轻量模式无框列表。
  4. **统一上手流 + 非对称下载工作台**：无编号水平三步流程 + 左侧当前系统大主卡（自动识别 macOS / Windows / Linux 并静默校验 GitHub Latest Release）+ 右侧紧凑次平台清单（含 Linux 社区贡献者 YangYuS8 署名与 iOS 状态说明）。
  5. **双栏编辑风 FAQ**：左栏吸顶说明与排障入口，右栏手风琴问答。
  6. **品牌收束签名带 + 页脚**。

## 三、验证与边界

- **本地构建与单测**：`ASTRO_TELEMETRY_DISABLED=1 npm run build && npm test` — 104 页静态构建 0 警告（原 12 条重复键告警已清零），8/8 单测通过。
- **源码规则检查**：`design-taste-frontend/scripts/lint.mjs`（`HomeBody.astro` + `home.css`）— **0 FAIL, 0 WARN**。
- **三端浏览器实测**：`design-taste-frontend/scripts/inspect.mjs` 实测 `/zh/` 与 `/`（1440 / 768 / 390）— 均达成 **0 FAIL, 1 WARN**（唯一提示 `[no-footage]`，技术型桌面工具采用真实交互界面截图而非宣传视频，属合理设计取舍）；Playwright 交互断言（舞台 Tab 切换、7 步故障模拟器状态更新、0 `pageerror`）通过。
- **非首页回归**：`verify-site-docs.mjs`、`verify-site-features.mjs` 全部通过（注：旧版 `verify-site-download.mjs` 断言的是 `659bffd` 之前已被移除的 10 分钟 localStorage 缓存逻辑，本次未改动独立下载页组件）。
- **待验边界**：GitHub Pages 线上真实子路径部署、Windows / Linux 真实浏览器 OS 识别实测与 CI 工作流状态待推送后验证。
