import XCTest
@testable import CrossbowMobileShared

@MainActor
final class NotificationsTests: XCTestCase {
    private func waitUntil(timeout: Duration = .seconds(2), _ condition: @MainActor () -> Bool) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: timeout)
        while !condition() {
            guard clock.now < deadline else {
                XCTFail("Timed out waiting for notification state")
                return
            }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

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
        try await waitUntil { notices.active.isEmpty }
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

    func testModalDepthTracksNestedSheetsWithoutUnderflow() {
        let notices = Notifications()
        XCTAssertEqual(notices.modalDepth, 0)
        notices.enterModal()
        XCTAssertEqual(notices.modalDepth, 1)
        notices.enterModal()
        XCTAssertEqual(notices.modalDepth, 2)
        notices.exitModal()
        XCTAssertEqual(notices.modalDepth, 1)
        notices.exitModal()
        XCTAssertEqual(notices.modalDepth, 0)
        notices.exitModal()
        XCTAssertEqual(notices.modalDepth, 0)
    }
}
