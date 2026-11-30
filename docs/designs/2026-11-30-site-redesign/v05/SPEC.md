# 官网首页 v05 设计说明 — 去掉宽蓝外框、原生无框桌面窗呈现

- **状态**：已实现（PR #685，关联 Issue #684）
- **基线版本**：在 `v04` 居中旗舰 Hero + 4 跳链路图 + 1+2 Bento + 统一顶栏/4 栏页脚的基础上迭代
- **正式实现位置**：
  - `apps/site/src/components/HomeBody.astro`
  - `apps/site/src/styles/home.css`

## 1. 用户反馈与本次目标

用户认可 `v04` 的整体布局与节奏，但指出所有桌面端截图外围都有一圈较宽的淡蓝色底框（`#dce4f2`，Hero 32–36px、Bento 20px），观感不够干净利落。

本次 `v05` 保持 `v04` 的整体版式、配色、字体、交互与跨页统一顶栏/页脚不变，专门重构所有桌面截图的呈现方式：

1. **移除淡蓝外垫框**：删去 Hero 的 `.v4-studio-mat`（`padding: 32px 36px 26px; background: #dce4f2`）与 Bento 三处截图的 `.v4-bento-mat`（`padding: 20px; background: #dce4f2`），让真实桌面应用窗口直接呈现。
2. **原生 macOS 窗口质感**：
   - Hero 主窗口（`.v4-window[data-ui]`）：收束至 `980px` 居中，圆角 `14px`（移动端 `10px`），采用 `1px` 中性细描边（`--v4-win-ring`）与克制的多层中性灰悬浮阴影（`--v4-win-shadow`），在纯白浅色和深灰暗色背景上都能清晰分离边界，不再有任何有色厚边。
   - Bento 三张窗口截图（`.v4-bento-frame[data-ui]`）：无外垫 `padding: 0`，圆角 `12px`（移动端 `10px`），统一使用 `1px` 中性细描边 + 轻悬浮阴影（`--v4-card-win-shadow`）。
3. **视图切换胶囊条降噪**：下方的 4 视角切换栏（概览 / 诊断 / 节点 / 覆写）底槽由淡蓝色调整为中性冷灰（`#f1f3f8` 浅色 / `#232732` 暗色），与白底激活态和纯白页面自然衔接。

## 2. 验收与验证边界

- **本地构建与单测**：`ASTRO_TELEMETRY_DISABLED=1 npm run build && npm test` — 104 页静态构建 0 警告，8/8 单测通过。
- **静态规范检查**：`lint.mjs` 扫描 `HomeBody.astro` 与 `home.css` — **0 FAIL, 0 WARN**。
- **本地浏览器多端巡检（`inspect-site.mjs`）**：
  - `/zh/`（1440 / 768 / 390）：**0 FAIL**（3 WARN 为纯产品截图页无摄影/视频及 768px 滚动条槽位提示）
  - `/`（1440 / 768 / 390）：**0 FAIL**
  - 跨页顶栏几何校验（首页 / 功能详解 / 使用文档）：0px 偏移
  - 交互校验：Hero 4 视角切换、7 步诊断模拟器状态切换通过，`pageErrors: []`
  - 实图人工视觉确认：中/英首屏、居中窗口舞台、整页 Bento、暗色模式与 390px 移动端均无淡蓝外框，窗口边缘清晰。
- **待验项**：PR #685 推送后的 Netlify Deploy Preview 在线渲染与真机视觉复核、GitHub Actions CI 结果。
