# Crossbow iOS

当前已实现四 Tab 原生界面（首页 / 代理 / 配置 / 设置）、PacketTunnel/libbox 桥接、配置快照、系统 VPN 状态、节点选择与 TCP 延迟探测，以及顶部统一通知。主 App 与扩展已完成签名和 iPhone 真机安装。2026-10-27，用户确认直连配置的连接、断开、重连与锁屏访问正常；使用 Mac 已有 Hy2 节点生成的私有测试配置后，Safari 可访问 GitHub、YouTube 和 X，锁屏及 Wi-Fi/蜂窝切换后也正常。资源基线和异常恢复仍在 #704 / #132 验收，编译或出现 VPN 图标不代替实际联网验证。

完整设计见 [iOS MVP](../../docs/IOS-MVP.md)，分阶段门槛见 [开发路线](../../docs/IOS-ROADMAP.md)。

## 订阅与配置格式

主 App 在导入阶段完成纯 Swift 格式识别与转换（最大 1 MB），转换为固定版本 sing-box JSON 并写入受保护的 App Group 快照；`PacketTunnel` 扩展只加载已校验的不可变快照，不承担订阅解析。

- **支持格式**：Clash YAML、sing-box JSON（含旧版 1.11 DNS/路由自动迁移）、Base64 节点列表、分享链接列表（`ss` / `vmess` / `trojan` / `vless` / `hy2` / `tuic`）。支持 HTTPS 远程订阅链接与本地文件导入。
- **支持协议子集**：Hysteria 2（含 Salamander 混淆、端口跳跃、上下行带宽）、VLESS（含 TLS / REALITY / Vision / uTLS / WS / gRPC）、Trojan、Shadowsocks、VMess、TUIC、AnyTLS、HTTP/SOCKS5。
- **策略与规则**：`select`（`selector`）、`url-test`（`urltest`），`DOMAIN` / `DOMAIN-SUFFIX` / `DOMAIN-KEYWORD` / `DOMAIN-REGEX`、`IP-CIDR` / `IP-CIDR6`、`GEOIP`（含 `LAN` 与国家码）、`GEOSITE`、`DST-PORT`、`SRC-PORT`、`SRC-IP-CIDR`、`NETWORK`、`MATCH`。
- **单节点隔离与失败保护**：不兼容的单个节点会跳过并记录脱敏兼容提示，从策略组裁剪；若所有节点均不可用，或有规则/`MATCH` 仍引用被跳过节点，导入将硬失败并保留上一份可用配置快照。
- **明确不支持项**：进程/应用规则（`PROCESS-NAME` 等）、非空 `hosts`、`dns.nameserver-policy` 及内网/本地 DNS、`sniffer`/`tun` 启用段、`proxy-providers`、`rule-providers`、`fallback` / `load-balance` 策略组、未知顶级字段与 JS 脚本覆写。

## 固定依赖与工程

- iOS 17 起，SwiftUI + `NETunnelProviderManager` / `NEPacketTunnelProvider`。
- sing-box/libbox 与 SagerNet gomobile/gobind 的版本以 `TunnelCore/go.mod` / `go.sum` 为准；`scripts/ios/build-core.sh` 的构建标记也从这里读取。
- `TunnelCore` 提供小型 Go 适配层，直接绑定已锁定的 libbox API；扩展不链接桌面 Tauri 或完整 Rust/JS 运行时，不创建内核子进程。
- `scripts/ios/build-core.sh` 从固定依赖构建 XCFramework，包含设备与模拟器切片；Framework、派生工程、签名资料不提交。构建需要完整 Xcode、XcodeGen、满足 go.mod 的 Go 工具链。
- App Group 的 `Library/Application Support/Crossbow/Tunnel` 中仅保存受保护、排除备份的配置快照和有限脱敏状态；旧根目录快照校验后迁移，不覆盖新配置；主 App 写配置、扩展管理隧道。连接只以系统状态确认；取消授权等待时不会并发创建第二个 VPN 配置。

## 开发者后台配置

在与 Xcode 一致的付费团队内登记：

| 类型 | 标识 |
|---|---|
| 主 App ID | `com.richard.crossbow.ios` |
| 扩展 App ID | `com.richard.crossbow.ios.PacketTunnel` |
| App Group | `group.com.richard.crossbow.ios` |

1. [Identifiers](https://developer.apple.com/account/resources/identifiers/list) → `+` → **App Groups** → 填写上面的组标识并 Register。
2. 分别编辑两个 App ID，为 **App Groups** 勾选同一个组并保存。两个 target 也需要 Network Extensions 的 Packet Tunnel 权限。
3. 在 Xcode 登录账号；手机信任 Mac 并开启开发者模式。用 `-allowProvisioningUpdates` 生成描述文件，实际检查两个签名与 profile 都包含该 App Group。

只启用 App Groups 复选框、但没有绑定具体组时，自动生成的 profile 可能仍为空列表，真机构建会报 entitlement mismatch。账号密码、私钥和 p12 不进入仓库或聊天。

## 可重复构建

在仓库根目录：

```bash
# 首次/更新固定核心后生成 Framework；耗时与本机缓存有关
scripts/ios/build-core.sh

# Swift 配置与连接生命周期回归
swift test --package-path apps/ios

# 无签名设备 / 模拟器构建
scripts/ios/build-app.sh --unsigned
scripts/ios/build-app.sh --simulator

# 真机签名；通过 xcrun devicectl list devices 查设备标识
CROSSBOW_TEAM_ID=YOUR_TEAM_ID CROSSBOW_DEVICE_ID=YOUR_DEVICE_UDID \
  scripts/ios/build-app.sh --device
```

`check-bundle.py --signed` 验证主 App / 扩展 ID、嵌入关系、App Group、Packet Tunnel 权限、签名及 profile 有效期；`--distribution` 额外拒绝仍允许调试或列出设备的描述文件。构建脚本不自动安装、不启动 VPN。

## TestFlight / App Store Connect

开发签名自用与商店分发分开。归档、导出和上传由 `scripts/ios/distribute.py` 与手动工作流 `ios-release` 完成，步骤和所需 GitHub secret 见 [发版流程](../../docs/RELEASE.md#ios)。缺少密钥时预检失败并列出 secret 名称；证书、描述文件和 API Key 不进入仓库。

```bash
python3 -m unittest discover -s scripts/ios/tests -v
python3 scripts/ios/distribute.py preflight --mode archive
```

上传成功只表示构建进入 App Store Connect。TestFlight 外部测试、出口合规、隐私资料和商店审核仍要在 Apple 侧完成。

## 首轮真机验收

1. 安装并打开开发包；在「配置」选择 **直连验证配置**，首页点连接，按系统提示授权 VPN。
2. 确认首页由连接中变为已连接，Safari 正常访问原本可达的站点。**直连验证不提供代理访问能力**。
3. 断开后确认状态和普通联网恢复；再测试快速连接/取消、系统设置中手动断开、退出前台再打开的真实状态。
4. 导入自己已确认可用的 Clash YAML、sing-box JSON、Base64 节点列表或分享链接（支持 HTTPS 链接或本地文件）。本包拒绝进程规则、私网 DNS 策略、额外监听和未支持字段。原始配置与凭据不发送到日志/通知。
5. 测试锁屏、Wi-Fi/蜂窝切换、IPv6/NAT64 和资源占用；失败时反馈诊断页固定状态码，不提交服务器密码或订阅 token。

真机开发签名不等于 TestFlight 或 VPN 公开分发已获批准；分发资格和资料在 M5 单独处理。
