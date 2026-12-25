import SwiftUI
import AppKit

// Offscreen snapshot renderer. `ImageRenderer` rasterises the REAL SwiftUI views
// to PNG with no window and no Screen-Recording permission — the reliable way to
// produce native screenshots headlessly. Driven by env:
//   GREDA_RENDER = all | callchain | blast | arch | routes | connect | resolve | syminfo
//                  ("syminfo" is a verification-only inspector preview, not part of "all")
//   GREDA_OUT    = output directory
//   GREDA_REPO   = repo root holding web/ + bench/results/ exports
//   GREDA_MODULE = for the overview: an open module, as "<path>=<file that `greda module` wrote>",
//                  with ">" between the levels of the path
//   GREDA_SELECT = module to select in the Overview, e.g. app/Http
//   GREDA_SCHEME = dark (default) | light — lets the light palette (Tokens.swift)
//                  be checked headlessly; ux-design.md requires both correct.
//
// The live app composes these same views in a NavigationSplitView; here they are
// composed in a fixed-size window frame so ImageRenderer has a concrete size.
@MainActor
enum RenderSnapshots {
    /// Renders and exits if GREDA_RENDER is set; returns false otherwise.
    static func runIfRequested() -> Bool {
        let env = ProcessInfo.processInfo.environment
        guard let which = env["GREDA_RENDER"] else { return false }
        let outDir = env["GREDA_OUT"] ?? NSTemporaryDirectory()
        let repo = URL(fileURLWithPath: env["GREDA_REPO"] ?? FileManager.default.currentDirectoryPath)
        let data = SnapshotData(repo: repo)
        let scheme: ColorScheme = env["GREDA_SCHEME"] == "light" ? .light : .dark

        let targets = which == "all"
            ? ["overview", "callchain", "blast", "arch", "routes", "connect"]
            : [which]
        for t in targets {
            let url = URL(fileURLWithPath: outDir).appendingPathComponent("s7-view-\(t).png")
            render(view: frame(for: t, data: data, scheme: scheme), to: url, scheme: scheme)
            FileHandle.standardError.write(Data("rendered \(url.path)\n".utf8))
        }
        return true
    }

    private static func render(view: some View, to url: URL, scheme: ColorScheme) {
        let renderer = ImageRenderer(content: view
            .environment(\.isSnapshot, true)
            .environment(\.colorScheme, scheme))
        renderer.scale = 2
        guard let img = renderer.nsImage,
              let tiff = img.tiffRepresentation,
              let rep = NSBitmapImageRep(data: tiff),
              let png = rep.representation(using: .png, properties: [:]) else { return }
        try? png.write(to: url)
    }

    @ViewBuilder
    private static func frame(for code: String, data: SnapshotData, scheme: ColorScheme) -> some View {
        if code == "connect" {
            ConnectView()
                .frame(width: 820, height: 860)
                .preferredColorScheme(scheme)
        } else if code == "resolve" {
            // The Phase-2 call chain AFTER an on-demand resolve: the "Resolve
            // types" bar + the disambiguation of a bare hub into real methods.
            WindowFrame(mode: .callChain, data: data, resolveDemo: true)
                .frame(width: 1280, height: 820)
                .preferredColorScheme(scheme)
        } else if code == "syminfo" {
            // Verification-only preview (not part of "all"): the inspector
            // alone with a hand-crafted SymbolInfo fixture, to check the
            // blame + co-change rows decode and render correctly without a
            // live `greda symbol-info` engine command in this worktree.
            InspectorSymbolInfoPreview(data: data)
                .frame(width: Spacing.inspectorWidth, height: 820)
                .preferredColorScheme(scheme)
        } else {
            WindowFrame(mode: ViewMode(code: code), data: data)
                .frame(width: 1280, height: 820)
                .preferredColorScheme(scheme)
        }
    }
}

/// Synchronously-loaded snapshot data (the render path can't await AdminClient).
@MainActor
struct SnapshotData {
    let subgraph: Subgraph?
    let positions: [Position]
    let coverage: Coverage?
    let moduleGraph: ModuleGraph?
    /// Static routes fixture (`s7-<project>-routes.json`, `{routes:[...]}`
    /// shaped like `greda routes`'s output) — absent for projects with no
    /// static routes, same honest-empty-state contract as the live app.
    let routes: [RouteEntry]
    let projectName: String

    init(repo: URL) {
        let web = repo.appendingPathComponent("web")
        let results = repo.appendingPathComponent("bench/results")
        let name = ProcessInfo.processInfo.environment["GREDA_PROJECT"] ?? "koel"
        projectName = name == "koel" ? "koel-app" : name
        subgraph = Self.load(web.appendingPathComponent("s7-\(name)-subgraph.json"))
        positions = Self.load(results.appendingPathComponent("s7-native-positions.json")) ?? []
        coverage = Self.load(web.appendingPathComponent("s7-\(name)-coverage.json"))
        moduleGraph = Self.load(web.appendingPathComponent("s7-\(name)-architecture.json"))
        let routesDoc: RoutesDoc? = Self.load(web.appendingPathComponent("s7-\(name)-routes.json"))
        routes = routesDoc?.routes ?? []
    }

