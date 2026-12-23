import SwiftUI

struct ProfilesView: View {
    @ObservedObject var tunnel: TunnelManager
    let importFile: () -> Void

    @State private var showImportURL = false
    @State private var showCompat = false
    @State private var directVerifyExpanded = false

    private var locked: Bool {
        tunnel.connected || tunnel.pending
    }

    var body: some View {
        StudioPage {
            // Active Profile Hero Card
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "当前使用")
                StudioCard {
                    VStack(alignment: .leading, spacing: 14) {
                        HStack {
                            Text(tunnel.activeProfile?.source.label ?? "本地配置")
                                .font(.caption2.weight(.medium))
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(Studio.raised, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                                .foregroundStyle(Studio.secondary)
                            Spacer()
                            if tunnel.profileName != nil {
                                Label(tunnel.connected ? "用于当前连接" : "已就绪", systemImage: "checkmark")
                                    .font(.caption.weight(.medium))
                                    .foregroundStyle(Studio.success)
                            }
                        }

                        VStack(alignment: .leading, spacing: 4) {
                            Text(tunnel.profileName ?? "尚未导入配置")
                                .font(.title3.weight(.semibold))
                                .foregroundStyle(Studio.ink)
                            Text(tunnel.profileName == nil ? "支持 Clash YAML、sing-box JSON、Base64 与分享链接（最大 1 MB）" : "\(tunnel.activeProfile?.format ?? "sing-box JSON") · \(tunnel.nodes.count) 个节点")
                                .font(.caption)
                                .foregroundStyle(Studio.secondary)
                        }

                        if let warnings = tunnel.activeProfile?.compatWarnings, !warnings.isEmpty {
                            Button {
                                showCompat = true
                            } label: {
                                HStack(alignment: .top, spacing: 8) {
                                    Image(systemName: "exclamationmark.triangle.fill")
                                        .font(.caption)
                                        .padding(.top, 2)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text("发现 \(warnings.count) 项 iOS 兼容提示")
                                            .font(.caption.weight(.semibold))
                                        Text("点击查看详细说明（未静默丢弃规则）")
                                            .font(.caption2)
                                            .opacity(0.9)
                                    }
                                    Spacer()
                                }
                                .padding(10)
                                .foregroundStyle(Studio.warn)
                                .background(Studio.warnSoft, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                            }
                            .buttonStyle(.plain)
                        }

                        Divider().overlay(Studio.line)

                        HStack {
                            if let updatedAt = tunnel.activeProfile?.updatedAt {
                                Text("更新于 ")
                                    .font(.caption2)
                                    .foregroundStyle(Studio.faint)
                                + Text(updatedAt, style: .relative)
                                    .font(.caption2)
                                    .foregroundStyle(Studio.faint)
                            } else {
                                Text(tunnel.profileName == nil ? "等待导入" : "保存在本机")
                                    .font(.caption2)
                                    .foregroundStyle(Studio.faint)
                            }
                            Spacer()
                            Button {
                                showCompat = true
                            } label: {
                                Text("兼容检查")
                                    .font(.caption.weight(.medium))
                                    .padding(.horizontal, 10)
                                    .frame(minHeight: 32)
                                    .foregroundStyle(Studio.ink)
                                    .background(Studio.background, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                                    .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).stroke(Studio.line, lineWidth: 1))
                            }
                            .buttonStyle(.plain)

                            if let active = tunnel.activeProfile, active.source == .remote, let url = active.sourceURL {
                                Button {
                                    Task { await tunnel.importFromURL(url, name: active.name) }
                                } label: {
                                    HStack(spacing: 4) {
                                        if tunnel.isImportingRemote {
                                            ProgressView().controlSize(.mini)
                                        } else {
                                            Image(systemName: "arrow.clockwise").font(.caption2)
                                        }
                                        Text(tunnel.isImportingRemote ? "更新中" : "更新")
                                            .font(.caption.weight(.medium))
                                    }
                                    .padding(.horizontal, 10)
                                    .frame(minHeight: 32)
                                    .foregroundStyle(Studio.accent)
                                    .background(Studio.accentSoft, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                                }
                                .buttonStyle(.plain)
                                .disabled(locked || tunnel.isImportingRemote)
                            }
                        }
                    }
                    .padding(.vertical, 16)
                }
            }

            // Saved Profiles List
            if !tunnel.profiles.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    StudioSectionTitle(text: "全部配置", trailing: "\(tunnel.profiles.count)")
                    StudioCard(horizontalPadding: 6) {
                        VStack(spacing: 4) {
                            ForEach(tunnel.profiles) { item in
                                let isSelected = item.id == tunnel.activeProfile?.id
                                Button {
                                    if !isSelected {
                                        tunnel.activateProfile(item)
                                    }
                                } label: {
                                    HStack(spacing: 10) {
                                        VStack(alignment: .leading, spacing: 3) {
                                            Text(item.name)
                                                .font(.subheadline.weight(.medium))
                                                .foregroundStyle(Studio.ink)
                                                .lineLimit(1)
                                            Text("\(item.source.label) · \(item.format) · \(item.nodesCount) 个节点")
                                                .font(.caption)
                                                .foregroundStyle(Studio.secondary)
                                        }
                                        .frame(maxWidth: .infinity, alignment: .leading)

                                        Image(systemName: "checkmark")
                                            .font(.caption.weight(.bold))
                                            .foregroundStyle(Studio.accent)
                                            .opacity(isSelected ? 1 : 0)
                                    }
                                    .padding(.horizontal, 12)
                                    .padding(.vertical, 11)
                                    .frame(minHeight: 54)
                                    .background(
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .fill(isSelected ? Studio.accentSoft : Color.clear)
                                    )
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                                            .stroke(isSelected ? Studio.accentLine : Color.clear, lineWidth: 1)
                                    )
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .disabled(locked || tunnel.isImportingRemote)
                            }
                        }
                        .padding(.vertical, 6)
                    }
                }
            }

            // Import Actions
            VStack(alignment: .leading, spacing: 8) {
                StudioSectionTitle(text: "添加或替换配置")
                StudioCard {
                    Button {
                        showImportURL = true
                    } label: {
                        StudioRow(
                            title: "粘贴订阅链接或节点",
                            symbol: "link",
                            symbolColor: Studio.accent,
                            subtitle: "HTTPS 订阅、分享链接、Base64 或 Clash YAML",
                            chevron: true
                        )
                    }
                    .buttonStyle(.plain)
                    .disabled(locked || tunnel.isImportingRemote)

                    Divider().overlay(Studio.line)

                    Button(action: importFile) {
                        StudioRow(
                            title: "从「文件」App 导入",
                            symbol: "doc.badge.plus",
                            subtitle: "Clash YAML / sing-box JSON / Base64 · 最大 1 MB",
                            chevron: true
                        )
                    }
                    .buttonStyle(.plain)
                    .disabled(locked || tunnel.isImportingRemote)
                }

                if locked {
                    Text("当前已连接或正在切换状态，请先断开连接后再导入或切换配置。")
                        .font(.caption)
                        .foregroundStyle(Studio.secondary)
                        .padding(.horizontal, 2)
                }
            }

            // Direct Verification Disclosure (Preserves M1 Verification Workflow)
            StudioCard {
                DisclosureGroup(isExpanded: $directVerifyExpanded) {
                    VStack(alignment: .leading, spacing: 10) {
                        Divider().overlay(Studio.line)
                        Text("仅验证 iOS VPN 授权、路由和 DNS 接管，不提供代理访问能力。")
                            .font(.caption)
                            .foregroundStyle(Studio.secondary)
                            .lineSpacing(3)
                        Button {
                            tunnel.importConfiguration(
                                data: ConfigurationSnapshot.directExample,
                                name: "直连验证（不提供代理）",
                                source: .local
                            )
                        } label: {
                            Text("使用直连验证配置")
                                .font(.subheadline.weight(.medium))
                                .padding(.horizontal, 14)
                                .frame(minHeight: 40)
                                .foregroundStyle(Studio.accent)
                                .background(Studio.background, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).stroke(Studio.lineStrong, lineWidth: 1))
                        }
                        .buttonStyle(.plain)
                        .disabled(locked || tunnel.isImportingRemote)
                    }
                    .padding(.bottom, 14)
                } label: {
                    Text("隧道基础验证")
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(Studio.ink)
                        .padding(.vertical, 14)
                }
            }

            HStack {
                Text("本地保存 · 排除云端备份")
                Spacer()
                Text("不会上传配置文件")
            }
            .font(.caption2)
            .foregroundStyle(Studio.faint)
            .padding(.horizontal, 2)
        }
        .navigationTitle("配置")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    showImportURL = true
                } label: {
                    Image(systemName: "plus")
                }
                .disabled(locked || tunnel.isImportingRemote)
                .accessibilityLabel("导入订阅或配置")
            }
        }
        .sheet(isPresented: $showImportURL) {
            ImportURLSheet(tunnel: tunnel)
        }
        .sheet(isPresented: $showCompat) {
            CompatibilitySheet(tunnel: tunnel)
        }
    }
}
