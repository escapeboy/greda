import SwiftUI

// The Overview view: the whole project "from above" as a force-directed graph of
// MODULES (directory-prefix modules from `ui-export --architecture`), not the
// thousands of individual symbols a competitor renders as an unreadable glowing
// sphere. Dozens of nodes → legible. Node size = symbol count, edge width =
// cross-module call weight, colour = top-level group. Clicking a module re-roots
// the call-chain at its representative symbol (`entry`), so "from above" drills
// straight down into the call graph.
//
// Layout is a DETERMINISTIC client-side Fruchterman-Reingold pass (seeded circle
// init, fixed iteration count, no RNG/clock) — reproducible so screenshots are
// stable. This is a distinct, exploratory view: it does NOT feed the S7
// native/wasm parity gate, which covers only the call-chain Sugiyama layout.

/// One laid-out module node (module + screen position from the force pass).
private struct PlacedModule: Identifiable {
    let module: ModuleNode
    var x: Double
    var y: Double
    var id: Int { module.id }
}

/// Colour groups by the module's top-level directory — the at-a-glance "what
/// kind of code is this" channel (app vs tests vs frontend vs data).
enum ModuleGroup: String, CaseIterable, Identifiable {
    case app, tests, resources, database, external, other
    var id: String { rawValue }

    static func of(_ name: String) -> ModuleGroup {
        if name == "(external)" { return .external }
        let head = name.split(separator: "/").first.map(String.init)?.lowercased() ?? ""
        switch head {
        case "app", "src", "lib": return .app
        case "tests", "test", "spec", "cypress": return .tests
        case "resources", "public", "assets", "frontend": return .resources
        case "database", "db", "migrations": return .database
        default: return .other
        }
    }

    var color: Color {
        switch self {
        case .app: return ThemeColor.accent
        case .tests: return ThemeColor.warning
        // Adaptive (dark/light) like the other group colours — not a raw sRGB
        // that would stay dark-tuned in light mode.
        case .resources: return ThemeColor.groupResources
        case .database: return ThemeColor.success
        case .external: return ThemeColor.textTertiary
        case .other: return ThemeColor.groupOther
        }
    }

    var label: String {
        switch self {
        case .app: return "app / source"
        case .tests: return "tests"
        case .resources: return "frontend / assets"
        case .database: return "database"
        case .external: return "external / unresolved"
        case .other: return "other"
        }
    }
}

/// Distinct, deterministic colors for the top communities (a golden-angle hue
/// rotation so adjacent ids look different). Community coloring is the "real
/// subsystem" channel; modules outside the top-K communities get a neutral gray.
func communityColor(_ rank: Int) -> Color {
    let hue = (Double(rank) * 0.61803398875).truncatingRemainder(dividingBy: 1.0)
    return Color(hue: hue, saturation: 0.55, brightness: 0.80)
}

/// Deterministic module layout. Pure function of the (nodes, edges, size) input
/// — same input → same output, so the Canvas and the offscreen snapshot agree.
///
/// Two-part: the CONNECTED component (modules with ≥1 shown cross-module call)
/// gets a Fruchterman-Reingold pass then a fit-to-bounds so it fills the main
/// area; ISOLATED modules (no intra-project calls — common on a syntactic-only
/// index, where most edges escape to the filtered-out `(external)`) are parked
/// in a tidy grid tray along the bottom instead of being flung to the corners.
enum ForceLayout {
    /// Item 1 of the x,y wire contract: when the engine supplied a position for
    /// every module being shown, render THOSE coordinates — fit to the view via
    /// bbox, same treatment `GraphCanvas.canvas(size:)` gives the Sugiyama call-
    /// chain layout — instead of running the Swift force pass. "One
    /// implementation, two renderers" (docs/ux-design.md). Callers check
    /// `hasEngineCoords` first; this assumes every node's x/y is non-nil.
    fileprivate static func fitEngineCoords(nodes: [ModuleNode], width: Double, height: Double) -> [PlacedModule] {
        guard !nodes.isEmpty else { return [] }
        guard nodes.count > 1 else {
            return [PlacedModule(module: nodes[0], x: width / 2, y: height / 2)]
        }
        let xs = nodes.compactMap { $0.x }
        let ys = nodes.compactMap { $0.y }
        let minX = xs.min() ?? 0, maxX = xs.max() ?? 0
        let minY = ys.min() ?? 0, maxY = ys.max() ?? 0
        let w = max(maxX - minX, 1), h = max(maxY - minY, 1)
        let pad = 52.0
        let s = min((width - pad * 2) / w, (height - pad * 2) / h)
        let ox = (width - w * s) / 2 - minX * s
        let oy = (height - h * s) / 2 - minY * s
        return nodes.map { PlacedModule(module: $0, x: ($0.x ?? 0) * s + ox, y: ($0.y ?? 0) * s + oy) }
    }

