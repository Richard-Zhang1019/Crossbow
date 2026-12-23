import Foundation
import Darwin

/// Converts a parsed Clash YAML document into a sing-box 1.14.x JSON dictionary
/// plus explicit, sanitized compatibility warnings.
///
/// Follows desktop #904 single-node isolation: unsupported security/transport fields
/// are NEVER stripped to keep a node alive; the node is skipped with a warning, pruned
/// from groups, and conversion hard-fails if 0 usable nodes remain or if any rule/MATCH
/// still references a skipped node or emptied group.
enum ClashConverter {
    private static let defaultTestURL = "https://www.gstatic.com/generate_204"
    private static let jsDelivrRuleSetPrefix = "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@sing"

    private static let benignTopLevelKeys: Set<String> = [
        "port", "socks-port", "redir-port", "tproxy-port", "mixed-port",
        "allow-lan", "bind-address", "mode", "log-level", "ipv6",
        "external-controller", "external-controller-tls", "external-ui",
        "external-ui-name", "external-ui-url", "secret", "profile",
        "unified-delay", "tcp-concurrent", "find-process-mode",
        "global-client-fingerprint", "geodata-mode", "geodata-loader",
        "geo-auto-update", "geo-update-interval", "geox-url",
        "keep-alive-idle", "keep-alive-interval", "disable-keep-alive",
        "interface-name", "routing-mark",
        "cfw-bypass", "cfw-latency-timeout", "cfw-latency-url", "cfw-conn-break-strategy"
    ]

    private static let desktopPortKeys: Set<String> = [
        "port", "socks-port", "redir-port", "tproxy-port", "mixed-port"
    ]

    private static let hardRejectedTopLevelKeys: Set<String> = [
        "proxy-providers", "rule-providers", "sub-rules",
        "listeners", "tunnels", "script", "ebpf"
    ]

    private static let processRuleTypes: Set<String> = [
        "PROCESS-NAME", "PROCESS-PATH", "PROCESS-PATH-REGEX", "PROCESS-NAME-REGEX", "UID"
    ]

    private static let knownTopLevelKeysForDetection: Set<String> = [
        "proxies", "proxy-groups", "proxy-providers", "rules",
        "port", "mixed-port", "mode", "dns", "hosts", "sniffer", "tun"
    ]

    static func looksLikeClashDocument(_ doc: [String: YAMLValue]) -> Bool {
        !Set(doc.keys).isDisjoint(with: knownTopLevelKeysForDetection)
    }

