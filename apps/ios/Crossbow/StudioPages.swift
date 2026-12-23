import SwiftUI
import UIKit

struct SiteCheckSheet: View {
    @ObservedObject var tunnel: TunnelManager
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            StudioPage {
                Text("隧道连接与站点访问为独立状态：单个站点返回 403 或超时，仅代表当前出口节点受限，不代表系统 VPN 断开。")
                    .font(.caption)
                    .foregroundStyle(Studio.secondary)
                    .lineSpacing(3)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Studio.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))

                StudioCard {
                    ForEach(Array(tunnel.siteChecks.enumerated()), id: \.element.id) { index, item in
                        if index > 0 { Divider().overlay(Studio.line) }
                        HStack {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(item.name).font(.subheadline.weight(.medium))
                                Text(item.host).font(.system(.caption2, design: .monospaced)).foregroundStyle(Studio.faint)
                            }
                            Spacer()
                            siteStateLabel(item.state)
                        }
                        .padding(.vertical, 14)
                        .frame(minHeight: 54)
                    }
                }

                Button {
                    Task { await tunnel.probeSites() }
                } label: {
                    HStack(spacing: 8) {
                        if tunnel.isProbingSites { ProgressView().tint(Studio.onPrimary) }
                        Text(tunnel.isProbingSites ? "正在探测…" : "开始探测全部站点")
                            .font(.subheadline.weight(.medium))
                    }
                    .frame(maxWidth: .infinity)
                    .frame(minHeight: 46)
                    .foregroundStyle(Studio.onPrimary)
                    .background(Studio.primary, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .buttonStyle(.plain)
                .disabled(tunnel.isProbingSites)
            }
            .navigationTitle("站点连通性探测")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                }
            }
        }
        .sheetNotificationHost(tunnel.notices)
    }

    @ViewBuilder
    private func siteStateLabel(_ state: SiteCheckResult.State) -> some View {
        switch state {
        case .idle:
            Text("未探测").font(.caption).foregroundStyle(Studio.faint)
        case .testing:
            HStack(spacing: 4) {
                ProgressView().controlSize(.mini)
                Text("探测中").font(.caption).foregroundStyle(Studio.secondary)
            }
        case .reachable(let code, let ms):
            Text("HTTP \(code) · \(ms) ms")
                .font(.caption.weight(.medium))
                .monospacedDigit()
                .foregroundStyle(Studio.success)
        case .restricted(let code, let ms):
            Text("HTTP \(code) · \(ms) ms")
                .font(.caption.weight(.medium))
                .monospacedDigit()
                .foregroundStyle(Studio.warn)
        case .failed(let reason):
            Text(reason)
                .font(.caption.weight(.medium))
                .foregroundStyle(Studio.error)
        }
    }
}

struct NetworkDiagnosticsSheet: View {
    @ObservedObject var tunnel: TunnelManager
    @Environment(\.dismiss) private var dismiss
    @State private var copied = false

    private var firstBlocker: DiagnosticStep? {
        tunnel.diagnostics.first(where: { $0.status != .ok })
    }

    private func statusColor(_ status: DiagnosticStep.Status) -> Color {
        switch status {
        case .ok: return Studio.success
        case .warn: return Studio.warn
        case .error: return Studio.error
        }
    }

    private func statusSoftColor(_ status: DiagnosticStep.Status) -> Color {
        switch status {
        case .ok: return Studio.successSoft
        case .warn: return Studio.warnSoft
        case .error: return Studio.errorSoft
        }
    }

