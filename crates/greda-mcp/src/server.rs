//! The Greda MCP server handler.
//!
//! Implements [`rmcp::ServerHandler`] for the six tools, four prompts, and the
//! `greda://` resources. Handlers dispatch to `greda-core` where an
//! implementation exists (project registry + `graph::Store` counts) and return
//! a **structured `pending` result** — never a panic, never fabricated data —
//! where the backing lane (parse/query/semantics/embed) has not landed yet.

use std::path::{Path, PathBuf};

use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, GetPromptRequestParams, GetPromptResult, Implementation,
    ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ProgressNotificationParam, ProtocolVersion, ReadResourceRequestParams,
    ReadResourceResult, ServerCapabilities, ServerInfo,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer};
use serde::Deserialize;
use serde_json::{Value, json};

use greda_core::graph::Store;

use crate::inputs::{ProjectsAction, ProjectsArgs, ReadArgs, SearchArgs, TraceArgs};
use crate::{prompts, resources, tooldefs, tools};

/// A minimal typed answer for the ambiguous-symbol elicitation.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
struct SymbolChoice {
    /// The fully-qualified symbol the user meant.
    qname: String,
}
rmcp::elicit_safe!(SymbolChoice);

/// The Greda MCP server. Cheap to clone; one is constructed per HTTP session.
#[derive(Clone)]
pub struct GredaServer {
    data_root: PathBuf,
}

impl Default for GredaServer {
    fn default() -> Self {
        Self::new(default_data_root())
    }
}

impl GredaServer {
    /// Build a server rooted at `data_root` (where per-project graph DBs live).
    pub fn new(data_root: PathBuf) -> Self {
        Self { data_root }
    }

    fn projects_dir(&self) -> PathBuf {
        self.data_root.join("projects")
    }

    fn project_db(&self, project: &str) -> PathBuf {
        self.projects_dir().join(project).join("graph.db")
    }

    /// Locate a project's graph db. Tries the CLI's per-repo location first —
    /// `<cwd>/.greda/<project>.db`, the common case when the server is launched
    /// inside a repository (Claude Code runs it with cwd = the project root) —
    /// then the multi-project data-root `<data_root>/projects/<project>/graph.db`.
    fn resolve_db(&self, project: &str) -> Option<PathBuf> {
        let cwd = std::env::current_dir()
            .unwrap_or_default()
            .join(".greda")
            .join(format!("{project}.db"));
        if cwd.exists() {
            return Some(cwd);
        }
        let dr = self.project_db(project);
        dr.exists().then_some(dr)
    }

    /// Open a project's store, or return a structured `pending` (not indexed).
    fn open_project(&self, project: &str) -> Result<Store, CallToolResult> {
        match self.resolve_db(project) {
            Some(db) => Store::open(&db)
                .map_err(|e| pending(&format!("open `{project}`: {e}"), "A/F (index)")),
            None => Err(pending(
                &format!(
                    "project `{project}` is not indexed (run `greda index <repo> --project {project}`)"
                ),
                "A/F (index)",
            )),
        }
    }

    /// Find any single project db — `<cwd>/.greda/*.db` first (the one-repo launch,
    /// where `greda_query`'s project-less Pattern applies), then the first
    /// data-root project. Used by `greda_query`, whose Pattern carries no project.
    fn resolve_any_db(&self) -> Option<PathBuf> {
        let cwd_greda = std::env::current_dir().unwrap_or_default().join(".greda");
        if let Ok(rd) = std::fs::read_dir(&cwd_greda) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "db") {
                    return Some(p);
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(self.projects_dir()) {
            for e in rd.flatten() {
                let db = e.path().join("graph.db");
                if db.exists() {
                    return Some(db);
                }
            }
        }
        None
    }

    fn open_any(&self) -> Result<Store, CallToolResult> {
        match self.resolve_any_db() {
            Some(db) => {
                Store::open(&db).map_err(|e| pending(&format!("open db: {e}"), "A/F (index)"))
            }
            None => Err(pending(
                "no indexed project found (run `greda index <repo> --project <name>`)",
                "A/F (index)",
            )),
        }
    }
}

