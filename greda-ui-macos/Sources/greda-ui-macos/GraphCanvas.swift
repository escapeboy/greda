import SwiftUI

/// Renders the layered-DAG positions the engine computed. SwiftUI `Canvas` up to
/// ~3k nodes (docs/ux-design.md). Edge style = provenance. This view draws; it
/// does not compute any coordinate — every x/y comes from `greda_core::layout`.
struct GraphCanvas: View {
    let positions: [Position]
    let edges: [SubgraphEdge]
    let rootId: Int
    /// Blast mode overlays test-coverage rings and depth shading.
    var blast: Bool = false
    var coveredIds: Set<Int> = []
    var onPick: ((Position) -> Void)? = nil

    @State private var scale: CGFloat = 1
    @State private var offset: CGSize = .zero
    @State private var dragBase: CGSize = .zero

    private var posById: [Int: Position] {
        Dictionary(uniqueKeysWithValues: positions.map { ($0.id, $0) })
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
        GeometryReader { geo in
            let map = posById
            let box = bbox
            let gw = max(box.maxX - box.minX, 1), gh = max(box.maxY - box.minY, 1)
            let pad = 40.0
            let fit = min((geo.size.width - pad * 2) / gw, (geo.size.height - pad * 2) / gh)
            let s = fit * scale
            let tx = pad - box.minX * s + offset.width
            let ty = pad - box.minY * s + offset.height

            Canvas { ctx, _ in
                // Edges, grouped by provenance style.
                for e in edges {
                    guard let a = map[e.src], let b = map[e.dst] else { continue }
                    var path = Path()
                    path.move(to: CGPoint(x: a.x * s + tx, y: a.y * s + ty))
                    path.addLine(to: CGPoint(x: b.x * s + tx, y: b.y * s + ty))
                    let kind = EdgeStyleKind.forProvenance(e.provenance)
                    let color: Color = kind == .solid ? .accentColor
                        : kind == .dotted ? .orange : .purple
                    let style: StrokeStyle
                    switch kind {
                    case .solid: style = StrokeStyle(lineWidth: 1)
                    case .dashed: style = StrokeStyle(lineWidth: 1, dash: [6, 4])
                    case .dotted: style = StrokeStyle(lineWidth: 1, dash: [2, 3])
                    }
                    ctx.stroke(path, with: .color(color.opacity(blast ? 0.25 : 0.5)), style: style)
                }
                // Nodes.
                let r: CGFloat = 5
                for p in positions {
                    let cx = p.x * s + tx, cy = p.y * s + ty
                    let isRoot = p.id == rootId
                    let rect = CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2)
                    let fill: Color = isRoot ? .accentColor : .secondary
                    ctx.fill(Path(ellipseIn: rect), with: .color(fill))
                    if blast {
                        let ring = coveredIds.contains(p.id) ? Color.green : Color.red
                        let ringRect = CGRect(x: cx - r - 3, y: cy - r - 3, width: (r + 3) * 2, height: (r + 3) * 2)
                        ctx.stroke(Path(ellipseIn: ringRect), with: .color(ring), lineWidth: 2)
                    }
                }
            }
            .background(Color(.windowBackgroundColor))
            .gesture(
                DragGesture()
                    .onChanged { v in offset = CGSize(width: dragBase.width + v.translation.width,
                                                      height: dragBase.height + v.translation.height) }
                    .onEnded { _ in dragBase = offset }
            )
            .gesture(
                MagnificationGesture().onChanged { scale = max(0.1, $0) }
            )
        }
    }
}
