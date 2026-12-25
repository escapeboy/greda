import Foundation

// The Connect-an-agent substance — a faithful mirror of `greda connect` (ADR-0006,
// crates/greda-cli/src/connect.rs). Greda never writes an agent's config without an
// explicit, per-agent click. This type only DESCRIBES the exact JSON and the exact
// path; writing happens solely in ConnectModel.connect(...), on a button press.

struct AgentConfig: Identifiable {
    let id: String            // config key / slug, e.g. "claude-code"
    let displayName: String
    let relativePath: String  // e.g. ".mcp.json" (relative to the repo root)
    let serversKey: String    // "mcpServers" (JSON) or "mcp_servers" (TOML)
    let writable: Bool        // JSON configs only; TOML is print-only (connect.rs)
    let symbol: String        // SF Symbol for the card

    /// The three agents `greda connect` supports — no auto-detection of eleven.
    static let all: [AgentConfig] = [
        AgentConfig(id: "claude-code", displayName: "Claude Code",
                    relativePath: ".mcp.json", serversKey: "mcpServers",
                    writable: true, symbol: "terminal"),
        AgentConfig(id: "cursor", displayName: "Cursor",
                    relativePath: ".cursor/mcp.json", serversKey: "mcpServers",
                    writable: true, symbol: "cursorarrow.rays"),
        AgentConfig(id: "codex", displayName: "Codex",
                    relativePath: ".codex/config.toml", serversKey: "mcp_servers",
                    writable: false, symbol: "chevron.left.forwardslash.chevron.right"),
    ]

    /// The exact preview `greda connect <agent> --print` shows: the Greda MCP entry
    /// nested under this agent's servers key. stdio transport, so no secret is ever
    /// written into the file (the HTTP daemon's Bearer token stays in the keystore).
    @MainActor var previewText: String {
        writable ? jsonPreview : tomlPreview
    }

    var isJSON: Bool { writable }

    @MainActor private var jsonPreview: String {
        """
        {
          "\(serversKey)": {
            "greda": {
              "command": "\(Self.command)",
              "args": ["serve"]
            }
          }
        }
        """
    }

    @MainActor private var tomlPreview: String {
        """
        [\(serversKey).greda]
        command = "\(Self.command)"
        args = ["serve"]
        """
    }

    /// The Greda server entry as a Foundation object, for merging into an existing
    /// document on write (mirrors connect.rs `greda_server_entry`).
    @MainActor static var serverEntry: [String: Any] {
        ["command": command, "args": ["serve"]]
    }

    /// The full path: the engine inside the app is not on the agent's PATH.
    @MainActor private static let command = AdminClient.resolveGredaBinary()
}
