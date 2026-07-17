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

struct SubgraphNode: Decodable, Identifiable {
    let id: Int
    let qname: String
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
        case "heuristic": return .dotted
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
    let fresh: Bool
}

/// The four views — and only four (docs/ux-design.md). This enum is the
/// scope-creep defence in code.
enum ViewMode: String, CaseIterable, Identifiable {
    case callChain = "Call chain"
    case blastRadius = "Blast radius"
    case architecture = "Architecture"
    case routes = "Routes"
    var id: String { rawValue }

    /// Short code (used by the GREDA_VIEW env var for deterministic screenshots).
    init(code: String) {
        switch code {
        case "blast": self = .blastRadius
        case "arch": self = .architecture
        case "routes": self = .routes
        default: self = .callChain
        }
    }
}
