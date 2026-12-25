import SwiftUI
import AppKit

// greda-ui-macos entrypoint. A regular windowed Mac app (Dock icon + app menu),
// NavigationSplitView main window, in the fleet visual language shared with
// svod-ui-macos. The app talks to greda-engine over the loopback admin API and
// RENDERS the layout the engine computed — it never computes layout itself
// (ADR-0007, docs/ux-design.md).

/// Forces a normal Dock presence. Run as a bare SwiftPM binary (no .app bundle),
/// the process would otherwise default to a menu-bar *accessory* — no Dock icon,
/// the window only reachable by hiding everything else. `.regular` gives it a
/// Dock icon and app menu; `activate` brings its window to the front on launch.
final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }
    // Quitting when the last window closes matches a normal windowed app.
    func applicationShouldTerminateAfterLastWindowClosed(_ app: NSApplication) -> Bool { true }
}

@main
struct GredaApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var client: AdminClient

    init() {
        // Headless snapshot mode (GREDA_RENDER): rasterise the views to PNG and exit
        // before any window is created. TCC-free native screenshots.
        if RenderSnapshots.runIfRequested() { exit(0) }

        let repo = ProcessInfo.processInfo.environment["GREDA_REPO"]
            .map { URL(fileURLWithPath: $0) }
        _client = StateObject(wrappedValue: AdminClient(repoRoot: repo))
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environmentObject(client)
                .task { await client.load() }
                .frame(minWidth: 900, idealWidth: 1280, maxWidth: .infinity,
                       minHeight: 600, idealHeight: 820, maxHeight: .infinity)
                .background(ThemeColor.background)
        }
        .windowResizability(.contentMinSize)
        .commands { UpdateCommands() }

        // The Connect-an-agent pane also lives in Settings (⌘,).
        Settings {
            ConnectView().frame(width: 760, height: 720)
        }
    }
}

/// Three-column NavigationSplitView: sidebar (projects + search) · content (the
/// four-view canvas) · inspector (selected symbol). View switcher + connection
/// status live in a unified translucent toolbar, matching svod-ui-macos.
///
/// Navigation (Task #1/#2/#3): `selected` is the single source of truth for the
/// inspector — set by a canvas node tap, a bucket member tap, or a search hit.
/// Re-rooting (`client.loadSymbol`) changes `client.subgraph.root_id`, which the
/// `onChange` below turns into a fresh selection of the new root, so walking
/// the call graph (pick → focus → see its callers → pick → focus…) always
/// leaves the inspector showing a real, populated symbol.
struct ContentView: View {
    @EnvironmentObject var client: AdminClient
    @State private var mode: ViewMode
    @State private var selected: SelectedSymbol?
    @State private var selectedModuleId: Int?
    /// The selected card inside an open module.
    @State private var selectedItemId: Int?
    @State private var traceCounts: (callers: Int, callees: Int)?
    @State private var isLoadingTrace = false
    @State private var showConnect: Bool
    @State private var columns: NavigationSplitViewVisibility = .all
    /// "From working diff" toggle (contract item 2). Falls back to the
    /// per-symbol blast automatically when there's no live repo / no diff —
    /// `loadBlastDiff()` leaves `client.blastDiff` nil in that case, so this
    /// never flips to the diff list with nothing to show.
    @State private var showBlastDiff = false

    init() {
        // Env-driven initial state so each screenshot variant launches
        // deterministically. Live app (no env) lands on Overview — the
        // "project from above" the user opens the app to see.
        let env = ProcessInfo.processInfo.environment
        let v = env["GREDA_VIEW"]
        _mode = State(initialValue: v.map { ViewMode(code: $0) } ?? .overview)
        _showConnect = State(initialValue: env["GREDA_CONNECT"] == "1")
    }

    /// Open a module / route / node's symbol: re-root the call chain there and
    /// switch to the call-chain view so the drill-down is visible immediately.
    private func openInCallChain(_ qname: String, id: Int? = nil) {
        mode = .callChain
        Task { await client.loadSymbol(qname, id: id) }
    }

