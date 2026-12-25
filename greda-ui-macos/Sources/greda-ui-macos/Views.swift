import SwiftUI

// The three non-canvas views + the sidebar and inspector. Four views total, no more.
// All styling flows through the fleet design tokens (Tokens.swift) so greda-ui-macos
// reads as one family with svod-ui-macos.

/// Architecture — the real whole-project module dependency structure from
/// `ui-export --architecture` (aggregated over the ENTIRE db, not the rooted
/// call-chain subgraph). Each module is a directory-prefix module sized by
/// symbols, listing what it depends on (weighted cross-module calls). A row is
/// clickable: it re-roots the call chain at the module's representative symbol,
/// so "project from above" drills straight into the call graph. The Overview
/// tab is the same data as a force-directed graph; this is the scannable table.
struct ArchitectureView: View {
    let graph: ModuleGraph?
    var onOpenModule: ((_ entry: String, _ id: Int?) -> Void)? = nil
    var onSelectModule: ((ModuleNode) -> Void)? = nil
    var selectedModuleId: Int? = nil

    @Environment(\.isSnapshot) private var isSnapshot

    private var externalId: Int? { graph?.modules.first(where: { $0.isExternal })?.id }

    /// Outbound dependencies of a module, widest first, external last.
    private func deps(of m: ModuleNode) -> [(name: String, weight: Int, external: Bool)] {
        guard let g = graph else { return [] }
        let byId = Dictionary(uniqueKeysWithValues: g.modules.map { ($0.id, $0) })
        return g.edges
            .filter { $0.from == m.id }
            .compactMap { e -> (String, Int, Bool)? in
                guard let to = byId[e.to] else { return nil }
                return (to.name, e.weight, to.isExternal)
            }
            .sorted { ($0.2 ? 0 : 1, $0.1) > ($1.2 ? 0 : 1, $1.1) }
    }

    var body: some View {
        Group {
            if let g = graph, !g.modules.isEmpty {
                content(g)
            } else {
                Text("No module graph yet — index a project (Overview and Architecture come from `ui-export --architecture`).")
                    .font(Typography.callout).foregroundStyle(ThemeColor.textTertiary)
                    .padding(Spacing.xl)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
        }
        .background(ThemeColor.background)
    }

    private func content(_ g: ModuleGraph) -> some View {
        let sorted = g.modules.sorted { $0.symbols > $1.symbols }
        // Snapshot has a fixed frame and no live scroll — cap to what fits so the
        // header + biggest modules show rather than a center-clipped middle.
        let modules = isSnapshot ? Array(sorted.prefix(13)) : sorted
        let maxSym = Double(max(modules.first?.symbols ?? 1, 1))
        return SnapshotAwareScroll {
            VStack(alignment: .leading, spacing: Spacing.sm) {
                SectionLabel("\(g.modules.count) modules · dependency structure", systemImage: "square.stack.3d.up")
                Text("Directory-prefix modules aggregated over the whole project, sized by symbol count. Each shows what it uses, with the number of references. Tap a module to open its call chain.\(g.overflow > 0 ? " +\(g.overflow) smaller modules not shown." : "")")
                    .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
                Card(padding: 0) {
                    VStack(spacing: 0) {
                        ForEach(Array(modules.enumerated()), id: \.element.id) { idx, m in
                            if idx > 0 { Divider() }
                            moduleRow(m, maxSym: maxSym)
                        }
                    }
                }
            }
            // Same cap as the routes table: readable width, and the trailing
            // count column never slides under the inspector in a wide window.
            .frame(maxWidth: 900, alignment: .leading)
            .padding(Spacing.xl)
        }
    }

    private func moduleRow(_ m: ModuleNode, maxSym: Double) -> some View {
        let group = ModuleGroup.of(m.name)
        let frac = CGFloat(Double(m.symbols) / maxSym)
        let selected = m.id == selectedModuleId
        let ds = deps(of: m).prefix(4)
        return Button {
            onSelectModule?(m)
            if let entry = m.entry { onOpenModule?(entry, m.entry_id) }
        } label: {
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                HStack(spacing: Spacing.sm) {
                    Circle().fill(group.color).frame(width: 9, height: 9)
                    Text(m.name).font(Typography.code)
                        .foregroundStyle(ThemeColor.textPrimary).lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: Spacing.sm)
                    ZStack(alignment: .leading) {
                        Capsule().fill(ThemeColor.surfaceHover).frame(width: 70, height: 5)
                        Capsule().fill(group.color).frame(width: max(70 * frac, 3), height: 5)
                    }
                    Text("\(m.symbols)").font(Typography.headline).monospacedDigit()
                        .foregroundStyle(ThemeColor.textPrimary).frame(width: 46, alignment: .trailing)
                }
                HStack(spacing: Spacing.xs) {
                    Text("\(m.files) files · \(m.internal_calls) internal")
                        .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                    if !ds.isEmpty {
                        Text("→").font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                        ForEach(Array(ds.enumerated()), id: \.offset) { _, d in
                            Text("\(shortName(d.name)) \(d.weight)")
                                .font(Typography.caption2)
                                .foregroundStyle(d.external ? ThemeColor.textTertiary : ThemeColor.textSecondary)
                                .padding(.horizontal, 5).padding(.vertical, 1)
                                .background(ThemeColor.surfaceHover, in: Capsule())
                        }
                    }
                }
                .padding(.leading, 17)
            }
            .padding(.horizontal, Spacing.md).padding(.vertical, Spacing.xs)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .background(selected ? ThemeColor.surfaceSelected : Color.clear)
        .help(m.entry.map { "Open call chain at \($0)" } ?? m.name)
    }

