import Foundation
import GredaMacKit

// greda-intent-run — non-interactive harness that executes the REAL App Intent
// code path (BlastRadiusIntent) from a terminal, without the Shortcuts app.
//
// This proves the App Intent "returns a correct result from a terminal": it runs
// the exact `runEngine()` that `perform()` runs. The `shortcuts run "Blast radius"`
// CLI path additionally requires the user's one-time "Allow Running Scripts"
// security toggle (see docs/blockers/s8.md) — this harness has no such dependency.
//
//   greda-intent-run blast-radius [--repo <path>] [--project <name>]

func optValue(_ args: [String], _ name: String) -> String? {
    guard let i = args.firstIndex(of: name), i + 1 < args.count else { return nil }
    return args[i + 1]
}

let argv = Array(CommandLine.arguments.dropFirst())
guard argv.first == "blast-radius" else {
    FileHandle.standardError.write(Data("usage: greda-intent-run blast-radius [--repo <path>] [--project <name>]\n".utf8))
    exit(2)
}

if #available(macOS 13.0, *) {
    let intent = BlastRadiusIntent()
    intent.repo = optValue(argv, "--repo")
    intent.project = optValue(argv, "--project")
    do {
        let out = try intent.runEngine()
        // stderr: the human sentence; stdout: the machine JSON — same split the
        // App Intent returns as (dialog, value).
        FileHandle.standardError.write(Data("[App Intent BlastRadiusIntent] \(out.sentence)\n".utf8))
        print(out.json)
    } catch {
        FileHandle.standardError.write(Data("intent failed: \(error)\n".utf8))
        exit(1)
    }
} else {
    FileHandle.standardError.write(Data("requires macOS 13+\n".utf8))
    exit(3)
}
