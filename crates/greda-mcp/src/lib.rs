//! `greda-mcp` — the MCP server surface (lane C), built on `rmcp`.
//!
//! Exactly six tools (mcp-surface.md). Adding a seventh requires an ADR. S0
//! fixes the tool identifiers so lane C and the CLI agree on names; the `rmcp`
//! server, resources, prompts, progress and elicitation land in lane C.

/// The six — and only six — MCP tools Greda exposes.
pub mod tools {
    /// `greda_projects` — index / list / status / delete / forget. The only
    /// non-read-only tool (`delete` is destructive).
    pub const PROJECTS: &str = "greda_projects";
    /// `greda_search` — fusion retrieval over structural + lexical + semantic.
    pub const SEARCH: &str = "greda_search";
    /// `greda_trace` — callers / callees / paths / blast_radius / orphans.
    pub const TRACE: &str = "greda_trace";
    /// `greda_read` — symbol card: signature, body, callers, callees, types.
    pub const READ: &str = "greda_read";
    /// `greda_architecture` — languages, packages, routes, clusters.
    pub const ARCHITECTURE: &str = "greda_architecture";
    /// `greda_query` — the total, typed JSON pattern surface.
    pub const QUERY: &str = "greda_query";

    /// All six tool names, for registration and tests.
    pub const ALL: [&str; 6] = [PROJECTS, SEARCH, TRACE, READ, ARCHITECTURE, QUERY];
}

#[cfg(test)]
mod tests {
    use super::tools;

    #[test]
    fn exactly_six_tools() {
        // Guard the mcp-surface.md contract: adding a 7th requires an ADR.
        assert_eq!(tools::ALL.len(), 6);
    }
}
