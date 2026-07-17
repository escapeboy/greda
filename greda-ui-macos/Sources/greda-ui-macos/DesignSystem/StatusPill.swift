import SwiftUI

// A small rounded status indicator with an optional leading dot — the fleet
// StatusPill (mirrors svod-ui-macos). Used for engine connection state, index
// freshness, provenance and coverage badges.
public struct StatusPill: View {
    public enum Tone {
        case neutral, accent, success, warning, danger, offline

        var fg: Color {
            switch self {
            case .neutral: return ThemeColor.textSecondary
            case .accent:  return ThemeColor.accent
            case .success: return ThemeColor.success
            case .warning: return ThemeColor.warning
            case .danger:  return ThemeColor.danger
            case .offline: return ThemeColor.offline
            }
        }
        var bg: Color {
            switch self {
            case .neutral: return ThemeColor.surfaceHover
            case .accent:  return ThemeColor.accentSubtle
            case .success: return ThemeColor.successSubtle
            case .warning: return ThemeColor.warningSubtle
            case .danger:  return ThemeColor.dangerSubtle
            case .offline: return ThemeColor.surfaceHover
            }
        }
    }

    private let text: String
    private let tone: Tone
    private let showsDot: Bool

    public init(_ text: String, tone: Tone = .neutral, showsDot: Bool = true) {
        self.text = text
        self.tone = tone
        self.showsDot = showsDot
    }

    public var body: some View {
        HStack(spacing: Spacing.xs) {
            if showsDot {
                Circle().fill(tone.fg).frame(width: 6, height: 6)
            }
            Text(text)
                .font(Typography.caption)
                .foregroundStyle(tone.fg)
        }
        .padding(.horizontal, Spacing.sm)
        .padding(.vertical, Spacing.xxs)
        .background(tone.bg, in: Capsule())
        .accessibilityElement(children: .combine)
        .accessibilityLabel(text)
    }
}
