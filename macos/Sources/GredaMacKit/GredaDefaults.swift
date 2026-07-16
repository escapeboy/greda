import Foundation

/// Small on-disk defaults the App Intents / Services read when invoked outside a
/// shell — `shortcuts run` executes inside ShortcutsAgent, which inherits neither
/// the caller's `cwd`, `PATH`, nor environment. These files let a non-interactive
/// `shortcuts run "Blast radius"` still target the right repo with the right
/// engine binary, exactly as the app would after you index/open a project.
public enum GredaDefaults {

    /// `~/Library/Application Support/Greda`
    public static func supportDir() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support")
        let dir = base.appendingPathComponent("Greda", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private static func read(_ name: String) -> String? {
        let url = supportDir().appendingPathComponent(name)
        guard let s = try? String(contentsOf: url, encoding: .utf8) else { return nil }
        let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
        return t.isEmpty ? nil : t
    }

    private static func write(_ name: String, _ value: String) {
        let url = supportDir().appendingPathComponent(name)
        try? value.write(to: url, atomically: true, encoding: .utf8)
    }

    /// Repo the "working diff" intents default to when no explicit path is given.
    /// Written whenever the app/CLI indexes or opens a project.
    public static var currentRepo: String? {
        get { read("current-repo") }
        set { if let v = newValue { write("current-repo", v) } }
    }

    /// Explicit path to the `greda` engine binary — set because ShortcutsAgent has
    /// no `PATH`. Falls back to `$GREDA_BIN` / PATH search in GredaCLI.
    public static var gredaBin: String? {
        get { read("greda-bin") }
        set { if let v = newValue { write("greda-bin", v) } }
    }
}