/// Resolve the default data root: `$GREDA_DATA_DIR`, else `$HOME/.local/share/greda`
/// (or `%USERPROFILE%\.local\share\greda` on Windows), else `./.greda`.
fn default_data_root() -> PathBuf {
    if let Ok(dir) = std::env::var("GREDA_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"));
    match home {
        Ok(home) => PathBuf::from(home).join(".local/share/greda"),
        Err(_) => PathBuf::from(".greda"),
    }
}

/// A structured `pending` result: not an error, but explicitly not-yet-real
/// data. The backing lane is named so the agent (and the coordinator) know why.
fn pending(reason: &str, lane: &str) -> CallToolResult {
    CallToolResult::structured(json!({
        "status": "pending",
        "reason": reason,
        "lane": lane,
        "message": format!("pending: {reason} (lands with lane {lane})"),
    }))
}

/// A structured success result carrying a JSON payload.
fn ok_json(value: Value) -> CallToolResult {
    CallToolResult::structured(value)
}

/// Deserialize a tool's arguments, mapping failures to `invalid_params`.
fn parse_args<T: for<'de> Deserialize<'de>>(
    args: Option<serde_json::Map<String, Value>>,
) -> Result<T, McpError> {
    let map = args.unwrap_or_default();
    serde_json::from_value(Value::Object(map))
        .map_err(|e| McpError::invalid_params(format!("invalid arguments: {e}"), None))
}

/// Deserialize `greda_query`'s arguments as a whole [`Pattern`](greda_core::query::Pattern),
/// which — unlike the other tools — *is* the argument object.
fn parse_query(
    args: Option<serde_json::Map<String, Value>>,
) -> Result<greda_core::query::Pattern, McpError> {
    let map = args.unwrap_or_default();
    serde_json::from_value(Value::Object(map))
        .map_err(|e| McpError::invalid_params(format!("invalid query pattern: {e}"), None))
}

impl GredaServer {
    async fn handle_projects(
        &self,
        args: ProjectsArgs,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        // Emit progress plumbing if the client attached a token. This is the one
        // step that needs a live session, so it stays on the handshake route —
        // a stateless 2026-07-28 request has no peer to notify (SEP-2567). The
        // real streaming index pipeline is lane A; here we acknowledge the job
        // and report pending rather than blocking.
        if matches!(args.action, ProjectsAction::Index)
            && let Some(path) = args.path.as_deref()
            && let Some(token) = ctx.meta.get_progress_token()
        {
            let _ = ctx
                .peer
                .notify_progress(
                    ProgressNotificationParam::new(token, 0.0)
                        .with_total(1.0)
                        .with_message(format!("queued index of {path}")),
                )
                .await;
        }
        self.projects(args)
    }

