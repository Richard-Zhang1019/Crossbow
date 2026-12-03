# 设计稿档案

用户要求：今后每次设计稿均留存文件，方便回看、比较和追溯。

## 保存规则

1. 每个主题使用 `YYYY-MM-DD-topic/` 目录，每次交付增加 `v01/`、`v02/`；新版不覆盖旧版。
2. 每版至少保留可编辑源稿、设计说明、实际渲染预览与 manifest。动效必须保留可播放原型；视频/GIF 在用户要求导出时一并保存。
3. 说明记录用户目标、关键参数、交互状态、验收边界和关联 issue/PR；标注「提案 / 已确认 / 已实现」及正式实现位置。
4. manifest 记录日期、版本、输入来源或摘要、基线提交和文件清单。资产依赖一同保存；不以临时链接、聊天截图或运行中的本地服务代替源文件。
5. 仅保留脱敏、可公开评审的示例；禁止把订阅 token、真实代理凭据、签名资料写进稿件。
6. 设计稿与后续正式功能实现分别评审；所有仓库改动仍走 PR，遵循根目录 AGENTS.md。

## 索引

| 日期 | 主题 | 版本 | 状态 | 文件 | 关联 |
| --- | --- | --- | --- | --- | --- |
| 2026-12-02 | 桌面端前端重设计：保留顶部导航 Frame Studio 与概览左右两栏格局，全面去冗余提效 | v03 | 已确认，Phase 1 概览首页已实现（保留红框连接路径与流量区）；其余页面按序推进 | [说明](2026-12-02-desktop-redesign/v03/SPEC.md) · [交互原型](2026-12-02-desktop-redesign/v03/prototype.html) · [概览浅色](2026-12-02-desktop-redesign/v03/previews/01-overview-light.png) · [概览深色](2026-12-02-desktop-redesign/v03/previews/02-overview-dark.png) · [出口快切](2026-12-02-desktop-redesign/v03/previews/03-overview-exit-popover.png) · [节点4列](2026-12-02-desktop-redesign/v03/previews/04-proxies-4col-light.png) · [活动抽屉](2026-12-02-desktop-redesign/v03/previews/05-activity-drawer-dark.png) · [配置订阅](2026-12-02-desktop-redesign/v03/previews/06-config-profiles-light.png) · [设置抽屉](2026-12-02-desktop-redesign/v03/previews/07-settings-drawer-light.png) · [窄窗 880](2026-12-02-desktop-redesign/v03/previews/08-overview-narrow-880.png) · [源稿](2026-12-02-desktop-redesign/v03/source.zip) | #712 · 基线 `c2453f9` |
| 2026-12-02 | 桌面端前端重设计：保留 3 节点 ConnectionFlow 主舞台，融合接管控制、出口快切与底部测通条 | v02 | 已归档备选 | [说明](2026-12-02-desktop-redesign/v02/SPEC.md) · [交互原型](2026-12-02-desktop-redesign/v02/prototype.html) · [概览浅色](2026-12-02-desktop-redesign/v02/previews/01-overview-light.png) · [概览深色](2026-12-02-desktop-redesign/v02/previews/02-overview-dark.png) · [出口快切](2026-12-02-desktop-redesign/v02/previews/03-overview-exit-popover.png) · [待机态](2026-12-02-desktop-redesign/v02/previews/04-overview-standby.png) · [节点矢量旗标](2026-12-02-desktop-redesign/v02/previews/05-proxies-flags-light.png) · [窄窗 880](2026-12-02-desktop-redesign/v02/previews/06-overview-narrow-880.png) · [源稿](2026-12-02-desktop-redesign/v02/source.zip) | 基线 `c2453f9` |
| 2026-12-02 | 桌面端前端从 0 重设计提案：单层侧栏壳层、概览融合控制与自然滚动节点页 | v01 | 已归档备选 | [说明](2026-12-02-desktop-redesign/v01/SPEC.md) · [交互原型](2026-12-02-desktop-redesign/v01/prototype.html) · [概览浅色](2026-12-02-desktop-redesign/v01/previews/01-overview-light.png) · [概览深色](2026-12-02-desktop-redesign/v01/previews/02-overview-dark.png) · [节点页](2026-12-02-desktop-redesign/v01/previews/03-proxies-light.png) · [规则页](2026-12-02-desktop-redesign/v01/previews/04-rules-light.png) · [活动抽屉](2026-12-02-desktop-redesign/v01/previews/05-activity-drawer-dark.png) · [订阅页](2026-12-02-desktop-redesign/v01/previews/06-profiles-light.png) · [设置抽屉](2026-12-02-desktop-redesign/v01/previews/07-settings-drawer-light.png) · [窄窗](2026-12-02-desktop-redesign/v01/previews/08-overview-narrow-880.png) · [源稿](2026-12-02-desktop-redesign/v01/source.zip) | 基线 `c2453f9` |
| 2026-11-30 | 节点筛选栏「仅看可用」重设计：32px 双态分段切换（全部 / 可用） | v01 | 已确认方案 A 并实现，变量门禁/构建/生产模拟通过；原生/CI待验 | [说明](2026-11-30-node-availability-segment/v01/SPEC.md) · [提案原型](2026-11-30-node-availability-segment/v01/proposals.html) · [改前](2026-11-30-node-availability-segment/v01/previews/before-light-on.png) · [全部](2026-11-30-node-availability-segment/v01/previews/after-light-off.png) · [可用](2026-11-30-node-availability-segment/v01/previews/after-light-on.png) · [暗色窄窗](2026-11-30-node-availability-segment/v01/previews/after-small-dark-en.png) · [源稿](2026-11-30-node-availability-segment/v01/source.zip) | #686 / PR #687 |
| 2026-11-30 | 官网首页精修：诊断顺序与防跳动、双内核可点切换、覆写去代码化及视角顺序对齐 | v07 | 已实现，构建/单测/lint/双语三端巡检 0 FAIL 及 0px 跳动通过；线上预览待复核 | [说明](2026-11-30-site-redesign/v07/SPEC.md) · [Bento 浅色](2026-11-30-site-redesign/v07/previews/after-zh-bento-light.png) · [Bento 暗色](2026-11-30-site-redesign/v07/previews/after-zh-bento-dark.png) · [中文整页](2026-11-30-site-redesign/v07/previews/after-zh-page-01.jpg) · [英文整页](2026-11-30-site-redesign/v07/previews/after-en-page-01.jpg) · [移动端](2026-11-30-site-redesign/v07/previews/after-zh-mobile-01.jpg) · [源稿](2026-11-30-site-redesign/v07/source.zip) | #684 / PR #685 |
| 2026-11-22 | 设计系统：语义规范、变量消费与门禁 | v01 | 已实现，本地/生产模拟通过；原生/CI待验 | [规范](../DESIGN-SYSTEM.md) · [说明](2026-11-22-design-system/v01/SPEC.md) · [图谱](2026-11-22-design-system/v01/previews/gallery-1120-light.png) · [深色](2026-11-22-design-system/v01/previews/gallery-880-dark.png) · [源稿](2026-11-22-design-system/v01/source.zip) | #639 |
