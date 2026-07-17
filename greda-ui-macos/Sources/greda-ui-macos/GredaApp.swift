import SwiftUI

// greda-ui-macos entrypoint. Menu-bar-first (Greda is mostly a MenuBarExtra; the
// window is for the canvas) with a NavigationSplitView main window, in the fleet
// visual language shared with svod-ui-macos. The app talks to greda-engine over the
// loopback admin API and RENDERS the layout the engine computed — it never computes
// layout itself (ADR-0007, docs/ux-design.md).
@main
struct GredaApp: App {
    @StateObject private var client: AdminClient

    init() {
        // Headless snapshot mode (GREDA_RENDER): rasterise the views to PNG and exit
        // before any window is created. TCC-free native screenshots.
        if RenderSnapshots.runIfRequested() { exit(0) }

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
                .frame(minWidth: 980, minHeight: 620)
                .background(ThemeColor.background)
        }

        // Greda is mostly a menu-bar app: index status, reindex, quick search.
        MenuBarExtra("Greda", systemImage: "point.3.connected.trianglepath.dotted") {
            Text(client.status)
            Divider()
            Button("Reindex koel-app") { Task { await client.load() } }
            Divider()
            Button("Quit") { NSApplication.shared.terminate(nil) }
        }

        // The Connect-an-agent pane also lives in Settings (⌘,).
        Settings {
            ConnectView().frame(width: 760, height: 720)
        }
    }
}

/// Three-column NavigationSplitView: sidebar (projects) · content (the four-view
/// canvas) · inspector (selected symbol). View switcher + connection status live in
/// a unified translucent toolbar, matching svod-ui-macos.
struct ContentView: View {
    @EnvironmentObject var client: AdminClient
    @State private var mode: ViewMode
    @State private var picked: Position?
    @State private var showConnect: Bool
    @State private var columns: NavigationSplitViewVisibility = .all

    init() {
        // Env-driven initial state so each screenshot variant launches deterministically.
        let env = ProcessInfo.processInfo.environment
        _mode = State(initialValue: ViewMode(code: env["GREDA_VIEW"] ?? ""))
        _showConnect = State(initialValue: env["GREDA_CONNECT"] == "1")
    }

    var body: some View {
        NavigationSplitView(columnVisibility: $columns) {
            SidebarView(project: client.project)
                .navigationSplitViewColumnWidth(
                    min: Spacing.sidebarMinWidth, ideal: Spacing.sidebarWidth, max: 340)
        } detail: {
            content
                .inspector(isPresented: .constant(true)) {
                    InspectorView(
                        node: pickedNode,
                        position: picked,
                        callers: pickedNode.map { n in client.subgraph?.edges.filter { $0.dst == n.id }.count ?? 0 } ?? 0,
                        callees: pickedNode.map { n in client.subgraph?.edges.filter { $0.src == n.id }.count ?? 0 } ?? 0,
                        covered: picked.map { client.coveredIds.contains($0.id) } ?? false
                    )
                    .inspectorColumnWidth(min: Spacing.inspectorMinWidth, ideal: Spacing.inspectorWidth, max: 420)
                }
        }
        .navigationTitle("Greda")
        .toolbar { toolbarContent }
        .toolbarBackground(.regularMaterial, for: .windowToolbar)
        .background(ThemeColor.background)
        .preferredColorScheme(.dark)
        .animation(Motion.pane, value: mode)
        .onChange(of: client.positions.count) {
            // Preselect the root so the inspector shows a real symbol on launch.
            if picked == nil, let root = client.subgraph?.root_id {
                picked = client.positions.first { $0.id == root }
            }
        }
        .sheet(isPresented: $showConnect) {
            ConnectView().frame(width: 780, height: 760)
        }
    }

    @ToolbarContentBuilder private var toolbarContent: some ToolbarContent {
        ToolbarItem(placement: .principal) {
            Picker("View", selection: $mode) {
                ForEach(ViewMode.allCases) { Text($0.rawValue).tag($0) }
            }
            .pickerStyle(.segmented)
            .help("Call chain · Blast radius · Architecture · Routes")
            .fixedSize()
        }
        ToolbarItem(placement: .primaryAction) {
            StatusPill(client.subgraph == nil ? "Connecting…" : "Connected",
                       tone: client.subgraph == nil ? .warning : .success)
        }
        ToolbarItem(placement: .primaryAction) {
            Button { showConnect = true } label: {
                Label("Connect an agent", systemImage: "link.badge.plus")
            }
            .help("Connect an agent (ADR-0006)")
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
                            nodes: sg.nodes, onPick: { picked = $0 })
            case .blastRadius:
                GraphCanvas(positions: client.positions, edges: sg.edges, rootId: sg.root_id,
                            blast: true, coveredIds: client.coveredIds, nodes: sg.nodes,
                            onPick: { picked = $0 })
            case .architecture:
                ArchitectureView(nodes: sg.nodes)
            case .routes:
                RoutesView(nodes: sg.nodes, coveredIds: client.coveredIds)
            }
        } else {
            VStack(spacing: Spacing.md) {
                ProgressView()
                Text(client.status).font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(ThemeColor.background)
        }
    }
}
