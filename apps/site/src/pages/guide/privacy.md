---
layout: ../../layouts/DocsLayout.astro
lang: en
slug: privacy
---

This page describes Crossbow desktop builds from current source and the website. Older published desktop builds may not include all the behaviors below.

## Local-first principle

Crossbow stores subscription URLs, proxy nodes, routing rules, overrides, DNS configuration, logs, and traffic statistics on your device. It has no user-account backend and does not upload those files to a Crossbow server.

## External processing

Crossbow makes these outbound requests. As with any HTTPS request, the destination and the network path can see the connecting IP address.

- **Anonymous usage statistics**: desktop builds send a daily report to `https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active` when the setting is on.
- **App updates**: on macOS and Windows, Crossbow requests `https://github.com/Richard-Zhang1019/Crossbow/releases/latest/download/latest.json` 30 seconds after launch and every 6 hours when automatic checks are on, and whenever you check manually. A later download fetches the release asset named in that file. Linux builds do not offer in-app updates. If the core is running, the update request can go through the local mixed port.
- **Subscriptions**: importing or updating a remote profile sends a `GET` to the subscription URL you entered, with User-Agent `Crossbow/0.1 (clash-verge-compatible)`.
- **Rule sets**: saving or refreshing a remote rule set sends a `GET` to the URL you entered.
- **GeoIP / GeoSite and `sing-box` `.srs` files**: if the core runtime is missing GeoIP/GeoSite files, or when `sing-box` uses geoip/geosite rules, Crossbow downloads them from `gh-proxy.com`, `cdn.jsdelivr.net`, `raw.githubusercontent.com`, or `github.com/MetaCubeX/meta-rules-dat` (environment proxy auto-detection disabled).
- **Core binary downloads**: only when you install a missing core (`mihomo` or `sing-box`) in Settings, Crossbow downloads pinned archives verified against hardcoded SHA-256 digests from `gh-proxy.com`, `github.com/MetaCubeX/mihomo`, or `github.com/SagerNet/sing-box` (environment proxy auto-detection disabled). No subscription or node data is sent.
- **Fake-IP DNS verification**: when a protected subscription, rule-set, geo/`.srs`, or core download receives a TUN Fake-IP DNS answer, Crossbow checks the target hostname with DNS over HTTPS at Cloudflare (`1.1.1.1`), with fallback to Google (`8.8.8.8`) or Alibaba Cloud DNS (`223.5.5.5`) if the resolver fails. The resolver receives the hostname, DNS query fields (A or AAAA), and connecting IP, but not the full URL, path, query parameters, or credentials.
- **Latency tests & diagnostics probes**: node latency tests, diagnostics, and reachability checks send lightweight `generate_204` HTTP or DNS probes to `www.gstatic.com`, `cp.cloudflare.com`, or a URL-test target you configured, without subscription URLs, node lists, or account data.
- **Feedback**: the in-app button only opens the GitHub issue template picker in your browser.
- **This website**: the home and download pages ask your browser to read GitHub's public Releases API.

The metrics Worker also reads public GitHub star and download counts on a daily schedule. That job does not receive desktop profiles.

## Anonymous usage statistics (desktop)

Anonymous usage reporting is **enabled by default** and can be turned off at any time in **Settings → General → Anonymous usage statistics**.

- **Endpoint**: `https://crossbow-metrics.aaaayu1019.workers.dev/api/v1/active` (`POST`, JSON, 5s timeout, no redirects)
- **Frequency**: At most once per UTC+8 calendar day. Direct delivery ignores environment proxies (`.proxy(None)`) and allows up to 6 attempts (1 initial + 5 retries at `60s, 120s, 300s, 900s, 1800s`). After a direct attempt fails while Crossbow's core and TUN or system proxy are active, a separate local-proxy retry budget allows up to 6 attempts (1 initial + 5 retries at the same backoff intervals) through `http://127.0.0.1:<mixed_port>`.
- **Local state**: Stored in `<data_dir>/activity-reporting.json`. Unix files use `0600` permissions. Windows inherits the user data-directory ACL. The file is excluded from config-package backups.

| Field | Description |
| --- | --- |
| `day` | UTC+8 calendar day index |
| `daily_id` | Random 32-character hex ID rotated every day for same-day deduplication only |
| `platform` | Operating system (`macos`, `windows`, or `linux`) |
| `version` | Crossbow desktop app version |

Reports never include subscription URLs, proxy nodes, browsing or DNS history, account credentials, or hardware identifiers. The metrics database stores only those four fields and does not store IP addresses. Standard HTTPS transport still reaches the Cloudflare Workers edge, which receives the connecting IP while handling the request. If the report is sent through the local mixed port, that connecting IP is the proxy path's address.

The update check requests a public GitHub file. Crossbow does not add subscription data, node lists, or the anonymous `daily_id` to that request. The updater plugin's exact User-Agent string is not set in Crossbow source, so this page does not invent one.

A subscription fetch sends the URL you entered to that subscription host. If the URL contains a token or password, the host receives that value as part of the URL. The downloaded profile stays on your device.

## Processors

