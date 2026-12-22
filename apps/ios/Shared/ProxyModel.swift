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

struct ProxyGroup: Identifiable, Equatable {
    let id: String
    let name: String
    let type: String
    let memberTags: [String]
    var selectedTag: String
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
            return ParsedConfigurationView(groups: [], nodes: [], compatWarnings: [], routeMode: .rule)
        }

        let builtInTypes: Set<String> = ["direct", "block", "dns", "selector", "urltest"]
        var nodes: [ProxyNode] = []
        var groups: [ProxyGroup] = []

        for item in rawOutbounds {
            guard let tag = item["tag"] as? String, !tag.isEmpty,
                  let type = (item["type"] as? String)?.lowercased() else { continue }

            if type == "selector" || type == "urltest" {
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

        let routeMode = detectRouteMode(from: object, proxyTags: Set(nodes.map(\.id) + groups.map(\.id)))
        return ParsedConfigurationView(groups: groups, nodes: nodes, compatWarnings: [], routeMode: routeMode)
    }

    static func rewriteRoute(in snapshot: ConfigurationSnapshot, mode: RoutingMode, selectedOutboundTag: String?) throws -> ConfigurationSnapshot {
        guard let data = snapshot.config.data(using: .utf8),
              var object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw ConfigurationError(message: "无法解析当前配置内容。")
        }

        var route = object["route"] as? [String: Any] ?? [:]
        var outbounds = object["outbounds"] as? [[String: Any]] ?? []

        // Ensure a direct outbound exists when switching to direct mode.
        let directTag = outbounds.first(where: { ($0["type"] as? String)?.lowercased() == "direct" })?["tag"] as? String ?? "direct"
        if !outbounds.contains(where: { ($0["type"] as? String)?.lowercased() == "direct" }) {
            outbounds.append(["type": "direct", "tag": directTag])
        }

        if let selectedOutboundTag, !selectedOutboundTag.isEmpty, selectedOutboundTag != "auto" {
            for idx in outbounds.indices {
                if (outbounds[idx]["type"] as? String)?.lowercased() == "selector" {
                    let members = outbounds[idx]["outbounds"] as? [String] ?? []
                    if members.contains(selectedOutboundTag) {
                        outbounds[idx]["default"] = selectedOutboundTag
                    }
                }
            }
        }

        switch mode {
        case .direct:
            route["final"] = directTag
        case .rule, .global:
            if let selectedOutboundTag, !selectedOutboundTag.isEmpty, selectedOutboundTag != "auto" {
                route["final"] = selectedOutboundTag
            } else if let firstSelector = outbounds.first(where: { ($0["type"] as? String)?.lowercased() == "selector" })?["tag"] as? String {
                route["final"] = firstSelector
            } else if let firstProxy = outbounds.first(where: {
                let t = ($0["type"] as? String)?.lowercased() ?? ""
                return !["direct", "block", "dns", "selector", "urltest"].contains(t)
            })?["tag"] as? String {
                route["final"] = firstProxy
            }
        }

        object["outbounds"] = outbounds
        object["route"] = route
        let encoded = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        return try ConfigurationSnapshot(name: snapshot.name, data: encoded)
    }

    private static func detectRouteMode(from object: [String: Any], proxyTags: Set<String>) -> RoutingMode {
        guard let route = object["route"] as? [String: Any] else { return .rule }
        let finalTag = (route["final"] as? String)?.lowercased() ?? ""
        if finalTag == "direct" {
            return .direct
        }
        let rules = route["rules"] as? [[String: Any]] ?? []
        let nonDnsRules = rules.filter { ($0["protocol"] as? String) != "dns" }
        if nonDnsRules.isEmpty && !proxyTags.isEmpty {
            return .global
        }
        return .rule
    }

    private static func prettyProtocol(_ raw: String) -> String {
        switch raw {
        case "hysteria2", "hy2": return "Hysteria 2"
        case "vless": return "VLESS"
        case "vmess": return "VMess"
        case "trojan": return "Trojan"
        case "shadowsocks", "ss": return "Shadowsocks"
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

        let rules: [(keys: [String], flag: String, region: String)] = [
            (["香港", "🇭🇰", "hk", "hong kong", "hongkong"], "🇭🇰", "香港"),
            (["日本", "东京", "大阪", "🇯🇵", "jp", "japan", "tokyo", "osaka"], "🇯🇵", "日本"),
            (["新加坡", "狮城", "🇸🇬", "sg", "singapore"], "🇸🇬", "新加坡"),
            (["台湾", "台北", "🇹🇼", "tw", "taiwan", "taipei"], "🇹🇼", "台湾"),
            (["韩国", "首尔", "🇰🇷", "kr", "korea", "seoul"], "🇰🇷", "韩国"),
            (["美国", "洛杉矶", "圣何塞", "西雅图", "美西", "美东", "🇺🇸", "us", "usa", "united states", "san jose", "los angeles"], "🇺🇸", "美国"),
            (["德国", "法兰克福", "🇩🇪", "de", "germany", "frankfurt"], "🇩🇪", "欧洲"),
            (["英国", "伦敦", "🇬🇧", "uk", "gb", "london"], "🇬🇧", "欧洲"),
            (["法国", "巴黎", "🇫🇷", "fr", "france"], "🇫🇷", "欧洲"),
            (["荷兰", "🇳🇱", "nl", "netherlands"], "🇳🇱", "欧洲")
        ]

        for entry in rules {
            if entry.keys.contains(where: { lower.contains($0) }) {
                let withoutFlag = cleaned.replacingOccurrences(of: entry.flag, with: "").trimmingCharacters(in: .whitespacesAndNewlines)
                return (entry.flag, entry.region, withoutFlag.isEmpty ? tag : withoutFlag)
            }
        }
        return ("🌐", "其他", cleaned.isEmpty ? tag : cleaned)
    }
}

