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
    /// Project name. Required for `status` / `delete` / `forget`; for `index`,
    /// defaults to the directory name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// `fast` (default) = structural graph; `full` = also resolve Laravel facades,
    /// container bindings and Eloquent calls from source.
    #[serde(default)]
    pub mode: Option<ProjectsMode>,
}

/// The action verb for `greda_projects`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProjectsAction {
    /// Index a repository in the background. Streams `notifications/progress`;
    /// a large repository answers `indexing`, and `status` follows it.
    Index,
    /// List known projects.
    List,
    /// Report index freshness and node/edge counts for one project.
    Status,
    /// Delete a project's graph. **Destructive.** The repository is not touched.
    Delete,
    /// Drop language-server edges and embeddings: rebuild the graph from source.
    Forget,
}

/// Index depth mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProjectsMode {
    /// Calls by method name only. Rarely what you want.
    Fast,
    /// Also works out which class each PHP call reaches (the default).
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
    /// Retrieval strategy. Default `auto` = rank fusion over vectors, BM25 and the
    /// graph when the project has embeddings, BM25 otherwise.
    #[serde(default)]
    pub mode: Option<SearchMode>,
    /// Restrict to these node labels (e.g. `["Function","Method"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub label: Vec<String>,
    /// A file or directory path. A `~` prefix denotes a regex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Minimum graph degree a result node must have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_degree: Option<u32>,
    /// Minimum provenance tier (heuristic | syntactic | facade | typed | lsp | runtime)
    /// for the edges counted in `degree` and `min_degree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_provenance: Option<String>,
    /// Maximum results to return (default 10, at most 100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Retrieval strategy for `greda_search`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    /// Fusion over vector + BM25 + graph if there are embeddings, else BM25.
    Auto,
    /// Symbols whose name contains the query.
    Structural,
    /// BM25 / FTS5 lexical retrieval only.
    Lexical,
    /// Vector (embedding) retrieval only.
    Semantic,
    /// Source lines containing the query; a `~` prefix denotes a regex.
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
    /// Maximum traversal depth. Default 1, or 6 for `paths_between`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Minimum provenance tier an edge must carry to be traversed. `facade` leaves out
    /// calls known only by the method's name.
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
    /// Who calls `symbol`, with the line and code of each call.
    Callers,
    /// What `symbol` calls.
    Callees,
    /// Both directions.
    Both,
    /// A symbol's full neighbourhood (callers + callees + degree) with the
    /// provenance tag on every edge — the `explain` primitive.
    Explain,
    /// The shortest path from `symbol` to `to`.
    PathsBetween,
    /// What changed since `since`: symbols, their callers and covering tests, and
    /// callers left on anything removed or renamed.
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
    /// Which sections to include. Default: signature, docblock, body.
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
    /// LSP-resolved parameter/return types (PHP; starts a language server).
    Types,
}

/// `greda_architecture` — one-call project overview.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ArchitectureArgs {
    /// Project name.
    pub project: String,
}
