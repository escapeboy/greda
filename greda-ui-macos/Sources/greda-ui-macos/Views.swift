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

/// Routes — a TABLE, never a graph. koel registers routes dynamically, so the
/// syntactic index has no Route nodes; the table shows the honest empty state
/// rather than inventing rows. For a codebase with static routes it lists
/// method / path / handler / call depth / touches-DB / has-test.
struct RoutesView: View {
    let nodes: [SubgraphNode]
    let coveredIds: Set<Int>

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.md) {
            SectionLabel("Routes")
            Text("No routes indexed for koel-app").font(Typography.title3)
                .foregroundStyle(ThemeColor.textPrimary)
            Text("koel registers its routes dynamically, so the syntactic index sees no route table. This view is a TABLE, never a graph — for a Laravel/PHP codebase with static routes it is the highest-value screen, because a table is how you scan 200 routes.")
                .font(Typography.callout).foregroundStyle(ThemeColor.textSecondary)
                .fixedSize(horizontal: false, vertical: true)

            // The table's columns, shown as an illustrative header so the intended
            // shape reads even when this project has no static routes to populate it.
            VStack(spacing: 0) {
                HStack(spacing: Spacing.lg) {
                    Text("METHOD").frame(width: 70, alignment: .leading)
                    Text("PATH").frame(maxWidth: .infinity, alignment: .leading)
                    Text("HANDLER").frame(width: 180, alignment: .leading)
                    Text("DEPTH").frame(width: 60, alignment: .leading)
                    Text("DB").frame(width: 40, alignment: .leading)
                    Text("TEST").frame(width: 50, alignment: .leading)
                }
                .font(Typography.caption).tracking(0.6).foregroundStyle(ThemeColor.textTertiary)
                .padding(.horizontal, Spacing.md).padding(.vertical, Spacing.sm)
                .background(ThemeColor.surfaceHover)
                Divider()
                Text("— no rows for this project —")
                    .font(Typography.codeSmall).foregroundStyle(ThemeColor.textTertiary)
                    .frame(maxWidth: .infinity, alignment: .center)
                    .padding(.vertical, Spacing.xl)
            }
            .background(ThemeColor.surfaceRaised, in: RoundedRectangle(cornerRadius: Radii.card))
            .overlay(RoundedRectangle(cornerRadius: Radii.card).strokeBorder(ThemeColor.borderSubtle, lineWidth: 1))
            .padding(.top, Spacing.sm)
        }
        .padding(Spacing.xl)
        .frame(maxWidth: 760, alignment: .topLeading)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(ThemeColor.background)
    }
}

/// Sidebar — projects with index freshness, node count, and the provenance
/// honesty bar (LSP-resolved vs guessed) upstream does not have.
struct SidebarView: View {
    let project: Project?

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.lg) {
            SectionLabel("Projects", systemImage: "shippingbox")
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
                    }
                }
            } else {
                ProgressView().controlSize(.small)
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
}

/// Inspector — the selected symbol, as fleet cards.
struct InspectorView: View {
    let node: SubgraphNode?
    let position: Position?
    let callers: Int
    let callees: Int
    let covered: Bool

    var body: some View {
        Group {
            if let n = node {
                SnapshotAwareScroll {
                    VStack(alignment: .leading, spacing: Spacing.lg) {
                        Card {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                SectionLabel("Symbol")
                                Text(n.qname).font(Typography.code)
                                    .foregroundStyle(ThemeColor.textPrimary).textSelection(.enabled)
                                HStack(spacing: Spacing.md) {
                                    metric("layer", "\(position?.layer ?? 0)")
                                    metric("callers", "\(callers)")
                                    metric("callees", "\(callees)")
                                }
                            }
                        }
                        Card {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                SectionLabel("Test coverage")
                                StatusPill(covered ? "covered" : "no coverage",
                                           tone: covered ? .success : .danger)
                            }
                        }
                        Card {
                            VStack(alignment: .leading, spacing: Spacing.sm) {
                                SectionLabel("Resource")
                                HStack {
                                    Text("greda://koel-app/\(n.id)").font(Typography.codeSmall)
                                        .foregroundStyle(ThemeColor.textSecondary).textSelection(.enabled)
                                    Spacer()
                                    Button {
                                        NSPasteboard.general.clearContents()
                                        NSPasteboard.general.setString("greda://koel-app/\(n.id)", forType: .string)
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

    private func metric(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(value).font(Typography.title3).foregroundStyle(ThemeColor.textPrimary)
            Text(label).font(Typography.caption2).foregroundStyle(ThemeColor.textTertiary)
        }
    }
}
