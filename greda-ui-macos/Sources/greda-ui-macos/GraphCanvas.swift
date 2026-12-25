import SwiftUI

/// Renders the layered-DAG positions the engine computed. SwiftUI `Canvas` up to
/// ~3k nodes (docs/ux-design.md). Edge style = provenance. This view draws; it
/// does not compute any coordinate — every x/y comes from `greda_core::layout`.
///
/// Star-topology defence (S7 readability fix). A hub with a huge inbound-caller
/// fan-in is inherently a 2-layer star: 1 root + N direct callers = a wide,
/// short band that no node-graph layout can make readable, even after the
/// engine clusters the N callers into ~directory buckets (a row of labelled
/// boxes still overlaps into a smear). So for a **high fan-in** root this view
/// abandons the node canvas and instead renders the buckets as a vertical,
/// top-to-bottom scannable **list** — one row per directory, path + caller
/// count, sorted by count — which is how you actually read "298 callers across
/// 29 directories". Genuine multi-layer call chains (low fan-in, a real call
/// path) keep the Sugiyama node canvas. The switch is render-side only; the
/// engine's clustering + layout (and thus native/wasm parity) is unchanged.
///
/// The buckets are the synthetic nodes the engine emits (`kind == "bucket"`,
/// with `label`/`count`/`members`); the root hub carries `inbound_total` (its
/// pre-clustering caller count). Both arrive in `nodes`.
///
/// Interactivity (the "clicking does nothing" fix): a bucket directory row
/// expands to its member callers; tapping a member SELECTS it (`onSelectMember`
/// — the inspector populates); a distinct focus button RE-ROOTS the canvas
/// there (`onFocusRoot`). Tapping a plain node in the Sugiyama canvas selects
/// it via `onPick`. Call chain vs. blast radius differ genuinely here: blast
/// colors test-directory buckets and computes "N callers, M covered by tests,
/// X uncovered" from those buckets, not just a different title string.
/// Blast radius fed by the CURRENT working diff (`git diff` vs `HEAD`), rather
/// than the per-symbol blast rooted at whatever node is selected in the canvas
/// (contract item 2, "From working diff"). Same list shape ux-design.md asks
/// for: changed symbols, each tagged covered/uncovered, plus the killer
/// sentence — "you changed N things; M are covered; this one is not, and X
/// call sites depend on it".
struct BlastDiffListView: View {
    let diff: BlastDiff
    var onFocusRoot: ((String) -> Void)? = nil

    @Environment(\.isSnapshot) private var isSnapshot

    private var sorted: [BlastChangedSymbol] {
        diff.changed.sorted { $0.inbound != $1.inbound ? $0.inbound > $1.inbound : $0.qname < $1.qname }
    }

    private func local(_ qname: String) -> String {
        let afterColon = qname.components(separatedBy: "::").last ?? qname
        return afterColon.components(separatedBy: "\\").last ?? afterColon
    }

    var body: some View {
        SnapshotAwareScroll {
            VStack(alignment: .leading, spacing: Spacing.sm) {
                SectionLabel("Blast radius · working diff", systemImage: "shield.lefthalf.filled")
                Text("You changed \(diff.summary.changed) symbol\(diff.summary.changed == 1 ? "" : "s"); \(diff.summary.covered) covered by tests; \(diff.summary.uncovered) not.")
                    .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
                if sorted.isEmpty {
                    Text("No changed symbols in the working diff.")
                        .font(Typography.callout).foregroundStyle(ThemeColor.textTertiary)
                        .padding(.top, Spacing.sm)
                } else {
                    Card(padding: 0) {
                        VStack(spacing: 0) {
                            ForEach(Array(sorted.enumerated()), id: \.element.id) { idx, s in
                                if idx > 0 { Divider() }
                                row(s)
                            }
                        }
                    }
                }
            }
            .padding(Spacing.xl)
            .frame(maxWidth: 900, alignment: .leading)
        }
        .background(ThemeColor.background)
    }

