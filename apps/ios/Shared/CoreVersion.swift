import Foundation

/// The sing-box/libbox version pinned by TunnelCore/go.mod.
/// scripts/ios/build-core.sh derives its version ldflag from the same file;
/// CoreVersionTests checks that this value and go.mod stay in sync.
enum CoreVersion {
    static let singBox = "1.14.11"
    /// Snapshot metadata written before the current pinned version; accepted once and migrated on load.
    static let legacySnapshotVersions: Set<String> = ["1.14.4", "1.14.8", "1.14.9"]
}
