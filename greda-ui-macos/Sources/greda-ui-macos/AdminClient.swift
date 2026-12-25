import Foundation
import AppKit

/// Loads the graph the engine produced. The app talks to `greda-engine` over the
/// loopback admin API — exactly the `svod-ui-macos` → `svod-engine` shape — and
/// the layout it receives is computed by `greda_core::layout`, never here.
///
/// Two sources, tried in order:
///   1. the loopback admin API (`GET /v1/ui/{subgraph,positions,coverage}`), and
///   2. a local fallback: the files `greda ui-export` wrote.
/// Both only serve the development fixture; a user's project is read through the
/// `greda` binary (`loadProject`).
///
/// Also owns two UI affordances that need no daemon at all: adding + indexing a
/// repository from the sidebar (shelling out to the `greda` CLI, ADR-0006 bookmark),
/// and detecting whether `intelephense` is on this machine (for the "0%
/// LSP-resolved" honesty prompt).
@MainActor
final class AdminClient: ObservableObject {
    @Published var subgraph: Subgraph?
    @Published var positions: [Position] = []
    @Published var coverage: Coverage?
    /// The whole-project module graph (`ui-export --architecture`) — the data
    /// behind the Overview + Architecture views. Independent of the rooted
    /// call-chain subgraph, so re-rooting the canvas leaves it unchanged.
    @Published var moduleGraph: ModuleGraph?
    /// The modules opened in the Overview, outermost first, and the inside of the
    /// last one: nil while it loads.
    @Published private(set) var modulePath: [String] = []
    @Published private(set) var inside: ModuleGraph?
    /// The module that could not be opened by the last click.
    @Published private(set) var failedModule: String?
    @Published var status: String = ""

    /// The db + repo behind the currently-loaded graph — nil for the bundled
    /// koel-app fixture (static JSON, no live db), set once a real
    /// `IndexedProject` is loaded (`loadProject`). Navigation (`loadSymbol`,
    /// `search`) needs a live db, so those affordances are disabled without it.
    @Published private(set) var currentDbPath: String?
    private var currentRepoURL: URL?

    /// Root qnames visited before the current one, oldest first — `goBack()`
    /// pops the last entry and re-roots there. Cheap breadcrumb, no full
    /// history stack of positions/edges.
    @Published private(set) var breadcrumb: [(qname: String, id: Int)] = []

    /// Symbol search (Task #3 — `greda search`, the way to jump to ANY symbol).
    @Published var searchResults: [SearchHit] = []
    @Published var isSearching: Bool = false

    /// On-demand scoped LSP resolution (Phase 2, docs/ux-design.md). `isResolving`
    /// drives the "Resolving types…" spinner; `lastResolve` carries the outcome +
    /// the disambiguation targets for the just-resolved symbol.
    @Published var isResolving: Bool = false
    @Published var lastResolve: ScopedResolve?

    /// Auto-resolve a symbol's neighbourhood the first time it's opened, so driving
    /// the app on a real (framework) repo gets progressively precise without a
    /// manual "Resolve types" click per symbol (docs/ux-design.md — "the user
    /// watches the graph get smarter"). Toggleable; on by default.
    @Published var autoResolve: Bool = true
    /// Roots already auto-resolved this session — resolves each at most once (and
    /// breaks the resolve→re-root→resolve loop, since `resolveSymbol` re-roots).
    private var autoResolvedRoots: Set<String> = []
    /// The very first root load (the bundled fixture / initial project) must not
    /// trigger a spinner on launch — only user navigations do.
    private var didInitialRootLoad = false

    /// Whether a PHP language server was detected — auto-resolve is a no-op without it.
    var intelephensePresent: Bool {
        if case .present = intelephenseStatus { return true }
        return false
    }

    /// Git blame + co-change partners for the selected symbol's defining file
    /// (docs/ux-design.md inspector: "last touched" + `FILE_CHANGES_WITH`).
    /// nil when nothing's selected, the selection has no file, or there's no
    /// live db + repo to query.
    @Published var symbolInfo: SymbolInfo?

    /// Routes extracted from `<repo>/routes/**/*.php` for the current project
    /// (Task #5). Empty for projects with no static routes (or the koel
    /// fixture, which registers routes dynamically) — RoutesView renders the
    /// honest empty state in that case, never invented rows.
    @Published private(set) var routes: [RouteEntry] = []

    /// Blast radius of the CURRENT working diff (`git diff` vs `HEAD`) for the
    /// loaded project — the "From working diff" affordance, as opposed to the
    /// per-symbol blast rooted at whatever node is selected in the canvas.
    @Published private(set) var blastDiff: BlastDiff?
    @Published var isLoadingBlastDiff: Bool = false

    /// Projects added via the sidebar "+" affordance and indexed on-device.
    @Published var indexedProjects: [IndexedProject] = []
    @Published var intelephenseStatus: IntelephenseStatus = .unknown