    fileprivate static func compute(nodes: [ModuleNode], edges: [ModuleEdge],
                                    width: Double, height: Double) -> [PlacedModule] {
        guard !nodes.isEmpty else { return [] }
        // Force-lay-out exactly the nodes given, over the full rect. With edges
        // present this settles into the dependency graph; with no edges it is a
        // repulsion-only even spread (the "module composition" bubble cloud).
        // Edgeless-vs-connected partitioning is the caller's concern (OverviewView
        // parks truly-isolated modules in a footer), not this layout's.
        return layoutForce(nodes, edges: edges,
                           rect: CGRect(x: 0, y: 0, width: width, height: height))
    }

    /// Deterministic packed grid — used for the edgeless "module composition"
    /// case, where a force sim would just settle into a hollow ring. Sorted by
    /// symbol count (largest first), cells sized for a roughly-square aspect so
    /// the bubbles fill the whole area instead of ringing its edge.
    fileprivate static func grid(nodes: [ModuleNode], width: Double, height: Double) -> [PlacedModule] {
        let sorted = nodes.sorted { $0.symbols != $1.symbols ? $0.symbols > $1.symbols : $0.name < $1.name }
        let n = sorted.count
        guard n > 0 else { return [] }
        let cols = max(1, Int((Double(n) * width / max(height, 1)).squareRoot().rounded()))
        let rows = Int((Double(n) / Double(cols)).rounded(.up))
        let cellW = width / Double(cols)
        let cellH = height / Double(max(rows, 1))
        return sorted.enumerated().map { i, m in
            let r = i / cols, c = i % cols
            return PlacedModule(module: m,
                                x: (Double(c) + 0.5) * cellW,
                                y: (Double(r) + 0.5) * cellH)
        }
    }

    private static func layoutForce(_ nodes: [ModuleNode], edges: [ModuleEdge],
                                    rect: CGRect) -> [PlacedModule] {
        let n = nodes.count
        guard n > 0 else { return [] }
        guard n > 1 else { return [PlacedModule(module: nodes[0], x: rect.midX, y: rect.midY)] }
        let indexOf = Dictionary(uniqueKeysWithValues: nodes.enumerated().map { ($0.element.id, $0.offset) })
        let k = sqrt((rect.width * rect.height) / Double(n))

        // Seeded circular init — deterministic, no RNG.
        var px = [Double](repeating: 0, count: n)
        var py = [Double](repeating: 0, count: n)
        for i in 0..<n {
            let a = 2 * Double.pi * Double(i) / Double(n)
            px[i] = cos(a) * k * 2
            py[i] = sin(a) * k * 2
        }
        let links: [(Int, Int, Double)] = edges.compactMap { e in
            guard let a = indexOf[e.from], let b = indexOf[e.to], a != b else { return nil }
            return (a, b, log(Double(e.weight) + 1))
        }

        let iterations = 320
        var temp = k
        let cooling = temp / Double(iterations + 1)
        for _ in 0..<iterations {
            var dx = [Double](repeating: 0, count: n)
            var dy = [Double](repeating: 0, count: n)
            for i in 0..<n {
                for j in (i + 1)..<n {
                    var ox = px[i] - px[j]
                    var oy = py[i] - py[j]
                    var dist = sqrt(ox * ox + oy * oy)
                    if dist < 0.01 { ox = 0.01 * Double(i + 1); oy = 0.01; dist = 0.02 }
                    let force = (k * k) / dist
                    let ux = ox / dist, uy = oy / dist
                    dx[i] += ux * force; dy[i] += uy * force
                    dx[j] -= ux * force; dy[j] -= uy * force
                }
            }
            for (a, b, w) in links {
                let ox = px[a] - px[b]
                let oy = py[a] - py[b]
                var dist = sqrt(ox * ox + oy * oy)
                if dist < 0.01 { dist = 0.01 }
                let force = (dist * dist) / k * (0.6 + 0.4 * w)
                let ux = ox / dist, uy = oy / dist
                dx[a] -= ux * force; dy[a] -= uy * force
                dx[b] += ux * force; dy[b] += uy * force
            }
            for i in 0..<n {
                let d = sqrt(dx[i] * dx[i] + dy[i] * dy[i])
                if d > 0.01 {
                    let cap = min(d, temp)
                    px[i] += dx[i] / d * cap
                    py[i] += dy[i] / d * cap
                }
            }
            temp -= cooling
        }

        // Fit-to-bounds: scale + translate the settled cloud so it fills `rect`
        // with padding — independent of where the free sim drifted.
        let pad = 52.0
        let minX = px.min()!, maxX = px.max()!, minY = py.min()!, maxY = py.max()!
        let w = max(maxX - minX, 1), h = max(maxY - minY, 1)
        let s = min((rect.width - pad * 2) / w, (rect.height - pad * 2) / h)
        let ox = rect.minX + (rect.width - w * s) / 2 - minX * s
        let oy = rect.minY + (rect.height - h * s) / 2 - minY * s
        return nodes.enumerated().map {
            PlacedModule(module: $0.element, x: px[$0.offset] * s + ox, y: py[$0.offset] * s + oy)
        }
    }
}

