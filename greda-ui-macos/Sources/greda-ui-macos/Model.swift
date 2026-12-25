import Foundation

// Wire types mirroring the engine's `greda ui-export` / loopback admin API output.
// The app decodes these; it does not construct layout.

/// One node position as computed by `greda_core::layout` (native or WASM — same
/// source). The app renders these; it never computes x/y itself.
struct Position: Decodable, Identifiable {
    let id: Int
    let layer: Int
    let x: Double
    let y: Double
}

/// A symbol for the engine: functions of different files can share a name, so the file
/// goes in front of it when it is known.
func symbolInFile(_ qname: String, _ file: String?) -> String {
    file.map { $0.isEmpty ? qname : "\($0)::\(qname)" } ?? qname
}

struct SubgraphNode: Decodable, Identifiable {
    let id: Int
    let qname: String
    /// Repo-relative file. Absent on fixtures written before this field existed
    /// (decodes to nil, not a decode error — see `ui_export.rs`).
    let file: String?
    /// Present only on synthesized cluster nodes (star-topology defence): a
    /// bucket node stands in for many high fan-in callers grouped by their
    /// containing directory (see `greda-cli/src/ui_export.rs`). `nil`/absent on
    /// ordinary symbol nodes, so decoding a non-clustered subgraph is unaffected.
    let kind: String?
    /// Human-readable bucket label (the directory), mirrors `qname` for buckets.
    let label: String?
    /// Total callers this bucket represents.
    let count: Int?
    /// A capped sample of the bucket's constituent caller qnames (drill-in).
    let members: [String]?
    /// Parallel to `members` (same order/length): each member's repo-relative
    /// file. Absent on fixtures written before this field existed.
    let member_files: [String]?
    /// How many more callers exist beyond `members` (0 if `members` is complete).
    let members_overflow: Int?
    /// Present only on a hub node whose callers were clustered: the original
    /// inbound-caller count before bucketing (e.g. 298), so the UI can show
    /// "298 callers -> N buckets" instead of just the bucket count.
    let inbound_total: Int?

    var isBucket: Bool { kind == "bucket" }

    /// Bucket members zipped with their file (best-effort — `member_files` may
    /// be shorter/absent on older fixtures, in which case file is nil per row).
    var memberEntries: [(qname: String, file: String?)] {
        guard let members else { return [] }
        return members.enumerated().map { i, q in
            (q, member_files?.indices.contains(i) == true ? member_files?[i] : nil)
        }
    }
}

struct SubgraphEdge: Decodable {
    let src: Int
    let dst: Int
    let provenance: String
    let edge_type: String
}

struct Subgraph: Decodable {
    let root: String?
    let root_id: Int
    let nodes: [SubgraphNode]
    let edges: [SubgraphEdge]
    /// Calls of the whole project. The edges here are a part of them, and many are clusters.
    /// Absent on older fixtures.
    let calls_by_provenance: [String: Int]?

    /// The share of calls with one of these provenances.
    func share(of provenances: Set<String>) -> Double {
        let calls = calls_by_provenance
            ?? Dictionary(edges.map { ($0.provenance, 1) }, uniquingKeysWith: +)
        let total = calls.values.reduce(0, +)
        let counted = calls.filter { provenances.contains($0.key) }.values.reduce(0, +)
        return total == 0 ? 0 : Double(counted) / Double(total)
    }
}

/// One `greda search` hit (`[{qname,file,score}]`).
struct SearchHit: Decodable, Identifiable {
    let qname: String
    let file: String
    let score: Double
    var id: String { symbolInFile(qname, file) }
}

/// One `greda trace` hit (`[{qname,file,provenance}]`).
struct TraceHit: Decodable {
    let qname: String
    let file: String
    let provenance: String
}

/// One `greda routes` entry.
struct RouteEntry: Decodable, Identifiable {
    let method: String
    let path: String
    let handler: String
    let file: String
    let line: Int
    /// Call-chain depth from the handler (route metadata, item 4a). Optional so
    /// routes fixtures written before this field existed still decode.
    let depth: Int?
    let touches_db: Bool?
    let has_test: Bool?
    var id: String { "\(method) \(path) \(line)" }
}

struct RoutesDoc: Decodable {
    let routes: [RouteEntry]
}

/// One symbol changed in the working tree (`git diff` vs `HEAD`), with its
/// blast-radius impact — the "From working diff" blast affordance (item 2).
/// Mirrors `greda blast-radius --json`'s `changed[]`.
struct BlastChangedSymbol: Decodable, Identifiable {
    let qname: String
    let file: String
    let covered: Bool
    let inbound: Int
    var id: String { symbolInFile(qname, file) }
}

