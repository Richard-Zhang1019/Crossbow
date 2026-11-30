# 官网首页 v07 设计说明 — 交互稳定性、双内核可点切换、覆写去代码化与导航顺序对齐

- **状态**：已实现（PR #685，关联 Issue #684）
- **基线版本**：在 `v06` 轻量原生 Bento 基础上，针对用户 3 项评审意见精修
- **正式实现位置**：
  - `apps/site/src/components/HomeBody.astro`
  - `apps/site/src/styles/home.css`
  - `apps/site/src/lib/client.js`
  - `apps/site/src/i18n/zh.ts`、`apps/site/src/i18n/en.ts`

## 1. 用户反馈与本次改动

1. **7 步依赖诊断模拟器（顺序 + 防高度跳动）**：
   - 将「正常连通」移至第一位并作为默认初始态（1–7 步全绿通过），后续依次为「端口 7897 冲突」「代理被外部清除」「覆写脚本异常」。
   - 为结果区 `.v4-sim-output` 设定稳定最小高度（桌面/平板 `76px`、手机 `100px`，垂直居中），4 组场景切换时整张卡片高度恒定 `377px`（`0px` 跳动）。
2. **双内核卡片真实可点 + 覆写卡片去除原始代码**：
   - 左卡（双内核切换与节点质检）：将 `mihomo` 与 `sing-box` 改为真实可点击的 `role="tab"` 切换按钮（含悬停态与键盘左右切换），点击后切换激活边框、状态标签（「运行中」/「切换预览」）并联动更新 4 项站点延迟与成功率，切换过程 `0px` 跳动。
   - 右卡（配置覆写与自动快照）：移除首页上的原始 JavaScript 脚本展示，改为面向所有用户的可视化「覆写链与自动快照」卡片——上方两项静态机制说明（保存即试运行 / 安全模式保活，无伪可点边框），下方 4 行规则与自动快照记录，与左卡视觉节奏与高度完全对称；脚本示例保留在「覆写指南」文档页中。
3. **Hero 4 视角顺序与桌面端导航一致**：
   - 将 Hero 下方切换栏调整为 **概览 → 节点 → 诊断 → 覆写**（英文：Overview → Nodes → Diagnostics → Overrides），与桌面端顶栏顺序保持一致。

## 2. 验收与验证边界

- **本地构建与单测**：`ASTRO_TELEMETRY_DISABLED=1 npm run build && npm test` — 104 页静态构建 0 警告，8/8 单测通过。
- **静态规范检查**：`lint.mjs` 扫描 `HomeBody.astro` 与 `home.css` — **0 FAIL, 0 WARN**。
- **本地浏览器多端与交互校验（`inspect-site.mjs`）**：
  - `/zh/` 与 `/`（1440 / 768 / 390）：均 **0 FAIL**，字体 100% 统一 `Manrope`；
  - 顶栏跨页几何校验：首页 / 功能详解 / 使用文档 `0px` 偏移；
  - 交互实测：`stageTabOrder = ["overview","nodes","diagnostics","overrides"]`、`simCaseOrder = ["ok","port","proxy","override"]`、`simHeights = [377,377,377,377]`（`0px` 跳动）、点击 `sing-box` 后 `aria-selected="true"` 且延迟切换为 `58 ms`（`0px` 跳动）、`pageErrors: []`。
- **待验项**：PR #685 推送后的 Netlify Deploy Preview 在线交互与视觉复核、GitHub Actions CI 结果。