    private func shortName(_ n: String) -> String {
        n == "(external)" ? "external" : (n.split(separator: "/").last.map(String.init) ?? n)
    }
}

/// Routes — a TABLE, never a graph. Backed by `greda routes` (static-text scan
/// of `<repo>/routes/**/*.php` for `Route::get|post|...` + `resource`/
/// `apiResource`), so a Laravel/PHP project with static routes gets a real,
/// scannable table: method / path / handler / file. A project with no
/// `routes/` directory, or one that (like koel) registers routes dynamically,
/// gets the honest empty state for ITS actual name — never invented rows and
/// never another project's name.
struct RoutesView: View {
    let projectName: String
    let routes: [RouteEntry]
    /// Tapping a route re-roots the call chain at its handler symbol (Laravel
    /// `Controller@method` is normalised to the `Controller::method` qname the
    /// graph uses). nil disables the affordance (e.g. no live db behind the
    /// project).
    var onSelect: ((_ handlerQname: String) -> Void)? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.md) {
            SectionLabel("Routes", systemImage: "signpost.right")
            if routes.isEmpty {
                emptyState
            } else {
                table
            }
        }
        .padding(Spacing.xl)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(ThemeColor.background)
    }

    private var emptyState: some View {
        VStack(alignment: .leading, spacing: Spacing.md) {
            Text("No static routes found for \(projectName)").font(Typography.title3)
                .foregroundStyle(ThemeColor.textPrimary)
            Text("`greda routes` scans \(projectName)'s `routes/**/*.php` for `Route::get|post|put|patch|delete|any` and `resource`/`apiResource` calls. Either this project has no `routes/` directory, or it registers routes dynamically (loops, conditionals, package service providers) — invisible to static text scanning, same honesty stance as the rest of the index. This view is a TABLE, never a graph — for a Laravel/PHP codebase with static routes it's the highest-value screen, because a table is how you scan 200 routes.")
                .font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            tableShell {
                Text("— no rows for \(projectName) —")
                    .font(Typography.codeSmall).foregroundStyle(ThemeColor.textTertiary)
                    .frame(maxWidth: .infinity, alignment: .center)
                    .padding(.vertical, Spacing.xl)
            }
        }
        .frame(maxWidth: 760, alignment: .topLeading)
    }

    private var table: some View {
        VStack(alignment: .leading, spacing: Spacing.sm) {
            Text("\(routes.count) routes extracted from \(projectName)'s routes/**/*.php")
                .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
            tableShell {
                SnapshotAwareScroll {
                    VStack(spacing: 0) {
                        ForEach(Array(routes.enumerated()), id: \.element.id) { idx, r in
                            if idx > 0 { Divider() }
                            routeRow(r)
                        }
                    }
                }
                // `.clipped()` matters in snapshot mode: `SnapshotAwareScroll`
                // falls back to a plain, non-scrolling VStack there (ImageRenderer
                // doesn't lay out ScrollView content), so a route table longer
                // than `maxHeight` would otherwise overflow the frame instead of
                // being cropped — bleeding into the toolbar above it.
                .frame(maxHeight: 640)
                .clipped()
            }
        }
        // Cap the width: a route table is readable at ~1000pt, and a full-width
        // stretch in a wide window pushes the FILE column to the extreme right
        // (under the inspector panel → clipped). Left-aligned, so it hugs the
        // content edge instead of centring in an ocean of space.
        .frame(maxWidth: 1080, alignment: .leading)
    }

    /// `Controller@method` / `Controller::method` / bare-invokable handler →
    /// the qname the call graph indexes (`Controller::method`, or the class
    /// itself for `__invoke`-style single-action controllers).
    private func handlerQname(_ handler: String) -> String? {
        let h = handler.trimmingCharacters(in: .whitespaces)
        guard !h.isEmpty, h != "Closure", !h.hasPrefix("fn(") else { return nil }
        if let at = h.range(of: "@") { return h.replacingCharacters(in: at, with: "::") }
        return h // already a class or Class::method
    }

    private func routeRow(_ r: RouteEntry) -> some View {
        let qname = onSelect != nil ? handlerQname(r.handler) : nil
        return Button {
            if let q = qname { onSelect?(q) }
        } label: {
            HStack(spacing: Spacing.md) {
                Text(r.method).font(Typography.codeSmall).foregroundStyle(methodColor(r.method))
                    .frame(width: 52, alignment: .leading)
                Text(r.path).font(Typography.code).foregroundStyle(ThemeColor.textPrimary)
                    .lineLimit(1).truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading).layoutPriority(1)
                Text(r.handler).font(Typography.codeSmall)
                    .foregroundStyle(qname != nil ? ThemeColor.accent : ThemeColor.textSecondary)
                    .lineLimit(1).truncationMode(.tail)
                    .frame(width: 210, alignment: .leading)
                Text("\(fileBasename(r.file)):\(r.line)").font(Typography.caption2)
                    .foregroundStyle(ThemeColor.textTertiary)
                    .lineLimit(1).truncationMode(.middle)
                    .frame(width: 130, alignment: .leading)
                    .help("\(r.file):\(r.line)")
                Text(r.depth.map { "\($0)" } ?? "—").font(Typography.caption2)
                    .foregroundStyle(ThemeColor.textTertiary)
                    .frame(width: 40, alignment: .trailing)
                flagDot(r.touches_db, tone: ThemeColor.accent).frame(width: 26, alignment: .center)
                flagDot(r.has_test, tone: ThemeColor.covered).frame(width: 30, alignment: .center)
            }
            .padding(.leading, Spacing.md).padding(.trailing, Spacing.lg).padding(.vertical, Spacing.xs)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(qname == nil)
        .help(qname.map { "Open call chain at \($0)" } ?? "No resolvable handler")
    }

    /// Just the file's basename — the `routes/` prefix is noise and the widest,
    /// least-useful part of the path in a tight column (full path in the tooltip).
    private func fileBasename(_ path: String) -> String {
        path.split(separator: "/").last.map(String.init) ?? path
    }

    /// A compact •/— presence dot for the DB/TEST columns (route metadata, item
    /// 4a) — never a color-only signal since the glyph itself already changes.
    private func flagDot(_ on: Bool?, tone: Color) -> some View {
        Text(on == true ? "•" : "—")
            .font(Typography.code)
            .foregroundStyle(on == true ? tone : ThemeColor.textTertiary)
    }

    private func methodColor(_ m: String) -> Color {
        switch m {
        case "GET": return ThemeColor.accent
        case "POST": return ThemeColor.success
        case "PUT", "PATCH": return ThemeColor.warning
        case "DELETE": return ThemeColor.danger
        default: return ThemeColor.textSecondary
        }
    }

    @ViewBuilder
    private func tableShell<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: Spacing.md) {
                Text("METHOD").frame(width: 52, alignment: .leading)
                Text("PATH").frame(maxWidth: .infinity, alignment: .leading).layoutPriority(1)
                Text("HANDLER").frame(width: 210, alignment: .leading)
                Text("FILE").frame(width: 130, alignment: .leading)
                Text("DEPTH").frame(width: 40, alignment: .trailing)
                Text("DB").frame(width: 26, alignment: .center)
                Text("TEST").frame(width: 30, alignment: .center)
            }
            .font(Typography.caption).tracking(0.6).foregroundStyle(ThemeColor.textTertiary)
            .padding(.leading, Spacing.md).padding(.trailing, Spacing.lg).padding(.vertical, Spacing.sm)
            .background(ThemeColor.surfaceHover)
            Divider()
            content()
        }
        .background(ThemeColor.surfaceRaised, in: RoundedRectangle(cornerRadius: Radii.card))
        .overlay(RoundedRectangle(cornerRadius: Radii.card).strokeBorder(ThemeColor.borderSubtle, lineWidth: 1))
        .padding(.top, Spacing.sm)
    }
}

