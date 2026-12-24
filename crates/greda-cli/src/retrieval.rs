//! `greda search` + the embed step of `greda index --embed`.
//!
//! The encoder comes from [`configured_encoder`]; without one, BM25 + graph-proximity still
//! work and vector mode is unavailable. The engine ranks; greda-bench scores.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use greda_core::embed::configured_encoder;
use greda_core::graph::Store;
use greda_core::registry;
use greda_core::search::{self, Mode};
use serde_json::json;

/// Embed symbols for vector/rrf search. Returns the number embedded (0 if no
/// encoder is configured/resolvable). `root` is the indexed checkout (embeddings
/// read source spans from it). Called only under `index --embed`, which also
/// authorises the download-on-first-use fetch of the default model.
pub fn embed_after_index(root: &Path, store: &Store, want_embed: bool) -> Result<usize> {
    if let Some(enc) = configured_encoder(want_embed)? {
        let n =
            search::embed_symbols(store.conn(), enc.as_ref(), root, 16).context("embed symbols")?;
        eprintln!("greda index: embedded {n} symbols");
        return Ok(n);
    }
    eprintln!("greda index: no encoder (BM25 ready; use --embed for vector search)");
    Ok(0)
}

/// `greda search` — rank symbols for `query` and print a JSON array of hits.
pub fn run_search(db: &Path, query: &str, mode: &str, k: usize) -> Result<()> {
    let mode = Mode::parse(mode)
        .with_context(|| format!("unknown --mode `{mode}` (rrf | bm25 | vector)"))?;
    let store = open(db)?;
    // rrf + vector genuinely want an encoder → authorise the first-use fetch; bm25
    // needs none, so it never downloads.
    let encoder = configured_encoder(mode != Mode::Bm25)?;
    if mode == Mode::Vector && encoder.is_none() {
        anyhow::bail!(
            "vector mode needs an encoder (set GREDA_MODEL / GREDA_TOKENIZER, build --features ort)"
        );
    }
    let hits = search::search(store.conn(), encoder.as_deref(), query, k, mode)?;
    let arr: Vec<_> = hits
        .iter()
        .map(|h| json!({ "qname": h.qname, "file": h.file, "score": h.score }))
        .collect();
    println!("{}", serde_json::to_string(&arr)?);
    Ok(())
}

/// `greda trace` — print callers or callees of `symbol` as a JSON array.
pub fn run_trace(db: &Path, symbol: &str, mode: &str) -> Result<()> {
    use greda_core::trace;
    let store = open(db)?;
    let hits = match mode {
        "callers" => trace::callers(store.conn(), symbol)?,
        "callees" => trace::callees(store.conn(), symbol)?,
        other => anyhow::bail!("unknown --mode `{other}` (callers | callees)"),
    };
    let arr: Vec<_> = hits
        .iter()
        .map(|h| json!({ "qname": h.qname, "file": h.file, "provenance": h.provenance }))
        .collect();
    println!("{}", serde_json::to_string(&arr)?);
    Ok(())
}

/// `greda explain <symbol>` — the symbol's callers and callees in one view, with
/// the provenance tag inline on every connection. Human tree by default; `--json`
/// emits the structured `Explanation`.
pub fn run_explain(db: &Path, symbol: &str, as_json: bool) -> Result<()> {
    use greda_core::trace;
    let store = open(db)?;
    let ex = trace::explain(store.conn(), symbol)?;
    if as_json {
        println!("{}", serde_json::to_string(&ex)?);
        return Ok(());
    }
    println!("{}", ex.qname);
    if !ex.file.is_empty() {
        println!("  file:   {}", ex.file);
    }
    println!(
        "  degree: {}  ({} callers, {} callees)",
        ex.degree,
        ex.callers.len(),
        ex.callees.len()
    );
    println!("  callers ({}):", ex.callers.len());
    for h in &ex.callers {
        println!("    <-- {} [{}]", h.qname, h.provenance);
    }
    println!("  callees ({}):", ex.callees.len());
    for h in &ex.callees {
        println!("    --> {} [{}]", h.qname, h.provenance);
    }
    Ok(())
}

/// Resolve the db path for a project, exactly as `greda index` names it: the
/// repo directory name unless `--project` says otherwise.
pub fn db_path(
    db: Option<String>,
    project: Option<String>,
    repo: Option<String>,
) -> Result<PathBuf> {
    if let Some(db) = db {
        return Ok(PathBuf::from(db));
    }
    let repo = repo.unwrap_or_else(|| ".".to_string());
    let root = Path::new(&repo)
        .canonicalize()
        .with_context(|| format!("resolve repo root {repo}"))?;
    let name = project.unwrap_or_else(|| registry::default_name(&root));
    registry::validate_name(&name)?;
    Ok(registry::db_path(&root, &name))
}

/// Open an indexed project's graph. A missing db is an error, not an empty graph.
pub fn open(db: &Path) -> Result<Store> {
    if !db.exists() {
        anyhow::bail!("{} does not exist; run `greda index` first", db.display());
    }
    Store::open(db).with_context(|| format!("open {}", db.display()))
}
