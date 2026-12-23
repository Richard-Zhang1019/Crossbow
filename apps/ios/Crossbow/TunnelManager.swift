import Foundation
import Network
import NetworkExtension
import Combine

@MainActor
private final class SystemTunnelController: TunnelControlling {
    var onStatus: ((TunnelStatus) -> Void)?
    private var manager: NETunnelProviderManager?
    private var observer: NSObjectProtocol?
    private var generation = UUID()
    private var providerID: String { Bundle.main.object(forInfoDictionaryKey: "CrossbowTunnelID") as? String ?? "" }
    var status: TunnelStatus { map(manager?.connection.status ?? .invalid) }
    init() {
        observer = NotificationCenter.default.addObserver(forName: .NEVPNStatusDidChange, object: nil, queue: .main) { [weak self] event in
            guard let connection = event.object as? NEVPNConnection else { return }
            Task { @MainActor [weak self] in
                guard let self, connection === self.manager?.connection else { return }
                self.onStatus?(self.map(connection.status))
            }
        }
    }
    deinit { if let observer { NotificationCenter.default.removeObserver(observer) } }
    func reload() async throws {
        let token = UUID(); generation = token
        let all = try await NETunnelProviderManager.loadAllFromPreferences()
        guard generation == token else { return }
        manager = all.first { ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == providerID }
    }
    func prepare() async throws {
        guard !providerID.isEmpty else { throw ConfigurationError(message: "隧道标识缺失，请重新安装开发构建。") }
        let token = UUID(); generation = token
        let all = try await NETunnelProviderManager.loadAllFromPreferences()
        guard generation == token else { throw CancellationError() }
        let target = all.first { ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == providerID } ?? NETunnelProviderManager()
        manager = target
        if status.connected { return }
        let configuration = NETunnelProviderProtocol()
        configuration.providerBundleIdentifier = providerID
        configuration.serverAddress = "Crossbow"
        configuration.disconnectOnSleep = false
        target.protocolConfiguration = configuration
        target.localizedDescription = "Crossbow"
        target.isOnDemandEnabled = false
        target.isEnabled = true
        try await target.saveToPreferences()
        try await target.loadFromPreferences()
    }
    func start() throws {
        guard let manager else { throw ConfigurationError(message: "系统 VPN 配置尚未就绪，请重试连接。") }
        try manager.connection.startVPNTunnel()
    }
    func stop() { manager?.connection.stopVPNTunnel() }
    private func map(_ value: NEVPNStatus) -> TunnelStatus {
        switch value {
        case .connected: return .connected
        case .connecting: return .connecting
        case .disconnecting: return .disconnecting
        case .reasserting: return .reasserting
        case .disconnected: return .disconnected
        default: return .invalid
        }
    }
}

private final class HTTPSRedirectGuard: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    private let lock = NSLock()
    private var redirectCounts: [Int: Int] = [:]
    private let maxRedirects = 5

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest,
        completionHandler: @escaping (URLRequest?) -> Void
    ) {
        guard let url = request.url,
              url.scheme?.lowercased() == "https",
              let host = url.host, !host.isEmpty else {
            completionHandler(nil)
            return
        }
        let allowed: Bool
        lock.lock()
        let count = redirectCounts[task.taskIdentifier, default: 0] + 1
        redirectCounts[task.taskIdentifier] = count
        allowed = count <= maxRedirects
        lock.unlock()
        completionHandler(allowed ? request : nil)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        lock.lock()
        redirectCounts.removeValue(forKey: task.taskIdentifier)
        lock.unlock()
    }
}

private final class ProbeGate: @unchecked Sendable {
    private let lock = NSLock()
    private var finished = false
    private let connection: NWConnection
    private var continuation: CheckedContinuation<NodeProbeState, Never>?

    init(connection: NWConnection, continuation: CheckedContinuation<NodeProbeState, Never>) {
        self.connection = connection
        self.continuation = continuation
    }