struct BlastDiffSummary: Decodable {
    let changed: Int
    let covered: Int
    let uncovered: Int
}

/// `greda blast-radius --repo <root> --project <name> --json` output — the
/// blast radius of the CURRENT working diff, as opposed to the per-symbol blast
/// (`GraphCanvas` in `blast` mode) rooted at a manually-picked symbol.
struct BlastDiff: Decodable {
    let changed: [BlastChangedSymbol]
    let summary: BlastDiffSummary
}

/// The symbol currently shown in the inspector. Either a real node in the
/// loaded subgraph (`nodeId` set — full metrics available from the subgraph
/// itself) or a bucket member picked before being focused into the graph
/// (`nodeId` nil — the inspector fetches caller/callee counts via `greda
/// trace` and offers a "Focus" action to re-root the canvas there).
struct SelectedSymbol: Identifiable, Equatable {
    let qname: String
    let file: String?
    let nodeId: Int?

    static func == (lhs: SelectedSymbol, rhs: SelectedSymbol) -> Bool {
        lhs.id == rhs.id && lhs.nodeId == rhs.nodeId
    }
    var id: String { symbolInFile(qname, file) }
}

/// One module in the whole-project "from above" graph (`ui-export
/// --architecture`): a directory-prefix module, sized by symbol/file count,
/// with its intra-module call count. Computed over the ENTIRE db, not the
/// rooted call-chain subgraph.
struct ModuleNode: Decodable, Identifiable {
    let id: Int
    let name: String
    let symbols: Int
    let files: Int
    let internal_calls: Int
    /// The module's highest-degree symbol — the re-root target when the user
    /// clicks the module (bridges "directory" → the call graph). nil for
    /// modules whose symbols carry no CALLS edges (e.g. `(external)`).
    let entry: String?
    /// Which symbol of that name, as functions of different files can share one.
    let entry_id: Int?
    /// The topological community (Louvain) most of this module's symbols belong
    /// to — the *real* subsystem grouping, distinct from the directory. nil when
    /// none of the module's symbols carry CALLS edges.
    let community: Int?
    /// Row in the Overview map, 0 at the bottom, and the place in that row.
    let layer: Int?
    let order: Int?
    /// Only inside an open module (`greda module`): what the item is (`folder`,
    /// `file`, or the label of a symbol) and what to open it with.
    let kind: String?
    let path: String?

    var opens: Bool { kind == nil || kind == "folder" || kind == "file" }

    /// The synthetic bucket for calls whose target has no indexed file —
    /// third-party or (on a syntactic-only index) unresolved. Rendered
    /// distinctly and excluded from the force-graph so it can't dominate.
    var isExternal: Bool { name == "(external)" }
}

/// A weighted directed dependency: `weight` CALLS edges cross from module
/// `from` to module `to`. Ids index into `ModuleGraph.modules`.
struct ModuleEdge: Decodable, Identifiable {
    let from: Int
    let to: Int
    let weight: Int
    var id: String { "\(from)-\(to)" }
}

/// A detected community (Louvain subsystem): its size and the LLM-free label
/// from its "god node" (highest-degree member).
struct CommunityInfo: Decodable, Identifiable {
    let id: Int
    let label: String
    let size: Int
    let god_node: String
}

/// Code outside an open module that it uses, or that uses it.
struct ModuleLink: Decodable {
    let name: String
    let weight: Int
}

struct ModuleGraph: Decodable {
    let modules: [ModuleNode]
    let edges: [ModuleEdge]
    /// Modules beyond the kept top-N (by symbol count), summarised as a count.
    let overflow: Int
    /// Real topological subsystems (Louvain), largest first. Absent/empty on a
    /// graph with no resolved intra-project edges. Optional so older fixtures
    /// without the field still decode.
    let communities: [CommunityInfo]?
    let community_count: Int?
    /// Unix seconds when this index was built — drives the sidebar's freshness
    /// dot (fresh/amber/stale). Absent on older fixtures, in which case
    /// freshness reports `.unknown` rather than a fabricated "fresh".
    let indexed_at: Int?
    /// Only for the inside of a module.
    var uses: [ModuleLink]? = nil
    var used_by: [ModuleLink]? = nil
}