    private func row(_ s: BlastChangedSymbol) -> some View {
        Button {
            onFocusRoot?(s.id)
        } label: {
            HStack(spacing: Spacing.sm) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(local(s.qname)).font(Typography.code)
                        .foregroundStyle(ThemeColor.textPrimary)
                        .lineLimit(1).truncationMode(.middle)
                    Text(s.file).font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                        .lineLimit(1).truncationMode(.middle)
                }
                Spacer(minLength: Spacing.sm)
                Text("\(s.inbound) caller\(s.inbound == 1 ? "" : "s")")
                    .font(Typography.caption2).monospacedDigit().foregroundStyle(ThemeColor.textTertiary)
                StatusPill(s.covered ? "covered" : "uncovered", tone: s.covered ? .success : .danger, showsDot: true)
                Image(systemName: "scope").font(.system(size: 10)).foregroundStyle(ThemeColor.textTertiary)
            }
            .padding(.horizontal, Spacing.md).padding(.vertical, Spacing.xs)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(isSnapshot)
        .help("Focus \(s.qname)")
    }
}

struct GraphCanvas: View {
    let positions: [Position]
    let edges: [SubgraphEdge]
    let rootId: Int
    /// Blast mode overlays test-coverage rings and depth shading.
    var blast: Bool = false
    var coveredIds: Set<Int> = []
    /// Node metadata (qname, and — for cluster buckets — kind/label/count).
    /// Optional and defaulted so callers that only have positions+edges (e.g. a
    /// non-clustered subgraph) still compile and render unchanged.
    var nodes: [SubgraphNode] = []
    var onPick: ((Position) -> Void)? = nil
    /// A bucket member was tapped: select it (qname + file, no node id — it
    /// isn't a rendered node until focused).
    var onSelectMember: ((_ qname: String, _ file: String?) -> Void)? = nil
    /// Re-root the canvas at this symbol (bucket member's focus button, or a
    /// hub's own "focus" affordance). The id is known for a node of the graph.
    var onFocusRoot: ((_ symbol: String, _ id: Int?) -> Void)? = nil
    /// The currently-selected symbol (`SelectedSymbol.id`), if any — highlights the matching row.
    var selectedSymbol: String? = nil
    /// Phase-2 on-demand resolution: whether a resolve is in flight, the last
    /// result (for the summary + disambiguation), and the trigger. When
    /// `onResolve` is nil (snapshots, fixture with no live db) the bar is hidden.
    var isResolving: Bool = false
    var resolveResult: ScopedResolve? = nil
    var onResolve: (() -> Void)? = nil
    /// Explicit size for offscreen snapshots (GeometryReader collapses in ImageRenderer).
    var snapshotSize: CGSize? = nil

    @Environment(\.isSnapshot) private var isSnapshot
    @State private var scale: CGFloat = 1
    @State private var offset: CGSize = .zero
    @State private var dragBase: CGSize = .zero
    @State private var expanded: Set<Int> = []

    private var posById: [Int: Position] {
        Dictionary(uniqueKeysWithValues: positions.map { ($0.id, $0) })
    }

    private var nodeById: [Int: SubgraphNode] {
        Dictionary(uniqueKeysWithValues: nodes.map { ($0.id, $0) })
    }

    /// A bucket is identified by its metadata when available; when the caller
    /// hasn't supplied `nodes` (e.g. today's snapshot/live call sites — a 1-line
    /// follow-up to wire `nodes:` through), fall back to the negative synthetic
    /// id the engine always assigns bucket nodes, so the distinct marker still
    /// renders even without the label/count text.
    private func isBucket(_ id: Int, byId: [Int: SubgraphNode]) -> Bool {
        byId[id]?.isBucket ?? (id < 0)
    }

    // MARK: high-fan-in detection + bucket rows

    /// The buckets that call the root; others call another symbol nearby.
    private var bucketNodes: [SubgraphNode] {
        let callers = Set(edges.filter { $0.dst == rootId }.map(\.src))
        return nodes.filter { $0.isBucket && callers.contains($0.id) }
    }

