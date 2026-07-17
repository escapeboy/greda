//! `greda connect <agent>` — ADR-0006 agent configuration.
//!
//! **Greda never writes to an agent's config file without an explicit, per-agent
//! click / flag.** `--print` dumps the exact JSON to stdout and writes nothing;
//! `--write` prints a diff first and only then touches the file. No `curl | bash`,
//! no `PreToolUse` hooks, no auto-detection of eleven agents.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

/// A supported coding agent and where its MCP config lives.
struct AgentSpec {
    /// Config file path, relative to the current working directory.
    path: &'static str,
    /// Top-level key under which server entries are nested.
    servers_key: &'static str,
    /// Whether `--write` is supported (JSON configs only; TOML agents are
    /// print-only until a TOML writer lands).
    writable: bool,
}

fn spec_for(agent: &str) -> Result<AgentSpec> {
    Ok(match agent {
        "claude-code" => AgentSpec {
            path: ".mcp.json",
            servers_key: "mcpServers",
            writable: true,
        },
        "cursor" => AgentSpec {
            path: ".cursor/mcp.json",
            servers_key: "mcpServers",
            writable: true,
        },
        "codex" => AgentSpec {
            path: ".codex/config.toml",
            servers_key: "mcp_servers",
            writable: false,
        },
        other => bail!(
            "unknown agent `{other}`. Supported: claude-code, cursor, codex. \
             (Greda never auto-detects or writes agent configs — ADR-0006.)"
        ),
    })
}

/// The Greda MCP server entry an agent config should contain. stdio transport:
/// the agent spawns `greda serve` per session (stdio is the default; there is no
/// `--stdio` flag — `--http` is the only opt), so no secret is written into the
/// file (the HTTP daemon's Bearer token stays in the OS keystore). `command` is
/// the absolute path to the running binary so it resolves even when `greda` is
/// not on the agent's PATH.
fn greda_server_entry() -> Value {
    let command = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| "greda".to_string());
    json!({
        "command": command,
        "args": ["serve"]
    })
}

/// Build the full config document the agent should end up with, given its
/// (possibly empty) current document.
fn merged_document(spec: &AgentSpec, current: Option<&Value>) -> Value {
    let mut root: Map<String, Value> = current
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let servers = root
        .entry(spec.servers_key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(obj) = servers.as_object_mut() {
        obj.insert("greda".to_string(), greda_server_entry());
    }
    Value::Object(root)
}

/// `--print`: write the exact JSON to stdout and **nothing** to disk.
pub fn print(agent: &str) -> Result<()> {
    let spec = spec_for(agent)?;
    let doc = merged_document(&spec, None);
    // Print target path as a comment-like header on stderr; the JSON itself
    // goes to stdout so it can be piped. No file is created.
    eprintln!("# {agent}: would live at {}", spec.path);
    eprintln!("# (--print writes nothing; re-run with --write to apply)");
    println!("{}", serde_json::to_string_pretty(&doc)?);
    Ok(())
}

/// `--write`: print a diff against the current file, then write the merge.
pub fn write(agent: &str) -> Result<()> {
    let spec = spec_for(agent)?;
    if !spec.writable {
        bail!(
            "`greda connect {agent} --write` is not supported yet ({} is not JSON). \
             Use --print and paste the entry yourself.",
            spec.path
        );
    }
    let path = PathBuf::from(spec.path);
    let current_text = std::fs::read_to_string(&path).ok();
    let current: Option<Value> = current_text
        .as_deref()
        .and_then(|t| serde_json::from_str(t).ok());

    let doc = merged_document(&spec, current.as_ref());
    let new_text = format!("{}\n", serde_json::to_string_pretty(&doc)?);

    println!("--- {} (current)", spec.path);
    println!("+++ {} (proposed)", spec.path);
    print_diff(current_text.as_deref().unwrap_or(""), &new_text);

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(&path, &new_text).with_context(|| format!("writing {}", path.display()))?;
    println!("\nwrote {}", spec.path);
    Ok(())
}

/// A minimal line diff — enough to show the operator what changes before a write.
fn print_diff(old: &str, new: &str) {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let max = old_lines.len().max(new_lines.len());
    for i in 0..max {
        match (old_lines.get(i), new_lines.get(i)) {
            (Some(o), Some(n)) if o == n => println!("  {o}"),
            (Some(o), Some(n)) => {
                println!("- {o}");
                println!("+ {n}");
            }
            (Some(o), None) => println!("- {o}"),
            (None, Some(n)) => println!("+ {n}"),
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_into_empty_adds_greda_entry() {
        let spec = spec_for("claude-code").unwrap();
        let doc = merged_document(&spec, None);
        let greda = &doc["mcpServers"]["greda"];
        // command is the absolute binary path (falls back to "greda"); args is
        // exactly ["serve"] — stdio is the default, there is no `--stdio` flag.
        assert!(greda["command"].is_string());
        assert_eq!(greda["args"], json!(["serve"]));
    }

    #[test]
    fn merge_preserves_existing_servers() {
        let spec = spec_for("claude-code").unwrap();
        let current = json!({ "mcpServers": { "other": { "command": "x" } }, "unrelated": 1 });
        let doc = merged_document(&spec, Some(&current));
        assert_eq!(doc["mcpServers"]["other"]["command"], "x");
        assert!(doc["mcpServers"]["greda"].is_object());
        assert_eq!(doc["unrelated"], 1);
    }

    #[test]
    fn unknown_agent_errors() {
        assert!(spec_for("nonesuch").is_err());
    }
}