/// Sidebar — projects with index freshness, node count, and the provenance
/// honesty bar (LSP-resolved vs guessed) upstream does not have. Also owns the
/// "index a repository…" affordance (Task #2) and the actionable "0%
/// LSP-resolved" prompt (Task #3).
struct SidebarView: View {
    let project: Project?

    /// Reads the live app's single AdminClient instance (registered via
    /// `AdminClient.shared` in its init) so this view can drive the add-project
    /// flow without a call-site change in GredaApp.swift. Falls back to an
    /// inert instance in the offscreen `GREDA_RENDER` snapshot renderer, which
    /// never constructs an AdminClient (RenderSnapshots.swift, also out of scope
    /// here) — that keeps snapshot generation crash-free with an empty list.
    @ObservedObject private var client: AdminClient
    @Environment(\.isSnapshot) private var isSnapshot
    /// The re-root callback (Task #2/#3): a search hit or "Focus" affordance
    /// re-roots the canvas there. Defaults to `client.loadSymbol` so existing
    /// call sites need no change; overridable for tests/snapshots.
    var onFocus: (String) -> Void
    @State private var query = ""

    init(project: Project?, onFocus: ((String) -> Void)? = nil) {
        self.project = project
        let c = AdminClient.shared ?? AdminClient.inert
        self._client = ObservedObject(wrappedValue: c)
        self.onFocus = onFocus ?? { qname in Task { await c.loadSymbol(qname) } }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.lg) {
            searchSection
            HStack {
                SectionLabel("Projects", systemImage: "shippingbox")
                Spacer()
                Button {
                    client.chooseAndIndexNewProject()
                } label: {
                    Image(systemName: "plus.circle.fill").imageScale(.medium)
                }
                .buttonStyle(.plain)
                .foregroundStyle(ThemeColor.accent)
                .help("Index a repository…")
                .accessibilityLabel("Index a repository")
            }
            SnapshotAwareScroll {
                VStack(alignment: .leading, spacing: Spacing.md) {
                    // The active graph is marked inline (no separate "Viewing" card).
                    // The bundled demo is loaded but not user-added, so it has no
                    // list row — show its honesty card here, marked active.
                    if let p = project, !client.indexedProjects.contains(where: { $0.name == p.name }) {
                        activeDemoCard(p)
                    }
                    if client.indexedProjects.isEmpty {
                        Text("No repositories added yet. Use + to index one.")
                            .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                    }
                    ForEach(client.indexedProjects) { ip in
                        indexedProjectCard(ip, active: ip.name == client.currentProjectName ? project : nil)
                    }
                }
            }
            Spacer()
        }
        .padding(Spacing.md)
        .frame(minWidth: Spacing.sidebarMinWidth)
        .background(ThemeColor.surface)
    }

    /// Freshness → pill tone (item 4b). `.unknown` is neutral, never green — an
    /// index with no reported `indexed_at` is not "fresh", it's unmeasured.
    private func freshnessTone(_ f: Freshness) -> StatusPill.Tone {
        switch f {
        case .fresh: return .success
        case .amber: return .warning
        case .stale: return .danger
        case .unknown: return .neutral
        }
    }

    private func provenanceBar(lsp: Double, facade: Double) -> some View {
        // Three honesty segments: LSP-resolved (blue) · resolved from source
        // (teal: declared types, Laravel facade/Eloquent) · syntactic guess (violet).
        let syntactic = max(0, 1 - lsp - facade)
        return GeometryReader { geo in
            HStack(spacing: 0) {
                Rectangle().fill(ThemeColor.provLsp).frame(width: geo.size.width * lsp)
                Rectangle().fill(ThemeColor.provFacade).frame(width: geo.size.width * facade)
                Rectangle().fill(ThemeColor.provSyntactic).frame(width: geo.size.width * syntactic)
            }
        }
        .frame(height: 8)
        .clipShape(RoundedRectangle(cornerRadius: Radii.xs))
        .overlay(RoundedRectangle(cornerRadius: Radii.xs).strokeBorder(ThemeColor.borderSubtle, lineWidth: 1))
        .accessibilityLabel("Provenance: \(Int(lsp * 100)) percent LSP-resolved, \(Int(facade * 100)) percent resolved from source")
    }

    // MARK: - Symbol search (Task #3 — jump to ANY symbol, not just the hub)

    /// A search field driving `greda search --mode bm25`; results re-root the
    /// canvas on tap (`onFocus`, wired to `client.loadSymbol`). Needs a live db
    /// (a project loaded via "View"), so it's disabled with an honest hint
    /// otherwise — never a silently-dead text field.
    private var searchSection: some View {
        VStack(alignment: .leading, spacing: Spacing.sm) {
            SectionLabel("Search", systemImage: "magnifyingglass")
            HStack(spacing: Spacing.xs) {
                if isSnapshot {
                    // ImageRenderer can't rasterise a live TextField (renders a
                    // garish placeholder); draw a static stand-in for the still.
                    Text(query.isEmpty ? "Find a symbol…" : query)
                        .font(Typography.body)
                        .foregroundStyle(query.isEmpty ? ThemeColor.textTertiary : ThemeColor.textPrimary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, Spacing.sm).padding(.vertical, Spacing.xs)
                        .background(RoundedRectangle(cornerRadius: Radii.sm).fill(ThemeColor.surfaceHover))
                        .overlay(RoundedRectangle(cornerRadius: Radii.sm).strokeBorder(ThemeColor.borderSubtle))
                } else {
                    TextField("Find a symbol…", text: $query)
                        .textFieldStyle(.roundedBorder)
                        .disabled(client.currentDbPath == nil)
                        .onSubmit { Task { await client.search(query) } }
                        .onChange(of: query) { _, q in Task { await client.search(q) } }
                }
                if client.isSearching {
                    ProgressView().controlSize(.small)
                }
            }
            if client.currentDbPath == nil {
                Text("Load a project (\"View\") to search its symbols.")
                    .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
            } else if !client.searchResults.isEmpty {
                Card(padding: 0) {
                    VStack(spacing: 0) {
                        ForEach(Array(client.searchResults.enumerated()), id: \.element.id) { idx, hit in
                            if idx > 0 { Divider() }
                            Button {
                                onFocus(hit.qname)
                            } label: {
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(hit.qname).font(Typography.codeSmall)
                                        .foregroundStyle(ThemeColor.textPrimary)
                                        .lineLimit(1).truncationMode(.middle)
                                    Text(hit.file).font(Typography.caption2)
                                        .foregroundStyle(ThemeColor.textTertiary)
                                        .lineLimit(1).truncationMode(.head)
                                }
                                .padding(.horizontal, Spacing.sm).padding(.vertical, Spacing.xs)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .help("Focus: re-root the canvas at \(hit.qname)")
                        }
                    }
                }
                .frame(maxHeight: 220)
            }
        }
    }

    // MARK: - User-added projects (Task #2)

    /// The active graph's honesty card for the bundled demo (loaded but not a
    /// user-added project, so it has no list row of its own).
    private func activeDemoCard(_ p: Project) -> some View {
        Card(padding: Spacing.md) {
            VStack(alignment: .leading, spacing: Spacing.sm) {
                HStack {
                    Text(p.name).font(Typography.headline).foregroundStyle(ThemeColor.textPrimary)
                    Spacer()
                    StatusPill("Viewing", tone: .accent, showsDot: true)
                }
                provenanceSection(p)
            }
        }
        .overlay(RoundedRectangle(cornerRadius: Radii.card).strokeBorder(ThemeColor.accent, lineWidth: 1.5))
    }

    /// The provenance-honesty block reused by the active project's card: "N nodes
    /// in view", the LSP-vs-guessed bar, the % label, and the actionable prompt
    /// when nothing is resolved yet.
    @ViewBuilder private func provenanceSection(_ p: Project) -> some View {
        Text("\(p.nodeCount) nodes in view · \(p.freshness.label)")
            .font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
        provenanceBar(lsp: p.lspFraction, facade: p.facadeFraction)
        // Honest breakdown: total resolved = LSP + source (types, facade/Eloquent),
        // with the source share called out when present.
        Text(p.facadeFraction > 0
             ? "\(Int(p.resolvedFraction * 100))% resolved · \(Int(p.facadeFraction * 100))% from source"
             : "\(Int(p.lspFraction * 100))% LSP-resolved")
            .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
        // The "syntactic-only, run --resolve" prompt only when NOTHING resolved.
        if p.resolvedFraction == 0 {
            LspActionRow(status: client.intelephenseStatus)
        }
    }

    /// A tracked-project row. `active` is non-nil when this is the project whose
    /// graph is currently loaded — the row is then accent-bordered, badged
    /// "Viewing", and carries the provenance bar, so there is no separate
    /// "viewing" card duplicating it.
    private func indexedProjectCard(_ ip: IndexedProject, active: Project?) -> some View {
        Card(padding: Spacing.md) {
            VStack(alignment: .leading, spacing: Spacing.sm) {
                HStack {
                    Text(ip.name).font(Typography.headline)
                        .foregroundStyle(ThemeColor.textPrimary).lineLimit(1)
                    if active != nil {
                        StatusPill("Viewing", tone: .accent, showsDot: true)
                    }
                    Spacer()
                    jobStatusPill(ip.jobState)
                }
                Text(ip.repoURL.path).font(Typography.caption2)
                    .foregroundStyle(ThemeColor.textTertiary).lineLimit(1).truncationMode(.middle)

                if let p = active {
                    provenanceSection(p)
                }

                jobStateDetail(ip)

                // Compact action row so the card never forces the sidebar wider
                // than its column: "View" keeps its label (the primary action);
                // re-index/remove are icon-only with tooltips.
                HStack(spacing: Spacing.sm) {
                    Button {
                        Task { await client.loadProject(ip) }
                    } label: {
                        Label("View", systemImage: "point.3.connected.trianglepath.dotted")
                    }
                    .buttonStyle(.borderedProminent).controlSize(.small)
                    .disabled(isRunning(ip.jobState) || ip.lastNodes == nil)
                    .help(ip.lastNodes == nil ? "Index this project first" : "Show this project's graph in the canvas")

                    Spacer(minLength: Spacing.xs)

                    Button {
                        client.reindex(ip.id)
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .buttonStyle(.bordered).controlSize(.small)
                    .disabled(isRunning(ip.jobState))
                    .help("Re-index this project")
                    .accessibilityLabel("Re-index \(ip.name)")

                    Button(role: .destructive) {
                        client.remove(ip.id)
                    } label: {
                        Image(systemName: "minus.circle")
                    }
                    .buttonStyle(.bordered).controlSize(.small)
                    .disabled(isRunning(ip.jobState))
                    .help("Remove this project (source files untouched)")
                    .accessibilityLabel("Remove \(ip.name)")
                }
            }
        }
        .overlay {
            if active != nil {
                RoundedRectangle(cornerRadius: Radii.card)
                    .strokeBorder(ThemeColor.accent, lineWidth: 1.5)
            }
        }
    }

    @ViewBuilder
    private func jobStateDetail(_ ip: IndexedProject) -> some View {
        switch ip.jobState {
        case .running(let detail):
            HStack(spacing: Spacing.sm) {
                ProgressView().controlSize(.small)
                Text(detail).font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary).lineLimit(1)
            }
        case .done:
            if let n = ip.lastNodes, let e = ip.lastEdges {
                Text("\(n) nodes · \(e) edges\(ip.resolvedWithLsp ? " · LSP-resolved" : "")")
                    .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
            }
        case .failed(let message):
            Text(message).font(Typography.caption2).foregroundStyle(ThemeColor.danger).lineLimit(3)
        case .idle:
            if let n = ip.lastNodes {
                Text("\(n) nodes (last index)").font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
            } else {
                Text("Not indexed yet").font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
            }
        }
    }

    private func jobStatusPill(_ state: IndexJobState) -> some View {
        switch state {
        case .idle: return StatusPill("idle", tone: .neutral)
        case .running: return StatusPill("indexing…", tone: .accent)
        case .done: return StatusPill("indexed", tone: .success)
        case .failed: return StatusPill("failed", tone: .danger)
        }
    }

    private func isRunning(_ state: IndexJobState) -> Bool {
        if case .running = state { return true }
        return false
    }
}