    static func convert(_ root: YAMLValue) throws -> (singBoxObject: [String: Any], warnings: [String]) {
        guard case .object(let doc) = root else {
            throw ConfigurationError(message: "Clash 配置顶层必须是键值映射对象。")
        }

        var warnings: [String] = []
        try validateTopLevel(doc, warnings: &warnings)

        let globalFP = doc["global-client-fingerprint"]?.stringValue.flatMap { $0.isEmpty ? nil : $0 }

        guard let rawProxiesValue = doc["proxies"], !rawProxiesValue.isNull else {
            throw ConfigurationError(message: "Clash 配置缺少 proxies 段。")
        }
        guard let rawProxies = rawProxiesValue.arrayValue else {
            throw ConfigurationError(message: "Clash 配置 proxies 段必须是列表。")
        }
        guard !rawProxies.isEmpty else {
            throw ConfigurationError(message: "Clash 配置 proxies 列表为空。")
        }

        let rawGroups: [YAMLValue]
        if let groupsValue = doc["proxy-groups"], !groupsValue.isNull {
            guard let list = groupsValue.arrayValue else {
                throw ConfigurationError(message: "Clash 配置 proxy-groups 段必须是列表。")
            }
            rawGroups = list
        } else {
            rawGroups = []
        }

        let rawRules: [YAMLValue]
        if let rulesValue = doc["rules"], !rulesValue.isNull {
            guard let list = rulesValue.arrayValue else {
                throw ConfigurationError(message: "Clash 配置 rules 段必须是列表。")
            }
            rawRules = list
        } else {
            rawRules = []
        }

        // Pre-validate unique, non-reserved names across all proxies and groups.
        var originalDeclared: Set<String> = ["DIRECT"]
        var parsedProxies: [(name: String, dict: [String: YAMLValue])] = []
        for (idx, item) in rawProxies.enumerated() {
            guard let dict = item.objectValue else {
                throw ConfigurationError(message: "proxies 第 \(idx + 1) 项必须是映射对象。")
            }
            guard let name = dict["name"]?.stringValue, !name.isEmpty else {
                throw ConfigurationError(message: "proxies 第 \(idx + 1) 项缺少有效名称。")
            }
            guard name != "REJECT" else {
                throw ConfigurationError(message: "节点名「\(name)」为保留名称，不能作为出站标识。")
            }
            guard originalDeclared.insert(name).inserted else {
                throw ConfigurationError(message: "存在重复的节点名称或与保留出站重名「\(name)」。")
            }
            parsedProxies.append((name: name, dict: dict))
        }

        var parsedGroups: [(name: String, dict: [String: YAMLValue])] = []
        for (idx, item) in rawGroups.enumerated() {
            guard let dict = item.objectValue else {
                throw ConfigurationError(message: "proxy-groups 第 \(idx + 1) 项必须是映射对象。")
            }
            guard let name = dict["name"]?.stringValue, !name.isEmpty else {
                throw ConfigurationError(message: "proxy-groups 第 \(idx + 1) 项缺少有效名称。")
            }
            guard name != "REJECT" else {
                throw ConfigurationError(message: "策略组名「\(name)」为保留名称。")
            }
            guard originalDeclared.insert(name).inserted else {
                throw ConfigurationError(message: "存在重复的策略组名「\(name)」。")
            }
            parsedGroups.append((name: name, dict: dict))
        }

        // Pre-validate original group definitions before single-node isolation.
        for g in parsedGroups {
            if let use = g.dict["use"]?.arrayValue, !use.isEmpty {
                throw ConfigurationError(message: "策略组「\(g.name)」使用了 proxy-provider（use），iOS 端暂不支持展开。")
            }
            if g.dict["include-all"]?.boolValue == true {
                throw ConfigurationError(message: "策略组「\(g.name)」使用了 include-all，iOS 端暂不支持展开提供者节点。")
            }
            if isActiveYAMLField("include-all-providers", g.dict["include-all-providers"]) {
                throw ConfigurationError(message: "策略组「\(g.name)」使用了 include-all-providers，iOS 端暂不支持。")
            }
            let includeAllProxies = g.dict["include-all-proxies"]?.boolValue ?? false
            let members = try extractGroupMembers(g.dict, groupName: g.name)
            if members.isEmpty && !includeAllProxies {
                throw ConfigurationError(message: "策略组「\(g.name)」没有成员。")
            }
            for member in members {
                guard originalDeclared.contains(member) else {
                    throw ConfigurationError(message: "策略组「\(g.name)」引用了不存在的成员「\(member)」。")
                }
            }
        }

        // Reject process rules before pruning so process-based policies never slip through.
        try rejectProcessRulesInRawRules(rawRules)

        // Convert proxies with single-node isolation.
        var outbounds: [[String: Any]] = []
        var usableProxyNames: [String] = []
        var usableProxySet: Set<String> = []
        var skippedProxyNames: Set<String> = []
        var firstProxyError: ConfigurationError?
        var skippedCount = 0

        for entry in parsedProxies {
            do {
                let outbound = try convertProxy(entry.dict, name: entry.name, globalFP: globalFP)
                outbounds.append(outbound)
                usableProxyNames.append(entry.name)
                usableProxySet.insert(entry.name)
            } catch let err as ConfigurationError {
                skippedProxyNames.insert(entry.name)
                skippedCount += 1
                warnings.append("已跳过不兼容节点「\(entry.name)」：\(err.message)")
                if firstProxyError == nil {
                    firstProxyError = err
                }
            }
        }

        if usableProxyNames.isEmpty {
            throw firstProxyError ?? ConfigurationError(message: "没有可转换的代理节点。")
        }

        // Match mihomo sorting when expanding include-all-proxies.
        usableProxyNames.sort()

        // Prune skipped members and cascade-remove emptied groups.
        var emptiedGroups: Set<String> = []
        var activeIndices = Array(parsedGroups.indices)
        while true {
            var changed = false
            var stillActive: [Int] = []
            for idx in activeIndices {
                let g = parsedGroups[idx]
                let includeAllProxies = g.dict["include-all-proxies"]?.boolValue ?? false
                let members = (try? extractGroupMembers(g.dict, groupName: g.name)) ?? []
                let keptExplicit = members.filter { !skippedProxyNames.contains($0) && !emptiedGroups.contains($0) }.count
                let effective = keptExplicit + (includeAllProxies ? usableProxyNames.count : 0)
                if effective == 0 {
                    emptiedGroups.insert(g.name)
                    warnings.append("策略组「\(g.name)」因成员均不兼容已被移除。")
                    changed = true
                } else {
                    stillActive.append(idx)
                }
            }
            activeIndices = stillActive
            if !changed { break }
        }

        // Synthesize primary selector when proxy-groups is omitted/empty.
        var synthesizedGroup: [String: Any]?
        var liveDeclared: Set<String> = ["DIRECT"]
        liveDeclared.formUnion(usableProxySet)
        if parsedGroups.isEmpty {
            let groupTag = usableProxySet.contains("节点选择") ? "crossbow-select" : "节点选择"
            synthesizedGroup = [
                "type": "selector",
                "tag": groupTag,
                "outbounds": usableProxyNames,
                "default": usableProxyNames[0]
            ]
            liveDeclared.insert(groupTag)
        } else {
            for idx in activeIndices {
                liveDeclared.insert(parsedGroups[idx].name)
            }
        }

        // Convert groups.
        var firstActiveGroup: String?
        if let synthesizedGroup {
            outbounds.append(synthesizedGroup)
            firstActiveGroup = synthesizedGroup["tag"] as? String
        } else {
            for idx in activeIndices {
                let g = parsedGroups[idx]
                let converted = try convertGroup(
                    g.dict,
                    name: g.name,
                    liveDeclared: liveDeclared,
                    usableProxyNames: usableProxyNames,
                    skippedProxyNames: skippedProxyNames,
                    emptiedGroups: emptiedGroups,
                    warnings: &warnings
                )
                outbounds.append(converted)
                if firstActiveGroup == nil {
                    firstActiveGroup = g.name
                }
            }
        }

        // Always include DIRECT outbound.
        outbounds.append(["type": "direct", "tag": "DIRECT"])

        // Convert rules against live declared tags.
        let (routeRules, finalOut, matchIsReject, referencedRuleSets) = try convertRules(
            rawRules,
            liveDeclared: liveDeclared,
            defaultFinal: firstActiveGroup ?? "DIRECT"
        )

        let detourOut = matchIsReject ? (firstActiveGroup ?? "DIRECT") : finalOut

        var route: [String: Any] = [
            "rules": routeRules,
            "final": finalOut,
            "auto_detect_interface": true,
            "default_domain_resolver": "local-dns"
        ]

        var ruleSetDefs: [[String: Any]] = []
        for tag in referencedRuleSets.sorted() {
            if let def = makeRuleSetDefinition(tag: tag, detour: detourOut) {
                ruleSetDefs.append(def)
            }
        }
        if !ruleSetDefs.isEmpty {
            route["rule_set"] = ruleSetDefs
        }

        var proxyDNS: [String: Any] = [
            "type": "https",
            "tag": "proxy-dns",
            "server": "8.8.8.8"
        ]
        if detourOut != "DIRECT" {
            proxyDNS["detour"] = detourOut
        }
        let localDNS: [String: Any] = [
            "type": "udp",
            "tag": "local-dns",
            "server": "223.5.5.5"
        ]
        var dns: [String: Any] = [
            "servers": [proxyDNS, localDNS],
            "final": "proxy-dns",
            "strategy": "prefer_ipv4"
        ]
        if referencedRuleSets.contains("geosite-cn") {
            dns["rules"] = [
                ["rule_set": ["geosite-cn"], "server": "local-dns"]
            ]
        }

        let singBoxObject: [String: Any] = [
            "log": ["level": "info", "timestamp": true],
            "dns": dns,
            "outbounds": outbounds,
            "route": route,
            "experimental": [
                "cache_file": [
                    "enabled": true,
                    "path": "cache.db",
                    "store_fakeip": false
                ]
            ]
        ]

        if skippedCount > 0 {
            warnings.insert("共跳过 \(skippedCount) 个不兼容节点，其余 \(usableProxyNames.count) 个节点已转换。", at: 0)
        }

        return (singBoxObject, warnings)
    }

    // MARK: - Top-level validation

    private static func validateTopLevel(_ doc: [String: YAMLValue], warnings: inout [String]) throws {
        var sawDesktopPort = false
        for (key, value) in doc {
            if value.isNull { continue }
            if desktopPortKeys.contains(key) {
                sawDesktopPort = true
                continue
            }
            if benignTopLevelKeys.contains(key) {
                continue
            }
            if key == "proxies" || key == "proxy-groups" || key == "rules" {
                continue
            }
            if key == "hosts" {
                if let dict = value.objectValue, dict.isEmpty {
                    continue
                }
                throw ConfigurationError(message: "Clash 配置包含 hosts（本地域名映射），iOS 端暂不支持等价转换。")
            }
            if key == "sniffer" || key == "tun" {
                if let dict = value.objectValue {
                    let enable = dict["enable"]
                    if enable == nil || enable?.isNull == true || enable?.boolValue == false {
                        continue
                    }
                }
                throw ConfigurationError(message: "Clash 配置启用了 \(key)，iOS 端暂不支持等价转换。")
            }
            if key == "dns" {
                try validateClashDNS(value, warnings: &warnings)
                continue
            }
            if hardRejectedTopLevelKeys.contains(key) {
                throw ConfigurationError(message: "Clash 配置包含 iOS 端暂不支持的顶级字段：\(key)。")
            }
            throw ConfigurationError(message: "Clash 配置包含未知或不支持的顶级字段：\(key)。")
        }
        if sawDesktopPort {
            warnings.append("已忽略桌面端本地代理端口设置，iOS 统一由系统 PacketTunnel TUN 接管。")
        }
    }

