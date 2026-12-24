//! `greda export` / `greda import` — the team artefact (build-plan S6).

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use greda_core::artefact;
use greda_core::graph::Store;
use greda_core::registry;
use serde_json::json;

/// Default artefact location for a project root.
fn artefact_path(root: &Path) -> PathBuf {
    root.join(".greda").join("graph.db.zst")
}

/// `greda export <repo> [--project name] [--out path] [--level N]`.
pub fn export(repo: &str, project: Option<String>, out: Option<String>, level: i32) -> Result<()> {
    let root = PathBuf::from(repo)
        .canonicalize()
        .with_context(|| format!("resolve repo root {repo}"))?;
    let name = project.unwrap_or_else(|| registry::default_name(&root));
    let db_path = registry::checked_db_path(&root, &name)?;
    if !db_path.exists() {
        anyhow::bail!(
            "{} does not exist — run `greda index` first",
            db_path.display()
        );
    }
    let out_path = match out {
        Some(out) => PathBuf::from(out),
        None => {
            let path = artefact_path(&root);
            registry::refuse_symlink(&path)?;
            path
        }
    };

    let store = Store::open(&db_path)?;
    let nodes = store.node_count()?;
    let edges = store.edge_count()?;

    let t = Instant::now();
    let bytes = artefact::export(&store, &out_path, level)?;
    let wall_ms = t.elapsed().as_millis() as u64;

    let record = json!({
        "command": "export",
        "project": name,
        "artefact": out_path.display().to_string(),
        "bytes": bytes,
        "level": level,
        "nodes": nodes,
        "edges": edges,
        "wall_ms": wall_ms,
    });
    println!("{}", serde_json::to_string_pretty(&record)?);
    eprintln!(
        "greda export: {} ({} bytes, {} nodes, {} edges) in {} ms",
        out_path.display(),
        bytes,
        nodes,
        edges,
        wall_ms
    );
    Ok(())
}

/// `greda import <repo> [--project name] [--artefact path]` — bootstrap-on-clone:
/// rebuild the project db from a committed `.greda/graph.db.zst` instead of a
/// full reindex (build-plan S6: "< 5 s").
pub fn import(repo: &str, project: Option<String>, artefact_arg: Option<String>) -> Result<()> {
    let root = PathBuf::from(repo)
        .canonicalize()
        .with_context(|| format!("resolve repo root {repo}"))?;
    let name = project.unwrap_or_else(|| registry::default_name(&root));
    let in_path = artefact_arg
        .map(PathBuf::from)
        .unwrap_or_else(|| artefact_path(&root));
    if !in_path.exists() {
        anyhow::bail!("artefact not found: {}", in_path.display());
    }
    let db_path = registry::checked_db_path(&root, &name)?;

    let t = Instant::now();
    let store = artefact::import(&in_path, &db_path)?;
    crate::index_cmd::register(&root, &name, &db_path);
    let wall_ms = t.elapsed().as_millis() as u64;
    let nodes = store.node_count()?;
    let edges = store.edge_count()?;

    let record = json!({
        "command": "import",
        "project": name,
        "artefact": in_path.display().to_string(),
        "db": db_path.display().to_string(),
        "nodes": nodes,
        "edges": edges,
        "wall_ms": wall_ms,
    });
    println!("{}", serde_json::to_string_pretty(&record)?);
    eprintln!(
        "greda import: {} — {} nodes, {} edges bootstrapped in {} ms",
        db_path.display(),
        nodes,
        edges,
        wall_ms
    );
    Ok(())
}
