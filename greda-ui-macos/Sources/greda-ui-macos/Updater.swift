import Combine
import Foundation
import Sparkle
import SwiftUI

/// Sparkle (ADR-0006). The feed, the key and the schedule come from the Info.plist that
/// build-app.sh writes. A build without the key (a local one, or the bare SwiftPM binary) does
/// not start the updater: Sparkle would refuse to run and show an error at launch.
@MainActor
final class Updater: ObservableObject {
    static let shared = Updater()

    private let controller: SPUStandardUpdaterController
    let isConfigured: Bool
    @Published private(set) var canCheckForUpdates = false

    private init() {
        let key = Bundle.main.object(forInfoDictionaryKey: "SUPublicEDKey") as? String ?? ""
        isConfigured = !key.isEmpty
        controller = SPUStandardUpdaterController(
            startingUpdater: isConfigured, updaterDelegate: nil, userDriverDelegate: nil)
        if isConfigured {
            controller.updater.publisher(for: \.canCheckForUpdates).assign(to: &$canCheckForUpdates)
        }
    }

    func checkForUpdates() { controller.updater.checkForUpdates() }

    var automaticallyUpdates: Bool {
        get { isConfigured && controller.updater.automaticallyDownloadsUpdates }
        set {
            guard isConfigured else { return }
            objectWillChange.send()
            if newValue { controller.updater.automaticallyChecksForUpdates = true }
            controller.updater.automaticallyDownloadsUpdates = newValue
        }
    }
}

/// The app menu's update items.
struct UpdateCommands: Commands {
    @ObservedObject private var updater = Updater.shared

    var body: some Commands {
        CommandGroup(after: .appInfo) {
            Button("Check for Updates…") { updater.checkForUpdates() }
                .disabled(!updater.canCheckForUpdates)
            Toggle("Update Automatically", isOn: Binding(
                get: { updater.automaticallyUpdates }, set: { updater.automaticallyUpdates = $0 }))
                .disabled(!updater.isConfigured)
        }
    }
}
