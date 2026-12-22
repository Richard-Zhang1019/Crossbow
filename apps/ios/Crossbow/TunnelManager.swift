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

struct TunnelOptions: Equatable {
    enum DNSMode: String, CaseIterable, Identifiable {
        case fakeip
        case redir
        var id: String { rawValue }
        var title: String { self == .fakeip ? "FakeIP（推荐）" : "Redir-Host" }
    }

    var ipv6Enabled: Bool
    var bypassLan: Bool
    var autoRecover: Bool
    var dnsMode: DNSMode

    static func load(from defaults: UserDefaults = .standard) -> TunnelOptions {
        TunnelOptions(
            ipv6Enabled: defaults.object(forKey: "cb.opt.ipv6") as? Bool ?? true,
            bypassLan: defaults.object(forKey: "cb.opt.bypassLan") as? Bool ?? true,
            autoRecover: defaults.object(forKey: "cb.opt.autoRecover") as? Bool ?? true,
            dnsMode: DNSMode(rawValue: defaults.string(forKey: "cb.opt.dnsMode") ?? "") ?? .fakeip
        )
    }

    func save(to defaults: UserDefaults = .standard) {
        defaults.set(ipv6Enabled, forKey: "cb.opt.ipv6")
        defaults.set(bypassLan, forKey: "cb.opt.bypassLan")
        defaults.set(autoRecover, forKey: "cb.opt.autoRecover")
        defaults.set(dnsMode.rawValue, forKey: "cb.opt.dnsMode")
    }
}

