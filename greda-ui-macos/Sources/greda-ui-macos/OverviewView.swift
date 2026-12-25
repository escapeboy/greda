import SwiftUI

// The Overview: the project "from above". Modules (directories) are cards in
// layers, and every arrow goes from a module to what it uses. So entry points are
// at the top and the foundation is at the bottom. The engine computes the layers
// (`greda_core::layout::module_layers`); this view only fits the rows to the window.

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
        case "routes": return .app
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
        case .external: return "external"
        case .other: return "other"
        }
    }
}

struct OverviewView: View {
    let graph: ModuleGraph
    /// Re-root the call chain at a module's representative symbol.
    var onOpenModule: ((_ entry: String) -> Void)? = nil
    /// Select a module, or nothing.
    var onSelectModule: ((ModuleNode?) -> Void)? = nil
    var selectedModuleId: Int? = nil
    var snapshotSize: CGSize? = nil

    @Environment(\.isSnapshot) private var isSnapshot
    /// Tests use nearly everything, and external code is not the project: both hide
    /// the structure, so tests start hidden and external code is never shown.
    @State private var hidden: Set<ModuleGroup> = [.tests]
    @State private var hovered: Int?

    private static let card = CGSize(width: 148, height: 48)
    private static let gap: CGFloat = 14
    private static let margin: CGFloat = 20

    private var groups: [ModuleGroup] {
        let present = Set(graph.modules.filter { !$0.isExternal }.map { ModuleGroup.of($0.name) })
        return ModuleGroup.allCases.filter { present.contains($0) }
    }
    private var shown: [ModuleNode] {
        graph.modules.filter { !$0.isExternal && !hidden.contains(ModuleGroup.of($0.name)) }
    }
    private var edges: [ModuleEdge] {
        let ids = Set(shown.map(\.id))
        return graph.edges.filter { ids.contains($0.from) && ids.contains($0.to) }
    }

