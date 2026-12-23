import Foundation

enum RoutingMode: String, CaseIterable, Codable, Identifiable {
    case direct
    case rule
    case global

    var id: String { rawValue }

    var title: String {
        switch self {
        case .direct: return "直连"
        case .rule: return "规则"
        case .global: return "全局"
        }
    }

    var pathLabel: String {
        switch self {
        case .direct: return "直连模式"
        case .rule: return "规则分流"
        case .global: return "全局代理"
        }
    }
}

enum NodeProbeState: Equatable {
    case untested
    case testing
    case ok(Int)
    case timeout

    var latencyMs: Int? {
        if case .ok(let ms) = self, ms > 0 { return ms }
        return nil
    }

    var isAvailable: Bool {
        if case .ok(let ms) = self, ms > 0 { return true }
        return false
    }
}

struct ProxyNode: Identifiable, Equatable {
    let id: String
    let rawName: String
    let flag: String
    let displayName: String
    let region: String
    let protocolType: String
    let serverHost: String?
    let serverPort: Int?
    var probe: NodeProbeState = .untested

    var formattedTitle: String {
        "\(flag) | \(displayName)"
    }
}

struct TunnelOptions: Equatable, Codable {
    var ipv6Enabled: Bool
    var bypassLan: Bool

    static func load(from defaults: UserDefaults = .standard) -> TunnelOptions {
        TunnelOptions(
            ipv6Enabled: defaults.object(forKey: "cb.opt.ipv6") as? Bool ?? true,
            bypassLan: defaults.object(forKey: "cb.opt.bypassLan") as? Bool ?? true
        )
    }

    func save(to defaults: UserDefaults = .standard) {
        defaults.set(ipv6Enabled, forKey: "cb.opt.ipv6")
        defaults.set(bypassLan, forKey: "cb.opt.bypassLan")
    }
}

enum DNSInspectionMode: Equatable {
    case fakeip
    case custom
    case none

    var label: String {
        switch self {
        case .fakeip: return "FakeIP"
        case .custom: return "配置 DNS"
        case .none: return "未配置"
        }
    }
}

struct ActiveRoutingState: Codable, Equatable {
    var baseRevision: UUID
    var mode: RoutingMode
    var groupSelections: [String: String]
    var activeProfileID: UUID?
}

struct ProxyGroup: Identifiable, Equatable {
    let id: String
    let name: String
    let type: String
    let memberTags: [String]
    var selectedTag: String

    var isSelectable: Bool { type == "Selector" }
}

enum ProfileSourceKind: String, Codable {
    case local
    case remote

    var label: String {
        switch self {
        case .local: return "本地配置"
        case .remote: return "远程订阅"
        }
    }
}

struct SavedProfileRecord: Identifiable, Codable, Equatable {
    let id: UUID
    var name: String
    var source: ProfileSourceKind
    var format: String
    var nodesCount: Int
    var updatedAt: Date
    var sourceURL: String?
    var compatWarnings: [String]
    var fileName: String
}

struct SiteCheckResult: Identifiable, Equatable {
    enum State: Equatable {
        case idle
        case testing
        case reachable(code: Int, ms: Int)
        case restricted(code: Int, ms: Int)
        case failed(String)
    }

    let id: String
    let name: String
    let host: String
    let urlString: String
    var state: State = .idle
}

struct DiagnosticStep: Identifiable, Equatable {
    enum Status: Equatable {
        case ok
        case warn
        case error
    }

    let step: Int
    let title: String
    let detail: String
    let status: Status

    var id: Int { step }
}

struct ParsedConfigurationView {
    let groups: [ProxyGroup]
    let nodes: [ProxyNode]
    let compatWarnings: [String]
    let routeMode: RoutingMode
    let dnsMode: DNSInspectionMode
}

enum ConfigurationInspector {
    private static let regionOrder = ["香港", "日本", "新加坡", "台湾", "韩国", "美国", "欧洲", "其他"]

    static func orderedRegions(for nodes: [ProxyNode]) -> [String] {
        let present = Set(nodes.map(\.region))
        let ordered = regionOrder.filter { present.contains($0) }
        let extras = present.subtracting(regionOrder).sorted()
        return ordered + extras
    }

