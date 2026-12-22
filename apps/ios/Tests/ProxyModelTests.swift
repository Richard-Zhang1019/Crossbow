import XCTest
@testable import CrossbowMobileShared

final class ProxyModelTests: XCTestCase {
    private func sampleConfig(
        dnsFakeIP: Bool = false,
        customDirectTag: String = "direct",
        includeSelectors: Bool = true
    ) throws -> Data {
        var dns: [String: Any] = [
            "servers": [["type": "udp", "tag": "local", "server": "223.5.5.5"]],
            "final": "local"
        ]
        if dnsFakeIP {
            dns["fakeip"] = ["enabled": true, "inet4_range": "198.18.0.0/15"]
        }
        var outbounds: [[String: Any]] = [
            ["type": "vless", "tag": "HK-01", "server": "hk.example.com", "server_port": 443, "uuid": "00000000-0000-0000-0000-000000000001"],
            ["type": "trojan", "tag": "JP-Tokyo", "server": "jp.example.com", "server_port": 443, "password": "secret"],
            ["type": "trojan", "tag": "JP-Tokyo", "server": "jp-dup.example.com", "server_port": 443, "password": "dup"],
            ["type": "vless", "tag": "Node-01", "server": "other.example.com", "server_port": 443, "uuid": "00000000-0000-0000-0000-000000000002"],
            ["type": "direct", "tag": customDirectTag]
        ]
        if includeSelectors {
            outbounds.append([
                "type": "urltest",
                "tag": "auto-urltest",
                "outbounds": ["HK-01", "JP-Tokyo"]
            ])
            outbounds.append([
                "type": "selector",
                "tag": "primary-select",
                "outbounds": ["auto-urltest", "HK-01", "JP-Tokyo"],
                "default": "HK-01"
            ])
            outbounds.append([
                "type": "selector",
                "tag": "media-select",
                "outbounds": ["HK-01", "Node-01"],
                "default": "Node-01"
            ])
        }
        let routeFinal = includeSelectors ? "primary-select" : "HK-01"
        let object: [String: Any] = [
            "dns": dns,
            "outbounds": outbounds,
            "route": [
                "final": routeFinal,
                "rules": [
                    ["domain_suffix": ["cn"], "outbound": customDirectTag]
                ]
            ]
        ]
        return try JSONSerialization.data(withJSONObject: object)
    }

    func testInspectDeduplicatesTagsAndDetectsDNSMode() throws {
        let fakeSnapshot = try ConfigurationSnapshot(name: "fakeip", data: try sampleConfig(dnsFakeIP: true))
        let parsed = ConfigurationInspector.inspect(snapshot: fakeSnapshot)
        XCTAssertEqual(parsed.dnsMode, .fakeip)
        XCTAssertEqual(parsed.nodes.map(\.id), ["HK-01", "JP-Tokyo", "Node-01"])
        XCTAssertEqual(parsed.groups.map(\.id), ["auto-urltest", "primary-select", "media-select"])
        XCTAssertEqual(parsed.groups.first(where: { $0.id == "auto-urltest" })?.isSelectable, false)
        XCTAssertEqual(parsed.groups.first(where: { $0.id == "primary-select" })?.isSelectable, true)
        XCTAssertEqual(parsed.routeMode, .rule)

        let customSnapshot = try ConfigurationSnapshot(name: "custom", data: try sampleConfig(dnsFakeIP: false))
        XCTAssertEqual(ConfigurationInspector.inspect(snapshot: customSnapshot).dnsMode, .custom)

        let noGroups = try ConfigurationSnapshot(name: "flat", data: try sampleConfig(includeSelectors: false))
        let flatParsed = ConfigurationInspector.inspect(snapshot: noGroups)
        XCTAssertEqual(flatParsed.groups.count, 1)
        XCTAssertEqual(flatParsed.groups[0].id, "proxy")
        XCTAssertEqual(flatParsed.groups[0].selectedTag, "HK-01")
    }

