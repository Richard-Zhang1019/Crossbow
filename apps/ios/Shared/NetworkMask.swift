import Foundation
import Darwin

enum NetworkMask {
    static func prefixLength(family: UInt8, mask: UnsafePointer<sockaddr>) -> Int {
        prefixLength(family: family, base: UnsafeRawPointer(mask), saLen: Int(mask.pointee.sa_len))
    }

    static func prefixLength(family: UInt8, bytes: [UInt8]) -> Int {
        guard !bytes.isEmpty, Int(bytes[0]) <= bytes.count else { return 0 }
        return bytes.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return 0 }
            return prefixLength(family: family, base: base, saLen: Int(bytes[0]))
        }
    }

    private static func prefixLength(family: UInt8, base: UnsafeRawPointer, saLen: Int) -> Int {
        let offset: Int
        let maxBytes: Int
        switch Int32(family) {
        case AF_INET:
            offset = MemoryLayout<sockaddr_in>.offset(of: \.sin_addr) ?? 4
            maxBytes = MemoryLayout<in_addr>.size
        case AF_INET6:
            offset = MemoryLayout<sockaddr_in6>.offset(of: \.sin6_addr) ?? 8
            maxBytes = MemoryLayout<in6_addr>.size
        default:
            return 0
        }
        guard saLen > offset else { return 0 }
        let readable = min(saLen - offset, maxBytes)
        let buffer = UnsafeRawBufferPointer(start: base.advanced(by: offset), count: readable)
        return buffer.reduce(0) { $0 + $1.nonzeroBitCount }
    }
}