    var body: some View {
        let edges = self.edges
        let linked = Set(edges.flatMap { [$0.from, $0.to] })
        let mapped = shown.filter { linked.contains($0.id) }
        let alone = shown.filter { !linked.contains($0.id) }
        VStack(alignment: .leading, spacing: 0) {
            header(modules: shown.count, dependencies: edges.count)
            Divider()
            if mapped.isEmpty {
                Text(shown.isEmpty ? "No modules match the filters." : "No dependencies between modules were found.")
                    .font(Typography.callout).foregroundStyle(ThemeColor.textTertiary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if isSnapshot, let size = snapshotSize {
                map(mapped, edges, in: CGSize(width: size.width, height: size.height - 150))
            } else {
                GeometryReader { geo in
                    ScrollView(.vertical) { map(mapped, edges, in: geo.size) }
                }
            }
            Divider()
            footer(edges: edges, alone: alone)
        }
        .background(ThemeColor.canvasSurface)
    }

    // MARK: header and footer

    private func header(modules: Int, dependencies: Int) -> some View {
        HStack(spacing: Spacing.sm) {
            SectionLabel("\(modules) modules · \(dependencies) dependencies", systemImage: "square.stack.3d.up")
            Spacer(minLength: Spacing.sm)
            ForEach(groups) { group in
                let on = !hidden.contains(group)
                Button {
                    if on { hidden.insert(group) } else { hidden.remove(group) }
                } label: {
                    HStack(spacing: 4) {
                        Circle().fill(group.color).frame(width: 7, height: 7)
                        Text(group.label).font(Typography.caption).lineLimit(1)
                    }
                    .padding(.horizontal, Spacing.sm).padding(.vertical, 3)
                    .background(on ? ThemeColor.surfaceHover : Color.clear, in: Capsule())
                    .overlay(Capsule().strokeBorder(ThemeColor.borderSubtle, lineWidth: 1))
                    .foregroundStyle(on ? ThemeColor.textPrimary : ThemeColor.textTertiary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(group.label) modules")
                .accessibilityValue(on ? "shown" : "hidden")
            }
        }
        .padding(.horizontal, Spacing.lg).padding(.vertical, Spacing.sm)
        .background(ThemeColor.background)
    }

    private func footer(edges: [ModuleEdge], alone: [ModuleNode]) -> some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            if let m = shown.first(where: { $0.id == selectedModuleId }) {
                HStack {
                    Text(m.name).font(Typography.headline).foregroundStyle(ThemeColor.textPrimary)
                    Text("\(m.symbols) symbols").font(Typography.caption).foregroundStyle(ThemeColor.textTertiary)
                    Spacer()
                    if let entry = m.entry, let onOpenModule {
                        Button("Open call chain") { onOpenModule(entry) }.controlSize(.small)
                    }
                }
                relation("Uses", ThemeColor.accent, edges.filter { $0.from == m.id }.map { ($0.to, $0.weight) })
                relation("Used by", ThemeColor.warning, edges.filter { $0.to == m.id }.map { ($0.from, $0.weight) })
            } else {
                Text("Arrows go from a module to what it uses. Click a module to see its dependencies.")
                    .font(Typography.caption).foregroundStyle(ThemeColor.textSecondary)
                if !alone.isEmpty || graph.overflow > 0 {
                    let names = alone.isEmpty ? "" : "No dependencies found: " + alone.map(\.name).joined(separator: ", ") + ". "
                    Text(names + (graph.overflow > 0 ? "\(graph.overflow) smaller modules are not shown." : ""))
                        .font(Typography.caption).foregroundStyle(ThemeColor.textTertiary).lineLimit(2)
                }
            }
        }
        .padding(.horizontal, Spacing.lg).padding(.vertical, Spacing.sm)
        .frame(maxWidth: .infinity, minHeight: 72, alignment: .topLeading)
        .background(ThemeColor.background)
    }

    private func relation(_ title: String, _ color: Color, _ others: [(id: Int, weight: Int)]) -> some View {
        let names = Dictionary(uniqueKeysWithValues: graph.modules.map { ($0.id, $0.name) })
        let list = others.sorted { ($1.weight, $0.id) < ($0.weight, $1.id) }
            .map { "\(names[$0.id] ?? "?") \($0.weight)" }.joined(separator: " · ")
        return HStack(alignment: .firstTextBaseline, spacing: Spacing.xs) {
            Circle().fill(color).frame(width: 7, height: 7)
            Text(title).foregroundStyle(ThemeColor.textSecondary)
            Text(list.isEmpty ? "nothing" : list).foregroundStyle(ThemeColor.textPrimary).lineLimit(2)
        }
        .font(Typography.caption)
    }

    // MARK: map

    /// The centre of every card. A layer wider than the window takes several rows.
    private func place(_ modules: [ModuleNode], in size: CGSize) -> (centres: [Int: CGPoint], height: CGFloat, step: CGFloat) {
        let stride = Self.card.width + Self.gap
        let perRow = max(1, Int((size.width - 2 * Self.margin + Self.gap) / stride))
        let layers = Dictionary(grouping: modules) { $0.layer ?? 0 }
        var rows: [[ModuleNode]] = []
        for layer in layers.keys.sorted(by: >) {
            let members = layers[layer]!.sorted { ($0.order ?? $0.id) < ($1.order ?? $1.id) }
            let count = (members.count + perRow - 1) / perRow
            let length = (members.count + count - 1) / count
            for start in Swift.stride(from: 0, to: members.count, by: length) {
                rows.append(Array(members[start..<min(start + length, members.count)]))
            }
        }
        let free = size.height - 2 * Self.margin - CGFloat(rows.count) * Self.card.height
        let space = min(max(free / CGFloat(max(rows.count - 1, 1)), 34), 96)
        let used = CGFloat(rows.count) * Self.card.height + CGFloat(rows.count - 1) * space
        let top = max((size.height - used) / 2, Self.margin)
        var centres: [Int: CGPoint] = [:]
        for (r, row) in rows.enumerated() {
            let width = CGFloat(row.count) * stride - Self.gap
            for (c, module) in row.enumerated() {
                centres[module.id] = CGPoint(
                    x: (size.width - width) / 2 + CGFloat(c) * stride + Self.card.width / 2,
                    y: top + CGFloat(r) * (Self.card.height + space) + Self.card.height / 2)
            }
        }
        return (centres, max(size.height, used + 2 * Self.margin), Self.card.height + space)
    }

    private func map(_ modules: [ModuleNode], _ edges: [ModuleEdge], in size: CGSize) -> some View {
        let (centres, height, step) = place(modules, in: size)
        let focus = [hovered, selectedModuleId].compactMap { $0 }.first { centres[$0] != nil }
        let near = Set(edges.filter { $0.from == focus || $0.to == focus }.flatMap { [$0.from, $0.to] })
        return ZStack(alignment: .topLeading) {
            Canvas { ctx, _ in
                let heaviest = Double(max(edges.map(\.weight).max() ?? 1, 1))
                // The highlighted arrows are drawn last, over the others.
                for e in edges.sorted(by: { !($0.from == focus || $0.to == focus) && ($1.from == focus || $1.to == focus) }) {
                    guard let a = centres[e.from], let b = centres[e.to] else { continue }
                    // An arrow that skips a row passes behind cards: quieter until asked for.
                    let skips = abs(b.y - a.y) > step * 1.5
                    let color = focus == nil ? ThemeColor.textTertiary.opacity(skips ? 0.18 : 0.6)
                        : e.from == focus ? ThemeColor.accent
                        : e.to == focus ? ThemeColor.warning
                        : ThemeColor.textTertiary.opacity(0.10)
                    draw(ctx, from: a, to: b, color: color, width: 1 + 2.5 * (Double(e.weight) / heaviest).squareRoot())
                }
            }
            .frame(width: size.width, height: height)
            .contentShape(Rectangle())
            .onTapGesture { onSelectModule?(nil) }
            .accessibilityHidden(true)
            ForEach(modules) { m in
                if let c = centres[m.id] {
                    card(m, dimmed: focus != nil && m.id != focus && !near.contains(m.id))
                        .position(c)
                }
            }
        }
        .frame(width: size.width, height: height)
    }

    private func draw(_ ctx: GraphicsContext, from a: CGPoint, to b: CGPoint, color: Color, width: Double) {
        let down: CGFloat = b.y > a.y ? 1 : -1
        let start = CGPoint(x: a.x, y: a.y + down * Self.card.height / 2)
        let tip = CGPoint(x: b.x, y: b.y - down * Self.card.height / 2 - down * 2)
        let end = CGPoint(x: tip.x, y: tip.y - down * 5)
        let bend = max(abs(end.y - start.y) / 2, 18) * down
        var line = Path()
        line.move(to: start)
        line.addCurve(to: end, control1: CGPoint(x: start.x, y: start.y + bend),
                      control2: CGPoint(x: end.x, y: end.y - bend))
        ctx.stroke(line, with: .color(color), lineWidth: width)
        var head = Path()
        head.move(to: tip)
        head.addLine(to: CGPoint(x: tip.x - 4, y: end.y))
        head.addLine(to: CGPoint(x: tip.x + 4, y: end.y))
        head.closeSubpath()
        ctx.fill(head, with: .color(color))
    }

    private func card(_ m: ModuleNode, dimmed: Bool) -> some View {
        let parts = m.name.split(separator: "/").map(String.init)
        let detail = "\(m.files) \(m.files == 1 ? "file" : "files")"
        let selected = m.id == selectedModuleId
        return Button {
            onSelectModule?(selected ? nil : m)
        } label: {
            HStack(spacing: Spacing.sm) {
                RoundedRectangle(cornerRadius: 2).fill(ModuleGroup.of(m.name).color).frame(width: 4)
                VStack(alignment: .leading, spacing: 1) {
                    Text(parts.last ?? m.name).font(Typography.headline)
                        .foregroundStyle(ThemeColor.textPrimary)
                    Text(parts.count > 1 ? "\(parts[0]) · \(detail)" : detail).font(Typography.caption)
                        .foregroundStyle(ThemeColor.textSecondary)
                }
                .lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 0)
            }
            .padding(Spacing.sm)
            .frame(width: Self.card.width, height: Self.card.height)
            .background(selected ? ThemeColor.surfaceSelected : ThemeColor.surfaceRaised,
                        in: RoundedRectangle(cornerRadius: Radii.md))
            .overlay(RoundedRectangle(cornerRadius: Radii.md)
                .strokeBorder(selected ? ThemeColor.accent : ThemeColor.borderStrong, lineWidth: selected ? 2 : 1))
            .opacity(dimmed ? 0.35 : 1)
            // An arrow must not show through a dimmed card.
            .background(ThemeColor.canvasSurface, in: RoundedRectangle(cornerRadius: Radii.md))
        }
        .buttonStyle(.plain)
        .onHover { inside in
            if inside { hovered = m.id } else if hovered == m.id { hovered = nil }
        }
        .accessibilityLabel("\(m.name), \(m.symbols) symbols, \(detail)")
        .accessibilityHint("Shows what this module uses and what uses it")
    }
}