    func testRegionParsingUsesASCIIWordBoundaries() throws {
        let config: [String: Any] = [
            "dns": ["servers": [["type": "udp", "tag": "local", "server": "223.5.5.5"]], "final": "local"],
            "outbounds": [
                ["type": "vless", "tag": "Node-01", "server": "a.example", "server_port": 443],
                ["type": "vless", "tag": "Direct-Line", "server": "b.example", "server_port": 443],
                ["type": "vless", "tag": "Free Proxy", "server": "c.example", "server_port": 443],
                ["type": "vless", "tag": "Plus-01", "server": "d.example", "server_port": 443],
                ["type": "vless", "tag": "Fukuoka", "server": "e.example", "server_port": 443],
                ["type": "vless", "tag": "Only", "server": "f.example", "server_port": 443],
                ["type": "vless", "tag": "HK-01", "server": "g.example", "server_port": 443],
                ["type": "vless", "tag": "香港 01", "server": "h.example", "server_port": 443],
                ["type": "vless", "tag": "JP-Tokyo", "server": "i.example", "server_port": 443],
                ["type": "vless", "tag": "US-West", "server": "j.example", "server_port": 443],
                ["type": "vless", "tag": "DE-Frankfurt", "server": "k.example", "server_port": 443],
                ["type": "vless", "tag": "🇬🇧 London", "server": "l.example", "server_port": 443]
            ],
            "route": ["final": "HK-01"]
        ]
        let snapshot = try ConfigurationSnapshot(name: "regions", data: JSONSerialization.data(withJSONObject: config))
        let byID = Dictionary(uniqueKeysWithValues: ConfigurationInspector.inspect(snapshot: snapshot).nodes.map { ($0.id, $0) })

        for falsePositive in ["Node-01", "Direct-Line", "Free Proxy", "Plus-01", "Fukuoka", "Only"] {
            XCTAssertEqual(byID[falsePositive]?.region, "其他", "\(falsePositive) must not false-match region code")
            XCTAssertEqual(byID[falsePositive]?.flag, "🌐")
        }
        XCTAssertEqual(byID["HK-01"]?.region, "香港")
        XCTAssertEqual(byID["香港 01"]?.region, "香港")
        XCTAssertEqual(byID["JP-Tokyo"]?.region, "日本")
        XCTAssertEqual(byID["US-West"]?.region, "美国")
        XCTAssertEqual(byID["DE-Frankfurt"]?.region, "欧洲")
        XCTAssertEqual(byID["🇬🇧 London"]?.region, "欧洲")
        XCTAssertEqual(byID["🇬🇧 London"]?.flag, "🇬🇧")
    }

