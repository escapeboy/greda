//! Retrieval — the 3-signal RRF search behind `semantic_query` (ADR-0005 / 0008).
//!
//! Three signals, fused by reciprocal-rank fusion: **vector** (jina embeddings via
//! sqlite-vec ANN), **BM25** (FTS5 over `symbols_fts`), and **graph-proximity**
//! (BFS distance from the lexical/vector seeds over call/import edges). Floors —
//! `Mode::Bm25` and `Mode::Vector` alone — are the S5 ablation: if full RRF does not
//! clear the plain-BM25 floor on the app-semantic stratum, the embedding tier is not
//! earning its 330 MB and ships off-by-default.
//!
//! The engine only RANKS. greda-bench (the referee) scores nDCG@10 — this module
//! never sees the oracle.

use crate::embed::rrf::{Signal, SignalRanking, rrf_fuse};
use crate::embed::vec_store::{ann_search, upsert_vector};
use crate::embed::{EMBED_DIM, Encoder};
use crate::error::Result;
use rusqlite::{Connection, params};
use std::collections::HashSet;
use std::path::Path;

/// Which signals to use. The two floors isolate a single signal for the ablation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Full 3-signal RRF (the product default, if it earns it).
    Rrf,
    /// BM25 only — the lexical floor.
    Bm25,
    /// Vector only — the embedding floor.
    Vector,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "rrf" | "fusion" => Some(Mode::Rrf),
            "bm25" => Some(Mode::Bm25),
            "vector" | "vec" => Some(Mode::Vector),
            _ => None,
        }
    }
}

/// One ranked retrieval result.
#[derive(Debug, Clone)]
pub struct Hit {
    pub id: i64,
    pub qname: String,
    pub file: String,
    pub score: f64,
}

/// Rebuild the `symbols_fts` BM25 index from the located nodes. Cheap; run after
/// indexing. Stubs (empty file) carry no searchable definition and are skipped.
pub fn populate_fts(conn: &Connection) -> Result<usize> {
    conn.execute_batch("DELETE FROM symbols_fts;")?;
    let n = conn.execute(
        "INSERT INTO symbols_fts(rowid, qname, file)
         SELECT id, qname, file FROM nodes WHERE file != '' AND qname NOT LIKE '%/%'",
        [],
    )?;
    Ok(n)
}

/// Refresh the BM25 rows of one file after an incremental reindex.
pub fn refresh_fts(conn: &Connection, file: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM symbols_fts WHERE rowid IN (SELECT id FROM nodes WHERE file = ?1)",
        [file],
    )?;
    conn.execute(
        "INSERT INTO symbols_fts(rowid, qname, file)
         SELECT id, qname, file FROM nodes WHERE file = ?1 AND qname NOT LIKE '%/%'",
        [file],
    )?;
    Ok(())
}

/// Embed every located symbol's SOURCE SUMMARY (its definition span read from the
/// checkout — signature + head of the body, not just the name) and store the vector.
/// Feeding real code, not qnames, is what makes the vector signal semantic rather
/// than a second lexical channel. `repo_root` is the indexed checkout; `nodes.file`
/// is relative to it. Returns the number of symbols embedded.
pub fn embed_symbols(
    conn: &Connection,
    encoder: &dyn Encoder,
    repo_root: &Path,
    batch: usize,
) -> Result<usize> {
    let rows: Vec<(i64, String, String, u32, u32)> = {
        let mut st = conn.prepare(
            "SELECT id, qname, file, start_line, end_line FROM nodes
             WHERE file != '' AND qname NOT LIKE '%/%' ORDER BY id",
        )?;
        let it = st.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        it.collect::<std::result::Result<_, _>>()?
    };
    let mut done = 0usize;
    for chunk in rows.chunks(batch.max(1)) {
        let summaries: Vec<String> = chunk
            .iter()
            .map(|(_, qname, file, s, e)| {
                let sum = summary_of(repo_root, file, *s, *e);
                // Never feed the encoder an empty string — an empty tokenization
                // makes ONNX Runtime's Expand node fail ("invalid expand shape").
                // Fall back to the qname (always non-empty).
                if sum.trim().is_empty() {
                    qname.clone()
                } else {
                    sum
                }
            })
            .collect();
        let refs: Vec<&str> = summaries.iter().map(|s| s.as_str()).collect();
        let vecs = encoder.embed(&refs)?;
        for ((id, _, _, _, _), v) in chunk.iter().zip(vecs.iter()) {
            upsert_vector(conn, *id, v)?;
        }
        done += chunk.len();
    }
    Ok(done)
}