/// The actionable "0% LSP-resolved" prompt (Task #3). Distinguishes intelephense
/// genuinely missing (needs an install) from present-but-unused (the index just
/// needs `--resolve`) — collapsing the two into one message would tell an
/// honest-provenance user with intelephense already on PATH to install
/// something they already have.
private struct LspActionRow: View {
    let status: IntelephenseStatus
    @State private var copied = false

    private static let installCommand = "npm install -g intelephense"
    private static let docsURL = URL(string: "https://www.npmjs.com/package/intelephense")!

    var body: some View {
        switch status {
        case .unknown:
            EmptyView()
        case .missing:
            row(message: "PHP resolution unavailable — intelephense not detected.", showsInstall: true)
        case .present:
            row(message: "Syntactic-only index — run with --resolve for type-resolved PHP edges.",
                showsInstall: false)
        }
    }

    private func row(message: String, showsInstall: Bool) -> some View {
        HStack(alignment: .top, spacing: Spacing.sm) {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 11))
                .foregroundStyle(ThemeColor.warning)
                .padding(.top, 1)
            VStack(alignment: .leading, spacing: Spacing.xs) {
                Text(message).font(Typography.caption).foregroundStyle(ThemeColor.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: Spacing.sm) {
                    if showsInstall {
                        Button {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(Self.installCommand, forType: .string)
                            copied = true
                            DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { copied = false }
                        } label: {
                            Label(copied ? "Copied" : "Install", systemImage: copied ? "checkmark" : "arrow.down.circle")
                        }
                        .buttonStyle(.bordered).controlSize(.small)
                        .help(Self.installCommand)
                    }
                    Button {
                        NSWorkspace.shared.open(Self.docsURL)
                    } label: {
                        Text("Learn more").font(Typography.caption)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(ThemeColor.accent)
                }
            }
        }
        .padding(Spacing.sm)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ThemeColor.warningSubtle, in: RoundedRectangle(cornerRadius: Radii.control))
    }
}

