// 中文文案（source of truth）（key 与组件调用一一对应；新增文案时两个语言文件同步添加）
export default {
  "home.13": "安装或打开时遇到 macOS 安全提示？",
  "home.14": "请确认安装包来自",
  "home.15": "，重新下载后按系统提示打开；不要使用来源不明的安装包。",
  "home.16": "支持哪些协议？",
  "home.17":
    "可使用 mihomo 或 sing-box，协议支持以所选内核为准。mihomo 支持 Shadowsocks / VMess / VLESS / Trojan / Hysteria2 / TUIC / WireGuard 等全部 mihomo 所支持的协议，兼容 Clash 订阅与配置格式。",
  "home.18": "支持 TUN 模式吗？",
  "home.19":
    "macOS 与 Windows 可在设置中开启 TUN，首次需按平台完成管理员授权或服务安装。可与本应用的系统代理同时开启、独立控制；若其他 VPN 或代理已占用 TUN 路由，请先关闭其 TUN。测试前请阅读",
  "home.20": "离线恢复说明",
  "home.21": "。",
  "home.22": "支持 Linux 和 iOS 吗？",
  "home.23":
    "已提供 Linux x86_64 社区实验版归档，当前主要在 CachyOS + niri / Wayland 验证。需手动配置应用代理，TUN 需 systemd / polkit 服务；尚无 AppImage / DEB 或应用内自动更新。",
  "home.24": "查看平台支持矩阵",
  "home.25": "。iOS 正在真机开发验证中，尚未公开分发。",
  "home.usageStatsQuestion": "匿名使用统计会收集什么？",
  "home.usageStatsAnswer":
    "支持使用统计的桌面版本默认开启此功能，只上报日期、系统平台、应用版本和每天更换的随机标识。随机标识只用于当天去重。上报不包含订阅链接、代理节点、访问记录、账号信息或硬件标识，统计数据库不保存 IP 地址。你可以随时在「设置 → 常规 → 匿名使用统计」关闭。",
  "home.ctaNote": "开源（MIT）· macOS / Windows / Linux",
  "home.faqMoreLink": "排障文档 →",
  "home.44": "Crossbow 桌面端概览页界面截图。",
  "home.70": "常见问题",
  "guide.25": "第一次使用按这五步走；双内核、JS 覆写等进阶内容都在后面的章节，可以先跳过。",
  "guide.26": "安装",
  "guide.27":
    "macOS 下载 DMG 并拖入「应用程序」；Windows 运行安装程序；Linux 解压归档后运行 run.sh。安装包均来自 GitHub Releases。",
  "guide.28": "支持范围见",
  "guide.29": "平台支持矩阵",
  "guide.30": "。",
  "guide.31": "导入订阅",
  "guide.32":
    "「配置」页粘贴订阅 URL，或把 .yaml 配置文件拖进窗口；导入时自动校验，设置自动更新间隔后无需再管。",
  "guide.33": "选择节点",
  "guide.34": "在「节点」页按地区或延迟挑一个，或保留「自动选择」交给内核择优。",
  "guide.35": "开启接管",
  "guide.36":
    "概览页开启「系统代理」即可覆盖日常浏览；需要接管更多应用时再开 TUN（macOS 首次需管理员授权，Windows 需先装服务）。",
  "guide.37": "验证",
  "guide.38":
    "概览确认当前出口与速率，节点页跑一次延迟测试，再用浏览器实际访问目标网站。连接不通时打开「诊断」逐项排查。",
  "guide.40":
    "Crossbow 支持 mihomo 与 sing-box 两种内核。选择时请确认订阅中的节点协议与规则被目标内核支持。配置会按引擎自动转换格式，切换即热重启。",
  "guide.41": "下载内核",
  "guide.42":
    "设置 → 内核引擎 → 选择 sing-box → 点「下载内核」（约 20MB，内置镜像加速；已下载的内核不会重复下载）。",
  "guide.43": "一键切换",
  "guide.44":
    "在「设置 → 网络与内核」选择目标引擎，按提示下载缺失内核；安装完成后应用目标引擎。运行中的内核会重新加载或重启，配置按引擎转换格式。",
  "guide.45": "注意",
  "guide.46":
    "切换前确认当前订阅的节点类型被目标内核支持（绝大多数常见协议两者都支持；个别小众协议建议留在 mihomo）。规则集（geoip/geosite）在 sing-box 下会自动下载并每日自更新。",
  "guide.48": "配置 → 覆写链 → 新建覆写 → 选择「JS 脚本」，编写",
  "guide.49": "， 返回改造后的配置。沙箱执行、无网络无文件副作用，保存时自动试运行。",
  "guide.52": "复制代码",
  "guide.53": "复制",
  "guide.54": "编写并绑定",
  "guide.55":
    "新建脚本 → 粘贴代码 → 保存（自动校验，语法/运行时错误当场报）→ 勾选「绑定到当前订阅」并启用。",
  "guide.56": "多条覆写按序执行",
  "guide.57": "可同时启用多条覆写与 Merge 补丁，按列表顺序依次应用到订阅上。",
  "guide.58": "出错兜底",
  "guide.59":
    "覆写导致内核启动失败时会自动进入「安全模式」：全部覆写临时禁用并重启内核。修复脚本后保存即恢复正常。",
  "guide.61": "网页上放一个这样的链接，已安装 Crossbow 的用户点击即弹出导入确认：",
  "guide.62":
    "url 参数需要 URL 编码。未安装的用户可回落到官网下载页——适合机场/自建服务者在文档里引用。",
  "guide.63":
    "内核运行时，菜单栏图标旁实时显示 ↑ 上行 / ↓ 下行（每秒刷新，双行紧凑排版，宽度恒定不抖动）。 轻量模式下照常工作；内核停止自动消失。该功能目前仅 macOS 提供。",
  "guide.64":
    "混合监听端口供 HTTP 与 SOCKS5 共用，默认 7897。在「设置 → 网络与内核」点击端口旁的「修改」，编辑后点击「应用」或按 Enter；Escape 可取消，失去焦点不会保存。运行中的内核可能短暂重启，系统代理绕过本机与局域网地址。",
  "guide.65":
    "提示：若 7897 被其他代理工具占用（常见于 Clash Verge 等），开启时会明确报错——换一个端口即可。",
  "guide.66":
    "需要给同一网络的设备提供代理时，可开启「允许局域网连接」，使用本机局域网 IP 与混合端口。该选项会监听 0.0.0.0，请仅在可信网络开启，并确认系统防火墙规则。",
  "guide.68": "社区已提供 x86_64 归档，主要在 CachyOS + niri / Wayland 验证。感谢",
  "guide.69": " 的适配与实机反馈。其他发行版和桌面环境尚未全面验收。",
  "guide.70": "解压，以普通用户运行",
  "guide.71": "在",
  "guide.72": "下载页",
  "guide.73": "获取 TAR.GZ，核对 SHA256SUMS 后解压，运行",
  "guide.74": "。GUI 不需要以 root 身份启动；尚未提供 AppImage / DEB 或应用内自动更新。",
  "guide.75": "手动设置应用代理",
  "guide.76":
    "导入订阅并选择可用节点，在浏览器或终端设置 HTTP / SOCKS 代理，地址为 127.0.0.1，端口以 Crossbow 设置为准。Linux 实验版不会自动更改桌面的系统代理；先用站点连通性测试检查内核链路。",
  "guide.77": "需要 TUN，再安装服务",
  "guide.78": "需 systemd / polkit 与 mihomo，按仓库的",
  "guide.79": "Linux 网络说明",
  "guide.80":
    "安装可选服务。完整宿主机 TUN、休眠恢复和其他桌面场景仍在验证，请先准备恢复方案；不要同时开启其他 VPN 的 TUN。",
  "guide.81":
    "发布与开发进展分开看：Linux 关窗后的后台任务、冷启动深链接与原生系统通知改进已合入 main，是否包含在你下载的版本中请核对",
  "guide.82": "发布说明",
  "guide.83": "。详细验收记录见",
  "guide.84": "Linux 测试文档",
  "guide.85":
    "macOS / Windows 日常浏览可先使用首页的系统代理；需要代理不读取系统代理设置的应用时，在设置中开启 TUN。 本应用的两种方式可同时开启、独立控制。关闭 TUN 后请检查系统代理状态和网络连接。",
  "guide.86": "开启前",
  "guide.87":
    "先关闭 Clash Verge 或其他 VPN 的 TUN 模式，确认当前配置与节点可用。若要测试断网恢复，先按离线恢复说明检查备用代理。",
  "guide.88": "开启和检查",
  "guide.89":
    "设置 → TUN 模式 → 开启；macOS 首次需要管理员授权，Windows 需先安装后台服务。访问网页并观察日志和菜单栏速率，确认流量经过内核。",
  "guide.90": "关闭或恢复",
  "guide.91": "关闭 TUN 后确认原系统代理状态与网络连接已恢复。若测试时断网，可在终端运行仓库中的",
  "guide.92": "离线恢复命令",
  "guide.93": "；该命令依赖仍在运行的备用代理。",
  "guide.94":
    "设置 → 轻量模式开启后：点关闭窗口 = 代理照常、界面内存释放、托盘常驻。再点托盘图标即恢复窗口。 彻底退出请走托盘菜单「退出」。内核运行时关闭窗口，内核会以交接模式保留，重新打开自动接管。",
  "guide.96":
    "点击顶部铃铛查看最近通知。未读与待处理是不同状态：全部已读不会解决故障；进入诊断或设置完成修复后，原记录会显示已恢复。",
  "guide.97":
    "主题、语言与普通设置成功时不再重复提醒。进度通知收起后任务继续，出错时可查看脱敏详情。记录仅在本次会话中保留，排查长期问题请同时查看日志。",
  "guide.98": "在「配置 → 配置来源」选择订阅，先看更新状态，再决定是否手动更新。",
  "guide.99": "查看更新时间",
  "guide.100":
    "详情显示上次成功、下次更新或失败后的重试时间。自动更新可关闭，也可选择 6、12 或 24 小时间隔。",
  "guide.101": "失败与节点变化",
  "guide.102":
    "更新失败时保留原配置，并展示最近失败原因；成功后可查看新增、移除和变化的节点数量，快速判断订阅内容是否改变。",
  "guide.103":
    "配置保存前自动保留最近五份快照。在「配置 → 配置来源 → 备份与迁移 → 恢复快照」按时间和内容选择恢复点。",
  "guide.104": "先确认范围",
  "guide.105":
    "恢复会替换配置来源、覆写链、当前配置选择及快照中的进程规则和独立规则集；外观、端口、内核和接管设置保留。恢复范围与跨设备配置包不同，请先核对预览。",
  "guide.106": "恢复后检查连接",
  "guide.107":
    "恢复前会保留当前版本，运行中的内核可能短暂重新加载或重启；完成后检查当前配置、节点与诊断结果。升级前仍建议自行备份数据目录。",
  "guide.108":
    "内核运行、接管配置与网络连通性是不同状态。首页显示运行中，不代表浏览器已经可以访问目标网站。",
  "guide.109": "先看诊断的第一个阻塞项",
  "guide.110":
    "打开「监测 → 诊断」或顶部「诊断」，逐项查看检查中、通过、失败与跳过。先处理优先展示的阻塞项，按可用修复操作或配置入口处理，再重新检查。",
  "guide.111": "用连接和日志定位规则",
  "guide.112":
    "在「监测 → 连接」搜索目标、规则、链路或进程，点击行查看并复制完整详情。在「日志」中多选级别、筛选关键词；暂停跟随阅读，复制单条或导出当前筛选的脱敏日志。",
  "guide.113": "站点测试要看测试上下文",
  "guide.114":
    "节点页的站点连通性测试保留时间与出口。切换链路后应重新测试；HTTP 限制响应表示目标作出响应但限制访问，不等于连接失败，也不代表浏览器一定走代理。",
  "guide.115": "macOS / Windows 在「设置 → 日志与更新」检查版本。Linux 实验版需手动下载新归档。",
  "guide.116": "手动检查后再确认下载",
  "guide.117":
    "「检查更新」只检查版本；发现新版后点击「下载」，完成后按提示重启安装。即使开启自动下载，手动检查仍会等待下载确认。",
  "guide.118": "按需设置后台更新",
  "guide.119":
    "自动检查与自动下载可以分别设置；自动检查在启动后约 30 秒和之后每 6 小时执行，自动下载仅作用于这类定时检查。",
  "guide.120":
    "Windows x64 安装包附带 CrossbowService，TUN 依赖该服务。安装或更新提示文件被占用时，先关闭其他 Crossbow 实例，按安装器提示重试；服务缺失时使用完整安装包修复。安装包签名与支持范围以发布说明为准。",
  "guide.121": "查看 Windows 安装、服务与升级说明 ↗",
  "guide.122": "macOS 数据在",
  "guide.123":
    "： store.json（订阅/设置/覆写，保存前自动快照保留 5 份）、runtime/（内核运行时与日志）、binaries/（内核本体）。 旧版",
  "guide.124": " 数据会自动迁移；升级前可备份新目录。",
  "features.1": "支持矩阵",
  "features.2": "平台支持矩阵",
  "features.3":
    "一台设备对应一套能力边界：系统、CPU、TUN、双内核与自动更新，先看矩阵再决定用在哪台机器。",
  "features.4": "macOS 与 Windows 为正式支持；Linux x86_64 为社区实验版，iOS 仍在开发验证中。",
  "features.5": "节点",
  "features.6": "节点选择与测速",
  "features.7": "按地区、名称与延迟找到合适的节点，保留自动选择，也支持手动指定。",
  "features.8": "按地区整理节点，结合名称搜索、可用过滤与延迟排序缩小范围。",
  "features.9": "支持单节点与整组延迟测试，区分测速中、成功和超时状态。",
  "features.10": "自动选择组可手动固定节点，并通过「恢复自动」重新交给内核择优。",
  "features.11": "macOS 托盘中可切换节点并查看延迟，不必反复打开主窗口。",
  "features.nodesBatchCancel":
    "测速批次支持中途取消（已完成的保留、未完成的标为已取消）；切换配置后旧结果自动丢弃，统一延迟扣除握手开销，不同协议节点数字可比。",
  "features.12": "订阅",
  "features.13": "订阅管理",
  "features.14":
    "URL / 粘贴 / 文件 / 拖拽 / 深链接五种方式导入；流量与到期自动追踪；自动更新失败保留旧配置并指数退避重试。",
  "features.15": "导入即校验：格式不合法当场报错，不会写坏现有配置。",
  "features.16": "订阅卡片直观展示剩余流量与到期时间，即将到期高亮提醒。",
  "features.17":
    "自动更新间隔可按订阅独立设置（默认 6 小时）；更新失败不会清空节点，旧配置继续可用。",
  "features.18": "支持 crossbow://import?url=… 深链接，从任意分享页一键导入。",
  "features.19": "顶部配置选择器可直接切换已导入的配置；切换后可在概览检查出口与接管状态。",
  "features.20":
    "配置来源详情展示上次成功、下次更新或重试时间，以及最近失败原因；更新后统计新增、移除和变化的节点数量。",
  "features.21": "守护",
  "features.22": "系统代理守护",
  "features.23":
    "macOS / Windows 开启前快照原设置，退出/崩溃还原；内核异常自动降级恢复——告别「退出后断网」。",
  "features.24": "开启代理前对每个网络服务的 HTTP/HTTPS/SOCKS 原设置拍照存档（journal）。",
  "features.25": "正常退出、崩溃、甚至进程被强杀，下次启动都会先执行一次全量还原，不留脏设置。",
  "features.26":
    "内核崩溃时立即还原系统代理并提示；覆写导致的配置错误自动进入安全模式（禁用覆写重启一次）。",
  "features.27": "混合端口被其他程序占用时，启动前即明确报错，不让你对着「启动中」干等。",
  "features.sysproxyReconnect":
    "Wi-Fi 与热点切换、睡眠唤醒、IPv6-only 网络下自动恢复接管；IPv6-only 也能正确识别主网络服务。",
  "features.sysproxyNoPrompt":
    "开启与关闭系统代理不再弹出管理员授权框；代理设置被外部清除时给出明确的重新开启引导，绝不擅自覆盖。",
  "features.28": "网络",
  "features.29": "TUN 模式",
  "features.30":
    "通过虚拟网卡接管更多应用流量；macOS / Windows 可与本应用的系统代理同时开启。Linux 实验版需单独安装服务。",
  "features.31":
    "macOS 首次开启需管理员授权，Windows 需安装并使用后台服务；完成设置后可在界面开关 TUN。",
  "features.32": "TUN 与本应用的系统代理可同时开启；其他代理或 VPN 的 TUN 应先关闭，避免路由冲突。",
  "features.33":
    "Linux 实验版通过 systemd / polkit 服务运行 mihomo TUN；尚未完成所有桌面与真实网络场景的验收。",
  "features.34":
    "若其他代理或 VPN 已占用隧道路由，先关闭对方的 TUN 模式；断网时可按仓库中的离线恢复说明操作。",
  "features.35": "诊断",
  "features.36": "网络诊断向导",
  "features.37":
    "按依赖顺序检查内核、控制器、配置、端口、系统代理、代理连通与 DNS；优先定位第一个阻塞项。",
  "features.38":
    "逐层排查：先内核是否起来，再控制器是否就绪，然后配置是否合法、端口是否监听、系统代理是否指向本应用、代理是否真的能出网、DNS 是否可用。",
  "features.39":
    "逐项显示检查中、通过、失败或跳过；结束后优先展示第一个阻塞项，提供可用的修复操作或配置入口。",
  "features.40": "诊断结果保留在当前应用会话中；修复后重新检查，确认后续依赖项是否恢复。",
  "features.104":
    "故障发生时自动取证：经代理与直连基准的双层探针记录失败类型，恢复后保留原始样本与恢复探针，供排查与分享。",
  "features.105":
    "诊断摘要可复制分享：白名单字段脱敏，只含版本、系统、内核与检查结果，不含订阅与节点信息。",
  "features.106": "故障卡区分「进行中」「已验证恢复」与历史记录，自愈或手动恢复均有据可查。",
  "features.41": "覆写",
  "features.42": "JS 覆写",
  "features.43":
    "用 function main(config) 改造订阅：过滤节点、改写规则、注入自定义配置。保存即校验，错误当场归因。",
  "features.44": "内嵌 JS 引擎沙箱执行，无网络无文件副作用，只对订阅配置做纯函数变换。",
  "features.45": "支持「脚本」与「Merge 补丁」两种覆写类型；可同时启用多条并绑定到指定订阅。",
  "features.46": "保存时自动试运行：语法错误、运行时异常当场报错并定位到行。",
  "features.47": "覆写出错不会拖垮内核：自动进入安全模式禁用全部覆写，修复后保存即恢复。",
  "features.48": "轻量",
  "features.49": "轻量模式",
  "features.50":
    "关闭窗口后保留内核与代理，释放界面内存。重新打开自动接管，状态无缝恢复；托盘一键切换。",
  "features.51": "轻量交接：GUI 进程只保留托盘与内核管理，webview 内存完全释放。",
  "features.52": "内核以 detach 模式留给系统收养；重新打开应用自动收养并恢复全部状态。",
  "features.53": "macOS 菜单栏实时速率在轻量模式下照常跳动。",
  "features.54": "观测",
  "features.55": "实时观测",
  "features.56":
    "菜单栏实时速率、速率曲线、按进程聚合的流量排行、单连接断开、分级日志——运行状态尽收眼底。",
  "features.57": "macOS 菜单栏双行实时速率（上行/下行），数字恒宽显示不抖动。",
  "features.58": "首页实时速率曲线 + 累计流量；当前出口节点与延迟一目了然。",
  "features.59": "连接页按进程聚合流量排行，可单独断开任意连接。",
  "features.60":
    "点击连接行查看完整目标、命中规则、策略链和进程路径；可逐项或整体复制，并按流量排序、搜索和暂停刷新。",
  "features.61":
    "日志支持级别多选、关键词筛选、暂停跟随、返回底部和复制单条；可将当前筛选结果导出为脱敏日志。",
  "features.62":
    "节点页可测试 YouTube、X、Google 与 GitHub，保留测试时间与出口；链路变化后提示重新测试，HTTP 限制响应与连接失败分别说明。",
  "features.63": "引擎",
  "features.64": "双内核引擎",
  "features.65": "mihomo 生态兼容性最佳，sing-box 新协议跟进快——应用内一键下载、切换即用。",
  "features.66": "设置页一键下载对应内核（约 20MB，支持镜像加速），切换需内核已安装。",
  "features.67":
    "切换即热重启：配置自动按引擎格式转换（sing-box 输出 JSON 并注入 Clash 兼容 API）。",
  "features.68": "sing-box 专属：规则集（geoip/geosite）自动下载、本地缓存并每日自更新。",
  "features.69": "切换后托盘速率、连接观测等全部功能无缝衔接。",
  "features.70": "通知",
  "features.71": "重要结果，不被琐事淹没",
  "features.72":
    "通知集中呈现错误、需要处理的问题与后台任务进度；主题、语言等可直接感知的成功操作保持安静。",
  "features.73":
    "顶部铃铛提示未读，通知中心按待处理问题与时间整理；重复故障合并，恢复状态保留在同一记录中。",
  "features.74": "更新、内核下载和测速共用进度反馈；收起通知不会取消任务，失败后仍能查看原因。",
  "features.75":
    "技术详情统一脱敏，可复制并前往设置、日志或诊断。历史仅保留本次会话的最近记录，不是永久日志。",
  "features.76":
    "Linux 后台系统通知改进已合入 main：使用桌面原生提醒，不创建抢焦点浮层；是否包含请以当前发布说明为准。",
  "features.77": "恢复",
  "features.78": "配置快照与恢复",
  "features.79":
    "保存前自动保留最近五份配置快照，可在界面查看时间、配置与覆写数量，选择需要恢复的版本。",
  "features.80": "在「配置 → 配置恢复」查看快照，确认恢复影响后再执行。",
  "features.81": "恢复订阅、本地配置、覆写链与当前配置选择，保留外观、端口、内核及接管设置。",
  "features.82":
    "恢复前保留当前版本；运行中的内核可能重新加载或短暂重启。自动快照不替代升级前的数据目录备份。",
  "features.83": "更新",
  "features.84": "由你确认的应用更新",
  "features.85": "macOS / Windows 可在应用内检查、下载并安装更新；检查版本与下载是两个独立动作。",
  "features.86":
    "手动点击「检查更新」只检查版本，发现新版后由你点击「下载」确认；不会因开启自动下载而立即下载。",
  "features.87": "自动检查与自动下载分别设置；自动下载仅作用于定时检查，下载完成后提示重启安装。",
  "features.88":
    "Linux 实验版暂不支持应用内更新，需从发布页下载新归档；Windows 安装与服务说明见进阶指南。",
  "features.89": "偏好",
  "features.90": "外观与连接设置",
  "features.91": "界面支持浅色、深色、跟随系统及中英文；按使用场景调整端口与局域网连接。",
  "features.92": "主题与语言在应用设置中切换；外观跟随系统时会响应系统明暗变化。",
  "features.93":
    "混合端口供 HTTP 与 SOCKS5 共用，修改时需点击「应用」或按 Enter，失去焦点不会保存。",
  "features.94":
    "开启「允许局域网连接」后，同一网络中的设备可使用本机局域网 IP 与混合端口；需要系统防火墙允许访问。",
  "features.95": "社区共建的 Linux 实验版",
  "features.96": "提供 x86_64 TAR.GZ；当前主要验证 CachyOS 与 niri / Wayland，逐步补齐桌面适配。",
  "features.97":
    "归档包含 GUI、mihomo 与可选服务安装脚本。解压后以普通用户运行，浏览器或终端需手动配置 HTTP / SOCKS 代理。",
  "features.98":
    "TUN 需安装 systemd / polkit 服务，当前使用 mihomo；Linux 尚无系统代理开关、AppImage / DEB 和应用内自动更新。",
  "features.99":
    "宿主机 niri 的完整 TUN、休眠恢复与其他桌面环境仍需验证，适合愿意反馈问题的测试者。",
  "features.103b": "导入失败自动回滚并保留写前快照，可在「恢复快照」中回退。",
  "features.135": "配置包与换机迁移",
  "features.136":
    "把订阅、覆写链与当前激活项打包成一个带版本号的 JSON 文件，导入到另一台设备即可恢复整套配置。",
  "features.137":
    "导出前明确提示包含订阅与节点凭据；导入前预览新增与替换数量，冲突项合并处理；外观、端口、内核与接管设置保留本机配置。",
  "features.100": "管理配置",
  "features.101": "连接接管",
  "features.102": "观测排障",
  "features.103": "维护恢复",
  "features.capabilities": "能力与边界",
  "features.matrixHeading": "各平台能力对照",
  "features.108": "能力",
  "features.109": "社区实验",
  "features.110": "开发验证中",
  "features.111": "安装包",
  "features.112": "签名与公证",
  "features.113": "未签名",
  "features.114": "社区归档",
  "features.115": "暂未公开分发",
  "features.116": "系统代理",
  "features.117": "自动快照与还原",
  "features.118": "手动配置",
  "features.119": "管理员授权",
  "features.120": "系统服务承载",
  "features.121": "实验性 systemd / polkit 服务",
  "features.122": "双内核切换",
  "features.123": "应用内自动更新",
  "features.124": "手动下载",
  "features.125": "当前状态",
  "features.126": "正式支持",
  "features.127": "更新内容以各平台发布说明为准；Linux 的验收边界与安装步骤见",
  "features.128": "Linux 支持范围",
  "features.129": "。",
  "download.1": "下载 Crossbow",
  "download.2": "历史版本 ↗",
  "download.3": "平台支持矩阵 ↗",
  "download.4": "iOS 正在真机开发验证中，暂未公开分发。安装或连接遇到问题，可先查看",
  "download.5": "使用文档",
  "download.6": "。",
  "layout.1": "跳到主要内容",
  "layout.2": "Crossbow 首页",
  "layout.3": "主导航",
  "layout.4": "GitHub 源代码（在新标签页打开）",
  "layout.5": "GitHub 源代码",
  "layout.6": "外观",
  "layout.7": "跟随系统",
  "layout.8": "浅色",
  "layout.9": "深色",
  "layout.10": "语言",
  "layout.11": "中文",
  "layout.12": "下载",
  "layout.13": "菜单",
  "layout.14": "功能详解",
  "layout.16": "历史版本 ↗",
  "layout.17": "反馈问题 ↗",
  "layout.18": "MIT 开源",
  "layout.19": "，自备节点或配置",
  "footer.tagline": "让每一步连接，清晰可见。开源透明的桌面代理客户端。",
  "footer.colProduct": "产品",
  "footer.colDocs": "文档",
  "footer.colCommunity": "开源社区",
  "footer.download": "下载安装包",
  "footer.matrix": "平台支持矩阵",
  "footer.quickStart": "快速开始",
  "footer.override": "JS 覆写指南",
  "footer.troubleshooting": "故障排查",
  "footer.linux": "Linux 支持范围",
  "footer.github": "GitHub 仓库 ↗",
  "footer.license": "MIT 协议 ↗",

  "notfound.title": "页面未找到 · Crossbow",
  "notfound.desc": "这条路由还未连接。前往 Crossbow 下载页与指南。",
  "notfound.heading": "这条路由还未连接。",
  "notfound.hint": "页面可能已移动，或从未存在。下面这些目的地仍然可达：",
  "notfound.download": "下载 Crossbow",
  "notfound.guide": "阅读指南",
  "notfound.back": "返回首页 →",
  "nav.home": "首页",
  "nav.features": "功能详解",
  "nav.guide": "使用文档",
  "card.1": "Apple Silicon（M 系列芯片）",
  "card.2": "下载 DMG",
  "card.3": "Developer ID 签名与公证；拖入应用程序后启动。",
  "card.4": "下载 EXE",
  "card.5": "Windows 支持可选的 Authenticode 签名；未签名时请核对官方来源及发布页中的 SHA256SUMS。",
  "card.6": "x86_64（社区实验版）",
  "card.7": "下载 TAR.GZ",
  "card.8":
    "已在 CachyOS / niri 环境验证部分功能。解压后以普通用户运行；代理需手动配置，TUN 需另装服务。",
  "card.9": "macOS / Windows 支持应用内更新；Linux 实验版手动下载",
  "card.15": "检测到你的系统",
  "card.16": "更新说明 ↗",

  "home2.ctaDownloadMac": "下载 macOS 版",
  "home2.ctaDownloadWin": "下载 Windows 版",
  "home2.ctaDownloadLinux": "下载 Linux 实验版",
  "home2.ctaDownloadDefault": "下载 Crossbow",
  "home2.ctaQuickStart": "快速开始 →",
  "home2.stageCapOverview":
    "连接路径一目了然：这台电脑 → 规则分流 → 出口节点，实时速率与系统代理 / TUN 独立开关同屏掌控。",
  "home2.stageCapDiagnostics":
    "按依赖顺序检查内核、控制器、配置、端口、系统代理、连通性与 DNS，优先标出第一个阻塞项并给出修复动作。",
  "home2.stageCapNodes":
    "多协议统一延迟测速，并直接探测 YouTube、X、Google 与 GitHub 的实际出口连通性。",
  "home2.stageCapOverrides":
    "用纯函数 function main(config) 改写订阅与节点，内嵌沙箱保存即试运行，报错当场定位到行。",
  "home2.stageAltDiagnostics":
    "Crossbow 网络诊断向导界面截图，展示按依赖链定位混合端口阻塞项与一键修复动作。",
  "home2.stageAltNodes": "Crossbow 节点页界面截图，展示多协议节点延迟与站点连通性探测结果。",
  "home2.stageAltOverrides": "Crossbow 覆写链界面截图，展示 JS 覆写脚本编辑器与订阅绑定开关。",
  "home2.diagLink": "查看诊断与守护详解 →",
  "home2.simLabel": "点选模拟典型故障，查看 Crossbow 的自动归因：",
  "home2.simCaseOk": "正常连通",
  "home2.simCasePort": "端口 7897 冲突",
  "home2.simCaseProxy": "代理被外部清除",
  "home2.simCaseOverride": "覆写脚本异常",
  "home2.simOkResult": "7 项检查全部通过 · mihomo 监听 127.0.0.1:7897，出口延迟 64 ms。",
  "home2.simPortResult":
    "第 4 步「混合端口监听」阻断（后续 3 项自动跳过）→ 启动前提示占用进程，提供一键「重启内核」。",
  "home2.simProxyResult":
    "第 5 步「系统代理指向」阻断 → 识别为外部清除，给出明确重开引导，绝不静默覆盖原设置。",
  "home2.simOverrideResult":
    "第 3 步「配置可渲染」阻断 → 当场定位脚本报错行并自动切入安全模式（禁用覆写保活内核）。",
  "home2.darkLink": "查看平台能力矩阵 →",
  "home2.craftLink": "探索全部 16 项功能详解 →",
  "home2.startTitle": "从下载到连通，只需要三分钟",
  "home2.startStep1": "下载对应平台安装包",
  "home2.startStep2": "粘贴订阅或拖入 .yaml",
  "home2.startStep3": "选定节点并开启接管",
  "home2.dlPrimaryBadgeMac": "当前系统推荐",
  "home2.dlPrimaryBadgeWin": "当前系统推荐",
  "home2.dlPrimaryBadgeLinux": "当前系统推荐",
  "home2.dlOtherHeading": "其他平台",
  "home2.dlMetaNote": "macOS / Windows 支持应用内确认式更新 · Linux 实验版手动下载",
  "home2.dlLinuxThanks": "社区共建实验版，感谢",
  "home2.dlLinuxThanksEnd": "的适配与验证。",
  "home2.dlLinuxGuide": "查看 Linux 支持范围 →",
  "home2.dlIosNote": "iOS 正在真机开发验证中，暂未公开分发。",
  "home2.dlAllReleases": "全部平台与校验 →",
  "home2.faqLead": "安装签名、协议支持、TUN 恢复与隐私边界的常见说明。",

  "home4.heroTitle": "让连接，清晰可见。",
  "home4.heroLead": "开源的 macOS 与 Windows 桌面代理客户端——看清每一跳路径，断网直接定位原因。",
  "home4.tabOverview": "概览",
  "home4.tabDiagnostics": "诊断",
  "home4.tabNodes": "节点",
  "home4.tabOverrides": "覆写",
  "home4.pathHeading": "每一跳路径，都不再是黑盒",
  "home4.pathLead": "从本机应用到出口节点，Crossbow 按真实依赖链展示运行状态与延迟。",
  "home4.hop1Title": "本机接管",
  "home4.hop1Sub": "系统代理 · TUN 同开共存",
  "home4.hop2Title": "双内核引擎",
  "home4.hop2Sub": "mihomo ↔ sing-box 热切换",
  "home4.hop3Title": "规则与覆写",
  "home4.hop3Sub": "JS 沙箱纯函数 · 试运行校验",
  "home4.hop4Title": "出口节点",
  "home4.hop4Sub": "统一延迟 · 站点实际探测",
  "home4.diagTitle": "7 步依赖诊断，先给第一个阻塞点",
  "home4.diagLead":
    "按内核、控制器、配置、端口、系统代理、连通性与 DNS 的真实顺序逐层校验，跳过连带噪音，给出直接可点的修复动作。",
  "home4.bentoNodesTitle": "双内核切换与站点探测",
  "home4.bentoNodesLead":
    "mihomo 与 sing-box 一键热重启切换；多协议统一延迟与 YouTube / X / Google / GitHub 实际连通探测。",
  "home4.bentoOverrideTitle": "配置覆写与自动快照",
  "home4.bentoOverrideLead":
    "通过脚本或 Merge 补丁过滤节点与改写规则；保存即沙箱试运行，报错自动切入安全模式并保留最近 5 份快照。",
  "home4.overrideGuideLink": "覆写指南 →",
  "home4.detail1Title": "系统代理快照守护",
  "home4.detail1Desc":
    "开启前对各网络服务原设置拍照存档，正常退出、崩溃甚至强杀均可全量还原，告别退出后断网。",
  "home4.detail2Title": "macOS 菜单栏等宽速率",
  "home4.detail2Desc":
    "上行/下行双行等宽数字不左右抖动，托盘直接切节点与查延迟，不必反复拉起主窗口。",
  "home4.detail3Title": "轻量模式释放界面内存",
  "home4.detail3Desc":
    "关闭窗口后内核与托盘持续稳定接管，WebView 内存完整释放；重新打开无缝恢复当前状态。",
  "docs.overview.startTitle": "先连通，再按需要配置",
  "docs.overview.startDesc": "第一次使用？按五个步骤完成安装、导入和连接验证。",
  "docs.overview.startCta": "开始使用 →",
  "docs.overview.findTitle": "按当前任务查找",
  "docs.overview.findDesc":
    "每个功能都有独立文档。左侧目录可按名称筛选，文档内的步骤、支持范围和限制与当前桌面版实现对照。",
  "docs.overview.group.start": "导入配置并验证第一次连接。",
  "docs.overview.group.routing": "为应用、网站和节点定义自己的策略。",
  "docs.overview.group.network": "选择接管方式，管理 DNS 和网络变化。",
  "docs.overview.group.observe": "用连接、统计和测试结果定位问题。",
  "docs.overview.group.maintenance": "迁移、恢复和更新本地环境。",
  "docs.overview.coreTitle": "核心进阶能力",
  "docs.overview.coreDesc":
    "除了界面调整，这个系列增加了独立规则、诊断和本地管理能力。可从下面三条路径继续：",
  "docs.overview.path.localImport": "本地分享链接导入",
  "docs.overview.path.customGroups": "自定义组",
  "docs.overview.path.userRules": "域名与 IP 分流",
  "docs.overview.path.dns": "DNS 设置",
  "docs.overview.path.dnsDiagnostics": "DNS 路径诊断",
  "docs.overview.path.statistics": "本地流量统计",
  "docs.overview.path.migration": "配置迁移",
  "docs.overview.legacyHint": "旧版章节链接：请选择对应文档。",
  "docs.layout.featuresMenu": "功能目录",
  "docs.layout.featuresHome": "功能详解",
  "docs.layout.featuresAria": "功能目录",
  "docs.layout.guideMenu": "文档目录",
  "docs.layout.guideHome": "文档概览",
  "docs.layout.guideAria": "文档目录",
  "docs.layout.filterPlaceholder": "筛选目录…",
  "docs.layout.filterEmpty": "没有匹配的目录项。",
  "docs.layout.download": "下载 Crossbow",
  "docs.layout.metaClient": "适用于桌面版",
  "docs.layout.metaLicense": "开源 · 本地优先",
  "docs.layout.paginationAria": "相邻文档",
  "docs.layout.previous": "上一篇",
  "docs.layout.next": "下一篇",
  "docs.layout.onPageAria": "本文目录",
  "docs.layout.onPageTitle": "本文内容",
  "docs.layout.feedback": "反馈文档问题 ↗",
  "guide.override.note1": "示例只过滤内联节点，保留原规则；同时清理被移除节点的组引用。",
  "guide.override.note2": "请先确认组仍有有效成员；空组或内核不支持的配置应按校验错误修正。",
} as const;
