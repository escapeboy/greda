import SwiftUI
import AppKit

/// Drives the Connect-an-agent pane. Holds the chosen repository (as a
/// security-scoped bookmark, ADR-0006) and performs the per-agent write — and
/// ONLY that, only when `connect(_:)` is called from an explicit button press.
@MainActor
final class ConnectModel: ObservableObject {
    @Published var repoURL: URL?
    @Published var status: String?
    @Published var lastWritten: String?

    private let bookmarkKey = "greda.repoBookmark"

    init() { resolveStoredBookmark() }

    /// The exact path a Connect would touch, always shown to the user before they act.
    func targetPath(for agent: AgentConfig) -> String {
        guard let repo = repoURL else { return "(choose a repository first)" }
        return repo.appendingPathComponent(agent.relativePath).path
    }

    // MARK: choose folder (security-scoped bookmark)

    func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Choose"
        panel.message = "Choose the repository Greda should connect this agent to."
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            let data = try url.bookmarkData(options: .withSecurityScope,
                                            includingResourceValuesForKeys: nil, relativeTo: nil)
            UserDefaults.standard.set(data, forKey: bookmarkKey)
            repoURL = url
            status = nil
        } catch {
            status = "Couldn't bookmark that folder: \(error.localizedDescription)"
        }
    }

    private func resolveStoredBookmark() {
        guard let data = UserDefaults.standard.data(forKey: bookmarkKey) else { return }
        var stale = false
        if let url = try? URL(resolvingBookmarkData: data, options: .withSecurityScope,
                              relativeTo: nil, bookmarkDataIsStale: &stale) {
            repoURL = url
        }
    }

    // MARK: connect (the only write path — explicit, per-agent)

    /// Merge the Greda MCP entry into the agent's config under the chosen repo and
    /// write it. Preserves any existing servers (mirrors connect.rs merged_document).
    /// Only JSON agents are writable; TOML is copy-only ("Not auto-writable").
    func connect(_ agent: AgentConfig) {
        guard let repo = repoURL else { status = "Choose a repository first."; return }
        guard agent.writable else {
            status = "\(agent.displayName) uses TOML (\(agent.relativePath)) — not auto-writable. Copy the snippet and paste it yourself."
            return
        }
        let scoped = repo.startAccessingSecurityScopedResource()
        defer { if scoped { repo.stopAccessingSecurityScopedResource() } }

        let target = repo.appendingPathComponent(agent.relativePath)
        do {
            var root: [String: Any] = [:]
            if let existing = try? Data(contentsOf: target),
               let obj = try? JSONSerialization.jsonObject(with: existing) as? [String: Any] {
                root = obj
            }
            var servers = (root[agent.serversKey] as? [String: Any]) ?? [:]
            servers["greda"] = AgentConfig.serverEntry
            root[agent.serversKey] = servers

            let data = try JSONSerialization.data(
                withJSONObject: root, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
            // Foundation writes " : "; normalise to the idiomatic ": ".
            let text = (String(data: data, encoding: .utf8) ?? "")
                .replacingOccurrences(of: "\" : ", with: "\": ") + "\n"

            try FileManager.default.createDirectory(
                at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            try text.write(to: target, atomically: true, encoding: .utf8)
            lastWritten = target.path
            status = "Wrote the Greda MCP server to \(target.path)."
        } catch {
            status = "Couldn't write \(target.path): \(error.localizedDescription)"
        }
    }
}
