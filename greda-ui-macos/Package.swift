// swift-tools-version:5.9
import PackageDescription

// greda-ui-macos — the first-class native app (ADR-0007). SwiftUI, NavigationSplitView
// + MenuBarExtra, talks to greda-engine over the loopback admin API (the
// svod-ui-macos shape). It RENDERS layout computed by greda-core::layout; it never
// computes layout itself. Swift lives ONLY in this target.
let package = Package(
    name: "greda-ui-macos",
    platforms: [.macOS(.v14)],
    dependencies: [
        .package(url: "https://github.com/sparkle-project/Sparkle", from: "2.6.0"),
    ],
    targets: [
        .executableTarget(
            name: "greda-ui-macos",
            dependencies: [.product(name: "Sparkle", package: "Sparkle")],
            path: "Sources/greda-ui-macos"
        )
    ]
)