    /// `greda_projects` without a session: the whole action set except the
    /// progress notification, which [`Self::handle_projects`] layers on top.
    fn projects(&self, args: ProjectsArgs) -> Result<CallToolResult, McpError> {
        match args.action {
            ProjectsAction::List => {
                let mut names = Vec::new();
                if let Ok(entries) = std::fs::read_dir(self.projects_dir()) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if self.project_db(&name).exists() {
                            names.push(name);
                        }
                    }
                }
                names.sort();
                Ok(ok_json(json!({ "projects": names })))
            }
            ProjectsAction::Status => {
                let Some(project) = args.project.as_deref() else {
                    return Err(McpError::invalid_params(
                        "`project` is required for status",
                        None,
                    ));
                };
                let db = self.project_db(project);
                if !db.exists() {
                    return Ok(pending(
                        &format!("project `{project}` is not indexed"),
                        "A/F (index)",
                    ));
                }
                let store = Store::open(&db)
                    .map_err(|e| McpError::internal_error(format!("open store: {e}"), None))?;
                let payload = store_health(&store, project)
                    .map_err(|e| McpError::internal_error(format!("read store: {e}"), None))?;
                Ok(ok_json(payload))
            }
            ProjectsAction::Index => {
                let Some(path) = args.path.as_deref() else {
                    return Err(McpError::invalid_params(
                        "`path` is required for index",
                        None,
                    ));
                };
                Ok(pending(
                    &format!("index of `{path}` accepted; streaming pipeline pending"),
                    "A (parse)",
                ))
            }
            ProjectsAction::Delete => {
                let Some(project) = args.project.as_deref() else {
                    return Err(McpError::invalid_params(
                        "`project` is required for delete",
                        None,
                    ));
                };
                let dir = self.projects_dir().join(project);
                if !dir.exists() {
                    return Err(McpError::invalid_params(
                        format!("no such project `{project}`"),
                        None,
                    ));
                }
                std::fs::remove_dir_all(&dir)
                    .map_err(|e| McpError::internal_error(format!("delete project: {e}"), None))?;
                Ok(ok_json(json!({ "deleted": project })))
            }
            ProjectsAction::Forget => Ok(pending(
                "selective drop of LSP/embeddings while keeping the T0 graph",
                "D/E (semantics/embed)",
            )),
        }
    }

    async fn handle_read(
        &self,
        args: ReadArgs,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        // Ambiguity resolution via elicitation (mcp-surface.md): a bare name
        // with no namespace/class qualifier is the ambiguous case. If the client
        // supports elicitation, ask; otherwise fall through to pending.
        let looks_bare = !args.symbol.contains("::") && !args.symbol.contains('\\');
        if looks_bare
            && ctx
                .peer
                .supported_elicitation_modes()
                .contains(&rmcp::service::ElicitationMode::Form)
        {
            // Accepted → resolve to the chosen qname; declined / cancelled /
            // unsupported all fall through to the pending result below.
            if let Ok(Some(choice)) = ctx
                .peer
                .elicit::<SymbolChoice>(format!(
                    "`{}` is ambiguous. Which fully-qualified symbol did you mean?",
                    args.symbol
                ))
                .await
            {
                return Ok(self.symbol_card(&args.project, &choice.qname));
            }
        }
        self.read_symbol(args)
    }

    /// `greda_read` without a session. Elicitation needs a live peer to ask, so
    /// a stateless request (SEP-2567) resolves the symbol as given.
    fn read_symbol(&self, args: ReadArgs) -> Result<CallToolResult, McpError> {
        Ok(self.symbol_card(&args.project, &args.symbol))
    }

    /// `greda_search` — lexical (BM25) symbol search. The in-process MCP server
    /// loads no embedding model, so it serves the zero-dependency lexical tier;
    /// for semantic/RRF fusion, use the CLI with an encoder configured.
    fn handle_search(&self, a: SearchArgs) -> Result<CallToolResult, McpError> {
        let store = match self.open_project(&a.project) {
            Ok(s) => s,
            Err(p) => return Ok(p),
        };
        let hits = greda_core::search::search(
            store.conn(),
            None,
            &a.q,
            10,
            greda_core::search::Mode::Bm25,
        )
        .map_err(|e| McpError::internal_error(format!("search: {e}"), None))?;
        let results: Vec<Value> = hits
            .iter()
            .map(|h| json!({ "qname": h.qname, "file": h.file, "score": h.score }))
            .collect();
        Ok(ok_json(json!({
            "project": a.project, "query": a.q, "mode": "bm25", "results": results,
        })))
    }

    /// `greda_trace` — callers / callees (graph `CALLS` traversal), blast_radius
    /// (working-diff impact ∩ tests), or orphans (no inbound calls).
    fn handle_trace(&self, a: TraceArgs) -> Result<CallToolResult, McpError> {
        use crate::inputs::TraceMode;
        let mut store = match self.open_project(&a.project) {
            Ok(s) => s,
            Err(p) => return Ok(p),
        };

        // On-demand LSP resolution (docs/ux-design.md). Ephemeral and **read-only**
        // on the graph — resolves `symbol`'s neighbourhood via the language server
        // and returns type-exact callers/callees for this call only, WITHOUT
        // persisting, so `greda_trace` keeps its `readOnly` annotation. A bare-name
        // hub disambiguates into the real methods it stood for (`resolved_targets`).
        if a.resolve {
            let Some(sym) = a.symbol.as_deref() else {
                return Err(McpError::invalid_params(
                    "`symbol` is required with `resolve`",
                    None,
                ));
            };
            let root = std::env::current_dir().unwrap_or_default();
            let max = a.max_callers.unwrap_or(60) as usize;
            let res = greda_semantics::resolve_scoped(&root, store.conn(), sym, max)
                .map_err(|e| McpError::internal_error(format!("resolve: {e}"), None))?;
            let targets: Vec<Value> = res
                .resolved_targets()
                .into_iter()
                .map(|(qname, callers)| json!({ "qname": qname, "callers": callers }))
                .collect();
            let mut v = serde_json::to_value(&res).unwrap_or(Value::Null);
            if let Value::Object(ref mut m) = v {
                m.insert("resolved".into(), json!(true));
                m.insert("resolved_targets".into(), json!(targets));
            }
            return Ok(ok_json(v));
        }

        match a.mode {
            TraceMode::Callers | TraceMode::Callees => {
                let Some(sym) = a.symbol.as_deref() else {
                    return Err(McpError::invalid_params(
                        "`symbol` is required for callers/callees",
                        None,
                    ));
                };
                let (hits, mode) = if matches!(a.mode, TraceMode::Callers) {
                    (greda_core::trace::callers(store.conn(), sym), "callers")
                } else {
                    (greda_core::trace::callees(store.conn(), sym), "callees")
                };
                let hits =
                    hits.map_err(|e| McpError::internal_error(format!("trace: {e}"), None))?;
                Ok(ok_json(
                    json!({ "symbol": sym, "mode": mode, "results": hits }),
                ))
            }
            TraceMode::Both => {
                let Some(sym) = a.symbol.as_deref() else {
                    return Err(McpError::invalid_params(
                        "`symbol` is required for both",
                        None,
                    ));
                };
                let callers = greda_core::trace::callers(store.conn(), sym)
                    .map_err(|e| McpError::internal_error(format!("trace: {e}"), None))?;
                let callees = greda_core::trace::callees(store.conn(), sym)
                    .map_err(|e| McpError::internal_error(format!("trace: {e}"), None))?;
                Ok(ok_json(
                    json!({ "symbol": sym, "mode": "both", "callers": callers, "callees": callees }),
                ))
            }
            TraceMode::Explain => {
                let Some(sym) = a.symbol.as_deref() else {
                    return Err(McpError::invalid_params(
                        "`symbol` is required for explain",
                        None,
                    ));
                };
                let ex = greda_core::trace::explain(store.conn(), sym)
                    .map_err(|e| McpError::internal_error(format!("explain: {e}"), None))?;
                Ok(ok_json(serde_json::to_value(ex).unwrap_or(Value::Null)))
            }
            TraceMode::PathsBetween => {
                let (Some(from), Some(to)) = (a.symbol.as_deref(), a.to.as_deref()) else {
                    return Err(McpError::invalid_params(
                        "`symbol` and `to` are required for paths_between",
                        None,
                    ));
                };
                let depth = a.depth.unwrap_or(6) as usize;
                let path = greda_core::trace::paths_between(
                    store.conn(),
                    from,
                    to,
                    depth,
                    greda_core::model::Provenance::Heuristic,
                )
                .map_err(|e| McpError::internal_error(format!("paths: {e}"), None))?;
                Ok(ok_json(
                    json!({ "from": from, "to": to, "max_depth": depth, "path": path }),
                ))
            }
            TraceMode::BlastRadius => {
                let root = std::env::current_dir().unwrap_or_default();
                let br = greda_core::blast::compute(&root, &mut store)
                    .map_err(|e| McpError::internal_error(format!("blast_radius: {e}"), None))?;
                Ok(ok_json(serde_json::to_value(br).unwrap_or(Value::Null)))
            }
            TraceMode::Orphans => {
                let orphans = orphan_symbols(store.conn())
                    .map_err(|e| McpError::internal_error(format!("orphans: {e}"), None))?;
                Ok(ok_json(json!({ "mode": "orphans", "results": orphans })))
            }
        }
    }

    /// `greda_architecture` — a one-call project overview: node/edge totals, the
    /// symbol-label and edge-type breakdowns, and the highest-fan-in call hubs.
    fn handle_architecture(
        &self,
        a: crate::inputs::ArchitectureArgs,
    ) -> Result<CallToolResult, McpError> {
        let store = match self.open_project(&a.project) {
            Ok(s) => s,
            Err(p) => return Ok(p),
        };
        let payload = architecture_overview(store.conn(), &a.project)
            .map_err(|e| McpError::internal_error(format!("architecture: {e}"), None))?;
        Ok(ok_json(payload))
    }

    /// `greda_query` — execute a total `Pattern` as one `WITH RECURSIVE` statement.
    fn handle_query(
        &self,
        pattern: greda_core::query::Pattern,
    ) -> Result<CallToolResult, McpError> {
        use greda_core::query::{QueryEngine, SqlQueryEngine};
        // A Pattern carries no project; resolve the single indexed db (the
        // one-repo launch that Claude Code uses).
        let store = match self.open_any() {
            Ok(s) => s,
            Err(p) => return Ok(p),
        };
        let engine = SqlQueryEngine::new(store.conn())
            .map_err(|e| McpError::internal_error(format!("query engine: {e}"), None))?;
        let rows = engine
            .run(&pattern)
            .map_err(|e| McpError::internal_error(format!("query: {e}"), None))?;
        Ok(ok_json(
            json!({ "columns": rows.columns, "rows": rows.rows }),
        ))
    }

    /// Dispatch a tool call with no session attached — the path a stateless
    /// 2026-07-28 request takes (SEP-2567). Every tool that needs only its
    /// arguments is served identically to the handshake route; the two that use
    /// the session (`greda_projects` progress, `greda_read` elicitation) degrade
    /// to their session-free core rather than failing.
    pub fn call_tool_stateless(
        &self,
        name: &str,
        args: Option<serde_json::Map<String, Value>>,
    ) -> Result<CallToolResult, McpError> {
        match name {
            tools::PROJECTS => self.projects(parse_args(args)?),
            tools::SEARCH => self.handle_search(parse_args(args)?),
            tools::TRACE => self.handle_trace(parse_args(args)?),
            tools::READ => self.read_symbol(parse_args(args)?),
            tools::ARCHITECTURE => self.handle_architecture(parse_args(args)?),
            tools::QUERY => self.handle_query(parse_query(args)?),
            other => Err(McpError::invalid_params(
                format!("unknown tool `{other}`"),
                None,
            )),
        }
    }

    /// Read a `greda://` resource with no session attached.
    pub fn read_resource_stateless(&self, uri: &str) -> Result<ReadResourceResult, McpError> {
        self.resource_body(uri)
    }

    /// Every indexed project's concrete resources.
    pub fn all_resources(&self) -> Vec<rmcp::model::Resource> {
        let mut all = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.projects_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if self.project_db(&name).exists() {
                    all.extend(resources::project_resources(&name));
                }
            }
        }
        all
    }

    /// This server's [`ServerInfo`], for the `server/discover` reply (SEP-2575)
    /// — the same values `initialize` used to return.
    pub fn get_info_public(&self) -> ServerInfo {
        <Self as ServerHandler>::get_info(self)
    }

    /// The server identity reported in a result's `_meta` (SEP-2575).
    pub fn implementation_json(&self) -> Value {
        serde_json::to_value(self.get_info_public().server_info).unwrap_or_else(|_| json!({}))
    }

    /// Render one `greda://` resource. Shared by both protocol formats.
    fn resource_body(&self, uri: &str) -> Result<ReadResourceResult, McpError> {
        let parsed = resources::parse_uri(uri).ok_or_else(|| {
            McpError::resource_not_found(format!("not a greda resource: {uri}"), None)
        })?;
        let project = parsed.project().to_string();
        let db = self.project_db(&project);

        let body = match &parsed {
            resources::ResourceUri::Health { .. } => {
                if db.exists() {
                    let store = Store::open(&db)
                        .map_err(|e| McpError::internal_error(format!("open store: {e}"), None))?;
                    store_health(&store, &project)
                        .map_err(|e| McpError::internal_error(format!("read store: {e}"), None))?
                } else {
                    json!({ "project": project, "status": "not_indexed" })
                }
            }
            resources::ResourceUri::Architecture { .. } => {
                json!({ "project": project, "status": "pending", "lane": "A/B (parse/query)" })
            }
            resources::ResourceUri::Symbol { qname, .. } => {
                json!({ "project": project, "symbol": qname, "status": "pending", "lane": "B/D" })
            }
            resources::ResourceUri::Route { method, path, .. } => {
                json!({ "project": project, "method": method, "path": path,
                        "status": "pending", "lane": "A/B" })
            }
        };
        Ok(ReadResourceResult::new(vec![resources::json_contents(
            uri, body,
        )]))
    }

    /// Read a symbol's exact source span — the token-efficient "read just this
    /// symbol" primitive. Falls back to a not-found note when the qname is unknown.
    fn symbol_card(&self, project: &str, symbol: &str) -> CallToolResult {
        let store = match self.open_project(project) {
            Ok(s) => s,
            Err(p) => return p,
        };
        match symbol_source(store.conn(), symbol) {
            Ok(Some(card)) => ok_json(card),
            Ok(None) => ok_json(json!({
                "symbol": symbol, "found": false,
                "message": format!("no symbol named `{symbol}` in `{project}`"),
            })),
            Err(e) => pending(&format!("read `{symbol}`: {e}"), "A (index)"),
        }
    }
}