    var body: some View {
        NavigationStack {
            StudioPage {
                // Summary Banner
                HStack(alignment: .top, spacing: 10) {
                    Image(systemName: firstBlocker == nil ? "checkmark.circle.fill" : (firstBlocker?.status == .error ? "xmark.circle.fill" : "exclamationmark.circle.fill"))
                        .font(.title3)
                        .padding(.top, 1)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(firstBlocker.map { "首个关注项：第 \($0.step) 步 · \($0.title)" } ?? "全部 7 步依赖校验通过")
                            .font(.subheadline.weight(.semibold))
                        Text(firstBlocker?.detail ?? "系统隧道、配置快照与 DNS 解析均处于健康状态。")
                            .font(.caption)
                            .opacity(0.9)
                    }
                    Spacer()
                }
                .padding(14)
                .foregroundStyle(firstBlocker.map { statusColor($0.status) } ?? Studio.success)
                .background(
                    firstBlocker.map { statusSoftColor($0.status) } ?? Studio.successSoft,
                    in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                )

                // 7-Step Dependency Chain
                StudioCard {
                    ForEach(Array(tunnel.diagnostics.enumerated()), id: \.element.id) { index, item in
                        if index > 0 { Divider().overlay(Studio.line) }
                        HStack(alignment: .top, spacing: 12) {
                            Text("\(item.step)")
                                .font(.caption2.weight(.semibold))
                                .frame(width: 22, height: 22)
                                .foregroundStyle(statusColor(item.status))
                                .background(
                                    statusSoftColor(item.status),
                                    in: Circle()
                                )
                            VStack(alignment: .leading, spacing: 3) {
                                Text(item.title).font(.subheadline.weight(.medium))
                                Text(item.detail).font(.caption).foregroundStyle(Studio.secondary)
                            }
                            Spacer()
                        }
                        .padding(.vertical, 12)
                    }
                }

                // Recent Tunnel Record
                VStack(alignment: .leading, spacing: 8) {
                    StudioSectionTitle(text: "最近运行记录")
                    StudioCard {
                        HStack(alignment: .top, spacing: 10) {
                            Text(tunnel.lastRecord)
                                .font(.system(.caption, design: .monospaced))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Button {
                                Task { await tunnel.reload() }
                            } label: {
                                Image(systemName: "arrow.clockwise")
                                    .frame(width: 40, height: 40)
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel("刷新状态")
                        }
                        .padding(.vertical, 12)
                    }
                }

                HStack(spacing: 10) {
                    Button {
                        copied = false
                        Task {
                            await tunnel.reload()
                            tunnel.rebuildDiagnostics()
                        }
                    } label: {
                        Text("重新诊断")
                            .font(.subheadline.weight(.medium))
                            .frame(maxWidth: .infinity)
                            .frame(minHeight: 44)
                            .foregroundStyle(Studio.ink)
                            .background(Studio.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Studio.lineStrong, lineWidth: 1))
                    }
                    .buttonStyle(.plain)

                    Button {
                        UIPasteboard.general.string = tunnel.sanitizedDiagnosticReport()
                        copied = true
                        Task {
                            try? await Task.sleep(for: .seconds(2))
                            copied = false
                        }
                    } label: {
                        Text(copied ? "已复制脱敏报告" : "复制脱敏日志")
                            .font(.subheadline.weight(.medium))
                            .frame(maxWidth: .infinity)
                            .frame(minHeight: 44)
                            .foregroundStyle(Studio.onPrimary)
                            .background(Studio.primary, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    }
                    .buttonStyle(.plain)
                }

                Text("导出内容已自动脱敏，不包含节点地址、密码或订阅 Token。")
                    .font(.caption2)
                    .foregroundStyle(Studio.faint)
                    .frame(maxWidth: .infinity, alignment: .center)
            }
            .navigationTitle("7 步网络诊断")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                }
            }
        }
        .sheetNotificationHost(tunnel.notices)
    }
}

struct ImportURLSheet: View {
    private enum Field { case name, url }
    @ObservedObject var tunnel: TunnelManager
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var urlText = ""
    @FocusState private var focusedField: Field?

