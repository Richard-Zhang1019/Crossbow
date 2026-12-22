import SwiftUI

struct ProxiesView: View {
    enum NodeFilter: String, CaseIterable, Identifiable {
        case all
        case available
        var id: String { rawValue }
        var title: String { self == .all ? "全部" : "可用" }
    }

    @ObservedObject var tunnel: TunnelManager
    let showProfiles: () -> Void

    @State private var searchText = ""
    @State private var filter: NodeFilter = .all
    @State private var showSiteCheck = false

    private var currentGroup: ProxyGroup? {
        tunnel.activeGroup
    }

    private var groupNodes: [ProxyNode] {
        let baseNodes: [ProxyNode]
        if let group = currentGroup, !group.memberTags.isEmpty {
            let tagSet = Set(group.memberTags)
            let matched = tunnel.nodes.filter { tagSet.contains($0.id) }
            baseNodes = matched.isEmpty ? tunnel.nodes : matched
        } else {
            baseNodes = tunnel.nodes
        }

        return baseNodes.filter { node in
            if filter == .available && !node.probe.isAvailable {
                return false
            }
            let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            if query.isEmpty { return true }
            return node.displayName.lowercased().contains(query)
                || node.region.lowercased().contains(query)
                || node.protocolType.lowercased().contains(query)
        }
    }

