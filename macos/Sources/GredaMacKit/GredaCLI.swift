import Foundation

/// Thin wrapper that shells out to the `greda` engine binary. The macOS layer
/// never re-implements engine logic — App Intents, the Connect pane and Services
/// all drive the same CLI a terminal user drives, so behaviour cannot diverge.
public enum GredaCLI {

    public struct Result: Sendable {
        public let stdout: String
        public let stderr: String
        public let status: Int32
        public var ok: Bool { status == 0 }
    }

    /// Locate the `greda` binary: `$GREDA_BIN`, then PATH, then common install
    /// locations. The App Intents extension has no inherited shell PATH, so an
    /// explicit search is required.
    public static func binaryPath() -> String {
        if let env = ProcessInfo.processInfo.environment["GREDA_BIN"], !env.isEmpty {
            return env
        }
        // ShortcutsAgent has no PATH; an explicit override file is the reliable path.
        if let pinned = GredaDefaults.gredaBin, FileManager.default.isExecutableFile(atPath: pinned) {
            return pinned
        }
        let candidates = [
            "/opt/homebrew/bin/greda",
            "/usr/local/bin/greda",
            "\(NSHomeDirectory())/.cargo/bin/greda",
        ]
        for c in candidates where FileManager.default.isExecutableFile(atPath: c) {
            return c
        }
        return "greda" // rely on PATH as a last resort
    }

    public static func run(_ args: [String], cwd: String? = nil) throws -> Result {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: binaryPath())
        proc.arguments = args
        if let cwd { proc.currentDirectoryURL = URL(fileURLWithPath: cwd) }
        let out = Pipe(), err = Pipe()
        proc.standardOutput = out
        proc.standardError = err
        try proc.run()
        let outData = out.fileHandleForReading.readDataToEndOfFile()
        let errData = err.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        return Result(
            stdout: String(decoding: outData, as: UTF8.self),
            stderr: String(decoding: errData, as: UTF8.self),
            status: proc.terminationStatus
        )
    }
}