    static func inspect(snapshot: ConfigurationSnapshot) -> ParsedConfigurationView {
        guard let data = snapshot.config.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rawOutbounds = object["outbounds"] as? [[String: Any]] else {
            return ParsedConfigurationView(groups: [], nodes: [], compatWarnings: [], routeMode: .rule, dnsMode: .none)
        }

        let builtInTypes: Set<String> = ["direct", "block", "dns", "selector", "urltest"]
        var nodes: [ProxyNode] = []
        var groups: [ProxyGroup] = []
        var seenNodeTags: Set<String> = []
        var seenGroupTags: Set<String> = []
        var directTags: Set<String> = []

        for item in rawOutbounds {
            guard let tag = item["tag"] as? String, !tag.isEmpty,
                  let type = (item["type"] as? String)?.lowercased() else { continue }

            if type == "direct" {
                directTags.insert(tag.lowercased())
            }

            if type == "selector" || type == "urltest" {
                guard seenGroupTags.insert(tag).inserted else { continue }
                let members = item["outbounds"] as? [String] ?? []
                let defaultTag = (item["default"] as? String) ?? members.first ?? ""
                groups.append(ProxyGroup(
                    id: tag,
                    name: tag,
                    type: type == "urltest" ? "URLTest" : "Selector",
                    memberTags: members,
                    selectedTag: defaultTag
                ))
            } else if !builtInTypes.contains(type) {
                guard seenNodeTags.insert(tag).inserted else { continue }
                let parsed = parseRegionAndFlag(from: tag)
                let host = item["server"] as? String
                let port = item["server_port"] as? Int
                nodes.append(ProxyNode(
                    id: tag,
                    rawName: tag,
                    flag: parsed.flag,
                    displayName: parsed.cleanName,
                    region: parsed.region,
                    protocolType: prettyProtocol(type),
                    serverHost: host,
                    serverPort: port,
                    probe: .untested
                ))
            }
        }

        if groups.isEmpty && !nodes.isEmpty {
            let routeFinal = (object["route"] as? [String: Any])?["final"] as? String
            let defaultNode = nodes.first(where: { $0.id == routeFinal })?.id ?? nodes[0].id
            groups.append(ProxyGroup(
                id: "proxy",
                name: "节点选择",
                type: "Selector",
                memberTags: nodes.map(\.id),
                selectedTag: defaultNode
            ))
        }

        let routeMode = detectRouteMode(
            from: object,
            proxyTags: Set(nodes.map(\.id) + groups.map(\.id)),
            directTags: directTags
        )
        let dnsMode = detectDNSMode(from: object)
        return ParsedConfigurationView(
            groups: groups,
            nodes: nodes,
            compatWarnings: [],
            routeMode: routeMode,
            dnsMode: dnsMode
        )
    }

    static func rewriteRoute(
        from baseSnapshot: ConfigurationSnapshot,
        mode: RoutingMode,
        groupSelections: [String: String],
        primaryGroupID: String?,
        fastestTagByGroup: [String: String] = [:],
        ipv6Enabled: Bool = true,
        bypassLan: Bool = true
    ) throws -> ConfigurationSnapshot {
        guard let data = baseSnapshot.config.data(using: .utf8),
              var object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw ConfigurationError(message: "无法解析当前配置内容。")
        }

        var route = object["route"] as? [String: Any] ?? [:]
        let originalRules = route["rules"] as? [[String: Any]] ?? []
        var outbounds = object["outbounds"] as? [[String: Any]] ?? []

        // Ensure a direct outbound exists when switching to direct mode.
        let directTag = outbounds.first(where: { ($0["type"] as? String)?.lowercased() == "direct" })?["tag"] as? String ?? "direct"
        if !outbounds.contains(where: { ($0["type"] as? String)?.lowercased() == "direct" }) {
            outbounds.append(["type": "direct", "tag": directTag])
        }

        let urltestTags = Set(outbounds.compactMap { item -> String? in
            guard (item["type"] as? String)?.lowercased() == "urltest" else { return nil }
            return item["tag"] as? String
        })
        let proxyOutboundTags = Set(outbounds.compactMap { item -> String? in
            let type = (item["type"] as? String)?.lowercased() ?? ""
            guard !["direct", "block", "dns", "selector", "urltest"].contains(type) else { return nil }
            return item["tag"] as? String
        })
        let allOutboundTags = Set(outbounds.compactMap { $0["tag"] as? String })