    /// The root's original inbound-caller count when known (the hub carries it),
    /// else the sum of bucket counts as a floor.
    private var fanIn: Int {
        nodeById[rootId]?.inbound_total ?? bucketNodes.reduce(0) { $0 + ($1.count ?? $1.members?.count ?? 0) }
    }

    /// A 2-layer star: buckets exist and the fan-in is wide enough that a node
    /// graph would be an unreadable band. `> 15` per the S7 render brief.
    private var isHighFanIn: Bool { !bucketNodes.isEmpty && fanIn > 15 }

    /// Directory buckets as list rows, widest first (ties by label for a stable
    /// order). `count` is the callers the bucket represents.
    private var bucketRows: [(id: Int, node: SubgraphNode, label: String, count: Int)] {
        bucketNodes
            .map { (id: $0.id, node: $0, label: $0.label ?? $0.qname, count: $0.count ?? $0.members?.count ?? 0) }
            .sorted { $0.count != $1.count ? $0.count > $1.count : $0.label < $1.label }
    }

    /// Heuristic: does this bucket's directory look like a test directory? The
    /// star-topology's own motivating example (module docs) is a factory
    /// called from hundreds of *test* methods — so for the callers this view
    /// can see (grouped by directory), "is this caller itself a test" is the
    /// honest, purely client-side signal available without an engine change.
    private func isTestDirectory(_ path: String) -> Bool {
        path.range(of: "test", options: .caseInsensitive) != nil
            || path.range(of: "spec", options: .caseInsensitive) != nil
    }

    /// The FleetQ blast-radius sentence shape ("N callers, M covered by tests,
    /// X uncovered"), computed from the bucket rows' directories.
    private var blastSummary: (total: Int, testCallers: Int) {
        let total = fanIn
        let testCallers = bucketRows.filter { isTestDirectory($0.label) }.reduce(0) { $0 + $1.count }
            + callerRows.filter { isTestDirectory($0.node.file ?? "") }.count
        return (total, testCallers)
    }

    private var bbox: (minX: Double, minY: Double, maxX: Double, maxY: Double) {
        var a = (Double.infinity, Double.infinity, -Double.infinity, -Double.infinity)
        for p in positions {
            a.0 = min(a.0, p.x); a.1 = min(a.1, p.y)
            a.2 = max(a.2, p.x); a.3 = max(a.3, p.y)
        }
        return a
    }

    var body: some View {
        // A "call chain" is who-calls-this / what-this-calls — inherently a LIST,
        // not a node graph (a 2-layer star of N callers only ever smears into a
        // horizontal band). High fan-in groups callers by directory (bucketList);
        // everything else is a plain, readable callers/callees tree.
        if isHighFanIn {
            bucketList
        } else {
            callList
        }
    }

    // MARK: - call list (the default: a readable callers/callees tree)

    private var rootNode: SubgraphNode? { nodeById[rootId] }

    /// One-hop callers (inbound CALLS) with the edge's provenance, one row per
    /// symbol, sorted by (file, qname). Bucket/synthetic nodes excluded.
    private var callerRows: [(node: SubgraphNode, provenance: String)] {
        oneHop(inbound: true)
    }
    private var calleeRows: [(node: SubgraphNode, provenance: String)] {
        oneHop(inbound: false)
    }
    private func oneHop(inbound: Bool) -> [(node: SubgraphNode, provenance: String)] {
        let byId = nodeById
        var seen = Set<Int>()
        var out: [(SubgraphNode, String)] = []
        for e in edges {
            let other = inbound ? (e.dst == rootId ? e.src : nil) : (e.src == rootId ? e.dst : nil)
            guard let oid = other, oid != rootId, let n = byId[oid], !n.isBucket else { continue }
            if seen.insert(oid).inserted { out.append((n, e.provenance)) }
        }
        return out.sorted { ($0.0.file ?? "", $0.0.qname) < ($1.0.file ?? "", $1.0.qname) }
    }

