---
layout: ../../../layouts/DocsLayout.astro
lang: zh
slug: privacy
---

## 本地优先原则

Crossbow 将你的订阅链接、节点列表、分流规则、覆写脚本、DNS 配置与日志全部保存在本地设备，不会上传至 Crossbow 服务器。

## 桌面端匿名使用统计

桌面客户端默认开启匿名使用统计，你可以随时在 **设置 → 常规 → 匿名使用统计** 关闭，设置会在重启后持久生效。

- **上报地址**：`https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active`（`POST`，JSON，5 秒超时，不跟随重定向）
- **上报频次**：每个北京时间（UTC+8）自然日最多成功上报 1 次。直连请求禁用环境代理自动探测（`try_proxy_from_env(false)`），直连通道最多尝试 6 次（首次 + 5 次退避重试，间隔 `60s, 120s, 300s, 900s, 1800s`）；首次直连失败后，若内核正在运行且系统代理或 TUN 已开启，还会启用独立的本地混合端口代理预算，同样最多尝试 6 次（首次 + 5 次同间隔退避重试），经 `http://127.0.0.1:<mixed_port>` 上报。
- **本地状态文件**：保存于数据目录 `<data_dir>/activity-reporting.json`（Unix 下权限为 `0600`），不包含在配置包备份中

| 字段 | 说明 |
| --- | --- |
| `day` | 北京时间（UTC+8）自然日序号 |
| `daily_id` | 每天重新生成的随机 UUID v4，仅用于当天去重，不可跨天追踪 |
| `platform` | 操作系统标识（`macos`、`windows` 或 `linux`） |
| `version` | Crossbow 桌面应用版本号 |

上报内容不包含订阅链接、代理节点、访问或 DNS 记录、账号凭据及硬件标识。统计数据库不保存 IP 地址（与普通 HTTPS 请求一致，网络层连接会经过 Cloudflare Workers 边缘节点）。

## 应用内「反馈问题」入口

点击 **设置 → 日志与更新 → 反馈问题 → 打开反馈表单** 仅会在系统默认浏览器中打开 GitHub Issue 模板选择页（`https://github.com/Richard-Zhang1019/Crossbow/issues/new/choose`），**不会**自动附带日志、诊断信息或任何用户数据。

如需在提交问题时附带排查信息，可在「诊断」页复制白名单脱敏摘要，或在「日志」页导出脱敏日志，自行核对后再手动粘贴。

## 官网隐私与访问统计

本官网为静态站点，当前**未接入**任何第三方统计脚本、广告追踪器或追踪 Cookie。首页与下载页会在浏览器端直接请求 GitHub 公共 Releases API（`https://api.github.com/repos/Richard-Zhang1019/Crossbow/releases/latest`）以获取安装包链接，并将该公开元数据在 `localStorage`（`crossbow-release-cache-v1`）中缓存 10 分钟；主题与语言偏好同样仅保存在浏览器的 `localStorage` 中。

未来若计划接入隐私友好的无 Cookie 访问统计，将在上线前先在本页与仓库的 [docs/PRIVACY.md](https://github.com/Richard-Zhang1019/Crossbow/blob/main/docs/PRIVACY.md) 中完整披露服务商、统计维度与留存策略。
