import Foundation
import GredaSpotlightCore

// greda-spotlight — headless Core Spotlight indexer/query for Greda symbols.
//
//   greda-spotlight index <repo> [--project <name>] [--db <path>]
//   greda-spotlight query <text> [--json] [--limit N]
//   greda-spotlight purge [--project <name> | --all]
//
// The `query` path is what proves the S8 gate: a symbol from a repo that is NOT
// open is returned from the persistent Core Spotlight index.

func fail(_ msg: String) -> Never {
    FileHandle.standardError.write(Data("greda-spotlight: \(msg)\n".utf8))
    exit(2)
}

func optValue(_ args: [String], _ name: String) -> String? {
    guard let i = args.firstIndex(of: name), i + 1 < args.count else { return nil }
    return args[i + 1]
}

let argv = Array(CommandLine.arguments.dropFirst())
guard let cmd = argv.first else {
    fail("usage: greda-spotlight <index|query|purge> ...")
}
let rest = Array(argv.dropFirst())

func resolveDB(repo: String, project: String?) -> (db: String, project: String) {
    let repoURL = URL(fileURLWithPath: repo).standardizedFileURL
    let name = project ?? repoURL.lastPathComponent
    let db = repoURL.appendingPathComponent(".greda/\(name).db").path
    return (db, name)
}

switch cmd {
case "index":
    guard let repo = rest.first, !repo.hasPrefix("--") else { fail("index needs a <repo> path") }
    let explicitDB = optValue(rest, "--db")
    let (db, project) = resolveDB(repo: repo, project: optValue(rest, "--project"))
    let dbPath = explicitDB ?? db
    guard FileManager.default.fileExists(atPath: dbPath) else {
        fail("no project db at \(dbPath) — run `greda index \(repo)` first")
    }
    do {
        let store = try SymbolStore(path: dbPath)
        let symbols = try store.symbols()
        let indexer = SpotlightIndexer()
        try indexer.purge(project: project)          // idempotent re-index
        try indexer.index(project: project, symbols: symbols)
        print("indexed \(symbols.count) symbols from \(project) into Core Spotlight (\(SpotlightIndexer.indexName))")
    } catch {
        fail("index failed: \(error)")
    }

case "query":
    guard let text = rest.first, !text.hasPrefix("--") else { fail("query needs a <text> argument") }
    let limit = optValue(rest, "--limit").flatMap { Int($0) } ?? 20
    let asJSON = rest.contains("--json")
    do {
        let hits = try SpotlightIndexer().query(text, limit: limit)
        if asJSON {
            let arr = hits.map { ["uid": $0.uid, "title": $0.title, "domain": $0.domain, "description": $0.description] }
            let data = try JSONSerialization.data(withJSONObject: arr, options: [.prettyPrinted, .sortedKeys])
            print(String(decoding: data, as: UTF8.self))
        } else {
            if hits.isEmpty { print("no matches for \"\(text)\"") }
            for h in hits { print("\(h.domain)\t\(h.title)\t\(h.description)") }
        }
        exit(hits.isEmpty ? 1 : 0)
    } catch {
        fail("query failed: \(error)")
    }

case "purge":
    do {
        let indexer = SpotlightIndexer()
        if rest.contains("--all") {
            try indexer.purgeAll()
            print("purged all greda Spotlight items")
        } else if let project = optValue(rest, "--project") {
            try indexer.purge(project: project)
            print("purged Spotlight items for \(project)")
        } else {
            fail("purge needs --project <name> or --all")
        }
    } catch {
        fail("purge failed: \(error)")
    }

case "preview":
    // Headless render of the Quick Look card for a `.greda/*.zst` artefact —
    // exercises the exact GredaArtefactPreview the appex uses, without a GUI host.
    guard let path = rest.first, !path.hasPrefix("--") else { fail("preview needs a <artefact.zst> path") }
    guard let handle = FileHandle(forReadingAtPath: path) else { fail("cannot open \(path)") }
    let head = (try? handle.read(upToCount: 18)) ?? Data()
    try? handle.close()
    let size = ((try? FileManager.default.attributesOfItem(atPath: path)[.size]) as? Int) ?? 0
    let frame = ZstdFrame.parse(head)
    let name = URL(fileURLWithPath: path).lastPathComponent
    print(GredaArtefactPreview.html(name: name, fileSize: size, frame: frame))
    exit(frame.validMagic ? 0 : 1)

default:
    fail("unknown command \"\(cmd)\" (index|query|purge|preview)")
}
