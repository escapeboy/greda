import SwiftUI

// The three non-canvas views + the sidebar and inspector. Four views total, no more.
// All styling flows through the fleet design tokens (Tokens.swift) so greda-ui-macos
// reads as one family with svod-ui-macos.

/// Architecture map — community boxes (namespace-prefix proxy until greda-core
/// exposes Louvain communities), sized by node count. The only big-picture view.
struct ArchitectureView: View {
    let nodes: [SubgraphNode]

    private var communities: [(name: String, count: Int)] {
        var groups: [String: Int] = [:]
        for n in nodes {
            let seg = n.qname.split(whereSeparator: { $0 == "\\" || $0 == "/" || $0 == ":" }).first.map(String.init) ?? "(root)"
            groups[String(seg.prefix(24)), default: 0] += 1
        }
        return groups.sorted { $0.value > $1.value }.prefix(24).map { ($0.key, $0.value) }
    }

    var body: some View {
        SnapshotAwareScroll {
            VStack(alignment: .leading, spacing: Spacing.md) {
                SectionLabel("Communities", systemImage: "square.grid.2x2")
                Text("Namespace-prefix proxy (koel's PHP graph carries no community edges yet), sized by node count.")
                    .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                let cols = [GridItem(.adaptive(minimum: 150), spacing: Spacing.md)]
                LazyVGrid(columns: cols, alignment: .leading, spacing: Spacing.md) {
                    ForEach(communities, id: \.name) { c in
                        Card(padding: Spacing.md) {
                            VStack(alignment: .leading, spacing: Spacing.xxs) {
                                Text(c.name).font(Typography.headline)
                                    .foregroundStyle(ThemeColor.textPrimary).lineLimit(1)
                                Text("\(c.count) symbols").font(Typography.caption)
                                    .foregroundStyle(ThemeColor.textTertiary)
                            }
                        }
                    }
                }
            }
            .padding(Spacing.xl)
        }
        .background(ThemeColor.background)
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
    }

    private func routeRow(_ r: RouteEntry) -> some View {
        HStack(spacing: Spacing.lg) {
            Text(r.method).font(Typography.codeSmall).foregroundStyle(methodColor(r.method))
                .frame(width: 70, alignment: .leading)
            Text(r.path).font(Typography.code).foregroundStyle(ThemeColor.textPrimary)
                .lineLimit(1).truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
            Text(r.handler).font(Typography.codeSmall).foregroundStyle(ThemeColor.textSecondary)
                .lineLimit(1).truncationMode(.tail)
                .frame(width: 220, alignment: .leading)
            Text("\(r.file):\(r.line)").font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
                .lineLimit(1).truncationMode(.head)
                .frame(width: 200, alignment: .leading)
        }
        .padding(.horizontal, Spacing.md).padding(.vertical, Spacing.xs)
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
            HStack(spacing: Spacing.lg) {
                Text("METHOD").frame(width: 70, alignment: .leading)
                Text("PATH").frame(maxWidth: .infinity, alignment: .leading)
                Text("HANDLER").frame(width: 220, alignment: .leading)
                Text("FILE").frame(width: 200, alignment: .leading)
            }
            .font(Typography.caption).tracking(0.6).foregroundStyle(ThemeColor.textTertiary)
            .padding(.horizontal, Spacing.md).padding(.vertical, Spacing.sm)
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
                    if let p = project {
                        Card(padding: Spacing.md) {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                HStack {
                                    Text(p.name).font(Typography.headline)
                                        .foregroundStyle(ThemeColor.textPrimary)
                                    Spacer()
                                    StatusPill(p.fresh ? "fresh" : "stale", tone: p.fresh ? .success : .warning)
                                }
                                Text("\(p.nodeCount) nodes").font(Typography.caption)
                                    .foregroundStyle(ThemeColor.textTertiary)
                                provenanceBar(p.lspFraction)
                                Text("\(Int(p.lspFraction * 100))% LSP-resolved")
                                    .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                                if p.lspFraction == 0 {
                                    LspActionRow(status: client.intelephenseStatus)
                                }
                            }
                        }
                    } else {
                        ProgressView().controlSize(.small)
                    }
                    ForEach(client.indexedProjects) { ip in
                        indexedProjectCard(ip)
                    }
                }
            }
            Spacer()
        }
        .padding(Spacing.md)
        .frame(minWidth: Spacing.sidebarMinWidth)
        .background(ThemeColor.surface)
    }

    private func provenanceBar(_ lsp: Double) -> some View {
        GeometryReader { geo in
            HStack(spacing: 0) {
                Rectangle().fill(ThemeColor.provLsp).frame(width: geo.size.width * lsp)
                Rectangle().fill(ThemeColor.provSyntactic).frame(width: geo.size.width * (1 - lsp))
            }
        }
        .frame(height: 8)
        .clipShape(RoundedRectangle(cornerRadius: Radii.xs))
        .overlay(RoundedRectangle(cornerRadius: Radii.xs).strokeBorder(ThemeColor.borderSubtle, lineWidth: 1))
        .accessibilityLabel("Provenance: \(Int(lsp * 100)) percent LSP-resolved")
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

    private func indexedProjectCard(_ ip: IndexedProject) -> some View {
        Card(padding: Spacing.md) {
            VStack(alignment: .leading, spacing: Spacing.sm) {
                HStack {
                    Text(ip.name).font(Typography.headline)
                        .foregroundStyle(ThemeColor.textPrimary).lineLimit(1)
                    Spacer()
                    jobStatusPill(ip.jobState)
                }
                Text(ip.repoURL.path).font(Typography.caption2)
                    .foregroundStyle(ThemeColor.textTertiary).lineLimit(1).truncationMode(.middle)

                jobStateDetail(ip)

                HStack(spacing: Spacing.sm) {
                    Button {
                        Task { await client.loadProject(ip) }
                    } label: {
                        Label("View", systemImage: "point.3.connected.trianglepath.dotted")
                    }
                    .buttonStyle(.borderedProminent).controlSize(.small)
                    .disabled(isRunning(ip.jobState) || ip.lastNodes == nil)
                    .help(ip.lastNodes == nil ? "Index this project first" : "Show this project's graph in the canvas")

                    Button {
                        client.reindex(ip.id)
                    } label: {
                        Label("Re-index", systemImage: "arrow.clockwise")
                    }
                    .buttonStyle(.bordered).controlSize(.small)
                    .disabled(isRunning(ip.jobState))

                    Button(role: .destructive) {
                        client.remove(ip.id)
                    } label: {
                        Label("Remove", systemImage: "minus.circle")
                    }
                    .buttonStyle(.bordered).controlSize(.small)
                    .disabled(isRunning(ip.jobState))
                    Spacer()
                }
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
                                    Spacer()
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
        .frame(minWidth: Spacing.inspectorMinWidth)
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
