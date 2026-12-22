import SwiftUI

private func noticeSymbol(_ kind: Notifications.Kind) -> String {
    switch kind {
    case .success: return "checkmark.circle.fill"
    case .info: return "info.circle.fill"
    case .warning: return "exclamationmark.triangle.fill"
    case .error: return "exclamationmark.circle.fill"
    case .progress: return "clock"
    }
}

private func noticeColor(_ kind: Notifications.Kind) -> Color {
    switch kind {
    case .success: return Studio.success
    case .info: return Studio.accent
    case .warning: return Studio.warn
    case .error: return Studio.error
    case .progress: return Studio.ink
    }
}

struct NotificationOverlay: View {
    @ObservedObject var notices: Notifications
    var body: some View {
        VStack(spacing: 8) {
            ForEach(notices.active) { notice in
                HStack(alignment: .top, spacing: 10) {
                    if notice.kind == .progress { ProgressView().tint(Studio.ink).padding(.top, 3) }
                    else { Image(systemName: noticeSymbol(notice.kind)).foregroundStyle(noticeColor(notice.kind)) }
                    VStack(alignment: .leading, spacing: 5) {
                        Text(notice.title).font(.subheadline.weight(.semibold))
                        if !notice.description.isEmpty { Text(notice.description).font(.caption).foregroundStyle(Studio.secondary) }
                    }.frame(maxWidth: .infinity, alignment: .leading)
                    Button { notices.dismiss(notice.id) } label: { Image(systemName: "xmark").foregroundStyle(Studio.secondary).frame(width: 44, height: 44) }.buttonStyle(.plain).accessibilityLabel("关闭通知")
                }.padding(14).background(Studio.floating, in: RoundedRectangle(cornerRadius: 16)).foregroundStyle(Studio.ink).overlay(RoundedRectangle(cornerRadius: 16).stroke(Studio.line)).shadow(color: Color.black.opacity(0.08), radius: 10, y: 4).gesture(DragGesture(minimumDistance: 12).onEnded { value in
                    if value.translation.height < -12 { notices.dismiss(notice.id) }
                }).accessibilityElement(children: .contain)
            }
        }.padding(.horizontal).padding(.top, 4)
    }
}

struct SheetNotificationHost: ViewModifier {
    @ObservedObject var notices: Notifications
    let showOverlay: Bool
    @State private var hasEnteredModal = false

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .top) {
                if showOverlay {
                    NotificationOverlay(notices: notices)
                }
            }
            .onAppear {
                guard !hasEnteredModal else { return }
                hasEnteredModal = true
                notices.enterModal()
            }
            .onDisappear {
                guard hasEnteredModal else { return }
                hasEnteredModal = false
                notices.exitModal()
            }
    }
}

extension View {
    func sheetNotificationHost(_ notices: Notifications, showOverlay: Bool = true) -> some View {
        modifier(SheetNotificationHost(notices: notices, showOverlay: showOverlay))
    }
}

struct NotificationHistorySheet: View {
    @ObservedObject var notices: Notifications
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            Group {
                if notices.history.isEmpty {
                    ContentUnavailableView("暂无通知记录", systemImage: "bell")
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    List(notices.history) { notice in
                        HStack(alignment: .top, spacing: 12) {
                            if notice.kind == .progress {
                                ProgressView().tint(Studio.ink).padding(.top, 2)
                            } else {
                                Image(systemName: noticeSymbol(notice.kind))
                                    .foregroundStyle(noticeColor(notice.kind))
                                    .padding(.top, 2)
                            }
                            VStack(alignment: .leading, spacing: 4) {
                                Text(notice.title).font(.subheadline.weight(.semibold)).foregroundStyle(Studio.ink)
                                if !notice.description.isEmpty {
                                    Text(notice.description).font(.caption).foregroundStyle(Studio.secondary)
                                }
                                Text(notice.timestamp, style: .time).font(.caption2).foregroundStyle(Studio.faint)
                            }
                        }
                        .listRowBackground(Studio.surface)
                    }
                    .scrollContentBackground(.hidden)
                }
            }
            .background(Studio.background)
            .navigationTitle("最近通知")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if !notices.history.isEmpty {
                        Button("清除") { notices.clearHistory() }
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                }
            }
        }
        .sheetNotificationHost(notices, showOverlay: false)
    }
}
