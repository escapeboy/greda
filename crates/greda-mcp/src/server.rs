//! The Greda MCP server handler.
//!
//! Implements [`rmcp::ServerHandler`] for the six tools, four prompts, and the
//! `greda://` resources. Arguments are checked and projects located here; the
//! answers are built in [`crate::views`], index runs live in [`crate::jobs`].

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, GetPromptRequestParams, GetPromptResult, Implementation,
    ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ProgressNotificationParam, ProtocolVersion, ReadResourceRequestParams,
    ReadResourceResult, ServerCapabilities, ServerInfo, SubscribeRequestParams,
    UnsubscribeRequestParams,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer};
use serde::Deserialize;
use serde_json::{Value, json};

use greda_core::graph::Store;
use greda_core::model::Provenance;
use greda_core::registry::{self, Project};
use greda_core::trace;

use crate::inputs::{
    ArchitectureArgs, ProjectsAction, ProjectsArgs, ProjectsMode, ReadArgs, ReadSection,
    SearchArgs, TraceArgs, TraceMode,
};
use crate::jobs::{self, Job};
use crate::resources::ResourceUri;
use crate::views::{self, Resolved};
use crate::{prompts, resources, tooldefs, tools};

/// How long `index` waits for a small repository to finish before it answers
/// "still indexing". Without a session nothing can report progress meanwhile, so
/// that wait is short.
const INDEX_WAIT: Duration = Duration::from_secs(10);
const INDEX_WAIT_STATELESS: Duration = Duration::from_secs(1);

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
    /// Tells this session's resource subscriptions from the others'.
    session: u64,
}

impl Default for GredaServer {
    fn default() -> Self {
        Self::new(registry::data_root())
    }
}

/// Core errors the caller can fix by changing the arguments, against the rest.
fn core_error(e: greda_core::Error) -> McpError {
    match e {
        greda_core::Error::InvalidInput(m) => McpError::invalid_params(m, None),
        // Bad revision, not a repository: worth telling the agent as such.
        greda_core::Error::Git(m) => McpError::invalid_params(format!("git: {m}"), None),
        other => McpError::internal_error(other.to_string(), None),
    }
}

fn required<'a>(value: &'a Option<String>, what: &str) -> Result<&'a str, McpError> {
    value
        .as_deref()
        .ok_or_else(|| McpError::invalid_params(format!("{what} is required"), None))
}

/// A structured success result carrying a JSON payload.
fn ok_json(value: Value) -> CallToolResult {
    CallToolResult::structured(value)
}

/// Deserialize a tool's arguments, mapping failures to `invalid_params`.
fn parse_args<T: for<'de> Deserialize<'de>>(
    args: Option<serde_json::Map<String, Value>>,
) -> Result<T, McpError> {
    serde_json::from_value(Value::Object(args.unwrap_or_default()))
        .map_err(|e| McpError::invalid_params(format!("invalid arguments: {e}"), None))
}

/// An indexed project with its graph open.
struct Open {
    project: Project,
    store: Store,
}

