import Foundation
import Network
import NetworkExtension
import Tunnelcore
import Darwin

final class TunnelPlatform: NSObject, TunnelcorePlatformProtocol {
    private weak var provider: NEPacketTunnelProvider?
    private let lock = NSLock()
    private let networkQueue = DispatchQueue(label: "crossbow.tunnel.network")
    private let networkQueueKey = DispatchSpecificKey<UInt8>()
    private var monitor: NWPathMonitor?
    private var monitorGeneration: UInt64 = 0
    private var activeGeneration: UInt64 = 0
    private var cancelledUpToGeneration: UInt64 = 0
    private var pendingWaits: [UUID: (generation: UInt64, semaphore: DispatchSemaphore)] = [:]
    init(provider: NEPacketTunnelProvider) {
        self.provider = provider
        super.init()
        networkQueue.setSpecific(key: networkQueueKey, value: 1)
    }

    func beginRun(generation: UInt64) {
        lock.lock()
        if generation > activeGeneration {
            activeGeneration = generation
        }
        lock.unlock()
    }

    /// Non-blocking: safe to invoke synchronously from stopTunnel before dispatching drain work.
    func signalCancellation(upTo generation: UInt64) {
        lock.lock()
        if generation > cancelledUpToGeneration {
            cancelledUpToGeneration = generation
        }
        var waits: [DispatchSemaphore] = []
        for (key, entry) in pendingWaits where entry.generation <= cancelledUpToGeneration {
            waits.append(entry.semaphore)
            pendingWaits.removeValue(forKey: key)
        }
        let old: NWPathMonitor?
        if activeGeneration <= cancelledUpToGeneration {
            monitorGeneration &+= 1
            old = monitor
            monitor = nil
        } else {
            old = nil
        }
        lock.unlock()
        for wait in waits { wait.signal() }
        old?.cancel()
    }

    func stopMonitor(upTo generation: UInt64) {
        lock.lock()
        guard activeGeneration <= generation else {
            lock.unlock()
            return
        }
        monitorGeneration &+= 1
        let old = monitor
        monitor = nil
        lock.unlock()
        old?.cancel()
        if DispatchQueue.getSpecific(key: networkQueueKey) == nil {
            networkQueue.sync {}
        }
    }

