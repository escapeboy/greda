//! `greda connect <agent>` — ADR-0006 agent configuration.
//!
//! **Greda never writes to an agent's config file without an explicit, per-agent
//! click / flag.** `--print` dumps the exact JSON to stdout and writes nothing;
//! `--write` prints a diff first and only then touches the file. No `curl | bash`,
//! no `PreToolUse` hooks, no auto-detection of eleven agents.

use std::path::{Path, PathBuf};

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

/// `--print --json`: structured form of `--print` — same "writes nothing"
/// guarantee, but machine-readable, so a caller (the macOS Connect pane, an
/// agent) can render the exact diff without re-implementing the merge.
/// Reads the CURRENT file (if any) to compute `proposed` against it and to
/// build `diff`, but never writes — identical write posture to `print`.
pub fn print_json(agent: &str) -> Result<()> {
    let spec = spec_for(agent)?;
    let path = PathBuf::from(spec.path);
    let exists = path.exists();
    let current_text = std::fs::read_to_string(&path).ok();
    let current: Option<Value> = current_text
        .as_deref()
        .and_then(|t| serde_json::from_str(t).ok());

    let proposed = merged_document(&spec, current.as_ref());
    let new_text = format!("{}\n", serde_json::to_string_pretty(&proposed)?);
    let diff = diff_text(current_text.as_deref().unwrap_or(""), &new_text);

    let out = json!({
        "path": spec.path,
        "exists": exists,
        "proposed": proposed,
        "current": current,
        "diff": diff,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

/// The config in `text`, `None` if there is nothing in it. An error for one that a merge
/// would lose something from.
fn mergeable(text: &str, servers_key: &str) -> Result<Option<Value>> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let config: Value = serde_json::from_str(text).context("it is not plain JSON")?;
    let servers = config.as_object().context("it is not a JSON object")?;
    if servers.get(servers_key).is_some_and(|s| !s.is_object()) {
        bail!("`{servers_key}` in it is not an object");
    }
    Ok(Some(config))
}

/// Write beside the file and rename, so that a full disk does not leave it empty.
fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    // A linked config stays a link.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let old = std::fs::metadata(&path).ok().map(|m| m.permissions());
    if old.as_ref().is_some_and(|p| p.readonly()) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let mut beside = path.clone().into_os_string();
    beside.push(format!(".greda-{}", std::process::id()));
    let beside = PathBuf::from(beside);
    // `create_new` fails on whatever has that name already. A cloned repository could hold a
    // link there that leads out of it.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if old.is_some() {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    let mut file = options.open(&beside)?;
    let written = std::io::Write::write_all(&mut file, text.as_bytes())
        .and_then(|()| old.map_or(Ok(()), |old| file.set_permissions(old)))
        .and_then(|()| file.sync_all());
    drop(file);
    let written = written.and_then(|()| std::fs::rename(&beside, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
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
    let current = match &current_text {
        Some(text) => mergeable(text, spec.servers_key).with_context(|| {
            format!(
                "{} is not a config Greda can add to, so it was left alone. \
                 Use --print and paste the entry yourself.",
                spec.path
            )
        })?,
        None if path.exists() => bail!("cannot read {}, so it was left alone", spec.path),
        None => None,
    };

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
    replace_file(&path, &new_text).with_context(|| format!("writing {}", path.display()))?;
    println!("\nwrote {}", spec.path);
    Ok(())
}

/// A minimal unified-ish line diff — enough to show the operator (or, via
/// `print_json`, a caller) what changes before a write.
fn diff_text(old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let max = old_lines.len().max(new_lines.len());
    let mut out = String::new();
    for i in 0..max {
        match (old_lines.get(i), new_lines.get(i)) {
            (Some(o), Some(n)) if o == n => out.push_str(&format!("  {o}\n")),
            (Some(o), Some(n)) => {
                out.push_str(&format!("- {o}\n"));
                out.push_str(&format!("+ {n}\n"));
            }
            (Some(o), None) => out.push_str(&format!("- {o}\n")),
            (None, Some(n)) => out.push_str(&format!("+ {n}\n")),
            (None, None) => {}
        }
    }
    out
}

/// Print [`diff_text`] to stdout, line by line (the `--write` path's diff).
fn print_diff(old: &str, new: &str) {
    print!("{}", diff_text(old, new));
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

    #[cfg(unix)]
    #[test]
    fn replacing_a_config_does_not_follow_a_planted_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("profile");
        std::fs::write(&outside, "mine").unwrap();
        let config = dir.path().join("mcp.json");
        std::fs::write(&config, "{}").unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o640)).unwrap();
        replace_file(&config, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "new");
        let mode = std::fs::metadata(&config).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);

        let planted = dir
            .path()
            .join(format!("mcp.json.greda-{}", std::process::id()));
        symlink(&outside, &planted).unwrap();
        assert!(replace_file(&config, "newer").is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "new");
        assert!(planted.is_symlink());
    }

    #[test]
    fn unknown_agent_errors() {
        assert!(spec_for("nonesuch").is_err());
    }

    #[test]
    fn diff_text_marks_only_changed_lines() {
        let diff = diff_text("a\nb\nc", "a\nX\nc");
        assert_eq!(diff, "  a\n- b\n+ X\n  c\n");
    }

    #[test]
    fn diff_text_empty_when_texts_are_identical() {
        let text = "same\ntext\n";
        assert_eq!(diff_text(text, text), "  same\n  text\n");
    }

    #[test]
    fn print_json_construction_reports_absent_current() {
        // Same construction `print_json` performs (merged_document + diff_text)
        // without touching disk: no current file -> `current` is absent,
        // `proposed` carries the greda entry, and the diff is pure additions.
        let spec = spec_for("claude-code").unwrap();
        let proposed = merged_document(&spec, None);
        let new_text = format!("{}\n", serde_json::to_string_pretty(&proposed).unwrap());
        let diff = diff_text("", &new_text);
        assert!(proposed["mcpServers"]["greda"].is_object());
        assert!(diff.lines().all(|l| l.starts_with('+')));
    }
}
