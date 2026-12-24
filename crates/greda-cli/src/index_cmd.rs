//! `greda index` — the real streaming index pipeline (product surface).
//!
//! Replaces the S0 `pending` placeholder: drives `greda_core::pipeline`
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
use greda_core::pipeline;
use greda_core::registry::{self, Project};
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

/// Record the project so the MCP server and the app find it from any directory.
/// The index itself is already usable, so a failure is only a warning.
pub fn register(root: &Path, name: &str, db: &Path) {
    let project = Project {
        name: name.to_string(),
        root: root.to_path_buf(),
        db: db.to_path_buf(),
    };
    if let Err(e) = registry::register(&registry::data_root(), &project) {
        eprintln!("greda index: not registered for the MCP server: {e}");
    }
}

/// Run a real index over `path`. `emit` optionally writes the run stats to a JSON
/// artefact (used by the bench harness / for recall+throughput scoring).
/// `incremental`, when set, re-parses and re-indexes exactly that one
/// repo-relative file against the EXISTING project db instead of a full
/// reindex (build-plan S6 — the O(1) byte-range incremental path).
#[allow(clippy::too_many_arguments)]
pub fn run(
    path: &str,
    mode: Mode,
    name: Option<String>,
    emit: Option<String>,
    embed: bool,
    incremental: Option<String>,
    framework: bool,
    scip: Option<PathBuf>,
) -> Result<PathBuf> {
    let root = registry::allowed_repo(Path::new(path))?;
    let name = name.unwrap_or_else(|| registry::default_name(&root));
    registry::validate_name(&name)?;

    if let Some(file) = incremental {
        let db_path = registry::checked_db_path(&root, &name)?;
        run_incremental(&root, &db_path, &name, &file, emit)?;
        return Ok(db_path);
    }

    let t = Instant::now();
    let pass = |store: &Store| {
        if framework || matches!(mode, Mode::Full) {
            let f = greda_semantics::framework::resolve_framework(&root, store)?;
            if f.files > 0 {
                eprintln!(
                    "greda index: {} call(s) resolved by declared type, {} by Laravel facade or model, over {} PHP file(s)",
                    f.typed_edges, f.facade_edges, f.files
                );
            }
        }
        if let Some(path) = &scip {
            let s = greda_semantics::scip::import(&root, store, path)?;
            eprintln!(
                "greda index: {} call(s) from the SCIP index over {} file(s), {} skipped",
                s.edges, s.files, s.skipped
            );
        }
        Ok(())
    };
    let indexed = pipeline::index_repository(&root, &name, &|_, _| {}, Some(&pass))?;
    let (db_path, stats) = (indexed.db, indexed.stats);
    register(&root, &name, &db_path);
    // Embeddings only with --embed (may fetch the model on first use).
    let embedded = if embed {
        let store = Store::open(&db_path)?;
        crate::retrieval::embed_after_index(&root, &store, embed)?
    } else {
        if indexed.embeddings_dropped > 0 {
            eprintln!(
                "greda index: {} embeddings of the old code were dropped; pass --embed to rebuild them",
                indexed.embeddings_dropped
            );
        }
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
    greda_semantics::framework::after_change(root, &mut store, std::slice::from_ref(&rel))?;
    // `indexed_at` only: other files may still be out of date, and
    // `index::stale_files` must keep finding them.
    let now = std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    greda_core::schema::set_meta(store.conn(), "indexed_at", &now.to_string())?;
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
