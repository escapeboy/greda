//! The **referee contract**: the result artifacts each lane must emit for its
//! gate to be scored objectively.
//!
//! A lane runs the real engine and writes raw measurements (counts, timings, RSS
//! samples, predictions, rankings) to a JSON file under `bench/results/`. The
//! referee owns the *ground truth* and the *scoring* — a lane submits predictions,
//! never a self-computed headline number. When the file is absent the gate is
//! PENDING, not green; that is correct until the lane lands.
//!
//! Paths are documented in `bench/README.md`.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Load a typed result artifact, returning `Ok(None)` when the file does not
/// exist (→ the gate reports PENDING) and `Err` only when it exists but is
/// malformed (→ the gate reports FAIL, never silently passes).
pub fn load<T: for<'de> Deserialize<'de>>(path: &Path) -> anyhow::Result<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)?;
    let value =
        serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    Ok(Some(value))
}

/// S1 — node/edge counts produced by indexing the pinned laravel fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureCounts {
    pub nodes: u64,
    pub edges: u64,
}

/// S1 — the expected counts (committed alongside the fixture) with a tolerance.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExpectedCounts {
    pub nodes: u64,
    pub edges: u64,
    /// Fractional tolerance (e.g. `0.05` for ±5%). "±tolerance" (build-plan S1).
    pub tolerance: f64,
}

/// S1 — time-to-first-useful-query, milliseconds (architecture.md targets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct T0Timings {
    pub laravel_ms: u64,
    pub django_ms: u64,
}

/// S1 — Greda's full-index wall + peak RSS per gate corpus (`greda index
/// --mode full`, release). The referee joins this against [`UpstreamBaseline`]
/// and computes the throughput ratio itself (never trusts a precomputed one).
#[derive(Debug, Clone, Deserialize)]
pub struct GredaFullIndex {
    pub gate_corpora: std::collections::BTreeMap<String, GredaCorpusRun>,
}

/// One Greda full-index run.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct GredaCorpusRun {
    /// Process wall in seconds (the figure comparable to upstream's `/usr/bin/time`).
    pub real_s: f64,
    pub peak_rss_mb: u64,
}

/// S1 — within-run RSS trajectory (`measure s1flat`): the PRIMARY RSS-flat metric.
/// `anon` is anonymous memory (mmap off — the leak-relevant quantity); the gate
/// asserts it plateaus rather than climbing monotonically to the end.
#[derive(Debug, Clone, Deserialize)]
pub struct WithinRunRss {
    pub anon: Vec<RssPoint>,
}

/// One within-run RSS sample.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct RssPoint {
    #[allow(dead_code)]
    pub t_ms: u64,
    pub rss_mb: u64,
}

/// S1 — the few-large-files regression: peak RSS of the pathological corpus that
/// OOM'd the old file-count backpressure. Must stay ≤ 500 MB (`measure s1regression`).
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct RssRegression {
    pub peak_rss_mb: u64,
}

/// S1 — one corpus's peak RSS + graph size, for the cross-corpus MB/edge-scaling
/// metric (`measure s1invariance`). RSS must track `nodes` (~distinct symbols), not
/// `edges` (the corpus-size dimension).
#[derive(Debug, Clone, Deserialize)]
pub struct RssInvariancePoint {
    pub corpus: String,
    pub nodes: u64,
    pub edges: u64,
    pub peak_rss_mb: u64,
}

/// S-1 — upstream's from-source baseline (`bench/results/upstream-baseline.json`).
/// Only the fields the S1 gate needs are modelled; unknown fields are ignored.
#[derive(Debug, Clone, Deserialize)]
pub struct UpstreamBaseline {
    pub corpora: std::collections::BTreeMap<String, UpstreamCorpus>,
}

/// One upstream corpus entry; the S1 throughput gate uses `full` (same edge-pass
/// scope as Greda's full index).
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct UpstreamCorpus {
    pub full: UpstreamModeRun,
}

/// One upstream index run (a mode).
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct UpstreamModeRun {
    pub wall_s: f64,
}

/// S2 — query latencies in microseconds (architecture.md performance targets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryLatency {
    pub p99_us: u64,
    pub trace_depth5_us: u64,
}

/// S4 — one resolver prediction for a labelled call site, keyed by position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSitePrediction {
    pub file: String,
    pub line: u32,
    pub col: u32,
    /// The declaration the engine resolved the call to; `None` = no resolution.
    #[serde(default)]
    pub predicted_decl_symbol: Option<String>,
    /// ADR-0009 rewrite tier that produced a CONCRETE target (`facade`/`container`/
    /// `eloquent`); `None` = the honest LSP fallback (facade-class/interface) or
    /// unresolved. Splits covered-fraction from fallback-rate in the S4 report.
    #[serde(default)]
    pub via: Option<String>,
}

/// S4 — an engine's predictions over the labelled call-site set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSiteRun {
    /// `greda` or `upstream` — both scored on the identical set.
    pub engine: String,
    pub predictions: Vec<CallSitePrediction>,
}

/// S5 — the scored nDCG@10 aggregate written by the referee harness
/// (`bench/oracle/tools/run_ndcg.py`) over the temporally-honest, stratified
/// 252-query oracle (`bench/oracle/ndcg-set-final.jsonl`). Option-C ruling
/// (2026-07-17): the coded gate reads this authoritative aggregate, not a
/// self-scored Rust artefact — the Python harness IS the referee (it drives
/// `greda search` as an external process and never imports greda-core, so the
/// system under test cannot produce its own ground truth). `modes` maps each
/// retrieval mode (`rrf`/`bm25`/`vector`) to `"<corpus_type>|<difficulty>"`
/// stratum → mean nDCG@10. See `docs/blockers/s5.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NdcgAggregate {
    /// Number of queries scored (must equal the oracle line count).
    pub n: u64,
    /// mode → stratum-key → mean nDCG@10. Stratum keys: `"all|all"`,
    /// `"laravel-app|semantic"`, `"laravel-app|lexical"`, `"framework|semantic"`,
    /// `"framework|lexical"`, etc.
    pub modes: std::collections::HashMap<String, std::collections::HashMap<String, f64>>,
}

impl NdcgAggregate {
    /// Mean nDCG@10 for one mode on one stratum, or `None` if unmeasured.
    pub fn score(&self, mode: &str, stratum: &str) -> Option<f64> {
        self.modes.get(mode)?.get(stratum).copied()
    }
}

/// S5 — the upstream lexical-only capability box-check (ADR-0010 framing;
/// `bench/results/s5-NOTES.md`). Upstream (`codebase-memory-mcp`) exposes only
/// lexical search — it has NO semantic/vector tier — so its semantic-stratum
/// nDCG@10 is 0.000 **by capability, not by measurement**. The gate asserts this
/// structural fact and that Greda's semantic tier exists where upstream's does
/// not: a capability difference, never a scoreboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpstreamCapability {
    pub system: String,
    pub version: String,
    /// Whether upstream has any semantic/vector retrieval tier (false for
    /// codebase-memory-mcp — lexical FTS only).
    pub has_semantic_tier: bool,
    /// Upstream's semantic-stratum nDCG@10 — 0.0 by capability when the tier is
    /// absent.
    pub semantic_ndcg_at_10: f64,
}
