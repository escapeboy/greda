import Foundation

/// Loads the graph the engine produced. The app talks to `greda-engine` over the
/// loopback admin API — exactly the `svod-ui-macos` → `svod-engine` shape — and
/// the layout it receives is computed by `greda_core::layout`, never here.
///
/// Two sources, tried in order:
///   1. the loopback admin API (`GET /v1/ui/{subgraph,positions,coverage}`), and
///   2. a local fallback: the files `greda ui-export` wrote (so the app renders a
///      real graph even before the daemon is wired up in this stage).
@MainActor
final class AdminClient: ObservableObject {
    @Published var subgraph: Subgraph?
    @Published var positions: [Position] = []
    @Published var coverage: Coverage?
    @Published var status: String = "loading…"

    /// Loopback admin API base (Bearer token from the OS keystore in S8; ADR-0006).
    static let adminBase = URL(string: "http://127.0.0.1:7749")!

    /// Local fallback directory: the repo's `web/` + `bench/results/` exports.
    let fallbackWeb: URL
    let fallbackResults: URL

    init(repoRoot: URL) {
        fallbackWeb = repoRoot.appendingPathComponent("web")
        fallbackResults = repoRoot.appendingPathComponent("bench/results")
    }

    func load() async {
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
            self.subgraph = sg
            self.positions = pos
            self.coverage = cov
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
        let lsp = sg.edges.filter { $0.provenance == "lsp" || $0.provenance == "runtime" }.count
        let frac = sg.edges.isEmpty ? 0 : Double(lsp) / Double(sg.edges.count)
        return Project(name: "koel-app", nodeCount: sg.nodes.count, lspFraction: frac, fresh: true)
    }
}
