# Privacy & Telemetry Disclosure / 隐私与数据披露说明

Crossbow is a local-first proxy desktop client. Your subscription URLs, proxy nodes, routing rules, DNS settings, and browsing traffic stay on your device. This document records every network telemetry behavior, feedback entry behavior, and website privacy boundary verified directly against the codebase.

Crossbow 是一款本地优先的代理桌面客户端。你的订阅链接、节点配置、分流规则、DNS 设置与访问流量均保留在本地设备。本文档对照源码如实记录客户端的匿名统计行为、反馈入口行为及官网隐私边界。

---

## 1. Desktop Anonymous Usage Statistics / 桌面端匿名使用统计

Source: `apps/desktop/src-tauri/src/activity_reporting.rs`

| Item / 项目 | Behavior in Code / 代码实际行为 |
| --- | --- |
| **Default state / 默认开关** | **Enabled by default** (`enabled: true`) when `activity-reporting.json` does not exist. If the file exists but cannot be read, reporting stays disabled so a prior opt-out is never overridden. |
| **How to opt out / 关闭方式** | **Settings → General → Anonymous usage statistics**（设置 → 常规 → 匿名使用统计）. Changes take effect immediately and persist across restarts. |
| **Local state file / 本地状态文件** | `<data_dir>/activity-reporting.json` (`0600` permissions on Unix), stored outside profile/config backups. |
| **Endpoint / 传输目的地** | `POST https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active` (`Content-Type: application/json`, 5s timeout, no redirects, expects HTTP `204`). |
| **Frequency & retry / 频次与重试** | At most **once per UTC+8 calendar day**. Direct requests disable environment proxy auto-detection (`try_proxy_from_env(false)`). Direct delivery allows up to 6 attempts (1 initial + 5 retries at `60s, 120s, 300s, 900s, 1800s`). After a direct attempt fails while Crossbow's core and TUN or system proxy are active, a separate local-proxy retry budget allows up to 6 attempts (1 initial + 5 retries at the same backoff intervals) via `http://127.0.0.1:<mixed_port>`. |

### Exact JSON Payload / 实际上报字段

```json
{
  "day": 20500,
  "daily_id": "32-char lowercase UUID v4 (rotated daily)",
  "platform": "macos | windows | linux",
  "version": "<app version>"
}
```

- `day`: Integer UTC+8 (Beijing time) calendar day index (`(unix_secs + 8 * 3600) / 86400`).
- `daily_id`: Random UUID v4 regenerated every UTC+8 day, used solely to deduplicate same-day reports. It cannot correlate an installation across days.
- `platform`: Operating system name (`std::env::consts::OS`).
- `version`: Crossbow desktop application version (`app.package_info().version`).

### What Is Never Sent / 明确不采集的内容

- No subscription URLs, proxy server addresses, credentials, or node names.
- No routing rules, DNS queries, connection history, or traffic content.
- No account identifiers, usernames, hostnames, or persistent hardware/device IDs.
- No IP address field in the JSON payload. *(Note: as with any HTTPS request, the Cloudflare Workers edge endpoint receives the connecting IP at the network layer during request handling; the metrics database does not store IP addresses.)*

---

## 2. In-App Feedback & Sanitized Diagnostics / 应用内反馈与脱敏诊断

Source: `apps/desktop/src-tauri/src/commands/feedback.rs`

- Clicking **Settings → Logs & updates → Feedback → Open feedback form**（设置 → 日志与更新 → 反馈问题 → 打开反馈表单）calls `open_feedback_page`, which **only opens** `https://github.com/Richard-Zhang1019/Crossbow/issues/new/choose` in your system browser.
- The action carries **no** URL query parameters, logs, or diagnostic data automatically, and passes through no custom backend.
- If you choose to include troubleshooting info in a GitHub issue, you can separately copy the whitelist-sanitized summary in **Diagnostics** or export sanitized logs in **Logs**, review the text locally, and paste it manually.

---

## 3. Website Privacy & Future Analytics / 官网隐私与访问统计说明

Source: `apps/site/`

- The Crossbow website is a static site (Astro) that currently includes **no** third-party analytics scripts, advertising trackers, or tracking cookies.
- To populate installer download links, the home and download pages query GitHub's public Releases API (`https://api.github.com/repos/Richard-Zhang1019/Crossbow/releases/latest`) directly from your browser and cache that public release metadata for 10 minutes in `localStorage` (`crossbow-release-cache-v1`). Theme and language preferences are also stored only in browser `localStorage` on your device.
- **Commitment before enabling website analytics**: Before adding any privacy-friendly, cookie-free website analytics in the future, this document and the website's Privacy page (`/guide/privacy` and `/zh/guide/privacy`) will be updated first to disclose the provider, collected metrics, and retention policy.