        var selectorIndices: [String: Int] = [:]
        var selectorOrder: [String] = []
        for idx in outbounds.indices {
            guard (outbounds[idx]["type"] as? String)?.lowercased() == "selector",
                  let groupTag = outbounds[idx]["tag"] as? String, !groupTag.isEmpty else {
                continue
            }
            selectorIndices[groupTag] = idx
            selectorOrder.append(groupTag)

            let members = outbounds[idx]["outbounds"] as? [String] ?? []
            if let selection = groupSelections[groupTag], !selection.isEmpty {
                if selection == "auto" {
                    if let urltestMember = members.first(where: { urltestTags.contains($0) }) {
                        outbounds[idx]["default"] = urltestMember
                    } else if let fastest = fastestTagByGroup[groupTag], members.contains(fastest) {
                        outbounds[idx]["default"] = fastest
                    }
                } else if members.contains(selection) {
                    outbounds[idx]["default"] = selection
                }
            }
        }

        let dnsRules = originalRules.filter {
            ($0["protocol"] as? String) == "dns" || ($0["action"] as? String) == "hijack-dns"
        }

        let directTagSet = Set(outbounds.compactMap { item -> String? in
            guard (item["type"] as? String)?.lowercased() == "direct" else { return nil }
            return (item["tag"] as? String)?.lowercased()
        })
        let hasRealSelectors = !selectorOrder.isEmpty

        let primaryTarget: String?
        if hasRealSelectors {
            if let primaryGroupID, selectorIndices[primaryGroupID] != nil {
                primaryTarget = primaryGroupID
            } else {
                primaryTarget = selectorOrder.first
            }
        } else {
            let syntheticKey = primaryGroupID ?? "proxy"
            if let selection = groupSelections[syntheticKey], !selection.isEmpty {
                if selection == "auto" {
                    primaryTarget = fastestTagByGroup[syntheticKey]
                        ?? outbounds.first(where: {
                            guard let tag = $0["tag"] as? String else { return false }
                            return proxyOutboundTags.contains(tag)
                        })?["tag"] as? String
                } else if proxyOutboundTags.contains(selection) {
                    primaryTarget = selection
                } else {
                    primaryTarget = outbounds.first(where: {
                        guard let tag = $0["tag"] as? String else { return false }
                        return proxyOutboundTags.contains(tag)
                    })?["tag"] as? String
                }
            } else {
                primaryTarget = outbounds.first(where: {
                    guard let tag = $0["tag"] as? String else { return false }
                    return proxyOutboundTags.contains(tag)
                })?["tag"] as? String
            }
        }

        switch mode {
        case .direct:
            route["rules"] = dnsRules
            route["final"] = directTag
        case .global:
            route["rules"] = dnsRules
            route["final"] = primaryTarget ?? directTag
        case .rule:
            route["rules"] = originalRules
            let existingFinal = route["final"] as? String
            let existingFinalIsValid = existingFinal.map { allOutboundTags.contains($0) } ?? false
            let existingFinalIsDirect = existingFinal.map { directTagSet.contains($0.lowercased()) } ?? false
            if !hasRealSelectors, let primaryTarget {
                route["final"] = primaryTarget
            } else if (!existingFinalIsValid || existingFinalIsDirect), let primaryTarget {
                route["final"] = primaryTarget
            }
        }