    private static func load<T: Decodable>(_ url: URL) -> T? {
        guard let d = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(T.self, from: d)
    }

    var coveredIds: Set<Int> { Set((coverage?.nodes ?? []).filter { $0.covered }.map { $0.id }) }

    var project: Project? {
        guard let sg = subgraph else { return nil }
        return Project(name: projectName, nodeCount: sg.nodes.count,
                        lspFraction: sg.share(of: ["lsp", "runtime"]),
                        facadeFraction: sg.share(of: ["facade", "typed"]),
                        indexedAt: moduleGraph?.indexed_at)
    }
}

/// A fixed-size composition mirroring the live NavigationSplitView window: a
/// translucent toolbar, sidebar, the selected view, and the inspector.
private struct WindowFrame: View {
    let mode: ViewMode
    let data: SnapshotData
    /// Render the call chain as it looks after a scoped resolve (Phase-2 bar +
    /// disambiguation). Off for the normal view snapshots.
    var resolveDemo: Bool = false

    /// A representative `greda resolve` outcome for the resolve snapshot: a bare
    /// hub that disambiguated into several real methods (the `make` case).
    private var demoResolve: ScopedResolve? {
        guard resolveDemo, let root = rootNode?.qname else { return nil }
        let localName = root.components(separatedBy: "::").last?
            .components(separatedBy: "\\").last ?? root
        return ScopedResolve(
            symbol: root, local: localName, lsp_available: true,
            callers_examined: 7, callers_total: 7, sites_resolved: 5, promoted: 5, pruned: 5,
            resolved_targets: [
                ResolvedTarget(qname: "Illuminate\\Container\\Container::\(localName)", callers: 3),
                ResolvedTarget(qname: "Illuminate\\Support\\Facades\\Validator::\(localName)", callers: 2),
                ResolvedTarget(qname: "Illuminate\\Support\\Facades\\Hash::\(localName)", callers: 1),
                ResolvedTarget(qname: "Intervention\\Image\\Facades\\Image::\(localName)", callers: 1),
            ])
    }

    var body: some View {
        VStack(spacing: 0) {
            toolbar
            Divider()
            HStack(spacing: 0) {
                SidebarView(project: data.project).frame(width: Spacing.sidebarWidth)
                Divider()
                center.frame(width: centerSize.width, height: centerSize.height)
                Divider()
                InspectorView(
                    projectName: data.projectName,
                    selection: rootNode.map { SelectedSymbol(qname: $0.qname, file: $0.file, nodeId: $0.id) },
                    layer: rootPos?.layer,
                    callers: callers, callees: callees,
                    covered: rootPos.map { data.coveredIds.contains($0.id) })
                    .frame(width: Spacing.inspectorWidth)
            }
        }
        .background(ThemeColor.background)
    }

    private var toolbar: some View {
        HStack(spacing: Spacing.md) {
            Text("Greda").font(Typography.headline).foregroundStyle(ThemeColor.textPrimary)
            Spacer()
            segmented
            Spacer()
            StatusPill("Connected", tone: .success)
            Label("Connect an agent", systemImage: "link.badge.plus")
                .font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
        }
        .padding(.horizontal, Spacing.lg).padding(.vertical, Spacing.sm)
        .frame(height: 44)
        .background(.regularMaterial)
    }

    private var segmented: some View {
        HStack(spacing: 0) {
            ForEach(ViewMode.allCases) { m in
                Text(m.rawValue)
                    .font(Typography.callout)
                    .padding(.horizontal, Spacing.md).padding(.vertical, Spacing.xs)
                    .foregroundStyle(m == mode ? ThemeColor.textOnAccent : ThemeColor.textSecondary)
                    .background(m == mode ? ThemeColor.accent : Color.clear)
            }
        }
        .background(ThemeColor.surfaceHover, in: RoundedRectangle(cornerRadius: Radii.control))
        .overlay(RoundedRectangle(cornerRadius: Radii.control).strokeBorder(ThemeColor.borderSubtle, lineWidth: 1))
    }

    private var moduleFile: ([String], ModuleGraph)? {
        guard let parts = ProcessInfo.processInfo.environment["GREDA_MODULE"]?.split(separator: "="), parts.count == 2,
              let json = try? Data(contentsOf: URL(fileURLWithPath: String(parts[1]))),
              let graph = try? JSONDecoder().decode(ModuleGraph.self, from: json) else { return nil }
        return (parts[0].split(separator: ">").map(String.init), graph)
    }