    private static func validateClashDNS(_ value: YAMLValue, warnings: inout [String]) throws {
        guard let dns = value.objectValue else {
            throw ConfigurationError(message: "Clash 配置 dns 段格式无效。")
        }
        if let policy = dns["nameserver-policy"], !policy.isNull {
            if let dict = policy.objectValue, dict.isEmpty {
                // empty object is benign
            } else {
                throw ConfigurationError(message: "Clash 配置包含 dns.nameserver-policy（分域名解析策略），iOS 端暂不支持等价转换。")
            }
        }
        for key in ["nameserver", "fallback", "default-nameserver", "proxy-server-nameserver"] {
            guard let listVal = dns[key], !listVal.isNull else { continue }
            guard let items = listVal.arrayValue else {
                throw ConfigurationError(message: "Clash 配置 dns.\(key) 格式无效。")
            }
            for item in items {
                guard let entry = item.stringValue else { continue }
                if containsPrivateOrLocalIP(entry) {
                    throw ConfigurationError(message: "Clash 配置 dns.\(key) 包含内网或本地 DNS 地址，iOS 端暂不支持用公网 DNS 替代。")
                }
            }
        }
        warnings.append("已将 Clash dns 段适配为 iOS 内置 sing-box DNS。")
    }

    private static func containsPrivateOrLocalIP(_ rawEntry: String) -> Bool {
        var entry = rawEntry.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !entry.isEmpty else { return false }
        if entry.lowercased().hasPrefix("system") || entry.lowercased().hasPrefix("dhcp://") {
            return false
        }
        // Strip scheme if present.
        if let range = entry.range(of: "://") {
            entry = String(entry[range.upperBound...])
        }
        // Strip path/query/fragment.
        if let slash = entry.firstIndex(of: "/") {
            entry = String(entry[..<slash])
        }
        if let hash = entry.firstIndex(of: "#") {
            entry = String(entry[..<hash])
        }
        let host: String
        if entry.hasPrefix("[") {
            guard let close = entry.firstIndex(of: "]") else { return false }
            host = String(entry[entry.index(after: entry.startIndex)..<close])
        } else {
            let colonCount = entry.filter { $0 == ":" }.count
            if colonCount == 1, let colon = entry.firstIndex(of: ":") {
                host = String(entry[..<colon])
            } else {
                host = entry
            }
        }

        var v4 = in_addr()
        if inet_pton(AF_INET, host, &v4) == 1 {
            let addr = UInt32(bigEndian: v4.s_addr)
            let a = (addr >> 24) & 0xFF
            let b = (addr >> 16) & 0xFF
            if a == 10 || a == 127 || a == 0 { return true }
            if a == 172 && (16...31).contains(b) { return true }
            if a == 192 && b == 168 { return true }
            if a == 169 && b == 254 { return true }
            if a == 100 && (64...127).contains(b) { return true }
            return false
        }

        var v6 = in6_addr()
        if inet_pton(AF_INET6, host, &v6) == 1 {
            let bytes = withUnsafeBytes(of: &v6) { Array($0) }
            // ::1 loopback
            if bytes[0..<15].allSatisfy({ $0 == 0 }) && bytes[15] == 1 { return true }
            // fc00::/7 ULA
            if (bytes[0] & 0xFE) == 0xFC { return true }
            // fe80::/10 link-local
            if bytes[0] == 0xFE && (bytes[1] & 0xC0) == 0x80 { return true }
            return false
        }

        return false
    }

    // MARK: - Proxies

    private static func unsupportedOption(_ kind: String, _ field: String) -> ConfigurationError {
        ConfigurationError(message: "\(kind) 节点字段 \(field) 无法等价转换。")
    }

    private static func isActiveYAMLField(_ field: String, _ value: YAMLValue?) -> Bool {
        guard let value else { return false }
        switch value {
        case .null, .bool(false): return false
        case .string(let s): return !s.isEmpty && !(field == "encryption" && s == "none")
        case .array(let arr): return !arr.isEmpty
        case .object(let dict): return !dict.isEmpty
        case .int, .double, .bool(true): return true
        }
    }

    private static func parsePort(_ value: YAMLValue?, kind: String) throws -> Int {
        guard let value else { throw unsupportedOption(kind, "port") }
        let parsed: Int64?
        if let i = value.intValue {
            parsed = i
        } else if let s = value.stringValue, let i = Int64(s) {
            parsed = i
        } else {
            parsed = nil
        }
        guard let p = parsed, p > 0 && p <= 65535 else {
            throw unsupportedOption(kind, "port")
        }
        return Int(p)
    }

    private static func parseBandwidthMbps(_ value: YAMLValue?, kind: String, field: String) throws -> Int? {
        guard let value, !value.isNull else { return nil }
        let mbps: Int64?
        switch value {
        case .int(let n):
            mbps = n
        case .string(let s):
            let lower = s.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            if lower.hasSuffix("mbps") {
                mbps = Int64(lower.dropLast(4).trimmingCharacters(in: .whitespaces))
            } else if lower.hasSuffix("m") {
                mbps = Int64(lower.dropLast(1).trimmingCharacters(in: .whitespaces))
            } else if lower.hasSuffix("gbps") {
                mbps = Int64(lower.dropLast(4).trimmingCharacters(in: .whitespaces)).map { $0 * 1000 }
            } else if lower.hasSuffix("g") {
                mbps = Int64(lower.dropLast(1).trimmingCharacters(in: .whitespaces)).map { $0 * 1000 }
            } else {
                mbps = Int64(lower)
            }
        default:
            mbps = nil
        }
        guard let result = mbps, result > 0 else {
            throw unsupportedOption(kind, field)
        }
        return Int(result)
    }

    private static func parseServerPorts(_ raw: String, kind: String) throws -> [String] {
        let segments = raw.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        guard !segments.isEmpty else {
            throw unsupportedOption(kind, "ports")
        }
        var out: [String] = []
        for seg in segments {
            let normalized = seg.replacingOccurrences(of: ":", with: "-")
            let bounds = normalized.split(separator: "-", omittingEmptySubsequences: false)
            if bounds.count == 1 {
                guard let port = Int(bounds[0]), port > 0 && port <= 65535 else {
                    throw unsupportedOption(kind, "ports")
                }
                out.append("\(port):\(port)")
            } else if bounds.count == 2 {
                guard let start = Int(bounds[0]), let end = Int(bounds[1]),
                      start > 0 && start <= 65535, end >= start && end <= 65535 else {
                    throw unsupportedOption(kind, "ports")
                }
                out.append("\(start):\(end)")
            } else {
                throw unsupportedOption(kind, "ports")
            }
        }
        return out
    }

    private static func parseDurationString(_ value: YAMLValue, kind: String, field: String) throws -> String {
        if let seconds = value.intValue, seconds > 0 {
            return "\(seconds)s"
        }
        if let text = value.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty {
            if let seconds = Int(text), seconds > 0 {
                return "\(seconds)s"
            }
            let validSuffixes = ["ms", "s", "m", "h"]
            if validSuffixes.contains(where: { text.hasSuffix($0) }) {
                let prefix = text.drop(while: { $0.isNumber })
                if !prefix.isEmpty && validSuffixes.contains(String(prefix)) && text.first?.isNumber == true {
                    return text
                }
            }
        }
        throw unsupportedOption(kind, field)
    }

