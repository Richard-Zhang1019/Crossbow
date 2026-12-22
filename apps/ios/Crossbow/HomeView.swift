import SwiftUI

struct HomeView: View {
    @ObservedObject var tunnel: TunnelManager
    let showProxies: () -> Void
    let showProfiles: () -> Void

    @State private var showSiteCheck = false
    @State private var showDiagnostics = false
    @State private var showNotifications = false

    private var headline: String {
        if tunnel.pending {
            return tunnel.cancelling ? "正在断开…" : "正在连接…"
        }
        if tunnel.connected {
            return "连接已建立"
        }
        return tunnel.profileName == nil ? "准备第一次连接" : "让连接就绪"
    }

    private var statusDescription: String {
        if tunnel.connected {
            return "隧道由 iOS 系统接管，锁屏或切换 Wi-Fi / 蜂窝时自动保持运行。"
        }
        if tunnel.pending {
            return "正在与系统 PacketTunnel 协调状态，请等待系统确认。"
        }
        return tunnel.profileName == nil
            ? "先在「配置」页导入 sing-box JSON 或使用直连验证，随后点击右侧按钮连接。"
            : "点击右侧按钮由系统 VPN 接管流量，退出后台后仍会保持运行。"
    }

    private var exitNodeTitle: String {
        if tunnel.routeMode == .direct { return "本地直连" }
        guard let node = tunnel.primaryExitNode else { return "未选节点" }
        return tunnel.isAutoSelectedInPrimary ? "自动 · \(node.displayName)" : node.displayName
    }

    private var exitNodeLatency: String {
        if tunnel.routeMode == .direct { return "不经代理" }
        guard let ms = tunnel.primaryExitNode?.probe.latencyMs else { return "未测速" }
        return "\(ms) ms"
    }

    var body: some View {
        StudioPage {
            // Hero Status & Single Power Button
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 8) {
                    Circle()
                        .fill(tunnel.connected ? Studio.success : tunnel.pending ? Studio.warn : Studio.secondary)
                        .frame(width: 7, height: 7)
                    Text(tunnel.connected ? "已连接 · 系统隧道运行中" : tunnel.label)
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(tunnel.connected ? Studio.success : Studio.secondary)
                }

                HStack(alignment: .center, spacing: 16) {
                    Text(headline)
                        .font(.system(.largeTitle, design: .default).weight(.semibold))
                        .tracking(-0.6)
                        .frame(maxWidth: .infinity, alignment: .leading)

                    Button {
                        if tunnel.connected || tunnel.pending {
                            tunnel.disconnect()
                        } else {
                            Task { await tunnel.connect() }
                        }
                    } label: {
                        Group {
                            if tunnel.pending {
                                ProgressView()
                                    .tint(tunnel.connected ? Studio.onPrimary : Studio.ink)
                            } else {
                                Image(systemName: "power")
                                    .font(.system(size: 26, weight: .medium))
                            }
                        }
                        .frame(width: 62, height: 62)
                        .foregroundStyle(tunnel.connected ? Studio.onPrimary : Studio.ink)
                        .background(tunnel.connected ? Studio.primary : Studio.surface, in: Circle())
                        .overlay(
                            Circle()
                                .stroke(tunnel.connected ? Studio.primary : Studio.lineStrong, lineWidth: 1)
                        )
                    }
                    .buttonStyle(.plain)
                    .disabled(tunnel.cancelling)
                    .accessibilityLabel(tunnel.pending ? "取消连接" : tunnel.connected ? "断开 VPN" : "连接 VPN")
                }

                Text(statusDescription)
                    .font(.subheadline)
                    .foregroundStyle(Studio.secondary)
                    .lineSpacing(4)
            }
            .padding(.top, 4)

            // Signature Connection Path Card
            StudioCard {
                HStack(spacing: 8) {
                    pathNode(symbol: "iphone", title: "这台 iPhone", subtitle: "iOS", highlight: false)
                    pathLine(active: tunnel.connected)
                    pathNode(
                        symbol: "slider.horizontal.3",
                        title: tunnel.routeMode.pathLabel,
                        subtitle: tunnel.connected ? "sing-box" : "待机",
                        highlight: tunnel.connected
                    )
                    pathLine(active: tunnel.connected && tunnel.routeMode != .direct)
                    pathNode(
                        symbol: "globe",
                        title: exitNodeTitle,
                        subtitle: exitNodeLatency,
                        highlight: false,
                        subtitleColor: tunnel.primaryExitNode?.probe.latencyMs != nil && tunnel.routeMode != .direct ? Studio.success : Studio.faint
                    )
                }
                .padding(.vertical, 16)
            }
            .accessibilityElement(children: .combine)

