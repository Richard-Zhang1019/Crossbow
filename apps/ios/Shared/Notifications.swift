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
        if active.count > 2 {
            let overflow = active.prefix(active.count - 2)
            for item in overflow {
                dismissTasks[item.id]?.cancel()
                dismissTasks.removeValue(forKey: item.id)
            }
            active = Array(active.suffix(2))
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

    private func autoDismissDelay(for kind: Kind) -> Duration? {
        switch kind {
        case .success: return successDelay
        case .info: return infoDelay
        case .warning: return warningDelay
        case .progress, .error: return nil
        }
    }
}