    var body: some View {
        NavigationSplitView(columnVisibility: $columns) {
            SidebarView(project: client.project, onFocus: { qname in Task { await client.loadSymbol(qname) } })
                .navigationSplitViewColumnWidth(
                    min: Spacing.sidebarMinWidth, ideal: Spacing.sidebarWidth, max: 340)
        } detail: {
            content
                .inspector(isPresented: .constant(true)) {
                    InspectorView(
                        projectName: client.currentProjectName,
                        selection: selected,
                        layer: selectedPosition?.layer,
                        callers: inspectorCallers,
                        callees: inspectorCallees,
                        covered: inspectorCovered,
                        isLoadingMetrics: isLoadingTrace,
                        symbolInfo: client.symbolInfo,
                        onFocus: selected.map { s in { Task { await client.loadSymbol(s.id, id: s.nodeId) } } }
                    )
                    .inspectorColumnWidth(min: Spacing.inspectorMinWidth, ideal: Spacing.inspectorWidth, max: 420)
                }
        }
        .navigationTitle("Greda")
        .toolbar { toolbarContent }
        .toolbarBackground(.regularMaterial, for: .windowToolbar)
        .background(ThemeColor.background)
        // No forced .preferredColorScheme here: ThemeColor's tokens (Tokens.swift)
        // already define correct light AND dark values for every surface/text/
        // accent color, and ux-design.md requires both correct "on day one, not
        // as a later patch". Forcing .dark made the light palette unreachable in
        // the shipped app — this lets the window follow the system appearance.
        .animation(Motion.pane, value: mode)
        .onChange(of: client.currentProjectName) { selectedModuleId = nil }
        .onChange(of: client.modulePath) { selectedItemId = nil }
        .onChange(of: client.subgraph?.root_id) { _, newRootId in
            // Every fresh load (initial fixture, "View" a project, or a re-root
            // via focus/search) selects the new root — the inspector always
            // shows a real, populated symbol, never "Select a node" after a
            // navigation the user just performed.
            guard let newRootId, let node = client.subgraph?.nodes.first(where: { $0.id == newRootId }) else { return }
            selected = SelectedSymbol(qname: node.qname, file: node.file, nodeId: newRootId)
            // Auto-resolve this symbol's neighbourhood once, so the callers/callees
            // sharpen from syntactic to type-exact without a manual click (the
            // guard skips the initial load + already-resolved roots — no loop).
            Task { await client.maybeAutoResolve(node.qname) }
        }
        .task(id: selected?.id) {
            guard let s = selected, s.nodeId == nil else {
                traceCounts = nil
                return
            }
            isLoadingTrace = true
            traceCounts = await client.traceCounts(for: s.id)
            isLoadingTrace = false
        }
        // Blame + co-change (docs/ux-design.md inspector): any selected symbol
        // with a defining file, real node or unfocused bucket member alike —
        // cleared when nothing's selected or the selection has no file.
        .task(id: selected?.id) {
            guard let s = selected, s.file != nil, client.currentDbPath != nil else {
                client.symbolInfo = nil
                return
            }
            await client.loadSymbolInfo(s.id)
        }
        .sheet(isPresented: $showConnect) {
            ConnectView().frame(width: 780, height: 760)
        }
    }

    @ToolbarContentBuilder private var toolbarContent: some ToolbarContent {
        ToolbarItem(placement: .navigation) {
            if !client.breadcrumb.isEmpty {
                Button {
                    Task { await client.goBack() }
                } label: {
                    Label("Back", systemImage: "chevron.left")
                }
                .help("Back to \(client.breadcrumb.last?.qname ?? "previous symbol")")
            }
        }
        ToolbarItem(placement: .principal) {
            Picker("View", selection: $mode) {
                ForEach(ViewMode.allCases) { Text($0.rawValue).tag($0) }
            }
            .pickerStyle(.segmented)
            .help("Call chain · Blast radius · Architecture · Routes")
            .fixedSize()
        }
        ToolbarItem(placement: .primaryAction) {
            Toggle(isOn: Binding(get: { client.autoResolve }, set: { client.autoResolve = $0 })) {
                Label(client.isResolving ? "Resolving…" : "Auto-resolve", systemImage: "wand.and.stars")
            }
            .toggleStyle(.button)
            .help("Automatically resolve a symbol's types the first time you open it — the graph sharpens as you explore. Turn off for instant (syntactic-only) navigation.")
        }
        ToolbarItem(placement: .primaryAction) {
            StatusPill(client.subgraph != nil ? "Connected" : client.isLoading ? "Loading…" : "No project",
                       tone: client.subgraph == nil ? .warning : .success)
        }
        ToolbarItem(placement: .primaryAction) {
            Button { showConnect = true } label: {
                Label("Connect an agent", systemImage: "link.badge.plus")
            }
            .help("Connect an agent (ADR-0006)")
        }
    }

