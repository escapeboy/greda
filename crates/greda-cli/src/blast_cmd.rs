//! `greda blast-radius` — build-plan S6, the FleetQ approval-gate primitive.

use std::path::PathBuf;

use anyhow::{Context, Result};
use greda_core::blast;
use greda_core::graph::Store;
use serde_json::json;

/// `greda blast-radius <repo> [--project name]` — git diff (working tree vs
/// `HEAD`) → changed symbols → inbound `CALLS` intersected with `TESTS`.
pub fn run(repo: &str, project: Option<String>) -> Result<()> {
    let root = PathBuf::from(repo)
        .canonicalize()
        .with_context(|| format!("resolve repo root {repo}"))?;
    let name = project.unwrap_or_else(|| {
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".to_string())
    });
    let db_path = root.join(".greda").join(format!("{name}.db"));
    if !db_path.exists() {
        anyhow::bail!(
            "{} does not exist — run `greda index` first",
            db_path.display()
        );
    }

    let mut store = Store::open(&db_path)?;
    let report = blast::compute(&root, &mut store)?;

    let record = json!({
        "command": "blast-radius",
        "project": name,
        "changed_symbols": report.changed_symbols.iter().map(|s| json!({
            "qname": s.qname,
            "file": s.file,
            "inbound_calls": s.inbound_calls,
            "covering_tests": s.covering_tests,
        })).collect::<Vec<_>>(),
        "sentence": report.sentence,
    });
    println!("{}", serde_json::to_string_pretty(&record)?);
    eprintln!("{}", report.sentence);
    Ok(())
}