    /// The project whose graph the canvas is currently showing. Drives the top
    /// sidebar card + inspector; empty until one is loaded, switches
    /// when the user clicks a project they added (`loadProject`).
    @Published var currentProjectName: String = ""
    /// True until the first `load()` has settled.
    @Published private(set) var isLoading = true

    /// The live app's single instance. `SidebarView` (Views.swift) reads this
    /// instead of taking a new init parameter, so it can stay wired to project
    /// state without a call-site change in GredaApp.swift (out of scope here).
    /// Stays nil in the offscreen `GREDA_RENDER` snapshot renderer, which never
    /// constructs an AdminClient — SidebarView falls back to an inert instance
    /// there (see Views.swift).
    static private(set) var shared: AdminClient?

    /// Fallback used by `SidebarView` when no live instance has registered
    /// itself — keeps that call site crash-free without a parameter change to
    /// RenderSnapshots.swift (out of scope here).
    static let inert = AdminClient(repoRoot: nil)

    /// Loopback admin API base (Bearer token from the OS keystore in S8; ADR-0006).
    static let adminBase = URL(string: "http://127.0.0.1:7749")!

    /// Development only (`GREDA_REPO`): show the exported fixture in a checkout's
    /// `web/` + `bench/results/` instead of the user's projects.
    let fallbackWeb: URL?
    let fallbackResults: URL?

    private static let projectsDefaultsKey = "greda.indexedProjects"

    /// Processes currently running, keyed by IndexedProject.id — held so ARC
    /// doesn't tear them down mid-run, and so a future "cancel" has something to
    /// terminate.
    private var runningProcesses: [UUID: Process] = [:]

    init(repoRoot: URL?) {
        fallbackWeb = repoRoot?.appendingPathComponent("web")
        fallbackResults = repoRoot?.appendingPathComponent("bench/results")
        loadPersistedProjects()
        Self.shared = self
    }

    func load() async {
        defer { isLoading = false }
        await detectIntelephenseIfNeeded()
        guard let fallbackWeb, let fallbackResults else {
            // The last project that still has a graph; otherwise the empty state.
            if let p = indexedProjects.last(where: { FileManager.default.fileExists(atPath: $0.dbPath) }) {
                await loadProject(p)
            }
            return
        }
        currentProjectName = "koel-app"
        do {
            let sg: Subgraph = try await fetch(
                api: "/v1/ui/subgraph",
                file: fallbackWeb.appendingPathComponent("s7-koel-subgraph.json"))
            let pos: [Position] = try await fetch(
                api: "/v1/ui/positions",
                file: fallbackResults.appendingPathComponent("s7-native-positions.json"))
            let cov: Coverage? = try? await fetch(
                api: "/v1/ui/coverage",
                file: fallbackWeb.appendingPathComponent("s7-koel-coverage.json"))
            let arch: ModuleGraph? = try? await fetch(
                api: "/v1/ui/architecture",
                file: fallbackWeb.appendingPathComponent("s7-koel-architecture.json"))
            self.subgraph = sg
            self.positions = pos
            self.coverage = cov
            self.moduleGraph = arch
            self.status = "\(pos.count) nodes · \(sg.edges.count) CALLS edges"

        } catch {
            self.status = "error: \(error.localizedDescription)"
        }
    }

    /// Try the admin API first; fall back to the on-disk engine export.
    private func fetch<T: Decodable>(api: String, file: URL) async throws -> T {
        if let url = URL(string: api, relativeTo: Self.adminBase),
           let (data, resp) = try? await URLSession.shared.data(from: url),
           (resp as? HTTPURLResponse)?.statusCode == 200 {
            return try JSONDecoder().decode(T.self, from: data)
        }
        let data = try Data(contentsOf: file)
        return try JSONDecoder().decode(T.self, from: data)
    }

    var coveredIds: Set<Int> {
        Set((coverage?.nodes ?? []).filter { $0.covered }.map { $0.id })
    }

    var project: Project? {
        guard let sg = subgraph else { return nil }
        return Project(name: currentProjectName, nodeCount: sg.nodes.count,
                        lspFraction: sg.share(of: ["lsp", "runtime"]),
                        facadeFraction: sg.share(of: ["facade", "typed"]),
                        indexedAt: moduleGraph?.indexed_at)
    }

    // MARK: - Switch the canvas to a user-added project (Task #2 follow-up)

