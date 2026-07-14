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
    ReadResourceResult, ResourceTemplate, ServerCapabilities, ServerInfo,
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

impl GredaServer {
    async fn handle_projects(
        &self,
        args: ProjectsArgs,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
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
                // Emit progress plumbing if the client attached a token. The
                // real streaming index pipeline is lane A; here we acknowledge
                // the job and report pending rather than blocking.
                if let Some(token) = ctx.meta.get_progress_token() {
                    let _ = ctx
                        .peer
                        .notify_progress(
                            ProgressNotificationParam::new(token, 0.0)
                                .with_total(1.0)
                                .with_message(format!("queued index of {path}")),
                        )
                        .await;
                }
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
                return Ok(pending(
                    &format!("symbol card for `{}`", choice.qname),
                    "B/D (query/semantics)",
                ));
            }
        }
        Ok(pending(
            &format!("symbol card for `{}`", args.symbol),
            "B/D (query/semantics)",
        ))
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
        match name {
            tools::PROJECTS => self.handle_projects(parse_args(args)?, &ctx).await,
            tools::SEARCH => {
                let a: SearchArgs = parse_args(args)?;
                Ok(pending(
                    &format!("fusion search `{}` in `{}`", a.q, a.project),
                    "B/E (query/embed)",
                ))
            }
            tools::TRACE => {
                let a: TraceArgs = parse_args(args)?;
                Ok(pending(
                    &format!("trace {:?} in `{}`", a.mode, a.project),
                    "B/D (query/semantics)",
                ))
            }
            tools::READ => self.handle_read(parse_args(args)?, &ctx).await,
            tools::ARCHITECTURE => {
                let a: crate::inputs::ArchitectureArgs = parse_args(args)?;
                Ok(pending(
                    &format!("architecture overview of `{}`", a.project),
                    "A/B (parse/query)",
                ))
            }
            tools::QUERY => {
                // The pattern is total: validate it deserialises into the real
                // `Pattern` type (proving the inline schema), then report
                // pending execution (lane B compiles it to SQL).
                let map = args.unwrap_or_default();
                let pattern: greda_core::query::Pattern =
                    serde_json::from_value(Value::Object(map)).map_err(|e| {
                        McpError::invalid_params(format!("invalid query pattern: {e}"), None)
                    })?;
                let cols = pattern.return_.len();
                Ok(pending(
                    &format!("query accepted ({cols} return columns); SQL compiler pending"),
                    "B (query)",
                ))
            }
            other => Err(McpError::invalid_params(
                format!("unknown tool `{other}`"),
                None,
            )),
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
        let mut all = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.projects_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if self.project_db(&name).exists() {
                    all.extend(resources::project_resources(&name));
                }
            }
        }
        Ok(ListResourcesResult::with_all_items(all))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        let templates = vec![
            ResourceTemplate::new("greda://project/{name}/symbol/{qname}", "symbol card")
                .with_title("Symbol card")
                .with_description(
                    "Signature, resolved types, body, callers, callees for one symbol.",
                )
                .with_mime_type("application/json"),
            ResourceTemplate::new(
                "greda://project/{name}/route/{method}/{path}",
                "route chain",
            )
            .with_title("Route chain")
            .with_description("Route → handler → call chain, pre-rendered.")
            .with_mime_type("application/json"),
        ];
        Ok(ListResourceTemplatesResult::with_all_items(templates))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, McpError> {
        let uri = request.uri.as_str();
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
