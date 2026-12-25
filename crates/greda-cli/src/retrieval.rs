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

/// Most hits `trace` and `explain` list.
const LIMIT: usize = 1000;

/// The repository a graph belongs to: `--repo`, or the parent of its `.greda`.
fn repo_of(db: &Path, repo: Option<&str>) -> PathBuf {
    let beside = || Some(db.parent()?.parent()?.to_path_buf());
    repo.map(PathBuf::from)
        .or_else(beside)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The one symbol `name` means. Several is an error that lists them.
pub(crate) fn one_symbol(store: &Store, name: &str) -> Result<String> {
    use greda_core::trace;
    let conn = store.conn();
    anyhow::ensure!(
        !trace::in_wrong_file(conn, name)?,
        "no `{name}`: that file has no symbol of this name"
    );
    let symbol = trace::canonical(conn, name)?;
    let labels = trace::labels(conn, &symbol)?;
    let mut candidates: Vec<String> = labels.into_iter().map(|(_, label)| label).collect();
    if candidates.len() > 1 {
        let more = candidates.len().saturating_sub(25);
        candidates.truncate(25);
        let more = match more {
            0 => String::new(),
            n => format!("\n  … and {n} more"),
        };
        anyhow::bail!(
            "`{name}` names several symbols:\n  {}{more}",
            candidates.join("\n  ")
        );
    }
    Ok(symbol)
}

/// `greda trace` — print callers or callees of `symbol` as a JSON array.
pub fn run_trace(db: &Path, repo: Option<&str>, symbol: &str, mode: &str) -> Result<()> {
    use greda_core::{model::Provenance, trace, usages};
    let store = open(db)?;
    let symbol = one_symbol(&store, symbol)?;
    let hits = match mode {
        "callers" => {
            let root = repo_of(db, repo);
            let found = usages::callers(
                store.conn(),
                &root,
                &symbol,
                1,
                Provenance::Heuristic,
                LIMIT,
            )?;
            for e in &found.elsewhere {
                eprintln!(
                    "same name, other class: {} ({} callers)",
                    e.target, e.callers
                );
            }
            if found.elsewhere_total > found.elsewhere.len() {
                eprintln!("{} such classes in all", found.elsewhere_total);
            }
            for t in &found.templates {
                eprintln!(
                    "in a template, by name: {}:{}  {}",
                    t.file, t.line.line, t.line.code
                );
            }
            if found.templates_total > found.templates.len() {
                eprintln!("{} such template lines in all", found.templates_total);
            }
            let certain = found.callers.iter().map(|u| (u, true));
            let hits: Vec<_> = certain
                .chain(found.possible.iter().map(|u| (u, false)))
                .map(|(u, certain)| {
                    json!({
                        "qname": u.hit.hit.qname, "file": u.hit.hit.file,
                        "provenance": u.hit.hit.provenance, "certain": certain, "calls": u.calls,
                    })
                })
                .collect();
            hits
        }
        "callees" => trace::callees(store.conn(), &symbol)?
            .iter()
            .map(|h| json!({ "qname": h.qname, "file": h.file, "provenance": h.provenance }))
            .collect(),
        other => anyhow::bail!("unknown --mode `{other}` (callers | callees)"),
    };
    println!("{}", serde_json::to_string(&hits)?);
    Ok(())
}

/// `greda explain <symbol>` — the symbol's callers, with the calling lines, and its
/// callees. Text by default; `--json` emits the structured form.
pub fn run_explain(db: &Path, repo: Option<&str>, symbol: &str, as_json: bool) -> Result<()> {
    use greda_core::{model::Provenance, trace, usages};
    let store = open(db)?;
    let symbol = one_symbol(&store, symbol)?;
    if as_json {
        let explanation = trace::explain(store.conn(), &symbol)?;
        println!("{}", serde_json::to_string(&explanation)?);
        return Ok(());
    }
    let root = repo_of(db, repo);
    let found = usages::callers(
        store.conn(),
        &root,
        &symbol,
        1,
        Provenance::Heuristic,
        LIMIT,
    )?;
    let callees = trace::callees(store.conn(), &symbol)?;
    println!("{}", found.symbol);
    let list = |title: &str, usages: &[usages::Usage]| {
        println!("{title} ({}):", usages.len());
        for u in usages {
            let hit = &u.hit.hit;
            println!("  {} [{}]", hit.qname, hit.provenance);
            for l in &u.calls {
                println!("    {}:{}  {}", hit.file, l.line, l.code);
            }
        }
    };
    list("callers", &found.callers);
    if !found.possible.is_empty() {
        list("possible callers, class unknown", &found.possible);
    }
    if !found.templates.is_empty() {
        println!("in templates, by name ({}):", found.templates_total);
        for t in &found.templates {
            println!("    {}:{}  {}", t.file, t.line.line, t.line.code);
        }
    }
    println!("callees ({}):", callees.len());
    for h in &callees {
        println!("  {} [{}]", h.qname, h.provenance);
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
    Ok(registry::checked_db_path(&root, &name)?)
}

/// Open an indexed project's graph. A missing db is an error, not an empty graph.
pub fn open(db: &Path) -> Result<Store> {
    if !db.exists() {
        anyhow::bail!("{} does not exist; run `greda index` first", db.display());
    }
    Store::open_existing(db).with_context(|| format!("open {}", db.display()))
}
