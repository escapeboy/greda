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

/// S5 — one query's ranked result list (top-k qualified names).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalResult {
    pub id: String,
    /// Ranked qnames, best first.
    pub ranked: Vec<String>,
}

/// S5 — an engine's rankings over the query set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalRun {
    pub engine: String,
    pub results: Vec<RetrievalResult>,
}

/// S5 — one query's three raw signal rankings (ADR-0005: vector, BM25, graph
/// proximity). The referee fuses these with RRF and computes the ablation
/// itself, so a lane cannot self-certify a signal's contribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalRankings {
    pub id: String,
    /// Ranked qnames from the vector (embedding) signal, best first.
    pub vector: Vec<String>,
    /// Ranked qnames from the BM25 lexical signal.
    pub bm25: Vec<String>,
    /// Ranked qnames from the graph-proximity signal.
    pub graph: Vec<String>,
}

/// S5 — an engine's per-query signal rankings over the query set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AblationRun {
    pub engine: String,
    pub results: Vec<SignalRankings>,
}

/// S5 — the 3-signal ablation (ADR-0005), mean nDCG@10 for each configuration.
/// Computed by the referee from an [`AblationRun`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Ablation {
    /// All three signals fused (vector + BM25 + graph proximity).
    pub full: f64,
    pub minus_vector: f64,
    pub minus_bm25: f64,
    pub minus_graph: f64,
}

impl Ablation {
    /// nDCG@10 contribution of each signal = full − (full without that signal).
    /// Order: (vector, bm25, graph).
    pub fn contributions(&self) -> (f64, f64, f64) {
        (
            self.full - self.minus_vector,
            self.full - self.minus_bm25,
            self.full - self.minus_graph,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ablation_contributions_are_deltas_from_full() {
        let a = Ablation {
            full: 0.80,
            minus_vector: 0.60,
            minus_bm25: 0.79,
            minus_graph: 0.72,
        };
        let (v, b, g) = a.contributions();
        assert!((v - 0.20).abs() < 1e-9);
        assert!((b - 0.01).abs() < 1e-9);
        assert!((g - 0.08).abs() < 1e-9);
    }
}
