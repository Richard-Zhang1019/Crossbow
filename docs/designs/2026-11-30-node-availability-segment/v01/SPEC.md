# 节点筛选栏「仅看可用」重设计：双态分段切换（全部 / 可用）

- **日期**：2026-11-30
- **关联**：#686
- **状态**：已确认方案 A 并完成实现；设计变量门禁、桌面生产构建、节点工具栏与设计系统生产组件模拟验证通过；原生 Tauri/WebView 与 CI 待验。
- **正式实现位置**：
  - `apps/desktop/src/components/SegmentedControl/index.tsx`（新增 `size="compact"`）
  - `apps/desktop/src/components/ChoiceChip/Choices.css`（`.cb-segments[data-size="compact"]`）
  - `apps/desktop/src/pages/Proxies/index.tsx`、`apps/desktop/src/pages/Proxies/Proxies.css`
  - `apps/desktop/src/i18n/i18n.ts`
  - `scripts/dev/verify-choice-node-actions.mjs`

## 1. 问题与用户决定

原节点筛选栏的「仅看可用」复用 `ChoiceChip`（`30px` 高、`6px` 圆角、14px 勾选框嵌在描边框内，开启态大面积蓝紫底），存在三处视觉问题：
1. **双层套盒**：方框勾选框嵌在描边矩形框内，显得局促；
2. **高度与圆角不统一**：与同排 `32px / 7px` 的搜索框和下拉框错位 `2px`；
3. **焦点冲突**：开启态蓝紫背景与正下方已选节点卡片共用同一强调色，视觉分散。

经交互原型 [proposals.html](proposals.html) 对比三套方案（A 双态分段切换 / B 绿点状态按钮 / C 无框滑动开关），用户确认采用 **方案 A：双态分段切换**。

## 2. 关键规格

- **共享组件扩展**：为 `SegmentedControl` 新增可选 `size?: "default" | "compact"`（与 `Select`、`Switch` 保持一致 API），不影响概览、DNS 设置、连接、统计等 6 处既有调用方。
- **几何与配色**：`[data-size="compact"]` 采用 `display: inline-grid` 等宽两列、`height: 32px`、`padding: var(--cb-space-2)`、`border-radius: var(--cb-radius-7)`，滑块使用 `--cb-primary` / `--cb-on-primary`（与概览页路由模式完全同源），选中与未选中均保持 `--cb-weight-medium`，切换时宽度 `0px` 抖动。
- **双语与窄窗适配**：中文 `全部 | 可用`、英文 `All | Online`（`radiogroup` 保留 `aria-label="仅看可用"` / `"Reachable only"`）；`@container node-group (max-width: 600px)` 收紧搜索框收缩比例与分段水平内边距，确保 `880×560` 英文窄窗单行无横向溢出。
- **键盘与无障碍**：完整保留 `role="radiogroup"` / `role="radio"`、`ArrowLeft` / `ArrowRight` 方向键切换、可见焦点轮廓及 `prefers-reduced-motion` 无动画退化。

## 3. 生产组件预览

所有预览均直接渲染生产组件与脱敏合成节点数据，不触碰真实订阅与系统代理。

| 场景 | 预览 |
| --- | --- |
| 改前（1120×734 浅色开启） | [before-light-on.png](previews/before-light-on.png) |
| 改后（1120×734 浅色 · 全部） | [after-light-off.png](previews/after-light-off.png) |
| 改后（1120×734 浅色 · 可用） | [after-light-on.png](previews/after-light-on.png) |
| 改后（880×560 暗色英文窄窗） | [after-small-dark-en.png](previews/after-small-dark-en.png) |
| 改后（880×560 键盘焦点） | [after-small-keyboard.png](previews/after-small-keyboard.png) |

## 4. 验证记录

```sh
node scripts/dev/verify-design-tokens.mjs
npm run build --prefix apps/desktop
CB_CHOICE_EVIDENCE=/tmp/cb686-after node scripts/dev/verify-choice-node-actions.mjs
node scripts/dev/verify-design-system.mjs
```

- 设计变量门禁：92 源文件、231 个定义全部通过，0 硬编码、0 未定义变量。
- 桌面端生产构建：`tsc && vite build` 通过。
- 生产组件回归：验证 `32px` 严格等高、切换宽度 `0px` 变化、键盘左右方向键切换、`880×560` 暗色英文无横向溢出、节点卡片与质量历史既有断言全通过，0 `pageerror`。
- 原生 Tauri/WebView 与 GitHub Actions CI 待验。