extension SharedFiles {
    private var profilesIndexURL: URL { root.appendingPathComponent("profiles-index.json") }
    private var profilesDirectoryURL: URL { root.appendingPathComponent("Profiles", isDirectory: true) }

    func listProfiles() -> [SavedProfileRecord] {
        guard let data = try? BoundedFileReader.read(url: profilesIndexURL, maxBytes: 524_288),
              let records = try? JSONDecoder().decode([SavedProfileRecord].self, from: data) else {
            return []
        }
        return records
    }

    func saveProfileSnapshot(_ snapshot: ConfigurationSnapshot, source: ProfileSourceKind, sourceURL: String? = nil, compatWarnings: [String] = []) throws -> SavedProfileRecord {
        try FileManager.default.createDirectory(at: profilesDirectoryURL, withIntermediateDirectories: true)
        let parsed = ConfigurationInspector.inspect(snapshot: snapshot)
        var records = listProfiles()

        let record: SavedProfileRecord
        if let idx = records.firstIndex(where: { $0.name == snapshot.name && $0.source == source }) {
            var existing = records[idx]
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
                format: "sing-box JSON",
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
        try writeProtected(try JSONEncoder().encode(records), to: profilesIndexURL)
        try save(snapshot)
        return record
    }

    func activateProfile(_ record: SavedProfileRecord) throws -> ConfigurationSnapshot {
        let url = profilesDirectoryURL.appendingPathComponent(record.fileName)
        let data = try BoundedFileReader.read(url: url, maxBytes: 2_097_152)
        var snapshot = try JSONDecoder().decode(ConfigurationSnapshot.self, from: data)
        if CoreVersion.legacySnapshotVersions.contains(snapshot.coreVersion) {
            snapshot.coreVersion = CoreVersion.singBox
        }
        try save(snapshot)
        return snapshot
    }

    private func writeProtected(_ data: Data, to url: URL) throws {
        var options: Data.WritingOptions = [.atomic]
        #if os(iOS)
        options.insert(.completeFileProtectionUntilFirstUserAuthentication)
        #endif
        try data.write(to: url, options: options)
    }
}
