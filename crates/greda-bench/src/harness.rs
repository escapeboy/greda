//! Scoring harnesses — join ground truth (owned by the referee) with an engine's
//! raw predictions (owned by the lane) and compute the gate numbers.
//!
//! The referee scores; a lane never submits a self-computed headline. All math
//! routes through [`crate::metrics`].

use std::collections::BTreeMap;
use std::collections::HashMap;

use crate::dataset::{CallSite, Query, Stratum};
use crate::metrics;
use crate::results::{Ablation, AblationRun, CallSiteRun, RetrievalRun};

/// Precision/recall/F1 for one stratum (or the overall roll-up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StratumScore {
    pub total: u32,
    /// Correct resolutions (tp).
    pub correct: u32,
    /// Wrong resolutions — engine emitted an edge to the wrong declaration (fp).
    pub wrong: u32,
    /// Unresolved — engine emitted no edge (fn only).
    pub none: u32,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
}

impl StratumScore {
    fn from_counts(correct: u32, wrong: u32, none: u32) -> Self {
        // Edge model (benchmark-corpus.md §1): one correct edge per site. A wrong
        // prediction is both a false positive (wrong edge emitted) and a false
        // negative (true edge missed); a non-prediction is a false negative only.
        let tp = correct;
        let fp = wrong;
        let fn_ = wrong + none;
        let precision = metrics::precision(tp, fp);
        let recall = metrics::recall(tp, fn_);
        StratumScore {
            total: correct + wrong + none,
            correct,
            wrong,
            none,
            precision,
            recall,
            f1: metrics::f1(precision, recall),
        }
    }
}

/// The full call-site scoring: per-stratum and overall (the S4 number).
#[derive(Debug, Clone)]
pub struct CallSiteScore {
    pub per_stratum: BTreeMap<Stratum, StratumScore>,
    pub overall: StratumScore,
}

/// Score an engine's call-site predictions against the labelled set.
pub fn score_callsites(labels: &[CallSite], run: &CallSiteRun) -> CallSiteScore {
    // (file, line, col) → predicted declaration symbol (None = unresolved).
    let mut preds: HashMap<(&str, u32, u32), Option<&str>> = HashMap::new();
    for p in &run.predictions {
        preds.insert(
            (p.file.as_str(), p.line, p.col),
            p.predicted_decl_symbol.as_deref(),
        );
    }

    let mut correct: BTreeMap<Stratum, u32> = BTreeMap::new();
    let mut wrong: BTreeMap<Stratum, u32> = BTreeMap::new();
    let mut none: BTreeMap<Stratum, u32> = BTreeMap::new();

    for label in labels {
        let key = (label.file.as_str(), label.line, label.col);
        match preds.get(&key) {
            Some(Some(sym)) if *sym == label.expected_decl_symbol => {
                *correct.entry(label.stratum).or_insert(0) += 1;
            }
            Some(Some(_)) => {
                *wrong.entry(label.stratum).or_insert(0) += 1;
            }
            // Present-but-null, or no prediction at all → unresolved.
            _ => {
                *none.entry(label.stratum).or_insert(0) += 1;
            }
        }
    }

    let mut per_stratum = BTreeMap::new();
    let (mut tc, mut tw, mut tn) = (0, 0, 0);
    for s in Stratum::ALL {
        let c = *correct.get(&s).unwrap_or(&0);
        let w = *wrong.get(&s).unwrap_or(&0);
        let n = *none.get(&s).unwrap_or(&0);
        tc += c;
        tw += w;
        tn += n;
        per_stratum.insert(s, StratumScore::from_counts(c, w, n));
    }

    CallSiteScore {
        per_stratum,
        overall: StratumScore::from_counts(tc, tw, tn),
    }
}

/// Mean nDCG@10 of an engine's rankings against the labelled query set.
/// Binary relevance: a ranked result gains `1.0` iff it is in the query's
/// relevant set.
pub fn score_retrieval(queries: &[Query], run: &RetrievalRun) -> f64 {
    let ranked: HashMap<&str, &Vec<String>> = run
        .results
        .iter()
        .map(|r| (r.id.as_str(), &r.ranked))
        .collect();

    if queries.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0;
    for q in queries {
        let gains: Vec<f64> = ranked
            .get(q.id.as_str())
            .map(|r| {
                r.iter()
                    .map(|qn| if q.relevant.contains(qn) { 1.0 } else { 0.0 })
                    .collect()
            })
            .unwrap_or_default();
        sum += metrics::ndcg_at_k(&gains, 10);
    }
    sum / queries.len() as f64
}

/// Mean nDCG@10 over a per-query set of ranked qname lists (binary relevance).
fn mean_ndcg(queries: &[Query], ranked_by_id: &HashMap<&str, Vec<String>>) -> f64 {
    if queries.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0;
    for q in queries {
        let gains: Vec<f64> = ranked_by_id
            .get(q.id.as_str())
            .map(|r| {
                r.iter()
                    .map(|qn| if q.relevant.contains(qn) { 1.0 } else { 0.0 })
                    .collect()
            })
            .unwrap_or_default();
        sum += metrics::ndcg_at_k(&gains, 10);
    }
    sum / queries.len() as f64
}

