import XCTest
@testable import CrossbowMobileShared

final class ConfigurationTests: XCTestCase {
    func testNativeRuntimeAndAtomicSnapshotRoundtrip() throws {
        let snapshot = try ConfigurationSnapshot(name: "direct", data: ConfigurationSnapshot.directExample)
        let value = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let inbounds = try XCTUnwrap(value["inbounds"] as? [[String: Any]])
        XCTAssertEqual(inbounds.count, 1)
        XCTAssertEqual(inbounds[0]["type"] as? String, "tun")
        XCTAssertEqual(inbounds[0]["auto_route"] as? Bool, true)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let files = try SharedFiles(root: root)
        try files.save(snapshot)
        XCTAssertEqual(try files.load().revision, snapshot.revision)
        var corrupt = try JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot)) as! [String: Any]
        corrupt["config"] = "{}"
        try JSONSerialization.data(withJSONObject: corrupt).write(to: root.appendingPathComponent("active.json"))
        XCTAssertThrowsError(try files.load())
    }
    func testLegacySnapshotMigratesWithoutReplacingCurrentConfiguration() throws {
        let container = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: container) }
        let legacy = try SharedFiles(root: container.appendingPathComponent("Tunnel"))
        let direct = try ConfigurationSnapshot(name: "old", data: ConfigurationSnapshot.directExample)
        try legacy.save(direct)
        let files = try SharedFiles.inAppGroupContainer(container)
        XCTAssertTrue(files.root.path.hasSuffix("Library/Application Support/Crossbow/Tunnel"))
        XCTAssertEqual(try files.load().revision, direct.revision)
        XCTAssertFalse(FileManager.default.fileExists(atPath: legacy.root.appendingPathComponent("active.json").path))
        let current = try ConfigurationSnapshot(name: "current", data: ConfigurationSnapshot.directExample)
        try files.save(current)
        try legacy.save(direct)
        XCTAssertEqual(try SharedFiles.inAppGroupContainer(container).load().revision, current.revision)
    }
    func testInvalidLegacySnapshotDoesNotCreateAnActiveConfiguration() throws {
        let container = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: container) }
        let legacy = try SharedFiles(root: container.appendingPathComponent("Tunnel"))
        try Data("{}".utf8).write(to: legacy.root.appendingPathComponent("active.json"))
        XCTAssertThrowsError(try SharedFiles.inAppGroupContainer(container))
        XCTAssertTrue(FileManager.default.fileExists(atPath: legacy.root.appendingPathComponent("active.json").path))
    }
    func testUnsupportedProcessRulesAndInboundAreNotSilentlyDropped() throws {
        var value = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
        value["route"] = ["rules": [["process_name": ["browser"], "outbound": "direct"]]]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "process", data: JSONSerialization.data(withJSONObject: value)))
        value["route"] = [:]
        value["inbounds"] = [["type": "shadowsocks", "listen_port": 7898]]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "server-inbound", data: JSONSerialization.data(withJSONObject: value)))

        value["inbounds"] = [["type": "tun"], ["type": "socks", "listen_port": 2080], ["type": "mixed", "listen_port": 2081]]
        let snapshot = try ConfigurationSnapshot(name: "desktop-inbounds", data: JSONSerialization.data(withJSONObject: value))
        let rendered = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let inbounds = try XCTUnwrap(rendered["inbounds"] as? [[String: Any]])
        XCTAssertEqual(inbounds.count, 1)
        XCTAssertEqual(inbounds[0]["type"] as? String, "tun")
        XCTAssertTrue(snapshot.compatWarnings.contains { $0.contains("socks") && $0.contains("mixed") })
    }
    func testExperimentalCacheFileAllowedAndSanitizedWhileClashAPIRejected() throws {
        for badPath in ["../../evil/cache.db", ".", "   ", "~/cache.db"] {
            var allowed = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
            allowed["experimental"] = ["cache_file": ["enabled": true, "path": badPath, "store_fakeip": true]]
            let snapshot = try ConfigurationSnapshot(name: "cache-file", data: JSONSerialization.data(withJSONObject: allowed))
            let rendered = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
            let cache = try XCTUnwrap((rendered["experimental"] as? [String: Any])?["cache_file"] as? [String: Any])
            XCTAssertEqual(cache["path"] as? String, "cache.db", "Expected \(badPath) to normalize to cache.db")
        }

        var invalidType = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
        invalidType["experimental"] = ["cache_file": "invalid"]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "cache-file-invalid", data: JSONSerialization.data(withJSONObject: invalidType)))

        var rejected = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
        rejected["experimental"] = ["clash_api": ["external_controller": "0.0.0.0:9090"]]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "clash-api", data: JSONSerialization.data(withJSONObject: rejected)))
    }
    func testLegacySingBox111SubscriptionMigratesTo114Format() throws {
        let legacy: [String: Any] = [
            "inbounds": [
                ["type": "tun", "tag": "tun-in"],
                ["type": "socks", "tag": "socks-in", "listen_port": 2080],
                ["type": "mixed", "tag": "mixed-in", "listen_port": 2081]
            ],
            "dns": [
                "servers": [
                    ["tag": "remote", "address": "https://1.1.1.1/dns-query", "detour": "节点选择"],
                    ["tag": "local", "address": "https://223.5.5.5/dns-query", "detour": "direct"],
                    ["tag": "block", "address": "rcode://success"]
                ],
                "rules": [
                    ["outbound": ["any"], "server": "local"],
                    ["clash_mode": "global", "server": "remote"],
                    ["clash_mode": "direct", "server": "local"],
                    ["rule_set": ["geosite-cn"], "server": "local"],
                    ["domain": ["ads.example.com"], "server": "block"]
                ],
                "strategy": "prefer_ipv4"
            ],
            "outbounds": [
                ["type": "selector", "tag": "节点选择", "default": "自动选择", "outbounds": ["自动选择", "node-1"]],
                ["type": "urltest", "tag": "自动选择", "outbounds": ["node-1"]],
                ["type": "vless", "tag": "node-1", "server": "example.com", "server_port": 443, "uuid": "00000000-0000-0000-0000-000000000000"],
                ["type": "direct", "tag": "direct"]
            ],
            "route": [
                "auto_detect_interface": true,
                "rules": [
                    ["protocol": "dns", "action": "hijack-dns"],
                    ["clash_mode": "direct", "outbound": "direct"],
                    ["clash_mode": "global", "outbound": "节点选择"],
                    ["ip_is_private": true, "outbound": "direct"],
                    ["rule_set": ["geosite-cn", "geoip-cn"], "outbound": "direct"]
                ],
                "rule_set": [
                    ["tag": "geosite-cn", "type": "remote", "format": "binary", "url": "https://example.com/geosite-cn.srs", "download_detour": "自动选择"],
                    ["tag": "geoip-cn", "type": "remote", "format": "binary", "url": "https://example.com/geoip-cn.srs", "download_detour": "自动选择"]
                ]
            ],
            "experimental": [
                "cache_file": ["enabled": true, "path": "cache.db", "cache_id": "cache_db", "store_fakeip": true]
            ]
        ]
        let snapshot = try ConfigurationSnapshot(name: "legacy-sub", data: JSONSerialization.data(withJSONObject: legacy))
        let rendered = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let dns = try XCTUnwrap(rendered["dns"] as? [String: Any])
        let servers = try XCTUnwrap(dns["servers"] as? [[String: Any]])
        XCTAssertEqual(servers.count, 2)
        let remote = try XCTUnwrap(servers.first { $0["tag"] as? String == "remote" })
        XCTAssertEqual(remote["type"] as? String, "https")
        XCTAssertEqual(remote["server"] as? String, "1.1.1.1")
        XCTAssertEqual(remote["detour"] as? String, "节点选择")
        let local = try XCTUnwrap(servers.first { $0["tag"] as? String == "local" })
        XCTAssertEqual(local["type"] as? String, "https")
        XCTAssertEqual(local["server"] as? String, "223.5.5.5")
        XCTAssertNil(local["detour"])

        let dnsRules = try XCTUnwrap(dns["rules"] as? [[String: Any]])
        XCTAssertFalse(dnsRules.contains { $0["outbound"] != nil })
        let blockRule = try XCTUnwrap(dnsRules.first { ($0["domain"] as? [String]) == ["ads.example.com"] })
        XCTAssertEqual(blockRule["action"] as? String, "predefined")
        XCTAssertEqual(blockRule["rcode"] as? String, "NOERROR")
        XCTAssertNil(blockRule["server"])

        let route = try XCTUnwrap(rendered["route"] as? [String: Any])
        XCTAssertEqual(route["default_domain_resolver"] as? String, "local")
        XCTAssertGreaterThanOrEqual(snapshot.compatWarnings.count, 2)
    }
    func testLegacyMigrationPreservesReferencedBlockOutboundAndPrunesDNSOutbound() throws {
        let legacy: [String: Any] = [
            "dns": [
                "servers": [["type": "udp", "tag": "local", "server": "223.5.5.5"]],
                "final": "local"
            ],
            "outbounds": [
                ["type": "selector", "tag": "广告拦截", "default": "block-used", "outbounds": ["block-used", "dns-out", "direct"]],
                ["type": "block", "tag": "block-used"],
                ["type": "block", "tag": "block-unused"],
                ["type": "dns", "tag": "dns-out"],
                ["type": "direct", "tag": "direct"]
            ],
            "route": [
                "rules": [
                    ["protocol": "dns", "outbound": "dns-out"],
                    ["domain": ["ads.example.com"], "outbound": "block-used"],
                    ["domain": ["unused.example.com"], "outbound": "block-unused"]
                ],
                "final": "direct"
            ]
        ]
        let snapshot = try ConfigurationSnapshot(name: "block-refs", data: JSONSerialization.data(withJSONObject: legacy))
        let rendered = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let outbounds = try XCTUnwrap(rendered["outbounds"] as? [[String: Any]])
        let outboundTags = Set(outbounds.compactMap { $0["tag"] as? String })
        XCTAssertTrue(outboundTags.contains("block-used"))
        XCTAssertFalse(outboundTags.contains("block-unused"))
        XCTAssertFalse(outboundTags.contains("dns-out"))

        let selector = try XCTUnwrap(outbounds.first { $0["tag"] as? String == "广告拦截" })
        let members = try XCTUnwrap(selector["outbounds"] as? [String])
        XCTAssertEqual(members, ["block-used", "direct"])

        let route = try XCTUnwrap(rendered["route"] as? [String: Any])
        let rules = try XCTUnwrap(route["rules"] as? [[String: Any]])
        let hijackRules = rules.filter { ($0["protocol"] as? String) == "dns" && ($0["action"] as? String) == "hijack-dns" }
        XCTAssertEqual(hijackRules.count, 1)
        let rejectRules = rules.filter { ($0["action"] as? String) == "reject" }
        XCTAssertEqual(rejectRules.count, 2)
    }
    func testLegacyMigrationSanitizesPredefinedDNSRuleAndResolvers() throws {
        let legacy: [String: Any] = [
            "dns": [
                "servers": [
                    ["type": "legacy", "tag": "legacy-doh", "address": "https://1.1.1.1/dns-query", "detour": "proxy"],
                    ["tag": "v6-dns", "address": "2400:3200::1", "detour": "proxy"],
                    ["tag": "block-dns", "address": "rcode://refused"]
                ],
                "rules": [
                    ["outbound": ["any"], "server": "block-dns"],
                    ["domain": ["ads.example.com"], "server": "block-dns", "disable_cache": true, "rewrite_ttl": 60, "strategy": "ipv4_only"]
                ]
            ],
            "outbounds": [
                ["type": "vless", "tag": "proxy", "server": "example.com", "server_port": 443, "uuid": "00000000-0000-0000-0000-000000000000"],
                ["type": "direct", "tag": "direct"]
            ],
            "route": [
                "final": "proxy"
            ]
        ]
        let snapshot = try ConfigurationSnapshot(name: "legacy-dns-edges", data: JSONSerialization.data(withJSONObject: legacy))
        let rendered = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(snapshot.config.utf8)) as? [String: Any])
        let dns = try XCTUnwrap(rendered["dns"] as? [String: Any])
        let servers = try XCTUnwrap(dns["servers"] as? [[String: Any]])
        let doh = try XCTUnwrap(servers.first { $0["tag"] as? String == "legacy-doh" })
        XCTAssertEqual(doh["type"] as? String, "https")
        XCTAssertEqual(doh["server"] as? String, "1.1.1.1")
        let v6 = try XCTUnwrap(servers.first { $0["tag"] as? String == "v6-dns" })
        XCTAssertEqual(v6["type"] as? String, "udp")
        XCTAssertEqual(v6["server"] as? String, "2400:3200::1")
        XCTAssertTrue(servers.contains { ($0["tag"] as? String) == "crossbow-bootstrap" && ($0["type"] as? String) == "local" })

        let rules = try XCTUnwrap(dns["rules"] as? [[String: Any]])
        let predefined = try XCTUnwrap(rules.first { ($0["domain"] as? [String]) == ["ads.example.com"] })
        XCTAssertEqual(predefined["action"] as? String, "predefined")
        XCTAssertEqual(predefined["rcode"] as? String, "REFUSED")
        XCTAssertNil(predefined["server"])
        XCTAssertNil(predefined["disable_cache"])
        XCTAssertNil(predefined["rewrite_ttl"])
        XCTAssertNil(predefined["strategy"])

        let route = try XCTUnwrap(rendered["route"] as? [String: Any])
        XCTAssertEqual(route["default_domain_resolver"] as? String, "crossbow-bootstrap")

        // Verify idempotency when re-importing already migrated output.
        let reparsed = try ConfigurationSnapshot(name: "reparsed", data: Data(snapshot.config.utf8))
        XCTAssertTrue(reparsed.compatWarnings.isEmpty)
    }
    func testUnrecognizedSubscriptionShowsClearFormatError() {
        for sample in ["hello world not a config", "!!!not-base64!!!", "just_a_word:"] {
            XCTAssertThrowsError(try ConfigurationSnapshot(name: "bad", data: Data(sample.utf8))) { error in
                let message = error.localizedDescription
                XCTAssertTrue(message.contains("sing-box JSON") || message.contains("Clash YAML") || message.contains("YAML"), "Unexpected message: \(message)")
            }
        }
    }
    func testUnknownFieldsAndOversizeFailBeforeWriting() throws {
        var value = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
        value["experimental"] = ["clash_api": ["external_controller": "0.0.0.0:9090"]]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "external", data: JSONSerialization.data(withJSONObject: value)))
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "huge", data: Data(repeating: 32, count: 1_048_577)))
    }
    func testSSHOutboundWithUserIsAllowedWhileRuleProcessFieldsAreRejected() throws {
        var ssh = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
        ssh["outbounds"] = [[
            "type": "ssh",
            "tag": "ssh-out",
            "server": "example.com",
            "server_port": 22,
            "user": "alice"
        ]]
        XCTAssertNoThrow(try ConfigurationSnapshot(name: "ssh", data: JSONSerialization.data(withJSONObject: ssh)))

        var dnsRule = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
        dnsRule["dns"] = [
            "servers": [["type": "udp", "tag": "local", "server": "223.5.5.5"]],
            "rules": [["process_name": ["Safari"], "server": "local"]],
            "final": "local"
        ]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "dns-proc", data: JSONSerialization.data(withJSONObject: dnsRule)))

        var nestedRule = try JSONSerialization.jsonObject(with: ConfigurationSnapshot.directExample) as! [String: Any]
        nestedRule["route"] = [
            "rules": [[
                "type": "logical",
                "mode": "and",
                "rules": [["user_id": [501]]],
                "outbound": "direct"
            ]]
        ]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "nested-user-id", data: JSONSerialization.data(withJSONObject: nestedRule)))
    }
    func testBoundedFileReaderEnforcesExactLimit() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let exact = dir.appendingPathComponent("exact.json")
        try Data(repeating: 65, count: 16).write(to: exact)
        XCTAssertEqual(try BoundedFileReader.read(url: exact, maxBytes: 16).count, 16)

        let over = dir.appendingPathComponent("over.json")
        try Data(repeating: 65, count: 17).write(to: over)
        XCTAssertThrowsError(try BoundedFileReader.read(url: over, maxBytes: 16))

        let largeExact = dir.appendingPathComponent("large-exact.json")
        try Data(repeating: 66, count: 100_000).write(to: largeExact)
        XCTAssertEqual(try BoundedFileReader.read(url: largeExact, maxBytes: 100_000).count, 100_000)

        let largeOver = dir.appendingPathComponent("large-over.json")
        try Data(repeating: 66, count: 100_001).write(to: largeOver)
        XCTAssertThrowsError(try BoundedFileReader.read(url: largeOver, maxBytes: 100_000))
    }
    func testStopKindParsing() {
        XCTAssertEqual(SharedFiles.stopKind(from: "2026-12-21T00:00:00Z STOPPED_USER_INITIATED"), .userInitiated)
        XCTAssertEqual(SharedFiles.stopKind(from: "2026-12-21T00:00:00Z STOPPED_1"), .userInitiated)
        XCTAssertEqual(SharedFiles.stopKind(from: "2026-12-21T00:00:00Z STOPPED_CONFIG_DISABLED"), .externalSystem)
        XCTAssertEqual(SharedFiles.stopKind(from: "2026-12-21T00:00:00Z STOPPED_ERROR_2"), .failure)
        XCTAssertEqual(SharedFiles.stopKind(from: "2026-12-21T00:00:00Z START_FAILED_CHECK_CONFIG_OR_NETWORK"), .failure)
        XCTAssertEqual(SharedFiles.stopKind(from: "暂无隧道运行记录"), .unknown)
    }
}
