// swift-tools-version:5.9
//
// GredaMacOS — the macOS system-integration layer (Greda S8).
//
// Independently-testable units, per the S8 lane split:
//
//   • GredaSpotlightCore  — reads a `.greda/<project>.db` and indexes every
//                           symbol into Core Spotlight (CSSearchableItem), plus a
//                           CSSearchQuery wrapper. Foundation + CoreSpotlight only,
//                           so it is exercisable from a plain CLI.
//   • greda-spotlight     — headless CLI over GredaSpotlightCore: `index` / `query`
//                           / `purge`. This is what proves "⌘Space finds a symbol
//                           from a repo that is NOT open" without the full app.
//   • GredaMacKit         — the app-bundle-only pieces: App Intents (Index / Trace /
//                           Blast radius) + AppShortcutsProvider, the Connect-an-agent
//                           SwiftUI pane (ADR-0006), a Services provider. Compiled
//                           here for type-checking; hosted by GredaMacApp / Lane H's app.
//
// Build & self-test:
//   swift build
//   swift run greda-spotlight index <repo> --project <name>
//   swift run greda-spotlight query "<text>"
//
// The Quick Look extension (macos/QuickLook) and the app host (macos/GredaMacApp)
// are bundle targets built with xcodebuild — see macos/README.md — because Core
// Spotlight registration, App Shortcuts, Quick Look and Services all require a
// LaunchServices-registered .app, which SwiftPM does not produce.

import PackageDescription

let package = Package(
    name: "GredaMacOS",
    platforms: [.macOS(.v14)],
    products: [
        .library(name: "GredaSpotlightCore", targets: ["GredaSpotlightCore"]),
        .library(name: "GredaMacKit", targets: ["GredaMacKit"]),
        .executable(name: "greda-spotlight", targets: ["greda-spotlight"]),
        .executable(name: "greda-intent-run", targets: ["greda-intent-run"]),
    ],
    targets: [
        .target(
            name: "GredaSpotlightCore",
            linkerSettings: [.linkedLibrary("sqlite3")]
        ),
        .target(
            name: "GredaMacKit",
            dependencies: ["GredaSpotlightCore"]
        ),
        .executableTarget(
            name: "greda-spotlight",
            dependencies: ["GredaSpotlightCore"]
        ),
        .executableTarget(
            name: "greda-intent-run",
            dependencies: ["GredaMacKit"]
        ),
        .testTarget(
            name: "GredaMacOSTests",
            dependencies: ["GredaSpotlightCore", "GredaMacKit"]
        ),
    ]
)