/// Read a symbol's definition summary from disk: the first ~24 lines of its span,
/// capped to keep the token budget bounded. Falls back to the empty string if the
/// file/lines can't be read (the encoder still returns a vector).
fn summary_of(repo_root: &Path, file: &str, start: u32, end: u32) -> String {
    const MAX_LINES: usize = 24;
    const MAX_BYTES: usize = 2048;
    let Some(text) = crate::registry::file_in_repo(repo_root, file)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .filter(|text| !crate::iac::is_withheld(text, file))
    else {
        return String::new();
    };
    let s = start.saturating_sub(1) as usize;
    let e = (end as usize).max(start as usize);
    let mut out = String::new();
    for line in text.lines().skip(s).take((e - s).clamp(1, MAX_LINES)) {
        // Truncate WITHIN a line: a minified/single-line file (base64 blob, packed
        // asset) is one enormous line — pushing it whole then breaking still leaves a
        // multi-KB (22k-token) summary that a hosted encoder rejects (413). Take only
        // up to the remaining byte budget, on a char boundary.
        let remaining = MAX_BYTES.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let mut take = line.len().min(remaining);
        while take > 0 && !line.is_char_boundary(take) {
            take -= 1;
        }
        out.push_str(&line[..take]);
        out.push('\n');
    }
    out
}

/// BM25 lexical ranking. The natural-language query is reduced to its word tokens
/// and MATCHed as a disjunction, so a symptom query retrieves on any shared term;
/// FTS5 `bm25()` orders best (most negative) first.
fn bm25(conn: &Connection, query: &str, k: usize) -> Result<Vec<i64>> {
    let match_expr = fts_or_query(query);
    if match_expr.is_empty() {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare(
        "SELECT rowid FROM symbols_fts
          WHERE symbols_fts MATCH ?1
          ORDER BY bm25(symbols_fts) LIMIT ?2",
    )?;
    let it = st.query_map(params![match_expr, k as i64], |r| r.get::<_, i64>(0))?;
    Ok(it.collect::<std::result::Result<_, _>>()?)
}

/// Turn free text into a safe FTS5 disjunction: `"tok1" OR "tok2" OR ...`. Each
/// token is double-quoted (so it's a literal, never an FTS operator) and short
/// stopwords are dropped.
fn fts_or_query(query: &str) -> String {
    let toks: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 3)
        .map(|t| format!("\"{}\"", t.to_lowercase()))
        .collect();
    toks.join(" OR ")
}

/// Vector ranking via ANN over the stored symbol embeddings.
fn vector(conn: &Connection, encoder: &dyn Encoder, query: &str, k: usize) -> Result<Vec<i64>> {
    let mut vecs = encoder.embed(&[query])?;
    let q: [f32; EMBED_DIM] = vecs.pop().ok_or(crate::error::Error::NotImplemented(
        "encoder returned no vector",
    ))?;
    Ok(ann_search(conn, &q, k)?
        .into_iter()
        .map(|n| n.symbol_id)
        .collect())
}

