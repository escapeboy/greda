import SwiftUI
import AppKit

/// A bordered, scrollable, monospaced code container with lightweight JSON syntax
/// colouring and a copy button. Used by the Connect pane to show the EXACT JSON
/// that would be written — never a bare `Text` blob bleeding into the layout.
struct CodeBlock: View {
    let code: String
    /// Highlight as JSON (keys/strings/literals). Off → plain monospaced (e.g. TOML).
    var json: Bool = true
    var maxHeight: CGFloat = 200

    @State private var copied = false

    var body: some View {
        SnapshotAwareScroll([.vertical, .horizontal]) {
            Text(json ? JSONHighlighter.attributed(code) : plain(code))
                .font(Typography.codeSmall)
                .textSelection(.enabled)
                .padding(Spacing.md)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxHeight: maxHeight)
        .background(ThemeColor.canvasSurface, in: RoundedRectangle(cornerRadius: Radii.control, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: Radii.control, style: .continuous)
                .strokeBorder(ThemeColor.borderSubtle, lineWidth: 1)
        )
        .overlay(alignment: .topTrailing) {
            Button {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(code, forType: .string)
                copied = true
                DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { copied = false }
            } label: {
                Label(copied ? "Copied" : "Copy",
                      systemImage: copied ? "checkmark" : "doc.on.doc")
                    .labelStyle(.titleAndIcon)
                    .font(Typography.caption)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .tint(ThemeColor.accent)
            .padding(Spacing.sm)
            .help(copied ? "Copied to clipboard" : "Copy to clipboard")
            .accessibilityLabel(copied ? "Copied" : "Copy code")
        }
    }

    private func plain(_ s: String) -> AttributedString {
        var a = AttributedString(s)
        a.foregroundColor = ThemeColor.textSecondary
        return a
    }
}

/// Minimal JSON colouriser → `AttributedString`. Keys are the accent, string
/// values green, literals amber, structure tertiary. Robust to escapes; falls back
/// to plain text it can't classify (never throws, never drops characters).
enum JSONHighlighter {
    static func attributed(_ json: String) -> AttributedString {
        var out = AttributedString("")
        let chars = Array(json)
        var i = 0
        func append(_ s: String, _ color: Color) {
            var piece = AttributedString(s)
            piece.foregroundColor = color
            out.append(piece)
        }
        while i < chars.count {
            let c = chars[i]
            switch c {
            case "\"":
                // Read a full quoted string (with escapes).
                var j = i + 1
                var str = "\""
                while j < chars.count {
                    str.append(chars[j])
                    if chars[j] == "\\", j + 1 < chars.count {
                        str.append(chars[j + 1]); j += 2; continue
                    }
                    if chars[j] == "\"" { j += 1; break }
                    j += 1
                }
                // Key if the next non-space char is ':'.
                var k = j
                while k < chars.count, chars[k] == " " || chars[k] == "\n" || chars[k] == "\t" { k += 1 }
                let isKey = k < chars.count && chars[k] == ":"
                append(str, isKey ? ThemeColor.accent : ThemeColor.success)
                i = j
            case "{", "}", "[", "]", ",", ":":
                append(String(c), ThemeColor.textTertiary)
                i += 1
            case "t", "f", "n":
                // true / false / null
                let rest = String(chars[i...])
                if let lit = ["true", "false", "null"].first(where: { rest.hasPrefix($0) }) {
                    append(lit, ThemeColor.warning); i += lit.count
                } else { append(String(c), ThemeColor.textSecondary); i += 1 }
            case "-", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9":
                var j = i
                while j < chars.count, "0123456789.eE+-".contains(chars[j]) { j += 1 }
                append(String(chars[i..<j]), ThemeColor.warning); i = j
            default:
                append(String(c), ThemeColor.textSecondary); i += 1
            }
        }
        return out
    }
}