/// Build the `health` payload from a live store (real greda-core dispatch).
fn store_health(store: &Store, project: &str) -> greda_core::Result<Value> {
    Ok(json!({
        "project": project,
        "schema_version": store.schema_version()?,
        "nodes": store.node_count()?,
        "edges": store.edge_count()?,
        // Provenance histogram + encoder backend arrive with lanes D/E.
        "provenance_histogram": Value::Null,
        "encoder_backend": Value::Null,
    }))
}

/// One-call project overview: totals, symbol-label + edge-type breakdowns, and
/// the highest-fan-in call hubs. All from the graph — no LSP/model needed.
fn architecture_overview(conn: &rusqlite::Connection, project: &str) -> greda_core::Result<Value> {
    let group = |sql: &str| -> greda_core::Result<Vec<(String, i64)>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    };
    let by_label = group("SELECT label, COUNT(*) FROM nodes GROUP BY label ORDER BY 2 DESC")?;
    let by_edge =
        group("SELECT edge_type, COUNT(*) FROM edges GROUP BY edge_type ORDER BY 2 DESC")?;

    let mut stmt = conn.prepare(
        "SELECT dst.qname, COUNT(DISTINCT e.src) AS callers
           FROM edges e JOIN nodes dst ON dst.id = e.dst
          WHERE e.edge_type = 'CALLS' AND dst.qname != ''
          GROUP BY dst.id ORDER BY callers DESC LIMIT 12",
    )?;
    let hubs: Vec<Value> = stmt
        .query_map([], |r| {
            Ok(json!({ "symbol": r.get::<_, String>(0)?, "inbound_calls": r.get::<_, i64>(1)? }))
        })?
        .collect::<std::result::Result<_, _>>()?;

    let obj = |pairs: Vec<(String, i64)>| -> Value {
        Value::Object(pairs.into_iter().map(|(k, v)| (k, json!(v))).collect())
    };
    Ok(json!({
        "project": project,
        "symbols_by_label": obj(by_label),
        "edges_by_type": obj(by_edge),
        "top_call_hubs": hubs,
    }))
}