/// Graph-proximity ranking: BFS outward from the seed symbols over call/import
/// edges (both directions), emitting ids in breadth-first order (seeds first). A
/// structural signal — symbols that call, or are called by, the strong lexical/
/// vector hits rank up. Bounded to `k` results.
fn graph_proximity(conn: &Connection, seeds: &[i64], k: usize) -> Result<Vec<i64>> {
    let mut seen: HashSet<i64> = HashSet::new();
    let mut order: Vec<i64> = Vec::new();
    let mut frontier: Vec<i64> = Vec::new();
    for &s in seeds {
        if seen.insert(s) {
            order.push(s);
            frontier.push(s);
        }
    }
    let mut st = conn.prepare(
        "SELECT dst FROM edges WHERE src = ?1
         UNION SELECT src FROM edges WHERE dst = ?1",
    )?;
    while order.len() < k && !frontier.is_empty() {
        let mut next: Vec<i64> = Vec::new();
        for node in frontier.drain(..) {
            let it = st.query_map(params![node], |r| r.get::<_, i64>(0))?;
            for nb in it {
                let nb = nb?;
                if seen.insert(nb) {
                    order.push(nb);
                    next.push(nb);
                    if order.len() >= k {
                        break;
                    }
                }
            }
            if order.len() >= k {
                break;
            }
        }
        frontier = next;
    }
    order.truncate(k);
    Ok(order)
}

/// Read an `f64` fusion weight from the environment, or fall back to `default`.
fn env_f64(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Run a search in the chosen mode, returning up to `k` hydrated hits.
pub fn search(
    conn: &Connection,
    encoder: Option<&dyn Encoder>,
    query: &str,
    k: usize,
    mode: Mode,
) -> Result<Vec<Hit>> {
    // Over-fetch per signal so fusion has room to reorder.
    let fetch = (k * 4).max(20);
    let ids: Vec<i64> = match mode {
        Mode::Bm25 => bm25(conn, query, k)?,
        Mode::Vector => {
            let enc = encoder.ok_or(crate::error::Error::NotImplemented(
                "vector mode needs an encoder",
            ))?;
            vector(conn, enc, query, k)?
        }
        Mode::Rrf => {
            let bids = bm25(conn, query, fetch)?;
            let vids = match encoder {
                Some(e) => vector(conn, e, query, fetch)?,
                None => Vec::new(),
            };
            // VECTOR-PRIMARY fusion (S5): the vector signal is weighted well above
            // BM25 + graph-proximity, so a strong semantic hit is not diluted by two
            // signals that carry no information on a semantic query (equal-weight RRF
            // scored 3.5x worse than vector alone on the semantic stratum). BM25/graph
            // act as tie-breakers/boosters, not equal partners. Weights are env-tunable
            // (GREDA_RRF_WV/WB/WG) for the tuning sweep; the defaults are the shipped
            // vector-primary weighting.
            let wv = env_f64("GREDA_RRF_WV", 8.0);
            let wb = env_f64("GREDA_RRF_WB", 1.0);
            let wg = env_f64("GREDA_RRF_WG", 0.5);
            // Seed graph proximity from the top VECTOR hits (reinforce the primary
            // signal); fall back to BM25 when no encoder is configured.
            let seeds: Vec<i64> = if vids.is_empty() {
                bids.iter().take(10).copied().collect()
            } else {
                vids.iter().take(10).copied().collect()
            };
            let gids = graph_proximity(conn, &seeds, fetch)?;
            let mut rankings = vec![SignalRanking::weighted(Signal::Bm25, bids, wb)];
            if !vids.is_empty() {
                rankings.push(SignalRanking::weighted(Signal::Vector, vids, wv));
            }
            rankings.push(SignalRanking::weighted(Signal::GraphProximity, gids, wg));
            rrf_fuse(&rankings).into_iter().map(|f| f.id).collect()
        }
    };
    hydrate(conn, &ids, k)
}

/// Map ranked ids to (qname, file), preserving rank order, keeping the first `k`.
fn hydrate(conn: &Connection, ids: &[i64], k: usize) -> Result<Vec<Hit>> {
    let mut out = Vec::new();
    let mut st = conn.prepare_cached("SELECT qname, file FROM nodes WHERE id = ?1")?;
    for (rank, &id) in ids.iter().take(k).enumerate() {
        if let Ok((qname, file)) = st.query_row(params![id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            // Score is the reciprocal rank for a stable, comparable ordering.
            out.push(Hit {
                id,
                qname,
                file,
                score: 1.0 / (rank as f64 + 1.0),
            });
        }
    }
    Ok(out)
}