    private func provColor(_ p: String) -> Color {
        // Facade/Eloquent (framework-resolved) is its own honesty tier — a teal dot,
        // distinct from lsp (blue), syntactic (violet), heuristic (amber).
        switch p {
        case "lsp", "runtime": return ThemeColor.provLsp
        case "facade", "typed": return ThemeColor.provFacade
        case "heuristic": return ThemeColor.provHeuristic
        case "syntactic": return ThemeColor.provSyntactic
        default:
            switch EdgeStyleKind.forProvenance(p) {
            case .solid: return ThemeColor.provLsp
            case .dotted: return ThemeColor.provHeuristic
            case .dashed: return ThemeColor.provSyntactic
            }
        }
    }

    private var callList: some View {
        let callers = callerRows, callees = calleeRows
        let rootName = rootNode?.qname ?? "symbol"
        let covered = coveredIds.contains(rootId)
        return SnapshotAwareScroll {
            VStack(alignment: .leading, spacing: Spacing.md) {
                // Root header.
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    SectionLabel(blast ? "Blast radius" : "Call chain",
                                 systemImage: blast ? "shield.lefthalf.filled" : "arrow.triangle.branch")
                    Text(local(rootName)).font(Typography.title3).foregroundStyle(ThemeColor.textPrimary)
                    Text(rootName).font(Typography.codeSmall).foregroundStyle(ThemeColor.textTertiary)
                        .lineLimit(1).truncationMode(.middle)
                    Text("\(callers.count) callers · \(callees.count) callees\(blast ? (covered ? " · covered by tests" : " · not covered") : "")")
                        .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                }
                resolveBar(rootName)
                if blast {
                    Text("Impact: changing \(local(rootName)) can affect its \(callers.count) caller(s). Green = covered by a test, red = uncovered. Tap any to focus there.")
                        .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !callers.isEmpty {
                    section(title: blast ? "Callers — impact set" : "Callers (who calls this)",
                            rows: callers, inbound: true)
                }
                if !callees.isEmpty {
                    section(title: "Callees (what this calls)", rows: callees, inbound: false)
                }
                if callers.isEmpty && callees.isEmpty {
                    Text("No resolved call edges for \(local(rootName)) on this index. On a syntactic-only index a symbol with no bare-name matches shows nothing — LSP resolution fills these in.")
                        .font(Typography.callout).foregroundStyle(ThemeColor.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, Spacing.sm)
                }
            }
            .padding(Spacing.xl)
            .frame(maxWidth: 900, alignment: .leading)
        }
        .background(ThemeColor.background)
    }

