//! `greda search` + the embed step of `greda index --embed`.
//!
//! Builds the `ort` encoder from model files named by `GREDA_MODEL` /
//! `GREDA_TOKENIZER` (feature `ort`); without them, BM25 + graph-proximity still
//! work and vector mode is unavailable. The engine ranks; greda-bench scores.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use greda_core::graph::Store;
use greda_core::search::{self, Mode};
use serde_json::json;

/// Pick the encoder from configuration (ADR-0010): a remote OpenAI-compatible
/// endpoint (`GREDA_EMBED_ENDPOINT`) takes precedence when set; otherwise the local
/// `ort` encoder (`GREDA_MODEL` + `GREDA_TOKENIZER`). None if neither is configured —
/// BM25 + graph-proximity still work. Local is the default; a remote backend is only
/// active because the user set it, and we say so on stderr ("code leaves the machine").
#[allow(clippy::unnecessary_wraps)]
pub fn build_encoder() -> Result<Option<Box<dyn greda_core::embed::Encoder>>> {
    #[cfg(feature = "remote-encoder")]
    if let Some(ep) = std::env::var_os("GREDA_EMBED_ENDPOINT") {
        let ep = ep.to_string_lossy().into_owned();
        let model = std::env::var("GREDA_EMBED_MODEL")
            .unwrap_or_else(|_| "jina-embeddings-v2-base-code".to_string());
        let key = std::env::var("GREDA_EMBED_KEY").ok();
        // ADR-0010 constraint #3: explicit one-time disclosure of exactly what leaves
        // the machine and to where, before the first remote embedding. Local is the
        // default + guarantee; this backend is active only because the user set it.
        let host = ep
            .split("://")
            .nth(1)
            .and_then(|r| r.split('/').next())
            .unwrap_or(&ep);
        eprintln!(
            "⚠ ADR-0010 REMOTE ENCODER ENABLED (opt-in). Your code LEAVES THIS MACHINE:\n\
             \x20  symbol source summaries are sent to {host} (model {model}).\n\
             \x20  The '100% local, zero telemetry' guarantee applies to the DEFAULT\n\
             \x20  (local) configuration only. Unset GREDA_EMBED_ENDPOINT to stay local."
        );
        let enc = greda_core::embed::remote_encoder::RemoteEncoder::new(ep, model, key);
        return Ok(Some(Box::new(enc)));
    }
    #[cfg(feature = "ort")]
    if let (Some(model), Some(tok)) = (
        std::env::var_os("GREDA_MODEL"),
        std::env::var_os("GREDA_TOKENIZER"),
    ) {
        let enc = greda_core::embed::ort_encoder::OrtEncoder::from_files(
            Path::new(&model),
            Path::new(&tok),
        )
        .context("build ort encoder from GREDA_MODEL / GREDA_TOKENIZER")?;
        return Ok(Some(Box::new(enc)));
    }
    Ok(None)
}

/// Post-index retrieval prep: always (re)build the BM25 index; embed symbols too
/// when an encoder is available. Returns the number of symbols embedded (0 if no
/// encoder). `root` is the indexed checkout (embeddings read source spans from it).
pub fn embed_after_index(root: &Path, store: &Store) -> Result<usize> {
    search::populate_fts(store.conn()).context("populate symbols_fts")?;
    if let Some(enc) = build_encoder()? {
        let n =
            search::embed_symbols(store.conn(), enc.as_ref(), root, 16).context("embed symbols")?;
        eprintln!("greda index: embedded {n} symbols");
        return Ok(n);
    }
    eprintln!("greda index: no encoder (BM25 ready; set GREDA_MODEL to embed)");
    Ok(0)
}

/// `greda search` — rank symbols for `query` and print a JSON array of hits.
pub fn run_search(db: &Path, query: &str, mode: &str, k: usize) -> Result<()> {
    let mode = Mode::parse(mode)
        .with_context(|| format!("unknown --mode `{mode}` (rrf | bm25 | vector)"))?;
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
    let encoder = build_encoder()?;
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

/// Resolve the db path for a project, mirroring `greda index`'s `<root>/.greda/<name>.db`.
pub fn db_path(
    db: Option<String>,
    project: Option<String>,
    repo: Option<String>,
) -> Result<PathBuf> {
    if let Some(db) = db {
        return Ok(PathBuf::from(db));
    }
    let root = repo.unwrap_or_else(|| ".".to_string());
    let name = project.unwrap_or_else(|| "project".to_string());
    Ok(PathBuf::from(root)
        .join(".greda")
        .join(format!("{name}.db")))
}
