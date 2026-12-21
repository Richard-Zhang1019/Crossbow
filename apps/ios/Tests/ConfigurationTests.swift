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
        value["inbounds"] = [["type": "mixed", "listen_port": 7898]]
        XCTAssertThrowsError(try ConfigurationSnapshot(name: "listener", data: JSONSerialization.data(withJSONObject: value)))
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
