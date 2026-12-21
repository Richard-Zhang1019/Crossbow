import XCTest
@testable import CrossbowMobileShared

@MainActor
final class NotificationsTests: XCTestCase {
    func testSuccessAndInfoAutoDismissWhileErrorAndProgressPersist() async throws {
        let notices = Notifications(
            successDelay: .milliseconds(30),
            infoDelay: .milliseconds(50),
            warningDelay: .milliseconds(70)
        )
        let successID = UUID()
        let infoID = UUID()
        let errorID = UUID()
        let progressID = UUID()

        notices.publish(successID, kind: .success, title: "ok")
        notices.publish(infoID, kind: .info, title: "info")
        XCTAssertEqual(notices.active.count, 2)
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertTrue(notices.active.isEmpty)
        XCTAssertEqual(notices.history.count, 2)

        notices.publish(errorID, kind: .error, title: "err")
        notices.publish(progressID, kind: .progress, title: "busy")
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertEqual(notices.active.map(\.id), [errorID, progressID])

        notices.clearHistory()
        XCTAssertTrue(notices.history.isEmpty)
    }

    func testUpdatingSuccessToErrorCancelsAutoDismiss() async throws {
        let notices = Notifications(successDelay: .milliseconds(40))
        let id = UUID()
        notices.publish(id, kind: .success, title: "ok")
        notices.publish(id, kind: .error, title: "failed")
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(notices.active.first?.id, id)
        XCTAssertEqual(notices.active.first?.kind, .error)
    }

    func testErrorNoticeIsNotEvictedByLowerPriorityNotices() {
        let notices = Notifications(
            successDelay: .seconds(60),
            infoDelay: .seconds(60),
            warningDelay: .seconds(60)
        )
        let error1 = UUID()
        let info = UUID()
        let success = UUID()
        let error2 = UUID()

        notices.publish(error1, kind: .error, title: "err1")
        notices.publish(info, kind: .info, title: "info")
        notices.publish(success, kind: .success, title: "ok")
        XCTAssertEqual(notices.active.map(\.id), [error1, success])

        notices.publish(error2, kind: .error, title: "err2")
        XCTAssertEqual(notices.active.map(\.id), [error1, error2])
    }
}
