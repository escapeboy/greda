//! The six tool definitions with their MCP annotations (mcp-surface.md).
//!
//! Annotation contract (Lattice classifies from these with no hand-written
//! rule): `greda_search` / `trace` / `read` / `architecture` / `query` are
//! `readOnlyHint: true`; `greda_projects` is **not** read-only and its `delete`
//! action is `destructiveHint: true`. All six are `idempotentHint: true`.

use std::sync::Arc;

use rmcp::model::{Tool, ToolAnnotations};
use schemars::JsonSchema;

use crate::inputs::{ArchitectureArgs, ProjectsArgs, ReadArgs, SearchArgs, TraceArgs};
use crate::query_schema::pattern_schema;
use crate::tools;

/// Build the `inputSchema` for a `schemars`-derived args type, using rmcp's own
/// schema pipeline so the JSON Schema dialect matches the SDK exactly.
fn schema_for<T: JsonSchema + 'static>() -> Tool {
    // Placeholder name/desc are overwritten by the caller; only the schema side
    // effect matters here.
    Tool::new("", "", Arc::new(serde_json::Map::new())).with_input_schema::<T>()
}

fn read_only() -> ToolAnnotations {
    ToolAnnotations::new().read_only(true).idempotent(true)
}

/// The six — and only six — Greda tools, fully annotated.
///
/// Order matches [`crate::tools::ALL`].
pub fn all_tools() -> Vec<Tool> {
    vec![
        projects_tool(),
        search_tool(),
        trace_tool(),
        read_tool(),
        architecture_tool(),
        query_tool(),
    ]
}

fn projects_tool() -> Tool {
    // Not read-only (index/delete mutate). `delete` is destructive → mark the
    // tool destructive so a policy engine escalates it. Idempotent overall.
    let annotations = ToolAnnotations::new()
        .read_only(false)
        .destructive(true)
        .idempotent(true);
    Tool::new(
        tools::PROJECTS,
        "Index, list, inspect, delete, or forget a project graph. `index` runs in \
         the background and streams progress; `status` follows it and reports \
         freshness. The graph then follows file changes on its own. `delete` is \
         destructive.",
        schema_for::<ProjectsArgs>().input_schema,
    )
    .annotate(annotations)
}

fn search_tool() -> Tool {
    Tool::new(
        tools::SEARCH,
        "Find symbols by meaning, name or code. `auto` picks the best ranking the \
         index supports and returns one list; every result carries file, line, \
         signature and a resource_uri for the full symbol card.",
        schema_for::<SearchArgs>().input_schema,
    )
    .annotate(read_only())
}

fn trace_tool() -> Tool {
    Tool::new(
        tools::TRACE,
        "Who calls a symbol and from which lines (`callers`), what it calls \
         (`callees`), how one reaches another (`paths_between`), what your edits \
         put at risk (`blast_radius`: changed symbols, covering tests, callers left \
         on removed code), or what nothing calls (`orphans`). Use `callers` before \
         changing a signature: unlike grep it tells same-named methods of different \
         classes apart.",
        schema_for::<TraceArgs>().input_schema,
    )
    .annotate(read_only())
}

fn read_tool() -> Tool {
    Tool::new(
        tools::READ,
        "One symbol without reading its file: signature, body, docblock, and on \
         request callers with their lines, callees, and LSP-resolved types. An ambiguous name triggers elicitation, or returns \
         the candidates, rather than a guess.",
        schema_for::<ReadArgs>().input_schema,
    )
    .annotate(read_only())
}

fn architecture_tool() -> Tool {
    Tool::new(
        tools::ARCHITECTURE,
        "One-call project overview: languages, packages, entry points, routes, \
         most-called symbols, and Louvain clusters of the call graph, each with its \
         best connected symbols.",
        schema_for::<ArchitectureArgs>().input_schema,
    )
    .annotate(read_only())
}

fn query_tool() -> Tool {
    // The inline JSON Schema IS the grammar (replaces get_graph_schema).
    Tool::new(
        tools::QUERY,
        "Run a total, typed JSON graph pattern (from → walk → where → return). \
         Every schema-valid pattern executes; there is no parser and no error \
         path. The full grammar is this tool's inputSchema.",
        Arc::new(pattern_schema()),
    )
    .annotate(read_only())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_six_tools_with_matching_names() {
        let defs = all_tools();
        assert_eq!(
            defs.len(),
            6,
            "must expose exactly six tools (ADR to add a 7th)"
        );
        let names: Vec<&str> = defs.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(names, tools::ALL);
    }

    #[test]
    fn five_tools_are_read_only_one_is_not() {
        let defs = all_tools();
        let read_only_count = defs
            .iter()
            .filter(|t| {
                t.annotations
                    .as_ref()
                    .and_then(|a| a.read_only_hint)
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(
            read_only_count, 5,
            "exactly five tools are readOnlyHint:true"
        );
    }

    #[test]
    fn projects_delete_is_destructive() {
        let projects = projects_tool();
        let ann = projects.annotations.expect("projects has annotations");
        assert_eq!(ann.read_only_hint, Some(false));
        assert_eq!(ann.destructive_hint, Some(true));
    }

    #[test]
    fn all_tool_definitions_serialise() {
        // list_tools must serialise cleanly over the wire.
        for t in all_tools() {
            let v = serde_json::to_value(&t).expect("tool serialises");
            assert!(
                v.get("inputSchema").is_some(),
                "{} has an inputSchema",
                t.name
            );
        }
    }
}
