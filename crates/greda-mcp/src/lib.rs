//! `greda-mcp` — the MCP server surface (lane C), built on `rmcp` 2.2.
//!
//! Exactly six tools (mcp-surface.md). Adding a seventh requires an ADR. The
//! [`server::GredaServer`] handler exposes those tools with their MCP
//! annotations, the four [`prompts`], the `greda://` [`resources`], progress
//! plumbing, and ambiguity [elicitation](server). Two transports serve it:
//! stdio and loopback Streamable HTTP (`127.0.0.1:7749`) with a Bearer token
//! from the OS keystore (ADR-0006).

pub mod inputs;
mod jobs;
pub mod keystore;
pub mod prompts;
pub mod protocol;
pub mod query_schema;
pub mod resources;
pub mod server;
pub mod tooldefs;
pub mod transport;
mod views;

pub use server::GredaServer;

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
