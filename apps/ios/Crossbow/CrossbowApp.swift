import SwiftUI
import UniformTypeIdentifiers

@main
struct CrossbowApp: App {
    @StateObject private var tunnel = TunnelManager()
    @AppStorage("cb.appearance") private var appearanceRaw = AppAppearance.system.rawValue

    private var appearance: AppAppearance {
        AppAppearance(rawValue: appearanceRaw) ?? .system
    }

    var body: some Scene {
        WindowGroup {
            RootView(tunnel: tunnel)
                .tint(Studio.accent)
                .preferredColorScheme(appearance.colorScheme)
                .overlay(alignment: .top) {
                    if tunnel.notices.modalDepth == 0 {
                        NotificationOverlay(notices: tunnel.notices)
                    }
                }
        }
    }
}

struct RootView: View {
    @ObservedObject var tunnel: TunnelManager
    @Environment(\.scenePhase) private var scenePhase
    @State private var importing = false
    @State private var tab = 0

    var body: some View {
        TabView(selection: $tab) {
            NavigationStack {
                HomeView(
                    tunnel: tunnel,
                    showProxies: { tab = 1 },
                    showProfiles: { tab = 2 }
                )
            }
            .tabItem { Label("首页", systemImage: "safari") }
            .tag(0)

            NavigationStack {
                ProxiesView(
                    tunnel: tunnel,
                    showProfiles: { tab = 2 }
                )
            }
            .tabItem { Label("代理", systemImage: "globe") }
            .tag(1)

            NavigationStack {
                ProfilesView(
                    tunnel: tunnel,
                    importFile: { importing = true }
                )
            }
            .tabItem { Label("配置", systemImage: "square.stack.3d.up") }
            .tag(2)

            NavigationStack {
                SettingsView(tunnel: tunnel)
            }
            .tabItem { Label("设置", systemImage: "slider.horizontal.3") }
            .tag(3)
        }
        .toolbarBackground(Studio.chrome, for: .tabBar)
        .toolbarBackground(.visible, for: .tabBar)
        .fileImporter(
            isPresented: $importing,
            allowedContentTypes: [
                .json,
                .plainText,
                UTType(filenameExtension: "yaml"),
                UTType(filenameExtension: "yml"),
                UTType(filenameExtension: "conf")
            ].compactMap { $0 },
            allowsMultipleSelection: false
        ) { result in
            do {
                guard let url = try result.get().first else { return }
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                let data = try BoundedFileReader.read(url: url, maxBytes: 1_048_576)
                tunnel.importConfiguration(data: data, name: url.deletingPathExtension().lastPathComponent, source: .local)
            } catch {
                tunnel.reportImportError(title: "无法读取配置文件", description: "请确认选择了不超过 1 MB 的 Clash YAML、sing-box JSON、Base64 或分享链接文件。")
            }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active {
                Task { await tunnel.reload() }
            }
        }
    }
}