    func finish(_ state: NodeProbeState) {
        let cont: CheckedContinuation<NodeProbeState, Never>?
        lock.lock()
        if finished {
            cont = nil
        } else {
            finished = true
            cont = continuation
            continuation = nil
        }
        lock.unlock()
        guard let cont else { return }
        connection.cancel()
        cont.resume(returning: state)
    }
}

private func makeEphemeralSession(timeout: TimeInterval, delegate: (any URLSessionDelegate)? = nil) -> URLSession {
    let config = URLSessionConfiguration.ephemeral
    config.urlCache = nil
    config.httpCookieStorage = nil
    config.requestCachePolicy = .reloadIgnoringLocalCacheData
    config.timeoutIntervalForRequest = timeout
    config.timeoutIntervalForResource = timeout
    return URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
}

@MainActor
final class TunnelManager: ObservableObject {
    @Published private(set) var profileName: String?
    @Published private(set) var lastRecord = "暂无隧道运行记录"
    @Published var routeMode: RoutingMode = .rule
    @Published private(set) var dnsMode: DNSInspectionMode = .none
    @Published private(set) var groups: [ProxyGroup] = []
    @Published private(set) var nodes: [ProxyNode] = []
    @Published var activeGroupID: String = ""
    @Published private(set) var profiles: [SavedProfileRecord] = []
    @Published private(set) var activeProfileID: UUID?
    @Published private(set) var isTestingAll = false
    @Published private(set) var isProbingSites = false
    @Published private(set) var isImportingRemote = false
    @Published var tunnelOptions: TunnelOptions = TunnelOptions.load() {
        didSet {
            guard tunnelOptions != oldValue else { return }
            tunnelOptions.save()
            persistEffectiveConfiguration(notify: true)
            rebuildDiagnostics()
        }
    }
    @Published private(set) var siteChecks: [SiteCheckResult] = [
        SiteCheckResult(id: "google", name: "Google", host: "www.google.com", urlString: "https://www.google.com/generate_204"),
        SiteCheckResult(id: "github", name: "GitHub", host: "github.com", urlString: "https://github.com"),
        SiteCheckResult(id: "youtube", name: "YouTube", host: "www.youtube.com", urlString: "https://www.youtube.com"),
        SiteCheckResult(id: "x", name: "X (Twitter)", host: "x.com", urlString: "https://x.com")
    ]
    @Published private(set) var diagnostics: [DiagnosticStep] = []

    let notices = Notifications()
    private let lifecycle: TunnelLifecycle
    private var changes: AnyCancellable?
    private var statusChanges: AnyCancellable?
    private var noticeChanges: AnyCancellable?
    private var baseSnapshot: ConfigurationSnapshot?
    private var activeSnapshot: ConfigurationSnapshot?
    private var latencyTask: Task<Void, Never>?
    private var singleNodeTasks: [String: Task<Void, Never>] = [:]
    private var latencyGeneration: UInt64 = 0
    private let importOperationID = UUID()

    var connected: Bool { lifecycle.connected }
    var pending: Bool { lifecycle.pending }
    var label: String { lifecycle.label }
    var cancelling: Bool { lifecycle.phase == .cancelling }
    var status: TunnelStatus { lifecycle.status }

    var activeGroup: ProxyGroup? {
        groups.first(where: { $0.id == activeGroupID }) ?? groups.first
    }

    var primaryGroup: ProxyGroup? {
        groups.first(where: { $0.isSelectable }) ?? groups.first
    }

    func fastestNode(in group: ProxyGroup?) -> ProxyNode? {
        let candidates: [ProxyNode]
        if let group, !group.memberTags.isEmpty {
            let memberSet = Set(group.memberTags)
            let directMembers = nodes.filter { memberSet.contains($0.id) }
            candidates = directMembers.isEmpty ? nodes : directMembers
        } else {
            candidates = nodes
        }
        return candidates.compactMap { node -> (ProxyNode, Int)? in
            guard let ms = node.probe.latencyMs else { return nil }
            return (node, ms)
        }.min(by: { $0.1 < $1.1 })?.0
    }

