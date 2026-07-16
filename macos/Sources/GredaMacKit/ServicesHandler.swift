#if canImport(AppKit)
import AppKit
import Foundation

/// Services-menu provider (Greda S8). Declared in Info.plist under `NSServices`
/// and registered via `NSApp.servicesProvider`. Lets a user select a symbol name
/// in any app and "Search in Greda" / "Trace in Greda" from the Services menu.
///
/// Selection → `greda` CLI → result placed on the pasteboard (and, for search, a
/// notification). No engine logic here; it drives the same binary as everything else.
public final class GredaServicesProvider: NSObject {

    /// `NSServices` selector: greda/searchSymbol — search the graph for the text.
    @objc public func searchSymbol(_ pboard: NSPasteboard, userData: String, error: AutoreleasingUnsafeMutablePointer<NSString>) {
        guard let text = pboard.string(forType: .string), !text.isEmpty else {
            error.pointee = "No text selected" as NSString
            return
        }
        var args = ["search", text]
        if let repo = GredaDefaults.currentRepo { args += ["--repo", repo] }
        respond(args, to: pboard, error: error)
    }

    /// `NSServices` selector: greda/traceSymbol — trace call chains for the text.
    @objc public func traceSymbol(_ pboard: NSPasteboard, userData: String, error: AutoreleasingUnsafeMutablePointer<NSString>) {
        guard let text = pboard.string(forType: .string), !text.isEmpty else {
            error.pointee = "No text selected" as NSString
            return
        }
        respond(["trace", text], to: pboard, error: error)
    }

    private func respond(_ args: [String], to pboard: NSPasteboard, error errorPtr: AutoreleasingUnsafeMutablePointer<NSString>) {
        do {
            let r = try GredaCLI.run(args)
            let out = r.ok ? r.stdout : r.stderr
            pboard.clearContents()
            pboard.setString(out, forType: .string)
        } catch {
            errorPtr.pointee = "greda failed: \(error)" as NSString
        }
    }
}
#endif