        object["outbounds"] = outbounds
        object["route"] = route
        let encoded = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        return try ConfigurationSnapshot(
            name: baseSnapshot.name,
            data: encoded,
            ipv6Enabled: ipv6Enabled,
            bypassLan: bypassLan,
            sourceFormatOverride: baseSnapshot.sourceFormat,
            inheritedWarnings: baseSnapshot.compatWarnings
        )
    }

    private static func detectRouteMode(from object: [String: Any], proxyTags: Set<String>, directTags: Set<String>) -> RoutingMode {
        guard let route = object["route"] as? [String: Any] else { return .rule }
        let finalTag = (route["final"] as? String)?.lowercased() ?? ""
        if !finalTag.isEmpty && (directTags.contains(finalTag) || finalTag == "direct") {
            return .direct
        }
        let rules = route["rules"] as? [[String: Any]] ?? []
        let nonDnsRules = rules.filter {
            ($0["protocol"] as? String) != "dns" && ($0["action"] as? String) != "hijack-dns"
        }
        if nonDnsRules.isEmpty && !proxyTags.isEmpty {
            return .global
        }
        return .rule
    }

    private static func detectDNSMode(from object: [String: Any]) -> DNSInspectionMode {
        guard let dns = object["dns"] as? [String: Any] else { return .none }
        if let fakeip = dns["fakeip"] as? [String: Any], (fakeip["enabled"] as? Bool) == true {
            return .fakeip
        }
        let servers = dns["servers"] as? [[String: Any]] ?? []
        if servers.contains(where: { ($0["type"] as? String)?.lowercased() == "fakeip" }) {
            return .fakeip
        }
        return servers.isEmpty ? .none : .custom
    }

    private static func prettyProtocol(_ raw: String) -> String {
        switch raw {
        case "hysteria2", "hy2": return "Hysteria 2"
        case "vless": return "VLESS"
        case "vmess": return "VMess"
        case "trojan": return "Trojan"
        case "shadowsocks", "ss": return "Shadowsocks"
        case "anytls": return "AnyTLS"
        case "tuic": return "TUIC"
        case "wireguard": return "WireGuard"
        case "socks": return "SOCKS5"
        case "http": return "HTTP"
        default: return raw.uppercased()
        }
    }

    private static func parseRegionAndFlag(from tag: String) -> (flag: String, region: String, cleanName: String) {
        let lower = tag.lowercased()
        let cleaned = tag
            .replacingOccurrences(of: "|", with: " ")
            .trimmingCharacters(in: .whitespacesAndNewlines)

        let rules: [(substrings: [String], codes: [String], flag: String, region: String)] = [
            (["香港", "🇭🇰", "hong kong", "hongkong"], ["hk"], "🇭🇰", "香港"),
            (["日本", "东京", "大阪", "🇯🇵", "japan", "tokyo", "osaka"], ["jp"], "🇯🇵", "日本"),
            (["新加坡", "狮城", "🇸🇬", "singapore"], ["sg"], "🇸🇬", "新加坡"),
            (["台湾", "台北", "🇹🇼", "taiwan", "taipei"], ["tw"], "🇹🇼", "台湾"),
            (["韩国", "首尔", "🇰🇷", "korea", "seoul"], ["kr"], "🇰🇷", "韩国"),
            (["美国", "洛杉矶", "圣何塞", "西雅图", "美西", "美东", "🇺🇸", "united states", "san jose", "los angeles"], ["us", "usa"], "🇺🇸", "美国"),
            (["德国", "法兰克福", "🇩🇪", "germany", "frankfurt"], ["de"], "🇩🇪", "欧洲"),
            (["英国", "伦敦", "🇬🇧", "london"], ["uk", "gb"], "🇬🇧", "欧洲"),
            (["法国", "巴黎", "🇫🇷", "france"], ["fr"], "🇫🇷", "欧洲"),
            (["荷兰", "🇳🇱", "netherlands"], ["nl"], "🇳🇱", "欧洲")
        ]

        for entry in rules {
            let matchedSubstring = entry.substrings.contains { lower.contains($0) }
            let matchedCode = entry.codes.contains { containsASCIICode($0, in: lower) }
            if matchedSubstring || matchedCode {
                let withoutFlag = cleaned.replacingOccurrences(of: entry.flag, with: "").trimmingCharacters(in: .whitespacesAndNewlines)
                return (entry.flag, entry.region, withoutFlag.isEmpty ? tag : withoutFlag)
            }
        }
        return ("🌐", "其他", cleaned.isEmpty ? tag : cleaned)
    }

    private static func containsASCIICode(_ code: String, in text: String) -> Bool {
        var searchStart = text.startIndex
        while let range = text.range(of: code, range: searchStart..<text.endIndex) {
            let beforeOK: Bool
            if range.lowerBound == text.startIndex {
                beforeOK = true
            } else {
                let prev = text.unicodeScalars[text.unicodeScalars.index(before: range.lowerBound)]
                beforeOK = !isASCIILetter(prev)
            }
            let afterOK: Bool
            if range.upperBound == text.endIndex {
                afterOK = true
            } else {
                let next = text.unicodeScalars[range.upperBound]
                afterOK = !isASCIILetter(next)
            }
            if beforeOK && afterOK { return true }
            searchStart = range.upperBound
        }
        return false
    }

    private static func isASCIILetter(_ scalar: Unicode.Scalar) -> Bool {
        let v = scalar.value
        return (v >= 0x41 && v <= 0x5A) || (v >= 0x61 && v <= 0x7A)
    }
}

extension SharedFiles {
    private var profilesIndexURL: URL { root.appendingPathComponent("profiles-index.json") }
    private var profilesDirectoryURL: URL { root.appendingPathComponent("Profiles", isDirectory: true) }
    private var baseActiveURL: URL { root.appendingPathComponent("base-active.json") }
    private var routingStateURL: URL { root.appendingPathComponent("routing-state.json") }

    func listProfiles() -> [SavedProfileRecord] {
        guard let data = try? BoundedFileReader.read(url: profilesIndexURL, maxBytes: 524_288),
              let records = try? JSONDecoder().decode([SavedProfileRecord].self, from: data) else {
            return []
        }
        return records
    }