    func testRewriteRouteIdempotencyModesSelectorsAndTunOptions() throws {
        let base = try ConfigurationSnapshot(name: "main", data: try sampleConfig(customDirectTag: "lan-direct"))

        let directSnap = try ConfigurationInspector.rewriteRoute(
            from: base,
            mode: .direct,
            groupSelections: ["primary-select": "JP-Tokyo", "media-select": "HK-01"],
            primaryGroupID: "primary-select",
            ipv6Enabled: false,
            bypassLan: true
        )
        try directSnap.validate()
        let directObj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(directSnap.config.utf8)) as? [String: Any])
        let directRoute = try XCTUnwrap(directObj["route"] as? [String: Any])
        let directRules = try XCTUnwrap(directRoute["rules"] as? [[String: Any]])
        XCTAssertEqual(directRoute["final"] as? String, "lan-direct")
        XCTAssertEqual(directRules.count, 1)
        XCTAssertEqual(directRules.first?["action"] as? String, "hijack-dns")
        XCTAssertEqual(ConfigurationInspector.inspect(snapshot: directSnap).routeMode, .direct)

        let directInbounds = try XCTUnwrap(directObj["inbounds"] as? [[String: Any]])
        let addresses = try XCTUnwrap(directInbounds.first?["address"] as? [String])
        XCTAssertEqual(addresses, ["172.19.0.1/30"])
        let excluded = try XCTUnwrap(directInbounds.first?["route_exclude_address"] as? [String])
        XCTAssertTrue(excluded.contains("192.168.0.0/16"))
        XCTAssertFalse(excluded.contains("fc00::/7"))

        let globalSnap = try ConfigurationInspector.rewriteRoute(
            from: base,
            mode: .global,
            groupSelections: ["primary-select": "auto", "media-select": "HK-01"],
            primaryGroupID: "primary-select",
            ipv6Enabled: true,
            bypassLan: true
        )
        let globalObj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(globalSnap.config.utf8)) as? [String: Any])
        let globalRoute = try XCTUnwrap(globalObj["route"] as? [String: Any])
        let globalRules = try XCTUnwrap(globalRoute["rules"] as? [[String: Any]])
        XCTAssertEqual(globalRules.count, 1)
        XCTAssertEqual(globalRoute["final"] as? String, "primary-select")
        XCTAssertEqual(ConfigurationInspector.inspect(snapshot: globalSnap).routeMode, .global)
        let globalOutbounds = try XCTUnwrap(globalObj["outbounds"] as? [[String: Any]])
        let primary = globalOutbounds.first(where: { ($0["tag"] as? String) == "primary-select" })
        let media = globalOutbounds.first(where: { ($0["tag"] as? String) == "media-select" })
        XCTAssertEqual(primary?["default"] as? String, "auto-urltest")
        XCTAssertEqual(media?["default"] as? String, "HK-01")

        // Switching back to .rule from base restores all original non-DNS rules without duplicating hijack-dns.
        let ruleSnap = try ConfigurationInspector.rewriteRoute(
            from: base,
            mode: .rule,
            groupSelections: ["primary-select": "JP-Tokyo"],
            primaryGroupID: "primary-select"
        )
        let ruleObj = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(ruleSnap.config.utf8)) as? [String: Any])
        let ruleRules = try XCTUnwrap((ruleObj["route"] as? [String: Any])?["rules"] as? [[String: Any]])
        XCTAssertEqual(ruleRules.filter { ($0["action"] as? String) == "hijack-dns" }.count, 1)
        XCTAssertEqual(ruleRules.filter { ($0["domain_suffix"] as? [String]) == ["cn"] }.count, 1)
        let ruleOutbounds = try XCTUnwrap(ruleObj["outbounds"] as? [[String: Any]])
        let rulePrimary = ruleOutbounds.first(where: { ($0["tag"] as? String) == "primary-select" })
        let ruleMedia = ruleOutbounds.first(where: { ($0["tag"] as? String) == "media-select" })
        XCTAssertEqual(rulePrimary?["default"] as? String, "JP-Tokyo")
        XCTAssertEqual(ruleMedia?["default"] as? String, "Node-01", "Sibling selector must not be clobbered")
    }

    func testSharedFilesPersistenceAndPathTraversalGuard() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let files = try SharedFiles(root: root)

        let snap = try ConfigurationSnapshot(name: "alpha", data: try sampleConfig())
        let first = try files.saveProfileSnapshot(snap, source: .local)
        let updated = try files.saveProfileSnapshot(snap, source: .local)
        XCTAssertEqual(first.id, updated.id)
        XCTAssertEqual(files.listProfiles().count, 1)
        XCTAssertEqual(files.loadBaseSnapshot()?.revision, snap.revision)

        let activated = try files.activateProfile(first)
        XCTAssertEqual(activated.revision, snap.revision)

        let traversal = SavedProfileRecord(
            id: UUID(),
            name: "evil",
            source: .local,
            format: "sing-box JSON",
            nodesCount: 0,
            updatedAt: Date(),
            sourceURL: nil,
            compatWarnings: [],
            fileName: "../evil.json"
        )
        XCTAssertThrowsError(try files.activateProfile(traversal))
        var slash = traversal
        slash.fileName = "a/b.json"
        XCTAssertThrowsError(try files.activateProfile(slash))

        let state = ActiveRoutingState(
            baseRevision: snap.revision,
            mode: .global,
            groupSelections: ["primary-select": "JP-Tokyo"],
            activeProfileID: first.id
        )
        try files.saveRoutingState(state)
        XCTAssertEqual(files.loadRoutingState(), state)
    }
}
