//! `greda index` — the real streaming index pipeline (product surface).
//!
//! Replaces the S0 `pending` placeholder: drives `greda_core::index::index_project`
//! over a repository into a per-project SQLite graph under `<root>/.greda/<name>.db`
//! and prints `{files, nodes, edges, wall_ms}`. `--mode` selects the pass depth:
//! `full` (default) runs the whole parse+extract pipeline; `fast` is currently the
//! same set of passes (Greda has one extract tier today — the LSP resolver runs
//! on-demand, not inline) and is accepted so the flag is stable as later tiers land.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use greda_core::graph::Store;
use greda_core::index;
use serde_json::json;

/// Index depth. Both variants run the same passes today; the distinction is
/// reserved for when an incremental/partial `fast` tier lands (build-plan M1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Fast,
    Full,
}

impl Mode {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "fast" => Ok(Mode::Fast),
            "full" => Ok(Mode::Full),
            other => anyhow::bail!("unknown --mode `{other}` (expected `fast` or `full`)"),
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Mode::Fast => "fast",
            Mode::Full => "full",
        }
    }
}

/// Unix seconds, for `greda_meta`'s `indexed_at` staleness marker.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Default project name from the repo directory name.
fn default_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string())
}

/// Run a real index over `path`. `emit` optionally writes the run stats to a JSON
/// artefact (used by the bench harness / for recall+throughput scoring).
/// `incremental`, when set, re-parses and re-indexes exactly that one
/// repo-relative file against the EXISTING project db instead of a full
/// reindex (build-plan S6 — the O(1) byte-range incremental path).
pub fn run(
    path: &str,
    mode: Mode,
    name: Option<String>,
    emit: Option<String>,
    embed: bool,
    incremental: Option<String>,
) -> Result<PathBuf> {
    let root = PathBuf::from(path)
        .canonicalize()
        .with_context(|| format!("resolve repo root {path}"))?;
    if !root.is_dir() {
        anyhow::bail!("{} is not a directory", root.display());
    }
    let name = name.unwrap_or_else(|| default_name(&root));

    let db_dir = root.join(".greda");
    std::fs::create_dir_all(&db_dir).with_context(|| format!("create {}", db_dir.display()))?;
    let db_path = db_dir.join(format!("{name}.db"));

    if let Some(file) = incremental {
        run_incremental(&root, &db_path, &name, &file, emit)?;
        return Ok(db_path);
    }

    let t = Instant::now();
    let mut store = Store::open(&db_path)?;
    let stats = index::index_project(&root, &mut store)?;
    // Staleness (build-plan item 4b): record when this full index finished, so
    // `ui-export --architecture` can report graph freshness without the caller
    // needing its own clock or trusting the file's mtime.
    greda_core::schema::set_meta(store.conn(), "indexed_at", &unix_now().to_string())?;
    // Retrieval prep: BM25 index ALWAYS (no model needed — the T0 promise);
    // embeddings only with --embed (may fetch the model on first use).
    crate::retrieval::populate_bm25(&store)?;
    let embedded = if embed {
        crate::retrieval::embed_after_index(&root, &store, embed)?
    } else {
        0
    };
    let wall_ms = t.elapsed().as_millis() as u64;

    let record = json!({
        "command": "index",
        "status": "indexed",
        "mode": mode.as_str(),
        "project": name,
        "db": db_path.display().to_string(),
        "files": stats.files,
        "skipped_oversized": stats.skipped_oversized,
        "nodes": stats.nodes,
        "edges": stats.edges,
        "embedded": embedded,
        "wall_ms": wall_ms,
    });
    println!("{}", serde_json::to_string_pretty(&record)?);
    eprintln!(
        "greda index: {} — {} files, {} nodes, {} edges in {} ms ({})",
        name,
        stats.files,
        stats.nodes,
        stats.edges,
        wall_ms,
        db_path.display()
    );

    if let Some(emit_path) = emit {
        std::fs::write(&emit_path, serde_json::to_string_pretty(&record)?)
            .with_context(|| format!("write emit artefact {emit_path}"))?;
        eprintln!("greda index: wrote {emit_path}");
    }
    Ok(db_path)
}

/// `greda index <root> --incremental <file>` — reindex exactly one file against
/// the project db that must already exist (a prior full `greda index` run).
fn run_incremental(
    root: &Path,
    db_path: &Path,
    name: &str,
    file: &str,
    emit: Option<String>,
) -> Result<()> {
    if !db_path.exists() {
        anyhow::bail!(
            "{} does not exist — run a full `greda index` before `--incremental`",
            db_path.display()
        );
    }
    let rel = PathBuf::from(file);
    let rel = rel.strip_prefix(root).unwrap_or(&rel);
    let rel = rel.to_string_lossy().replace('\\', "/");

    let t = Instant::now();
    let mut store = Store::open(db_path)?;
    let stats = index::reindex_file(root, &rel, &mut store)?;
    greda_core::schema::set_meta(store.conn(), "indexed_at", &unix_now().to_string())?;
    let wall_ms = t.elapsed().as_millis() as u64;

    let record = json!({
        "command": "index",
        "status": "reindexed",
        "mode": "incremental",
        "project": name,
        "db": db_path.display().to_string(),
        "file": rel,
        "files_touched": stats.files_touched,
        "nodes": stats.nodes,
        "edges": stats.edges,
        "wall_ms": wall_ms,
    });
    println!("{}", serde_json::to_string_pretty(&record)?);
    eprintln!(
        "greda index --incremental: {} — {} file touched, {} nodes, {} edges in {} ms",
        rel, stats.files_touched, stats.nodes, stats.edges, wall_ms
    );

    if let Some(emit_path) = emit {
        std::fs::write(&emit_path, serde_json::to_string_pretty(&record)?)
            .with_context(|| format!("write emit artefact {emit_path}"))?;
        eprintln!("greda index: wrote {emit_path}");
    }
    Ok(())
}