    private var selectedPosition: Position? {
        guard let id = selected?.nodeId else { return nil }
        return client.positions.first { $0.id == id }
    }

    private var selectedNode: SubgraphNode? {
        guard let id = selected?.nodeId else { return nil }
        return client.subgraph?.nodes.first { $0.id == id }
    }

    /// Real node → computed straight from the loaded subgraph's edges.
    /// Unfocused bucket member → whatever `greda trace` returned (nil while
    /// loading), never a fabricated 0.
    private var inspectorCallers: Int? {
        if let n = selectedNode { return client.subgraph?.edges.filter { $0.dst == n.id }.count ?? 0 }
        return traceCounts?.callers
    }
    private var inspectorCallees: Int? {
        if let n = selectedNode { return client.subgraph?.edges.filter { $0.src == n.id }.count ?? 0 }
        return traceCounts?.callees
    }
    /// Coverage is only known for nodes actually in the loaded subgraph (the
    /// engine's coverage sidecar is id-keyed); nil (not false) for an
    /// unfocused member — "unknown" is honest, "no coverage" is not.
    private var inspectorCovered: Bool? {
        guard let id = selected?.nodeId else { return nil }
        return client.coveredIds.contains(id)
    }

    @ViewBuilder private var content: some View {
        if client.subgraph == nil && client.moduleGraph == nil && !client.isLoading {
            emptyView
        } else if mode == .overview {
            OverviewView(
                graph: (client.modulePath.isEmpty ? client.moduleGraph : client.inside)
                    ?? ModuleGraph(modules: [], edges: [], overflow: 0, communities: nil, community_count: nil, indexed_at: nil),
                onOpenModule: { entry, id in openInCallChain(entry, id: id) },
                onSelectModule: { m in
                    if client.modulePath.isEmpty { selectedModuleId = m?.id } else { selectedItemId = m?.id }
                },
                selectedModuleId: client.modulePath.isEmpty ? selectedModuleId : selectedItemId,
                path: client.modulePath,
                isLoading: !client.modulePath.isEmpty && client.inside == nil,
                failedModule: client.failedModule,
                onOpenPath: client.currentDbPath == nil ? nil : { path in
                    Task { await client.openModule(path) }
                })
        } else if mode == .architecture {
            ArchitectureView(
                graph: client.moduleGraph,
                onOpenModule: { entry, id in openInCallChain(entry, id: id) },
                onSelectModule: { m in selectedModuleId = m.id },
                selectedModuleId: selectedModuleId)
        } else if mode == .routes {
            RoutesView(projectName: client.currentProjectName, routes: client.routes,
                       onSelect: client.currentDbPath != nil ? { q in openInCallChain(q) } : nil)
        } else if mode == .blastRadius {
            blastRadiusContent
        } else if let sg = client.subgraph {
            GraphCanvas(positions: client.positions, edges: sg.edges, rootId: sg.root_id,
                        nodes: sg.nodes,
                        onPick: { pos in select(nodeId: pos.id) },
                        onSelectMember: { qname, file in
                            selected = SelectedSymbol(qname: qname, file: file, nodeId: nil)
                        },
                        onFocusRoot: { symbol, id in Task { await client.loadSymbol(symbol, id: id) } },
                        selectedSymbol: selected?.id,
                        isResolving: client.isResolving,
                        resolveResult: client.lastResolve,
                        // On-demand scoped LSP resolution of the current root — only
                        // offered when there's a live db + repo to resolve against.
                        onResolve: client.currentDbPath != nil
                            ? { if let q = client.subgraph?.root { Task { await client.resolveSymbol(q) } } }
                            : nil)
        } else {
            loadingView
        }
    }