/// Symbols with a real definition but zero inbound `CALLS` — dead-code candidates.
fn orphan_symbols(conn: &rusqlite::Connection) -> greda_core::Result<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT n.qname, n.file, n.label FROM nodes n
          WHERE n.file != '' AND n.label IN ('Method','Function')
            AND NOT EXISTS (SELECT 1 FROM edges e WHERE e.dst = n.id AND e.edge_type='CALLS')
          ORDER BY n.file, n.qname LIMIT 200",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(json!({
            "qname": r.get::<_, String>(0)?,
            "file": r.get::<_, String>(1)?,
            "label": r.get::<_, String>(2)?,
        }))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Read a symbol's exact source span from disk (repo-relative to cwd). `None` when
/// no node bears the qname; a stub (empty file) yields a note but no source.
fn symbol_source(conn: &rusqlite::Connection, symbol: &str) -> greda_core::Result<Option<Value>> {
    let local = greda_core::trace::local_name(symbol);
    let row = conn
        .query_row(
            "SELECT qname, file, start_line, end_line, label FROM nodes
              WHERE file != '' AND (qname = ?1 OR qname LIKE '%::' || ?2)
              ORDER BY (qname = ?1) DESC, start_line LIMIT 1",
            rusqlite::params![symbol, local],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .ok();
    let Some((qname, file, start, end, label)) = row else {
        return Ok(None);
    };
    let root = std::env::current_dir().unwrap_or_default();
    let source = std::fs::read_to_string(root.join(&file)).ok().map(|text| {
        let s = start.max(1) as usize;
        let e = (end.max(start) as usize).min(text.lines().count());
        text.lines()
            .skip(s - 1)
            .take(e.saturating_sub(s) + 1)
            .collect::<Vec<_>>()
            .join("\n")
    });
    Ok(Some(json!({
        "qname": qname, "file": file, "label": label,
        "start_line": start, "end_line": end,
        "found": true, "source": source,
    })))
}

impl ServerHandler for GredaServer {
    fn get_info(&self) -> ServerInfo {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_prompts()
            .enable_resources()
            .enable_resources_subscribe()
            .build();
        let server_info = Implementation::new("greda-mcp", env!("CARGO_PKG_VERSION"))
            .with_title("Greda")
            .with_description(
                "Code-intelligence engine: 6 tools, resources, prompts, progress, elicitation.",
            )
            .with_website_url("https://github.com/escapeboy/greda");
        ServerInfo::new(capabilities)
            .with_protocol_version(ProtocolVersion::default())
            .with_server_info(server_info)
            .with_instructions(
                "Six tools share one pattern grammar. Start with the `onboard-repo` prompt or \
                 `greda_architecture`. Search results embed a `resource_uri` you can read \
                 directly — no second tool call.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tooldefs::all_tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let name = request.name.as_ref();
        let args = request.arguments;
        // The two session-aware tools take the peer; the rest are identical on
        // both protocol formats and share one implementation.
        match name {
            tools::PROJECTS => self.handle_projects(parse_args(args)?, &ctx).await,
            tools::READ => self.handle_read(parse_args(args)?, &ctx).await,
            other => self.call_tool_stateless(other, args),
        }
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(prompts::all_prompts()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<GetPromptResult, McpError> {
        let get = |k: &str| {
            request
                .arguments
                .as_ref()
                .and_then(|m| m.get(k))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let project = get("project");
        // `since` for impact-review, `route` for trace-request.
        let extra = get("since").or_else(|| get("route"));
        prompts::render(&request.name, project.as_deref(), extra.as_deref()).ok_or_else(|| {
            McpError::invalid_params(format!("unknown prompt `{}`", request.name), None)
        })
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        // List the concrete resources of every indexed project.
        Ok(ListResourcesResult::with_all_items(self.all_resources()))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult::with_all_items(
            resources::all_templates(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, McpError> {
        self.resource_body(request.uri.as_str())
    }
}

/// Convenience: the six tool names this handler serves (for the CLI + tests).
pub fn served_tool_names() -> [&'static str; 6] {
    tools::ALL
}

/// Resolve the project database path under a data root (exposed for the CLI).
pub fn project_db_path(data_root: &Path, project: &str) -> PathBuf {
    data_root.join("projects").join(project).join("graph.db")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_info_advertises_all_capability_families() {
        let server = GredaServer::default();
        let info = server.get_info();
        let caps = info.capabilities;
        assert!(caps.tools.is_some(), "tools capability");
        assert!(caps.prompts.is_some(), "prompts capability");
        assert!(caps.resources.is_some(), "resources capability");
    }

    #[test]
    fn pending_is_not_an_error() {
        let r = pending("x", "A");
        assert_eq!(r.is_error, Some(false));
        assert!(r.structured_content.is_some());
    }
}