    private func isCancelled(generation: UInt64) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return generation <= cancelledUpToGeneration
    }

    private struct Prefix: Decodable { let address: String; let mask: String; let prefix: Int }
    private struct Settings: Decodable {
        let mtu: Int
        let dns: [String]?
        let ipv4: [Prefix]?
        let ipv6: [Prefix]?
        let routes4: [Prefix]?
        let routes6: [Prefix]?
        let exclude4: [Prefix]?
        let exclude6: [Prefix]?
    }
    func applyNetworkSettings(_ value: String?) throws {
        guard let value, value.utf8.count < 262_144, let provider else { throw failure("invalid network settings") }
        let input = try JSONDecoder().decode(Settings.self, from: Data(value.utf8))
        guard input.mtu >= 1280, input.mtu <= 9000, let servers = input.dns, !servers.isEmpty else { throw failure("missing DNS or invalid MTU") }
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "127.0.0.1")
        settings.mtu = NSNumber(value: input.mtu)
        let dns = NEDNSSettings(servers: servers)
        dns.matchDomains = [""]; dns.matchDomainsNoSearch = true
        settings.dnsSettings = dns
        let addresses4 = input.ipv4 ?? []
        if !addresses4.isEmpty {
            let ipv4 = NEIPv4Settings(addresses: addresses4.map(\.address), subnetMasks: addresses4.map(\.mask))
            let routes = input.routes4 ?? []
            ipv4.includedRoutes = routes.isEmpty ? [NEIPv4Route.default()] : routes.map { NEIPv4Route(destinationAddress: $0.address, subnetMask: $0.mask) }
            ipv4.excludedRoutes = (input.exclude4 ?? []).map { NEIPv4Route(destinationAddress: $0.address, subnetMask: $0.mask) }
            settings.ipv4Settings = ipv4
        }
        let addresses6 = input.ipv6 ?? []
        if !addresses6.isEmpty {
            let ipv6 = NEIPv6Settings(addresses: addresses6.map(\.address), networkPrefixLengths: addresses6.map { NSNumber(value: $0.prefix) })
            let routes = input.routes6 ?? []
            ipv6.includedRoutes = routes.isEmpty ? [NEIPv6Route.default()] : routes.map { NEIPv6Route(destinationAddress: $0.address, networkPrefixLength: NSNumber(value: $0.prefix)) }
            ipv6.excludedRoutes = (input.exclude6 ?? []).map { NEIPv6Route(destinationAddress: $0.address, networkPrefixLength: NSNumber(value: $0.prefix)) }
            settings.ipv6Settings = ipv6
        }
        let token = UUID()
        let semaphore = DispatchSemaphore(value: 0)
        lock.lock()
        let runGeneration = activeGeneration
        if runGeneration <= cancelledUpToGeneration {
            lock.unlock()
            throw failure("cancelled")
        }
        pendingWaits[token] = (generation: runGeneration, semaphore: semaphore)
        lock.unlock()
        defer {
            lock.lock()
            pendingWaits.removeValue(forKey: token)
            lock.unlock()
        }
        let resultLock = NSLock()
        var result: Error?
        provider.setTunnelNetworkSettings(settings) { error in
            resultLock.lock()
            result = error
            resultLock.unlock()
            semaphore.signal()
        }
        let waited = semaphore.wait(timeout: .now() + 15)
        if isCancelled(generation: runGeneration) { throw failure("cancelled") }
        guard waited == .success else { throw failure("network settings timed out") }
        resultLock.lock()
        let finalError = result
        resultLock.unlock()
        if let finalError { throw finalError }
    }
    func startMonitor(_ listener: TunnelcoreInterfaceListenerProtocol?) throws {
        guard let listener else { throw failure("missing interface listener") }
        try stopMonitor()
        let token = UUID()
        let monitor = NWPathMonitor()
        let first = DispatchSemaphore(value: 0)
        lock.lock()
        let runGeneration = activeGeneration
        if runGeneration <= cancelledUpToGeneration {
            lock.unlock()
            throw failure("cancelled")
        }
        monitorGeneration &+= 1
        let generation = monitorGeneration
        self.monitor = monitor
        pendingWaits[token] = (generation: runGeneration, semaphore: first)
        lock.unlock()
        defer {
            lock.lock()
            pendingWaits.removeValue(forKey: token)
            lock.unlock()
        }
        let firstLock = NSLock(); var delivered = false
        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else {
                firstLock.lock(); if !delivered { delivered = true; first.signal() }; firstLock.unlock()
                return
            }
            self.lock.lock()
            let active = self.activeGeneration > self.cancelledUpToGeneration && self.monitorGeneration == generation
            self.lock.unlock()
            if active {
                if path.status == .satisfied, let interface = path.availableInterfaces.first(where: { !$0.name.hasPrefix("utun") }) {
                    listener.update(interface.name, index: Int32(interface.index), expensive: path.isExpensive, constrained: path.isConstrained)
                } else { listener.update("", index: -1, expensive: false, constrained: false) }
            }
            firstLock.lock(); if !delivered { delivered = true; first.signal() }; firstLock.unlock()
        }
        monitor.start(queue: networkQueue)
        let waited = first.wait(timeout: .now() + 10)
        if isCancelled(generation: runGeneration) { stopMonitor(upTo: runGeneration); throw failure("cancelled") }
        guard waited == .success else { stopMonitor(upTo: runGeneration); throw failure("interface monitor timed out") }
    }
    func stopMonitor() throws {
        lock.lock()
        monitorGeneration &+= 1
        let old = monitor
        monitor = nil
        lock.unlock()
        old?.cancel()
        if DispatchQueue.getSpecific(key: networkQueueKey) == nil {
            networkQueue.sync {}
        }
    }
    func interfaces(_ error: NSErrorPointer) -> String {
        do { return try interfaceData() }
        catch let failure { error?.pointee = failure as NSError; return "[]" }
    }
    private func interfaceData() throws -> String {
        lock.lock(); let path = monitor?.currentPath; lock.unlock()
        guard let path else { throw failure("interface monitor not started") }
        var head: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&head) == 0 else { throw failure("cannot read interfaces") }
        defer { freeifaddrs(head) }
        var addresses: [String: [String]] = [:]
        var flags: [String: UInt32] = [:]
        var mtus: [String: Int] = [:]
        var cursor = head
        while let current = cursor {
            let item = current.pointee; cursor = item.ifa_next
            let name = String(cString: item.ifa_name); flags[name] = item.ifa_flags
            guard let address = item.ifa_addr else { continue }
            if address.pointee.sa_family == UInt8(AF_LINK) {
                if let data = item.ifa_data {
                    let mtu = Int(data.assumingMemoryBound(to: if_data.self).pointee.ifi_mtu)
                    if mtu > 0 { mtus[name] = mtu }
                }
                continue
            }
            guard let mask = item.ifa_netmask,
                  address.pointee.sa_family == UInt8(AF_INET) || address.pointee.sa_family == UInt8(AF_INET6) else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(address, socklen_t(address.pointee.sa_len), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 else { continue }
            let bits = NetworkMask.prefixLength(family: address.pointee.sa_family, mask: mask)
            let ip = String(cString: host).split(separator: "%")[0]
            addresses[name, default: []].append("\(ip)/\(bits)")
        }
        let items: [[String: Any]] = path.status == .satisfied ? path.availableInterfaces.filter { !$0.name.hasPrefix("utun") }.map { interface in
            let type: Int
            switch interface.type { case .wifi: type = 0; case .cellular: type = 1; case .wiredEthernet: type = 2; default: type = 3 }
            return ["name": interface.name, "index": interface.index, "mtu": mtus[interface.name] ?? 1500, "flags": flags[interface.name] ?? 0, "type": type, "addresses": addresses[interface.name] ?? []]
        } : []
        return String(decoding: try JSONSerialization.data(withJSONObject: items), as: UTF8.self)
    }
    private func failure(_ code: String) -> Error { NSError(domain: "Crossbow.Network", code: 1, userInfo: [NSLocalizedDescriptionKey: code]) }
}
