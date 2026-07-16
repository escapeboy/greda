//! Reciprocal-rank fusion (RRF) over the three rerank signals.
//!
//! ADR-0005: Greda fuses **exactly three** signals — vector similarity, BM25
//! (FTS5), and graph proximity — with RRF, not the 11-signal stack upstream
//! ships. Every signal must earn its place: a signal that does not move
//! nDCG@10 by > 1 point on the 200-query eval set is deleted. To measure that,
//! [`rrf_fuse_ablate`] takes a set of *disabled* signals so lane F can run the
//! with/without ablation on every commit (benchmark-corpus.md §2).
//!
//! RRF score of a document `d`:
//!
//! ```text
//! score(d) = Σ_s  1 / (k + rank_s(d))
//! ```
//!
//! over every enabled signal `s` whose ranking contains `d`, where `rank_s(d)`
//! is `d`'s 1-based position in signal `s`'s ranked list. Documents absent from
//! a signal contribute nothing for that signal. Fusion is deterministic:
//! results are sorted by descending score, ties broken by ascending id.

/// The three — and only three — rerank signals (ADR-0005).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    /// Cosine/L2 similarity from the sqlite-vec ANN search.
    Vector,
    /// BM25 lexical score from the FTS5 index.
    Bm25,
    /// Graph proximity (call/import distance) from the graph.
    GraphProximity,
}

/// One signal's opinion: symbol ids ordered best-first.
#[derive(Debug, Clone)]
pub struct SignalRanking {
    /// Which signal produced this ranking.
    pub signal: Signal,
    /// Symbol ids, most-relevant first. Duplicates are ignored after the first.
    pub ranked: Vec<i64>,
    /// Relative weight of this signal in the fused score. Equal-weight RRF (1.0 for
    /// all) treats signals as peers; a vector-primary fusion weights the vector signal
    /// above BM25/graph so a strong semantic hit is not diluted by two signals that
    /// carry no information on a semantic query (the S5 finding).
    pub weight: f64,
}

impl SignalRanking {
    /// Convenience constructor with equal weight (1.0).
    pub fn new(signal: Signal, ranked: Vec<i64>) -> Self {
        Self {
            signal,
            ranked,
            weight: 1.0,
        }
    }

    /// Constructor with an explicit fusion weight.
    pub fn weighted(signal: Signal, ranked: Vec<i64>, weight: f64) -> Self {
        Self {
            signal,
            ranked,
            weight,
        }
    }
}

/// A fused result: a symbol id and its combined RRF score.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fused {
    /// The symbol id.
    pub id: i64,
    /// Combined RRF score (higher is better).
    pub score: f64,
}

/// The conventional RRF smoothing constant (Cormack et al., 2009).
pub const RRF_K: f64 = 60.0;

/// Fuse all signals with the default constant [`RRF_K`] and no ablation.
pub fn rrf_fuse(rankings: &[SignalRanking]) -> Vec<Fused> {
    rrf_fuse_ablate(rankings, RRF_K, &[])
}

/// Fuse `rankings` with smoothing constant `k`, skipping any signal in
/// `disabled`. This is the per-signal **ablation hook**: lane F disables one
/// signal at a time to measure its nDCG@10 contribution.
///
/// Returns results sorted by descending score, ties broken by ascending id, so
/// the output is fully deterministic for a given input.
pub fn rrf_fuse_ablate(rankings: &[SignalRanking], k: f64, disabled: &[Signal]) -> Vec<Fused> {
    use std::collections::HashMap;

    let mut scores: HashMap<i64, f64> = HashMap::new();

    for ranking in rankings {
        if disabled.contains(&ranking.signal) {
            continue;
        }
        // 1-based rank; a document seen twice in one signal keeps its best rank.
        let mut seen: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for (idx, &id) in ranking.ranked.iter().enumerate() {
            if !seen.insert(id) {
                continue;
            }
            let rank = (idx + 1) as f64;
            *scores.entry(id).or_insert(0.0) += ranking.weight / (k + rank);
        }
    }

    let mut fused: Vec<Fused> = scores
        .into_iter()
        .map(|(id, score)| Fused { id, score })
        .collect();

    // Deterministic order: score desc, then id asc as a stable tie-break.
    fused.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.id.cmp(&b.id))
    });
    fused
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(fused: &[Fused]) -> Vec<i64> {
        fused.iter().map(|f| f.id).collect()
    }

    #[test]
    fn single_signal_preserves_order() {
        let r = vec![SignalRanking::new(Signal::Vector, vec![10, 20, 30])];
        assert_eq!(ids(&rrf_fuse(&r)), vec![10, 20, 30]);
    }

    #[test]
    fn agreement_ranks_consensus_first() {
        // Doc 5 is top of both signals; it must win.
        let r = vec![
            SignalRanking::new(Signal::Vector, vec![5, 1, 2]),
            SignalRanking::new(Signal::Bm25, vec![5, 3, 4]),
        ];
        let out = rrf_fuse(&r);
        assert_eq!(out[0].id, 5);
        // 5 scored by two signals at rank 1: 2/(k+1); the rest only once.
        assert!((out[0].score - 2.0 / (RRF_K + 1.0)).abs() < 1e-12);
    }

    #[test]
    fn deterministic_tie_break_by_id_ascending() {
        // 1 and 2 are symmetric (each rank-1 in one signal) → equal score,
        // lower id first.
        let r = vec![
            SignalRanking::new(Signal::Vector, vec![2, 1]),
            SignalRanking::new(Signal::Bm25, vec![1, 2]),
        ];
        let out = rrf_fuse(&r);
        assert!((out[0].score - out[1].score).abs() < 1e-12);
        assert_eq!(ids(&out), vec![1, 2]);
    }

    #[test]
    fn ablation_hook_drops_a_signal_and_changes_ranking() {
        // Vector ranks 2 first; graph proximity ranks 1 first (and also lists a
        // graph-only doc 99). With both signals, 1 scores in two lists
        // (1/(k+2) + 1/(k+1)) and edges out 2 (1/(k+1)) → 1 leads.
        let r = vec![
            SignalRanking::new(Signal::Vector, vec![2, 1]),
            SignalRanking::new(Signal::GraphProximity, vec![1, 99]),
        ];
        let full = rrf_fuse(&r);
        assert_eq!(full[0].id, 1);
        assert!(ids(&full).contains(&99));

        // Disable graph proximity: 99 vanishes and the vector's rank-1 (2) wins.
        let ablated = rrf_fuse_ablate(&r, RRF_K, &[Signal::GraphProximity]);
        assert_eq!(ablated[0].id, 2);
        assert!(!ids(&ablated).contains(&99));
    }

    #[test]
    fn duplicate_ids_within_signal_count_once_at_best_rank() {
        let r = vec![SignalRanking::new(Signal::Vector, vec![7, 7, 8])];
        let out = rrf_fuse(&r);
        // 7 keeps rank 1, 8 is rank 3 (dup consumed index 1).
        assert_eq!(ids(&out), vec![7, 8]);
        assert!((out[0].score - 1.0 / (RRF_K + 1.0)).abs() < 1e-12);
        assert!((out[1].score - 1.0 / (RRF_K + 3.0)).abs() < 1e-12);
    }
}
