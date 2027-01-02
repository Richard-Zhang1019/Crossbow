// English copy（key 与组件调用一一对应；新增文案时两个语言文件同步添加）
export default {
  "home.13": "Seeing a macOS security warning?",
  "home.14": "Make sure the package comes from ",
  "home.15":
    ". Download it again and follow the system prompts to open it. Avoid packages from unknown sources.",
  "home.16": "Which protocols are supported?",
  "home.17":
    "Choose mihomo or sing-box; protocol support depends on the selected core. mihomo supports Shadowsocks, VMess, VLESS, Trojan, Hysteria2, TUIC, WireGuard, and its other supported protocols, with Clash subscription and configuration compatibility.",
  "home.18": "Is TUN mode supported?",
  "home.19":
    "On macOS, Windows, and the Linux preview, enable TUN on the Overview page, or toggle it from the tray menu. macOS asks for administrator authorization the first time, Windows needs the background service installed, and Linux needs the systemd / polkit service. On macOS and Windows, TUN can run alongside Crossbow’s system proxy with independent controls. Disable TUN in other VPNs or proxy apps first to avoid routing conflicts. Before testing, read the ",
  "home.20": "Offline recovery guide",
  "home.21": ".",
  "home.22": "What about Linux and iOS?",
  "home.23":
    "A community Linux x86_64 preview archive is available, mainly tested on CachyOS + niri / Wayland. App proxies need manual setup, and TUN requires systemd / polkit. AppImage, DEB, and in-app updates are not available yet. ",
  "home.24": "See the platform support matrix",
  "home.25": ". iOS is being tested on physical devices and is not publicly distributed yet.",
  "home.usageStatsQuestion": "What does anonymous usage reporting collect?",
  "home.usageStatsAnswer":
    "On desktop versions that support usage statistics, reporting is on by default. It sends only the date, platform, app version, and a random ID that changes daily to prevent double counting. Reports contain no subscription URLs, proxy nodes, browsing history, account details, or hardware identifiers. The metrics database does not store IP addresses. Turn reporting off at any time in Settings → General → Anonymous usage statistics. ",
  "home.usageStatsPrivacyLink": "Read the full privacy disclosure",
  "home.ctaNote": "Open source (MIT) · macOS / Windows · Linux (Experimental)",
  "home.faqMoreLink": "troubleshooting docs →",
  "home.44": "A screenshot of the Crossbow desktop overview.",
  "home.70": "Frequently asked questions",
  "guide.25":
    "First time? Follow these five steps. Advanced topics (dual cores, JS overrides) come later in the guide and can wait.",
  "guide.26": "Install",
  "guide.27":
    "On macOS download the DMG and drag it into Applications; on Windows run the installer; on Linux unpack the archive and run run.sh. Installers come from GitHub Releases.",
  "guide.28": "For support boundaries see ",
  "guide.29": "Platform support matrix",
  "guide.30": ".",
  "guide.31": "Import a subscription",
  "guide.32":
    "Paste a subscription URL on the Config page, or drag a .yaml file into the window. Imports are validated on the spot; set an update interval once and forget it.",
  "guide.33": "Pick a node",
  "guide.34":
    "Pick a node by region or latency on the Nodes page, or keep Auto select and let the core decide.",
  "guide.35": "Take over the network",
  "guide.36":
    "Turn on the system proxy on the overview for everyday browsing; enable TUN only when you need to take over more apps (macOS asks for admin once, Windows installs a service first).",
  "guide.37": "Verify",
  "guide.38":
    "Confirm the exit and rates on the overview, run a delay test on the Nodes page, then verify with a real browser visit. When something doesn't connect, open Diagnostics.",
  "guide.40":
    "Crossbow supports mihomo and sing-box. Before switching, check that the target core supports your subscription’s protocols and rules. Configuration formats are converted automatically, followed by a core restart.",
  "guide.41": "Download a core",
  "guide.42":
    "Settings → Network & core → sing-box → Download core (about 20 MB, with mirror support). Already installed cores are not downloaded again.",
  "guide.43": "Switch cores",
  "guide.44":
    "Choose the target engine in Settings → Network & core and download it if missing. After installation, apply the engine. A running core reloads or restarts, with configuration converted for that engine.",
  "guide.45": "Before switching",
  "guide.46":
    "Check that the target core supports your node types. Both cover most common protocols; for less common ones, consider staying on mihomo. sing-box supports single-node isolation and tiered diagnostics: unsupported nodes are skipped with empty groups pruned, imports can proceed with redacted warnings, security fields are never stripped, and top-level dns, non-empty hosts, or active sniffer/tun remain explicitly rejected. Crossbow-managed rule sets (geoip/geosite .srs) use multi-mirror fallback (mirrors → GitHub direct), local caching, integrity checks, and daily updates.",
  "guide.48": "Configuration → Overrides → New override → JS script. Write ",
  "guide.49":
    " and return the transformed configuration. Scripts run in a sandbox without network or file access and are tested on save.",
  "guide.52": "Copy code",
  "guide.53": "Copy",
  "guide.54": "Write & bind",
  "guide.55":
    "Create a script → paste the code → Save (syntax and runtime checks run automatically) → bind it to the current subscription and enable it.",
  "guide.56": "Apply overrides in order",
  "guide.57":
    "Enable multiple overrides and Merge patches together. They are applied to the subscription in list order. For remote subscriptions, system-level and untrusted extra-inbound sanitization runs before user overrides so Merge and JS overrides retain full authority.",
  "guide.58": "Recover from an error",
  "guide.59":
    "If an override prevents startup, safe mode temporarily disables all overrides and restarts the core. Fix and save the script to return to normal.",
  "guide.61":
    "Put a link like this on a web page. Users with Crossbow installed can open it to confirm an import:",
  "guide.62":
    "URL-encode the url parameter. For users without Crossbow, provide a fallback to the download page. This works well in provider or self-hosted service documentation.",
  "guide.63":
    "When the core is running, the macOS menu bar shows upload and download rates, refreshed every second in a compact, fixed-width layout. It also works in lightweight mode and disappears when the core stops. This feature is currently macOS-only.",
  "guide.64":
    "The shared HTTP and SOCKS5 port defaults to 7897. In Settings → Network & core, choose Edit beside the port, then Apply or press Enter. Escape cancels; moving focus does not save. A running core may briefly restart. The system proxy bypasses local and private network addresses.",
  "guide.65":
    "If another proxy app holds port 7897, startup reports the conflict. Choose an unused port in Settings.",
  "guide.66":
    "To share the proxy with devices on the same network, enable Allow LAN and use this computer’s LAN IP and mixed port. This listens on 0.0.0.0; enable it only on trusted networks and review the system firewall rules.",
  "guide.68":
    "The community x86_64 archive is mainly tested on CachyOS + niri / Wayland. Thanks to ",
  "guide.69":
    " for the adaptation and field feedback. Other distros and desktop environments are not fully verified yet.",
  "guide.70": "Extract & run as a regular user",
  "guide.71": "From the ",
  "guide.72": "Download page",
  "guide.73": ", get the TAR.GZ, verify SHA256SUMS, extract it, and run ",
  "guide.74":
    ". Do not launch the GUI as root. AppImage / DEB packages and in-app updates are not available yet.",
  "guide.75": "Set the app proxy manually",
  "guide.76":
    "Import a subscription and choose a working node. Set the browser or terminal HTTP / SOCKS proxy to 127.0.0.1 and the port shown in Crossbow Settings. The Linux preview does not change desktop proxy settings automatically. Check the core path with the site connectivity tests first.",
  "guide.77": "Install the service if you need TUN",
  "guide.78": "With systemd / polkit and mihomo, follow the repository’s ",
  "guide.79": "Linux networking guide",
  "guide.80":
    " to install the optional service. Full host TUN, suspend/resume, and other desktop scenarios are still being validated. Prepare a recovery plan first, and avoid running another VPN’s TUN at the same time.",
  "guide.81": "Check version-specific changes and support scope in the",
  "guide.82": "release notes",
  "guide.83": ". Detailed validation records are in the ",
  "guide.84": "Linux testing document",
  "guide.85":
    "On macOS / Windows, start with the system proxy on Overview for everyday browsing. Enable TUN on the Overview page for apps that ignore system proxy settings. Both can run together with independent controls. After disabling TUN, check the system proxy state and connectivity.",
  "guide.86": "Before enabling",
  "guide.87":
    "Disable TUN in Clash Verge or any other VPN first, and check that your configuration and node work. Before testing recovery, prepare a backup proxy using the offline recovery guide.",
  "guide.88": "Enable & verify",
  "guide.89":
    "Open Overview and turn on TUN mode. You can also toggle TUN from the tray menu. macOS requires administrator authorization on first use; Windows needs the background service installed. Open a website and inspect logs; on macOS, also check menu bar rates to verify that traffic passes through the core.",
  "guide.90": "Disable or recover",
  "guide.91":
    "After disabling TUN, check that the original system proxy settings and connection are restored. If connectivity is lost during testing, run the repository’s ",
  "guide.92": "offline recovery commands",
  "guide.93": ". These commands depend on a backup proxy that is still running.",
  "guide.94":
    "Enable Lightweight mode in Settings → General. Closing the window keeps the proxy and tray running while releasing interface memory. Click the tray icon to reopen. Use Quit in the tray menu to exit completely. A running core is handed off and adopted again on the next launch.",
  "guide.96":
    "Click the bell to see recent notifications. Unread and unresolved are different states: marking everything as read does not fix a failure. Once it is fixed through Diagnostics or Settings, the original record shows recovery.",
  "guide.97":
    "Theme, language, and routine setting changes do not repeat success messages. Tasks continue after you dismiss progress notifications; failures offer redacted details. Records last only for the current session. Use logs for longer-term investigation.",
  "guide.98":
    "Select a subscription in Configuration → Sources. Review its update status before requesting a manual update.",
  "guide.99": "Review update times",
  "guide.100":
    "Details show the last success and next update or retry time. Turn automatic updates off or choose a 6, 12, or 24 hour interval.",
  "guide.101": "Failures and node changes",
  "guide.102":
    "Failed updates keep the previous configuration and show the latest failure reason. Successful updates report added, removed, and changed node counts.",
  "guide.103":
    "The five most recent snapshots are kept before saving. Open Configuration → Sources → Backup & migrate → Restore snapshot and choose a point by time and contents.",
  "guide.104": "Confirm the scope",
  "guide.105":
    "Recovery replaces profiles, overrides, active selection, process rules, user rules, custom groups, and independent rule sets from the snapshot. Appearance, ports, engine, DNS, and takeover settings remain local. Snapshot recovery and portable packages have different scopes: inspect the preview first.",
  "guide.106": "Check the connection afterward",
  "guide.107":
    "The current version is snapshotted first; a running core may reload or briefly restart. After recovery, check the active profile, node, and diagnostic results. Keep a separate data-directory backup before upgrading.",
  "guide.108":
    "Core operation, traffic takeover settings, and network connectivity are different states. A running core does not prove that a browser can reach a website.",
  "guide.109": "Start with the first diagnostic blocker",
  "guide.110":
    "Open Monitoring → Diagnostics or the top Diagnostics button. Review checking, passed, failed, and skipped steps. Address the first blocker with its available repair action or configuration link, then run the checks again.",
  "guide.111": "Inspect connections and logs",
  "guide.112":
    "In Monitoring → Connections, search targets, rules, chains, or processes. Open a row to copy its full details. In Logs, select levels and keywords, pause following to read, copy an entry, or export the filtered results as redacted logs.",
  "guide.113": "Read site tests in context",
  "guide.114":
    "Site connectivity tests in Nodes retain the time and outbound. Retest after changing paths. An HTTP restriction means the target responded but limited access; it differs from a connection failure and does not prove the browser uses the proxy.",
  "guide.115":
    "On macOS and Windows, check the version in Settings → Logs & updates. The Linux preview requires a new archive downloaded manually.",
  "guide.116": "Confirm a download after a manual check",
  "guide.117":
    "Check for updates only checks the version. Choose Download when a new version is found, then follow the restart prompt to install. Manual checks wait for confirmation even when automatic downloads are enabled.",
  "guide.118": "Set background update preferences",
  "guide.119":
    "Configure automatic checks and downloads separately. Scheduled checks run about 30 seconds after startup and every 6 hours afterward. Automatic downloads apply only to these scheduled checks.",
  "guide.120":
    "Windows x64 is a Stable release. The installer bundles CrossbowService (required for TUN; NTFS volume required), and privileged service configs are filtered with a top-level key allowlist and public URL validation. Code signing is currently optional Authenticode (unsigned installers trigger SmartScreen — verify the official GitHub Releases source and SHA256SUMS). If installation or an update reports locked files, close other Crossbow instances and retry as instructed, or rerun the full installer to repair a missing service.",
  "guide.121": "Windows installation, service, and upgrade guide ↗",
  "guide.windowsTrustModel": "Windows service trust model & security boundaries ↗",
  "guide.windowsPlatformMatrix": "Platform support matrix & known limitations ↗",
  "guide.controllerLocal":
    "Controller channel: by default, user-mode mihomo communicates with the desktop app over a local Unix domain socket (macOS / Linux) or Named Pipe (Windows) rather than exposing a local TCP controller port. sing-box and privileged service-managed cores use 127.0.0.1 loopback. Privileged service-managed controller traffic also goes through the service's loopback controller proxy, which validates the Host header and rejects browser Origin headers.",
  "guide.subSecurityTitle": "Remote subscription sanitization & source security",
  "guide.subSecurityBody":
    "Before user Merge or JS overrides run, remote subscriptions automatically strip system-level keys (external controller, TLS, eBPF, auth, etc.) and extra inbounds (listeners, tunnels, port, etc.) without reducing override authority; local profiles are untouched. If a subscription legitimately needs extra inbounds, enable Source security → Trust extra inbounds on its card. Sanitization emits a redacted summary notification.",
  "guide.122": "On macOS, data is stored in ",
  "guide.123":
    ": store.json (subscriptions, settings, and overrides, with five snapshots kept before saving), runtime/ (runtime state and logs), and binaries/ (core binaries). Data from",
  "guide.124":
    " data migrates automatically; backing up the new directory before an upgrade is a good idea.",
  "guide.125": "On Windows, data is stored in ",
  "guide.126": ". The directory contains the same files as on macOS. Back it up before upgrading.",
  "guide.127": "On Linux, data is stored in ",
  "guide.128":
    " (or $XDG_DATA_HOME/com.richard.crossbow/ when XDG_DATA_HOME is set). Back it up before upgrading.",
  "features.1": "Support matrix",
  "features.2": "Platform support matrix",
  "features.3":
    "Each device maps to its own capability set: OS, CPU, TUN, dual cores and auto update. Check the matrix before picking the machine.",
  "features.4":
    "macOS and Windows are Stable; Linux x86_64 is Experimental; iOS is in development.",
  "features.5": "Nodes",
  "features.6": "Node selection & latency tests",
  "features.7":
    "Find a suitable node by region, name, or latency. Keep automatic selection or pick a node manually.",
  "features.8":
    "Group nodes by region (recognizing Chinese, English, Japanese, and Korean keywords plus IATA airport codes, with flag emojis taking priority), then narrow the list with name search, available-only filtering, and latency sorting.",
  "features.9":
    "Test one node or an entire group, with distinct testing, success, and timeout states.",
  "features.10":
    "Manually pin a node in an automatic group, then use Restore automatic to let the core choose again.",
  "features.11":
    "On macOS, switch nodes and view latency from the tray without reopening the main window.",
  "features.nodesBatchCancel":
    "Latency batches can be cancelled midway (finished results kept, the rest marked cancelled); stale results are dropped after a profile switch, and unified delay strips handshake overhead so cross-protocol numbers compare.",
  "features.12": "Subscriptions",
  "features.13": "Subscriptions",
  "features.14":
    "Import by URL, paste, file, drag and drop, or deep link. Track usage and expiry. Failed automatic updates keep the previous configuration and retry with exponential backoff.",
  "features.15":
    "Validate on import. Invalid formats report an error without overwriting the working configuration.",
  "features.16":
    "Subscription cards show remaining traffic and expiry, with a warning as expiry approaches.",
  "features.17":
    "Set update intervals per subscription (six hours by default). Failed updates keep existing nodes and the previous configuration.",
  "features.18": "Use crossbow://import?url=… deep links to import directly from a sharing page.",
  "features.19":
    "Switch imported profiles directly from the top profile selector. Check the outbound and takeover state in Overview afterward.",
  "features.20":
    "Profile details show the last successful update, the next update or retry, and the latest failure reason. Update summaries count added, removed, and changed nodes.",
  "features.subSecurity":
    "Remote subscriptions strip system-level keys and extra inbounds before user overrides (local profiles stay untouched); allow extra inbounds per subscription via Source security → Trust extra inbounds, with redacted warnings.",
  "features.21": "Protection",
  "features.22": "System proxy protection",
  "features.23":
    "On macOS / Windows, snapshot settings before enabling the proxy and restore them on exit or crash. Recover automatically when the core fails.",
  "features.24":
    "Journal the original HTTP, HTTPS, and SOCKS settings for each network service before enabling the proxy.",
  "features.25":
    "After an exit, crash, or forced termination, the next launch restores the original settings first.",
  "features.26":
    "If the core crashes, restore the system proxy and report the problem. Configuration errors caused by overrides trigger safe mode, restarting once without overrides.",
  "features.27":
    "If another program holds the mixed port, report the conflict before startup instead of leaving the interface stuck on Starting.",
  "features.sysproxyReconnect":
    "Wi-Fi and hotspot switches, sleep/wake, and IPv6-only networks recover takeover automatically; the primary network service is identified even without an IPv4 route.",
  "features.sysproxyNoPrompt":
    "Toggling the system proxy no longer prompts for admin credentials; a cleared proxy setting gets an explicit re-enable guide and is never silently overwritten.",
  "features.28": "Networking",
  "features.29": "TUN mode",
  "features.30":
    "Capture more app traffic through a virtual interface. On macOS / Windows, TUN can run with Crossbow’s system proxy. The Linux preview needs a separate service.",
  "features.31":
    "macOS needs administrator authorization on first use. Windows needs the background service. Linux needs the systemd / polkit service. After setup, control TUN from Overview or the tray menu.",
  "features.32":
    "TUN and Crossbow’s system proxy can run together. Disable TUN in other proxy apps or VPNs first to avoid route conflicts.",
  "features.33":
    "The Linux preview runs mihomo TUN through systemd / polkit. Full validation across desktops and real network conditions is still in progress.",
  "features.34":
    "If another VPN or proxy owns the tunnel routes, disable its TUN first. For a lost connection, follow the repository’s offline recovery guide.",
  "features.35": "Diagnostics",
  "features.36": "Network diagnostics",
  "features.37":
    "Check the core, controller, configuration, port, system proxy, proxy connectivity, and DNS in dependency order. Find the first blocker before proceeding.",
  "features.38":
    "Check the core, controller readiness, configuration, listening port, system proxy destination, proxy connectivity, and DNS in that order.",
  "features.39":
    "Each step shows checking, passed, failed, or skipped. Results prioritize the first blocker with an available repair action or a link to configuration.",
  "features.40":
    "Diagnostic results remain in the current app session. Run the checks again after a repair to verify dependent steps.",
  "features.104":
    "Failures are captured automatically: layered probes via the proxy and direct baselines record failure classes, keeping the original samples and a recovery probe for troubleshooting and sharing.",
  "features.105":
    "Diagnostics summaries copy with a sanitized whitelist: versions, OS, core and check results only -- no subscription or node details.",
  "features.106":
    "The fault card distinguishes ongoing, verified-recovery and historical records, so both self-healing and manual recovery leave evidence.",
  "features.41": "Overrides",
  "features.42": "JS overrides",
  "features.43":
    "Transform subscriptions with function main(config): filter nodes, rewrite rules, or inject configuration. Validate on save and locate errors immediately.",
  "features.44":
    "Run a sandboxed JS engine without network or file access. Overrides transform only the subscription configuration.",
  "features.45":
    "Use scripts and Merge patches together, with multiple overrides bound to specific subscriptions.",
  "features.46": "A trial run on save reports syntax and runtime errors with line information.",
  "features.47":
    "An override failure triggers safe mode, restarting the core with overrides disabled. Fix and save the script to restore normal operation.",
  "features.48": "Lightweight",
  "features.49": "Lightweight mode",
  "features.50":
    "Close the window while the core and proxy keep running. Release interface memory and restore the current state when you reopen, with tray controls always available.",
  "features.51":
    "The GUI retains tray controls and core management while releasing WebView memory.",
  "features.52":
    "The detached core stays alive. Reopening Crossbow adopts it and restores the current state.",
  "features.53": "Live menu bar traffic on macOS continues in lightweight mode.",
  "features.54": "Monitoring",
  "features.55": "Live monitoring",
  "features.56":
    "Menu bar rates, traffic charts, per-process usage, individual connection controls, and filtered logs show what is happening.",
  "features.57":
    "On macOS, upload and download rates appear on two lines, with a fixed width to avoid jitter.",
  "features.58":
    "Overview shows live traffic charts, totals, the current exit node, and its latency.",
  "features.59":
    "The Connections page groups traffic by process and lets you close individual connections.",
  "features.60":
    "Open a connection row for its full target, matched rule, routing chain, and process path. Copy fields or all details, sort by traffic, search, and pause refresh. The list shows the first 1000 connections by default, can load more, and caps at 20000 rows. Search and the by-process view cover every connection.",
  "features.61":
    "Select multiple log levels, filter by keyword, pause following, jump to the bottom, and copy individual entries. Export the filtered results as redacted logs.",
  "features.62":
    "Test YouTube, X, Google, and GitHub from Nodes, with the test time and outbound recorded. Path changes prompt a retest; HTTP restrictions are distinguished from connection failures.",
  "features.63": "Cores",
  "features.64": "Two proxy cores",
  "features.65":
    "Use mihomo for broad ecosystem compatibility or sing-box for its protocol support. Download and switch from within the app.",
  "features.66":
    "Download the desired core in Settings (about 20 MB, with mirror support). A core must be installed before switching to it.",
  "features.67":
    "Switching restarts the core and converts the configuration automatically. sing-box uses JSON with a Clash-compatible API.",
  "features.68":
    "Crossbow-managed sing-box rule sets (geoip/geosite .srs) use multi-mirror fallback (mirrors → GitHub direct), local caching, integrity checks, and daily updates.",
  "features.69":
    "Connection monitoring continues after a core switch. On macOS, menu bar rates keep updating.",
  "features.singboxPartial":
    "sing-box conversion supports single-node isolation and tiered diagnostics: unsupported nodes are skipped with empty groups pruned, imports can proceed with redacted warnings, security fields are never stripped, and top-level dns, non-empty hosts, or active sniffer/tun remain explicitly rejected.",
  "features.70": "Notifications",
  "features.71": "Notifications & feedback",
  "features.72":
    "Keep errors, actionable problems, and background progress together. Visible changes such as theme or language switches stay quiet.",
  "features.73":
    "The bell indicates unread items. The notification center organizes open issues and recent events, merges repeated failures, and keeps recovery in the same record.",
  "features.74":
    "Updates, core downloads, and latency tests share progress feedback. Dismissing a notification does not cancel the task; failures remain available for review.",
  "features.75":
    "Technical details are redacted and can be copied, with shortcuts to Settings, Logs, or Diagnostics. History is limited to recent records in the current session, not a permanent log.",
  "features.76":
    "Linux background notifications use native desktop alerts instead of focus-stealing overlays.",
  "features.77": "Recovery",
  "features.78": "Configuration snapshots and recovery",
  "features.79":
    "Keep the five most recent configuration snapshots before saving. Review their time and profile and override counts, then choose a version to restore.",
  "features.80":
    "Open Configuration → Sources → Backup & migrate → Restore snapshot to review snapshots and confirm the impact before restoring.",
  "features.81":
    "Restore subscriptions, local profiles, overrides, the active profile, process rules, user rules, custom groups, and independent rule sets, while preserving appearance, ports, engine, DNS, and takeover settings.",
  "features.82":
    "The current version is snapshotted first. A running core may reload or briefly restart. Automatic snapshots do not replace a data-directory backup before upgrading.",
  "features.83": "Updates",
  "features.84": "App updates with your confirmation",
  "features.85":
    "Check, download, and install updates in the macOS and Windows app. Checking a version and downloading it are separate actions.",
  "features.86":
    "A manual Check for updates only checks the version. Choose Download to proceed, even when automatic downloads are enabled.",
  "features.87":
    "Configure automatic checks and downloads separately. Automatic downloads apply to scheduled checks; a completed download prompts a restart to install.",
  "features.88":
    "The Linux preview requires a new archive from the release page. See the guide for Windows installation and service details.",
  "features.89": "Preferences",
  "features.90": "Appearance and connection settings",
  "features.91":
    "Choose light, dark, or system appearance and Chinese or English. Adjust the port and local network access for your setup.",
  "features.92":
    "Change the theme and language in app settings. System appearance follows device light and dark changes.",
  "features.93":
    "HTTP and SOCKS5 share the mixed port. Apply a change with Apply or Enter; moving focus does not save.",
  "features.94":
    "With Allow LAN enabled, devices on the same network can use this computer’s LAN IP and mixed port. The system firewall must allow access.",
  "features.95": "A community-built Linux preview",
  "features.96":
    "An x86_64 TAR.GZ is available, mainly tested on CachyOS with niri / Wayland as desktop support improves.",
  "features.97":
    "The archive includes the GUI, mihomo, and optional service scripts. Run as a regular user and manually set HTTP / SOCKS proxies in your browser or terminal.",
  "features.98":
    "TUN needs the systemd / polkit service and currently uses mihomo. Linux does not yet offer a system proxy switch, AppImage / DEB packages, or in-app updates.",
  "features.99":
    "Full host TUN on niri, suspend/resume, and other desktop environments still need validation. This preview is intended for testers willing to share feedback.",
  "features.103b":
    "Failed imports roll back automatically and keep a pre-write snapshot, restorable via Restore snapshot.",
  "features.135": "Config package and device migration",
  "features.configPackageTag": "Migration",
  "features.136":
    "Bundle subscriptions, override chains, the active profile, process rules, independent rule sets, custom groups, and custom DNS when it is enabled into a versioned JSON file; import it on another device to restore those items.",
  "features.137":
    "Export clearly warns that the package contains subscription and node credentials; import previews additions and replacements, merging conflicts. Domain/IP user rules do not travel with the package. Appearance, ports, engine, and takeover settings stay local. Inherited DNS is not exported as a separate setting.",
  "features.100": "Manage configs",
  "features.101": "Connection takeover",
  "features.102": "Observability & troubleshooting",
  "features.103": "Maintenance & recovery",
  "features.capabilities": "Capabilities and limits",
  "features.matrixHeading": "Platform capability matrix",
  "features.108": "Capability",
  "features.109": "Experimental",
  "features.110": "In development",
  "features.111": "Installer",
  "features.112": "signed & notarized",
  "features.113": "optional signing",
  "features.114": "community archive",
  "features.115": "not publicly distributed yet",
  "features.matrixLinuxSub": "x86_64 (Experimental)",
  "features.matrixPkgMac": "DMG (signed & notarized)",
  "features.matrixPkgWin": "EXE (optional signing)",
  "features.matrixPkgLinux": "TAR.GZ (community archive)",
  "features.matrixScrollHint": "← Scroll horizontally to view all platforms →",
  "features.116": "System proxy",
  "features.117": "automatic snapshot & restore",
  "features.118": "manual setup",
  "features.119": "admin authorization",
  "features.120": "system-service backed",
  "features.121": "experimental systemd / polkit service",
  "features.122": "Dual cores",
  "features.123": "In-app auto update",
  "features.124": "manual download",
  "features.125": "Support tier",
  "features.126": "Stable",
  "features.matrixSysReq": "System requirements",
  "features.matrixReqMac": "macOS 13.0+ (Apple Silicon)",
  "features.matrixReqWin": "Windows 10 / 11 x64 (NTFS)",
  "features.matrixReqLinux":
    "x86_64, glibc 2.39+ (Ubuntu 24.04), GTK3 / WebKitGTK 4.1, systemd (TUN)",
  "features.matrixReqIos": "iOS 17+",
  "features.matrixCanonicalPrefix":
    "Full system requirements, known limitations, and Linux Stable graduation criteria live in ",
  "features.matrixCanonicalLink": "Platform support matrix (docs/PLATFORM-SUPPORT.md) ↗",
  "features.127":
    "Update contents follow each platform's release notes. For Linux acceptance boundaries and setup steps see",
  "features.128": "Linux support scope",
  "features.129": ".",
  "download.1": "Download Crossbow",
  "download.2": "Past releases ↗",
  "download.3": "Platform support matrix →",
  "download.canonicalMatrix": "Full platform support matrix (GitHub) ↗",
  "download.4":
    "iOS is being tested on physical devices and is not publicly available yet. For installation or connection help, read the ",
  "download.5": "Documentation",
  "download.6": ".",
  "layout.1": "Skip to main content",
  "layout.2": "Crossbow home",
  "layout.3": "Main navigation",
  "layout.4": "GitHub source (opens in a new tab)",
  "layout.5": "GitHub source",
  "layout.6": "Appearance",
  "layout.7": "System",
  "layout.8": "Light",
  "layout.9": "Dark",
  "layout.10": "Language",
  "layout.11": "中文",
  "layout.12": "Download",
  "layout.13": "Menu",
  "layout.14": "Features",
  "layout.16": "Past releases ↗",
  "layout.17": "Report an issue ↗",
  "layout.18": "Open source (MIT)",
  "layout.19": ", bring your own nodes or configuration.",
  "footer.tagline": "See every connection, clearly. Transparent open-source proxy client.",
  "footer.colProduct": "Product",
  "footer.colDocs": "Documentation",
  "footer.colCommunity": "Community",
  "footer.download": "Download",
  "footer.matrix": "Support matrix",
  "footer.quickStart": "Quick start",
  "footer.override": "JS overrides",
  "footer.troubleshooting": "Troubleshooting",
  "footer.linux": "Linux preview",
  "footer.github": "GitHub repository ↗",
  "footer.license": "MIT License ↗",
  "footer.privacy": "Privacy",

  "notfound.title": "Page not found · Crossbow",
  "notfound.desc": "This route isn't connected. Head to Crossbow downloads and the guide instead.",
  "notfound.heading": "This route isn't connected.",
  "notfound.hint":
    "The page may have moved, or never existed. These destinations are still reachable:",
  "notfound.download": "Download Crossbow",
  "notfound.guide": "Read the guide",
  "notfound.back": "Back to home →",
  "nav.home": "Home",
  "nav.features": "Features",
  "nav.guide": "Documentation",
  "card.1": "Apple Silicon · macOS 13.0+",
  "card.2": "Download DMG",
  "card.3": "Signed with Developer ID and notarized. Drag into Applications to launch.",
  "card.4": "Download EXE",
  "card.5":
    "Optional Authenticode signing; unsigned installers trigger SmartScreen — verify the official GitHub Releases source and SHA256SUMS.",
  "card.6": "x86_64 · Ubuntu 24.04 / glibc 2.39+",
  "card.7": "Download TAR.GZ",
  "card.8":
    "Some features have been verified on CachyOS / niri. Extract and run as a regular user; configure the proxy manually, and install the optional service for TUN.",
  "card.9": "In-app updates on macOS / Windows; manual downloads for the Linux preview",
  "card.15": "Recommended for your system",
  "card.16": "Release notes ↗",
  "card.experimentalHeading": "Experimental platforms",
  "card.experimentalLead":
    "Intended for testers willing to share feedback. Review known limitations and system requirements before installing.",
  "card.knownLimits": "Known limitations ↗",
  "card.linuxGuide": "Linux setup guide →",
  "tier.stable": "Stable",
  "tier.experimental": "Experimental",
  "tier.inDev": "In development",

  "home2.ctaDownloadMac": "Download for macOS",
  "home2.ctaDownloadWin": "Download for Windows",
  "home2.ctaDownloadLinux": "Download Linux preview",
  "home2.ctaDownloadDefault": "Download Crossbow",
  "home2.ctaQuickStart": "Quick start →",
  "home2.stageCapOverview":
    "Trace the path from this device through routing rules to your exit node, alongside live traffic and independent system proxy / TUN controls.",
  "home2.stageCapDiagnostics":
    "Checks core, controller, config, listening port, system proxy, connectivity, and DNS in dependency order — surfacing the first blocker with a direct fix.",
  "home2.stageCapNodes":
    "Unified cross-protocol latency tests and direct reachability probes for YouTube, X, Google, and GitHub.",
  "home2.stageCapOverrides":
    "Transform subscriptions with pure function main(config) scripts in an isolated sandbox — dry-run on save with line-level error attribution.",
  "home2.stageAltDiagnostics":
    "Crossbow network diagnostics showing dependency-ordered checks with a mixed port blocker and Restart core action.",
  "home2.stageAltNodes":
    "Crossbow Nodes page showing multi-protocol node delays and site reachability probe results.",
  "home2.stageAltOverrides":
    "Crossbow Overrides panel showing the JavaScript main(config) editor bound to a subscription.",
  "home2.diagLink": "Read diagnostics & recovery details →",
  "home2.simLabel": "Simulate a real failure to inspect Crossbow's attribution:",
  "home2.simCaseOk": "Healthy path",
  "home2.simCasePort": "Port 7897 conflict",
  "home2.simCaseProxy": "Proxy cleared externally",
  "home2.simCaseOverride": "Override script error",
  "home2.simOkResult": "All 7 checks passed · mihomo listening on 127.0.0.1:7897, outbound 64 ms.",
  "home2.simPortResult":
    "Blocked at step 4 (Mixed port listening); remaining 3 steps skipped → reports conflict with one-click Restart core.",
  "home2.simProxyResult":
    "Blocked at step 5 (System proxy target) → detects external change and offers guided re-enable without silent overwrites.",
  "home2.simOverrideResult":
    "Blocked at step 3 (Config renders) → pinpoints the script line and enters safe mode with overrides temporarily disabled.",
  "home2.darkLink": "Inspect platform capability matrix →",
  "home2.craftLink": "Explore all 16 feature sections →",
  "home2.startTitle": "From installer to verified traffic in three minutes",
  "home2.startStep1": "Install for your OS",
  "home2.startStep2": "Import subscription or .yaml",
  "home2.startStep3": "Pick a node & enable takeover",
  "home2.dlPrimaryBadgeMac": "Recommended for your OS",
  "home2.dlPrimaryBadgeWin": "Recommended for your OS",
  "home2.dlPrimaryBadgeLinux": "Recommended for your OS",
  "home2.dlOtherHeading": "Other platforms",
  "home2.dlMetaNote":
    "In-app confirmed updates on macOS / Windows · Manual archive for Linux preview",
  "home2.dlLinuxThanks": "Community preview built with ",
  "home2.dlLinuxThanksEnd": " on CachyOS / niri.",
  "home2.dlLinuxGuide": "Linux support scope →",
  "home2.dlKnownLimits": "Known limitations ↗",
  "home2.dlCanonicalMatrix": "Full matrix doc ↗",
  "home2.dlIosNote": "iOS is in physical-device testing and not publicly distributed yet.",
  "home2.dlAllReleases": "All platforms & checksums →",
  "home2.faqLead":
    "Common questions on macOS notarization, protocols, TUN recovery, and telemetry boundaries.",

  "home4.heroTitle": "See every connection clearly.",
  "home4.heroLead":
    "An open-source proxy client for macOS and Windows — trace every hop and pinpoint the first blocker when traffic stops.",
  "home4.tabOverview": "Overview",
  "home4.tabDiagnostics": "Diagnostics",
  "home4.tabNodes": "Nodes",
  "home4.tabOverrides": "Overrides",
  "home4.pathHeading": "Every hop in plain sight",
  "home4.pathLead":
    "From local apps to your exit node, Crossbow surfaces real dependency state instead of hiding behind a toggle.",
  "home4.hop1Title": "Local takeover",
  "home4.hop1Sub": "System proxy · TUN independently",
  "home4.hop2Title": "Dual cores",
  "home4.hop2Sub": "mihomo ↔ sing-box hot switch",
  "home4.hop3Title": "Rules & overrides",
  "home4.hop3Sub": "Sandboxed JS · Dry-run on save",
  "home4.hop4Title": "Exit node",
  "home4.hop4Sub": "Unified delay · Site probes",
  "home4.diagTitle": "7-step diagnostics. Surface the first blocker.",
  "home4.diagLead":
    "Checks core, API, config, mixed port, system proxy, connectivity, and DNS in dependency order — skipping cascading noise and offering a direct fix.",
  "home4.bentoNodesTitle": "Dual cores & node probes",
  "home4.bentoNodesLead":
    "Hot-switch between mihomo and sing-box; run unified cross-protocol delay tests and direct site reachability probes.",
  "home4.bentoOverrideTitle": "Override chain & snapshots",
  "home4.bentoOverrideLead":
    "Filter nodes and rewrite rules with scripts or Merge patches — sandboxed dry-run on save, safe-mode fallback on error, plus 5 auto snapshots.",
  "home4.overrideGuideLink": "Override guide →",
  "home4.detail1Title": "System proxy journal & recovery",
  "home4.detail1Desc":
    "Snapshots original network settings before takeover and restores them on exit, crash, or force-quit so you are never left offline.",
  "home4.detail2Title": "Fixed-width macOS menu bar rates",
  "home4.detail2Desc":
    "Two-line upload and download speeds stay jitter-free in the menu bar; switch nodes and inspect latency straight from the tray.",
  "home4.detail3Title": "Lightweight mode releases memory",
  "home4.detail3Desc":
    "Close the window while the core and tray keep routing traffic; WebView memory is freed and state restores seamlessly on reopen.",
  "docs.overview.startTitle": "Connect first. Configure as you go.",
  "docs.overview.startDesc": "New to Crossbow? Follow five steps to install, import and verify.",
  "docs.overview.startCta": "Get started →",
  "docs.overview.findTitle": "Find the task at hand",
  "docs.overview.findDesc":
    "Each feature has its own page. Filter the directory by name; steps, support and limits follow the current desktop implementation.",
  "docs.overview.group.start": "Import a profile and verify the first connection.",
  "docs.overview.group.routing": "Set policies for applications, websites and nodes.",
  "docs.overview.group.network": "Choose takeover, DNS and network behavior.",
  "docs.overview.group.observe": "Investigate using connections, statistics and tests.",
  "docs.overview.group.maintenance": "Migrate, recover and update your local setup.",
  "docs.overview.coreTitle": "Core capabilities",
  "docs.overview.coreDesc":
    "Beyond interface changes, this series adds routing, diagnosis and local management tools. Continue along one of these paths:",
  "docs.overview.path.localImport": "Local share-link import",
  "docs.overview.path.customGroups": "Custom groups",
  "docs.overview.path.userRules": "Domain and IP routing",
  "docs.overview.path.dns": "DNS settings",
  "docs.overview.path.dnsDiagnostics": "DNS path diagnosis",
  "docs.overview.path.statistics": "Local statistics",
  "docs.overview.path.migration": "Portable configuration",
  "docs.overview.legacyHint": "Legacy section links: choose the corresponding document.",
  "docs.layout.featuresMenu": "Feature menu",
  "docs.layout.featuresHome": "Features",
  "docs.layout.featuresAria": "Feature topics",
  "docs.layout.guideMenu": "Documentation menu",
  "docs.layout.guideHome": "Documentation overview",
  "docs.layout.guideAria": "Documentation topics",
  "docs.layout.filterPlaceholder": "Filter topics…",
  "docs.layout.filterEmpty": "No matching topics.",
  "docs.layout.download": "Download Crossbow",
  "docs.layout.metaClient": "Desktop client",
  "docs.layout.metaLicense": "Open source · Local first",
  "docs.layout.paginationAria": "Adjacent documentation",
  "docs.layout.previous": "Previous",
  "docs.layout.next": "Next",
  "docs.layout.onPageAria": "On this page",
  "docs.layout.onPageTitle": "On this page",
  "docs.layout.feedback": "Report a docs issue ↗",
  "guide.override.note1":
    "This example filters inline nodes, preserves rules and removes references to deleted nodes.",
  "guide.override.note2":
    "Check that groups retain valid members; correct empty groups or unsupported configuration reported by validation.",
  "card.headlineWithDate": "{version} ({date}) · {note}",
  "card.headlineVersionOnly": "{version} · {note}",
  "features.overview.start": "Start with the capability boundary, then read the section you need.",
  "features.overview.startLink": "Platform support matrix →",
  "features.overview.find": "Find a topic",
  "features.overview.findHint":
    "Each feature has its own page. Filter the directory by name; each page follows the current desktop implementation.",
  "features.overview.group.overview": "Check system, TUN, dual engine and update boundaries first.",
  "features.overview.group.manage": "Subscriptions, nodes and personal preferences.",
  "features.overview.group.connection": "Takeover, engines and overrides.",
  "features.overview.group.observe": "Diagnostics, statistics and notifications.",
  "features.overview.group.maintenance": "Lightweight mode, snapshots, migration and updates.",
  "home4.stageStatusOverview": "This computer → Rule → Demo · Tokyo 01 · 84 ms",
  "home4.stageStatusNodes": "Unified delay · Direct site reachability",
  "home4.stageStatusDiagnostics": "Dependency order · Surfaces first blocker",
  "home4.stageStatusOverrides": "Sandboxed JS overrides · Dry-run on save",
  "home4.diagStep1": "Core",
  "home4.diagStep2": "API",
  "home4.diagStep3": "Config",
  "home4.diagStep4": "Port",
  "home4.diagStep5": "Proxy",
  "home4.diagStep6": "Traffic",
  "home4.diagStep7": "DNS",
  "home4.engineMihomoMeta": "Full Clash ecosystem · Default",
  "home4.engineSingboxMeta": "Modern protocols · Hot-restart",
  "home4.engineBadgeActive": "Active",
  "home4.engineBadgeIdle": "Preview",
  "home4.probeNodeTokyo": "Demo · Tokyo 01",
  "home4.probeNodeHk": "Demo · Hong Kong 01",
  "home4.probeNodeSg": "Demo · Singapore 01",
  "home4.probeNodeTw": "Demo · Taipei 01",
  "home4.guardPillar1Title": "Dry-run on save",
  "home4.guardPillar1Meta": "Sandboxed · No side effects",
  "home4.guardPillar2Title": "Safe-mode fallback",
  "home4.guardPillar2Meta": "Auto-recovers · Stays online",
  "home4.guardRow1Title": "Low-latency region filter",
  "home4.guardRow1Meta": "JS override",
  "home4.guardRow2Title": "DNS Fake-IP patch",
  "home4.guardRow2Meta": "Merge patch",
  "home4.guardRow3Title": "Auto snapshot #5",
  "home4.guardRow3Meta": "Before subscription update",
  "home4.guardRow4Title": "Auto snapshot #4",
  "home4.guardRow4Meta": "Keeps last 5 snapshots",
  "home4.guardStatusEnabled": "Enabled",
  "home4.guardStatusCurrent": "Current",
  "home4.guardStatusRollback": "Rollback",
  "home4.stageTabsAria": "Interface views",
  "home4.engineTabsAria": "Dual-engine preview",
  "home4.probeListAria": "Real-site probe sample",
  "home4.guardListAria": "Override chain and snapshots sample",
} as const;