            // Routing Mode Segmented Control
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "路由模式", trailing: "PacketTunnel")
                StudioSegmentedControl(
                    options: RoutingMode.allCases,
                    selection: Binding(
                        get: { tunnel.routeMode },
                        set: { tunnel.setRouteMode($0) }
                    ),
                    label: \.title
                )
            }

            // Current Node & Profile Quick Card
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "当前节点与配置")
                StudioCard {
                    Button(action: showProxies) {
                        HStack(spacing: 12) {
                            Text(tunnel.primaryExitNode?.flag ?? "🌐")
                                .font(.title3)
                                .frame(width: 24)
                            VStack(alignment: .leading, spacing: 3) {
                                Text(tunnel.primaryExitNode.map { tunnel.isAutoSelectedInPrimary ? "自动选择 · \($0.displayName)" : $0.displayName } ?? "选择出口节点")
                                    .font(.subheadline.weight(.medium))
                                    .foregroundStyle(Studio.ink)
                                    .lineLimit(1)
                                Text(tunnel.primaryExitNode.map { "\($0.protocolType) · 点击切换节点" } ?? "查看策略组与测速")
                                    .font(.caption)
                                    .foregroundStyle(Studio.secondary)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)

                            if let ms = tunnel.primaryExitNode?.probe.latencyMs {
                                Text("\(ms) ms")
                                    .font(.caption.weight(.medium))
                                    .monospacedDigit()
                                    .foregroundStyle(ms < 120 ? Studio.success : Studio.warn)
                            } else {
                                Text("—")
                                    .font(.caption)
                                    .foregroundStyle(Studio.faint)
                            }
                            Image(systemName: "chevron.right")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(Studio.faint)
                        }
                        .padding(.vertical, 14)
                        .frame(minHeight: 56)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)

                    Divider().overlay(Studio.line)

                    Button(action: showProfiles) {
                        StudioRow(
                            title: tunnel.profileName ?? "尚未导入配置",
                            symbol: "doc.text",
                            subtitle: tunnel.profileName == nil ? "点击前往配置页导入" : "sing-box JSON · \(tunnel.nodes.count) 个节点",
                            chevron: true
                        )
                    }
                    .buttonStyle(.plain)
                }
            }

            // Diagnostics & Site Probe Quick Actions Card
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "连接观测与诊断", trailing: "sing-box \(CoreVersion.singBox)")
                StudioCard {
                    VStack(alignment: .leading, spacing: 14) {
                        HStack {
                            VStack(alignment: .leading, spacing: 3) {
                                Text("系统隧道状态")
                                    .font(.caption)
                                    .foregroundStyle(Studio.secondary)
                                Text(tunnel.connected ? "系统 VPN 接管正常" : "待机 · 未接管流量")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(tunnel.connected ? Studio.success : Studio.ink)
                            }
                            Spacer()
                            Text(tunnel.tunnelOptions.dnsMode == .fakeip ? "FakeIP" : "Redir-Host")
                                .font(.caption2.weight(.medium))
                                .padding(.horizontal, 8)
                                .padding(.vertical, 4)
                                .background(Studio.raised, in: Capsule())
                                .foregroundStyle(Studio.secondary)
                        }

                        Divider().overlay(Studio.line)

                        HStack(spacing: 10) {
                            Button {
                                showSiteCheck = true
                            } label: {
                                Label(tunnel.hasSiteWarning ? "站点受限" : "站点探测", systemImage: "globe")
                                    .font(.subheadline.weight(.medium))
                                    .frame(maxWidth: .infinity)
                                    .frame(minHeight: 42)
                                    .foregroundStyle(tunnel.hasSiteWarning ? Studio.warn : Studio.accent)
                                    .background(Studio.background, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                                    .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).stroke(Studio.line, lineWidth: 1))
                            }
                            .buttonStyle(.plain)

                            Button {
                                showDiagnostics = true
                            } label: {
                                Label("网络诊断", systemImage: "waveform.path.ecg")
                                    .font(.subheadline.weight(.medium))
                                    .frame(maxWidth: .infinity)
                                    .frame(minHeight: 42)
                                    .foregroundStyle(Studio.ink)
                                    .background(Studio.background, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                                    .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).stroke(Studio.line, lineWidth: 1))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.vertical, 14)
                }
            }
        }
        .navigationTitle("Crossbow")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                HStack(spacing: 8) {
                    Image("logo-glyph")
                        .resizable()
                        .scaledToFit()
                        .frame(width: 24, height: 24)
                        .accessibilityHidden(true)
                    Text("Crossbow")
                        .font(.headline.weight(.semibold))
                        .foregroundStyle(Studio.ink)
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    showNotifications = true
                } label: {
                    ZStack(alignment: .topTrailing) {
                        Image(systemName: "bell")
                            .font(.system(size: 17))
                            .foregroundStyle(Studio.secondary)
                            .frame(width: 36, height: 36)
                        if !tunnel.notices.history.isEmpty {
                            Circle()
                                .fill(Studio.accent)
                                .frame(width: 7, height: 7)
                                .offset(x: -6, y: 6)
                        }
                    }
                }
                .accessibilityLabel("通知历史")
            }
        }
        .sheet(isPresented: $showSiteCheck) {
            SiteCheckSheet(tunnel: tunnel)
        }
        .sheet(isPresented: $showDiagnostics) {
            NetworkDiagnosticsSheet(tunnel: tunnel)
        }
        .sheet(isPresented: $showNotifications) {
            NotificationHistorySheet(notices: tunnel.notices)
        }
    }

    private func pathNode(
        symbol: String,
        title: String,
        subtitle: String,
        highlight: Bool,
        subtitleColor: Color = Studio.faint
    ) -> some View {
        VStack(spacing: 4) {
            Image(systemName: symbol)
                .font(.system(size: 18, weight: .regular))
                .foregroundStyle(highlight ? Studio.accent : Studio.ink)
                .frame(height: 22)
            Text(title)
                .font(.caption.weight(.medium))
                .foregroundStyle(Studio.ink)
                .lineLimit(1)
                .minimumScaleFactor(0.85)
            Text(subtitle)
                .font(.caption2)
                .monospacedDigit()
                .foregroundStyle(highlight ? Studio.success : subtitleColor)
                .lineLimit(1)
        }
        .frame(maxWidth: .infinity)
    }

    private func pathLine(active: Bool) -> some View {
        Rectangle()
            .fill(active ? Studio.accentLine : Studio.lineStrong)
            .frame(width: 22, height: 1.5)
    }
}