    func saveProfileSnapshot(_ snapshot: ConfigurationSnapshot, source: ProfileSourceKind, sourceURL: String? = nil, compatWarnings: [String] = []) throws -> SavedProfileRecord {
        try snapshot.validate()
        try FileManager.default.createDirectory(at: profilesDirectoryURL, withIntermediateDirectories: true)
        let parsed = ConfigurationInspector.inspect(snapshot: snapshot)
        var records = listProfiles()

        let record: SavedProfileRecord
        if let idx = records.firstIndex(where: { $0.name == snapshot.name && $0.source == source }) {
            var existing = records[idx]
            guard Self.isSafeProfileFileName(existing.fileName) else {
                throw ConfigurationError(message: "已保存的配置索引文件名无效。")
            }
            existing.format = snapshot.sourceFormat.rawValue
            existing.nodesCount = parsed.nodes.count
            existing.updatedAt = Date()
            existing.sourceURL = sourceURL ?? existing.sourceURL
            existing.compatWarnings = compatWarnings
            records[idx] = existing
            record = existing
        } else {
            let id = UUID()
            let fileName = "\(id.uuidString).json"
            record = SavedProfileRecord(
                id: id,
                name: snapshot.name,
                source: source,
                format: snapshot.sourceFormat.rawValue,
                nodesCount: parsed.nodes.count,
                updatedAt: Date(),
                sourceURL: sourceURL,
                compatWarnings: compatWarnings,
                fileName: fileName
            )
            records.insert(record, at: 0)
        }

        let payload = try JSONEncoder().encode(snapshot)
        try writeProtected(payload, to: profilesDirectoryURL.appendingPathComponent(record.fileName))
        try writeProtected(payload, to: baseActiveURL)
        try writeProtected(try JSONEncoder().encode(records), to: profilesIndexURL)
        try save(snapshot)
        return record
    }

    func activateProfile(_ record: SavedProfileRecord) throws -> ConfigurationSnapshot {
        guard Self.isSafeProfileFileName(record.fileName) else {
            throw ConfigurationError(message: "配置快照文件名无效。")
        }
        let url = profilesDirectoryURL.appendingPathComponent(record.fileName)
        let data = try BoundedFileReader.read(url: url, maxBytes: 2_097_152)
        var snapshot = try JSONDecoder().decode(ConfigurationSnapshot.self, from: data)
        if CoreVersion.legacySnapshotVersions.contains(snapshot.coreVersion) {
            snapshot.coreVersion = CoreVersion.singBox
        }
        try snapshot.validate()
        try saveBaseSnapshot(snapshot)
        try save(snapshot)
        return snapshot
    }

    func loadBaseSnapshot() -> ConfigurationSnapshot? {
        if FileManager.default.fileExists(atPath: baseActiveURL.path),
           let data = try? BoundedFileReader.read(url: baseActiveURL, maxBytes: 2_097_152),
           var snapshot = try? JSONDecoder().decode(ConfigurationSnapshot.self, from: data) {
            if CoreVersion.legacySnapshotVersions.contains(snapshot.coreVersion) {
                snapshot.coreVersion = CoreVersion.singBox
            }
            if (try? snapshot.validate()) != nil {
                return snapshot
            }
        }
        return try? load()
    }

    func saveBaseSnapshot(_ snapshot: ConfigurationSnapshot) throws {
        try snapshot.validate()
        try writeProtected(try JSONEncoder().encode(snapshot), to: baseActiveURL)
    }

    func loadRoutingState() -> ActiveRoutingState? {
        guard FileManager.default.fileExists(atPath: routingStateURL.path),
              let data = try? BoundedFileReader.read(url: routingStateURL, maxBytes: 262_144),
              let state = try? JSONDecoder().decode(ActiveRoutingState.self, from: data) else {
            return nil
        }
        return state
    }

    func saveRoutingState(_ state: ActiveRoutingState) throws {
        try writeProtected(try JSONEncoder().encode(state), to: routingStateURL)
    }

    static func isSafeProfileFileName(_ fileName: String) -> Bool {
        guard !fileName.isEmpty,
              !fileName.contains("/"),
              !fileName.contains("\\"),
              !fileName.contains("..") else {
            return false
        }
        return URL(fileURLWithPath: fileName).lastPathComponent == fileName
    }

    private func writeProtected(_ data: Data, to url: URL) throws {
        var options: Data.WritingOptions = [.atomic]
        #if os(iOS)
        options.insert(.completeFileProtectionUntilFirstUserAuthentication)
        #endif
        try data.write(to: url, options: options)
    }
}