    /// First launch, or no tracked project has a graph.
    private var emptyView: some View {
        VStack(spacing: Spacing.md) {
            Image(systemName: "point.3.connected.trianglepath.dotted")
                .font(.system(size: 40)).foregroundStyle(ThemeColor.textSecondary)
            Text("Add a repository to see its call graph")
                .font(Typography.callout).foregroundStyle(ThemeColor.textPrimary)
            Button("Choose repository…") { client.chooseAndIndexNewProject() }
                .buttonStyle(.borderedProminent)
            if case .running(let detail)? = client.indexedProjects.last?.jobState {
                ProgressView(detail).controlSize(.small)
            } else if case .failed(let why)? = client.indexedProjects.last?.jobState {
                Text(why).font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
                    .multilineTextAlignment(.center).frame(maxWidth: 480)
            } else if !client.status.isEmpty {
                Text(client.status).font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ThemeColor.background)
    }

    private var loadingView: some View {
        VStack(spacing: Spacing.md) {
            ProgressView()
            Text(client.status).font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ThemeColor.background)
    }

    /// Blast radius: the "From working diff" list (contract item 2) when toggled
    /// on and loaded, else the existing per-symbol blast (`GraphCanvas`, `blast:
    /// true`) rooted at the selected node. Toggling on with no live repo, or a
    /// clean working tree, leaves `client.blastDiff` nil — `showBlastDiff` never
    /// flips, so this silently stays on the per-symbol view (the documented
    /// fallback).
    @ViewBuilder private var blastRadiusContent: some View {
        VStack(spacing: 0) {
            blastDiffToggleBar
            if showBlastDiff, let diff = client.blastDiff {
                BlastDiffListView(diff: diff, onFocusRoot: { qname in Task { await client.loadSymbol(qname) } })
            } else if let sg = client.subgraph {
                GraphCanvas(positions: client.positions, edges: sg.edges, rootId: sg.root_id,
                            blast: true, coveredIds: client.coveredIds, nodes: sg.nodes,
                            onPick: { pos in select(nodeId: pos.id) },
                            onSelectMember: { qname, file in
                                selected = SelectedSymbol(qname: qname, file: file, nodeId: nil)
                            },
                            onFocusRoot: { symbol, id in Task { await client.loadSymbol(symbol, id: id) } },
                            selectedSymbol: selected?.id,
                            isResolving: client.isResolving,
                            resolveResult: client.lastResolve,
                            onResolve: client.currentDbPath != nil
                                ? { if let q = client.subgraph?.root { Task { await client.resolveSymbol(q) } } }
                                : nil)
            } else {
                loadingView
            }
        }
    }

    private var blastDiffToggleBar: some View {
        HStack(spacing: Spacing.sm) {
            Button {
                if showBlastDiff {
                    showBlastDiff = false
                } else {
                    Task {
                        await client.loadBlastDiff()
                        if client.blastDiff != nil { showBlastDiff = true }
                    }
                }
            } label: {
                HStack(spacing: Spacing.xxs) {
                    if client.isLoadingBlastDiff {
                        ProgressView().controlSize(.small)
                    } else {
                        Image(systemName: showBlastDiff ? "arrow.uturn.left" : "arrow.triangle.branch")
                    }
                    Text(showBlastDiff ? "Per-symbol blast" : "From working diff")
                }
            }
            .buttonStyle(.bordered).controlSize(.small)
            .disabled(client.isLoadingBlastDiff)
            .help("Blast radius of the current git working diff vs HEAD (`greda blast-radius`)")
            Spacer()
        }
        .padding(.horizontal, Spacing.lg).padding(.top, Spacing.sm)
    }

    private func select(nodeId: Int) {
        guard let node = client.subgraph?.nodes.first(where: { $0.id == nodeId }) else { return }
        selected = SelectedSymbol(qname: node.qname, file: node.file, nodeId: nodeId)
    }
}
