import SwiftUI

// ImageRenderer (the offscreen snapshot path) does not lay out `ScrollView`
// content — it renders blank. `isSnapshot` lets scroll-based views fall back to a
// plain stack for rendering, while the live app keeps real scrolling.
private struct IsSnapshotKey: EnvironmentKey {
    static let defaultValue = false
}

extension EnvironmentValues {
    var isSnapshot: Bool {
        get { self[IsSnapshotKey.self] }
        set { self[IsSnapshotKey.self] = newValue }
    }
}

/// A `ScrollView` in the live app; a plain top-aligned stack when snapshotting
/// (so ImageRenderer captures the content).
struct SnapshotAwareScroll<Content: View>: View {
    @Environment(\.isSnapshot) private var isSnapshot
    let axes: Axis.Set
    @ViewBuilder let content: () -> Content

    init(_ axes: Axis.Set = .vertical, @ViewBuilder content: @escaping () -> Content) {
        self.axes = axes
        self.content = content
    }

    var body: some View {
        if isSnapshot {
            content().frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            ScrollView(axes) { content() }
        }
    }
}