    var body: some View {
        NavigationStack {
            StudioPage {
                VStack(alignment: .leading, spacing: 8) {
                    StudioSectionTitle(text: "配置名称（可选）")
                    TextField("例如：主力配置", text: $name)
                        .focused($focusedField, equals: .name)
                        .font(.subheadline)
                        .padding(12)
                        .background(Studio.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Studio.lineStrong, lineWidth: 1))
                }

                VStack(alignment: .leading, spacing: 8) {
                    StudioSectionTitle(text: "订阅链接或内容")
                    TextField("https://example.com/sub 或直接粘贴分享链接 / Base64", text: $urlText, axis: .vertical)
                        .focused($focusedField, equals: .url)
                        .font(.system(.caption, design: .monospaced))
                        .lineLimit(3...6)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .padding(12)
                        .background(Studio.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Studio.lineStrong, lineWidth: 1))
                }

                Text("支持 Clash YAML、sing-box JSON、Base64 节点列表与分享链接（ss / vmess / trojan / vless / hy2 / tuic）。导入时会自动校验并转换至 sing-box \(CoreVersion.singBox)，拒绝不支持的进程规则。最大支持 1 MB。")
                    .font(.caption)
                    .foregroundStyle(Studio.secondary)
                    .lineSpacing(3)

                Button {
                    focusedField = nil
                    Task {
                        let ok = await tunnel.importFromInput(urlText, name: name)
                        if ok {
                            dismiss()
                        }
                    }
                } label: {
                    HStack(spacing: 8) {
                        if tunnel.isImportingRemote { ProgressView().tint(Studio.onPrimary) }
                        Text(tunnel.isImportingRemote ? "正在下载并转换…" : "校验并导入")
                            .font(.subheadline.weight(.medium))
                    }
                    .frame(maxWidth: .infinity)
                    .frame(minHeight: 46)
                    .foregroundStyle(Studio.onPrimary)
                    .background(Studio.primary, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .buttonStyle(.plain)
                .disabled(urlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || tunnel.isImportingRemote)
            }
            .navigationTitle("粘贴订阅或配置")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }
                }
            }
        }
        .sheetNotificationHost(tunnel.notices)
    }
}

struct CompatibilitySheet: View {
    @ObservedObject var tunnel: TunnelManager
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            StudioPage {
                let warnings = tunnel.activeProfile?.compatWarnings ?? []
                Text(warnings.isEmpty
                     ? "当前配置与 Crossbow iOS（sing-box \(CoreVersion.singBox)）兼容。"
                     : "检测到 \(warnings.count) 项桌面端特性在 iOS 端受限，已显式说明：")
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(warnings.isEmpty ? Studio.success : Studio.warn)
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        (warnings.isEmpty ? Studio.successSoft : Studio.warnSoft),
                        in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                    )

                if !warnings.isEmpty {
                    StudioCard {
                        VStack(alignment: .leading, spacing: 10) {
                            ForEach(warnings, id: \.self) { warning in
                                Text("• \(warning)").font(.caption).foregroundStyle(Studio.ink)
                            }
                        }
                        .padding(.vertical, 14)
                    }
                }

                StudioCard {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("iOS 支持边界").font(.subheadline.weight(.semibold))
                        Text("• 格式：Clash YAML、sing-box JSON、Base64 节点列表、分享链接（最大 1 MB）").font(.caption).foregroundStyle(Studio.secondary)
                        Text("• 协议：VLESS（含 REALITY / Vision / WS / gRPC）、Hysteria 2（含 Salamander / 端口跳跃）、Trojan、Shadowsocks、VMess、TUIC、AnyTLS").font(.caption).foregroundStyle(Studio.secondary)
                        Text("• 策略与规则：Selector、URLTest、DOMAIN / IP-CIDR / GEOIP / GEOSITE / DST-PORT / SRC-PORT / NETWORK").font(.caption).foregroundStyle(Studio.secondary)
                        Text("• 暂不支持：按 App 进程名分流、hosts 映射、分域名 DNS 策略、proxy-providers / rule-providers、fallback / load-balance 策略组、JS 脚本覆写").font(.caption).foregroundStyle(Studio.secondary)
                    }
                    .padding(.vertical, 14)
                }
            }
            .navigationTitle("配置兼容检查")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                }
            }
        }
        .sheetNotificationHost(tunnel.notices)
    }
}

struct LicensesSheet: View {
    @Environment(\.dismiss) private var dismiss

    private var licenseText: String {
        let notices = Bundle.main.url(forResource: "THIRD-PARTY-NOTICES", withExtension: "txt")
            .flatMap { try? String(contentsOf: $0, encoding: .utf8) }
            ?? "内嵌 sing-box/libbox 来自 SagerNet；不代表上游官方关联。"
        let coreLicense = Bundle.main.url(forResource: "sing-box-LICENSE", withExtension: "txt")
            .flatMap { try? String(contentsOf: $0, encoding: .utf8) } ?? ""
        return "Crossbow iOS · GPL-3.0-or-later\n\n" + notices + "\n\n" + coreLicense
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                Text(licenseText)
                    .font(.caption)
                    .textSelection(.enabled)
                    .padding(20)
            }
            .background(Studio.background)
            .navigationTitle("开源许可")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                }
            }
        }
    }
}