    var body: some View {
        StudioPage {
            if tunnel.nodes.isEmpty {
                emptyState
            } else {
                // Policy Group Horizontal Selector
                if tunnel.groups.count > 1 {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) {
                            ForEach(tunnel.groups) { group in
                                let active = group.id == currentGroup?.id
                                Button {
                                    tunnel.activeGroupID = group.id
                                } label: {
                                    Text(group.name)
                                        .font(.caption.weight(.medium))
                                        .padding(.horizontal, 14)
                                        .frame(minHeight: 36)
                                        .foregroundStyle(active ? Studio.accent : Studio.secondary)
                                        .background(active ? Studio.accentSoft : Studio.surface, in: Capsule())
                                        .overlay(Capsule().stroke(active ? Studio.accentLine : Studio.line, lineWidth: 1))
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                }

                // Search & Availability Filter
                HStack(spacing: 8) {
                    HStack(spacing: 8) {
                        Image(systemName: "magnifyingglass")
                            .font(.subheadline)
                            .foregroundStyle(Studio.faint)
                        TextField("搜索地区、节点或协议", text: $searchText)
                            .font(.subheadline)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                        if !searchText.isEmpty {
                            Button {
                                searchText = ""
                            } label: {
                                Image(systemName: "xmark.circle.fill")
                                    .foregroundStyle(Studio.faint)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.horizontal, 12)
                    .frame(minHeight: 40)
                    .background(Studio.surface, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 11, style: .continuous).stroke(Studio.line, lineWidth: 1))

                    StudioSegmentedControl(
                        options: NodeFilter.allCases,
                        selection: $filter,
                        label: \.title
                    )
                    .frame(width: 108)
                }

                // Pinned First Row: Auto Select (Selector) or URLTest Info Banner
                if let group = currentGroup {
                    if group.isSelectable {
                        let isAutoSelected = tunnel.isAutoSelection(group.selectedTag, in: group)
                        let groupFastest = tunnel.fastestNode(in: group)
                        StudioCard(horizontalPadding: 6) {
                            Button {
                                tunnel.selectNode("auto", in: group.id)
                            } label: {
                                HStack(spacing: 12) {
                                    VStack(alignment: .leading, spacing: 4) {
                                        HStack(spacing: 6) {
                                            Image(systemName: "sparkles")
                                                .font(.subheadline)
                                                .foregroundStyle(Studio.accent)
                                            Text("自动选择")
                                                .font(.subheadline.weight(.semibold))
                                                .foregroundStyle(Studio.ink)
                                            Text("URLTest")
                                                .font(.caption2.weight(.medium))
                                                .padding(.horizontal, 6)
                                                .padding(.vertical, 2)
                                                .background(Studio.raised, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                                                .foregroundStyle(Studio.secondary)
                                        }
                                        Text(groupFastest.map { "当前最快：\($0.formattedTitle)" } ?? "点击右上角测速以选取最低可用延迟")
                                            .font(.caption)
                                            .foregroundStyle(Studio.secondary)
                                            .lineLimit(1)
                                    }
                                    .frame(maxWidth: .infinity, alignment: .leading)

                                    if let fastest = groupFastest, let ms = fastest.probe.latencyMs {
                                        Text("\(ms) ms")
                                            .font(.caption.weight(.medium))
                                            .monospacedDigit()
                                            .foregroundStyle(ms < 120 ? Studio.success : Studio.warn)
                                    } else {
                                        Text("—")
                                            .font(.caption)
                                            .foregroundStyle(Studio.faint)
                                    }

                                    Image(systemName: "checkmark")
                                        .font(.caption.weight(.bold))
                                        .foregroundStyle(Studio.accent)
                                        .opacity(isAutoSelected ? 1 : 0)
                                        .frame(width: 18)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 12)
                                .frame(minHeight: 56)
                                .background(
                                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                                        .fill(isAutoSelected ? Studio.accentSoft : Color.clear)
                                )
                                .overlay(
                                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                                        .stroke(isAutoSelected ? Studio.accentLine : Color.clear, lineWidth: 1)
                                )
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .padding(.vertical, 6)
                        }
                    } else {
                        StudioCard {
                            HStack(alignment: .top, spacing: 10) {
                                Image(systemName: "sparkles")
                                    .font(.subheadline)
                                    .foregroundStyle(Studio.accent)
                                    .padding(.top, 2)
                                VStack(alignment: .leading, spacing: 3) {
                                    Text("URLTest 自动策略组")
                                        .font(.subheadline.weight(.semibold))
                                        .foregroundStyle(Studio.ink)
                                    Text("由内核 URLTest 自动测速择优，节点列表仅供查看与单节点测速。")
                                        .font(.caption)
                                        .foregroundStyle(Studio.secondary)
                                }
                                Spacer()
                            }
                            .padding(.vertical, 14)
                        }
                    }
                }

                // Region Grouped Nodes
                let regions = ConfigurationInspector.orderedRegions(for: groupNodes)
                if regions.isEmpty {
                    StudioCard {
                        VStack(spacing: 6) {
                            Text("没有匹配的节点")
                                .font(.subheadline.weight(.medium))
                            Text("尝试清空搜索关键词，或将筛选切换为「全部」。")
                                .font(.caption)
                                .foregroundStyle(Studio.secondary)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 28)
                    }
                } else {
                    ForEach(regions, id: \.self) { region in
                        let items = groupNodes.filter { $0.region == region }
                        VStack(alignment: .leading, spacing: 8) {
                            StudioSectionTitle(text: region, trailing: "\(items.count) 个节点")
                            StudioCard(horizontalPadding: 6) {
                                VStack(spacing: 4) {
                                    ForEach(items) { node in
                                        nodeRow(node)
                                    }
                                }
                                .padding(.vertical, 6)
                            }
                        }
                    }
                }
            }
        }
        .navigationTitle("代理")
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button {
                    showSiteCheck = true
                } label: {
                    Image(systemName: "globe")
                        .foregroundStyle(Studio.ink)
                }
                .accessibilityLabel("站点连通性探测")

                Button {
                    tunnel.toggleLatencyTestAll()
                } label: {
                    if tunnel.isTestingAll {
                        HStack(spacing: 4) {
                            ProgressView().controlSize(.mini)
                            Text("取消").font(.subheadline.weight(.medium))
                        }
                        .foregroundStyle(Studio.error)
                    } else {
                        Label("测速", systemImage: "bolt.fill")
                            .font(.subheadline.weight(.medium))
                    }
                }
                .disabled(tunnel.nodes.isEmpty)
            }
        }
        .sheet(isPresented: $showSiteCheck) {
            SiteCheckSheet(tunnel: tunnel)
        }
    }

    private func nodeRow(_ node: ProxyNode) -> some View {
        let isSelectable = currentGroup?.isSelectable ?? false
        let isSelected = isSelectable && currentGroup?.selectedTag == node.id
        return HStack(spacing: 10) {
            Group {
                if isSelectable {
                    Button {
                        if let groupID = currentGroup?.id {
                            tunnel.selectNode(node.id, in: groupID)
                        }
                    } label: {
                        nodeRowLabel(node)
                    }
                    .buttonStyle(.plain)
                } else {
                    nodeRowLabel(node)
                }
            }

            Button {
                tunnel.testSingleNode(node.id)
            } label: {
                latencyView(for: node.probe)
                    .frame(minWidth: 54, minHeight: 36, alignment: .trailing)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("测试 \(node.displayName) 延迟")

            if isSelectable {
                Image(systemName: "checkmark")
                    .font(.caption.weight(.bold))
                    .foregroundStyle(Studio.accent)
                    .opacity(isSelected ? 1 : 0)
                    .frame(width: 18)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(minHeight: 54)
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(isSelected ? Studio.accentSoft : Color.clear)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .stroke(isSelected ? Studio.accentLine : Color.clear, lineWidth: 1)
        )
    }

    private func nodeRowLabel(_ node: ProxyNode) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(node.formattedTitle)
                .font(.subheadline.weight(.medium))
                .foregroundStyle(Studio.ink)
                .fixedSize(horizontal: false, vertical: true)
            Text(node.protocolType)
                .font(.caption2.weight(.medium))
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(Studio.raised, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                .foregroundStyle(Studio.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private func latencyView(for probe: NodeProbeState) -> some View {
        switch probe {
        case .untested:
            Text("—")
                .font(.caption)
                .foregroundStyle(Studio.faint)
        case .testing:
            HStack(spacing: 4) {
                ProgressView().controlSize(.mini)
                Text("测速中").font(.caption2).foregroundStyle(Studio.secondary)
            }
        case .ok(let ms):
            Text("\(ms) ms")
                .font(.caption.weight(.medium))
                .monospacedDigit()
                .foregroundStyle(ms < 120 ? Studio.success : ms < 220 ? Studio.warn : Studio.error)
        case .timeout:
            Text("超时")
                .font(.caption.weight(.medium))
                .foregroundStyle(Studio.error)
        }
    }

    private var emptyState: some View {
        StudioCard {
            VStack(spacing: 12) {
                Image(systemName: "globe")
                    .font(.largeTitle)
                    .foregroundStyle(Studio.secondary)
                Text(tunnel.profileName == nil ? "尚未导入代理配置" : "当前配置不含代理节点")
                    .font(.headline)
                Text("导入包含 VLESS、Hysteria 2、Trojan 或 Shadowsocks 出站的 sing-box JSON 后，可在此按地区选择节点并测速。")
                    .font(.caption)
                    .foregroundStyle(Studio.secondary)
                    .multilineTextAlignment(.center)
                    .lineSpacing(3)
                Button(action: showProfiles) {
                    Text("前往配置页")
                        .font(.subheadline.weight(.medium))
                        .padding(.horizontal, 18)
                        .frame(minHeight: 42)
                        .foregroundStyle(Studio.onPrimary)
                        .background(Studio.primary, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                }
                .buttonStyle(.plain)
                .padding(.top, 4)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 32)
        }
    }
}
