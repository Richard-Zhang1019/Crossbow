import Foundation
import Combine

@MainActor
final class Notifications: ObservableObject {
    enum Kind: Equatable { case progress, success, warning, error, info }
    struct Notice: Identifiable, Equatable {
        let id: UUID
        var kind: Kind
        var title: String
        var description: String
        var timestamp: Date = Date()
    }
    @Published private(set) var active: [Notice] = []
    @Published private(set) var history: [Notice] = []
    @Published private(set) var modalDepth: Int = 0
    private let successDelay: Duration
    private let infoDelay: Duration
    private let warningDelay: Duration
    private var dismissTasks: [UUID: Task<Void, Never>] = [:]

    init(
        successDelay: Duration = .seconds(3),
        infoDelay: Duration = .seconds(5),
        warningDelay: Duration = .seconds(8)
    ) {
        self.successDelay = successDelay
        self.infoDelay = infoDelay
        self.warningDelay = warningDelay
    }

    func publish(_ id: UUID, kind: Kind, title: String, description: String = "") {
        dismissTasks[id]?.cancel()
        dismissTasks.removeValue(forKey: id)
        let notice = Notice(id: id, kind: kind, title: title, description: description)
        active.removeAll { $0.id == id }
        active.append(notice)
        while active.count > 2 {
            var evictIndex = 0
            var lowestPriority = priority(for: active[0].kind)
            for idx in 1..<active.count {
                let candidate = priority(for: active[idx].kind)
                if candidate < lowestPriority {
                    lowestPriority = candidate
                    evictIndex = idx
                }
            }
            let evicted = active.remove(at: evictIndex)
            dismissTasks[evicted.id]?.cancel()
            dismissTasks.removeValue(forKey: evicted.id)
        }
        history.removeAll { $0.id == id }
        history.insert(notice, at: 0)
        history = Array(history.prefix(50))
        if let delay = autoDismissDelay(for: kind) {
            dismissTasks[id] = Task { [weak self] in
                do { try await Task.sleep(for: delay) } catch { return }
                self?.dismiss(id)
            }
        }
    }

    func dismiss(_ id: UUID) {
        dismissTasks[id]?.cancel()
        dismissTasks.removeValue(forKey: id)
        active.removeAll { $0.id == id }
    }

    func clearHistory() {
        history.removeAll()
    }

    func enterModal() { modalDepth += 1 }
    func exitModal() { modalDepth = max(0, modalDepth - 1) }

    private func priority(for kind: Kind) -> Int {
        switch kind {
        case .error: return 3
        case .warning: return 2
        case .progress: return 1
        case .info, .success: return 0
        }
    }

    private func autoDismissDelay(for kind: Kind) -> Duration? {
        switch kind {
        case .success: return successDelay
        case .info: return infoDelay
        case .warning: return warningDelay
        case .progress, .error: return nil
        }
    }
}