struct OverviewView: View {
    let graph: ModuleGraph
    /// Re-root the call-chain at a module's representative symbol.
    var onOpenModule: ((_ entry: String) -> Void)? = nil
    /// Select a module (populate the inspector) without re-rooting.
    var onSelectModule: ((ModuleNode) -> Void)? = nil
    var selectedModuleId: Int? = nil
    var snapshotSize: CGSize? = nil

    @Environment(\.isSnapshot) private var isSnapshot
    @State private var enabled: Set<ModuleGroup> = Set(ModuleGroup.allCases).subtracting([.external])
    @State private var scale: CGFloat = 1
    @State private var offset: CGSize = .zero
    @State private var dragBase: CGSize = .zero

    /// Modules passing the group filter (external hidden by default — it can't
    /// dominate the layout, and on a syntactic-only index it's mostly noise).
    private var shownModules: [ModuleNode] {
        graph.modules.filter { enabled.contains(ModuleGroup.of($0.name)) }
    }
    private var shownIds: Set<Int> { Set(shownModules.map { $0.id }) }
    private var shownEdges: [ModuleEdge] {
        graph.edges.filter { shownIds.contains($0.from) && shownIds.contains($0.to) }
    }

    /// Only modules with at least one shown cross-module call go on the canvas —
    /// edgeless modules were just decorative dots. They move to a one-line
    /// footer instead.
    private var connectedModules: [ModuleNode] {
        var deg: [Int: Int] = [:]
        for e in shownEdges { deg[e.from, default: 0] += 1; deg[e.to, default: 0] += 1 }
        return shownModules.filter { (deg[$0.id] ?? 0) > 0 }
    }
    private var isolatedModules: [ModuleNode] {
        var deg: [Int: Int] = [:]
        for e in shownEdges { deg[e.from, default: 0] += 1; deg[e.to, default: 0] += 1 }
        return shownModules.filter { (deg[$0.id] ?? 0) == 0 }
    }