    // Window 1280×820: content height = 820 − 44 toolbar − 1 divider; center width =
    // 1280 − 260 sidebar − 300 inspector − 2 dividers.
    private var centerSize: CGSize { CGSize(width: 718, height: 775) }

    @ViewBuilder private var center: some View {
        switch mode {
        case .overview where moduleFile != nil:
            if let (path, graph) = moduleFile {
                OverviewView(graph: graph, onOpenModule: { _, _ in },
                             selectedModuleId: graph.modules.first {
                                 $0.name == ProcessInfo.processInfo.environment["GREDA_SELECT"]
                             }?.id,
                             path: path, onOpenPath: { _ in }, snapshotSize: centerSize)
            }
        case .overview:
            OverviewView(graph: data.moduleGraph ?? ModuleGraph(modules: [], edges: [], overflow: 0, communities: nil, community_count: nil, indexed_at: nil),
                         selectedModuleId: data.moduleGraph?.modules.first {
                             $0.name == ProcessInfo.processInfo.environment["GREDA_SELECT"]
                         }?.id,
                         snapshotSize: centerSize)
        case .architecture:
            ArchitectureView(graph: data.moduleGraph)
        case .routes:
            // Non-nil onSelect so the snapshot shows the clickable handler style
            // (accent) — the live app wires this to re-root the call chain.
            RoutesView(projectName: data.projectName, routes: data.routes, onSelect: { _ in })
        case .callChain:
            if let sg = data.subgraph {
                GraphCanvas(positions: data.positions, edges: sg.edges, rootId: sg.root_id,
                            nodes: sg.nodes,
                            resolveResult: demoResolve,
                            onResolve: resolveDemo ? {} : nil,
                            snapshotSize: centerSize)
            } else { Text("no data").foregroundStyle(ThemeColor.textTertiary) }
        case .blastRadius:
            if let sg = data.subgraph {
                GraphCanvas(positions: data.positions, edges: sg.edges, rootId: sg.root_id,
                            blast: true, coveredIds: data.coveredIds, nodes: sg.nodes,
                            snapshotSize: centerSize)
            } else { Text("no data").foregroundStyle(ThemeColor.textTertiary) }
        }
    }

    private var rootPos: Position? {
        guard let root = data.subgraph?.root_id else { return nil }
        return data.positions.first { $0.id == root }
    }
    private var rootNode: SubgraphNode? {
        guard let root = data.subgraph?.root_id else { return nil }
        return data.subgraph?.nodes.first { $0.id == root }
    }
    private var callers: Int {
        guard let n = rootNode else { return 0 }
        return data.subgraph?.edges.filter { $0.dst == n.id }.count ?? 0
    }
    private var callees: Int {
        guard let n = rootNode else { return 0 }
        return data.subgraph?.edges.filter { $0.src == n.id }.count ?? 0
    }
}

/// Verification-only: decodes a hand-crafted, contract-shaped JSON doc (the
/// exact shape `greda symbol-info --json` promises — see the S9 contract in
/// docs/ux-design.md) through the real `SymbolInfo` `Decodable` conformance,
/// then renders `InspectorView` with it — since the engine command doesn't
/// exist in this worktree, this is how the decode + render path gets checked
/// end-to-end (GREDA_RENDER=syminfo).
private struct InspectorSymbolInfoPreview: View {
    let data: SnapshotData

    private static let fixtureJSON = """
    {
      "qname": "App\\\\Http\\\\Controllers\\\\SongController::store",
      "file": "app/Http/Controllers/SongController.php",
      "blame": {
        "author": "Jane Doe",
        "date": "2026-05-12T10:04:00Z",
        "relative": "2 months ago",
        "commit": "a1b2c3d4e5f6"
      },
      "cochange": [
        { "file": "app/Http/Requests/SongRequest.php", "together": 12, "pct": 80 },
        { "file": "resources/js/stores/songStore.ts", "together": 9, "pct": 60 },
        { "file": "tests/Feature/SongControllerTest.php", "together": 7, "pct": 47 }
      ]
    }
    """

    private var decoded: SymbolInfo? {
        try? JSONDecoder().decode(SymbolInfo.self, from: Data(Self.fixtureJSON.utf8))
    }

    private var selection: SelectedSymbol? {
        guard let s = decoded else { return nil }
        return SelectedSymbol(qname: s.qname, file: s.file, nodeId: rootPos?.id)
    }

    private var rootPos: Position? {
        guard let root = data.subgraph?.root_id else { return nil }
        return data.positions.first { $0.id == root }
    }

    var body: some View {
        InspectorView(
            projectName: data.projectName,
            selection: selection,
            layer: rootPos?.layer,
            callers: 4, callees: 2,
            covered: true,
            symbolInfo: decoded)
        .background(ThemeColor.background)
    }
}