/// Inspector — the selected symbol, as fleet cards. Populates for BOTH a real
/// node in the current subgraph (`layer`/`callers`/`callees`/`covered` known
/// directly) and a bucket member selected before being focused into the graph
/// (`layer`/`covered` unknown — `callers`/`callees` come from `greda trace`,
/// `isLoadingMetrics` while that runs). `projectName` fixes the resource URI
/// hardcoded to "koel-app" regardless of the loaded project.
struct InspectorView: View {
    let projectName: String
    let selection: SelectedSymbol?
    let layer: Int?
    let callers: Int?
    let callees: Int?
    let covered: Bool?
    var isLoadingMetrics: Bool = false
    /// Git blame + co-change partners for `selection`'s defining file
    /// (docs/ux-design.md: "last touched" + `FILE_CHANGES_WITH`). nil while
    /// loading, absent a live db + repo, or `selection` has no file — the
    /// section renders an honest placeholder rather than fabricating either.
    var symbolInfo: SymbolInfo? = nil
    /// Re-root the canvas at the selected symbol ("Focus" affordance, Task #2).
    var onFocus: (() -> Void)? = nil

    var body: some View {
        Group {
            if let s = selection {
                SnapshotAwareScroll {
                    VStack(alignment: .leading, spacing: Spacing.lg) {
                        Card {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                HStack {
                                    SectionLabel("Symbol")
                                    Spacer()
                                    if let onFocus {
                                        Button(action: onFocus) {
                                            Label("Focus", systemImage: "scope")
                                        }
                                        .buttonStyle(.bordered).controlSize(.small)
                                        .help("Re-root the canvas at this symbol")
                                    }
                                }
                                Text(s.qname).font(Typography.code)
                                    .foregroundStyle(ThemeColor.textPrimary).textSelection(.enabled)
                                if let file = s.file {
                                    Text(file).font(Typography.caption)
                                        .foregroundStyle(ThemeColor.textTertiary).textSelection(.enabled)
                                }
                                HStack(spacing: Spacing.md) {
                                    metric("layer", layer.map { "\($0)" } ?? "—")
                                    metric("callers", metricText(callers))
                                    metric("callees", metricText(callees))
                                }
                            }
                        }
                        Card {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                SectionLabel("Last touched", systemImage: "clock")
                                if let blame = symbolInfo?.blame {
                                    Text("\(blame.author) · \(blame.relative) · \(String(blame.commit.prefix(7)))")
                                        .font(Typography.caption).foregroundStyle(ThemeColor.textSecondary)
                                        .textSelection(.enabled)
                                } else {
                                    Text("—").font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                                }
                            }
                        }
                        if let cochange = symbolInfo?.cochange, !cochange.isEmpty {
                            Card {
                                VStack(alignment: .leading, spacing: Spacing.sm) {
                                    SectionLabel("Changes with", systemImage: "arrow.triangle.branch")
                                    VStack(alignment: .leading, spacing: Spacing.xs) {
                                        ForEach(cochange) { c in
                                            HStack {
                                                Text(c.file).font(Typography.caption)
                                                    .foregroundStyle(ThemeColor.textSecondary)
                                                    .lineLimit(1).truncationMode(.middle)
                                                Spacer(minLength: Spacing.xs)
                                                Text("\(c.pct)%").font(Typography.caption)
                                                    .foregroundStyle(ThemeColor.textTertiary)
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Card {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                SectionLabel("Test coverage")
                                if let covered {
                                    StatusPill(covered ? "covered" : "no coverage",
                                               tone: covered ? .success : .danger)
                                } else {
                                    Text("Focus this symbol to see its coverage.")
                                        .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                                }
                            }
                        }
                        Card {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                SectionLabel("Resource")
                                HStack {
                                    Text(resourceURI(s)).font(Typography.codeSmall)
                                        .foregroundStyle(ThemeColor.textSecondary).textSelection(.enabled)
                                        .lineLimit(1).truncationMode(.middle)
                                    Spacer(minLength: Spacing.xs)
                                    Button {
                                        NSPasteboard.general.clearContents()
                                        NSPasteboard.general.setString(resourceURI(s), forType: .string)
                                    } label: {
                                        Label("Copy", systemImage: "doc.on.doc").font(Typography.caption)
                                    }
                                    .buttonStyle(.bordered).controlSize(.small).help("Copy resource URI")
                                }
                            }
                        }
                    }
                    .padding(Spacing.lg)
                }
            } else {
                VStack(spacing: Spacing.sm) {
                    Image(systemName: "cursorarrow.rays").font(.system(size: 22))
                        .foregroundStyle(ThemeColor.textTertiary)
                    Text("Select a node").font(Typography.callout)
                        .foregroundStyle(ThemeColor.textTertiary)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ThemeColor.surface)
    }

    private func metricText(_ v: Int?) -> String {
        if let v { return "\(v)" }
        return isLoadingMetrics ? "…" : "—"
    }

    private func resourceURI(_ s: SelectedSymbol) -> String {
        if let id = s.nodeId { return "greda://\(projectName)/\(id)" }
        return "greda://\(projectName)/\(s.qname)"
    }

    private func metric(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(value).font(Typography.title3).foregroundStyle(ThemeColor.textPrimary)
            Text(label).font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
        }
    }
}
