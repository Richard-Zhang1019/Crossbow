import Foundation
import NetworkExtension
import Tunnelcore

final class PacketTunnelProvider: NEPacketTunnelProvider {
    private let startQueue = DispatchQueue(label: "crossbow.tunnel.start")
    private let stopQueue = DispatchQueue(label: "crossbow.tunnel.stop")
    private let stateLock = NSLock()
    private var engine: TunnelcoreEngine?
    private var isStopping = false
    private lazy var platform = TunnelPlatform(provider: self)

    override func startTunnel(options: [String: NSObject]? = nil, completionHandler: @escaping (Error?) -> Void) {
        stateLock.lock()
        isStopping = false
        stateLock.unlock()
        platform.resetForStart()
        startQueue.async { [self] in
            do {
                let files = try SharedFiles.appGroup()
                let snapshot = try files.load()
                files.record(code: "STARTING")
                if stoppingRequested() {
                    completionHandler(failure("CANCELLED"))
                    return
                }
                let appVersion = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
                var error: NSError?
                guard let newEngine = TunnelcoreNewEngine(platform, files.root.appendingPathComponent("core").path, appVersion, &error) else {
                    throw error ?? failure("CORE_SETUP_FAILED")
                }
                stateLock.lock()
                if isStopping {
                    stateLock.unlock()
                    newEngine.close()
                    completionHandler(failure("CANCELLED"))
                    return
                }
                self.engine = newEngine
                stateLock.unlock()
                try newEngine.start(snapshot.config)
                stateLock.lock()
                if isStopping {
                    if self.engine === newEngine { self.engine = nil }
                    stateLock.unlock()
                    newEngine.close()
                    completionHandler(failure("CANCELLED"))
                    return
                }
                stateLock.unlock()
                files.record(code: "CONNECTED")
                completionHandler(nil)
            } catch {
                let current = takeEngine()
                current?.close()
                try? platform.stopMonitor()
                if stoppingRequested() {
                    completionHandler(failure("CANCELLED"))
                    return
                }
                (try? SharedFiles.appGroup())?.record(code: "START_FAILED_CHECK_CONFIG_OR_NETWORK")
                // Raw libbox errors can include a server or credential. Keep the
                // cross-process message bounded and free of user config values.
                completionHandler(failure("START_FAILED_CHECK_CONFIG_OR_NETWORK"))
            }
        }
    }
    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        stopQueue.async { [self] in
            stateLock.lock()
            isStopping = true
            let current = self.engine
            self.engine = nil
            stateLock.unlock()
            platform.cancelPendingOperations()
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
    private func stoppingRequested() -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return isStopping
    }
    private func takeEngine() -> TunnelcoreEngine? {
        stateLock.lock()
        defer { stateLock.unlock() }
        let current = engine
        engine = nil
        return current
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
