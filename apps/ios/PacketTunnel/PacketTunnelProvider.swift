import Foundation
import NetworkExtension
import Tunnelcore

final class PacketTunnelProvider: NEPacketTunnelProvider {
    private let startQueue = DispatchQueue(label: "crossbow.tunnel.start")
    private let stopQueue = DispatchQueue(label: "crossbow.tunnel.stop")
    private let stateLock = NSLock()
    private var engine: TunnelcoreEngine?
    private var runGeneration: UInt64 = 0
    private var engineGeneration: UInt64 = 0
    private lazy var platform = TunnelPlatform(provider: self)

    override func startTunnel(options: [String: NSObject]? = nil, completionHandler: @escaping (Error?) -> Void) {
        stateLock.lock()
        runGeneration &+= 1
        let generation = runGeneration
        stateLock.unlock()
        startQueue.async { [self] in
            do {
                guard isCurrent(generation) else {
                    completionHandler(failure("CANCELLED"))
                    return
                }
                platform.beginRun(generation: generation)
                let files = try SharedFiles.appGroup()
                let snapshot = try files.load()
                files.record(code: "STARTING")
                guard isCurrent(generation) else {
                    completionHandler(failure("CANCELLED"))
                    return
                }
                let appVersion = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
                var error: NSError?
                guard let newEngine = TunnelcoreNewEngine(platform, files.root.appendingPathComponent("core").path, appVersion, &error) else {
                    throw error ?? failure("CORE_SETUP_FAILED")
                }
                stateLock.lock()
                if runGeneration != generation {
                    stateLock.unlock()
                    newEngine.close()
                    completionHandler(failure("CANCELLED"))
                    return
                }
                self.engine = newEngine
                self.engineGeneration = generation
                stateLock.unlock()
                try newEngine.start(snapshot.config)
                stateLock.lock()
                if runGeneration != generation {
                    let owned = (self.engine === newEngine)
                    if owned {
                        self.engine = nil
                        self.engineGeneration = 0
                    }
                    stateLock.unlock()
                    if owned { newEngine.close() }
                    completionHandler(failure("CANCELLED"))
                    return
                }
                stateLock.unlock()
                files.record(code: "CONNECTED")
                completionHandler(nil)
            } catch {
                stateLock.lock()
                let cancelled = (runGeneration != generation)
                let owned = (engineGeneration == generation ? engine : nil)
                if engineGeneration == generation {
                    engine = nil
                    engineGeneration = 0
                }
                stateLock.unlock()
                owned?.close()
                if cancelled {
                    completionHandler(failure("CANCELLED"))
                    return
                }
                platform.stopMonitor(upTo: generation)
                (try? SharedFiles.appGroup())?.record(code: "START_FAILED_CHECK_CONFIG_OR_NETWORK")
                // Raw libbox errors can include a server or credential. Keep the
                // cross-process message bounded and free of user config values.
                completionHandler(failure("START_FAILED_CHECK_CONFIG_OR_NETWORK"))
            }
        }
    }
    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        stateLock.lock()
        runGeneration &+= 1
        let stopGeneration = runGeneration
        let current = self.engine
        self.engine = nil
        self.engineGeneration = 0
        stateLock.unlock()
        platform.signalCancellation(upTo: stopGeneration)
        stopQueue.async { [self] in
            platform.stopMonitor(upTo: stopGeneration)
            if let current {
                let group = DispatchGroup()
                group.enter()
                DispatchQueue.global(qos: .utility).async {
                    current.close()
                    group.leave()
                }
                _ = group.wait(timeout: .now() + 3.0)
            }
            (try? SharedFiles.appGroup())?.record(code: stopCode(for: reason))
            completionHandler()
        }
    }
    override func handleAppMessage(_ messageData: Data, completionHandler: ((Data?) -> Void)?) {
        guard messageData == Data("status-v1".utf8) else { completionHandler?(nil); return }
        DispatchQueue.global(qos: .userInitiated).async {
            let status = (try? SharedFiles.appGroup())?.status() ?? "STATUS_UNAVAILABLE"
            completionHandler?(Data(status.prefix(512).utf8))
        }
    }
    override func sleep(completionHandler: @escaping () -> Void) { completionHandler() }
    override func wake() {}
    private func isCurrent(_ generation: UInt64) -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return runGeneration == generation
    }
    private func stopCode(for reason: NEProviderStopReason) -> String {
        switch reason {
        case .userInitiated: return "STOPPED_USER_INITIATED"
        case .configurationDisabled: return "STOPPED_CONFIG_DISABLED"
        case .configurationRemoved: return "STOPPED_CONFIG_REMOVED"
        case .providerDisabled: return "STOPPED_PROVIDER_DISABLED"
        case .superceded: return "STOPPED_SUPERCEDED"
        case .appUpdate: return "STOPPED_APP_UPDATE"
        case .sleep: return "STOPPED_SLEEP"
        case .providerFailed, .noNetworkAvailable, .unrecoverableNetworkChange, .configurationFailed, .connectionFailed:
            return "STOPPED_ERROR_\(reason.rawValue)"
        default: return "STOPPED_\(reason.rawValue)"
        }
    }
    private func failure(_ code: String) -> NSError { NSError(domain: "Crossbow.Tunnel", code: 1, userInfo: [NSLocalizedDescriptionKey: code]) }
}