    /// Load a tracked project's graph into the canvas: run `greda ui-export` on
    /// its db (off the main actor), decode the subgraph/positions/coverage it
    /// writes, and publish them — the same shape `load()` reads for the koel
    /// fixture, so the canvas, inspector, and provenance bar all switch to the
    /// selected project. No daemon needed.
    func loadProject(_ p: IndexedProject) async {
        status = "Loading \(p.name)…"
        let bin = Self.resolveGredaBinary()
        let repoURL = p.repoURL
        let name = p.name
        let dbPath = p.dbPath
        let loaded = await Task.detached { Self.runUiExport(bin: bin, repoURL: repoURL, name: name) }.value
        guard let loaded else {
            status = "Couldn't load \(name) — is it indexed? (Re-index, then View)"
            return
        }
        subgraph = loaded.subgraph
        positions = loaded.positions
        coverage = loaded.coverage
        moduleGraph = loaded.moduleGraph
        modulePath = []
        inside = nil
        failedModule = nil
        currentProjectName = name
        currentDbPath = dbPath
        currentRepoURL = repoURL
        breadcrumb = []
        searchResults = []
        routes = []
        blastDiff = nil
        status = "\(loaded.positions.count) nodes · \(loaded.subgraph.edges.count) CALLS edges"
        await fetchRoutes(bin: bin, repoURL: repoURL)
    }

    // MARK: - The inside of a module (Overview)

    /// Opens `path`, whose last element is a module, folder or file. An empty path
    /// is the Overview itself.
    func openModule(_ path: [String]) async {
        guard let dbPath = currentDbPath else { return }
        modulePath = path
        inside = nil
        failedModule = nil
        guard let last = path.last else { return }
        let bin = Self.resolveGredaBinary()
        let repoURL = currentRepoURL
        let graph = await Task.detached {
            let scoped = repoURL?.startAccessingSecurityScopedResource() ?? false
            defer { if scoped { repoURL?.stopAccessingSecurityScopedResource() } }
            return Self.runModule(bin: bin, dbPath: dbPath, path: last)
        }.value
        // Another module or project may have been opened meanwhile.
        guard modulePath == path, currentDbPath == dbPath else { return }
        if let graph {
            inside = graph
        } else {
            let parent = Array(path.dropLast())
            await openModule(parent)
            if modulePath == parent, currentDbPath == dbPath { failedModule = last }
        }
    }

