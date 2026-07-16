#if canImport(AppIntents)
import AppIntents
import Foundation

// App Intents / Shortcuts surface (Greda S8).
//
// Gate: `shortcuts run "Blast radius"` works from a terminal. The
// `GredaShortcuts` provider below exposes the intents as App Shortcuts, so once
// the host .app is registered with LaunchServices the phrases are runnable
// non-interactively via the `shortcuts` CLI.
//
// Every intent drives the same `greda` binary a terminal user drives (GredaCLI),
// so the Shortcut result is identical to the CLI result.

/// Blast-radius of the working diff — the gate-named intent.
@available(macOS 13.0, *)
public struct BlastRadiusIntent: AppIntent {
    public static var title: LocalizedStringResource = "Blast radius"
    public static var description = IntentDescription(
        "Report the blast radius of the current working diff: changed symbols, their inbound callers, and the tests that cover them."
    )
    /// Non-interactive: never needs the app in the foreground.
    public static var openAppWhenRun: Bool = false

    @Parameter(title: "Repository", description: "Path to the git repository (defaults to the current directory).")
    public var repo: String?

    @Parameter(title: "Project", description: "Greda project name (defaults to the repo directory name).")
    public var project: String?

    public init() {}

    public struct Outcome: Sendable {
        public let json: String       // full blast-radius JSON (stdout)
        public let sentence: String   // one-line human summary (stderr)
    }

    /// The engine call, shared by `perform()` and the `greda-intent-run` terminal
    /// harness so the exact intent code path is exercisable non-interactively.
    /// `shortcuts run` gives us no cwd, so fall back to the app's recorded repo.
    public func runEngine() throws -> Outcome {
        let repoPath = repo ?? GredaDefaults.currentRepo ?? FileManager.default.currentDirectoryPath
        var args = ["blast-radius", repoPath]
        if let project { args += ["--project", project] }
        let r = try GredaCLI.run(args)
        guard r.ok else {
            throw GredaIntentError.engine(r.stderr.isEmpty ? r.stdout : r.stderr)
        }
        return Outcome(json: r.stdout, sentence: r.stderr.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    @MainActor
    public func perform() async throws -> some IntentResult & ReturnsValue<String> & ProvidesDialog {
        let out = try runEngine()
        return .result(
            value: out.json,
            dialog: IntentDialog(stringLiteral: out.sentence.isEmpty ? "Blast radius computed." : out.sentence)
        )
    }
}

/// Index a repository into the graph.
@available(macOS 13.0, *)
public struct IndexIntent: AppIntent {
    public static var title: LocalizedStringResource = "Index repository"
    public static var description = IntentDescription("Index a repository into the Greda graph.")
    public static var openAppWhenRun: Bool = false

    @Parameter(title: "Repository")
    public var repo: String

    @Parameter(title: "Project")
    public var project: String?

    public init() {}

    @MainActor
    public func perform() async throws -> some IntentResult & ReturnsValue<String> {
        var args = ["index", repo]
        if let project { args += ["--project", project] }
        let r = try GredaCLI.run(args)
        guard r.ok else { throw GredaIntentError.engine(r.stderr) }
        return .result(value: r.stdout)
    }
}

/// Trace call chains for a symbol.
@available(macOS 13.0, *)
public struct TraceIntent: AppIntent {
    public static var title: LocalizedStringResource = "Trace symbol"
    public static var description = IntentDescription("Trace call chains for a fully-qualified symbol.")
    public static var openAppWhenRun: Bool = false

    @Parameter(title: "Symbol")
    public var symbol: String

    @Parameter(title: "Project")
    public var project: String?

    public init() {}

    @MainActor
    public func perform() async throws -> some IntentResult & ReturnsValue<String> {
        var args = ["trace", symbol]
        if let project { args += ["--project", project] }
        let r = try GredaCLI.run(args)
        guard r.ok else { throw GredaIntentError.engine(r.stderr) }
        return .result(value: r.stdout)
    }
}

public enum GredaIntentError: Error, CustomLocalizedStringResourceConvertible {
    case engine(String)
    public var localizedStringResource: LocalizedStringResource {
        switch self {
        case .engine(let m): return "greda: \(m)"
        }
    }
}

/// App Shortcuts — the phrases `shortcuts run "<name>"` resolves. "Blast radius"
/// is the gate phrase; Index and Trace round out the surface required by S8.
@available(macOS 13.0, *)
public struct GredaShortcuts: AppShortcutsProvider {
    public static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: BlastRadiusIntent(),
            phrases: [
                "Blast radius in \(.applicationName)",
                "\(.applicationName) blast radius",
            ],
            shortTitle: "Blast radius",
            systemImageName: "burst"
        )
        AppShortcut(
            intent: IndexIntent(),
            phrases: ["Index with \(.applicationName)", "\(.applicationName) index"],
            shortTitle: "Index repository",
            systemImageName: "square.stack.3d.up"
        )
        AppShortcut(
            intent: TraceIntent(),
            phrases: ["Trace with \(.applicationName)", "\(.applicationName) trace"],
            shortTitle: "Trace symbol",
            systemImageName: "point.topleft.down.to.point.bottomright.curvepath"
        )
    }
}
#endif