    /// The Phase-2 "Resolve types" affordance + its outcome. Hidden when no live
    /// resolution is possible (`onResolve == nil`). After a resolve, shows a
    /// one-line summary and — when a bare name disambiguated into several real
    /// methods — a tappable list of those targets (the honest, useful result of
    /// resolving a `make`-style hub). See docs/ux-design.md.
    @ViewBuilder private func resolveBar(_ rootName: String) -> some View {
        if let onResolve {
            let result = resolveResult.flatMap { $0.local == local(rootName) || $0.symbol == rootName ? $0 : nil }
            VStack(alignment: .leading, spacing: Spacing.xs) {
                HStack(spacing: Spacing.sm) {
                    Button(action: onResolve) {
                        HStack(spacing: Spacing.xxs) {
                            if isResolving {
                                ProgressView().controlSize(.small)
                            } else {
                                Image(systemName: "wand.and.stars")
                            }
                            Text(isResolving ? "Resolving types…" : "Resolve types")
                        }
                    }
                    .buttonStyle(.bordered).controlSize(.small)
                    .disabled(isResolving)
                    .help("Run the language server over this symbol's neighbourhood so its callers become type-exact, not bare-name guesses (docs/ux-design.md)")

                    if let r = result {
                        if r.lsp_available {
                            // Honest about the cap: a hub over max-callers is only
                            // partially resolved — the rest stay syntactic.
                            let capped = r.callers_total > r.callers_examined
                                ? " · \(r.callers_examined) of \(r.callers_total) callers checked"
                                : ""
                            Text("\(r.sites_resolved) resolved · \(r.pruned) guess\(r.pruned == 1 ? "" : "es") removed\(capped)")
                                .font(Typography.caption2).foregroundStyle(ThemeColor.provLsp)
                        } else {
                            Text("intelephense not found — install to resolve")
                                .font(Typography.caption2).foregroundStyle(ThemeColor.provSyntactic)
                        }
                    }
                }
                // Disambiguation: one bare name was several real methods.
                if let r = result, r.resolved_targets.count > 1 {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("`\(r.local)` resolves to \(r.resolved_targets.count) methods — open one:")
                            .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                        ForEach(r.resolved_targets.prefix(8)) { t in
                            Button { onFocusRoot?(t.qname, nil) } label: {
                                HStack(spacing: Spacing.sm) {
                                    Circle().fill(ThemeColor.provLsp).frame(width: 6, height: 6)
                                    Text(t.qname).font(Typography.codeSmall)
                                        .foregroundStyle(ThemeColor.textSecondary)
                                        .lineLimit(1).truncationMode(.middle)
                                    Spacer(minLength: Spacing.sm)
                                    Text("\(t.callers)").font(Typography.caption2).monospacedDigit()
                                        .foregroundStyle(ThemeColor.textTertiary)
                                    Image(systemName: "scope").font(.system(size: 10))
                                        .foregroundStyle(ThemeColor.textTertiary)
                                }
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .help("Focus \(t.qname)")
                        }
                    }
                    .padding(Spacing.sm)
                    .background(ThemeColor.canvasSurface)
                    .clipShape(RoundedRectangle(cornerRadius: 6))
                }
            }
        }
    }