impl GredaServer {
    /// Build a server that keeps its project registry under `data_root`.
    pub fn new(data_root: PathBuf) -> Self {
        static SESSIONS: AtomicU64 = AtomicU64::new(0);
        Self {
            data_root,
            session: SESSIONS.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// The projects this server can answer about: the ones in the current
    /// directory's `.greda` (Claude Code starts the server in the repository),
    /// then every registered one.
    fn projects(&self) -> Vec<Project> {
        let mut out = projects_here();
        for p in registry::list(&self.data_root) {
            if out.iter().all(|q| q.name != p.name) {
                out.push(p);
            }
        }
        out.retain(|p| registry::allowed_repo(&p.root).is_ok());
        out
    }

    fn find(&self, name: &str) -> Result<Option<Project>, McpError> {
        registry::validate_name(name).map_err(core_error)?;
        let Some(project) = self.projects().into_iter().find(|p| p.name == name) else {
            return Ok(None);
        };
        registry::checked_db_path(&project.root, &project.name).map_err(core_error)?;
        Ok(Some(project))
    }

    /// The answer for a project that has no graph (yet).
    fn not_indexed(&self, name: &str) -> Value {
        json!({
            "project": name,
            "status": "not_indexed",
            "known_projects": self.projects().iter().map(|p| &p.name).collect::<Vec<_>>(),
            "message": format!(
                "`{name}` is not indexed. Call greda_projects with action `index` and the repository's absolute `path`."
            ),
        })
    }

    /// Open a project, or say why there is nothing to open.
    fn open(&self, name: &str) -> Result<Result<Open, Value>, McpError> {
        let Some(project) = self.find(name)? else {
            let running = registry::get(&self.data_root, name)
                .and_then(|p| jobs::latest(&p.db))
                .map(|j| j.to_json());
            return Ok(Err(running.unwrap_or_else(|| self.not_indexed(name))));
        };
        jobs::watch(&project);
        let store = Store::open_existing(&project.db).map_err(core_error)?;
        Ok(Ok(Open { project, store }))
    }

    /// Run `f` on an open project; the "not indexed" answer is a result too.
    fn with(
        &self,
        name: &str,
        f: impl FnOnce(&mut Open) -> Result<Value, McpError>,
    ) -> Result<CallToolResult, McpError> {
        Ok(ok_json(match self.open(name)? {
            Ok(mut open) => f(&mut open)?,
            Err(why) => why,
        }))
    }
}

/// Projects indexed into the current directory's `.greda`.
fn projects_here() -> Vec<Project> {
    let Some(root) = std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .ok()
        .filter(|d| registry::refuse_symlink(&d.join(".greda")).is_ok())
    else {
        return Vec::new();
    };
    let mut out: Vec<Project> = std::fs::read_dir(root.join(".greda"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_string_lossy().into_owned();
            let name = file.strip_suffix(".db")?.to_string();
            let db = registry::checked_db_path(&root, &name).ok()?;
            Some(Project {
                name,
                root: root.clone(),
                db,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

impl GredaServer {
    async fn handle_projects(
        &self,
        args: ProjectsArgs,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let Some(job) = self.start_job(&args)? else {
            return self.projects_tool(args);
        };
        let token = ctx.meta.get_progress_token();
        let deadline = Instant::now() + INDEX_WAIT;
        let mut reported = 0;
        while job.is_running() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let (done, total) = job.progress();
            // The protocol wants every progress value to be higher than the last.
            if let Some(token) = &token
                && done > reported
            {
                reported = done;
                let _ = ctx
                    .peer
                    .notify_progress(
                        ProgressNotificationParam::new(token.clone(), done as f64)
                            .with_total(total as f64)
                            .with_message(format!("indexed {done} of {total} files")),
                    )
                    .await;
            }
        }
        Ok(ok_json(job.to_json()))
    }

    /// Start the run that `index` or `forget` asks for. `None` for other actions.
    fn start_job(&self, args: &ProjectsArgs) -> Result<Option<Arc<Job>>, McpError> {
        let (project, framework) = match args.action {
            ProjectsAction::Index => {
                let path = required(&args.path, "`path`")?;
                let project = jobs::plan(&self.data_root, path, args.project.as_deref())
                    .map_err(core_error)?;
                (project, args.mode != Some(ProjectsMode::Fast))
            }
            // Rebuilt from source: resolved edges replaced some of the original ones,
            // so deleting them would leave holes.
            ProjectsAction::Forget => {
                let name = required(&args.project, "`project`")?;
                match self.find(name)? {
                    Some(project) => (project, true),
                    None => {
                        return Err(McpError::invalid_params(
                            format!("no project `{name}`"),
                            None,
                        ));
                    }
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(jobs::start(project, framework)))
    }

    /// `greda_projects` without a session: the same, minus progress reports.
    fn projects_tool(&self, args: ProjectsArgs) -> Result<CallToolResult, McpError> {
        if let Some(job) = self.start_job(&args)? {
            let deadline = Instant::now() + INDEX_WAIT_STATELESS;
            while job.is_running() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            return Ok(ok_json(job.to_json()));
        }
        match args.action {
            ProjectsAction::List => Ok(ok_json(json!({
                "projects": self.projects().iter()
                    .map(|p| json!({ "name": p.name, "root": p.root }))
                    .collect::<Vec<_>>(),
            }))),
            ProjectsAction::Status => {
                let name = required(&args.project, "`project`")?;
                self.with(name, |o| {
                    let mut out = views::health(&o.store, &o.project).map_err(core_error)?;
                    if let Some(job) = jobs::latest(&o.project.db) {
                        out["last_index"] = job.to_json();
                    }
                    Ok(out)
                })
            }
            ProjectsAction::Delete => {
                let name = required(&args.project, "`project`")?;
                let Some(project) = self.find(name)? else {
                    return Err(McpError::invalid_params(
                        format!("no project `{name}`"),
                        None,
                    ));
                };
                if jobs::latest(&project.db).is_some_and(|j| j.is_running()) {
                    return Err(McpError::invalid_params(
                        format!("`{name}` is being indexed; delete it when that is done"),
                        None,
                    ));
                }
                jobs::delete(&self.data_root, &project).map_err(core_error)?;
                Ok(ok_json(json!({
                    "deleted": name,
                    "db": project.db,
                    "message": "The graph was deleted. The repository was not touched.",
                })))
            }
            ProjectsAction::Index | ProjectsAction::Forget => unreachable!("handled as a job"),
        }
    }

    async fn handle_read(
        &self,
        mut args: ReadArgs,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        // An ambiguous name is the user's to settle, if the client can ask them.
        let can_ask = ctx
            .peer
            .supported_elicitation_modes()
            .contains(&rmcp::service::ElicitationMode::Form);
        if can_ask && let Some(question) = self.ambiguity(&args)? {
            // Declined, cancelled or failed: answer with the candidates instead.
            if let Ok(Some(choice)) = ctx.peer.elicit::<SymbolChoice>(question).await {
                args.symbol = choice.qname;
            }
        }
        self.read_symbol(args)
    }

    /// The question to ask when `args.symbol` names several symbols.
    fn ambiguity(&self, args: &ReadArgs) -> Result<Option<String>, McpError> {
        let Ok(open) = self.open(&args.project)? else {
            return Ok(None);
        };
        Ok(
            match views::resolve(open.store.conn(), &args.symbol).map_err(core_error)? {
                Resolved::Ambiguous(candidates) => {
                    let mut question = format!(
                        "`{}` names {} symbols. Which one?",
                        args.symbol,
                        candidates.len()
                    );
                    for c in candidates.iter().take(10) {
                        question.push_str(&format!("\n- {} ({})", c.qname, c.file));
                    }
                    Some(question)
                }
                _ => None,
            },
        )
    }

    /// `greda_read` without a session: an ambiguous name is answered with the
    /// candidates, since there is no peer to ask.
    fn read_symbol(&self, a: ReadArgs) -> Result<CallToolResult, McpError> {
        let context = a.context.unwrap_or(0) as usize;
        self.with(&a.project, |o| {
            symbol_card(o, &a.symbol, &a.include, context)
        })
    }

    fn handle_search(&self, a: SearchArgs) -> Result<CallToolResult, McpError> {
        self.with(&a.project, |o| {
            views::search(&o.store, &o.project, &a).map_err(core_error)
        })
    }

    fn handle_trace(&self, a: TraceArgs) -> Result<CallToolResult, McpError> {
        let floor = views::parse_floor(a.min_provenance.as_deref()).map_err(core_error)?;
        self.with(&a.project, |o| {
            if a.resolve {
                resolve_live(o, &a)
            } else {
                trace_graph(o, &a, floor)
            }
        })
    }

    fn handle_architecture(&self, a: ArchitectureArgs) -> Result<CallToolResult, McpError> {
        self.with(&a.project, architecture)
    }

    /// `greda_query` — execute a total `Pattern` as one `WITH RECURSIVE` statement.
    fn handle_query(
        &self,
        args: Option<serde_json::Map<String, Value>>,
    ) -> Result<CallToolResult, McpError> {
        use greda_core::query::{Pattern, QueryEngine, SqlQueryEngine};
        let mut args = args.unwrap_or_default();
        // Everything but `project` is the pattern itself.
        let project = match args.remove("project") {
            Some(Value::String(name)) => name,
            Some(_) => return Err(McpError::invalid_params("`project` must be a string", None)),
            None => match self.projects().as_slice() {
                [only] => only.name.clone(),
                [] => {
                    return Ok(ok_json(json!({
                        "status": "not_indexed",
                        "message": "No project is indexed. Call greda_projects with action `index` and the repository's absolute `path`.",
                    })));
                }
                several => {
                    let names: Vec<_> = several.iter().map(|p| p.name.as_str()).collect();
                    return Err(McpError::invalid_params(
                        format!("`project` is required; one of: {}", names.join(", ")),
                        None,
                    ));
                }
            },
        };
        let pattern: Pattern = serde_json::from_value(Value::Object(args))
            .map_err(|e| McpError::invalid_params(format!("invalid query pattern: {e}"), None))?;
        self.with(&project, |o| {
            let rows = SqlQueryEngine::new(o.store.conn())
                .and_then(|engine| engine.run(&pattern))
                .map_err(core_error)?;
            Ok(json!({ "project": o.project.name, "columns": rows.columns, "rows": rows.rows }))
        })
    }

    /// Dispatch a tool call with no session attached — the path a stateless
    /// 2026-07-28 request takes (SEP-2567). Every tool that needs only its
    /// arguments is served identically to the handshake route; the ones that use
    /// the session (progress, elicitation) do without it.
    pub fn call_tool_stateless(
        &self,
        name: &str,
        args: Option<serde_json::Map<String, Value>>,
    ) -> Result<CallToolResult, McpError> {
        match name {
            tools::PROJECTS => self.projects_tool(parse_args(args)?),
            tools::SEARCH => self.handle_search(parse_args(args)?),
            tools::TRACE => self.handle_trace(parse_args(args)?),
            tools::READ => self.read_symbol(parse_args(args)?),
            tools::ARCHITECTURE => self.handle_architecture(parse_args(args)?),
            tools::QUERY => self.handle_query(args),
            other => Err(McpError::invalid_params(
                format!("unknown tool `{other}`"),
                None,
            )),
        }
    }

    /// Record the calls observed in an OTLP/JSON trace export (`POST /traces`).
    pub(crate) fn ingest_traces(&self, project: &str, body: &Value) -> Result<Value, McpError> {
        let result = self.with(project, |o| {
            let done = greda_core::otel::ingest(&o.store, body).map_err(core_error)?;
            Ok(json!({ "project": o.project.name, "ingested": done }))
        })?;
        Ok(result.structured_content.unwrap_or_default())
    }

    /// Read a `greda://` resource with no session attached.
    pub fn read_resource_stateless(&self, uri: &str) -> Result<ReadResourceResult, McpError> {
        self.resource_body(uri)
    }

    /// Every indexed project's concrete resources.
    pub fn all_resources(&self) -> Vec<rmcp::model::Resource> {
        self.projects()
            .iter()
            .flat_map(|p| resources::project_resources(&p.name))
            .collect()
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
        let body = match self.open(parsed.project())? {
            Err(why) => why,
            Ok(mut o) => match &parsed {
                ResourceUri::Health { .. } => {
                    views::health(&o.store, &o.project).map_err(core_error)?
                }
                ResourceUri::Architecture { .. } => architecture(&mut o)?,
                ResourceUri::Symbol { qname, .. } => {
                    use ReadSection::{Body, Callees, Callers, Docblock, Signature};
                    symbol_card(
                        &mut o,
                        qname,
                        &[Signature, Docblock, Body, Callers, Callees],
                        0,
                    )?
                }
                ResourceUri::Route { method, path, .. } => {
                    views::route_chain(&o.store, &o.project, method, path).map_err(core_error)?
                }
            },
        };
        Ok(ReadResourceResult::new(vec![resources::json_contents(
            uri, body,
        )]))
    }
}

fn symbol_card(
    o: &mut Open,
    symbol: &str,
    include: &[ReadSection],
    context: usize,
) -> Result<Value, McpError> {
    let body = match views::resolve(o.store.conn(), symbol).map_err(core_error)? {
        Resolved::One(id) => views::card(&o.store, &o.project, id, include, context),
        Resolved::Ambiguous(candidates) => Ok(views::ambiguous(&o.project, symbol, &candidates)),
        Resolved::Missing => Ok(json!({
            "symbol": symbol,
            "found": false,
            "message": format!("no symbol named `{symbol}` in `{}`", o.project.name),
        })),
    };
    body.map_err(core_error)
}

fn architecture(o: &mut Open) -> Result<Value, McpError> {
    let mut out = views::architecture(&o.store, &o.project).map_err(core_error)?;
    let clusters = views::clusters(o.store.conn()).map_err(core_error)?;
    out["clusters"] = views::clusters_json(&clusters);
    Ok(out)
}

/// On-demand LSP resolution (docs/ux-design.md): type-exact callers and callees
/// of one symbol, for this answer only. The graph is not modified, so
/// `greda_trace` keeps its `readOnly` annotation.
fn resolve_live(o: &mut Open, a: &TraceArgs) -> Result<Value, McpError> {
    let symbol = required(&a.symbol, "`symbol` (with `resolve`)")?;
    let max = a.max_callers.unwrap_or(60) as usize;
    let res = greda_semantics::resolve_scoped(&o.project.root, o.store.conn(), symbol, max)
        .map_err(core_error)?;
    let targets: Vec<Value> = res
        .resolved_targets()
        .into_iter()
        .map(|(qname, callers)| json!({ "qname": qname, "callers": callers }))
        .collect();
    let mut out = serde_json::to_value(&res)
        .map_err(|e| McpError::internal_error(format!("resolve: {e}"), None))?;
    jobs::merge(
        &mut out,
        json!({ "resolved": true, "resolved_targets": targets }),
    );
    Ok(out)
}

fn trace_graph(o: &mut Open, a: &TraceArgs, floor: Provenance) -> Result<Value, McpError> {
    Ok(match a.mode {
        TraceMode::Callers | TraceMode::Callees | TraceMode::Both | TraceMode::Explain => {
            let symbol = required(&a.symbol, "`symbol`")?;
            let definition = match views::resolve(o.store.conn(), symbol).map_err(core_error)? {
                Resolved::Ambiguous(candidates) => {
                    return Ok(views::ambiguous(&o.project, symbol, &candidates));
                }
                Resolved::One(id) => Some(id),
                // Declared outside the repository, or misspelt: the answer shows which.
                Resolved::Missing => None,
            };
            let mode = match a.mode {
                TraceMode::Callers => "callers",
                TraceMode::Callees => "callees",
                TraceMode::Both => "both",
                _ => "explain",
            };
            let depth = a.depth.unwrap_or(1).clamp(1, 20) as usize;
            let mut out = json!({ "symbol": symbol, "mode": mode });
            if a.mode != TraceMode::Callees {
                views::put_callers(&mut out, &o.store, &o.project, symbol, depth, floor)
                    .map_err(core_error)?;
            }
            if a.mode != TraceMode::Callers {
                views::put_callees(&mut out, &o.store, symbol, depth, floor).map_err(core_error)?;
            }
            // One direction keeps its list under `results`.
            if matches!(a.mode, TraceMode::Callers | TraceMode::Callees)
                && let Some(fields) = out.as_object_mut()
            {
                for (from, to) in [
                    (mode.to_string(), "results"),
                    (format!("{mode}_truncated"), "truncated"),
                ] {
                    if let Some(value) = fields.remove(&from) {
                        fields.insert(to.to_string(), value);
                    }
                }
            }
            match definition {
                Some(id) => {
                    let card = views::card(&o.store, &o.project, id, &[ReadSection::Signature], 0)
                        .map_err(core_error)?;
                    let fields = ["qname", "file", "start_line", "end_line", "signature"];
                    out["definition"] = fields
                        .iter()
                        .filter_map(|f| Some((f.to_string(), card.get(*f)?.clone())))
                        .collect::<serde_json::Map<_, _>>()
                        .into();
                }
                None => {
                    out["message"] = json!(format!(
                        "`{symbol}` is not defined in `{}`. Check the spelling with greda_search; calls to library code are listed if there are any.",
                        o.project.name
                    ));
                }
            }
            out
        }
        TraceMode::PathsBetween => {
            let from = required(&a.symbol, "`symbol`")?;
            let to = required(&a.to, "`to`")?;
            let depth = a.depth.unwrap_or(6).clamp(1, 20) as usize;
            let path =
                trace::paths_between(o.store.conn(), from, to, depth, floor).map_err(core_error)?;
            json!({ "from": from, "to": to, "max_depth": depth, "path": path })
        }
        TraceMode::BlastRadius => {
            let since = a.since.as_deref().filter(|s| *s != "working");
            let report = greda_semantics::framework::blast_radius(
                &o.project.root,
                &mut o.store,
                since,
                floor,
            )
            .map_err(core_error)?;
            json!(report)
        }
        TraceMode::Orphans => {
            let routes = views::route_handlers(&o.project.root).map_err(core_error)?;
            let mut found = trace::orphans(o.store.conn(), &routes).map_err(core_error)?;
            let total = found.len();
            found.truncate(views::TRACE_LIMIT);
            json!({
                "mode": "orphans", "total": total, "results": found,
                "note": "Nothing indexed calls these. Methods Laravel and Livewire call by name (`handle`, `mount`, `rules`) are left out even when unused. Code reached by reflection looks the same as unused code: check before deleting.",
            })
        }
    })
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
                "A graph of the code in each indexed project: who calls what, where things are \
                 defined, what a change reaches. It follows edits on its own.\n\
                 - Find a symbol: greda_search (`mode: structural` for a name, `code` for text).\n\
                 - Read it without opening the file: greda_read.\n\
                 - Before you change or rename something: greda_trace `callers`. It gives file, \
                 line and code of each caller. `results` are calls the declared types lead to; \
                 `possible` are same-named calls on an object whose class is not fully known, so \
                 look at those lines too; \
                 `elsewhere` says where the other calls of that name went, in case one was \
                 placed on the wrong class; `templates` are Blade lines. Do not repeat it with grep, \
                 which brings back every method of that name. In PHP it misses about 4 callers in \
                 100, so search for the name in strings and run the tests after a rename. \
                 Other languages are matched by name: a caller there is likely, not certain, and a call through another name is missed.\n\
                 - After an edit, before you call it done: greda_trace `blast_radius`. It lists \
                 the changed symbols, the tests that cover them, and callers left on anything \
                 you removed or renamed.\n\
                 - New to a project: greda_architecture. Not indexed yet: greda_projects `index`.\n\
                 Names: `App\\Services\\Pay::charge`, or `Pay::charge` if that is unique.",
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
        // The session-aware tools take the peer; the rest are identical on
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

    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        let uri = resources::parse_uri(&request.uri).ok_or_else(|| {
            McpError::resource_not_found(format!("not a greda resource: {}", request.uri), None)
        })?;
        let project = self.find(uri.project())?.ok_or_else(|| {
            McpError::resource_not_found(format!("`{}` is not indexed", uri.project()), None)
        })?;
        jobs::watch(&project);
        jobs::subscribe(self.session, &project, request.uri, ctx.peer);
        Ok(())
    }

    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        jobs::unsubscribe(self.session, &request.uri);
        Ok(())
    }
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
}
