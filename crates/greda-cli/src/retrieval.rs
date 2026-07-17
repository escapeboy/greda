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
/// `ort` encoder — from explicit `GREDA_MODEL` + `GREDA_TOKENIZER`, or, when
/// `allow_download` is set and neither is configured, the default jina model
/// resolved from the data dir (downloaded + SHA-256-verified on first use,
/// build-plan S9). None if nothing is configured and download isn't allowed —
/// BM25 + graph-proximity still work. `allow_download` is true only where the
/// caller genuinely wants embeddings (`index --embed`, `search --mode vector|rrf`),
/// so a plain `index` never triggers a 321 MB fetch. Local is the default; a remote
/// backend is only active because the user set it, and we say so on stderr.
#[allow(clippy::unnecessary_wraps)]
pub fn build_encoder(allow_download: bool) -> Result<Option<Box<dyn greda_core::embed::Encoder>>> {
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
    {
        // Explicit model paths win; otherwise fall back to the download-on-first-use
        // default model — but only when the caller actually wants embeddings.
        let explicit = std::env::var_os("GREDA_MODEL")
            .zip(std::env::var_os("GREDA_TOKENIZER"))
            .map(|(m, t)| (PathBuf::from(m), PathBuf::from(t)));
        let resolved = match explicit {
            Some(pair) => Some(pair),
            None if allow_download => Some(
                greda_core::embed::model_cache::resolve_jina()
                    .context("resolve default jina model (download-on-first-use)")?,
            ),
            None => None,
        };
        if let Some((model, tok)) = resolved {
            let enc = greda_core::embed::ort_encoder::OrtEncoder::from_files(&model, &tok)
                .context("build ort encoder")?;
            return Ok(Some(Box::new(enc)));
        }
    }
    let _ = allow_download;
    Ok(None)
}

/// Build the BM25 lexical index over the indexed symbols. Runs on EVERY index —
/// it needs no model, so lexical search is the T0 promise: works with zero
/// dependencies right after `greda index`.
pub fn populate_bm25(store: &Store) -> Result<()> {
    search::populate_fts(store.conn()).context("populate symbols_fts")?;
    Ok(())
}

/// Embed symbols for vector/rrf search. Returns the number embedded (0 if no
/// encoder is configured/resolvable). `root` is the indexed checkout (embeddings
/// read source spans from it). Called only under `index --embed`, which also
/// authorises the download-on-first-use fetch of the default model.
pub fn embed_after_index(root: &Path, store: &Store, want_embed: bool) -> Result<usize> {
    if let Some(enc) = build_encoder(want_embed)? {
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
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
    // rrf + vector genuinely want an encoder → authorise the first-use fetch; bm25
    // needs none, so it never downloads.
    let encoder = build_encoder(mode != Mode::Bm25)?;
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
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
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
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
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
