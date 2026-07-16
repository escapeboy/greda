import SwiftUI
import AppKit

// Minimal macOS app host for Greda's S8 system integration (a full, signed app is
// Lane H's S7 shell — this host exists so App Intents / App Shortcuts, Services,
// and the greda:// deep links are registered with LaunchServices and exercisable.)
//
// It hosts:
//   • The App Shortcuts (BlastRadius / Index / Trace) — see GredaMacKit/AppIntents.swift.
//   • The Connect-an-agent pane (ADR-0006).
//   • The Services provider and the greda:// URL handler (Spotlight deep links).

final class AppDelegate: NSObject, NSApplicationDelegate {
    let services = GredaServicesProvider()

    func applicationDidFinishLaunching(_ notification: Notification) {
        // Register the Services provider so the Info.plist NSServices entries work.
        NSApp.servicesProvider = services
        NSUpdateDynamicServices()
    }

    // greda://open?project=…&file=…&line=… deep links from Spotlight results.
    func application(_ application: NSApplication, open urls: [URL]) {
        for url in urls where url.scheme == "greda" {
            handleDeepLink(url)
        }
    }

    private func handleDeepLink(_ url: URL) {
        guard let comps = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return }
        let q = Dictionary(uniqueKeysWithValues: (comps.queryItems ?? []).map { ($0.name, $0.value ?? "") })
        // A full editor jump is Lane H's job; here we surface what we resolved.
        NSLog("greda deep link: project=\(q["project"] ?? "") file=\(q["file"] ?? "") line=\(q["line"] ?? "")")
    }
}

@main
struct GredaApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var delegate

    var body: some Scene {
        WindowGroup("Greda") {
            // Minimal host content. The rich UI (including the Connect-an-agent
            // pane) is Lane H's S7 app shell; this host exists only so App
            // Shortcuts, Services and greda:// deep links register with the system.
            VStack(spacing: 8) {
                Text("Greda").font(.largeTitle).bold()
                Text("System-integration host: App Shortcuts, Services, Spotlight deep links.")
                    .font(.callout).foregroundStyle(.secondary)
            }
            .frame(minWidth: 420, minHeight: 200)
            .padding()
        }
    }
}
