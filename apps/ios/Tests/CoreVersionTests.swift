import XCTest
@testable import CrossbowMobileShared

final class CoreVersionTests: XCTestCase {
    func testSingBoxVersionMatchesGoMod() throws {
        let goMod = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("TunnelCore/go.mod")
        let text = try String(contentsOf: goMod, encoding: .utf8)
        let line = try XCTUnwrap(
            text.split(separator: "\n").first { $0.contains("github.com/sagernet/sing-box v") }
        )
        let version = try XCTUnwrap(line.split(whereSeparator: { $0.isWhitespace }).last)
        XCTAssertEqual(CoreVersion.singBox, String(version.dropFirst()))
    }

    func testSnapshotUsesPinnedCoreVersion() throws {
        let snapshot = try ConfigurationSnapshot(name: "direct", data: ConfigurationSnapshot.directExample)
        XCTAssertEqual(snapshot.coreVersion, CoreVersion.singBox)
    }

    func testLegacyCoreVersionSnapshotMigratesOnLoad() throws {
        for legacyVersion in CoreVersion.legacySnapshotVersions {
            let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: root) }
            let files = try SharedFiles(root: root)
            let snapshot = try ConfigurationSnapshot(name: "direct", data: ConfigurationSnapshot.directExample)
            var object = try XCTUnwrap(
                JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot)) as? [String: Any]
            )
            object["coreVersion"] = legacyVersion
            try JSONSerialization.data(withJSONObject: object).write(
                to: root.appendingPathComponent("active.json")
            )

            let migrated = try files.load()
            XCTAssertEqual(migrated.coreVersion, CoreVersion.singBox)
            XCTAssertEqual(try files.load().coreVersion, CoreVersion.singBox)
        }
    }
}