    /// The top-K communities (by size) worth coloring distinctly, as
    /// community-id → rank. Real subsystems (Louvain). Empty when the graph has
    /// no meaningful communities (unresolved/edgeless), so nodes fall back to
    /// group coloring.
    private static let maxLegendCommunities = 8
    private var majorCommunities: [CommunityInfo] {
        guard (graph.community_count ?? 0) >= 2, let cs = graph.communities else { return [] }
        // Only communities that actually own a shown module, top-K by size.
        let owned = Set(shownModules.compactMap { $0.community })
        return Array(cs.filter { owned.contains($0.id) }.prefix(Self.maxLegendCommunities))
    }
    private var communityRank: [Int: Int] {
        Dictionary(uniqueKeysWithValues: majorCommunities.enumerated().map { ($0.element.id, $0.offset) })
    }
    private var colorByCommunity: Bool { !majorCommunities.isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            Divider()
            if isSnapshot, let sz = snapshotSize {
                graphBody(size: CGSize(width: sz.width, height: sz.height - 92 - footerHeight))
            } else {
                GeometryReader { geo in
                    graphBody(size: geo.size)
                        .gesture(DragGesture()
                            .onChanged { v in offset = CGSize(width: dragBase.width + v.translation.width,
                                                              height: dragBase.height + v.translation.height) }
                            .onEnded { _ in dragBase = offset })
                        .gesture(MagnificationGesture().onChanged { scale = max(0.4, min($0, 3)) })
                }
            }
            if showFooter {
                Divider()
                isolatedFooter
            }
        }
        .background(ThemeColor.background)
    }

    // The footer (edgeless modules parked out of the way) only makes sense when
    // there IS a connected graph to park them beside. When NOTHING has
    // cross-module edges (a fully-syntactic index → 0% resolved), every module
    // goes on the canvas as a bubble instead, so there is nothing to park.
    private var showFooter: Bool { !isolatedModules.isEmpty && !connectedModules.isEmpty }
    private var footerHeight: CGFloat { showFooter ? 34 : 0 }

    /// One compact line for the edgeless modules — present for honesty (they ARE
    /// project modules), out of the way because they carry no dependency signal
    /// on this index. LSP resolution pulls most of them onto the canvas.
    private var isolatedFooter: some View {
        let names = isolatedModules.map { $0.name.split(separator: "/").last.map(String.init) ?? $0.name }
        let shown = names.prefix(8).joined(separator: ", ")
        let more = names.count > 8 ? " +\(names.count - 8)" : ""
        return Text("\(isolatedModules.count) modules with no cross-project calls: \(shown)\(more)")
            .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
            .lineLimit(1).truncationMode(.tail)
            .padding(.horizontal, Spacing.lg).padding(.vertical, Spacing.sm)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            HStack {
                let title = colorByCommunity
                    ? "Overview — \(graph.community_count ?? 0) communities · \(graph.modules.count) modules"
                    : "Overview — \(graph.modules.count) modules"
                SectionLabel(title, systemImage: "circle.hexagongrid")
                Spacer()
                Text(resolutionLine).font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
            }
            if colorByCommunity {
                communityLegend           // colored by real subsystem (Louvain)
            } else {
                groupChips                // faceted directory-group filter
            }
        }
        .padding(.horizontal, Spacing.lg).padding(.vertical, Spacing.sm)
    }

    /// Legend of the top communities — each a color swatch + its god-node label
    /// ("the concept everything in this subsystem flows through").
    private var communityLegend: some View {
        HStack(spacing: Spacing.sm) {
            Text("Subsystems:").font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
            ForEach(Array(majorCommunities.enumerated()), id: \.element.id) { rank, c in
                HStack(spacing: 4) {
                    Circle().fill(communityColor(rank)).frame(width: 7, height: 7)
                    Text(c.label).font(Typography.caption2).foregroundStyle(ThemeColor.textSecondary)
                        .lineLimit(1)
                }
            }
        }
    }

    private var groupChips: some View {
        HStack(spacing: Spacing.xs) {
            ForEach(ModuleGroup.allCases) { g in
                let on = enabled.contains(g)
                Button {
                    if on { enabled.remove(g) } else { enabled.insert(g) }
                } label: {
                    HStack(spacing: 4) {
                        Circle().fill(g.color).frame(width: 7, height: 7)
                        Text(g.label).font(Typography.caption2)
                    }
                    .padding(.horizontal, Spacing.sm).padding(.vertical, 3)
                    .background(on ? ThemeColor.surfaceHover : Color.clear, in: Capsule())
                    .overlay(Capsule().strokeBorder(on ? g.color.opacity(0.6) : ThemeColor.borderSubtle, lineWidth: 1))
                    .foregroundStyle(on ? ThemeColor.textPrimary : ThemeColor.textTertiary)
                    .opacity(on ? 1 : 0.55)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(g.label) group")
                .accessibilityValue(on ? "shown" : "hidden")
                .accessibilityHint("Toggle this module group on the graph")
            }
        }
    }

    /// Honest resolution headline: how much of the call volume stays inside the
    /// project vs escapes to (external)/unresolved. On a syntactic-only index
    /// this is dominated by external — which is exactly the "resolve with LSP to
    /// see the real product" story.
    private var resolutionLine: String {
        let ext = graph.modules.first(where: { $0.isExternal })?.id
        let total = graph.edges.reduce(0) { $0 + $1.weight }
        guard total > 0 else { return "" }
        let toExternal = graph.edges.filter { $0.to == ext }.reduce(0) { $0 + $1.weight }
        let intra = Int(round(Double(total - toExternal) / Double(total) * 100))
        return "\(intra)% of calls resolve within the project"
    }

    @ViewBuilder
    private func graphBody(size: CGSize) -> some View {
        // Prefer the connected component; but when NOTHING resolves within the
        // project (all cross-module calls go to filtered-out `(external)` — a
        // pure-syntactic index), fall back to laying out ALL modules as a sized
        // bubble cloud (edges empty → repulsion-only spread). A useful "module
        // composition from above" beats an empty canvas.
        let connected = connectedModules
        let nodes = connected.isEmpty ? shownModules : connected
        if nodes.isEmpty {
            Text("No modules match the current filters.")
                .font(Typography.callout).foregroundStyle(ThemeColor.textTertiary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            let ids = Set(nodes.map { $0.id })
            let edges = shownEdges.filter { ids.contains($0.from) && ids.contains($0.to) }
            VStack(spacing: 0) {
                if connected.isEmpty {
                    Text("No cross-module calls resolved on this syntactic index — showing module composition (size = symbols). Run --resolve for the dependency edges.")
                        .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                        .lineLimit(2).multilineTextAlignment(.center)
                        .padding(.horizontal, Spacing.lg).padding(.top, Spacing.xs)
                }
                let h = connected.isEmpty ? size.height - 34 : size.height
                let hasEngineCoords = nodes.allSatisfy { $0.x != nil && $0.y != nil }
                let placed = hasEngineCoords
                    ? ForceLayout.fitEngineCoords(nodes: nodes, width: max(size.width, 200), height: max(h, 200))
                    : (connected.isEmpty
                        ? ForceLayout.grid(nodes: nodes, width: max(size.width, 200), height: max(h, 200))
                        : ForceLayout.compute(nodes: nodes, edges: edges,
                                              width: max(size.width, 200), height: max(h, 200)))
                GraphContent(placed: placed,
                             edges: edges, size: CGSize(width: size.width, height: max(h, 200)),
                             scale: isSnapshot ? 1 : scale, offset: isSnapshot ? .zero : offset,
                             selectedModuleId: selectedModuleId, isSnapshot: isSnapshot,
                             communityRank: colorByCommunity ? communityRank : nil,
                             onOpenModule: onOpenModule, onSelectModule: onSelectModule)
            }
        }
    }
}

/// The Canvas layer + hit-testing. Split out so the force positions are computed
/// once per (filter,size) in the parent and passed down.
private struct GraphContent: View {
    let placed: [PlacedModule]
    let edges: [ModuleEdge]
    let size: CGSize
    let scale: CGFloat
    let offset: CGSize
    let selectedModuleId: Int?
    let isSnapshot: Bool
    /// community id → rank for the top communities; nil = color by directory
    /// group instead (no meaningful communities on this graph).
    var communityRank: [Int: Int]? = nil
    var onOpenModule: ((String) -> Void)?
    var onSelectModule: ((ModuleNode) -> Void)?

    private var posById: [Int: PlacedModule] { Dictionary(uniqueKeysWithValues: placed.map { ($0.id, $0) }) }
    private var maxSym: Double { Double(max(placed.map { $0.module.symbols }.max() ?? 1, 1)) }
    private var maxW: Double { Double(max(edges.map { $0.weight }.max() ?? 1, 1)) }

    /// Node fill: by real community when we have them (top-K distinct, others
    /// neutral gray), else by directory group.
    private func nodeColor(_ m: ModuleNode) -> Color {
        if let ranks = communityRank {
            if let c = m.community, let r = ranks[c] { return communityColor(r) }
            return ThemeColor.textTertiary   // outside the top communities
        }
        return ModuleGroup.of(m.name).color
    }

    private func radius(_ m: ModuleNode) -> Double {
        6 + 22 * sqrt(Double(m.symbols) / maxSym)
    }
    private func screen(_ p: PlacedModule) -> CGPoint {
        CGPoint(x: p.x * scale + offset.width, y: p.y * scale + offset.height)
    }

    var body: some View {
        Canvas { ctx, _ in
            let byId = posById
            // Edges, width ∝ weight.
            for e in edges {
                guard let a = byId[e.from], let b = byId[e.to] else { continue }
                var path = Path()
                path.move(to: screen(a)); path.addLine(to: screen(b))
                let w = 0.5 + 3.5 * (Double(e.weight) / maxW)
                ctx.stroke(path, with: .color(ThemeColor.provSyntactic.opacity(0.30)),
                           style: StrokeStyle(lineWidth: w))
            }
            // Nodes.
            for p in placed {
                let c = screen(p)
                let r = radius(p.module) * scale
                let fill = nodeColor(p.module)
                let rect = CGRect(x: c.x - r, y: c.y - r, width: r * 2, height: r * 2)
                let selected = p.id == selectedModuleId
                ctx.fill(Path(ellipseIn: rect), with: .color(fill.opacity(0.85)))
                ctx.stroke(Path(ellipseIn: rect),
                           with: .color(selected ? ThemeColor.textPrimary : fill),
                           lineWidth: selected ? 2.5 : 1)
                // Label — the short module name (last segment), below the node.
                let short = p.module.name.split(separator: "/").last.map(String.init) ?? p.module.name
                let text = Text(short).font(Typography.caption2)
                    .foregroundStyle(selected ? ThemeColor.textPrimary : ThemeColor.textSecondary)
                ctx.draw(text, at: CGPoint(x: c.x, y: c.y + r + 7), anchor: .top)
            }
        }
        .background(ThemeColor.canvasSurface)
        .contentShape(Rectangle())
        .onTapGesture { loc in
            guard !isSnapshot else { return }
            var best: (PlacedModule, Double)?
            for p in placed {
                let c = screen(p)
                let d = hypot(Double(loc.x - c.x), Double(loc.y - c.y))
                let hit = max(radius(p.module) * Double(scale) + 6, 12)
                if d < hit, best == nil || d < best!.1 { best = (p, d) }
            }
            if let m = best?.0.module {
                onSelectModule?(m)
                if let entry = m.entry { onOpenModule?(entry) }
            }
        }
        .overlay(alignment: .bottomLeading) {
            if !isSnapshot {
                Text("Tap a module to open its call chain · drag to pan · pinch to zoom")
                    .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                    .padding(Spacing.sm)
            }
        }
        // A `Canvas` draws raw pixels with no accessibility tree — invisible to
        // VoiceOver and keyboard. Expose the modules as a real, focusable list so
        // assistive tech (and Tab navigation) can read every node and open its
        // call chain, the same action a tap performs (docs/ux-design.md: VoiceOver
        // labels on nodes). The Architecture tab is the sighted-keyboard twin.
        .accessibilityRepresentation {
            List(placed, id: \.id) { p in
                Button {
                    onSelectModule?(p.module)
                    if let entry = p.module.entry { onOpenModule?(entry) }
                } label: {
                    Text(moduleA11yLabel(p.module))
                }
                .accessibilityHint("Opens this module's call chain")
            }
            .accessibilityLabel("Module overview, \(placed.count) modules")
        }
    }

    /// The spoken description of a module node for VoiceOver.
    private func moduleA11yLabel(_ m: ModuleNode) -> String {
        var s = "\(m.name), \(m.symbols) symbols, \(m.files) files"
        if m.internal_calls > 0 { s += ", \(m.internal_calls) internal calls" }
        return s
    }
}