    /// Runs `greda module` and decodes its stdout JSON doc.
    nonisolated private static func runModule(bin: String, dbPath: String, path: String) -> ModuleGraph? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["module", "--db", dbPath, "--", path]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0 else { return nil }
        return try? JSONDecoder().decode(ModuleGraph.self, from: data)
    }

    // MARK: - Navigable re-root (Task #2)

    /// Re-roots the canvas at `qname` by re-running `ui-export --root=<qname>`
    /// against the CURRENTLY loaded project's db, and publishes the result —
    /// same shape `loadProject` publishes, so the canvas/inspector/provenance
    /// bar all reflect the new root. No-op (with a status message) when no
    /// live db is tracked (the bundled koel-app fixture has none).
    func loadSymbol(_ qname: String, id: Int? = nil, pushBreadcrumb: Bool = true) async {
        guard let dbPath = currentDbPath else {
            status = "Can't navigate — \(currentProjectName) has no live index (add/index a project first)"
            return
        }
        let previousRoot = subgraph.flatMap { s in s.root.map { (qname: $0, id: s.root_id) } }
        status = "Focusing on \(qname)…"
        let bin = Self.resolveGredaBinary()
        let repoURL = currentRepoURL
        let loaded = await Task.detached {
            let scoped = repoURL?.startAccessingSecurityScopedResource() ?? false
            defer { if scoped { repoURL?.stopAccessingSecurityScopedResource() } }
            return Self.runUiExportAtDb(bin: bin, dbPath: dbPath, root: qname, rootId: id)
        }.value
        guard let loaded else {
            status = "`\(qname)` not found in \(currentProjectName)'s graph"
            return
        }
        if pushBreadcrumb, let previousRoot {
            breadcrumb.append(previousRoot)
        }
        subgraph = loaded.subgraph
        positions = loaded.positions
        coverage = loaded.coverage
        searchResults = []
        status = "\(loaded.positions.count) nodes · \(loaded.subgraph.edges.count) CALLS edges"
    }

    /// Pop the breadcrumb and re-root at the previous symbol.
    func goBack() async {
        guard let previous = breadcrumb.popLast() else { return }
        await loadSymbol(previous.qname, id: previous.id, pushBreadcrumb: false)
    }

    // MARK: - On-demand scoped LSP resolution (Phase 2)

    /// Runs `greda resolve <qname>` over the symbol's neighbourhood (docs/ux-design.md
    /// — "Resolution is on-demand"), then re-roots so the canvas redraws with the
    /// now type-exact (solid, `lsp`) edges instead of the bare-name shadow. Seconds,
    /// because the neighbourhood — not the repo — is the unit of work. No-op (with a
    /// status line) when there's no live db + repo (the bundled fixture has neither).
    func resolveSymbol(_ qname: String) async {
        guard let dbPath = currentDbPath, let repoURL = currentRepoURL else {
            status = "Can't resolve — \(currentProjectName) has no live index + repo"
            return
        }
        isResolving = true
        let rootId = subgraph?.root_id
        status = "Resolving types for \(qname)…"
        let bin = Self.resolveGredaBinary()
        let result = await Task.detached {
            let scoped = repoURL.startAccessingSecurityScopedResource()
            defer { if scoped { repoURL.stopAccessingSecurityScopedResource() } }
            return Self.runResolve(bin: bin, dbPath: dbPath, repoPath: repoURL.path, qname: qname)
        }.value
        lastResolve = result
        isResolving = false

        // Re-root at the same symbol so `ui-export` picks up the freshly written
        // lsp edges (pushBreadcrumb: false — resolving isn't a navigation step).
        // Not when another symbol was opened meanwhile.
        guard let rootId, subgraph?.root_id == rootId, currentDbPath == dbPath else { return }
        await loadSymbol(qname, id: rootId, pushBreadcrumb: false)

        if let r = result {
            status = r.lsp_available
                ? "Resolved \(r.sites_resolved) site(s) · \(r.pruned) guess(es) removed · \(r.resolved_targets.count) real target(s)"
                : "intelephense not found — install it to resolve types"
        } else {
            status = "Resolve failed for \(qname)"
        }
    }

    /// Auto-resolve `qname`'s neighbourhood once, if enabled and possible. Called
    /// after a user navigation settles. Guards: skips the initial load, an already
    /// auto-resolved root (which also prevents the resolve→re-root loop), a resolve
    /// already in flight, and the case where there's no live db+repo+intelephense.
    func maybeAutoResolve(_ qname: String) async {
        guard didInitialRootLoad else {
            didInitialRootLoad = true
            return
        }
        guard autoResolve, !isResolving, !autoResolvedRoots.contains(qname),
              currentDbPath != nil, currentRepoURL != nil, intelephensePresent
        else { return }
        autoResolvedRoots.insert(qname)
        await resolveSymbol(qname)
    }

    // MARK: - Git blame + co-change (inspector, docs/ux-design.md)

    /// Runs `greda symbol-info <qname> --repo <repo> --db <db> --json` and
    /// publishes the blame/co-change info for the inspector. Clears
    /// `symbolInfo` (no-op, not an error state) when there's no live db +
    /// repo — mirrors `resolveSymbol`'s guard.
    func loadSymbolInfo(_ qname: String) async {
        guard let dbPath = currentDbPath, let repoURL = currentRepoURL else {
            symbolInfo = nil
            return
        }
        let bin = Self.resolveGredaBinary()
        symbolInfo = await Task.detached {
            let scoped = repoURL.startAccessingSecurityScopedResource()
            defer { if scoped { repoURL.stopAccessingSecurityScopedResource() } }
            return Self.runSymbolInfo(bin: bin, dbPath: dbPath, repoPath: repoURL.path, qname: qname)
        }.value
    }

    /// Runs `greda symbol-info` and decodes its stdout JSON doc.
    nonisolated private static func runSymbolInfo(bin: String, dbPath: String, repoPath: String, qname: String) -> SymbolInfo? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["symbol-info", qname, "--repo", repoPath, "--db", dbPath, "--json"]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0 else { return nil }
        return try? JSONDecoder().decode(SymbolInfo.self, from: data)
    }

    // MARK: - Symbol search (Task #3)

    /// Runs `greda search <query> --db <current db> --mode bm25 --k 20` and
    /// publishes the hits. Clears results (no-op, not an error state) when
    /// there's no live db or the query is empty.
    func search(_ query: String) async {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let dbPath = currentDbPath, !trimmed.isEmpty else {
            searchResults = []
            return
        }
        isSearching = true
        let bin = Self.resolveGredaBinary()
        let hits = await Task.detached { Self.runSearch(bin: bin, dbPath: dbPath, query: trimmed) }.value
        isSearching = false
        searchResults = hits ?? []
    }

    // MARK: - Trace counts for an unfocused bucket member (Task #1)

    /// Callers/callees counts for a qname that may not be a node in the
    /// current subgraph (e.g. a bucket member picked but not yet focused).
    /// Runs `greda trace --mode callers|callees`. nil when there's no live db.
    func traceCounts(for qname: String) async -> (callers: Int, callees: Int)? {
        guard let dbPath = currentDbPath else { return nil }
        let bin = Self.resolveGredaBinary()
        return await Task.detached {
            guard let callers = Self.runTrace(bin: bin, dbPath: dbPath, qname: qname, mode: "callers"),
                  let callees = Self.runTrace(bin: bin, dbPath: dbPath, qname: qname, mode: "callees")
            else { return nil }
            return (callers.count, callees.count)
        }.value
    }

    // MARK: - Route extraction (Task #5)

    /// Runs `greda routes <repo>` and publishes the static Laravel route table
    /// for this project. Best-effort: a project with no `routes/` directory
    /// (or the extraction failing) simply leaves `routes` empty — RoutesView
    /// renders the honest per-project empty state, never invented rows.
    private func fetchRoutes(bin: String, repoURL: URL) async {
        let hits = await Task.detached {
            let scoped = repoURL.startAccessingSecurityScopedResource()
            defer { if scoped { repoURL.stopAccessingSecurityScopedResource() } }
            return Self.runRoutes(bin: bin, repoURL: repoURL)
        }.value
        routes = hits ?? []
    }

    // MARK: - Blast radius of the working diff (contract item 2)

    /// Runs `greda blast-radius --repo <root> --project <name> --json` against
    /// the CURRENTLY loaded project and publishes the result. No-op (with a
    /// status message) when there's no live repo — the bundled koel-app fixture
    /// has none — or the CLI reports nothing (no git repo at that path, or a
    /// clean working tree with no diff to blast). Callers fall back to the
    /// existing per-symbol blast in that case.
    func loadBlastDiff() async {
        guard let repoURL = currentRepoURL else {
            status = "Can't compute blast radius from the working diff — \(currentProjectName) has no live repo"
            return
        }
        isLoadingBlastDiff = true
        let bin = Self.resolveGredaBinary()
        let name = currentProjectName
        let result = await Task.detached {
            let scoped = repoURL.startAccessingSecurityScopedResource()
            defer { if scoped { repoURL.stopAccessingSecurityScopedResource() } }
            return Self.runBlastDiff(bin: bin, repoURL: repoURL, name: name)
        }.value
        isLoadingBlastDiff = false
        blastDiff = result
        if result == nil {
            status = "No working-diff blast radius for \(currentProjectName) (no git repo, or nothing changed)"
        }
    }

    /// Runs `greda blast-radius` and decodes its stdout JSON doc.
    nonisolated private static func runBlastDiff(bin: String, repoURL: URL, name: String) -> BlastDiff? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["blast-radius", "--repo", repoURL.path, "--project", name, "--json"]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0 else { return nil }
        return try? JSONDecoder().decode(BlastDiff.self, from: data)
    }

    /// Runs `greda ui-export` synchronously (off the main actor) and decodes its
    /// output. Output is discarded to `nullDevice` so a full pipe never deadlocks.
    nonisolated private static func runUiExport(bin: String, repoURL: URL, name: String) -> LoadedGraph? {
        let scoped = repoURL.startAccessingSecurityScopedResource()
        defer { if scoped { repoURL.stopAccessingSecurityScopedResource() } }
        let db = repoURL.appendingPathComponent(".greda").appendingPathComponent("\(name).db")
        return runUiExportAtDb(bin: bin, dbPath: db.path, root: nil)
    }

    /// Shared `ui-export` runner: writes to a fresh temp dir and decodes the
    /// three artefacts. `root` re-roots the extracted subgraph at that qname
    /// (nil = the engine's default highest-degree hub). Caller is responsible
    /// for any security-scoped resource access this db path requires.
    nonisolated private static func runUiExportAtDb(bin: String, dbPath: String, root: String?, rootId: Int? = nil) -> LoadedGraph? {
        guard FileManager.default.fileExists(atPath: dbPath) else { return nil }
        let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("greda-ui-\(UUID().uuidString)")
        try? FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
        let sub = tmp.appendingPathComponent("subgraph.json")
        let pos = tmp.appendingPathComponent("positions.json")
        let cov = tmp.appendingPathComponent("coverage.json")
        let arch = tmp.appendingPathComponent("architecture.json")

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        var args = ["ui-export", "--db", dbPath, "--subgraph", sub.path,
                    "--positions", pos.path, "--coverage", cov.path,
                    "--architecture", arch.path, "--max-nodes", "500"]
        if let root { args += ["--root", root] }
        if let rootId { args += ["--root-id", String(rootId)] }
        proc.arguments = args
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        proc.waitUntilExit()
        guard proc.terminationStatus == 0,
              let sgData = try? Data(contentsOf: sub),
              let sg = try? JSONDecoder().decode(Subgraph.self, from: sgData),
              let psData = try? Data(contentsOf: pos),
              let ps = try? JSONDecoder().decode([Position].self, from: psData)
        else { return nil }
        let cv = (try? Data(contentsOf: cov)).flatMap { try? JSONDecoder().decode(Coverage.self, from: $0) }
        let mg = (try? Data(contentsOf: arch)).flatMap { try? JSONDecoder().decode(ModuleGraph.self, from: $0) }
        return LoadedGraph(subgraph: sg, positions: ps, coverage: cv, moduleGraph: mg)
    }

    /// Runs `greda search` and decodes its stdout JSON array. Output is small
    /// (`--k` results), so reading it fully before `waitUntilExit()` is safe.
    nonisolated private static func runSearch(bin: String, dbPath: String, query: String) -> [SearchHit]? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["search", query, "--db", dbPath, "--mode", "bm25", "--k", "20"]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0 else { return nil }
        return try? JSONDecoder().decode([SearchHit].self, from: data)
    }

    /// Runs `greda resolve <qname> --repo <root> --db <db> --json` and decodes
    /// the `ScopedResolve` summary. Blocks for the language-server round-trips
    /// (seconds), so it runs off the main actor. Caller owns security-scoped
    /// access to `repoPath`. stderr (the progress log) is discarded.
    nonisolated private static func runResolve(bin: String, dbPath: String, repoPath: String, qname: String) -> ScopedResolve? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["resolve", qname, "--repo", repoPath, "--db", dbPath, "--json"]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0 else { return nil }
        return try? JSONDecoder().decode(ScopedResolve.self, from: data)
    }

    /// Runs `greda trace` and decodes its stdout JSON array.
    nonisolated private static func runTrace(bin: String, dbPath: String, qname: String, mode: String) -> [TraceHit]? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["trace", qname, "--mode", mode, "--db", dbPath]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0 else { return nil }
        return try? JSONDecoder().decode([TraceHit].self, from: data)
    }

    /// Runs `greda routes` and decodes its stdout JSON doc. Absence of a
    /// `routes/` directory is not an error (empty array), so this returning
    /// nil specifically means the process itself failed to run/exit cleanly.
    nonisolated private static func runRoutes(bin: String, repoURL: URL) -> [RouteEntry]? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["routes", repoURL.path]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0,
              let doc = try? JSONDecoder().decode(RoutesDoc.self, from: data)
        else { return nil }
        return doc.routes
    }

    // MARK: - Add a project (sidebar "+", ADR-0006 security-scoped bookmark)

    /// Opens a Choose-folder panel, takes a security-scoped bookmark on the
    /// chosen repo (the same ConnectModel mechanism, never a raw path), adds it
    /// to the tracked project list, and kicks off a full index job.
    func chooseAndIndexNewProject() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Index"
        panel.message = "Choose the repository Greda should index."
        guard panel.runModal() == .OK, let url = panel.url else { return }
        // Dedup: a repo already tracked is not added again — re-index the existing
        // entry and load it, instead of creating a confusing duplicate card.
        let chosen = url.standardizedFileURL.path
        if let existing = indexedProjects.first(where: { $0.repoURL.standardizedFileURL.path == chosen }) {
            status = "\(existing.name) is already added — re-indexing"
            startIndexJob(id: existing.id, resolve: false)
            Task { await loadProject(existing) }
            return
        }
        do {
            let bookmark = try url.bookmarkData(options: .withSecurityScope,
                                                 includingResourceValuesForKeys: nil, relativeTo: nil)
            let project = IndexedProject(id: UUID(), name: Self.projectName(for: url),
                                          repoURL: url, bookmark: bookmark)
            indexedProjects.append(project)
            persistProjects()
            startIndexJob(id: project.id, resolve: false)
        } catch {
            status = "Couldn't bookmark \(url.path): \(error.localizedDescription)"
        }
    }

    /// The name the engine would pick (`registry::default_name`).
    private static func projectName(for repo: URL) -> String {
        let name = String(repo.lastPathComponent.drop(while: { $0 == "." }))
        let valid = !name.isEmpty && name.utf8.count <= 128
            && !name.contains(where: { "/\\:".contains($0) || $0.isNewline })
        return valid ? name : "project"
    }

    /// Re-run the index for an already-tracked project. `resolve: true` promotes
    /// syntactic edges to `lsp` via intelephense (`greda index --resolve`).
    func reindex(_ id: UUID, resolve: Bool = false) {
        startIndexJob(id: id, resolve: resolve)
    }

    /// Forget a project (default). `deleteDb: true` additionally removes
    /// `<repo>/.greda/<name>.db` — the user's source files are never touched
    /// either way (ADR-0006).
    func remove(_ id: UUID, deleteDb: Bool = false) {
        guard let idx = indexedProjects.firstIndex(where: { $0.id == id }) else { return }
        let p = indexedProjects[idx]
        runningProcesses[id]?.terminate()
        runningProcesses[id] = nil
        if deleteDb {
            let scoped = p.repoURL.startAccessingSecurityScopedResource()
            defer { if scoped { p.repoURL.stopAccessingSecurityScopedResource() } }
            let db = p.repoURL.appendingPathComponent(".greda").appendingPathComponent("\(p.name).db")
            try? FileManager.default.removeItem(at: db)
        }
        indexedProjects.remove(at: idx)
        persistProjects()
    }

    /// Shells out to the `greda` binary: `index <folder> --mode full --project
    /// <name>` (`--resolve` when asked). Streams stderr into the row's live
    /// `jobState` (indeterminate — the CLI has no incremental progress today,
    /// only a final stdout JSON record), and on exit parses that record for the
    /// node/edge/file counts. Writes `<folder>/.greda/<name>.db`.
    func startIndexJob(id: UUID, resolve: Bool = false) {
        guard let idx = indexedProjects.firstIndex(where: { $0.id == id }) else { return }
        if case .running = indexedProjects[idx].jobState { return }
        let p = indexedProjects[idx]
        indexedProjects[idx].jobState = .running(detail: "Indexing…")

        let scoped = p.repoURL.startAccessingSecurityScopedResource()
        let process = Process()
        process.executableURL = URL(fileURLWithPath: Self.resolveGredaBinary())
        var args = ["index", p.repoURL.path, "--project", p.name]
        if resolve { args.append("--resolve") }
        process.arguments = args

        let stdoutPipe = Pipe()
        let stderrPipe = Pipe()
        process.standardOutput = stdoutPipe
        process.standardError = stderrPipe
        let collector = IndexOutputCollector()

        stderrPipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let chunk = handle.availableData
            guard !chunk.isEmpty, let text = String(data: chunk, encoding: .utf8) else { return }
            Task { @MainActor in
                let line = await collector.appendStderr(text)
                guard let self, let i = self.indexedProjects.firstIndex(where: { $0.id == id }) else { return }
                if case .running = self.indexedProjects[i].jobState {
                    self.indexedProjects[i].jobState = .running(detail: line)
                }
            }
        }
        stdoutPipe.fileHandleForReading.readabilityHandler = { handle in
            let chunk = handle.availableData
            guard !chunk.isEmpty else { return }
            Task { await collector.appendStdout(chunk) }
        }

        process.terminationHandler = { [weak self] proc in
            stdoutPipe.fileHandleForReading.readabilityHandler = nil
            stderrPipe.fileHandleForReading.readabilityHandler = nil
            if scoped { p.repoURL.stopAccessingSecurityScopedResource() }
            Task { @MainActor in
                let stdout = await collector.stdoutData
                self?.finishIndexJob(id: id, exitCode: proc.terminationStatus, stdout: stdout, resolve: resolve)
            }
        }

        do {
            try process.run()
            runningProcesses[id] = process
        } catch {
            if scoped { p.repoURL.stopAccessingSecurityScopedResource() }
            indexedProjects[idx].jobState = .failed("Couldn't launch greda: \(error.localizedDescription)")
        }
    }

    private func finishIndexJob(id: UUID, exitCode: Int32, stdout: Data, resolve: Bool) {
        runningProcesses[id] = nil
        guard let idx = indexedProjects.firstIndex(where: { $0.id == id }) else { return }
        guard exitCode == 0 else {
            let tail = String(data: stdout, encoding: .utf8) ?? ""
            let suffix = tail.isEmpty ? "" : " " + tail.suffix(200)
            indexedProjects[idx].jobState = .failed("greda index exited with status \(exitCode).\(suffix)")
            persistProjects()
            return
        }
        if let obj = try? JSONSerialization.jsonObject(with: stdout) as? [String: Any] {
            indexedProjects[idx].lastNodes = obj["nodes"] as? Int
            indexedProjects[idx].lastEdges = obj["edges"] as? Int
            indexedProjects[idx].lastFiles = obj["files"] as? Int
        }
        indexedProjects[idx].resolvedWithLsp = resolve
        indexedProjects[idx].jobState = .done
        persistProjects()
        let project = indexedProjects[idx]
        if subgraph == nil || currentDbPath == project.dbPath {
            Task { await loadProject(project) }
        }
    }

    /// `GREDA_BIN`, else the engine shipped inside the app, else the usual install
    /// locations, else whatever a login shell finds (a GUI app does not inherit the
    /// Terminal's PATH). Internal: `ConnectModel` runs the same binary.
    static func resolveGredaBinary() -> String {
        if let env = ProcessInfo.processInfo.environment["GREDA_BIN"], !env.isEmpty { return env }
        let candidates: [String?] = [
            Bundle.main.url(forAuxiliaryExecutable: "greda")?.path,
            "/opt/homebrew/bin/greda",
            "/usr/local/bin/greda",
            NSHomeDirectory() + "/.cargo/bin/greda",
        ]
        if let found = candidates.compactMap({ $0 }).first(where: { FileManager.default.isExecutableFile(atPath: $0) }) {
            return found
        }
        let which = Process()
        which.executableURL = URL(fileURLWithPath: "/bin/zsh")
        which.arguments = ["-l", "-c", "command -v greda"]
        let pipe = Pipe()
        which.standardOutput = pipe
        which.standardError = Pipe()
        if (try? which.run()) != nil {
            let data = pipe.fileHandleForReading.readDataToEndOfFile()
            which.waitUntilExit()
            let out = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            if !out.isEmpty { return out }
        }
        // Nothing there: launching it fails with a message that names the path.
        return "/usr/local/bin/greda"
    }

    // MARK: - Persistence (UserDefaults; bookmarks are the only durable state)

    private func loadPersistedProjects() {
        guard let data = UserDefaults.standard.data(forKey: Self.projectsDefaultsKey),
              let entries = try? JSONDecoder().decode([PersistedProject].self, from: data) else { return }
        var seenPaths = Set<String>()
        indexedProjects = entries.compactMap { entry in
            var stale = false
            guard let url = try? URL(resolvingBookmarkData: entry.bookmark, options: .withSecurityScope,
                                      relativeTo: nil, bookmarkDataIsStale: &stale) else { return nil }
            // Drop any duplicate persisted before add-dedup existed — one card per repo.
            guard seenPaths.insert(url.standardizedFileURL.path).inserted else { return nil }
            return IndexedProject(id: UUID(), name: entry.name, repoURL: url, bookmark: entry.bookmark,
                                   jobState: .idle, lastNodes: entry.lastNodes, lastEdges: entry.lastEdges,
                                   lastFiles: entry.lastFiles, resolvedWithLsp: entry.resolvedWithLsp)
        }
    }

    private func persistProjects() {
        let entries = indexedProjects.map {
            PersistedProject(name: $0.name, bookmark: $0.bookmark, lastNodes: $0.lastNodes,
                              lastEdges: $0.lastEdges, lastFiles: $0.lastFiles,
                              resolvedWithLsp: $0.resolvedWithLsp)
        }
        if let data = try? JSONEncoder().encode(entries) {
            UserDefaults.standard.set(data, forKey: Self.projectsDefaultsKey)
        }
    }

    // MARK: - intelephense detection (Task #3: the actionable "0% LSP" prompt)

    private func detectIntelephenseIfNeeded() async {
        guard intelephenseStatus == .unknown else { return }
        intelephenseStatus = await Self.detectIntelephense()
    }

    /// Checks the two common Homebrew install locations first (fast, no
    /// subprocess), then falls back to a login-shell `which` — GUI apps don't
    /// inherit Terminal's PATH, so a bare `Process` + `/usr/bin/which` would
    /// false-negative on a real install.
    nonisolated private static func detectIntelephense() async -> IntelephenseStatus {
        for path in ["/opt/homebrew/bin/intelephense", "/usr/local/bin/intelephense"] {
            if FileManager.default.isExecutableFile(atPath: path) { return .present(path: path) }
        }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/zsh")
        process.arguments = ["-l", "-c", "which intelephense"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = Pipe()
        guard (try? process.run()) != nil else { return .missing }
        process.waitUntilExit()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        if let out = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
           !out.isEmpty, FileManager.default.isExecutableFile(atPath: out) {
            return .present(path: out)
        }
        return .missing
    }
}

