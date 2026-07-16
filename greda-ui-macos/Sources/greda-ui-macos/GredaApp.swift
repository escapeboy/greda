import SwiftUI

// greda-ui-macos entrypoint. Menu-bar-first (Greda is mostly a MenuBarExtra; the
// window is for the canvas) with a NavigationSplitView main window. The app talks
// to greda-engine over the loopback admin API and RENDERS the layout the engine
// computed — it never computes layout itself (ADR-0007, docs/ux-design.md).
@main
struct GredaApp: App {
    @StateObject private var client: AdminClient

    init() {
        let repo = ProcessInfo.processInfo.environment["GREDA_REPO"]
            .map { URL(fileURLWithPath: $0) }
            ?? URL(fileURLWithPath: "/Users/katsarov/htdocs/greda")
        _client = StateObject(wrappedValue: AdminClient(repoRoot: repo))
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environmentObject(client)
                .task { await client.load() }
                .frame(minWidth: 900, minHeight: 560)
        }

        // Greda is mostly a menu-bar app: index status, reindex, quick search.
        MenuBarExtra("Greda", systemImage: "point.3.connected.trianglepath.dotted") {
            Text(client.status)
            Divider()
            Button("Reindex koel-app") { Task { await client.load() } }
            Divider()
            Button("Quit") { NSApplication.shared.terminate(nil) }
        }
    }
}

/// Three-column NavigationSplitView: sidebar (projects) · content (the four-view
/// canvas) · inspector (selected symbol).
struct ContentView: View {
    @EnvironmentObject var client: AdminClient
    @State private var mode: ViewMode = .callChain
    @State private var picked: Position?

    var body: some View {
        NavigationSplitView {
            SidebarView(project: client.project)
        } content: {
            VStack(spacing: 0) {
                Picker("View", selection: $mode) {
                    ForEach(ViewMode.allCases) { Text($0.rawValue).tag($0) }
                }
                .pickerStyle(.segmented)
                .padding(8)
                Divider()
                content
            }
            .navigationTitle(client.status)
        } detail: {
            InspectorView(
                node: pickedNode,
                position: picked,
                callers: pickedNode.map { n in client.subgraph?.edges.filter { $0.dst == n.id }.count ?? 0 } ?? 0,
                callees: pickedNode.map { n in client.subgraph?.edges.filter { $0.src == n.id }.count ?? 0 } ?? 0,
                covered: picked.map { client.coveredIds.contains($0.id) } ?? false
            )
        }
    }

    private var pickedNode: SubgraphNode? {
        guard let p = picked else { return nil }
        return client.subgraph?.nodes.first { $0.id == p.id }
    }

    @ViewBuilder private var content: some View {
        if let sg = client.subgraph {
            switch mode {
            case .callChain:
                GraphCanvas(positions: client.positions, edges: sg.edges, rootId: sg.root_id,
                            onPick: { picked = $0 })
            case .blastRadius:
                GraphCanvas(positions: client.positions, edges: sg.edges, rootId: sg.root_id,
                            blast: true, coveredIds: client.coveredIds, onPick: { picked = $0 })
            case .architecture:
                ArchitectureView(nodes: sg.nodes)
            case .routes:
                RoutesView(nodes: sg.nodes, coveredIds: client.coveredIds)
            }
        } else {
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}
