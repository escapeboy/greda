//! `greda routes` — S7 UI follow-up: static Laravel route extraction.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use greda_core::routes;
use serde_json::json;

/// `greda routes <repo> [--out <file>]` — scan `<repo>/routes/**/*.php` and
/// print (and optionally write) the extracted routes as JSON.
pub fn run(repo: &str, out: Option<String>) -> Result<()> {
    let root = PathBuf::from(repo)
        .canonicalize()
        .with_context(|| format!("resolve repo root {repo}"))?;
    let hits = routes::extract(&root)?;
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