// MARK: - Supporting types

/// A project added via the sidebar "+" affordance and indexed on-device.
struct IndexedProject: Identifiable {
    let id: UUID
    var name: String
    var repoURL: URL
    var bookmark: Data
    var jobState: IndexJobState = .idle
    var lastNodes: Int?
    var lastEdges: Int?
    var lastFiles: Int?
    /// Whether the last successful index ran `--resolve` (intelephense-backed
    /// LSP edges) rather than the default syntactic-only pass.
    var resolvedWithLsp: Bool = false

    /// Where `greda index` puts the graph.
    var dbPath: String {
        repoURL.appendingPathComponent(".greda").appendingPathComponent("\(name).db").path
    }
}

enum IndexJobState: Equatable {
    case idle
    case running(detail: String)
    case done
    case failed(String)
}

/// The graph artefacts `ui-export` writes, decoded together.
private struct LoadedGraph {
    let subgraph: Subgraph
    let positions: [Position]
    let coverage: Coverage?
    let moduleGraph: ModuleGraph?
}

/// intelephense detection result, cached for the session (Task #3).
enum IntelephenseStatus: Equatable {
    case unknown
    case missing
    case present(path: String)
}

private struct PersistedProject: Codable {
    var name: String
    var bookmark: Data
    var lastNodes: Int?
    var lastEdges: Int?
    var lastFiles: Int?
    var resolvedWithLsp: Bool
}

/// Accumulates a running index job's stdout/stderr off the main actor — the
/// `Process` readability handlers fire on a background dispatch queue, and
/// stdout/stderr are two independent FileHandles that could otherwise race on
/// shared mutable state.
private actor IndexOutputCollector {
    private(set) var stdoutData = Data()
    private var lastStderrLine = "Indexing…"

    func appendStdout(_ chunk: Data) {
        stdoutData.append(chunk)
    }

    @discardableResult
    func appendStderr(_ text: String) -> String {
        let lines = text.split(whereSeparator: { $0 == "\n" || $0 == "\r" })
        if let last = lines.last, !last.isEmpty {
            lastStderrLine = String(last)
        }
        return lastStderrLine
    }
}