    private func section(title: String, rows: [(node: SubgraphNode, provenance: String)], inbound: Bool) -> some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            Text(title).font(Typography.caption).tracking(0.4).foregroundStyle(ThemeColor.textTertiary)
            Card(padding: 0) {
                VStack(spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.offset) { idx, row in
                        if idx > 0 { Divider() }
                        callRow(row.node, provenance: row.provenance, inbound: inbound)
                    }
                }
            }
        }
    }

    private func callRow(_ node: SubgraphNode, provenance: String, inbound: Bool) -> some View {
        let isSel = selectedSymbol == symbolInFile(node.qname, node.file)
        let cov = blast ? coveredIds.contains(node.id) : nil
        return Button {
            onSelectMember?(node.qname, node.file)
            onFocusRoot?(symbolInFile(node.qname, node.file), node.id)
        } label: {
            HStack(spacing: Spacing.sm) {
                Image(systemName: inbound ? "arrow.left" : "arrow.right")
                    .font(.system(size: 10)).foregroundStyle(ThemeColor.textTertiary).frame(width: 12)
                    .accessibilityHidden(true)
                // Provenance dot — lsp vs syntactic vs heuristic, so a reader knows
                // what's resolved vs guessed (the honesty channel).
                Circle().fill(provColor(provenance)).frame(width: 7, height: 7)
                    .help("edge: \(provenance)")
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 1) {
                    Text(local(node.qname)).font(Typography.code)
                        .foregroundStyle(isSel ? ThemeColor.accent : ThemeColor.textPrimary)
                        .lineLimit(1).truncationMode(.middle)
                    if let f = node.file, !f.isEmpty {
                        Text(f).font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                            .lineLimit(1).truncationMode(.middle)
                    }
                }
                Spacer(minLength: Spacing.sm)
                if let cov {
                    StatusPill(cov ? "covered" : "uncovered", tone: cov ? .success : .danger, showsDot: true)
                }
                Image(systemName: "scope").font(.system(size: 10)).foregroundStyle(ThemeColor.textTertiary)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, Spacing.md).padding(.vertical, Spacing.xs)
            .contentShape(Rectangle())
        }
        .accessibilityLabel("\(inbound ? "Caller" : "Callee") \(local(node.qname))\(blast ? (cov == true ? ", covered by tests" : ", not covered") : ""), \(provenance) edge")
        .accessibilityHint("Focus this symbol")
        .buttonStyle(.plain)
        .background(isSel ? ThemeColor.surfaceSelected : Color.clear)
        .help("Focus \(node.qname)")
    }

    private func local(_ qname: String) -> String {
        let afterColon = qname.components(separatedBy: "::").last ?? qname
        return afterColon.components(separatedBy: "\\").last ?? afterColon
    }

    // MARK: - bucket list (high fan-in)

    private var bucketList: some View {
        let rows = bucketRows
        let maxCount = max(rows.first?.count ?? 1, 1)
        let title = blast ? "Callers by directory · blast radius" : "Callers by directory"
        let summary = blastSummary
        let others = callerRows, callees = calleeRows
        return SnapshotAwareScroll {
            VStack(alignment: .leading, spacing: Spacing.sm) {
                SectionLabel(title, systemImage: blast ? "shield.lefthalf.filled" : "folder")
                if blast {
                    Text("\(summary.total) callers, \(summary.testCallers) covered by tests, \(summary.total - summary.testCallers) uncovered — across \(rows.count) directories.")
                        .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                    HStack(spacing: Spacing.md) {
                        legendDot(color: ThemeColor.covered, label: "test directory")
                        legendDot(color: ThemeColor.uncovered, label: "non-test directory")
                    }
                } else {
                    Text("\(fanIn) callers of \(nodeById[rootId]?.qname ?? "this symbol") across \(rows.count) directories — clustered from a \(fanIn)-caller star into a readable list. Tap a directory to see its callers.")
                        .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                resolveBar(nodeById[rootId]?.qname ?? "")
                Card(padding: 0) {
                    VStack(spacing: 0) {
                        ForEach(Array(rows.enumerated()), id: \.element.id) { idx, row in
                            if idx > 0 { Divider() }
                            bucketRow(row: row, maxCount: maxCount)
                            if expanded.contains(row.id) {
                                Divider()
                                memberRows(row: row)
                            }
                        }
                    }
                }
                // Not in a directory above: they are called a lot themselves, or by this symbol.
                if !others.isEmpty { section(title: "More callers", rows: others, inbound: true) }
                if !callees.isEmpty { section(title: "Callees (what this calls)", rows: callees, inbound: false) }
            }
            .padding(Spacing.xl)
        }
        .background(ThemeColor.background)
    }

    private func legendDot(color: Color, label: String) -> some View {
        HStack(spacing: Spacing.xxs) {
            Circle().fill(color).frame(width: 6, height: 6)
            Text(label).font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
        }
    }

    private func bucketRow(row: (id: Int, node: SubgraphNode, label: String, count: Int), maxCount: Int) -> some View {
        let frac = CGFloat(row.count) / CGFloat(maxCount)
        let isTest = blast && isTestDirectory(row.label)
        let barColor = isTest ? ThemeColor.covered : (blast ? ThemeColor.uncovered : ThemeColor.accent)
        return Button {
            if expanded.contains(row.id) { expanded.remove(row.id) } else { expanded.insert(row.id) }
        } label: {
            HStack(spacing: Spacing.md) {
                Image(systemName: expanded.contains(row.id) ? "chevron.down" : "chevron.right")
                    .font(.system(size: 10)).foregroundStyle(ThemeColor.textTertiary)
                    .frame(width: 12)
                Text(row.label)
                    .font(Typography.code)
                    .foregroundStyle(isTest ? ThemeColor.covered : ThemeColor.textPrimary)
                    .lineLimit(1).truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if isTest {
                    StatusPill("test dir", tone: .success, showsDot: false)
                }
                // Fixed-width magnitude bar (no GeometryReader — that collapses under
                // ImageRenderer): a track with an accent fill proportional to the
                // widest bucket, so the distribution reads at a glance.
                ZStack(alignment: .leading) {
                    Capsule().fill(ThemeColor.surfaceHover).frame(width: 96, height: 6)
                    Capsule().fill(barColor).frame(width: max(96 * frac, 3), height: 6)
                }
                Text("\(row.count)")
                    .font(Typography.headline).monospacedDigit()
                    .foregroundStyle(ThemeColor.textPrimary)
                    .frame(width: 40, alignment: .trailing)
            }
            .padding(.horizontal, Spacing.md)
            .padding(.vertical, Spacing.xxs)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .background(expanded.contains(row.id) ? ThemeColor.surfaceHover : Color.clear)
        .help("Show the \(row.count) caller(s) in \(row.label)")
    }

    /// The expanded bucket's members — the individual caller qnames (+ file
    /// when the engine supplied `member_files`), each tappable to select, with
    /// a distinct focus button to re-root the canvas there.
    private func memberRows(row: (id: Int, node: SubgraphNode, label: String, count: Int)) -> some View {
        let entries = row.node.memberEntries
        let overflow = row.node.members_overflow ?? 0
        return VStack(spacing: 0) {
            ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in
                memberRow(qname: entry.qname, file: entry.file)
                Divider()
            }
            if overflow > 0 {
                Text("+ \(overflow) more not shown")
                    .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                    .padding(.horizontal, Spacing.xxl).padding(.vertical, Spacing.xs)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(ThemeColor.canvasSurface)
    }

    private func memberRow(qname: String, file: String?) -> some View {
        let isSelected = selectedSymbol == symbolInFile(qname, file)
        return HStack(spacing: Spacing.sm) {
            Button {
                onSelectMember?(qname, file)
            } label: {
                VStack(alignment: .leading, spacing: 1) {
                    Text(qname).font(Typography.codeSmall)
                        .foregroundStyle(isSelected ? ThemeColor.accent : ThemeColor.textSecondary)
                        .lineLimit(1).truncationMode(.middle)
                    if let file {
                        Text(file).font(Typography.caption2)
                            .foregroundStyle(ThemeColor.textTertiary)
                            .lineLimit(1).truncationMode(.middle)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            Button {
                onFocusRoot?(symbolInFile(qname, file), nil)
            } label: {
                Image(systemName: "scope").font(.system(size: 11))
            }
            .buttonStyle(.bordered).controlSize(.small)
            .help("Focus: re-root the canvas at \(qname)")
            .accessibilityLabel("Focus \(qname)")
        }
        .padding(.leading, Spacing.xxl).padding(.trailing, Spacing.md)
        .padding(.vertical, Spacing.xs)
        .background(isSelected ? ThemeColor.surfaceSelected : Color.clear)
    }

    private func canvas(size: CGSize) -> some View {
        let map = posById
        let box = bbox
        let gw = max(box.maxX - box.minX, 1), gh = max(box.maxY - box.minY, 1)
        let pad = 40.0
        let s: Double
        let tx: Double
        let ty: Double
        if isSnapshot {
            // A 500-node hub is genuinely very wide (few deep layers); fit-to-view
            // would squash it to a strip. For the still, zoom to a legible slice
            // centred on the root — what a user sees after the default zoom-to-fit
            // plus one scroll — so provenance edge styles and nodes read clearly.
            s = 0.6
            let root = positions.first { $0.id == rootId } ?? positions.first!
            tx = size.width / 2 - root.x * s
            ty = size.height / 2 - root.y * s
        } else {
            let fit = max(min((size.width - pad * 2) / gw, (size.height - pad * 2) / gh), 0.0001)
            s = fit * scale
            tx = pad - box.minX * s + offset.width
            ty = pad - box.minY * s + offset.height
        }

        let byId = nodeById
        let rootInboundTotal = byId[rootId]?.inbound_total
        let bucketCount = positions.filter { isBucket($0.id, byId: byId) }.count

        return Canvas { ctx, _ in
            for e in edges {
                guard let a = map[e.src], let b = map[e.dst] else { continue }
                var path = Path()
                path.move(to: CGPoint(x: a.x * s + tx, y: a.y * s + ty))
                path.addLine(to: CGPoint(x: b.x * s + tx, y: b.y * s + ty))
                let kind = EdgeStyleKind.forProvenance(e.provenance)
                let color: Color = kind == .solid ? ThemeColor.provLsp
                    : kind == .dotted ? ThemeColor.provHeuristic : ThemeColor.provSyntactic
                let style: StrokeStyle
                switch kind {
                case .solid: style = StrokeStyle(lineWidth: 1)
                case .dashed: style = StrokeStyle(lineWidth: 1, dash: [6, 4])
                case .dotted: style = StrokeStyle(lineWidth: 1, dash: [2, 3])
                }
                ctx.stroke(path, with: .color(color.opacity(blast ? 0.25 : 0.55)), style: style)
            }
            let r: CGFloat = 5
            for p in positions {
                let cx = p.x * s + tx, cy = p.y * s + ty
                let isRoot = p.id == rootId
                let isSelected = selectedSymbol != nil && byId[p.id].map { symbolInFile($0.qname, $0.file) } == selectedSymbol
                let node = byId[p.id]
                if isBucket(p.id, byId: byId) {
                    // Distinct marker: a filled rounded square (vs. the plain node
                    // circle) sized a touch larger, so a cluster bucket reads at a
                    // glance as "many callers", not one more symbol.
                    let br: CGFloat = 7
                    let rect = CGRect(x: cx - br, y: cy - br, width: br * 2, height: br * 2)
                    let shape = Path(roundedRect: rect, cornerRadius: 2)
                    ctx.fill(shape, with: .color(ThemeColor.accentMuted))
                    ctx.stroke(shape, with: .color(ThemeColor.accent), lineWidth: 1)
                    if let node {
                        let count = node.count ?? node.members?.count ?? 0
                        let caption = "\(node.label ?? node.qname) · \(count)"
                        let text = Text(caption).font(Typography.caption2).foregroundStyle(ThemeColor.textSecondary)
                        ctx.draw(text, at: CGPoint(x: cx, y: cy + br + 8), anchor: .top)
                    }
                } else {
                    let rect = CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2)
                    let fill: Color = isRoot ? ThemeColor.accent : ThemeColor.node
                    ctx.fill(Path(ellipseIn: rect), with: .color(fill))
                    if isSelected {
                        let ringRect = CGRect(x: cx - r - 4, y: cy - r - 4, width: (r + 4) * 2, height: (r + 4) * 2)
                        ctx.stroke(Path(ellipseIn: ringRect), with: .color(ThemeColor.accent), lineWidth: 1.5)
                    }
                }
                if blast {
                    let ring = coveredIds.contains(p.id) ? ThemeColor.covered : ThemeColor.uncovered
                    let ringRect = CGRect(x: cx - r - 3, y: cy - r - 3, width: (r + 3) * 2, height: (r + 3) * 2)
                    ctx.stroke(Path(ellipseIn: ringRect), with: .color(ring), lineWidth: 2)
                }
            }
            // "Showing N of TOTAL" affordance: only meaningful once callers have
            // actually been clustered away, and only knowable when the caller
            // supplied `nodes` (the hub's `inbound_total` lives there).
            if let total = rootInboundTotal, bucketCount > 0 {
                let caption = "\(total) callers → \(bucketCount) buckets (showing \(positions.count) of \(total + 1) nodes)"
                let text = Text(caption).font(Typography.caption).foregroundStyle(ThemeColor.textSecondary)
                ctx.draw(text, at: CGPoint(x: 12, y: 12), anchor: .topLeading)
            }
        }
        .background(ThemeColor.canvasSurface)
        .contentShape(Rectangle())
        .onTapGesture { location in
            guard !isSnapshot, let onPick else { return }
            var best: (Position, Double)?
            for p in positions {
                let cx = p.x * s + tx, cy = p.y * s + ty
                let d = hypot(Double(location.x) - cx, Double(location.y) - cy)
                if d < 14, (best == nil || d < best!.1) { best = (p, d) }
            }
            if let hit = best?.0 { onPick(hit) }
        }
    }
}
