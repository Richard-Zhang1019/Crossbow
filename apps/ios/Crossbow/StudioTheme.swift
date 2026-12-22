import SwiftUI
import UIKit

enum AppAppearance: String, CaseIterable, Identifiable {
    case system
    case light
    case dark

    var id: String { rawValue }

    var title: String {
        switch self {
        case .system: return "跟随系统"
        case .light: return "浅色"
        case .dark: return "深色"
        }
    }

    var colorScheme: ColorScheme? {
        switch self {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }
}

/// B / Frame Studio. Semantic roles adapt to the system appearance on iPhone and iPad.
enum Studio {
    static let chrome = color(0xEEF0F5, 0x121317)
    static let background = color(0xFFFFFF, 0x1A1C21)
    static let surface = color(0xF7F8FB, 0x23262D)
    static let raised = color(0xF0F2F7, 0x30343D)
    static let floating = color(0xFFFFFF, 0x2A2E36)
    static let ink = color(0x242B37, 0xE9EBF1)
    static let secondary = color(0x596777, 0xADB2BE)
    static let faint = color(0x626E7D, 0x989FAC)
    static let line = color(0xE4E7EE, 0x343840)
    static let lineStrong = color(0xCDD2DF, 0x4B5260)
    static let accent = color(0x455AB5, 0xB7B4ED)
    static let accentSoft = color(0xEFF2FC, 0x2D2D40)
    static let accentLine = color(0x8592C9, 0x8E88BB)
    static let success = color(0x267659, 0x8ACDAF)
    static let successSoft = color(0xE9F4EF, 0x23332D)
    static let warn = color(0x93651A, 0xDFBE83)
    static let warnSoft = color(0xF7F0E4, 0x342E22)
    static let error = color(0xA94850, 0xF4A5AD)
    static let errorSoft = color(0xF8ECEE, 0x372528)
    static let down = color(0x546ABF, 0xB7B4ED)
    static let up = color(0x8A939F, 0xADB2BE)
    static let primary = color(0x293345, 0xE7EAF2)
    static let onPrimary = color(0xFFFFFF, 0x20232B)

    private static func color(_ light: UInt, _ dark: UInt) -> Color {
        Color(uiColor: UIColor { traits in
            let rgb = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: Double((rgb >> 16) & 255) / 255, green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255, alpha: 1)
        })
    }
}

struct StudioPage<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) { content }
                .frame(maxWidth: 620, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.vertical, 14)
                .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Studio.background.ignoresSafeArea())
        .foregroundStyle(Studio.ink)
    }
}

struct StudioCard<Content: View>: View {
    var horizontalPadding: CGFloat = 16
    @ViewBuilder var content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .padding(.horizontal, horizontalPadding)
            .background(Studio.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(Studio.line, lineWidth: 1))
    }
}

struct StudioRow: View {
    let title: String
    var value: String = ""
    var valueColor: Color = Studio.secondary
    var symbol: String? = nil
    var symbolColor: Color = Studio.secondary
    var subtitle: String? = nil
    var chevron = false
    var body: some View {
        HStack(spacing: 12) {
            if let symbol {
                Image(systemName: symbol)
                    .font(.system(size: 18, weight: .regular))
                    .foregroundStyle(symbolColor)
                    .frame(width: 24)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(Studio.ink)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.caption)
                        .foregroundStyle(Studio.secondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if !value.isEmpty {
                Text(value)
                    .font(.subheadline)
                    .monospacedDigit()
                    .foregroundStyle(valueColor)
                    .multilineTextAlignment(.trailing)
            }
            if chevron {
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Studio.faint)
            }
        }
        .padding(.vertical, 14)
        .frame(minHeight: 52)
        .contentShape(Rectangle())
    }
}

struct StudioSectionTitle: View {
    let text: String
    var trailing: String? = nil
    var body: some View {
        HStack {
            Text(text).font(.caption.weight(.medium)).foregroundStyle(Studio.secondary)
            Spacer()
            if let trailing {
                Text(trailing).font(.caption2).foregroundStyle(Studio.faint)
            }
        }
        .padding(.horizontal, 2)
    }
}

struct StudioSegmentedControl<Option: Identifiable & Equatable>: View {
    let options: [Option]
    @Binding var selection: Option
    let label: (Option) -> String

    var body: some View {
        HStack(spacing: 3) {
            ForEach(options) { option in
                let active = selection == option
                Button {
                    withAnimation(.easeOut(duration: 0.14)) { selection = option }
                } label: {
                    Text(label(option))
                        .font(.subheadline.weight(.medium))
                        .frame(maxWidth: .infinity)
                        .frame(minHeight: 36)
                        .foregroundStyle(active ? Studio.onPrimary : Studio.secondary)
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(active ? Studio.primary : Color.clear)
                        )
                }
                .buttonStyle(.plain)
            }
        }
        .padding(3)
        .background(Studio.raised, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }
}
