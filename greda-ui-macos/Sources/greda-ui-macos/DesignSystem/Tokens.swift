import SwiftUI
import AppKit

// MARK: - Greda design tokens
//
// Greda shares the fleet visual language with svod-ui-macos (see
// /Users/katsarov/htdocs/svod-ui-macos): calm, archival-yet-modern, content-first,
// dark-first, one accent, an 8pt spatial grid, SF Pro for UI and SF Mono for code.
// The shared surface/text/accent tokens are byte-for-byte the fleet values so the
// two apps read as one family; Greda adds its own domain semantics — edge
// PROVENANCE (lsp / syntactic / heuristic) and test COVERAGE.

public enum ThemeColor {

    // MARK: surfaces (deepest → raised) — shared fleet values
    public static let background      = dyn(dark: 0x111317, light: 0xF7F6F3)
    public static let surface         = dyn(dark: 0x171A1F, light: 0xFFFFFF)
    public static let surfaceRaised   = dyn(dark: 0x1E222A, light: 0xFFFFFF)
    public static let surfaceHover    = dyn(dark: 0x232831, light: 0xEEEDE8)
    public static let surfaceSelected = dyn(dark: 0x243042, light: 0xE5ECF6)
    /// Canvas / code plane — paper-like, distinct from chrome.
    public static let canvasSurface   = dyn(dark: 0x14161B, light: 0xFCFBF8)

    // MARK: lines
    public static let separator       = dyn(dark: 0x262B33, light: 0xE3E1DB)
    public static let borderSubtle    = dyn(dark: 0x2E343E, light: 0xD8D5CD)
    public static let borderStrong    = dyn(dark: 0x3A424E, light: 0xC2BEB3)

    // MARK: text (all ≥ 4.5:1 on their surfaces, both appearances)
    public static let textPrimary     = dyn(dark: 0xECEDEF, light: 0x1B1D21)
    public static let textSecondary   = dyn(dark: 0xA8AEB8, light: 0x55585F)
    public static let textTertiary    = dyn(dark: 0x8A909A, light: 0x65686F)
    public static let textDisabled    = dyn(dark: 0x4E545E, light: 0xAEB0B5)
    public static let textOnAccent    = dyn(dark: 0x10141B, light: 0xFFFFFF)

    // MARK: accent (one, calm desaturated indigo-blue) — shared fleet accent
    public static let accent          = dyn(dark: 0x6FA0E6, light: 0x3D6FC4)
    public static let accentMuted     = dyn(dark: 0x4E6CA0, light: 0x6E92CF)
    public static let accentSubtle    = dyn(dark: 0x1F2A3D, light: 0xDDE7F7)

    // MARK: status — shared fleet semantics
    public static let success         = dyn(dark: 0x6FBF73, light: 0x2E8B40)
    public static let warning         = dyn(dark: 0xE0A35B, light: 0xB5701A)
    public static let danger          = dyn(dark: 0xE0736B, light: 0xC0392B)
    public static let offline         = dyn(dark: 0x767C87, light: 0x9A9C9F)
    public static let successSubtle   = dyn(dark: 0x142A28, light: 0xD5EFE9)
    public static let warningSubtle   = dyn(dark: 0x2E2415, light: 0xF6E7CF)
    public static let dangerSubtle    = dyn(dark: 0x2A1816, light: 0xFBE6E3)

    // MARK: Greda domain — edge PROVENANCE (the honesty signal upstream lacks).
    // Colour is never the only channel: paired with line style in the renderer
    // (solid = lsp, dashed = syntactic, dotted = heuristic).
    public static let provLsp         = dyn(dark: 0x6FA0E6, light: 0x3D6FC4) // = accent
    public static let provFacade      = dyn(dark: 0x5BB8A0, light: 0x2E8B73) // teal — framework-resolved (Laravel facade/Eloquent), below lsp
    public static let provSyntactic   = dyn(dark: 0x9B86E0, light: 0x6A52C0) // violet
    public static let provHeuristic   = dyn(dark: 0xE0A35B, light: 0xB5701A) // amber

    // MARK: Greda domain — test COVERAGE rings (blast radius)
    public static let covered         = success
    public static let uncovered       = danger

    // MARK: graph nodes
    public static let node            = dyn(dark: 0xC3CAD4, light: 0x3A4351)

    // MARK: Overview module-group chips (adaptive, like the status colours). The
    // app/tests/database/external groups reuse accent/warning/success/tertiary;
    // resources (violet) and other (teal) need their own adaptive pair.
    public static let groupResources  = dyn(dark: 0x9E70E6, light: 0x7A52C0)
    public static let groupOther      = dyn(dark: 0x4DAEC7, light: 0x2C8BA8)

    // MARK: - appearance-adaptive provider (dark-first)
    static func dyn(dark: UInt32, light: UInt32) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            return NSColor(rgb: isDark ? dark : light)
        })
    }
}

extension NSColor {
    convenience init(rgb: UInt32) {
        self.init(
            srgbRed: Double((rgb >> 16) & 0xFF) / 255.0,
            green:   Double((rgb >> 8) & 0xFF) / 255.0,
            blue:    Double(rgb & 0xFF) / 255.0,
            alpha:   1.0
        )
    }
}

// MARK: - Spacing (8pt grid with a 4pt half-step) — shared fleet grid
public enum Spacing {
    public static let xxs: CGFloat = 2
    public static let xs:  CGFloat = 4
    public static let sm:  CGFloat = 8
    public static let md:  CGFloat = 12
    public static let lg:  CGFloat = 16
    public static let xl:  CGFloat = 24
    public static let xxl: CGFloat = 32

    public static let pane: CGFloat = 16
    public static let sidebarWidth: CGFloat = 260
    public static let sidebarMinWidth: CGFloat = 180
    public static let inspectorWidth: CGFloat = 300
    public static let inspectorMinWidth: CGFloat = 220
    public static let rowHeight: CGFloat = 28
}

// MARK: - Corner radii — shared fleet radii
public enum Radii {
    public static let xs: CGFloat = 4
    public static let sm: CGFloat = 6
    public static let md: CGFloat = 9
    public static let control: CGFloat = 6
    public static let card: CGFloat = 10
    public static let lg: CGFloat = 12
}

// MARK: - Typography (SF Pro UI, SF Mono code) — shared fleet scale
public enum Typography {
    public static var title:      Font { .system(.title2, design: .default).weight(.semibold) }
    public static var title3:     Font { .system(.title3, design: .default).weight(.semibold) }
    public static var headline:   Font { .system(.headline, design: .default) }
    public static var body:       Font { .system(.body, design: .default) }
    public static var callout:    Font { .system(.callout, design: .default) }
    public static var caption:    Font { .system(.caption, design: .default) }
    public static var caption2:   Font { .system(.caption2, design: .default) }
    public static var code:       Font { .system(.callout, design: .monospaced) }
    public static var codeSmall:  Font { .system(.caption, design: .monospaced) }
}

// MARK: - Motion (short, slightly damped springs) — shared fleet motion
public enum Motion {
    public static let standard = Animation.spring(response: 0.32, dampingFraction: 0.86)
    public static let quick    = Animation.spring(response: 0.22, dampingFraction: 0.9)
    public static let pane     = Animation.spring(response: 0.36, dampingFraction: 0.88)
}