    var fastestNode: ProxyNode? {
        fastestNode(in: primaryGroup)
    }

    func isAutoSelection(_ tag: String, in group: ProxyGroup?) -> Bool {
        if tag == "auto" { return true }
        return groups.contains(where: { $0.id == tag && $0.type == "URLTest" })
    }

    var primaryExitNode: ProxyNode? {
        guard let group = primaryGroup else { return nodes.first }
        if isAutoSelection(group.selectedTag, in: group) {
            return fastestNode(in: group) ?? nodes.first
        }
        return nodes.first(where: { $0.id == group.selectedTag }) ?? nodes.first
    }

    var isAutoSelectedInPrimary: Bool {
        guard let group = primaryGroup else { return false }
        return isAutoSelection(group.selectedTag, in: group)
    }

    var activeProfile: SavedProfileRecord? {
        if let activeProfileID, let found = profiles.first(where: { $0.id == activeProfileID }) {
            return found
        }
        if let profileName {
            return profiles.first(where: { $0.name == profileName })
        }
        return nil
    }

    var hasSiteWarning: Bool {
        siteChecks.contains {
            if case .restricted = $0.state { return true }
            if case .failed = $0.state { return true }
            return false
        }
    }

    init() {
        lifecycle = TunnelLifecycle(
            controller: SystemTunnelController(),
            stopKind: { (try? SharedFiles.appGroup())?.lastStopKind() ?? .unknown }
        ) { _ = try SharedFiles.appGroup().load() }
        changes = lifecycle.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }
        statusChanges = lifecycle.$status
            .combineLatest(lifecycle.$phase)
            .dropFirst()
            .sink { [weak self] _, _ in
                Task { @MainActor [weak self] in
                    self?.rebuildDiagnostics()
                }
            }
        noticeChanges = notices.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
        lifecycle.onFeedback = { [weak self] event in
            guard let self else { return }
            if event.kind == .error {
                self.notices.publish(event.id, kind: .error, title: event.title, description: event.message)
            } else {
                self.notices.dismiss(event.id)
            }
            self.refreshRecord()
        }
        rebuildDiagnostics()
        Task { await reload() }
    }

    func reload() async {
        do {
            try await lifecycle.reload()
            refreshRecord()
        } catch {
            notices.publish(UUID(), kind: .error, title: "无法读取 VPN 配置", description: "请检查系统权限和签名设置后重试。")
        }
    }

    func reportImportError(title: String, description: String) {
        notices.publish(importOperationID, kind: .error, title: title, description: description)
    }

    @discardableResult
    func importConfiguration(data: Data, name: String, source: ProfileSourceKind = .local, sourceURL: String? = nil, operationID: UUID? = nil) -> Bool {
        let id = operationID ?? importOperationID
        guard !connected && !pending else {
            notices.publish(id, kind: .info, title: "请先断开连接再导入配置")
            return false
        }
        do {
            let snapshot = try ConfigurationSnapshot(
                name: name,
                data: data,
                ipv6Enabled: tunnelOptions.ipv6Enabled,
                bypassLan: tunnelOptions.bypassLan
            )
            let files = try SharedFiles.appGroup()
            let record = try files.saveProfileSnapshot(snapshot, source: source, sourceURL: sourceURL, compatWarnings: snapshot.compatWarnings)
            cancelAllProbesSilently()
            activeProfileID = record.id
            baseSnapshot = snapshot
            applyLoadedSnapshot(snapshot, preserveProbes: false)
            persistEffectiveConfiguration(notify: false)
            profiles = files.listProfiles()
            rebuildDiagnostics()
            let detail = snapshot.compatWarnings.isEmpty
                ? "格式：\(snapshot.sourceFormat.rawValue)，共识别 \(nodes.count) 个代理节点；连接时由固定版本内核完成最终校验。"
                : "格式：\(snapshot.sourceFormat.rawValue)，共识别 \(nodes.count) 个代理节点（含 \(snapshot.compatWarnings.count) 项兼容提示，详见兼容检查）。"
            notices.publish(id, kind: .success, title: "配置已导入", description: detail)
            return true
        } catch let error as ConfigurationError {
            notices.publish(id, kind: .error, title: "配置导入失败", description: error.message)
            return false
        } catch {
            notices.publish(id, kind: .error, title: "配置导入失败", description: "请检查配置格式及文件权限。")
            return false
        }
    }

    @discardableResult
    func importFromInput(_ rawInput: String, name: String) async -> Bool {
        let id = importOperationID
        guard !connected && !pending else {
            notices.publish(id, kind: .info, title: "请先断开连接再导入订阅")
            return false
        }
        guard !isImportingRemote else { return false }
        let trimmed = rawInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            notices.publish(id, kind: .error, title: "输入为空", description: "请输入 HTTPS 订阅链接，或直接粘贴分享链接 / Base64 / Clash YAML / sing-box JSON。")
            return false
        }
        let lower = trimmed.lowercased()
        if lower.hasPrefix("https://") {
            return await importFromURL(trimmed, name: name)
        }
        if lower.hasPrefix("http://") {
            notices.publish(id, kind: .error, title: "订阅链接无效", description: "远程订阅仅支持以 https:// 开头的链接。")
            return false
        }
        let resolvedName = name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "粘贴订阅"
            : name.trimmingCharacters(in: .whitespacesAndNewlines)
        return importConfiguration(data: Data(trimmed.utf8), name: resolvedName, source: .local, operationID: id)
    }

    @discardableResult
    func importFromURL(_ rawURL: String, name: String) async -> Bool {
        let id = importOperationID
        guard !connected && !pending else {
            notices.publish(id, kind: .info, title: "请先断开连接再导入订阅")
            return false
        }
        guard !isImportingRemote else { return false }
        let trimmed = rawURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed),
              let scheme = url.scheme?.lowercased(), scheme == "https",
              let host = url.host, !host.isEmpty else {
            notices.publish(id, kind: .error, title: "订阅链接无效", description: "请输入以 https:// 开头的配置链接。")
            return false
        }
        isImportingRemote = true
        defer { isImportingRemote = false }

        let session = makeEphemeralSession(timeout: 15, delegate: HTTPSRedirectGuard())
        defer { session.finishTasksAndInvalidate() }

        do {
            var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
            request.setValue("Crossbow-iOS (sing-box/\(CoreVersion.singBox); clash-verge-compatible)", forHTTPHeaderField: "User-Agent")
            let (bytes, response) = try await session.bytes(for: request)
            if let http = response as? HTTPURLResponse {
                guard (200...299).contains(http.statusCode) else {
                    notices.publish(id, kind: .error, title: "订阅下载失败", description: "服务器返回状态码 HTTP \(http.statusCode)。")
                    return false
                }
                if http.expectedContentLength > 1_048_576 {
                    notices.publish(id, kind: .error, title: "配置文件过大", description: "远程配置超过 1 MB 限制，请精简后重试。")
                    return false
                }
            }
            var data = Data()
            data.reserveCapacity(min(Int(max(0, response.expectedContentLength)), 65_536))
            for try await byte in bytes {
                if data.count >= 1_048_576 {
                    notices.publish(id, kind: .error, title: "配置文件过大", description: "远程配置超过 1 MB 限制，请精简后重试。")
                    return false
                }
                data.append(byte)
            }
            let finalName = name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                ? host
                : name.trimmingCharacters(in: .whitespacesAndNewlines)
            return importConfiguration(data: data, name: finalName, source: .remote, sourceURL: trimmed, operationID: id)
        } catch {
            notices.publish(id, kind: .error, title: "无法获取远程配置", description: "请检查网络连接、HTTPS 证书或确认链接返回 Clash YAML、sing-box JSON、Base64 或分享链接格式。")
            return false
        }
    }

    func activateProfile(_ record: SavedProfileRecord) {
        let id = UUID()
        guard !connected && !pending && !isImportingRemote else {
            notices.publish(id, kind: .info, title: isImportingRemote ? "正在导入订阅，请稍候" : "请先断开连接再切换配置")
            return
        }
        do {
            cancelAllProbesSilently()
            let files = try SharedFiles.appGroup()
            let snapshot = try files.activateProfile(record)
            activeProfileID = record.id
            baseSnapshot = snapshot
            applyLoadedSnapshot(snapshot, preserveProbes: false)
            persistEffectiveConfiguration(notify: false)
            rebuildDiagnostics()
        } catch let error as ConfigurationError {
            notices.publish(id, kind: .error, title: "切换配置失败", description: error.message)
        } catch {
            notices.publish(id, kind: .error, title: "切换配置失败", description: "无法读取已保存的配置快照。")
        }
    }

    func setRouteMode(_ mode: RoutingMode) {
        guard routeMode != mode else { return }
        routeMode = mode
        let id = UUID()
        let saved = persistEffectiveConfiguration(notify: false)
        if activeSnapshot != nil && !saved {
            notices.publish(id, kind: .warning, title: "路由模式切换未保存", description: "无法写入配置快照，请检查 App Group 权限。")
        }
        rebuildDiagnostics()
    }

    func selectNode(_ nodeID: String, in groupID: String) {
        guard let idx = groups.firstIndex(where: { $0.id == groupID }) else { return }
        guard groups[idx].isSelectable else { return }
        groups[idx].selectedTag = nodeID

        let saved = persistEffectiveConfiguration(notify: false)
        if activeSnapshot != nil && !saved {
            notices.publish(UUID(), kind: .warning, title: "节点选择未保存", description: "无法写入配置快照，请检查 App Group 权限。")
        }
    }

    func toggleLatencyTestAll() {
        if isTestingAll {
            cancelLatencyTest()
            return
        }
        guard !nodes.isEmpty else {
            notices.publish(UUID(), kind: .info, title: "暂无可测速的代理节点", description: "请先在配置页导入包含代理节点的配置。")
            return
        }

        cancelSingleNodeProbes()
        latencyGeneration &+= 1
        let generation = latencyGeneration
        isTestingAll = true
        for idx in nodes.indices {
            nodes[idx].probe = .testing
        }

        let snapshotNodes = nodes
        latencyTask = Task { [weak self] in
            let maxConcurrency = 6
            await withTaskGroup(of: (String, NodeProbeState).self) { group in
                var iterator = snapshotNodes.makeIterator()
                for _ in 0..<min(maxConcurrency, snapshotNodes.count) {
                    if let node = iterator.next() {
                        group.addTask {
                            let result = await Self.measureTCPReachability(host: node.serverHost, port: node.serverPort)
                            return (node.id, result)
                        }
                    }
                }
                while let (nodeID, result) = await group.next() {
                    if Task.isCancelled {
                        group.cancelAll()
                        break
                    }
                    await MainActor.run {
                        guard let self, self.latencyGeneration == generation else { return }
                        if let idx = self.nodes.firstIndex(where: { $0.id == nodeID }) {
                            self.nodes[idx].probe = result
                        }
                    }
                    if let nextNode = iterator.next(), !Task.isCancelled {
                        group.addTask {
                            let res = await Self.measureTCPReachability(host: nextNode.serverHost, port: nextNode.serverPort)
                            return (nextNode.id, res)
                        }
                    }
                }
            }
            guard let self, self.latencyGeneration == generation else { return }
            self.isTestingAll = false
            self.latencyTask = nil
            if !Task.isCancelled {
                if self.fastestNode?.probe.latencyMs == nil {
                    self.notices.publish(UUID(), kind: .warning, title: "节点测速完成", description: "未测到可用节点，请检查网络或配置。")
                }
            }
        }
    }

    func cancelLatencyTest() {
        latencyGeneration &+= 1
        latencyTask?.cancel()
        latencyTask = nil
        cancelSingleNodeProbes()
        isTestingAll = false
        for idx in nodes.indices where nodes[idx].probe == .testing {
            nodes[idx].probe = .untested
        }
    }

    func testSingleNode(_ nodeID: String) {
        guard !isTestingAll else { return }
        guard let idx = nodes.firstIndex(where: { $0.id == nodeID }) else { return }
        guard nodes[idx].probe != .testing else { return }
        let host = nodes[idx].serverHost
        let port = nodes[idx].serverPort
        let generation = latencyGeneration
        nodes[idx].probe = .testing

        singleNodeTasks[nodeID]?.cancel()
        singleNodeTasks[nodeID] = Task { [weak self] in
            let result = await Self.measureTCPReachability(host: host, port: port)
            guard let self, !Task.isCancelled, self.latencyGeneration == generation else { return }
            self.singleNodeTasks.removeValue(forKey: nodeID)
            if let currentIdx = self.nodes.firstIndex(where: { $0.id == nodeID }) {
                self.nodes[currentIdx].probe = result
            }
        }
    }

    private func cancelSingleNodeProbes() {
        for task in singleNodeTasks.values {
            task.cancel()
        }
        singleNodeTasks.removeAll()
    }

    private func cancelAllProbesSilently() {
        latencyGeneration &+= 1
        latencyTask?.cancel()
        latencyTask = nil
        cancelSingleNodeProbes()
        isTestingAll = false
    }

    func probeSites() async {
        guard !isProbingSites else { return }
        isProbingSites = true
        for idx in siteChecks.indices {
            siteChecks[idx].state = .testing
        }

        let targets = siteChecks
        await withTaskGroup(of: (String, SiteCheckResult.State).self) { group in
            for item in targets {
                group.addTask {
                    let result = await Self.probeSingleSite(urlString: item.urlString)
                    return (item.id, result)
                }
            }
            for await (id, state) in group {
                if let idx = siteChecks.firstIndex(where: { $0.id == id }) {
                    siteChecks[idx].state = state
                }
            }
        }

        isProbingSites = false
        rebuildDiagnostics()
    }

    func connect() async { await lifecycle.connect() }
    func disconnect() { lifecycle.disconnect() }

    func sanitizedDiagnosticReport() -> String {
        let lines = diagnostics.map { step in
            let tag = step.status == .ok ? "OK" : step.status == .warn ? "WARN" : "ERR"
            let sanitizedDetail: String
            if step.step == 2 {
                sanitizedDetail = activeSnapshot != nil ? "已校验当前配置快照 · 摘要一致" : "尚未导入配置"
            } else {
                sanitizedDetail = step.detail
            }
            return "[\(step.step)] [\(tag)] \(step.title): \(sanitizedDetail)"
        }
        return """
        Crossbow iOS Diagnostic Report (Sanitized)
        Core: sing-box \(CoreVersion.singBox)
        VPN Status: \(label)
        Last Record: \(lastRecord)
        ---
        \(lines.joined(separator: "\n"))
        """
    }

    @discardableResult
    private func persistEffectiveConfiguration(notify: Bool) -> Bool {
        guard let base = baseSnapshot else { return false }
        var groupSelections: [String: String] = [:]
        var fastestByGroup: [String: String] = [:]
        for group in groups where group.isSelectable {
            groupSelections[group.id] = group.selectedTag
            if let fastest = fastestNode(in: group) {
                fastestByGroup[group.id] = fastest.id
            }
        }
        do {
            let updated = try ConfigurationInspector.rewriteRoute(
                from: base,
                mode: routeMode,
                groupSelections: groupSelections,
                primaryGroupID: primaryGroup?.id,
                fastestTagByGroup: fastestByGroup,
                ipv6Enabled: tunnelOptions.ipv6Enabled,
                bypassLan: tunnelOptions.bypassLan
            )
            let files = try SharedFiles.appGroup()
            try files.save(updated)
            let state = ActiveRoutingState(
                baseRevision: base.revision,
                mode: routeMode,
                groupSelections: groupSelections,
                activeProfileID: activeProfileID
            )
            try files.saveRoutingState(state)
            activeSnapshot = updated
            return true
        } catch {
            if notify {
                notices.publish(UUID(), kind: .warning, title: "隧道选项未保存", description: "无法写入配置快照，请检查 App Group 权限。")
            }
            return false
        }
    }

    private func refreshRecord() {
        guard let files = try? SharedFiles.appGroup() else {
            rebuildDiagnostics()
            return
        }
        profiles = files.listProfiles()
        lastRecord = files.status()
        if let snapshot = try? files.load() {
            let base = files.loadBaseSnapshot() ?? snapshot
            baseSnapshot = base
            if activeSnapshot == nil || activeSnapshot?.revision != snapshot.revision {
                applyLoadedSnapshot(snapshot, preserveProbes: true)
                if let savedState = files.loadRoutingState(), savedState.baseRevision == base.revision {
                    routeMode = savedState.mode
                    if let savedProfileID = savedState.activeProfileID {
                        activeProfileID = savedProfileID
                    }
                    for idx in groups.indices where groups[idx].isSelectable {
                        if let savedSelection = savedState.groupSelections[groups[idx].id], !savedSelection.isEmpty {
                            groups[idx].selectedTag = savedSelection
                        }
                    }
                }
            }
            if activeProfileID == nil {
                activeProfileID = profiles.first(where: { $0.name == snapshot.name })?.id
            }
        } else {
            profileName = nil
            baseSnapshot = nil
            activeSnapshot = nil
            dnsMode = .none
            groups = []
            nodes = []
        }
        rebuildDiagnostics()
    }

    private func applyLoadedSnapshot(_ snapshot: ConfigurationSnapshot, preserveProbes: Bool) {
        let existingProbes = preserveProbes
            ? Dictionary(uniqueKeysWithValues: nodes.map { ($0.id, $0.probe) })
            : [:]
        activeSnapshot = snapshot
        profileName = snapshot.name
        let parsed = ConfigurationInspector.inspect(snapshot: snapshot)
        groups = parsed.groups
        nodes = parsed.nodes.map { node in
            var copy = node
            if let probe = existingProbes[node.id] {
                copy.probe = probe
            }
            return copy
        }
        routeMode = parsed.routeMode
        dnsMode = parsed.dnsMode
        if !groups.contains(where: { $0.id == activeGroupID }) {
            activeGroupID = groups.first?.id ?? ""
        }
    }

    func rebuildDiagnostics() {
        let hasSnapshot = activeSnapshot != nil
        let isAuthorized = status != .invalid
        let dnsDetail = "\(dnsMode.label) · 启用 DNS 劫持"

        let reachableSites = siteChecks.filter {
            if case .reachable = $0.state { return true }
            return false
        }.count
        let restrictedSites = siteChecks.filter {
            if case .restricted = $0.state { return true }
            return false
        }.count
        let failedSites = siteChecks.filter {
            if case .failed = $0.state { return true }
            return false
        }.count
        let testedSites = reachableSites + restrictedSites + failedSites

        let siteStatus: DiagnosticStep.Status
        let siteDetail: String
        if testedSites == 0 {
            siteStatus = connected ? .ok : .warn
            siteDetail = connected ? "尚未执行站点探测，可点下方站点探测验证" : "未连接隧道，连接后可探测出口连通性"
        } else if failedSites > 0 && reachableSites == 0 && restrictedSites == 0 {
            siteStatus = .error
            siteDetail = "全部 \(failedSites) 个站点探测失败，请检查出口节点或网络"
        } else if failedSites > 0 || restrictedSites > 0 {
            siteStatus = .warn
            siteDetail = "\(reachableSites)/\(siteChecks.count) 可达，\(restrictedSites) 受限，\(failedSites) 失败（不影响隧道在线状态）"
        } else {
            siteStatus = .ok
            siteDetail = "已探测 \(reachableSites)/\(siteChecks.count) 个常用站点可达"
        }

        diagnostics = [
            DiagnosticStep(step: 1, title: "内核状态", detail: "sing-box / libbox \(CoreVersion.singBox) 进程内集成", status: .ok),
            DiagnosticStep(step: 2, title: "App Group 配置快照", detail: hasSnapshot ? "已校验「\(profileName ?? "当前配置")」· 摘要一致" : "尚未导入配置，请先在配置页导入", status: hasSnapshot ? .ok : .warn),
            DiagnosticStep(step: 3, title: "系统 VPN 权限", detail: isAuthorized ? "NETunnelProviderManager 已登记" : "首次连接时将弹出系统 VPN 授权框", status: isAuthorized ? .ok : .warn),
            DiagnosticStep(step: 4, title: "PacketTunnel 扩展", detail: "当前状态：\(label) · \(lastRecord)", status: connected ? .ok : .warn),
            DiagnosticStep(step: 5, title: "DNS 配置", detail: dnsDetail, status: hasSnapshot ? .ok : .warn),
            DiagnosticStep(step: 6, title: "站点连通性", detail: siteDetail, status: siteStatus),
            DiagnosticStep(step: 7, title: "IPv6 与网络切换", detail: tunnelOptions.ipv6Enabled ? "已启用 IPv6 / NAT64 双栈支持" : "当前仅启用 IPv4 路由", status: .ok)
        ]
    }

    private nonisolated static func probeSingleSite(urlString: String) async -> SiteCheckResult.State {
        guard let url = URL(string: urlString) else { return .failed("无效地址") }
        let session = makeEphemeralSession(timeout: 8)
        defer { session.finishTasksAndInvalidate() }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 8)
        request.httpMethod = "HEAD"
        let clock = ContinuousClock()
        let start = clock.now
        do {
            let (_, response) = try await session.data(for: request)
            let duration = start.duration(to: clock.now)
            let elapsed = max(1, Int(duration.components.seconds * 1000) + Int(duration.components.attoseconds / 1_000_000_000_000_000))
            if let http = response as? HTTPURLResponse {
                if (200...399).contains(http.statusCode) {
                    return .reachable(code: http.statusCode, ms: elapsed)
                }
                return .restricted(code: http.statusCode, ms: elapsed)
            }
            return .reachable(code: 200, ms: elapsed)
        } catch {
            return .failed("超时")
        }
    }

    private nonisolated static func measureTCPReachability(host: String?, port: Int?) async -> NodeProbeState {
        guard let host, !host.isEmpty, let port, port > 0, port <= 65535,
              let nwPort = NWEndpoint.Port(rawValue: UInt16(port)) else {
            return .timeout
        }
        let queue = DispatchQueue(label: "com.crossbow.ios.probe.\(UUID().uuidString)")
        let connection = NWConnection(host: NWEndpoint.Host(host), port: nwPort, using: .tcp)
        let clock = ContinuousClock()
        let start = clock.now
        var gateBox: ProbeGate?

        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                let gate = ProbeGate(connection: connection, continuation: continuation)
                gateBox = gate
                if Task.isCancelled {
                    gate.finish(.timeout)
                    return
                }
                connection.stateUpdateHandler = { state in
                    switch state {
                    case .ready:
                        let duration = start.duration(to: clock.now)
                        let ms = max(1, Int(duration.components.seconds * 1000) + Int(duration.components.attoseconds / 1_000_000_000_000_000))
                        gate.finish(.ok(ms))
                    case .failed, .cancelled:
                        gate.finish(.timeout)
                    default:
                        break
                    }
                }
                connection.start(queue: queue)
                queue.asyncAfter(deadline: .now() + 4.0) {
                    gate.finish(.timeout)
                }
            }
        } onCancel: {
            gateBox?.finish(.timeout)
            connection.cancel()
        }
    }
}
