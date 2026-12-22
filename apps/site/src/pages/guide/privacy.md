---
layout: ../../layouts/DocsLayout.astro
lang: en
slug: privacy
---

## Local-first principle

Crossbow stores your subscription URLs, proxy nodes, routing rules, overrides, DNS configuration, and logs on your own device. None of those files are uploaded to Crossbow servers.

## Anonymous usage statistics (desktop)

On desktop builds, anonymous usage reporting is **enabled by default** and can be turned off at any time in **Settings → General → Anonymous usage statistics**.

- **Endpoint**: `https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active` (`POST`, JSON, 5s timeout, no redirects)
- **Frequency**: At most once per UTC+8 calendar day. Direct delivery ignores environment proxies (`try_proxy_from_env(false)`) and allows up to 6 attempts (1 initial + 5 retries at `60s, 120s, 300s, 900s, 1800s`). After a direct attempt fails while Crossbow's core and TUN or system proxy are active, a separate local-proxy retry budget allows up to 6 attempts (1 initial + 5 retries at the same backoff intervals) through `http://127.0.0.1:<mixed_port>`.
- **Local state**: Stored in `<data_dir>/activity-reporting.json` (`0600` permissions on Unix), excluded from config-package backups

| Field | Description |
| --- | --- |
| `day` | UTC+8 calendar day index |
| `daily_id` | Random UUID v4 rotated every day for same-day deduplication only |
| `platform` | Operating system (`macos`, `windows`, or `linux`) |
| `version` | Crossbow desktop app version |

Reports never include subscription URLs, proxy nodes, browsing or DNS history, account credentials, or hardware identifiers. The metrics database does not store IP addresses (standard HTTPS transport reaches the Cloudflare Workers edge during request handling).

## In-app feedback entry

**Settings → Logs & updates → Feedback → Open feedback form** opens the GitHub issue template picker (`https://github.com/Richard-Zhang1019/Crossbow/issues/new/choose`) in your default browser. It does **not** attach logs, diagnostics, or user data automatically.

If you want to include troubleshooting details in an issue, you can separately copy a whitelist-sanitized summary on the **Diagnostics** page or export sanitized logs on the **Logs** page, review them locally, and paste them manually.

## Website privacy & analytics

This website is a static site that currently loads **no** third-party analytics scripts, advertising trackers, or tracking cookies. To populate installer links, the home and download pages query GitHub's public Releases API (`https://api.github.com/repos/Richard-Zhang1019/Crossbow/releases/latest`) directly from your browser and cache that public release metadata for 10 minutes in `localStorage` (`crossbow-release-cache-v1`). Theme and language preferences are also kept only in your browser's `localStorage`.

Before any privacy-friendly, cookie-free website analytics is added in the future, this page and the repository's [docs/PRIVACY.md](https://github.com/Richard-Zhang1019/Crossbow/blob/main/docs/PRIVACY.md) will be updated first with the provider and collected metrics.