/// The 3-signal ablation (ADR-0005). The referee fuses the raw signal rankings
/// with RRF and computes nDCG@10 for the full fusion and for each leave-one-out
/// configuration — the lane submits rankings, never a self-computed contribution.
pub fn score_ablation(queries: &[Query], run: &AblationRun) -> Ablation {
    // Fuse the chosen signals per query, then mean-nDCG the fused ordering.
    let fuse = |include_vec: bool, include_bm25: bool, include_graph: bool| -> f64 {
        let mut ranked_by_id: HashMap<&str, Vec<String>> = HashMap::new();
        for s in &run.results {
            let mut lists: Vec<Vec<String>> = Vec::new();
            if include_vec {
                lists.push(s.vector.clone());
            }
            if include_bm25 {
                lists.push(s.bm25.clone());
            }
            if include_graph {
                lists.push(s.graph.clone());
            }
            let fused: Vec<String> = metrics::rrf_fuse(&lists, metrics::RRF_K)
                .into_iter()
                .map(|(qn, _)| qn)
                .collect();
            ranked_by_id.insert(s.id.as_str(), fused);
        }
        mean_ndcg(queries, &ranked_by_id)
    };

    Ablation {
        full: fuse(true, true, true),
        minus_vector: fuse(false, true, true),
        minus_bm25: fuse(true, false, true),
        minus_graph: fuse(true, true, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::{CallSitePrediction, RetrievalResult, SignalRankings};

    fn label(stratum: Stratum, line: u32, expected: &str) -> CallSite {
        CallSite {
            file: "f.php".into(),
            line,
            col: 1,
            symbol: "x".into(),
            expected_decl_file: "d.php".into(),
            expected_decl_symbol: expected.into(),
            stratum,
            corpus: "laravel/framework".into(),
        }
    }

    fn pred(line: u32, decl: Option<&str>) -> CallSitePrediction {
        CallSitePrediction {
            file: "f.php".into(),
            line,
            col: 1,
            predicted_decl_symbol: decl.map(String::from),
        }
    }

    #[test]
    fn callsite_scoring_correct_wrong_and_missing() {
        let labels = vec![
            label(Stratum::Facade, 1, "A::x"),
            label(Stratum::Facade, 2, "B::y"),
            label(Stratum::Facade, 3, "C::z"),
        ];
        let run = CallSiteRun {
            engine: "greda".into(),
            predictions: vec![
                pred(1, Some("A::x")),  // correct
                pred(2, Some("WRONG")), // wrong
                pred(3, None),          // unresolved
            ],
        };
        let score = score_callsites(&labels, &run);
        let f = score.per_stratum[&Stratum::Facade];
        assert_eq!((f.correct, f.wrong, f.none), (1, 1, 1));
        // precision = 1/(1+1) = 0.5 ; recall = 1/3.
        assert!((f.precision - 0.5).abs() < 1e-9);
        assert!((f.recall - 1.0 / 3.0).abs() < 1e-9);
        assert!((score.overall.precision - 0.5).abs() < 1e-9);
    }

    #[test]
    fn perfect_resolution_scores_one() {
        let labels = vec![label(Stratum::DirectStatic, 1, "A::x")];
        let run = CallSiteRun {
            engine: "greda".into(),
            predictions: vec![pred(1, Some("A::x"))],
        };
        let s = score_callsites(&labels, &run).overall;
        assert!((s.precision - 1.0).abs() < 1e-9);
        assert!((s.recall - 1.0).abs() < 1e-9);
        assert!((s.f1 - 1.0).abs() < 1e-9);
    }

    #[test]
    fn retrieval_perfect_ranking_scores_one() {
        let queries = vec![Query {
            id: "q1".into(),
            query: "x".into(),
            relevant: vec!["A::x".into()],
            corpus: "c".into(),
        }];
        let run = RetrievalRun {
            engine: "greda".into(),
            results: vec![RetrievalResult {
                id: "q1".into(),
                ranked: vec!["A::x".into(), "B::y".into()],
            }],
        };
        assert!((score_retrieval(&queries, &run) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn ablation_credits_the_signal_that_finds_the_answer() {
        let queries = vec![Query {
            id: "q1".into(),
            query: "x".into(),
            relevant: vec!["HIT".into()],
            corpus: "c".into(),
        }];
        // Only the vector signal ranks the relevant answer first; bm25/graph miss.
        let run = AblationRun {
            engine: "greda".into(),
            results: vec![SignalRankings {
                id: "q1".into(),
                vector: vec!["HIT".into(), "x".into()],
                bm25: vec!["a".into(), "b".into()],
                graph: vec!["c".into(), "d".into()],
            }],
        };
        let a = score_ablation(&queries, &run);
        let (v, b, g) = a.contributions();
        // Dropping vector should cost the most nDCG; dropping bm25/graph costs less.
        assert!(v > b, "vector contribution {v} should exceed bm25 {b}");
        assert!(v > g, "vector contribution {v} should exceed graph {g}");
    }

    #[test]
    fn retrieval_missing_query_scores_zero() {
        let queries = vec![Query {
            id: "q1".into(),
            query: "x".into(),
            relevant: vec!["A::x".into()],
            corpus: "c".into(),
        }];
        let run = RetrievalRun {
            engine: "greda".into(),
            results: vec![],
        };
        assert_eq!(score_retrieval(&queries, &run), 0.0);
    }
}
