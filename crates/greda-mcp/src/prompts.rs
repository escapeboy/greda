//! The four MCP prompts (mcp-surface.md). Zero-cost, discoverable guidance the
//! agent can invoke by name — no tool slot spent.

use rmcp::model::{GetPromptResult, Prompt, PromptArgument, PromptMessage, Role};

/// Prompt name constants.
pub mod names {
    /// Guided first-contact sequence for an unfamiliar repo.
    pub const ONBOARD_REPO: &str = "onboard-repo";
    /// Pre-merge blast-radius + test-coverage review of the working diff.
    pub const IMPACT_REVIEW: &str = "impact-review";
    /// Orphan scan formatted as a deletion PR plan.
    pub const FIND_DEAD_CODE: &str = "find-dead-code";
    /// Follow an HTTP request from route to DB write, across services.
    pub const TRACE_REQUEST: &str = "trace-request";

    /// All four prompt names.
    pub const ALL: [&str; 4] = [ONBOARD_REPO, IMPACT_REVIEW, FIND_DEAD_CODE, TRACE_REQUEST];
}

fn arg(name: &str, description: &str, required: bool) -> PromptArgument {
    PromptArgument::new(name)
        .with_description(description)
        .with_required(required)
}

/// The four prompt definitions for `prompts/list`.
pub fn all_prompts() -> Vec<Prompt> {
    vec![
        Prompt::new(
            names::ONBOARD_REPO,
            Some("Guided first-contact sequence for a repo you have never seen."),
            Some(vec![arg("project", "Project name to onboard into.", true)]),
        ),
        Prompt::new(
            names::IMPACT_REVIEW,
            Some("Pre-merge blast-radius + test-coverage review of the working diff."),
            Some(vec![
                arg("project", "Project name.", true),
                arg(
                    "since",
                    "Git ref to diff against (default: working tree).",
                    false,
                ),
            ]),
        ),
        Prompt::new(
            names::FIND_DEAD_CODE,
            Some("Orphan scan with entry-point exclusions, as a deletion PR plan."),
            Some(vec![arg("project", "Project name.", true)]),
        ),
        Prompt::new(
            names::TRACE_REQUEST,
            Some("Follow an HTTP request from route to DB write, across services."),
            Some(vec![
                arg("project", "Project name.", true),
                arg("route", "Route to trace, e.g. `POST /api/orders`.", true),
            ]),
        ),
    ]
}

/// Render a prompt by name into its message sequence, or `None` if unknown.
pub fn render(name: &str, project: Option<&str>, extra: Option<&str>) -> Option<GetPromptResult> {
    let project = project.unwrap_or("<project>");
    let body = match name {
        names::ONBOARD_REPO => format!(
            "You have just been given `{project}`, a repo you have never seen. \
             Work in this order:\n\
             1. `greda_architecture(project: \"{project}\")` — languages, layers, entry points, clusters.\n\
             2. Read the `greda://project/{project}/architecture` resource for the full map.\n\
             3. `greda_search(project: \"{project}\", q: \"<the feature you were asked about>\")`.\n\
             4. `greda_read` each promising `resource_uri` from the search results.\n\
             Do not grep the tree blind — the graph already indexed it."
        ),
        names::IMPACT_REVIEW => {
            let since = extra.unwrap_or("working");
            format!(
                "Review the working diff of `{project}` before merge:\n\
                 1. `greda_trace(project: \"{project}\", mode: \"blast_radius\", since: \"{since}\")`.\n\
                 2. Report, per changed symbol: inbound call sites and whether a `TESTS` edge covers it.\n\
                 3. Flag any changed symbol with NO test coverage — that is the reviewer's sentence.\n\
                 Calls matched by name alone can inflate the list. If `greda_projects` `status` \
                 shows `lsp` edges in `provenance_histogram`, repeat step 1 with \
                 `min_provenance: \"lsp\"`; otherwise check a surprising caller with \
                 `greda_trace(symbol: …, resolve: true)`."
            )
        }
        names::FIND_DEAD_CODE => format!(
            "Find deletable code in `{project}`:\n\
             1. `greda_trace(project: \"{project}\", mode: \"orphans\")`.\n\
             2. Route handlers, mains and tests are already excluded. Exclude what the framework \
             calls by convention or reflection, and what templates use.\n\
             3. Group the remainder into a deletion PR plan, safest-first."
        ),
        names::TRACE_REQUEST => {
            let route = extra.unwrap_or("<method> <path>");
            format!(
                "Trace `{route}` through `{project}` end to end:\n\
                 1. `greda_architecture(project: \"{project}\")` lists the routes; read the \
                 `resource_uri` of this one for its handler and call chain.\n\
                 2. `greda_trace(project: \"{project}\", mode: \"callees\", symbol: \"<handler qname>\", depth: 8)`.\n\
                 3. `greda_read` the callees that look like persistence, and name the DB write the \
                 request performs.\n\
                 4. Note any HTTP client call where the flow crosses a service boundary."
            )
        }
        _ => return None,
    };
    Some(
        GetPromptResult::new(vec![PromptMessage::new_text(Role::User, body)])
            .with_description(format!("Greda prompt `{name}`")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_prompts_registered() {
        let prompts = all_prompts();
        assert_eq!(prompts.len(), 4);
        let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, names::ALL);
    }

    #[test]
    fn every_registered_prompt_renders() {
        for name in names::ALL {
            assert!(
                render(name, Some("demo"), Some("x")).is_some(),
                "{name} renders"
            );
        }
        assert!(render("nonexistent", None, None).is_none());
    }
}
