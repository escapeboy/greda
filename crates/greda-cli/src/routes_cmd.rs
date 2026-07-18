//! `greda routes` — S7 UI follow-up: static Laravel route extraction.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use greda_core::graph::Store;
use greda_core::routes;
use serde_json::json;

/// `greda routes <repo> [--out <file>]` — scan `<repo>/routes/**/*.php` and
/// print (and optionally write) the extracted routes as JSON.
pub fn run(repo: &str, out: Option<String>) -> Result<()> {
    let root = PathBuf::from(repo)
        .canonicalize()
        .with_context(|| format!("resolve repo root {repo}"))?;
    let mut hits = routes::extract(&root)?;

    // Best-effort call-chain enrichment (depth/touches_db/has_test, build-plan
    // item 4a): route extraction itself never needs an index (it's a pure text
    // scan), so an unindexed repo still gets a routes table — just without the
    // graph-derived columns (left at their `false`/`0` defaults). Only when a
    // project db already exists (`greda index` has run) do we open it and walk
    // each handler's call chain.
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());
    let db_path = root.join(".greda").join(format!("{name}.db"));
    if db_path.exists() {
        let store = Store::open(&db_path).with_context(|| format!("open {}", db_path.display()))?;
        for hit in &mut hits {
            let (depth, touches_db, has_test) = routes::route_metadata(store.conn(), &hit.handler)?;
            hit.depth = depth;
            hit.touches_db = touches_db;
            hit.has_test = has_test;
        }
    }

    let doc = json!({
        "repo": root.file_name().map(|n| n.to_string_lossy().into_owned()),
        "count": hits.len(),
        "routes": hits,
    });
    let text = serde_json::to_string_pretty(&doc)?;
    if let Some(out) = out {
        if let Some(parent) = Path::new(&out).parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(&out, &text).with_context(|| format!("write {out}"))?;
    }
    println!("{text}");
    Ok(())
}