    /// Clash 布尔字段既可能是 YAML bool，也可能被导出器写成 `"true"` / `1`。
    /// 无法识别时必须报错，避免把 TLS 等安全开关静默当成 false。
    private static func parseOptionalBool(_ value: YAMLValue?, kind: String, field: String) throws -> Bool? {
        guard let value, !value.isNull else { return nil }
        if let flag = value.boolValue { return flag }
        if let number = value.intValue {
            if number == 1 { return true }
            if number == 0 { return false }
            throw unsupportedOption(kind, field)
        }
        if let text = value.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
            switch text {
            case "true", "1": return true
            case "false", "0": return false
            default: throw unsupportedOption(kind, field)
            }
        }
        throw unsupportedOption(kind, field)
    }

    private static func parseALPN(_ value: YAMLValue?, kind: String, tlsOn: Bool) throws -> [String]? {
        guard let value, !value.isNull else { return nil }
        let rawItems: [String]
        if let items = value.arrayValue {
            if items.isEmpty { return nil }
            rawItems = try items.map { item in
                guard let proto = item.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines), !proto.isEmpty else {
                    throw unsupportedOption(kind, "alpn")
                }
                return proto
            }
        } else if let text = value.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty {
            rawItems = text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
            guard !rawItems.isEmpty else { throw unsupportedOption(kind, "alpn") }
        } else {
            throw unsupportedOption(kind, "alpn")
        }
        guard tlsOn else { throw unsupportedOption(kind, "alpn") }
        return rawItems
    }

    private static func convertProxy(_ p: [String: YAMLValue], name: String, globalFP: String?) throws -> [String: Any] {
        guard let kind = p["type"]?.stringValue?.lowercased(), !kind.isEmpty else {
            throw ConfigurationError(message: "节点缺少 type 字段。")
        }
        guard let server = p["server"]?.stringValue, !server.isEmpty else {
            throw unsupportedOption(kind, "server")
        }
        let port = try parsePort(p["port"], kind: kind)

        if isActiveYAMLField("dialer-proxy", p["dialer-proxy"]) {
            throw unsupportedOption(kind, "dialer-proxy")
        }
        if let smux = p["smux"], !smux.isNull {
            let inactive: Bool
            if case .bool(false) = smux { inactive = true }
            else if case .object(let m) = smux {
                inactive = m.isEmpty || m["enabled"]?.boolValue == false
            } else {
                inactive = false
            }
            if !inactive {
                throw unsupportedOption(kind, "smux")
            }
        }

        let network = p["network"]?.stringValue?.lowercased() ?? ""
        let transport: [String: Any]?
        switch network {
        case "", "tcp":
            transport = nil
        case "ws" where ["vless", "vmess", "trojan"].contains(kind):
            transport = try convertWSTransport(p, server: server, kind: kind)
        case "grpc" where ["vless", "vmess", "trojan"].contains(kind):
            transport = try convertGRPCTransport(p, kind: kind)
        default:
            throw unsupportedOption(kind, "network")
        }

        let explicitTLS = try parseOptionalBool(p["tls"], kind: kind, field: "tls")
        let tlsOn: Bool
        switch kind {
        case "trojan", "hysteria2", "tuic", "anytls":
            if explicitTLS == false { throw unsupportedOption(kind, "tls") }
            tlsOn = true
        case "ss", "socks5":
            if explicitTLS == true { throw unsupportedOption(kind, "tls") }
            tlsOn = false
        case "vmess", "vless", "http":
            tlsOn = explicitTLS ?? false
        default:
            throw ConfigurationError(message: "不支持的代理类型：\(kind)。")
        }

        // Validate unsupported protocol & TLS fields strictly.
        let protocolForbidden: [String]
        switch kind {
        case "ss": protocolForbidden = ["plugin", "plugin-opts", "client-fingerprint"]
        case "vmess": protocolForbidden = ["global-padding", "authenticated-length", "encryption", "reality-opts"]
        case "vless": protocolForbidden = ["encryption"]
        case "trojan": protocolForbidden = ["ss-opts", "encryption", "flow", "reality-opts"]
        case "hysteria2": protocolForbidden = ["cwnd", "udp-mtu", "sni-guard", "pinSHA256", "client-fingerprint", "reality-opts"]
        case "tuic": protocolForbidden = ["token", "ip", "disable-sni", "fast-open", "max-open-streams", "max-udp-relay-packet-size", "request-timeout", "reality-opts"]
        case "http": protocolForbidden = ["headers", "reality-opts"]
        default: protocolForbidden = ["reality-opts"]
        }
        let tlsForbidden = tlsOn
            ? ["name-cert-verify", "fingerprint", "certificate", "private-key", "ca", "ca-str", "ech-opts", "shadow-tls-opts", "restls-opts", "jls-opts", "tlsmirror-opts"]
            : ["client-fingerprint", "fingerprint", "ech-opts", "reality-opts"]

        for field in protocolForbidden + tlsForbidden {
            if isActiveYAMLField(field, p[field]) {
                throw unsupportedOption(kind, field)
            }
        }
        if kind == "ss", let ver = p["udp-over-tcp-version"], !ver.isNull, ver.intValue != 2 {
            throw unsupportedOption(kind, "udp-over-tcp-version")
        }

        let alpn = try parseALPN(p["alpn"], kind: kind, tlsOn: tlsOn)
        let realityOpts = (kind == "vless") ? try parseRealityOpts(p["reality-opts"], kind: kind) : nil
        if realityOpts != nil && !tlsOn {
            throw unsupportedOption(kind, "reality-opts")
        }

        let explicitSNI: String?
        if kind == "vmess" || kind == "vless" {
            explicitSNI = nonEmptyString(p["servername"]) ?? nonEmptyString(p["sni"])
        } else {
            explicitSNI = nonEmptyString(p["sni"]) ?? nonEmptyString(p["servername"])
        }
        let wsHost = ((transport?["headers"] as? [String: String])?["Host"])
        let serverName = explicitSNI ?? wsHost ?? server

        var tlsDict: [String: Any]?
        if tlsOn {
            var tls: [String: Any] = [
                "enabled": true,
                "server_name": serverName,
                "insecure": try parseOptionalBool(p["skip-cert-verify"], kind: kind, field: "skip-cert-verify") ?? false
            ]
            if let alpn { tls["alpn"] = alpn }

            let rawFP = nonEmptyString(p["client-fingerprint"]) ?? (kind != "hysteria2" && kind != "tuic" ? globalFP : nil)
            if let realityOpts {
                tls["reality"] = realityOpts
                tls["utls"] = ["enabled": true, "fingerprint": rawFP ?? "chrome"]
            } else if let fp = rawFP, ["vless", "vmess", "trojan", "anytls"].contains(kind) {
                tls["utls"] = ["enabled": true, "fingerprint": fp]
            }
            tlsDict = tls
        }

        var out: [String: Any]
        switch kind {
        case "hysteria2":
            guard let password = p["password"]?.scalarString, !password.isEmpty else {
                throw unsupportedOption(kind, "password")
            }
            out = [
                "type": "hysteria2",
                "tag": name,
                "server": server,
                "password": password,
                "tls": tlsDict!
            ]
            if let portsVal = p["ports"], !portsVal.isNull {
                guard let portsRaw = portsVal.scalarString?.trimmingCharacters(in: .whitespacesAndNewlines), !portsRaw.isEmpty else {
                    throw unsupportedOption(kind, "ports")
                }
                out["server_ports"] = try parseServerPorts(portsRaw, kind: kind)
            } else {
                out["server_port"] = port
            }
            if let hopVal = p["hop-interval"], !hopVal.isNull {
                out["hop_interval"] = try parseDurationString(hopVal, kind: kind, field: "hop-interval")
            }
            if let up = try parseBandwidthMbps(p["up"], kind: kind, field: "up") {
                out["up_mbps"] = up
            }
            if let down = try parseBandwidthMbps(p["down"], kind: kind, field: "down") {
                out["down_mbps"] = down
            }
            let obfs = p["obfs"]?.stringValue ?? ""
            let obfsPass = p["obfs-password"]?.scalarString ?? ""
            switch obfs {
            case "":
                if !obfsPass.isEmpty { throw unsupportedOption(kind, "obfs-password") }
            case "salamander":
                guard !obfsPass.isEmpty else { throw unsupportedOption(kind, "obfs-password") }
                out["obfs"] = ["type": "salamander", "password": obfsPass]
            default:
                throw unsupportedOption(kind, "obfs")
            }

        case "vless":
            guard let uuid = p["uuid"]?.stringValue, !uuid.isEmpty else {
                throw unsupportedOption(kind, "uuid")
            }
            out = [
                "type": "vless",
                "tag": name,
                "server": server,
                "server_port": port,
                "uuid": uuid
            ]
            if let flow = nonEmptyString(p["flow"]) {
                guard flow == "xtls-rprx-vision" else { throw unsupportedOption(kind, "flow") }
                guard tlsOn && transport == nil else { throw unsupportedOption(kind, "flow") }
                out["flow"] = flow
            }
            if let packetEncoding = nonEmptyString(p["packet-encoding"]) {
                guard ["xudp", "packetaddr"].contains(packetEncoding) else {
                    throw unsupportedOption(kind, "packet-encoding")
                }
                out["packet_encoding"] = packetEncoding
            }
            if let transport { out["transport"] = transport }
            if let tlsDict { out["tls"] = tlsDict }

        case "trojan":
            guard let password = p["password"]?.scalarString, !password.isEmpty else {
                throw unsupportedOption(kind, "password")
            }
            out = [
                "type": "trojan",
                "tag": name,
                "server": server,
                "server_port": port,
                "password": password,
                "tls": tlsDict!
            ]
            if let transport { out["transport"] = transport }

        case "ss":
            let cipher = nonEmptyString(p["cipher"]) ?? "aes-128-gcm"
            let password = p["password"]?.scalarString ?? ""
            let uot: Bool?
            if let raw = p["udp-over-tcp"], !raw.isNull {
                guard let b = raw.boolValue else { throw unsupportedOption(kind, "udp-over-tcp") }
                uot = b
            } else {
                uot = nil
            }
            out = [
                "type": "shadowsocks",
                "tag": name,
                "server": server,
                "server_port": port,
                "method": cipher,
                "password": password
            ]
            if ["aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"].contains(cipher) {
                out["udp_over_tcp"] = uot ?? false
            } else if uot == true {
                throw unsupportedOption(kind, "udp-over-tcp")
            }

        case "vmess":
            guard let uuid = p["uuid"]?.stringValue, !uuid.isEmpty else {
                throw unsupportedOption(kind, "uuid")
            }
            let alterId = p["alterId"]?.intValue ?? p["alter_id"]?.intValue ?? 0
            out = [
                "type": "vmess",
                "tag": name,
                "server": server,
                "server_port": port,
                "uuid": uuid,
                "security": nonEmptyString(p["cipher"]) ?? "auto",
                "alter_id": alterId
            ]
            if let transport { out["transport"] = transport }
            if let tlsDict { out["tls"] = tlsDict }

        case "tuic":
            guard let uuid = p["uuid"]?.stringValue, !uuid.isEmpty else {
                throw unsupportedOption(kind, "uuid")
            }
            out = [
                "type": "tuic",
                "tag": name,
                "server": server,
                "server_port": port,
                "uuid": uuid,
                "tls": tlsDict!
            ]
            if let pw = p["password"]?.scalarString, !pw.isEmpty {
                out["password"] = pw
            }
            if let ccVal = p["congestion-controller"], !ccVal.isNull {
                guard let cc = ccVal.stringValue, ["bbr", "cubic", "new_reno"].contains(cc) else {
                    throw unsupportedOption(kind, "congestion-controller")
                }
                out["congestion_control"] = cc
            }
            if let modeVal = p["udp-relay-mode"], !modeVal.isNull {
                guard let mode = modeVal.stringValue, ["native", "quic"].contains(mode) else {
                    throw unsupportedOption(kind, "udp-relay-mode")
                }
                out["udp_relay_mode"] = mode
            }
            if let reduce = p["reduce-rtt"], !reduce.isNull {
                guard let b = reduce.boolValue else { throw unsupportedOption(kind, "reduce-rtt") }
                if b { out["zero_rtt_handshake"] = true }
            }
            if let hb = p["heartbeat-interval"], !hb.isNull {
                guard let ms = hb.intValue, ms > 0 else { throw unsupportedOption(kind, "heartbeat-interval") }
                out["heartbeat"] = "\(ms)ms"
            }

        case "anytls":
            guard let password = p["password"]?.scalarString, !password.isEmpty else {
                throw unsupportedOption(kind, "password")
            }
            out = [
                "type": "anytls",
                "tag": name,
                "server": server,
                "server_port": port,
                "password": password,
                "tls": tlsDict!
            ]
            if let check = p["idle-session-check-interval"], !check.isNull {
                out["idle_session_check_interval"] = try parseDurationString(check, kind: kind, field: "idle-session-check-interval")
            }
            if let timeout = p["idle-session-timeout"], !timeout.isNull {
                out["idle_session_timeout"] = try parseDurationString(timeout, kind: kind, field: "idle-session-timeout")
            }
            if let minIdle = p["min-idle-session"]?.intValue, minIdle >= 0 {
                out["min_idle_session"] = minIdle
            }

        case "http":
            out = ["type": "http", "tag": name, "server": server, "server_port": port]
            if let u = p["username"]?.scalarString { out["username"] = u }
            if let pw = p["password"]?.scalarString { out["password"] = pw }
            if let tlsDict { out["tls"] = tlsDict }

        case "socks5":
            out = ["type": "socks", "tag": name, "server": server, "server_port": port, "version": "5"]
            if let u = p["username"]?.scalarString { out["username"] = u }
            if let pw = p["password"]?.scalarString { out["password"] = pw }

        default:
            throw ConfigurationError(message: "不支持的代理类型：\(kind)。")
        }

        if try parseOptionalBool(p["udp"], kind: kind, field: "udp") == false && kind != "http" {
            out["network"] = "tcp"
        }
        return out
    }

    private static func parseRealityOpts(_ value: YAMLValue?, kind: String) throws -> [String: Any]? {
        guard let value, !value.isNull else { return nil }
        guard let opts = value.objectValue else { throw unsupportedOption(kind, "reality-opts") }
        if opts.isEmpty { return nil }
        for key in opts.keys where key != "public-key" && key != "short-id" {
            throw unsupportedOption(kind, "reality-opts.\(key)")
        }
        guard let pbk = opts["public-key"]?.stringValue, !pbk.isEmpty,
              let keyData = ShareLinkParser.decodeBase64URLBytes(pbk), keyData.count == 32 else {
            throw unsupportedOption(kind, "reality-opts.public-key")
        }
        var out: [String: Any] = [
            "enabled": true,
            "public_key": ShareLinkParser.encodeBase64URLNoPad(keyData)
        ]
        if let sidVal = opts["short-id"], !sidVal.isNull {
            guard let sid = sidVal.scalarString else {
                throw unsupportedOption(kind, "reality-opts.short-id")
            }
            if !sid.isEmpty {
                guard sid.count <= 16 && sid.count % 2 == 0,
                      sid.utf8.allSatisfy({ ($0 >= 0x30 && $0 <= 0x39) || ($0 >= 0x41 && $0 <= 0x46) || ($0 >= 0x61 && $0 <= 0x66) }) else {
                    throw unsupportedOption(kind, "reality-opts.short-id")
                }
                out["short_id"] = sid
            }
        }
        return out
    }

    private static func convertWSTransport(_ p: [String: YAMLValue], server: String, kind: String) throws -> [String: Any] {
        var transport: [String: Any] = ["type": "ws", "path": "/"]
        var headers: [String: String] = [:]
        if let rawOpts = p["ws-opts"], !rawOpts.isNull {
            guard let opts = rawOpts.objectValue else { throw unsupportedOption(kind, "ws-opts") }
            for (key, value) in opts {
                switch key {
                case "path":
                    guard let path = value.stringValue else { throw unsupportedOption(kind, "ws-opts.path") }
                    if path.contains("?") || path.contains("#") || path.contains("%")
                        || path.hasPrefix("//")
                        || (path.split(separator: "/", omittingEmptySubsequences: false).first?.contains(":") == true)
                        || path.unicodeScalars.contains(where: { $0.value < 0x20 || $0.value == 0x7F }) {
                        throw unsupportedOption(kind, "ws-opts.path")
                    }
                    if !path.isEmpty {
                        transport["path"] = path
                    }
                case "headers":
                    guard let map = value.objectValue else { throw unsupportedOption(kind, "ws-opts.headers") }
                    for (rawName, rawVal) in map {
                        let headerName = rawName.lowercased() == "host" ? "Host" : rawName.lowercased()
                        guard let text = rawVal.scalarString,
                              !headerName.isEmpty,
                              headerName != "connection",
                              headerName != "upgrade",
                              !headerName.hasPrefix("sec-websocket-"),
                              !text.utf8.contains(where: { $0 == 127 || ($0 < 32 && $0 != 9) }) else {
                            throw unsupportedOption(kind, "ws-opts.headers")
                        }
                        if headers.updateValue(text, forKey: headerName) != nil {
                            throw unsupportedOption(kind, "ws-opts.headers")
                        }
                    }
                    if headers["Host"] == "" { headers.removeValue(forKey: "Host") }
                case "max-early-data":
                    if let n = value.intValue, n > 0 {
                        transport["max_early_data"] = n
                    } else if value.intValue != 0 && !value.isNull {
                        throw unsupportedOption(kind, "ws-opts.max-early-data")
                    }
                case "early-data-header-name":
                    if let s = value.stringValue, !s.isEmpty {
                        transport["early_data_header_name"] = s
                    }
                case "v2ray-http-upgrade", "v2ray-http-upgrade-fast-open":
                    if value.boolValue == true {
                        throw unsupportedOption(kind, "ws-opts.\(key)")
                    }
                default:
                    throw unsupportedOption(kind, "ws-opts")
                }
            }
        }
        if headers["Host"] == nil {
            headers["Host"] = server
        }
        transport["headers"] = headers
        return transport
    }

    private static func convertGRPCTransport(_ p: [String: YAMLValue], kind: String) throws -> [String: Any] {
        var serviceName = ""
        if let rawOpts = p["grpc-opts"], !rawOpts.isNull {
            guard let opts = rawOpts.objectValue else { throw unsupportedOption(kind, "grpc-opts") }
            for (key, value) in opts {
                switch key {
                case "grpc-service-name":
                    guard let s = value.stringValue else { throw unsupportedOption(kind, "grpc-opts.grpc-service-name") }
                    serviceName = s
                default:
                    throw unsupportedOption(kind, "grpc-opts")
                }
            }
        }
        return ["type": "grpc", "service_name": serviceName]
    }

    private static func nonEmptyString(_ value: YAMLValue?) -> String? {
        value?.stringValue.flatMap { $0.isEmpty ? nil : $0 }
    }

    // MARK: - Groups

    private static func extractGroupMembers(_ g: [String: YAMLValue], groupName: String) throws -> [String] {
        guard let raw = g["proxies"], !raw.isNull else { return [] }
        guard let list = raw.arrayValue else {
            throw ConfigurationError(message: "策略组「\(groupName)」的 proxies 字段必须是列表。")
        }
        var members: [String] = []
        for item in list {
            guard let name = item.stringValue else {
                throw ConfigurationError(message: "策略组「\(groupName)」包含非字符串成员。")
            }
            members.append(name)
        }
        return members
    }

    private static func convertGroup(
        _ g: [String: YAMLValue],
        name: String,
        liveDeclared: Set<String>,
        usableProxyNames: [String],
        skippedProxyNames: Set<String>,
        emptiedGroups: Set<String>,
        warnings: inout [String]
    ) throws -> [String: Any] {
        guard let kind = g["type"]?.stringValue?.lowercased(), !kind.isEmpty else {
            throw ConfigurationError(message: "策略组「\(name)」缺少 type 字段。")
        }

        if let use = g["use"]?.arrayValue, !use.isEmpty {
            throw ConfigurationError(message: "策略组「\(name)」使用了 proxy-provider（use），iOS 端暂不支持展开。")
        }
        if g["include-all"]?.boolValue == true {
            throw ConfigurationError(message: "策略组「\(name)」使用了 include-all，iOS 端暂不支持展开提供者节点。")
        }
        if isActiveYAMLField("include-all-providers", g["include-all-providers"]) {
            throw ConfigurationError(message: "策略组「\(name)」使用了 include-all-providers，iOS 端暂不支持。")
        }
        let includeAllProxies = g["include-all-proxies"]?.boolValue ?? false
        if includeAllProxies, let filter = g["filter"]?.stringValue, !filter.isEmpty {
            throw ConfigurationError(message: "策略组「\(name)」使用了 filter，iOS 端暂不支持等价过滤。")
        }
        for field in ["exclude-filter", "exclude-type"] {
            if let s = g[field]?.stringValue, !s.isEmpty {
                throw ConfigurationError(message: "策略组「\(name)」使用了 \(field)，iOS 端暂不支持等价过滤。")
            }
        }
        if g["disable-udp"]?.boolValue == true {
            throw ConfigurationError(message: "策略组「\(name)」设置了 disable-udp，sing-box 无等价字段。")
        }
        if let expected = g["expected-status"], !expected.isNull {
            let trimmed = expected.scalarString?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            if trimmed != "" && trimmed != "*" {
                throw ConfigurationError(message: "策略组「\(name)」设置了 expected-status，sing-box urltest 无等价字段。")
            }
        }
        if g["lazy"]?.boolValue == false {
            throw ConfigurationError(message: "策略组「\(name)」设置了 lazy: false，sing-box urltest 无等价字段。")
        }
        if let fallback = g["empty-fallback"]?.stringValue, !fallback.isEmpty && fallback != "COMPATIBLE" {
            throw ConfigurationError(message: "策略组「\(name)」设置了 empty-fallback，sing-box 无等价字段。")
        }
        if let timeout = g["timeout"]?.intValue, timeout > 0 {
            throw ConfigurationError(message: "策略组「\(name)」设置了 timeout，sing-box 无逐组超时字段。")
        }
        if let maxFailed = g["max-failed-times"]?.intValue, maxFailed > 0 {
            throw ConfigurationError(message: "策略组「\(name)」设置了 max-failed-times，sing-box 无等价字段。")
        }

        let explicit = try extractGroupMembers(g, groupName: name)
            .filter { !skippedProxyNames.contains($0) && !emptiedGroups.contains($0) }
        var members = explicit
        if includeAllProxies {
            members.append(contentsOf: usableProxyNames)
        }
        guard !members.isEmpty else {
            throw ConfigurationError(message: "策略组「\(name)」没有可用成员。")
        }
        for member in members {
            guard liveDeclared.contains(member) else {
                throw ConfigurationError(message: "策略组「\(name)」引用了不存在的成员「\(member)」。")
            }
        }

        switch kind {
        case "select":
            let defaultSelected = g["default-selected"]?.stringValue
            let chosen = defaultSelected.flatMap { candidate in members.contains(candidate) ? candidate : nil } ?? members[0]
            return [
                "type": "selector",
                "tag": name,
                "outbounds": members,
                "default": chosen
            ]

        case "url-test":
            let maxIntervalSeconds: Int64 = 365 * 24 * 3600
            let intervalSeconds: Int64
            if let rawInterval = g["interval"], !rawInterval.isNull {
                guard let n = rawInterval.intValue, n >= 0 && n <= maxIntervalSeconds else {
                    throw ConfigurationError(message: "策略组「\(name)」的 interval 参数无效。")
                }
                intervalSeconds = n == 0 ? 300 : n
            } else {
                intervalSeconds = 300
            }

            let tolerance: Int
            if let rawTol = g["tolerance"], !rawTol.isNull {
                guard let n = rawTol.intValue, n >= 0 && n <= 65535 else {
                    throw ConfigurationError(message: "策略组「\(name)」的 tolerance 参数无效。")
                }
                if n == 0 {
                    tolerance = 50
                    warnings.append("策略组「\(name)」未设置正数 tolerance，已按 sing-box 默认值 50ms 适配。")
                } else {
                    tolerance = Int(n)
                }
            } else {
                tolerance = 50
                warnings.append("策略组「\(name)」未配置 tolerance，已按 sing-box 默认值 50ms 适配。")
            }

            var outbound: [String: Any] = [
                "type": "urltest",
                "tag": name,
                "outbounds": members,
                "url": nonEmptyString(g["url"]) ?? defaultTestURL,
                "interval": "\(intervalSeconds)s",
                "tolerance": tolerance
            ]
            if intervalSeconds > 1800 {
                outbound["idle_timeout"] = "\(intervalSeconds)s"
            }
            return outbound

        case "fallback", "load-balance":
            throw ConfigurationError(message: "策略组「\(name)」类型 \(kind) 在 sing-box 中无等价转换。")

        default:
            throw ConfigurationError(message: "不支持的策略组类型：\(kind)。")
        }
    }

    // MARK: - Rules

    private static func rejectProcessRulesInRawRules(_ rawRules: [YAMLValue]) throws {
        for item in rawRules {
            guard let text = item.stringValue else { continue }
            let kind = text.split(separator: ",", maxSplits: 1, omittingEmptySubsequences: false)
                .first?
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .uppercased() ?? ""
            if processRuleTypes.contains(kind) {
                throw ConfigurationError(message: "普通 iOS 环境不支持此配置中的进程或应用匹配规则。")
            }
        }
    }

    private struct CompactRule {
        let key: String
        var values: [String] // or port ints stored as string for port
        let isIntValues: Bool
        let isBoolFlag: Bool
        let target: String
        let action: String? // "reject" / "reject-drop"
    }

    private static func convertRules(
        _ rawRules: [YAMLValue],
        liveDeclared: Set<String>,
        defaultFinal: String
    ) throws -> (rules: [[String: Any]], finalOut: String, matchIsReject: Bool, ruleSets: Set<String>) {
        var compact: [CompactRule] = []
        var finalOut = defaultFinal
        var matchIsReject = false
        var ruleSets: Set<String> = []
        var seenMatch = false

        let noResolveAllowed: Set<String> = ["IP-CIDR", "IP-CIDR6", "GEOIP", "SRC-IP-CIDR"]

        for (index, item) in rawRules.enumerated() {
            let lineNo = index + 1
            guard let text = item.stringValue else {
                throw ConfigurationError(message: "rules 第 \(lineNo) 条必须是字符串规则。")
            }
            let parts = text.split(separator: ",", omittingEmptySubsequences: false)
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            guard let rawKind = parts.first, !rawKind.isEmpty else {
                throw ConfigurationError(message: "rules 第 \(lineNo) 条缺少规则类型。")
            }
            let kind = rawKind.uppercased()
            if processRuleTypes.contains(kind) {
                throw ConfigurationError(message: "普通 iOS 环境不支持此配置中的进程或应用匹配规则。")
            }

            if kind == "MATCH" {
                guard parts.count == 2, !parts[1].isEmpty else {
                    throw ConfigurationError(message: "rules 第 \(lineNo) 条 MATCH 格式无效。")
                }
                guard !seenMatch && index + 1 == rawRules.count else {
                    throw ConfigurationError(message: "rules 第 \(lineNo) 条：MATCH 必须位于最后且只能出现一次。")
                }
                let target = parts[1]
                try validateRuleTarget(target, liveDeclared: liveDeclared, lineNo: lineNo)
                seenMatch = true
                if target == "REJECT" {
                    compact.append(CompactRule(key: "match", values: [], isIntValues: false, isBoolFlag: true, target: target, action: "reject"))
                    finalOut = "DIRECT"
                    matchIsReject = true
                } else if target == "REJECT-DROP" {
                    compact.append(CompactRule(key: "match", values: [], isIntValues: false, isBoolFlag: true, target: target, action: "reject-drop"))
                    finalOut = "DIRECT"
                    matchIsReject = true
                } else {
                    finalOut = target
                }
                continue
            }

            guard parts.count == 3 || parts.count == 4 else {
                throw ConfigurationError(message: "rules 第 \(lineNo) 条格式无效或包含不支持的参数。")
            }
            let payload = parts[1]
            let target = parts[2]
            guard !payload.isEmpty else {
                throw ConfigurationError(message: "rules 第 \(lineNo) 条缺少匹配参数。")
            }
            try validateRuleTarget(target, liveDeclared: liveDeclared, lineNo: lineNo)
            if parts.count == 4 {
                let extra = parts[3].lowercased()
                guard extra == "no-resolve" && noResolveAllowed.contains(kind) else {
                    throw ConfigurationError(message: "rules 第 \(lineNo) 条包含当前无法等价转换的额外参数。")
                }
            }

            let action: String?
            if target == "REJECT" { action = "reject" }
            else if target == "REJECT-DROP" { action = "reject-drop" }
            else { action = nil }

            let entry: CompactRule
            switch kind {
            case "DOMAIN":
                entry = CompactRule(key: "domain", values: [payload], isIntValues: false, isBoolFlag: false, target: target, action: action)
            case "DOMAIN-SUFFIX":
                entry = CompactRule(key: "domain_suffix", values: [payload], isIntValues: false, isBoolFlag: false, target: target, action: action)
            case "DOMAIN-KEYWORD":
                entry = CompactRule(key: "domain_keyword", values: [payload], isIntValues: false, isBoolFlag: false, target: target, action: action)
            case "DOMAIN-REGEX":
                entry = CompactRule(key: "domain_regex", values: [payload], isIntValues: false, isBoolFlag: false, target: target, action: action)
            case "IP-CIDR", "IP-CIDR6":
                entry = CompactRule(key: "ip_cidr", values: [payload], isIntValues: false, isBoolFlag: false, target: target, action: action)
            case "SRC-IP-CIDR":
                entry = CompactRule(key: "source_ip_cidr", values: [payload], isIntValues: false, isBoolFlag: false, target: target, action: action)
            case "GEOIP":
                let lower = payload.lowercased()
                if lower == "lan" {
                    entry = CompactRule(key: "ip_is_private", values: [], isIntValues: false, isBoolFlag: true, target: target, action: action)
                } else {
                    guard isValidGeoIPPayload(lower) else {
                        throw ConfigurationError(message: "rules 第 \(lineNo) 条：GEOIP 参数无效。")
                    }
                    let tag = "geoip-\(lower)"
                    ruleSets.insert(tag)
                    entry = CompactRule(key: "rule_set", values: [tag], isIntValues: false, isBoolFlag: false, target: target, action: action)
                }
            case "GEOSITE":
                let lower = payload.lowercased()
                guard isValidGeoSitePayload(lower) else {
                    throw ConfigurationError(message: "rules 第 \(lineNo) 条：GEOSITE 参数无效。")
                }
                let tag = "geosite-\(lower)"
                ruleSets.insert(tag)
                entry = CompactRule(key: "rule_set", values: [tag], isIntValues: false, isBoolFlag: false, target: target, action: action)
            case "DST-PORT":
                entry = try makePortRule(key: "port", rangeKey: "port_range", payload: payload, target: target, action: action, lineNo: lineNo)
            case "SRC-PORT":
                entry = try makePortRule(key: "source_port", rangeKey: "source_port_range", payload: payload, target: target, action: action, lineNo: lineNo)
            case "NETWORK":
                let lower = payload.lowercased()
                guard lower == "tcp" || lower == "udp" else {
                    throw ConfigurationError(message: "rules 第 \(lineNo) 条：NETWORK 参数无效。")
                }
                entry = CompactRule(key: "network", values: [lower], isIntValues: false, isBoolFlag: false, target: target, action: action)
            default:
                throw ConfigurationError(message: "不支持的规则类型（第 \(lineNo) 条）：\(kind)。")
            }

            // Merge strictly adjacent rules with identical matcher key and target to preserve exact precedence.
            if let last = compact.last,
               !entry.isBoolFlag,
               !last.isBoolFlag,
               last.key == entry.key,
               last.target == entry.target,
               last.action == entry.action,
               last.isIntValues == entry.isIntValues {
                compact[compact.count - 1].values.append(contentsOf: entry.values)
            } else {
                compact.append(entry)
            }
        }

        let rules: [[String: Any]] = compact.map { item in
            var dict: [String: Any] = [:]
            if item.key == "ip_is_private" {
                dict["ip_is_private"] = true
            } else if item.key != "match" {
                if item.isIntValues {
                    dict[item.key] = item.values.compactMap(Int.init)
                } else {
                    dict[item.key] = item.values
                }
            }
            if item.action == "reject" {
                dict["action"] = "reject"
            } else if item.action == "reject-drop" {
                dict["action"] = "reject"
                dict["method"] = "drop"
            } else {
                dict["outbound"] = item.target
            }
            return dict
        }

        return (rules, finalOut, matchIsReject, ruleSets)
    }

    private static func validateRuleTarget(_ target: String, liveDeclared: Set<String>, lineNo: Int) throws {
        guard target == "DIRECT" || target == "REJECT" || target == "REJECT-DROP" || liveDeclared.contains(target) else {
            throw ConfigurationError(message: "rules 第 \(lineNo) 条的目标出站「\(target)」未定义或已被移除。")
        }
    }

    private static func makePortRule(key: String, rangeKey: String, payload: String, target: String, action: String?, lineNo: Int) throws -> CompactRule {
        let normalized = payload.replacingOccurrences(of: ":", with: "-")
        let bounds = normalized.split(separator: "-", omittingEmptySubsequences: false)
        if bounds.count == 2 {
            guard let start = Int(bounds[0]), let end = Int(bounds[1]),
                  start > 0 && start <= 65535, end >= start && end <= 65535 else {
                throw ConfigurationError(message: "rules 第 \(lineNo) 条：端口范围无效。")
            }
            return CompactRule(key: rangeKey, values: ["\(start):\(end)"], isIntValues: false, isBoolFlag: false, target: target, action: action)
        }
        guard let port = Int(payload), port > 0 && port <= 65535 else {
            throw ConfigurationError(message: "rules 第 \(lineNo) 条：端口无效。")
        }
        return CompactRule(key: key, values: [String(port)], isIntValues: true, isBoolFlag: false, target: target, action: action)
    }

    private static func isValidGeoIPPayload(_ value: String) -> Bool {
        guard !value.isEmpty && value.count <= 64 else { return false }
        let bytes = Array(value.utf8)
        guard isASCIIAlnum(bytes[0]) else { return false }
        return bytes.allSatisfy { isASCIIAlnum($0) || $0 == 0x2D || $0 == 0x5F }
    }

    private static func isValidGeoSitePayload(_ value: String) -> Bool {
        guard !value.isEmpty && value.count <= 128, !value.contains("..") else { return false }
        let bytes = Array(value.utf8)
        guard isASCIIAlnum(bytes[0]) else { return false }
        return bytes.allSatisfy { isASCIIAlnum($0) || $0 == 0x2D || $0 == 0x5F || $0 == 0x21 || $0 == 0x40 }
    }

    private static func isASCIIAlnum(_ byte: UInt8) -> Bool {
        (byte >= 0x30 && byte <= 0x39)
            || (byte >= 0x41 && byte <= 0x5A)
            || (byte >= 0x61 && byte <= 0x7A)
    }

    private static func makeRuleSetDefinition(tag: String, detour: String) -> [String: Any]? {
        let rel: String
        if tag.hasPrefix("geoip-") {
            let code = String(tag.dropFirst("geoip-".count))
            guard isValidGeoIPPayload(code) else { return nil }
            rel = "geo/geoip/\(code).srs"
        } else if tag.hasPrefix("geosite-") {
            let name = String(tag.dropFirst("geosite-".count))
            guard isValidGeoSitePayload(name) else { return nil }
            rel = "geo/geosite/\(name).srs"
        } else {
            return nil
        }
        var def: [String: Any] = [
            "type": "remote",
            "tag": tag,
            "format": "binary",
            "url": "\(jsDelivrRuleSetPrefix)/\(rel)",
            "update_interval": "24h"
        ]
        if detour != "DIRECT" {
            def["download_detour"] = detour
        }
        return def
    }
}
