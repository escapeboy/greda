import SwiftUI

// The three non-canvas views + the sidebar. Four views total, no more.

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
        ScrollView {
            Text("Communities (proxy: namespace prefix), sized by node count.")
                .foregroundStyle(.secondary).font(.caption)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 6)
            let cols = [GridItem(.adaptive(minimum: 120), spacing: 8)]
            LazyVGrid(columns: cols, alignment: .leading, spacing: 8) {
                ForEach(communities, id: \.name) { c in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(c.name).fontWeight(.semibold).lineLimit(1)
                        Text("\(c.count) symbols").foregroundStyle(.secondary).font(.caption)
                    }
                    .padding(10)
                    .background(RoundedRectangle(cornerRadius: 10).fill(Color(.controlBackgroundColor)))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color(.separatorColor)))
                }
            }
        }
        .padding()
    }
}

/// Routes — a TABLE, never a graph. koel registers routes dynamically, so the
/// syntactic index has no Route nodes; the table shows the honest empty state
/// rather than inventing rows. For a codebase with static routes it lists
/// method / path / handler / depth / touches-DB / has-test.
struct RoutesView: View {
    let nodes: [SubgraphNode]
    let coveredIds: Set<Int>

    private var handlers: [SubgraphNode] {
        nodes.filter { $0.qname.contains("Controller") }
    }

    var body: some View {
        if handlers.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                Text("No Route nodes indexed for koel-app.").fontWeight(.semibold)
                Text("Routes are registered dynamically; syntactic extraction sees no route table. For a codebase with static routes this table lists method / path / handler / call depth / touches-DB / has-test.")
                    .foregroundStyle(.secondary)
            }
            .padding().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            Table(handlers) {
                TableColumn("Handler") { Text($0.qname).font(.system(.body, design: .monospaced)) }
                TableColumn("Has test") { n in
                    Text(coveredIds.contains(n.id) ? "🟢" : "🔴")
                }
            }
        }
    }
}

/// Sidebar — projects with index freshness, node count, and the provenance
/// honesty bar (LSP-resolved vs guessed).
struct SidebarView: View {
    let project: Project?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Greda").font(.headline)
            if let p = project {
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Circle().fill(p.fresh ? .green : .yellow).frame(width: 8, height: 8)
                        Text(p.name).fontWeight(.semibold)
                    }
                    Text("\(p.nodeCount) nodes").foregroundStyle(.secondary).font(.caption)
                    GeometryReader { geo in
                        HStack(spacing: 0) {
                            Rectangle().fill(Color.accentColor).frame(width: geo.size.width * p.lspFraction)
                            Rectangle().fill(Color.purple).frame(width: geo.size.width * (1 - p.lspFraction))
                        }
                    }
                    .frame(height: 8).clipShape(RoundedRectangle(cornerRadius: 4))
                    Text("\(Int(p.lspFraction * 100))% LSP-resolved")
                        .foregroundStyle(.secondary).font(.caption)
                }
                .padding(10)
                .background(RoundedRectangle(cornerRadius: 8).fill(Color(.controlBackgroundColor)))
            }
            Spacer()
        }
        .padding()
        .frame(minWidth: 200)
    }
}

/// Inspector — the selected symbol.
struct InspectorView: View {
    let node: SubgraphNode?
    let position: Position?
    let callers: Int
    let callees: Int
    let covered: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let n = node {
                Text(n.qname).font(.headline).textSelection(.enabled)
                Text("layer \(position?.layer ?? 0) · callers \(callers) · callees \(callees)")
                    .foregroundStyle(.secondary)
                Text("test coverage: \(covered ? "🟢 covered" : "🔴 none")")
                Label("greda://koel-app/\(n.id)", systemImage: "link").textSelection(.enabled)
            } else {
                Text("Select a node").foregroundStyle(.secondary)
            }
            Spacer()
        }
        .padding().frame(minWidth: 220)
    }
}
