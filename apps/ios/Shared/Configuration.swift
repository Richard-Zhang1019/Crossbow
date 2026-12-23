import Foundation
import CryptoKit
import Darwin

enum SubscriptionFormat: String, Codable, Equatable {
    case singBoxJSON = "sing-box JSON"
    case clashYAML = "Clash YAML"
    case base64 = "Base64 节点列表"
    case shareLinks = "分享链接"
}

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
    let compatWarnings: [String]
    let sourceFormat: SubscriptionFormat

    enum CodingKeys: String, CodingKey {
        case schemaVersion, coreVersion, revision, name, config, digest, compatWarnings, sourceFormat
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        schemaVersion = try container.decode(Int.self, forKey: .schemaVersion)
        coreVersion = try container.decode(String.self, forKey: .coreVersion)
        revision = try container.decode(UUID.self, forKey: .revision)
        name = try container.decode(String.self, forKey: .name)
        config = try container.decode(String.self, forKey: .config)
        digest = try container.decode(String.self, forKey: .digest)
        compatWarnings = try container.decodeIfPresent([String].self, forKey: .compatWarnings) ?? []
        sourceFormat = try container.decodeIfPresent(SubscriptionFormat.self, forKey: .sourceFormat) ?? .singBoxJSON
    }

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

    init(
        name: String,
        data: Data,
        ipv6Enabled: Bool = true,
        bypassLan: Bool = false,
        sourceFormatOverride: SubscriptionFormat? = nil,
        inheritedWarnings: [String] = []
    ) throws {
        guard data.count <= 1_048_576 else { throw ConfigurationError(message: "配置超过 1 MB，请精简后导入。") }
        let resolved = try Self.resolveInput(data: data)
        var object = resolved.object
        let detectedFormat = sourceFormatOverride ?? resolved.format
        var warnings = inheritedWarnings + resolved.warnings
        if let outbounds = object["outbounds"] as? [[String: Any]] {
            if outbounds.contains(where: { $0["protocol"] != nil }) {
                throw ConfigurationError(message: "检测到 V2Ray 原生 JSON，暂不支持其配置语义；请使用 Clash YAML、sing-box JSON、Base64 或分享链接列表。")
            }
        }
        guard let outbounds = object["outbounds"] as? [[String: Any]], !outbounds.isEmpty else {
            throw ConfigurationError(message: "配置缺少有效的 outbounds 或 proxies 节点；支持 sing-box JSON、Clash YAML、Base64 与分享链接列表。")
        }
        let allowed: Set<String> = ["log", "dns", "inbounds", "outbounds", "route", "experimental"]
        guard Set(object.keys).isSubset(of: allowed) else { throw ConfigurationError(message: "配置包含本验证包尚未支持的顶级字段。") }
        guard object["dns"] is [String: Any] else { throw ConfigurationError(message: "请提供完整的 DNS 配置。") }
        if let expValue = object["experimental"] {
            guard var experimental = expValue as? [String: Any],
                  Set(experimental.keys).isSubset(of: ["cache_file"]) else {
                throw ConfigurationError(message: "配置包含 iOS 不支持的 experimental 字段（如 clash_api）。")
            }
            if let rawCacheFile = experimental["cache_file"] {
                guard var cacheFile = rawCacheFile as? [String: Any] else {
                    throw ConfigurationError(message: "配置中的 experimental.cache_file 格式无效。")
                }
                if let path = cacheFile["path"] as? String {
                    let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
                    if trimmed.isEmpty || trimmed == "." || trimmed.hasPrefix("~") || !SharedFiles.isSafeProfileFileName(trimmed) {
                        cacheFile["path"] = "cache.db"
                    } else {
                        cacheFile["path"] = trimmed
                    }
                }
                experimental["cache_file"] = cacheFile
            }
            object["experimental"] = experimental
        }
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
        if let inbounds = object["inbounds"] as? [[String: Any]] {
            let desktopClientInbounds: Set<String> = ["mixed", "socks", "http"]
            var stripped: [String] = []
            for inbound in inbounds {
                let type = (inbound["type"] as? String)?.lowercased() ?? ""
                if type == "tun" { continue }
                if desktopClientInbounds.contains(type) {
                    if !stripped.contains(type) { stripped.append(type) }
                } else {
                    throw ConfigurationError(message: "iOS 端不支持此配置中的入站类型。")
                }
            }
            if !stripped.isEmpty {
                warnings.append("已移除桌面端本地入站（\(stripped.joined(separator: " / "))），iOS 统一由系统 PacketTunnel TUN 接管。")
            }
        }
        object["inbounds"] = [Self.tunInbound(ipv6Enabled: ipv6Enabled, bypassLan: bypassLan)]
        object["log"] = ["level": "info", "timestamp": true]
        Self.migrateLegacySingBox(&object, warnings: &warnings)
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
        guard rendered.count <= 1_048_576 else {
            throw ConfigurationError(message: "转换后的配置超过 1 MB，请精简订阅后重试。")
        }
        var dedupedWarnings: [String] = []
        var seenWarnings: Set<String> = []
        for warning in warnings where seenWarnings.insert(warning).inserted {
            dedupedWarnings.append(warning)
        }
        self.schemaVersion = 1
        self.coreVersion = CoreVersion.singBox
        self.revision = UUID()
        self.name = String(name.prefix(80))
        self.config = String(decoding: rendered, as: UTF8.self)
        self.digest = Self.hash(rendered)
        self.compatWarnings = dedupedWarnings
        self.sourceFormat = detectedFormat
    }

    private static func resolveInput(data: Data) throws -> (object: [String: Any], format: SubscriptionFormat, warnings: [String]) {
        guard let rawText = String(data: data, encoding: .utf8) else {
            throw ConfigurationError(message: "配置文件不是有效的 UTF-8 文本；支持 sing-box JSON、Clash YAML、Base64 与分享链接列表。")
        }
        var text = rawText
        if text.hasPrefix("\u{FEFF}") {
            text.removeFirst()
        }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw ConfigurationError(message: "配置内容为空；支持 sing-box JSON、Clash YAML、Base64 与分享链接列表。")
        }

        // 1. JSON object / array
        if trimmed.hasPrefix("{") || trimmed.hasPrefix("[") {
            let parsed: Any
            do {
                parsed = try JSONSerialization.jsonObject(with: Data(trimmed.utf8))
            } catch {
                throw ConfigurationError(message: "无法解析 JSON 配置；支持 sing-box JSON、Clash YAML、Base64 与分享链接列表。")
            }
            guard let object = parsed as? [String: Any] else {
                throw ConfigurationError(message: "JSON 配置顶层必须是对象；支持 sing-box JSON、Clash YAML、Base64 与分享链接列表。")
            }
            if object["outbounds"] != nil {
                return (object, .singBoxJSON, [])
            }
            if object["proxies"] != nil || object["proxy-groups"] != nil || object["proxy-providers"] != nil {
                let yamlValue = Self.yamlValue(from: object)
                let converted = try ClashConverter.convert(yamlValue)
                return (converted.singBoxObject, .clashYAML, converted.warnings)
            }
            return (object, .singBoxJSON, [])
        }

        // 2. Raw URI share-link list
        if ShareLinkParser.looksLikeShareLinkList(trimmed) {
            let clashDoc = try ShareLinkParser.parseShareLinks(trimmed)
            let converted = try ClashConverter.convert(clashDoc)
            return (converted.singBoxObject, .shareLinks, converted.warnings)
        }

        // 3. YAML mapping (Clash YAML or YAML-encoded sing-box config)
        var yamlError: ConfigurationError?
        do {
            let parsedYAML = try YAMLParser.parse(trimmed)
            if case .object(let dict) = parsedYAML {
                if dict["outbounds"] != nil,
                   let jsonObj = Self.jsonValue(from: parsedYAML) as? [String: Any] {
                    return (jsonObj, .singBoxJSON, [])
                }
                if ClashConverter.looksLikeClashDocument(dict) {
                    let converted = try ClashConverter.convert(parsedYAML)
                    return (converted.singBoxObject, .clashYAML, converted.warnings)
                }
            }
        } catch let err as ConfigurationError {
            yamlError = err
        }

        // 4. Base64-encoded share-link list
        if let decoded = ShareLinkParser.decodeBase64UTF8(trimmed),
           decoded.contains("://") {
            let clashDoc = try ShareLinkParser.parseBase64(trimmed)
            let converted = try ClashConverter.convert(clashDoc)
            return (converted.singBoxObject, .base64, converted.warnings)
        }

        if let yamlError {
            throw yamlError
        }
        throw ConfigurationError(message: "无法识别配置格式；支持 sing-box JSON、Clash YAML、Base64 节点列表与分享链接。")
    }

    private static func yamlValue(from json: Any) -> YAMLValue {
        switch json {
        case is NSNull:
            return .null
        case let num as NSNumber:
            if CFGetTypeID(num) == CFBooleanGetTypeID() {
                return .bool(num.boolValue)
            }
            let objCType = String(cString: num.objCType)
            if objCType == "d" || objCType == "f" {
                return .double(num.doubleValue)
            }
            return .int(num.int64Value)
        case let str as String:
            return .string(str)
        case let arr as [Any]:
            return .array(arr.map { Self.yamlValue(from: $0) })
        case let dict as [String: Any]:
            var out: [String: YAMLValue] = [:]
            for (k, v) in dict {
                out[k] = Self.yamlValue(from: v)
            }
            return .object(out)
        default:
            return .null
        }
    }

    private static func jsonValue(from yaml: YAMLValue) -> Any {
        switch yaml {
        case .null: return NSNull()
        case .bool(let b): return b
        case .int(let i): return i
        case .double(let d): return d
        case .string(let s): return s
        case .array(let arr): return arr.map { Self.jsonValue(from: $0) }
        case .object(let dict):
            var out: [String: Any] = [:]
            for (k, v) in dict {
                out[k] = Self.jsonValue(from: v)
            }
            return out
        }
    }
    func validate() throws {
        guard schemaVersion == 1, coreVersion == CoreVersion.singBox, config.utf8.count <= 1_048_576,
              digest == Self.hash(Data(config.utf8)) else { throw ConfigurationError(message: "配置快照校验失败，请重新导入。") }
    }
    private static func hash(_ data: Data) -> String { SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined() }
    private static func isIPLiteral(_ host: String) -> Bool {
        var addr4 = in_addr()
        if inet_pton(AF_INET, host, &addr4) == 1 { return true }
        var addr6 = in6_addr()
        let cleaned = host.hasPrefix("[") && host.hasSuffix("]") ? String(host.dropFirst().dropLast()) : host
        return inet_pton(AF_INET6, cleaned, &addr6) == 1
    }
    private static func rcodeName(from address: String) -> String {
        let lower = address.lowercased()
        let code = lower.hasPrefix("rcode://") ? String(lower.dropFirst("rcode://".count)) : lower
        switch code {
        case "success", "noerror": return "NOERROR"
        case "format_error", "formerr": return "FORMERR"
        case "server_failure", "servfail": return "SERVFAIL"
        case "name_error", "nxdomain": return "NXDOMAIN"
        case "not_implemented", "notimp": return "NOTIMP"
        case "refused": return "REFUSED"
        default: return "NOERROR"
        }
    }
    private static func parseLegacyServer(address: String, existing: [String: Any], fakeIPConfig: [String: Any]?, plainDirectTags: Set<String>) -> [String: Any]? {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        var out: [String: Any] = [:]
        if let tag = existing["tag"] as? String, !tag.isEmpty { out["tag"] = tag }
        if let detour = existing["detour"] as? String, !detour.isEmpty, !plainDirectTags.contains(detour) {
            out["detour"] = detour
        }
        if let resolver = existing["address_resolver"] as? String, !resolver.isEmpty {
            out["domain_resolver"] = resolver
        } else if let resolver = existing["domain_resolver"] {
            out["domain_resolver"] = resolver
        }

        let lower = trimmed.lowercased()
        if lower == "local" {
            out["type"] = "local"
            return out
        }
        if lower == "fakeip" {
            out["type"] = "fakeip"
            out.removeValue(forKey: "detour")
            out.removeValue(forKey: "domain_resolver")
            if let v4 = fakeIPConfig?["inet4_range"] as? String, !v4.isEmpty { out["inet4_range"] = v4 }
            if let v6 = fakeIPConfig?["inet6_range"] as? String, !v6.isEmpty { out["inet6_range"] = v6 }
            return out
        }
        if lower.hasPrefix("dhcp://") {
            out["type"] = "dhcp"
            let iface = String(trimmed.dropFirst("dhcp://".count))
            if !iface.isEmpty && iface.lowercased() != "auto" { out["interface"] = iface }
            return out
        }
        if lower.hasPrefix("https://") || lower.hasPrefix("h3://") || lower.hasPrefix("tls://")
            || lower.hasPrefix("quic://") || lower.hasPrefix("tcp://") || lower.hasPrefix("udp://") {
            guard let comps = URLComponents(string: trimmed),
                  let scheme = comps.scheme?.lowercased(),
                  let host = comps.host, !host.isEmpty else { return nil }
            let cleanHost = host.hasPrefix("[") && host.hasSuffix("]") ? String(host.dropFirst().dropLast()) : host
            out["type"] = scheme
            out["server"] = cleanHost
            if let port = comps.port { out["server_port"] = port }
            if (scheme == "https" || scheme == "h3"), !comps.path.isEmpty, comps.path != "/dns-query" {
                out["path"] = comps.path
            } else if (scheme == "https" || scheme == "h3"), comps.path == "/dns-query" {
                out["path"] = "/dns-query"
            }
            return out
        }
        let udpAddress = (isIPLiteral(trimmed) && trimmed.contains(":") && !trimmed.hasPrefix("["))
            ? "udp://[\(trimmed)]"
            : "udp://\(trimmed)"
        if let comps = URLComponents(string: udpAddress), let host = comps.host, !host.isEmpty {
            let cleanHost = host.hasPrefix("[") && host.hasSuffix("]") ? String(host.dropFirst().dropLast()) : host
            out["type"] = "udp"
            out["server"] = cleanHost
            if let port = comps.port { out["server_port"] = port }
            return out
        }
        return nil
    }
    private static func migrateLegacySingBox(_ object: inout [String: Any], warnings: inout [String]) {
        var migrated = false
        var outbounds = object["outbounds"] as? [[String: Any]] ?? []
        var route = object["route"] as? [String: Any] ?? [:]
        var routeRules = route["rules"] as? [[String: Any]] ?? []

        // 1. Rewrite legacy block/dns route rules; always remove deprecated dns outbounds
        //    and only remove block outbounds that are unreferenced outside route.rules.
        var allBlockTags: Set<String> = []
        var dnsOutboundTags: Set<String> = []
        var plainDirectTags: Set<String> = []
        var firstDirectTag: String?
        for outbound in outbounds {
            let type = (outbound["type"] as? String)?.lowercased() ?? ""
            let tag = outbound["tag"] as? String ?? ""
            if type == "block" {
                if !tag.isEmpty { allBlockTags.insert(tag) }
            } else if type == "dns" {
                if !tag.isEmpty { dnsOutboundTags.insert(tag) }
            } else if type == "direct" {
                if firstDirectTag == nil && !tag.isEmpty { firstDirectTag = tag }
                if Set(outbound.keys).isSubset(of: ["type", "tag"]), !tag.isEmpty {
                    plainDirectTags.insert(tag)
                }
            }
        }
        if !allBlockTags.isEmpty || !dnsOutboundTags.isEmpty {
            routeRules = routeRules.map { rule in
                var updated = rule
                if let target = rule["outbound"] as? String {
                    if allBlockTags.contains(target) {
                        updated.removeValue(forKey: "outbound")
                        updated["action"] = "reject"
                        migrated = true
                    } else if dnsOutboundTags.contains(target) {
                        updated.removeValue(forKey: "outbound")
                        updated["action"] = "hijack-dns"
                        migrated = true
                    }
                }
                return updated
            }
        }

        var referencedBlockTags: Set<String> = []
        if !allBlockTags.isEmpty {
            for outbound in outbounds {
                let type = (outbound["type"] as? String)?.lowercased() ?? ""
                guard type != "block" && type != "dns" else { continue }
                if let members = outbound["outbounds"] as? [String] {
                    for member in members where allBlockTags.contains(member) {
                        referencedBlockTags.insert(member)
                    }
                }
                if let def = outbound["default"] as? String, allBlockTags.contains(def) {
                    referencedBlockTags.insert(def)
                }
                if let detour = outbound["detour"] as? String, allBlockTags.contains(detour) {
                    referencedBlockTags.insert(detour)
                }
            }
            if let finalTag = route["final"] as? String, allBlockTags.contains(finalTag) {
                referencedBlockTags.insert(finalTag)
            }
            if let ruleSets = route["rule_set"] as? [[String: Any]] {
                for set in ruleSets {
                    if let detour = set["download_detour"] as? String, allBlockTags.contains(detour) {
                        referencedBlockTags.insert(detour)
                    }
                }
            }
            if let dnsServers = (object["dns"] as? [String: Any])?["servers"] as? [[String: Any]] {
                for server in dnsServers {
                    if let detour = server["detour"] as? String, allBlockTags.contains(detour) {
                        referencedBlockTags.insert(detour)
                    }
                }
            }
        }

        outbounds = outbounds.filter { outbound in
            let type = (outbound["type"] as? String)?.lowercased() ?? ""
            let tag = outbound["tag"] as? String ?? ""
            if type == "dns" {
                migrated = true
                return false
            }
            if type == "block" {
                if tag.isEmpty || !referencedBlockTags.contains(tag) {
                    migrated = true
                    return false
                }
            }
            return true
        }

        if !dnsOutboundTags.isEmpty {
            outbounds = outbounds.compactMap { outbound in
                let type = (outbound["type"] as? String)?.lowercased() ?? ""
                guard type == "selector" || type == "urltest" else { return outbound }
                var updated = outbound
                if let members = updated["outbounds"] as? [String] {
                    let filtered = members.filter { !dnsOutboundTags.contains($0) }
                    if filtered.count != members.count {
                        migrated = true
                    }
                    guard !filtered.isEmpty else { return nil }
                    updated["outbounds"] = filtered
                    if let def = updated["default"] as? String, dnsOutboundTags.contains(def) {
                        updated["default"] = filtered.first
                    }
                }
                return updated
            }
            if let finalTag = route["final"] as? String, dnsOutboundTags.contains(finalTag) {
                if let firstDirectTag {
                    route["final"] = firstDirectTag
                } else {
                    route.removeValue(forKey: "final")
                }
                migrated = true
            }
        }
        object["outbounds"] = outbounds

        // 2. Migrate legacy DNS server definitions and rules (removed in sing-box 1.14).
        if var dns = object["dns"] as? [String: Any] {
            let fakeIPConfig = dns.removeValue(forKey: "fakeip") as? [String: Any]
            if fakeIPConfig != nil { migrated = true }
            let rawServers = dns["servers"] as? [[String: Any]] ?? []
            var newServers: [[String: Any]] = []
            var rcodeServers: [String: String] = [:]

            for server in rawServers {
                if let type = server["type"] as? String, !type.isEmpty, type.lowercased() != "legacy" {
                    var updated = server
                    if let detour = updated["detour"] as? String, plainDirectTags.contains(detour) {
                        updated.removeValue(forKey: "detour")
                        migrated = true
                    }
                    newServers.append(updated)
                    continue
                }
                guard let address = server["address"] as? String else {
                    newServers.append(server)
                    continue
                }
                migrated = true
                if address.lowercased().hasPrefix("rcode://") {
                    if let tag = server["tag"] as? String, !tag.isEmpty {
                        rcodeServers[tag] = rcodeName(from: address)
                    }
                    continue
                }
                if let modern = parseLegacyServer(address: address, existing: server, fakeIPConfig: fakeIPConfig, plainDirectTags: plainDirectTags) {
                    newServers.append(modern)
                }
            }

            if let fakeIPConfig,
               (fakeIPConfig["enabled"] as? Bool) == true,
               !newServers.contains(where: { ($0["type"] as? String)?.lowercased() == "fakeip" }) {
                var fakeIPServer: [String: Any] = ["type": "fakeip", "tag": "fakeip"]
                if let v4 = fakeIPConfig["inet4_range"] as? String, !v4.isEmpty { fakeIPServer["inet4_range"] = v4 }
                if let v6 = fakeIPConfig["inet6_range"] as? String, !v6.isEmpty { fakeIPServer["inet6_range"] = v6 }
                newServers.append(fakeIPServer)
            }

            var bootstrapTag = newServers.first(where: { server in
                let type = (server["type"] as? String)?.lowercased() ?? ""
                guard server["detour"] == nil, let tag = server["tag"] as? String, !tag.isEmpty else { return false }
                if type == "local" { return true }
                guard ["udp", "tcp", "https", "tls"].contains(type), let host = server["server"] as? String else { return false }
                return isIPLiteral(host)
            })?["tag"] as? String

            let needsBootstrap = newServers.contains { server in
                guard let host = server["server"] as? String, !isIPLiteral(host) else { return false }
                return server["domain_resolver"] == nil
            }
            if needsBootstrap && bootstrapTag == nil {
                bootstrapTag = "crossbow-bootstrap"
                newServers.append(["type": "local", "tag": "crossbow-bootstrap"])
                migrated = true
            }
            if let bootstrapTag {
                newServers = newServers.map { server in
                    guard let host = server["server"] as? String, !isIPLiteral(host), server["domain_resolver"] == nil else {
                        return server
                    }
                    var updated = server
                    updated["domain_resolver"] = bootstrapTag
                    return updated
                }
            }

            var validServerTags = Set(newServers.compactMap { ($0["tag"] as? String).flatMap { $0.isEmpty ? nil : $0 } })
            if let existingResolver = route["default_domain_resolver"] as? String, rcodeServers[existingResolver] != nil {
                route.removeValue(forKey: "default_domain_resolver")
                migrated = true
            }

            let rawDNSRules = dns["rules"] as? [[String: Any]] ?? []
            var newDNSRules: [[String: Any]] = []
            for rule in rawDNSRules {
                if rule["outbound"] != nil {
                    if route["default_domain_resolver"] == nil,
                       let srv = rule["server"] as? String,
                       validServerTags.contains(srv) {
                        route["default_domain_resolver"] = srv
                    }
                    migrated = true
                    continue
                }
                if let srv = rule["server"] as? String, let rcode = rcodeServers[srv] {
                    var updated = rule
                    for key in ["server", "speculative", "timeout", "strategy", "disable_cache", "disable_optimistic_cache", "rewrite_ttl", "client_subnet", "remove_client_subnet"] {
                        updated.removeValue(forKey: key)
                    }
                    updated["action"] = "predefined"
                    updated["rcode"] = rcode
                    newDNSRules.append(updated)
                    migrated = true
                    continue
                }
                newDNSRules.append(rule)
            }

            if let final = dns["final"] as? String, rcodeServers[final] != nil {
                if let fallback = newServers.first?["tag"] as? String {
                    dns["final"] = fallback
                } else {
                    dns.removeValue(forKey: "final")
                }
                migrated = true
            }

            if route["default_domain_resolver"] == nil && (migrated || route["rule_set"] != nil) {
                if let bootstrapTag {
                    route["default_domain_resolver"] = bootstrapTag
                } else {
                    let fallbackTag = "crossbow-bootstrap"
                    if !validServerTags.contains(fallbackTag) {
                        newServers.append(["type": "local", "tag": fallbackTag])
                        validServerTags.insert(fallbackTag)
                        migrated = true
                    }
                    route["default_domain_resolver"] = fallbackTag
                }
            }

            dns["servers"] = newServers
            dns["rules"] = newDNSRules
            object["dns"] = dns
        }

        route["rules"] = routeRules
        object["route"] = route

        if migrated {
            warnings.append("已自动将旧版 sing-box DNS/路由配置迁移至 sing-box \(CoreVersion.singBox) 格式。")
        }
    }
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
            throw ConfigurationError(message: "请先在配置页导入订阅或配置文件，或使用直连验证配置。")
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
