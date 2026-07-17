import SwiftUI

/// Renders the layered-DAG positions the engine computed. SwiftUI `Canvas` up to
/// ~3k nodes (docs/ux-design.md). Edge style = provenance. This view draws; it
/// does not compute any coordinate — every x/y comes from `greda_core::layout`.
///
/// Star-topology defence (S7 readability fix): a hub with a huge inbound-caller
/// fan-in has its callers pre-clustered into synthetic **bucket** nodes by the
/// engine (`greda-cli/src/ui_export.rs`, before layout runs — see its module
/// docs). Bucket nodes carry `id < 0` and, when `nodes` is supplied, `kind ==
/// "bucket"` plus a `label`/`count` for display; this view renders them as a
/// distinct marker instead of an ordinary node circle.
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
    /// Explicit size for offscreen snapshots (GeometryReader collapses in ImageRenderer).
    var snapshotSize: CGSize? = nil

    @Environment(\.isSnapshot) private var isSnapshot
    @State private var scale: CGFloat = 1
    @State private var offset: CGSize = .zero
    @State private var dragBase: CGSize = .zero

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

    private var bbox: (minX: Double, minY: Double, maxX: Double, maxY: Double) {
        var a = (Double.infinity, Double.infinity, -Double.infinity, -Double.infinity)
        for p in positions {
            a.0 = min(a.0, p.x); a.1 = min(a.1, p.y)
            a.2 = max(a.2, p.x); a.3 = max(a.3, p.y)
        }
        return a
    }

    var body: some View {
        if isSnapshot, let sz = snapshotSize {
            canvas(size: sz).frame(width: sz.width, height: sz.height)
        } else {
            GeometryReader { geo in
                canvas(size: geo.size)
                    .gesture(
                        DragGesture()
                            .onChanged { v in offset = CGSize(width: dragBase.width + v.translation.width,
                                                              height: dragBase.height + v.translation.height) }
                            .onEnded { _ in dragBase = offset }
                    )
                    .gesture(MagnificationGesture().onChanged { scale = max(0.1, $0) })
            }
        }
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
    }
}
