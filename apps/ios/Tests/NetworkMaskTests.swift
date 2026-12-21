import XCTest
import Darwin
@testable import CrossbowMobileShared

final class NetworkMaskTests: XCTestCase {
    func testIPv4TruncatedMasksIgnoreTrailingGarbage() {
        let family = UInt8(AF_INET)
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: [0, family, 0, 0, 0xff, 0xff]), 0)
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: [5, family, 0, 0, 0xff, 0xff, 0xff, 0xff]), 8)
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: [6, family, 0, 0, 0xff, 0xff, 0xff, 0xff]), 16)
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: [7, family, 0, 0, 0xff, 0xff, 0xff, 0xff]), 24)
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: [8, family, 0, 0, 0xff, 0xff, 0xff, 0xff]), 32)
    }

    func testIPv6TruncatedMasksIgnoreTrailingGarbage() {
        let family = UInt8(AF_INET6)
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: [0, family]), 0)
        var slash64 = [UInt8](repeating: 0, count: 28)
        slash64[0] = 16
        slash64[1] = family
        for i in 8..<28 { slash64[i] = 0xff }
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: slash64), 64)

        var slash128Len24 = [UInt8](repeating: 0, count: 28)
        slash128Len24[0] = 24
        slash128Len24[1] = family
        for i in 8..<24 { slash128Len24[i] = 0xff }
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: slash128Len24), 128)

        var slash128Len28 = slash128Len24
        slash128Len28[0] = 28
        for i in 24..<28 { slash128Len28[i] = 0xff }
        XCTAssertEqual(NetworkMask.prefixLength(family: family, bytes: slash128Len28), 128)
    }

    func testHostInterfacesReturnBoundedPrefixesAndValidMTU() throws {
        var head: UnsafeMutablePointer<ifaddrs>?
        XCTAssertEqual(getifaddrs(&head), 0)
        defer { freeifaddrs(head) }

        var sawLinkMTU = false
        var cursor = head
        while let current = cursor {
            let item = current.pointee
            cursor = item.ifa_next
            guard let address = item.ifa_addr else { continue }
            let family = address.pointee.sa_family
            if family == UInt8(AF_LINK), let data = item.ifa_data {
                let mtu = Int(data.assumingMemoryBound(to: if_data.self).pointee.ifi_mtu)
                if mtu > 0 { sawLinkMTU = true }
            } else if family == UInt8(AF_INET), let mask = item.ifa_netmask {
                let prefix = NetworkMask.prefixLength(family: family, mask: mask)
                XCTAssertTrue((0...32).contains(prefix), "IPv4 prefix out of range: \(prefix)")
            } else if family == UInt8(AF_INET6), let mask = item.ifa_netmask {
                let prefix = NetworkMask.prefixLength(family: family, mask: mask)
                XCTAssertTrue((0...128).contains(prefix), "IPv6 prefix out of range: \(prefix)")
            }
        }
        XCTAssertTrue(sawLinkMTU, "Expected at least one AF_LINK interface with ifi_mtu > 0")
    }
}
