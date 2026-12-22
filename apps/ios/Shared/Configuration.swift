import Foundation
import CryptoKit

struct ConfigurationError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}
struct ConfigurationSnapshot: Codable {
    let schemaVersion: Int
    var coreVersion: String
    let revision: UUID
    let name: String
    let config: String
    let digest: String

    static func tunInbound(ipv6Enabled: Bool = true, bypassLan: Bool = false) -> [String: Any] {
        var addresses = ["172.19.0.1/30"]
        if ipv6Enabled {
            addresses.append("fdfe:dcba:9876::1/126")
        }
        var inbound: [String: Any] = [
            "type": "tun",
            "tag": "crossbow-tun",
            "address": addresses,
            "mtu": 1500,
            "auto_route": true,
            "strict_route": true,
            "stack": "gvisor"
        ]
        if bypassLan {
            var excluded = [
                "10.0.0.0/8",
                "100.64.0.0/10",
                "127.0.0.0/8",
                "169.254.0.0/16",
                "172.16.0.0/12",
                "192.168.0.0/16"
            ]
            if ipv6Enabled {
                excluded.append(contentsOf: ["fc00::/7", "fe80::/10"])
            }
            inbound["route_exclude_address"] = excluded
        }
        return inbound
    }

    init(name: String, data: Data, ipv6Enabled: Bool = true, bypassLan: Bool = false) throws {
        guard data.count <= 1_048_576 else { throw ConfigurationError(message: "配置超过 1 MB，请精简后导入。") }
        guard var object = try JSONSerialization.jsonObject(with: data) as? [String: Any],
              let outbounds = object["outbounds"] as? [[String: Any]], !outbounds.isEmpty else {
            throw ConfigurationError(message: "首个验证包需要包含 outbounds 的 sing-box JSON；Clash 订阅将在后续接入。")
        }
        let allowed: Set<String> = ["log", "dns", "inbounds", "outbounds", "route"]
        guard Set(object.keys).isSubset(of: allowed) else { throw ConfigurationError(message: "配置包含本验证包尚未支持的顶级字段。") }
        guard object["dns"] is [String: Any] else { throw ConfigurationError(message: "请提供完整的 DNS 配置。") }
        if let route = object["route"] as? [String: Any] {
            if let rules = route["rules"] { try Self.rejectProcessRules(rules) }
            if let ruleSets = route["rule_set"] as? [[String: Any]] {
                for set in ruleSets {
                    if let inlineRules = set["rules"] { try Self.rejectProcessRules(inlineRules) }
                }
            }
        }
        if let dns = object["dns"] as? [String: Any], let rules = dns["rules"] {
            try Self.rejectProcessRules(rules)
        }
        if let inbounds = object["inbounds"] as? [[String: Any]], inbounds.contains(where: { ($0["type"] as? String) != "tun" }) {
            throw ConfigurationError(message: "iOS 验证包不开放 HTTP/SOCKS 入站，请移除非 TUN inbounds。")
        }
        object["inbounds"] = [Self.tunInbound(ipv6Enabled: ipv6Enabled, bypassLan: bypassLan)]
        object["log"] = ["level": "info", "timestamp": true]
        var route = object["route"] as? [String: Any] ?? [:]
        var rules = route["rules"] as? [[String: Any]] ?? []
        let hasLeadingHijackDNS = rules.first.map {
            ($0["protocol"] as? String) == "dns" && ($0["action"] as? String) == "hijack-dns"
        } ?? false
        if !hasLeadingHijackDNS {
            rules.insert(["protocol": "dns", "action": "hijack-dns"], at: 0)
        }
        route["rules"] = rules
        route["auto_detect_interface"] = true
        object["route"] = route
        let rendered = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        self.schemaVersion = 1
        self.coreVersion = CoreVersion.singBox
        self.revision = UUID()
        self.name = String(name.prefix(80))
        self.config = String(decoding: rendered, as: UTF8.self)
        self.digest = Self.hash(rendered)
    }
    func validate() throws {
        guard schemaVersion == 1, coreVersion == CoreVersion.singBox, config.utf8.count <= 1_048_576,
              digest == Self.hash(Data(config.utf8)) else { throw ConfigurationError(message: "配置快照校验失败，请重新导入。") }
    }
    private static func hash(_ data: Data) -> String { SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined() }
    private static func rejectProcessRules(_ value: Any) throws {
        let blocked: Set<String> = ["process_name", "process_path", "process_path_regex", "package_name", "user", "user_id"]
        if let dict = value as? [String: Any] {
            if !Set(dict.keys).isDisjoint(with: blocked) { throw ConfigurationError(message: "普通 iOS 环境不支持此配置中的进程或应用匹配规则。") }
            for value in dict.values { try rejectProcessRules(value) }
        } else if let list = value as? [Any] { for value in list { try rejectProcessRules(value) } }
    }
    static let directExample = Data(#"{"dns":{"servers":[{"type":"udp","tag":"local","server":"223.5.5.5"}],"final":"local"},"outbounds":[{"type":"direct","tag":"direct"}],"route":{"final":"direct"}}"#.utf8)
}

enum TunnelStopKind: Equatable {
    case userInitiated
    case externalSystem
    case failure
    case unknown
}

enum BoundedFileReader {
    static func read(url: URL, maxBytes: Int) throws -> Data {
        guard maxBytes >= 0 else {
            throw ConfigurationError(message: "配置文件过大。")
        }
        if let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size > maxBytes {
            throw ConfigurationError(message: "配置文件过大。")
        }
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        var data = Data()
        let chunkSize = 65_536
        while data.count <= maxBytes {
            let remaining = maxBytes + 1 - data.count
            guard let chunk = try handle.read(upToCount: min(chunkSize, remaining)), !chunk.isEmpty else {
                break
            }
            data.append(chunk)
        }
        guard data.count <= maxBytes else {
            throw ConfigurationError(message: "配置文件过大。")
        }
        return data
    }
}

struct SharedFiles {
    let root: URL
    init(root: URL) throws {
        self.root = root
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        var resource = URLResourceValues(); resource.isExcludedFromBackup = true
        var url = root; try url.setResourceValues(resource)
        #if os(iOS)
        try FileManager.default.setAttributes([.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication], ofItemAtPath: root.path)
        #endif
    }
    static func appGroup() throws -> SharedFiles {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "CrossbowAppGroup") as? String,
              let url = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else {
            throw ConfigurationError(message: "App Group 不可用，请检查签名权限。")
        }
        return try inAppGroupContainer(url)
    }
    static func inAppGroupContainer(_ container: URL) throws -> SharedFiles {
        // Keep persistent data in the standard shared Library directory. Device
        // development tools only expose Library/Documents/tmp, never the root.
        let files = try SharedFiles(root: container.appendingPathComponent("Library/Application Support/Crossbow/Tunnel", isDirectory: true))
        let legacyRoot = container.appendingPathComponent("Tunnel", isDirectory: true)
        let legacySnapshot = legacyRoot.appendingPathComponent("active.json")
        if !FileManager.default.fileExists(atPath: files.root.appendingPathComponent("active.json").path),
           FileManager.default.fileExists(atPath: legacySnapshot.path) {
            let legacy = try SharedFiles(root: legacyRoot)
            // Validate before migrating; a failed write leaves the old copy intact.
            try files.save(legacy.load())
        }
        if FileManager.default.fileExists(atPath: legacySnapshot.path) {
            _ = try files.load()
            do { try FileManager.default.removeItem(at: legacySnapshot) }
            catch CocoaError.fileNoSuchFile { /* Another process completed the same migration. */ }
        }
        return files
    }
    func save(_ snapshot: ConfigurationSnapshot) throws {
        try snapshot.validate()
        try write(try JSONEncoder().encode(snapshot), file: "active.json")
    }
    func load() throws -> ConfigurationSnapshot {
        let url = root.appendingPathComponent("active.json")
        guard FileManager.default.fileExists(atPath: url.path) else {
            throw ConfigurationError(message: "请先在配置页导入 sing-box JSON，或使用直连验证配置。")
        }
        let data = try BoundedFileReader.read(url: url, maxBytes: 2_097_152)
        var value = try JSONDecoder().decode(ConfigurationSnapshot.self, from: data)
        if CoreVersion.legacySnapshotVersions.contains(value.coreVersion) {
            value.coreVersion = CoreVersion.singBox
            try save(value)
        }
        try value.validate(); return value
    }
    func record(code: String) {
        // Only fixed diagnostic codes cross processes; no raw core errors/config.
        let text = "\(ISO8601DateFormatter().string(from: Date())) \(code)"
        try? write(Data(text.utf8), file: "last-status.txt")
    }
    func status() -> String { (try? String(contentsOf: root.appendingPathComponent("last-status.txt"), encoding: .utf8)) ?? "暂无隧道运行记录" }
    func lastStopKind() -> TunnelStopKind { Self.stopKind(from: status()) }
    static func stopKind(from record: String) -> TunnelStopKind {
        guard let code = record.split(whereSeparator: { $0.isWhitespace }).last.map(String.init) else {
            return .unknown
        }
        switch code {
        case "STOPPED_USER_INITIATED", "STOPPED_1":
            return .userInitiated
        case "STOPPED_CONFIG_DISABLED", "STOPPED_CONFIG_REMOVED", "STOPPED_PROVIDER_DISABLED",
             "STOPPED_SUPERCEDED", "STOPPED_APP_UPDATE", "STOPPED_SLEEP",
             "STOPPED_5", "STOPPED_9", "STOPPED_10", "STOPPED_11", "STOPPED_15", "STOPPED_16":
            return .externalSystem
        case "STOPPED_2", "STOPPED_3", "STOPPED_4", "STOPPED_7", "STOPPED_14":
            return .failure
        default:
            if code.hasPrefix("STOPPED_ERROR_") || code.hasPrefix("START_FAILED") {
                return .failure
            }
            return .unknown
        }
    }
    private func write(_ data: Data, file: String) throws {
        var options: Data.WritingOptions = [.atomic]
        #if os(iOS)
        options.insert(.completeFileProtectionUntilFirstUserAuthentication)
        #endif
        try data.write(to: root.appendingPathComponent(file), options: options)
    }
}
