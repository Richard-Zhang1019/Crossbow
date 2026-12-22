import SwiftUI

struct SettingsView: View {
    @ObservedObject var tunnel: TunnelManager
    @AppStorage("cb.appearance") private var appearanceRaw = AppAppearance.system.rawValue

    @State private var showDiagnostics = false
    @State private var showSiteCheck = false
    @State private var showNotices = false
    @State private var showLicenses = false

    private var appearance: Binding<AppAppearance> {
        Binding(
            get: { AppAppearance(rawValue: appearanceRaw) ?? .system },
            set: { appearanceRaw = $0.rawValue }
        )
    }

    private var versionString: String {
        let number = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "—"
        let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "—"
        return "\(number) (\(build))"
    }

    private var diagnosticIssueCount: Int {
        tunnel.diagnostics.filter { $0.status != .ok }.count
    }

    var body: some View {
        StudioPage {
            // Appearance
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "外观")
                StudioCard {
                    StudioSegmentedControl(
                        options: AppAppearance.allCases,
                        selection: appearance,
                        label: \.title
                    )
                    .padding(.vertical, 12)
                }
            }

            // Tunnel & Network
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "隧道与网络")
                StudioCard {
                    NavigationLink {
                        TunnelOptionsView(tunnel: tunnel)
                    } label: {
                        StudioRow(
                            title: "隧道选项与 DNS",
                            symbol: "network",
                            subtitle: "\(tunnel.tunnelOptions.dnsMode == .fakeip ? "FakeIP" : "Redir-Host") · IPv6 \(tunnel.tunnelOptions.ipv6Enabled ? "开" : "关") · 绕过局域网",
                            chevron: true
                        )
                    }
                    .buttonStyle(.plain)
                }
            }

            // Diagnostics & Records
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "诊断与记录")
                StudioCard {
                    Button {
                        showDiagnostics = true
                    } label: {
                        StudioRow(
                            title: "7 步网络诊断",
                            symbol: "waveform.path.ecg",
                            symbolColor: diagnosticIssueCount == 0 ? Studio.success : Studio.warn,
                            subtitle: diagnosticIssueCount == 0 ? "全部依赖链校验正常" : "发现 \(diagnosticIssueCount) 项需关注",
                            chevron: true
                        )
                    }
                    .buttonStyle(.plain)

                    Divider().overlay(Studio.line)

                    Button {
                        showSiteCheck = true
                    } label: {
                        StudioRow(
                            title: "站点连通性探测",
                            symbol: "globe",
                            subtitle: "YouTube / X / Google / GitHub",
                            chevron: true
                        )
                    }
                    .buttonStyle(.plain)

                    Divider().overlay(Studio.line)

                    Button {
                        showNotices = true
                    } label: {
                        StudioRow(
                            title: "通知历史",
                            value: "\(tunnel.notices.history.count)",
                            symbol: "bell",
                            chevron: true
                        )
                    }
                    .buttonStyle(.plain)
                }
            }

            // About & Core
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "应用与内核")
                StudioCard {
                    StudioRow(title: "Crossbow iOS", value: versionString)
                    Divider().overlay(Studio.line)
                    StudioRow(title: "内核", value: "sing-box \(CoreVersion.singBox)")
                    Divider().overlay(Studio.line)
                    Button {
                        showLicenses = true
                    } label: {
                        StudioRow(title: "开源许可与第三方声明", chevron: true)
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .navigationTitle("设置")
        .sheet(isPresented: $showDiagnostics) {
            NetworkDiagnosticsSheet(tunnel: tunnel)
        }
        .sheet(isPresented: $showSiteCheck) {
            SiteCheckSheet(tunnel: tunnel)
        }
        .sheet(isPresented: $showNotices) {
            NotificationHistorySheet(notices: tunnel.notices)
        }
        .sheet(isPresented: $showLicenses) {
            LicensesSheet()
        }
    }
}

struct TunnelOptionsView: View {
    @ObservedObject var tunnel: TunnelManager

    var body: some View {
        StudioPage {
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "路由与网络接管")
                StudioCard {
                    Toggle(isOn: $tunnel.tunnelOptions.ipv6Enabled) {
                        VStack(alignment: .leading, spacing: 3) {
                            Text("IPv6 路由").font(.subheadline.weight(.medium))
                            Text("支持双栈与蜂窝 NAT64 / DNS64 网络").font(.caption).foregroundStyle(Studio.secondary)
                        }
                    }
                    .tint(Studio.primary)
                    .padding(.vertical, 12)

                    Divider().overlay(Studio.line)

                    Toggle(isOn: $tunnel.tunnelOptions.bypassLan) {
                        VStack(alignment: .leading, spacing: 3) {
                            Text("绕过局域网地址").font(.subheadline.weight(.medium))
                            Text("不接管 192.168.x.x / 10.x.x.x 等私网段").font(.caption).foregroundStyle(Studio.secondary)
                        }
                    }
                    .tint(Studio.primary)
                    .padding(.vertical, 12)

                    Divider().overlay(Studio.line)

                    Toggle(isOn: $tunnel.tunnelOptions.autoRecover) {
                        VStack(alignment: .leading, spacing: 3) {
                            Text("网络切换自动恢复").font(.subheadline.weight(.medium))
                            Text("Wi-Fi 与蜂窝切换后自动重建底层连接").font(.caption).foregroundStyle(Studio.secondary)
                        }
                    }
                    .tint(Studio.primary)
                    .padding(.vertical, 12)
                }
            }

            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "DNS 接管模式")
                StudioCard {
                    StudioSegmentedControl(
                        options: TunnelOptions.DNSMode.allCases,
                        selection: $tunnel.tunnelOptions.dnsMode,
                        label: \.title
                    )
                    .padding(.vertical, 12)
                }
                Text("修改隧道参数后，将在下次连接或重载配置快照时生效。")
                    .font(.caption)
                    .foregroundStyle(Studio.faint)
                    .padding(.horizontal, 2)
            }
        }
        .navigationTitle("隧道选项与 DNS")
        .navigationBarTitleDisplayMode(.inline)
    }
}
