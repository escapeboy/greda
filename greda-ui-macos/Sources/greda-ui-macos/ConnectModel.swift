import SwiftUI
import AppKit

/// `greda connect <agent> --print --json` output — the exact path, whether it
/// already exists and the diff against it: the part of `connect.rs`'s
/// `--print --json` record (contract item 4d) that the pane shows. `ConnectView` prefers this over the static
/// `AgentConfig.previewText` once it's loaded for the chosen repository, so the
/// pane shows a diff against the REAL file, not a generic template.
struct ConnectPrintResult: Decodable {
    let path: String
    let exists: Bool
    let diff: String?
}

/// Drives the Connect-an-agent pane. Holds the chosen repository (as a
/// security-scoped bookmark, ADR-0006) and performs the per-agent write — and
/// ONLY that, only when `connect(_:)` is called from an explicit button press.
@MainActor
final class ConnectModel: ObservableObject {
    @Published var repoURL: URL?
    @Published var status: String?
    @Published var lastWritten: String?

    /// `greda connect <agent> --print --json` results, keyed by `AgentConfig.id`
    /// — populated for the currently chosen repo (contract item 4d).
    @Published var printResults: [String: ConnectPrintResult] = [:]
    @Published var loadingDiffAgentIds: Set<String> = []

    private let bookmarkKey = "greda.repoBookmark"

    init() { resolveStoredBookmark() }

    // MARK: - Live diff preview (item 4d)

    /// Runs `greda connect <agent> --print --json` with the CWD set to the
    /// chosen repo (mirrors `connect.rs`'s CWD-relative path resolution) and
    /// publishes the result. No-op when no repository is chosen yet — the
    /// static `AgentConfig.previewText` template covers that case in the view.
    func loadDiff(for agent: AgentConfig) async {
        guard let repo = repoURL, agent.writable else { return }
        loadingDiffAgentIds.insert(agent.id)
        let bin = AdminClient.resolveGredaBinary()
        let agentId = agent.id
        let result = await Task.detached {
            let scoped = repo.startAccessingSecurityScopedResource()
            defer { if scoped { repo.stopAccessingSecurityScopedResource() } }
            return Self.runConnectPrint(bin: bin, repo: repo, agentId: agentId)
        }.value
        loadingDiffAgentIds.remove(agent.id)
        if let result { printResults[agent.id] = result }
    }

    nonisolated private static func runConnectPrint(bin: String, repo: URL, agentId: String) -> ConnectPrintResult? {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["connect", agentId, "--print", "--json"]
        proc.currentDirectoryURL = repo
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        guard (try? proc.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        guard proc.terminationStatus == 0 else { return nil }
        return try? JSONDecoder().decode(ConnectPrintResult.self, from: data)
    }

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
            printResults = [:] // stale diffs from the previous repo, if any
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
        let engine = AdminClient.resolveGredaBinary()
        guard !engine.hasPrefix("/Volumes/"), !engine.contains("/AppTranslocation/") else {
            status = "Move Greda to the Applications folder and open it from there first: the agent needs a path that stays."
            return
        }
        let scoped = repo.startAccessingSecurityScopedResource()
        defer { if scoped { repo.stopAccessingSecurityScopedResource() } }

        let target = repo.appendingPathComponent(agent.relativePath)
        do {
            var root: [String: Any] = [:]
            let current = FileManager.default.fileExists(atPath: target.path) ? try Data(contentsOf: target) : Data()
            if !current.allSatisfy({ " \t\r\n".utf8.contains($0) }) {
                guard let obj = try? JSONSerialization.jsonObject(with: current) as? [String: Any],
                      obj[agent.serversKey] == nil || obj[agent.serversKey] is [String: Any] else {
                    status = "\(target.path) is not a config Greda can add to, so it was left alone. Copy the snippet and paste it yourself."
                    return
                }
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
            Task { await loadDiff(for: agent) } // refresh so the diff reflects what was just written
        } catch {
            status = "Couldn't write \(target.path): \(error.localizedDescription)"
        }
    }
}