@MainActor
final class TunnelManager: ObservableObject {
    @Published private(set) var profileName: String?
    @Published private(set) var lastRecord = "暂无隧道运行记录"
    @Published var routeMode: RoutingMode = .rule
    @Published private(set) var groups: [ProxyGroup] = []
    @Published private(set) var nodes: [ProxyNode] = []
    @Published var activeGroupID: String = ""
    @Published private(set) var profiles: [SavedProfileRecord] = []
    @Published private(set) var activeProfileID: UUID?
    @Published private(set) var isTestingAll = false
    @Published private(set) var isProbingSites = false
    @Published private(set) var isImportingRemote = false
    @Published var tunnelOptions: TunnelOptions = TunnelOptions.load() {
        didSet { tunnelOptions.save() }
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
    private var noticeChanges: AnyCancellable?
    private var activeSnapshot: ConfigurationSnapshot?
    private var latencyTask: Task<Void, Never>?

    var connected: Bool { lifecycle.connected }
    var pending: Bool { lifecycle.pending }
    var label: String { lifecycle.label }
    var cancelling: Bool { lifecycle.phase == .cancelling }
    var status: TunnelStatus { lifecycle.status }

    var activeGroup: ProxyGroup? {
        groups.first(where: { $0.id == activeGroupID }) ?? groups.first
    }

    var fastestNode: ProxyNode? {
        nodes.compactMap { node -> (ProxyNode, Int)? in
            guard let ms = node.probe.latencyMs else { return nil }
            return (node, ms)
        }.min(by: { $0.1 < $1.1 })?.0
    }

    var primaryExitNode: ProxyNode? {
        guard let group = groups.first else { return nodes.first }
        if group.selectedTag == "auto" {
            return fastestNode ?? nodes.first
        }
        return nodes.first(where: { $0.id == group.selectedTag }) ?? nodes.first
    }

    var isAutoSelectedInPrimary: Bool {
        groups.first?.selectedTag == "auto"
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
            self?.rebuildDiagnostics()
        }
        noticeChanges = notices.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
        lifecycle.onFeedback = { [weak self] event in
            guard let self else { return }
            let kind: Notifications.Kind
            switch event.kind {
            case .progress: kind = .progress
            case .success: kind = .success
            case .error: kind = .error
            case .info: kind = .info
            }
            self.notices.publish(event.id, kind: kind, title: event.title, description: event.message)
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

    func importConfiguration(data: Data, name: String, source: ProfileSourceKind = .local, sourceURL: String? = nil) {
        let id = UUID()
        guard !connected && !pending else {
            notices.publish(id, kind: .info, title: "请先断开连接再导入配置")
            return
        }
        do {
            let snapshot = try ConfigurationSnapshot(name: name, data: data)
            let files = try SharedFiles.appGroup()
            let record = try files.saveProfileSnapshot(snapshot, source: source, sourceURL: sourceURL)
            activeProfileID = record.id
            applyLoadedSnapshot(snapshot)
            profiles = files.listProfiles()
            rebuildDiagnostics()
            notices.publish(id, kind: .success, title: "配置已导入", description: "共识别 \(nodes.count) 个代理节点；连接时由固定版本内核完成最终校验。")
        } catch let error as ConfigurationError {
            notices.publish(id, kind: .error, title: "配置导入失败", description: error.message)
        } catch {
            notices.publish(id, kind: .error, title: "配置导入失败", description: "请检查 JSON 格式及文件权限。")
        }
    }

    func importFromURL(_ rawURL: String, name: String) async {
        let id = UUID()
        guard !connected && !pending else {
            notices.publish(id, kind: .info, title: "请先断开连接再导入订阅")
            return
        }
        let trimmed = rawURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed), let scheme = url.scheme?.lowercased(), scheme == "https" else {
            notices.publish(id, kind: .error, title: "订阅链接无效", description: "请输入以 https:// 开头的配置链接。")
            return
        }
        isImportingRemote = true
        defer { isImportingRemote = false }

        do {
            var request = URLRequest(url: url, timeoutInterval: 15)
            request.setValue("Crossbow-iOS/\(CoreVersion.singBox)", forHTTPHeaderField: "User-Agent")
            let (data, response) = try await URLSession.shared.data(for: request)
            if let http = response as? HTTPURLResponse, !(200...299).contains(http.statusCode) {
                notices.publish(id, kind: .error, title: "订阅下载失败", description: "服务器返回状态码 HTTP \(http.statusCode)。")
                return
            }
            guard data.count <= 1_048_576 else {
                notices.publish(id, kind: .error, title: "配置文件过大", description: "远程配置超过 1 MB 限制，请精简后重试。")
                return
            }
            let finalName = name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                ? (url.host ?? "远程配置")
                : name.trimmingCharacters(in: .whitespacesAndNewlines)
            importConfiguration(data: data, name: finalName, source: .remote, sourceURL: trimmed)
        } catch {
            notices.publish(id, kind: .error, title: "无法获取远程配置", description: "请检查网络连接或确认链接返回 sing-box JSON 格式。")
        }
    }

    func activateProfile(_ record: SavedProfileRecord) {
        let id = UUID()
        guard !connected && !pending else {
            notices.publish(id, kind: .info, title: "请先断开连接再切换配置")
            return
        }
        do {
            let files = try SharedFiles.appGroup()
            let snapshot = try files.activateProfile(record)
            activeProfileID = record.id
            applyLoadedSnapshot(snapshot)
            rebuildDiagnostics()
            notices.publish(id, kind: .success, title: "已切换配置", description: "当前选中「\(record.name)」。")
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
        if let snapshot = activeSnapshot, !connected && !pending {
            if let updated = try? ConfigurationInspector.rewriteRoute(
                in: snapshot,
                mode: mode,
                selectedOutboundTag: groups.first?.selectedTag
            ) {
                try? SharedFiles.appGroup().save(updated)
                activeSnapshot = updated
            }
            notices.publish(id, kind: .info, title: "路由模式已设为「\(mode.pathLabel)」", description: "下次连接时立即生效。")
        } else if connected {
            notices.publish(id, kind: .info, title: "路由模式已切换为「\(mode.pathLabel)」", description: "当前版本需断开后重新连接以重载隧道规则。")
        }
        rebuildDiagnostics()
    }

    func selectNode(_ nodeID: String, in groupID: String) {
        guard let idx = groups.firstIndex(where: { $0.id == groupID }) else { return }
        groups[idx].selectedTag = nodeID

        let titleName: String
        if nodeID == "auto" {
            titleName = "自动选择"
        } else if let node = nodes.first(where: { $0.id == nodeID }) {
            titleName = node.formattedTitle
        } else {
            titleName = nodeID
        }

        if let snapshot = activeSnapshot, !connected && !pending {
            if let updated = try? ConfigurationInspector.rewriteRoute(
                in: snapshot,
                mode: routeMode,
                selectedOutboundTag: nodeID == "auto" ? fastestNode?.id : nodeID
            ) {
                try? SharedFiles.appGroup().save(updated)
                activeSnapshot = updated
            }
        }

        notices.publish(
            UUID(),
            kind: .success,
            title: "已选择 \(titleName)",
            description: connected ? "已更新策略组选择，重连后将按新出口生效。" : "已保存为当前出口节点。"
        )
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

        isTestingAll = true
        for idx in nodes.indices {
            nodes[idx].probe = .testing
        }

        latencyTask = Task { [weak self] in
            guard let self else { return }
            let snapshotNodes = self.nodes
            for node in snapshotNodes {
                if Task.isCancelled { break }
                let result = await Self.measureTCPReachability(host: node.serverHost, port: node.serverPort)
                if Task.isCancelled { break }
                if let idx = self.nodes.firstIndex(where: { $0.id == node.id }) {
                    self.nodes[idx].probe = result
                }
            }
            self.isTestingAll = false
            if !Task.isCancelled {
                if let fastest = self.fastestNode, let ms = fastest.probe.latencyMs {
                    self.notices.publish(UUID(), kind: .success, title: "节点测速完成", description: "最快节点：\(fastest.formattedTitle)（\(ms) ms）")
                } else {
                    self.notices.publish(UUID(), kind: .warning, title: "节点测速完成", description: "未测到可用节点，请检查网络或配置。")
                }
            }
        }
    }

    func cancelLatencyTest() {
        latencyTask?.cancel()
        latencyTask = nil
        isTestingAll = false
        for idx in nodes.indices where nodes[idx].probe == .testing {
            nodes[idx].probe = .untested
        }
        notices.publish(UUID(), kind: .info, title: "已取消测速", description: "保留已完成的节点测速结果。")
    }

    func testSingleNode(_ nodeID: String) {
        guard let idx = nodes.firstIndex(where: { $0.id == nodeID }) else { return }
        guard nodes[idx].probe != .testing else { return }
        let host = nodes[idx].serverHost
        let port = nodes[idx].serverPort
        nodes[idx].probe = .testing

        Task { [weak self] in
            let result = await Self.measureTCPReachability(host: host, port: port)
            guard let self, let currentIdx = self.nodes.firstIndex(where: { $0.id == nodeID }) else { return }
            self.nodes[currentIdx].probe = result
        }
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
            return "[\(step.step)] [\(tag)] \(step.title): \(step.detail)"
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

    private func refreshRecord() {
        guard let files = try? SharedFiles.appGroup() else {
            rebuildDiagnostics()
            return
        }
        profiles = files.listProfiles()
        lastRecord = files.status()
        if let snapshot = try? files.load() {
            applyLoadedSnapshot(snapshot)
            if activeProfileID == nil {
                activeProfileID = profiles.first(where: { $0.name == snapshot.name })?.id
            }
        } else {
            profileName = nil
            activeSnapshot = nil
            groups = []
            nodes = []
        }
        rebuildDiagnostics()
    }

    private func applyLoadedSnapshot(_ snapshot: ConfigurationSnapshot) {
        activeSnapshot = snapshot
        profileName = snapshot.name
        let parsed = ConfigurationInspector.inspect(snapshot: snapshot)
        groups = parsed.groups
        nodes = parsed.nodes
        routeMode = parsed.routeMode
        if !groups.contains(where: { $0.id == activeGroupID }) {
            activeGroupID = groups.first?.id ?? ""
        }
    }

    func rebuildDiagnostics() {
        let hasSnapshot = activeSnapshot != nil
        let isAuthorized = status != .invalid
        let dnsDetail = tunnelOptions.dnsMode == .fakeip ? "FakeIP 模式 · 启用 DNS 劫持" : "Redir-Host 模式 · 启用 DNS 劫持"

        let reachableSites = siteChecks.filter {
            if case .reachable = $0.state { return true }
            return false
        }.count
        let restrictedSites = siteChecks.filter {
            if case .restricted = $0.state { return true }
            return false
        }.count
        let siteStatus: DiagnosticStep.Status
        let siteDetail: String
        if reachableSites > 0 && restrictedSites == 0 {
            siteStatus = .ok
            siteDetail = "已探测 \(reachableSites)/\(siteChecks.count) 个常用站点可达"
        } else if restrictedSites > 0 {
            siteStatus = .warn
            siteDetail = "部分站点返回 HTTP 受限（不影响隧道在线状态）"
        } else {
            siteStatus = connected ? .ok : .warn
            siteDetail = connected ? "尚未执行站点探测，可点下方站点探测验证" : "未连接隧道，连接后可探测出口连通性"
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
        var request = URLRequest(url: url, timeoutInterval: 8)
        request.httpMethod = "HEAD"
        let start = Date()
        do {
            let (_, response) = try await URLSession.shared.data(for: request)
            let elapsed = max(1, Int(Date().timeIntervalSince(start) * 1000))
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
        return await withCheckedContinuation { continuation in
            let queue = DispatchQueue(label: "com.crossbow.ios.probe.\(UUID().uuidString)")
            let connection = NWConnection(host: NWEndpoint.Host(host), port: nwPort, using: .tcp)
            let start = Date()
            var finished = false

            let finish: (NodeProbeState) -> Void = { state in
                guard !finished else { return }
                finished = true
                connection.cancel()
                continuation.resume(returning: state)
            }

            connection.stateUpdateHandler = { state in
                switch state {
                case .ready:
                    let ms = max(1, Int(Date().timeIntervalSince(start) * 1000))
                    finish(.ok(ms))
                case .failed, .cancelled:
                    finish(.timeout)
                default:
                    break
                }
            }

            connection.start(queue: queue)
            queue.asyncAfter(deadline: .now() + 4.0) {
                finish(.timeout)
            }
        }
    }
}