| Processor | Role |
| --- | --- |
| Cloudflare Workers and D1 | Receive anonymous activity reports and store daily public GitHub snapshots |
| GitHub | Host releases, update files, the public Releases API, and feedback issues |
| Netlify | Host this static website at `crossbow-client.netlify.app` |
| Your subscription provider | Serve the subscription URL you imported |
| Your rule-set host | Serve a remote rule set you added |
| Geo, `.srs`, and core release hosts | Serve public GeoIP / GeoSite, `.srs` rule sets, and optional core archives (`gh-proxy.com`, jsDelivr, `raw.githubusercontent.com`, GitHub MetaCubeX / SagerNet) |
| Connectivity probe hosts | Answer latency tests, diagnostics, and reachability probes (`www.gstatic.com` / Google, `cp.cloudflare.com` / Cloudflare) |
| Cloudflare, Google and Alibaba Cloud DNS | Resolve hostnames for Fake-IP verification |
| Your selected proxy nodes | Carry traffic when you use those nodes |

Crossbow does not send subscription URLs, node credentials, or browsing history to the metrics Worker, the feedback entry, or this website. These third parties process connection data under their own policies. This project does not set their retention periods.

## Credential handling

Desktop Crossbow encrypts subscription URLs, downloaded subscription content, and node credentials in local store files with AES-256-GCM. The data key is protected with Windows DPAPI for the current user, macOS Keychain, or Linux Secret Service (for example, GNOME Keyring or KWallet) when it is available. If Linux Secret Service cannot store the key, Crossbow keeps a permission-restricted key file and still encrypts the payloads.

- Windows: `%APPDATA%\com.richard.crossbow\`
- macOS: `~/Library/Application Support/com.richard.crossbow/`
- Linux: `~/.local/share/com.richard.crossbow/`, or `$XDG_DATA_HOME/com.richard.crossbow/` when `XDG_DATA_HOME` is set

`store.json` in that directory holds profile URLs, downloaded subscription content, node credentials inside that content, overrides, and rule-set URLs. Crossbow seals that file, its snapshots, and leftover corrupt or backup copies. Existing plaintext files still load, then they are rewritten in the sealed form. A failed decrypt leaves the original file in place. On Unix, owned directories use `0700` and files use `0600`. On Windows, files inherit the parent directory ACL.

A config-package export is encrypted with a password you choose. Older unencrypted packages can still be imported. While the core is running, `runtime/config.yaml` stays plaintext because the core reads that file directly; Crossbow seals it after the core stops. The Windows service writes `$INSTDIR\service-runtime` only while its core is running and deletes that runtime copy on stop. See [Data & log locations](/guide/data-locations) for the directory layout.

These credentials are used on the device to fetch subscriptions and run the proxy core. They are not uploaded to the metrics Worker or to a Crossbow account server. The subscription or rule-set host still receives the URL you asked Crossbow to fetch.

## Retention and deletion

On the metrics service:

- Raw anonymous reports (`day`, `daily_id`, `platform`, `version`) are kept for the most recent **7 Beijing calendar days**, then deleted by a daily cleanup job.
- Daily aggregate counts by platform and version are **not** deleted by that job. **This repository does not configure a retention period for those aggregates.**
- Public GitHub snapshot rows have **no deletion job or retention period configured in this repository.**
- Worker logging is limited to scheduled snapshot and cleanup results. Automatic request logs and traces are off. **Cloudflare's own log retention period is not configured in this repository.**
- Because the daily ID changes every UTC+8 day and is not tied to an account, Crossbow cannot look up one installation's past reports in order to delete them on request.

On your device:

- Local traffic statistics keep 30 local days, with a 4 MiB file cap, and stay on the device.
- Local logs default to 7 days; you can choose 1, 3, 5, 7, 15, or 30 days.
- Windows uninstall removes the program directory and the service runtime cache, and **leaves** `%APPDATA%\com.richard.crossbow` in place so a reinstall keeps subscriptions and settings.
- This repository does not include a macOS or Linux uninstaller that deletes the data directory.

To delete local Crossbow data, quit the app and delete the data directory above. On Windows, uninstall first if you also want the program files and service removed.

## User controls

- Turn anonymous statistics off or on in **Settings → General → Anonymous usage statistics**.
- Turn automatic update checks off in **Settings → Logs & updates**. Automatic download is off by default.
- Choose whether a remote profile updates itself, and how often, on the profile card. The default interval is off.
- Pause or clear local traffic statistics on the **Stats** page.
- Change log saving and retention in **Settings → Logs & updates**.
- Open the feedback form only if you choose to, and review any diagnostics or logs before pasting them into GitHub.
- Delete profiles, rule sets, or overrides in the app, or delete the data directory, to remove local files.
- Clear this website's data in your browser to remove the GitHub release cache and theme or language preferences.

## In-app feedback entry

**Settings → Logs & updates → Feedback → Open feedback form** opens the GitHub issue template picker (`https://github.com/Richard-Zhang1019/Crossbow/issues/new/choose`) in your default browser. It does **not** attach logs, diagnostics, or user data automatically.

If you want to include troubleshooting details in an issue, you can separately copy a whitelist-sanitized summary on the **Diagnostics** page or export sanitized logs on the **Logs** page, review them locally, and paste them manually.

## Website privacy & analytics

This website is a static site that currently loads **no** third-party analytics scripts, advertising trackers, or tracking cookies. To populate installer links, the home and download pages query GitHub's public Releases API (`https://api.github.com/repos/Richard-Zhang1019/Crossbow/releases/latest`) directly from your browser and cache that public release metadata for 10 minutes in `localStorage` (`crossbow-release-cache-v1`). Theme and language preferences are also kept only in your browser's `localStorage`. Netlify hosts the static pages and receives ordinary website request metadata, including visitor IP addresses.

Before any privacy-friendly, cookie-free website analytics is added in the future, this page and the repository's [docs/PRIVACY.md](https://github.com/Richard-Zhang1019/Crossbow/blob/main/docs/PRIVACY.md) will be updated first with the provider and collected metrics.