/// Result of `greda resolve <symbol>` — the on-demand scoped LSP pass
/// (docs/ux-design.md, "Resolution is on-demand"). Mirrors `ScopedResolve` in
/// `greda-cli/src/resolve_cmd.rs`.
struct ScopedResolve: Decodable {
    let symbol: String
    let local: String
    /// False → no language server; the UI prompts to install rather than imply
    /// the symbol has no real callers.
    let lsp_available: Bool
    let callers_examined: Int
    let callers_total: Int
    /// Call sites the server positively resolved.
    let sites_resolved: Int
    /// `lsp` edges written (precise callees + confirmed callers).
    let promoted: Int
    /// Superseded bare-name guesses removed — the collapse.
    let pruned: Int
    /// Where the bare name actually resolved, most callers first — the
    /// disambiguation when one bare name stood in for several real methods.
    let resolved_targets: [ResolvedTarget]
}

struct ResolvedTarget: Decodable, Identifiable {
    let qname: String
    let callers: Int
    var id: String { qname }
}

struct CoverageNode: Decodable {
    let id: Int
    let covered: Bool
}

struct Coverage: Decodable {
    let covered_count: Int
    let nodes: [CoverageNode]
}

/// Edge resolution provenance → line style (colour is never the only channel).
enum EdgeStyleKind {
    case solid, dashed, dotted

    static func forProvenance(_ p: String) -> EdgeStyleKind {
        switch p {
        case "lsp", "runtime": return .solid
        case "heuristic", "cluster": return .dotted
        default: return .dashed // syntactic
        }
    }
}

/// A project in the sidebar, with the honesty provenance bar data.
struct Project: Identifiable {
    let id = UUID()
    let name: String
    let nodeCount: Int
    let lspFraction: Double // share of edges that are LSP-resolved
    /// Share of edges resolved from source (declared types, Laravel facade/Eloquent) —
    /// a tier below LSP but well above a bare-name syntactic guess.
    var facadeFraction: Double = 0
    /// Total resolved share (LSP + framework) — what the provenance bar reports.
    var resolvedFraction: Double { lspFraction + facadeFraction }
    /// Unix seconds the index was built (`ModuleGraph.indexed_at`), nil when the
    /// engine hasn't reported one — `freshness` reports `.unknown` for that case
    /// rather than a fabricated "fresh" (item 4b).
    let indexedAt: Int?
    var freshness: Freshness { Freshness.of(indexedAt: indexedAt) }
}

/// Index age, bucketed for the sidebar's freshness dot. `.unknown` (neutral,
/// not green) is the honest default when the engine reports no `indexed_at`.
enum Freshness: Equatable {
    case fresh   // < 1h
    case amber   // < 24h
    case stale   // >= 24h
    case unknown

    static func of(indexedAt: Int?, now: Date = Date()) -> Freshness {
        guard let indexedAt else { return .unknown }
        let age = now.timeIntervalSince1970 - Double(indexedAt)
        if age < 3600 { return .fresh }
        if age < 86400 { return .amber }
        return .stale
    }

    var label: String {
        switch self {
        case .fresh: return "fresh"
        case .amber: return "aging"
        case .stale: return "stale"
        case .unknown: return "unknown"
        }
    }
}

/// Git blame for a symbol's defining file — "last touched" (docs/ux-design.md
/// inspector: "last touched, by whom, which commit").
struct Blame: Decodable {
    let author: String
    let date: String
    let relative: String
    let commit: String
}

/// One co-change partner: a file that changes together with the inspected
/// symbol's file `pct`% of the time (docs/ux-design.md: `FILE_CHANGES_WITH`,
/// "this file changes with these 3 others 80% of the time").
struct CoChange: Decodable, Identifiable {
    let file: String
    let together: Int
    let pct: Int
    var id: String { file }
}

/// `greda symbol-info <qname> --repo <root> --db <db> --json` output — the
/// inspector's blame + co-change section. `blame` is nil when the file has no
/// git history (e.g. untracked); `cochange` may be empty.
struct SymbolInfo: Decodable {
    let qname: String
    let file: String
    let blame: Blame?
    let cochange: [CoChange]
}

/// The views. Overview (the whole-project module graph) was added on explicit
/// user request as the "see my project from above" entry point — the legible
/// answer to a competitor's 23k-node hairball. The others stay a deliberately
/// small set (docs/ux-design.md).
enum ViewMode: String, CaseIterable, Identifiable {
    case overview = "Overview"
    case callChain = "Call chain"
    case blastRadius = "Blast radius"
    case architecture = "Architecture"
    case routes = "Routes"
    var id: String { rawValue }

    /// Short code (used by the GREDA_VIEW env var for deterministic screenshots).
    init(code: String) {
        switch code {
        case "overview": self = .overview
        case "blast": self = .blastRadius
        case "arch": self = .architecture
        case "routes": self = .routes
        default: self = .callChain
        }
    }
}
