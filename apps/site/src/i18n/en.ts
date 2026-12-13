// English copy（key 与组件调用一一对应；新增文案时两个语言文件同步添加）
export default {
  "home.1": "Subscriptions",
  "home.2":
    "Import subscriptions in several ways, track usage, expiry, and update status. See node change counts after updates; failed updates keep the previous configuration.",
  "home.3": "System proxy & TUN",
  "home.4":
    "Use the system proxy for everyday browsing, or TUN to capture more apps. Control both independently on macOS / Windows. The Linux preview uses manual proxies or an optional TUN service.",
  "home.5": "Network diagnostics",
  "home.6":
    "Check the core, controller, configuration, port, system proxy, proxy connectivity, and DNS in dependency order. Find the first blocker before proceeding.",
  "home.7": "JS overrides",
  "home.8":
    "Transform subscriptions with function main(config): filter nodes and rewrite rules. Validate on save, locate errors, and run in a sandbox without side effects.",
  "home.9": "Lightweight mode",
  "home.10":
    "Close the window while the core and proxy keep running. Release interface memory and restore the current state when you reopen, with tray controls always available.",
  "home.11": "Live monitoring",
  "home.12":
    "Traffic charts, per-process usage, individual connection controls, and filtered logs keep the current state in view.",
  "home.13": "Seeing a macOS security warning?",
  "home.14": "Make sure the package comes from ",
  "home.15":
    ". Download it again and follow the system prompts to open it. Avoid packages from unknown sources.",
  "home.16": "Which protocols are supported?",
  "home.17":
    "Choose mihomo or sing-box; protocol support depends on the selected core. mihomo supports Shadowsocks, VMess, VLESS, Trojan, Hysteria2, TUIC, WireGuard, and its other supported protocols, with Clash subscription and configuration compatibility.",
  "home.18": "Is TUN mode supported?",
  "home.19":
    "Enable TUN in Settings on macOS or Windows after administrator authorization or service installation. It can run alongside Crossbow’s system proxy, with independent controls. Disable TUN in other VPNs or proxy apps first to avoid routing conflicts. Before testing, read the ",
  "home.20": "Offline recovery guide",
  "home.21": ".",
  "home.22": "What about Linux and iOS?",
  "home.23":
    "A community Linux x86_64 preview archive is available, mainly tested on CachyOS + niri / Wayland. App proxies need manual setup, and TUN requires systemd / polkit. AppImage, DEB, and in-app updates are not available yet. ",
  "home.24": "See the platform support matrix",
  "home.25": ". iOS is being tested on physical devices and is not publicly distributed yet.",
  "home.usageStatsQuestion": "What does anonymous usage reporting collect?",
  "home.usageStatsAnswer":
    "On desktop versions that support usage statistics, reporting is on by default. It sends only the date, platform, app version, and a random ID that changes daily to prevent double counting. Reports contain no subscription URLs, proxy nodes, browsing history, account details, or hardware identifiers. The metrics database does not store IP addresses. Turn reporting off at any time in Settings → Application & updates → Anonymous usage statistics.",
  "home.ctaDownload": "Download Crossbow",
  "home.ctaDownloadMac": "Download for macOS",
  "home.ctaDownloadWin": "Download for Windows",
  "home.ctaQuickStart": "Quick Start",
  "home.ctaNote": "Open source (MIT) · macOS / Windows / Linux",
  "home.faqMore": "More installation and troubleshooting help in the ",
  "home.faqMoreLink": "troubleshooting docs →",
  "home.41": "See every connection clearly.",
  "home.42":
    "An open-source proxy client for macOS and Windows, with a community-built Linux preview. ",
  "home.43": "Manage subscriptions and nodes. Understand every step of your connection.",
  "home.44": "A screenshot of the Crossbow desktop overview.",
  "home.54": "A capable core. A simpler experience.",
  "home.51": "Download Crossbow",
  "home.52": "Open source. Bring your own nodes or configuration.",
  "home.55": "Built around feedback from everyday use",
  "home.56": "Two cores. Live menu bar traffic.",
  "home.57":
    "Switch between mihomo and sing-box with automatic configuration conversion and rule-set updates. On macOS, two-line menu bar rates stay a consistent width.",
  "home.58": "Explore the features →",
  "home.59": "The Linux preview is a community effort. Thanks to ",
  "home.60": " for the adaptation and validation. ",
  "home.61": "See the current support scope →",
  "home.62": "Get started in three steps",
  "home.63": "Download & install",
  "home.64":
    "On macOS, open the DMG and drag into Applications. On Windows, use the x64 installer. For the Linux preview, extract the archive and run. All packages come from GitHub Releases.",
  "home.65": "Import a subscription",
  "home.66":
    "Paste a subscription URL or drag a .yaml configuration into the window. Set an update interval and check your traffic allowance and expiry.",
  "home.67": "Connect",
  "home.68":
    "Choose a node. On macOS / Windows, enable the system proxy in Overview. On Linux, set the app proxy manually. Enable TUN after completing the platform-specific authorization or service setup.",
  "home.69": "Follow the quick start →",
  "home.70": "Frequently asked questions",
  "guide.1": "Get started",
  "guide.2": "Quick start",
  "guide.3": "Deep-link import",
  "guide.4": "Choosing between the system proxy and TUN",
  "guide.5": "Advanced configuration",
  "guide.6": "Two proxy cores",
  "guide.7": "JS overrides",
  "guide.8": "Mixed port & bypass rules",
  "guide.9": "Lightweight mode & tray",
  "guide.10": "Subscription updates: see what changed",
  "guide.11": "Restore a configuration snapshot",
  "guide.12": "Where configuration & data live",
  "guide.13": "Observability & troubleshooting",
  "guide.14": "Live menu bar traffic",
  "guide.15": "Notification center",
  "guide.16": "Linux experiment support scope",
  "guide.17": "Windows installation and the TUN service",
  "guide.18": "Troubleshoot using connection evidence",
  "guide.19": "In-app updates: check, download, install",
  "guide.20": "Guide",
  "guide.21": "From switching cores to writing overrides, find the next step for your setup.",
  "guide.22": "Guide contents",
  "guide.23": "Quick start: install → import → pick a node → take over → verify",
  "guide.24": "Copy section link",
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
  "guide.39": "Two cores: mihomo ↔ sing-box",
  "guide.40":
    "Crossbow supports mihomo and sing-box. Before switching, check that the target core supports your subscription’s protocols and rules. Configuration formats are converted automatically, followed by a core restart.",
  "guide.41": "Download a core",
  "guide.42":
    "Settings → Core engine → sing-box → Download core (about 20 MB, with mirror support). Already installed cores are not downloaded again.",
  "guide.43": "Switch cores",
  "guide.44":
    "Choose the target engine in Settings → Network & core and download it if missing. After installation, apply the engine. A running core reloads or restarts, with configuration converted for that engine.",
  "guide.45": "Before switching",
  "guide.46":
    "Check that the target core supports your node types. Both cover most common protocols; for less common ones, consider staying on mihomo. sing-box rule sets (geoip/geosite) are downloaded and updated daily.",
  "guide.47": "JS overrides: make the configuration yours",
  "guide.48": "Configuration → Overrides → New override → JS script. Write ",
  "guide.49":
    " and return the transformed configuration. Scripts run in a sandbox without network or file access and are tested on save.",
  "guide.50":
    "Prerequisite: your subscription contains nodes whose names include 香港 (HK) or JP — otherwise the filtered list is empty.",
  "guide.51":
    "The sample rules reference an AUTO group that must exist in your subscription; if the name differs, adjust the rules or remove the reference — the dry run on save exposes dangling references.",
  "guide.52": "Copy code",
  "guide.53": "Copy",
  "guide.54": "Write & bind",
  "guide.55":
    "Create a script → paste the code → Save (syntax and runtime checks run automatically) → bind it to the current subscription and enable it.",
  "guide.56": "Apply overrides in order",
  "guide.57":
    "Enable multiple overrides and Merge patches together. They are applied to the subscription in list order.",
  "guide.58": "Recover from an error",
  "guide.59":
    "If an override prevents startup, safe mode temporarily disables all overrides and restarts the core. Fix and save the script to return to normal.",
  "guide.60": "Deep-link import from any page",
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
  "guide.67": "Linux preview: check the support scope first",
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
  "guide.81":
    "Release and development status differ. Linux background work after closing the window, cold-start deep links, and native notification improvements are on main. Check whether your downloaded version includes them in the ",
  "guide.82": "release notes",
  "guide.83": ". Detailed validation records are in the ",
  "guide.84": "Linux testing document",
  "guide.85":
    "On macOS / Windows, start with the system proxy in Overview for everyday browsing. Enable TUN in Settings for apps that ignore system proxy settings. Both can run together with independent controls. After disabling TUN, check the system proxy state and connectivity.",
  "guide.86": "Before enabling",
  "guide.87":
    "Disable TUN in Clash Verge or any other VPN first, and check that your configuration and node work. Before testing recovery, prepare a backup proxy using the offline recovery guide.",
  "guide.88": "Enable & verify",
  "guide.89":
    "Settings → TUN mode → On. macOS requires administrator authorization on first use; Windows needs the background service installed. Open a website and inspect logs and menu bar rates to verify that traffic passes through the core.",
  "guide.90": "Disable or recover",
  "guide.91":
    "After disabling TUN, check that the original system proxy settings and connection are restored. If connectivity is lost during testing, run the repository’s ",
  "guide.92": "offline recovery commands",
  "guide.93": ". These commands depend on a backup proxy that is still running.",
  "guide.94":
    "Enable Lightweight mode in Settings. Closing the window keeps the proxy and tray running while releasing interface memory. Click the tray icon to reopen. Use Quit in the tray menu to exit completely. A running core is handed off and adopted again on the next launch.",
  "guide.95": "Track actionable problems in the notification center",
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
    "The five most recent snapshots are kept before saving. Open Configuration → Profiles → Backup & migration → Restore snapshot and choose a point by time and contents.",
  "guide.104": "Confirm the scope",
  "guide.105":
    "Recovery replaces profiles, overrides, active selection, process rules and independent rule sets from the snapshot; appearance, ports, engine and takeover settings remain local. Snapshot recovery and portable packages have different scopes: inspect the preview first.",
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
    "On macOS and Windows, check the version in Settings → App & updates. The Linux preview requires a new archive downloaded manually.",
  "guide.116": "Confirm a download after a manual check",
  "guide.117":
    "Check for updates only checks the version. Choose Download when a new version is found, then follow the restart prompt to install. Manual checks wait for confirmation even when automatic downloads are enabled.",
  "guide.118": "Set background update preferences",
  "guide.119":
    "Configure automatic checks and downloads separately. Scheduled checks run about 30 seconds after startup and every 6 hours afterward. Automatic downloads apply only to these scheduled checks.",
  "guide.120":
    "The Windows x64 installer includes CrossbowService, which is required for TUN. If installation or an update reports locked files, close other Crossbow instances and retry as instructed. Use the full installer to repair a missing service. Check the release notes for signing and support details.",
  "guide.121": "Windows installation, service, and upgrade guide ↗",
  "guide.122": "On macOS, data is stored in ",
  "guide.123":
    ": store.json (subscriptions, settings, and overrides, with five snapshots kept before saving), runtime/ (runtime state and logs), and binaries/ (core binaries). Data from",
  "guide.124":
    " data migrates automatically; backing up the new directory before an upgrade is a good idea.",
  "guide.125": "Not installed yet?",
  "guide.126":
    "Free and open source, with macOS Apple Silicon, Windows x64, and experimental Linux x86_64 packages.",
  "guide.127": "Download Crossbow",
  "guide.128": "Design documents (DESIGN / MVP)",
  "features.1": "Support matrix",
  "features.2": "Platform support matrix",
  "features.3":
    "Each device maps to its own capability set: OS, CPU, TUN, dual cores and auto update. Check the matrix before picking the machine.",
  "features.4":
    "macOS and Windows are fully supported; Linux x86_64 is a community experiment; iOS is still in development.",
  "features.5": "Nodes",
  "features.6": "Node selection & latency tests",
  "features.7":
    "Find a suitable node by region, name, or latency. Keep automatic selection or pick a node manually.",
  "features.8":
    "Group nodes by region, then narrow the list with name search, available-only filtering, and latency sorting.",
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
  "features.21": "Recovery",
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
    "macOS needs administrator authorization on first use. Windows needs the background service. After setup, control TUN from the interface.",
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
    "Open a connection row for its full target, matched rule, routing chain, and process path. Copy fields or all details, sort by traffic, search, and pause refresh.",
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
    "sing-box rule sets (geoip/geosite) are downloaded automatically, cached locally, and updated daily.",
  "features.69": "Tray rates and connection monitoring continue after a core switch.",
  "features.70": "Notifications",
  "features.71": "Important results. Less noise.",
  "features.72":
    "Keep errors, actionable problems, and background progress together. Visible changes such as theme or language switches stay quiet.",
  "features.73":
    "The bell indicates unread items. The notification center organizes open issues and recent events, merges repeated failures, and keeps recovery in the same record.",
  "features.74":
    "Updates, core downloads, and latency tests share progress feedback. Dismissing a notification does not cancel the task; failures remain available for review.",
  "features.75":
    "Technical details are redacted and can be copied, with shortcuts to Settings, Logs, or Diagnostics. History is limited to recent records in the current session, not a permanent log.",
  "features.76":
    "Linux native background notification improvements are on main. They use desktop notifications rather than focus-stealing overlays. Check the release notes for availability in your installed version.",
  "features.77": "Recovery",
  "features.78": "Configuration snapshots and recovery",
  "features.79":
    "Keep the five most recent configuration snapshots before saving. Review their time and profile and override counts, then choose a version to restore.",
  "features.80":
    "Open Configuration → Configuration recovery to review snapshots and confirm the impact before restoring.",
  "features.81":
    "Restore subscriptions, local profiles, overrides, and the active profile while preserving appearance, ports, engine, and takeover settings.",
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
  "features.136":
    "Bundle subscriptions, override chains and the active profile into a versioned JSON file; import it on another device to restore the whole setup.",
  "features.137":
    "Export clearly warns that the package contains subscription and node credentials; import previews additions and replacements, merging conflicts while keeping local appearance, ports, engine and takeover settings.",
  "features.100": "Manage configs",
  "features.101": "Connection takeover",
  "features.102": "Observability & troubleshooting",
  "features.103": "Maintenance & recovery",
  "features.140": "Features",
  "features.141":
    "From subscriptions and nodes to routing and monitoring. Understand what makes up each connection.",
  "features.142": "Feature sections",
  "features.capabilities": "Capabilities and limits",
  "features.matrixHeading": "Platform capability matrix",
  "features.107": "Copy section link",
  "features.108": "Capability",
  "features.109": "Community experiment",
  "features.110": "In development",
  "features.111": "Installer",
  "features.112": "signed & notarized",
  "features.113": "unsigned",
  "features.114": "community archive",
  "features.115": "not publicly distributed yet",
  "features.116": "System proxy",
  "features.117": "automatic snapshot & restore",
  "features.118": "manual setup",
  "features.119": "admin authorization",
  "features.120": "system-service backed",
  "features.121": "experimental systemd / polkit service",
  "features.122": "Dual cores",
  "features.123": "In-app auto update",
  "features.124": "manual download",
  "features.125": "Current status",
  "features.126": "Fully supported",
  "features.127":
    "Update contents follow each platform's release notes. For Linux acceptance boundaries and setup steps see",
  "features.128": "Linux support scope",
  "features.129": ".",
  "features.130": "Take your setup further",
  "features.131": "Explore JS overrides, core switching, and deep-link imports.",
  "features.132": "Read the guide →",
  "features.133": "Suggest a feature on GitHub ↗",
  "features.134": "Download & try it ↗",
  "download.1": "Download Crossbow",
  "download.2": "Past releases ↗",
  "download.3": "Platform support matrix ↗",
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
  "layout.15": "Documentation",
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
  "card.1": "Apple Silicon (M-series chips)",
  "card.2": "Download DMG",
  "card.3": "Signed with Developer ID and notarized. Drag into Applications to launch.",
  "card.4": "Download EXE",
  "card.5":
    "No Windows code signing yet. Verify the official source and SHA256SUMS on the release page.",
  "card.6": "x86_64 (community preview)",
  "card.7": "Download TAR.GZ",
  "card.8":
    "Some features have been verified on CachyOS / niri. Extract and run as a regular user; configure the proxy manually, and install the optional service for TUN.",
  "card.9": "In-app updates on macOS / Windows; manual downloads for the Linux preview",
  "card.11": "Couldn't fetch release info",
  "card.15": "Recommended for your system",
  "card.16": "Release notes ↗",

  "home2.heroTitle": "See every connection, clearly.",
  "home2.heroLead":
    "An open-source proxy client for macOS and Windows — showing every hop, dual-core status, and the first blocker when connections drop, with a community Linux preview.",
  "home2.ctaDownloadMac": "Download for macOS",
  "home2.ctaDownloadWin": "Download for Windows",
  "home2.ctaDownloadLinux": "Download Linux preview",
  "home2.ctaDownloadDefault": "Download Crossbow",
  "home2.ctaQuickStart": "Quick start →",
  "home2.stageTabOverview": "Overview",
  "home2.stageTabDiagnostics": "7-step diagnostics",
  "home2.stageTabNodes": "Nodes & probes",
  "home2.stageTabOverrides": "JS overrides",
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
  "home2.manifesto1": "A proxy should never be a black box.",
  "home2.manifesto2":
    "When traffic stops, you should see whether it failed at the core, port, system proxy, or DNS",
  "home2.manifesto3": "— instead of restarting blindly.",
  "home2.diagTitle": "Diagnose by dependency. Surface the first blocker.",
  "home2.diagBody":
    "Most clients only tell you something failed. Crossbow checks every layer in true dependency order, skips cascading noise, and highlights the first broken step with an actionable repair.",
  "home2.diagPoint1Title": "Automatic fault evidence & recovery probes",
  "home2.diagPoint1Desc":
    "Captures layered proxy and direct baselines during faults, records recovery samples, and copies redacted summaries with zero credentials.",
  "home2.diagPoint2Title": "System proxy journal & crash recovery",
  "home2.diagPoint2Desc":
    "Snapshots original network service settings before takeover and restores them on exit, crash, or force-quit — never leaving you offline.",
  "home2.diagPoint3Title": "Pre-flight port & override protection",
  "home2.diagPoint3Desc":
    "Flags occupied mixed ports before startup and drops broken overrides into safe mode so the core stays reachable.",
  "home2.diagLink": "Read diagnostics & recovery details →",
  "home2.simLabel": "Simulate a real failure to inspect Crossbow's attribution:",
  "home2.simCaseOk": "Healthy path",
  "home2.simCasePort": "Port 7897 conflict",
  "home2.simCaseProxy": "Proxy cleared externally",
  "home2.simCaseOverride": "Override script error",
  "home2.simOkResult":
    "All 7 checks passed · mihomo v1.19.32 listening on 127.0.0.1:7897, outbound 64 ms.",
  "home2.simPortResult":
    "Blocked at step 4 (Mixed port listening); remaining 3 steps skipped → reports conflict with one-click Restart core.",
  "home2.simProxyResult":
    "Blocked at step 5 (System proxy target) → detects external change and offers guided re-enable without silent overwrites.",
  "home2.simOverrideResult":
    "Blocked at step 3 (Config renders) → pinpoints the script line and enters safe mode with overrides temporarily disabled.",
  "home2.darkTitle": "Switch between two cores. Control takeover cleanly.",
  "home2.darkLead":
    "Use mihomo for broad Clash compatibility or sing-box for modern protocols. Download inside the app, hot-restart on switch, and keep rule sets updated automatically.",
  "home2.darkRow1Name": "Dual cores",
  "home2.darkRow1Spec": "mihomo ↔ sing-box",
  "home2.darkRow1Desc":
    "In-app download (~20 MB with mirrors), automatic config format conversion, daily sing-box rule-set sync, and uninterrupted tray stats.",
  "home2.darkRow2Name": "System proxy + TUN",
  "home2.darkRow2Spec": "Independent · Run together",
  "home2.darkRow2Desc":
    "Toggle both independently on macOS and Windows. System proxy switches without admin prompts; TUN activates after one-time platform setup.",
  "home2.darkRow3Name": "Live observability",
  "home2.darkRow3Spec": "Per-process · Site probes",
  "home2.darkRow3Desc":
    "Per-process traffic rankings, single-connection kill switch, redacted log exports, and direct site reachability probes.",
  "home2.darkLink": "Inspect platform capability matrix →",
  "home2.craftTitle": "Shape your config. Keep daily use quiet.",
  "home2.craftLead":
    "When you need control, write pure JS override chains tested in a sandbox. When you just want to work, close the window and let Crossbow run silently in the background.",
  "home2.codeCopy": "Copy script",
  "home2.codeCopied": "Copied",
  "home2.codeCaption": "Dry-run on save · Zero network/disk side effects · Safe-mode fallback",
  "home2.craft1Title": "Diff summaries on every subscription update",
  "home2.craft1Desc":
    "Import via URL, paste, file drop, or crossbow:// deep links. Updates count added, removed, and changed nodes while keeping 5 automatic pre-save snapshots.",
  "home2.craft2Title": "Fixed-width macOS menu bar rates",
  "home2.craft2Desc":
    "Two-line upload/download speeds stay jitter-free in the menu bar; switch nodes and check delays straight from the tray.",
  "home2.craft3Title": "Lightweight mode releases WebView memory",
  "home2.craft3Desc":
    "Close the window while the core and tray keep routing traffic; reopen anytime to seamlessly adopt the running core.",
  "home2.craftLink": "Explore all 16 feature sections →",
  "home2.startTitle": "From installer to verified traffic in three minutes",
  "home2.startStep1": "Install for your OS",
  "home2.startStep2": "Import subscription or .yaml",
  "home2.startStep3": "Pick a node & enable takeover",
  "home2.startGuideLink": "Follow the quick-start guide →",
  "home2.dlPrimaryBadgeMac": "Recommended for your OS",
  "home2.dlPrimaryBadgeWin": "Recommended for your OS",
  "home2.dlPrimaryBadgeLinux": "Recommended for your OS",
  "home2.dlOtherHeading": "Other platforms",
  "home2.dlMetaNote":
    "In-app confirmed updates on macOS / Windows · Manual archive for Linux preview",
  "home2.dlLinuxThanks": "Community preview built with ",
  "home2.dlLinuxThanksEnd": " on CachyOS / niri.",
  "home2.dlLinuxGuide": "Linux support scope →",
  "home2.dlIosNote": "iOS is in physical-device testing and not publicly distributed yet.",
  "home2.dlAllReleases": "All platforms & checksums →",
  "home2.faqLead":
    "Common questions on macOS notarization, protocols, TUN recovery, and telemetry boundaries.",
  "home2.closeTagline": "Transparent routing, built in the open.",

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
} as const;
