//! Typed input arguments for the six tools (mcp-surface.md).
//!
//! Each struct derives `schemars::JsonSchema` so the tool's `inputSchema` is
//! generated from the type — the schema and the deserialiser never drift. The
//! one exception is `greda_query`, whose schema mirrors
//! [`greda_core::query::Pattern`] (a core type we cannot annotate here) and is
//! emitted from [`crate::query_schema`].

use schemars::JsonSchema;
use serde::Deserialize;

/// `greda_projects` — index / list / status / delete / forget.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ProjectsArgs {
    /// What to do. `index` and `delete`/`forget` mutate; `list`/`status` read.
    pub action: ProjectsAction,
    /// Absolute path to the repository root. Required for `index`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Project name. Required for `status` / `delete` / `forget`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Index depth: `fast` = T0 graph only; `full` = T0 + LSP + embeddings.
    #[serde(default)]
    pub mode: Option<ProjectsMode>,
}

/// The action verb for `greda_projects`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProjectsAction {
    /// Index a repository (streams `notifications/progress`; returns a job id).
    Index,
    /// List known projects.
    List,
    /// Report index freshness and node/edge counts for one project.
    Status,
    /// Delete a project's graph entirely. **Destructive.**
    Delete,
    /// Drop LSP/heuristic resolutions + embeddings, keep the T0 graph.
    Forget,
}

/// Index depth mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProjectsMode {
    /// T0 structural graph only — queryable in seconds.
    Fast,
    /// T0 + LSP resolution + embeddings.
    Full,
}

/// `greda_search` — fusion retrieval over structural + lexical + semantic.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Project name to search within.
    pub project: String,
    /// The query. Natural language for `auto`/`semantic`; identifiers for
    /// `structural`/`lexical`/`code`.
    pub q: String,
    /// Retrieval strategy. Default `auto` = RRF fusion over all signals.
    #[serde(default)]
    pub mode: Option<SearchMode>,
    /// Restrict to these node labels (e.g. `["Function","Method"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub label: Vec<String>,
    /// File-path constraint. A `~` prefix denotes a regex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Minimum graph degree a result node must have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_degree: Option<u32>,
    /// Minimum provenance tier for edges considered in ranking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_provenance: Option<String>,
    /// Maximum results to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Retrieval strategy for `greda_search`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    /// RRF fusion over vector + BM25 + structural (the default).
    Auto,
    /// Graph-structural retrieval only.
    Structural,
    /// BM25 / FTS5 lexical retrieval only.
    Lexical,
    /// Vector (embedding) retrieval only.
    Semantic,
    /// Literal code substring / regex.
    Code,
}

/// `greda_trace` — call chains, blast radius, dead code.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TraceArgs {
    /// Project name.
    pub project: String,
    /// Traversal mode.
    pub mode: TraceMode,
    /// The origin symbol (qualified name). Required except for `orphans`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Target symbol for `paths_between`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Git ref (`HEAD~1`) or `working` for `blast_radius`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Maximum traversal depth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Minimum provenance tier an edge must carry to be traversed — the
    /// differentiator: `lsp` excludes textually-guessed edges from impact
    /// analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_provenance: Option<String>,
    /// On-demand LSP resolution (docs/ux-design.md). When true, drive the
    /// language server over `symbol`'s neighbourhood and return **type-exact**
    /// callers/callees for this call only — a bare-name hub (`make`) disambiguates
    /// into the real methods it stood for. Read-only: the persisted graph is not
    /// modified, so `greda_trace` stays a read-only tool. Costs seconds (one call).
    #[serde(default)]
    pub resolve: bool,
    /// With `resolve`: cap on syntactic callers verified this pass (a hub has
    /// hundreds). Default 60; the rest stay unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_callers: Option<u32>,
}

/// Traversal mode for `greda_trace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceMode {
    /// Who calls `symbol`.
    Callers,
    /// What `symbol` calls.
    Callees,
    /// Both directions.
    Both,
    /// A symbol's full neighbourhood (callers + callees + degree) with the
    /// provenance tag on every edge — the `explain` primitive.
    Explain,
    /// All paths from `symbol` to `to`.
    PathsBetween,
    /// Changed symbols since `since`, intersected with `TESTS` coverage.
    BlastRadius,
    /// Unreferenced symbols (dead code), entry points excluded.
    Orphans,
}

/// `greda_read` — the symbol card.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ReadArgs {
    /// Project name.
    pub project: String,
    /// Qualified symbol name. Ambiguous → MCP elicitation, not a guess.
    pub symbol: String,
    /// Lines of surrounding context to include around the body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    /// Which sections to include.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<ReadSection>,
}

/// A section of a symbol card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReadSection {
    /// The signature line.
    Signature,
    /// The full body.
    Body,
    /// The docblock / doc comment.
    Docblock,
    /// Inbound call sites.
    Callers,
    /// Outbound calls.
    Callees,
    /// LSP-resolved parameter/return types.
    Types,
}

/// `greda_architecture` — one-call project overview.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ArchitectureArgs {
    /// Project name.
    pub project: String,
    /// If true, ask the client's own model to name Louvain clusters via
    /// `sampling/createMessage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_clusters: Option<bool>,
}
