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

/// Which label convention a call-site scoring compares predictions against
/// (build-plan S4 correction #6 — report BOTH).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Convention {
    /// The concrete forwarded target — the headline number the ≥97% gate uses.
    Concrete,
    /// The dispatch frame an LSP lands on — the secondary number. Credits the
    /// engine for reaching the machinery even when it can't cross to the concrete.
    Immediate,
}

/// The expected symbol for `label` under `conv`. For [`Convention::Immediate`],
/// a site with no distinct dispatch frame falls back to its concrete target.
fn expected_under(label: &CallSite, conv: Convention) -> &str {
    match conv {
        Convention::Concrete => &label.expected_decl_symbol,
        Convention::Immediate => label
            .immediate_decl_symbol
            .as_deref()
            .unwrap_or(&label.expected_decl_symbol),
    }
}

/// Score an engine's call-site predictions against the labelled set, comparing
/// against the CONCRETE target (the headline convention).
pub fn score_callsites(labels: &[CallSite], run: &CallSiteRun) -> CallSiteScore {
    score_callsites_conv(labels, run, Convention::Concrete)
}

/// Score under an explicit label convention (concrete or immediate-frame).
pub fn score_callsites_conv(
    labels: &[CallSite],
    run: &CallSiteRun,
    conv: Convention,
) -> CallSiteScore {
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
        let expected = expected_under(label, conv);
        // Polymorphic ruling: a declared interface/abstract/trait method is also a
        // hit (concrete convention only — the immediate convention has its own label).
        let poly_ok =
            |sym: &str| conv == Convention::Concrete && label.accept_also.iter().any(|a| a == sym);
        match preds.get(&key) {
            Some(Some(sym)) if *sym == expected || poly_ok(sym) => {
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

/// ADR-0009 three-number coverage for one stratum. Precision is over the CONCRETE
/// edges the engine actually emits; covered-fraction and fallback-rate tell the
/// truth about how much it reaches concrete vs. honestly falls back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoverageScore {
    pub total: u32,
    /// Emitted a concrete target that matches the oracle.
    pub concrete_correct: u32,
    /// Emitted a concrete target that does NOT match (should be ~0 — fail-safe).
    pub concrete_wrong: u32,
    /// Kept the honest non-concrete LSP edge (facade-class / interface) — NOT wrong.
    pub fallback: u32,
    /// Emitted nothing.
    pub unresolved: u32,
}

impl CoverageScore {
    /// Precision over concrete claims only (build-plan: "of the edges we DO rewrite,
    /// how many are right"). 1.0 when no concrete claim was made.
    pub fn precision(&self) -> f64 {
        let claims = self.concrete_correct + self.concrete_wrong;
        if claims == 0 {
            1.0
        } else {
            self.concrete_correct as f64 / claims as f64
        }
    }
    /// Share of sites resolved to a concrete target via any tier (the recall-shaped
    /// truth number).
    pub fn covered_fraction(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.concrete_correct + self.concrete_wrong) as f64 / self.total as f64
        }
    }
    /// Share landing on the honest facade-class / interface fallback.
    pub fn fallback_rate(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.fallback as f64 / self.total as f64
        }
    }
}

/// Strata whose LSP result is inherently non-concrete (facade class / interface /
/// null), so only a `via`-tagged rewrite counts as a concrete claim; a `via:none`
/// prediction is the honest fallback. Every other stratum is concrete-by-LSP.
fn is_dynamic(s: Stratum) -> bool {
    matches!(s, Stratum::Facade | Stratum::Container | Stratum::Eloquent)
}

/// A prediction keyed by position: (predicted symbol, `via` tag).
type PredEntry<'a> = (&'a Option<String>, &'a Option<String>);

/// Per-stratum ADR-0009 coverage from an engine's predictions.
pub fn coverage_report(labels: &[CallSite], run: &CallSiteRun) -> BTreeMap<Stratum, CoverageScore> {
    let mut preds: HashMap<(&str, u32, u32), PredEntry> = HashMap::new();
    for p in &run.predictions {
        preds.insert(
            (p.file.as_str(), p.line, p.col),
            (&p.predicted_decl_symbol, &p.via),
        );
    }
    let mut out: BTreeMap<Stratum, CoverageScore> = Stratum::ALL
        .iter()
        .map(|s| {
            (
                *s,
                CoverageScore {
                    total: 0,
                    concrete_correct: 0,
                    concrete_wrong: 0,
                    fallback: 0,
                    unresolved: 0,
                },
            )
        })
        .collect();

    for label in labels {
        let sc = out.get_mut(&label.stratum).unwrap();
        sc.total += 1;
        let key = (label.file.as_str(), label.line, label.col);
        let (pred, via) = preds.get(&key).copied().unwrap_or((&None, &None));
        match pred {
            None => sc.unresolved += 1,
            Some(p) => {
                // Dynamic stratum + no via = the honest non-concrete fallback.
                if is_dynamic(label.stratum) && via.is_none() {
                    sc.fallback += 1;
                } else if *p == label.expected_decl_symbol || label.accept_also.contains(p) {
                    // includes the polymorphic declared-type answer.
                    sc.concrete_correct += 1;
                } else {
                    sc.concrete_wrong += 1;
                }
            }
        }
    }
    out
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
            immediate_decl_symbol: None,
            accept_also: Vec::new(),
            polymorphic: false,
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
            via: None,
        }
    }

    fn pred_via(line: u32, decl: Option<&str>, via: Option<&str>) -> CallSitePrediction {
        CallSitePrediction {
            file: "f.php".into(),
            line,
            col: 1,
            predicted_decl_symbol: decl.map(String::from),
            via: via.map(String::from),
        }
    }

    #[test]
    fn coverage_splits_concrete_fallback_unresolved() {
        // 4 facade sites: 1 rewritten-correct, 1 rewritten-wrong, 1 honest fallback
        // (via=none, non-concrete kept), 1 unresolved.
        let labels = vec![
            label(Stratum::Facade, 1, "Illuminate\\Log\\LogManager::warning"),
            label(Stratum::Facade, 2, "Illuminate\\Mail\\Mailer::send"),
            label(
                Stratum::Facade,
                3,
                "Illuminate\\Database\\Schema\\Builder::create",
            ),
            label(Stratum::Facade, 4, "X::y"),
        ];
        let run = CallSiteRun {
            engine: "greda".into(),
            predictions: vec![
                pred_via(
                    1,
                    Some("Illuminate\\Log\\LogManager::warning"),
                    Some("facade"),
                ), // correct
                pred_via(
                    2,
                    Some("Illuminate\\Mail\\MailManager::send"),
                    Some("facade"),
                ), // wrong concrete
                pred_via(
                    3,
                    Some("Illuminate\\Support\\Facades\\Schema::create"),
                    None,
                ), // fallback
                pred(4, None), // unresolved
            ],
        };
        let cov = coverage_report(&labels, &run);
        let f = cov[&Stratum::Facade];
        assert_eq!(
            (
                f.total,
                f.concrete_correct,
                f.concrete_wrong,
                f.fallback,
                f.unresolved
            ),
            (4, 1, 1, 1, 1)
        );
        assert!((f.precision() - 0.5).abs() < 1e-9); // 1 of 2 concrete claims
        assert!((f.covered_fraction() - 0.5).abs() < 1e-9); // 2 of 4 sites concrete
        assert!((f.fallback_rate() - 0.25).abs() < 1e-9);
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
    fn immediate_convention_credits_reaching_the_dispatch_frame() {
        // A facade site: concrete target LogManager::debug, dispatch frame
        // Facade::__callStatic. The engine (a generic LSP) can only reach the frame.
        let labels = vec![CallSite {
            file: "f.php".into(),
            line: 1,
            col: 1,
            symbol: "Log::debug".into(),
            expected_decl_file: "d.php".into(),
            expected_decl_symbol: "Illuminate\\Log\\LogManager::debug".into(),
            immediate_decl_symbol: Some(
                "Illuminate\\Support\\Facades\\Facade::__callStatic".into(),
            ),
            accept_also: Vec::new(),
            polymorphic: false,
            stratum: Stratum::Facade,
            corpus: "firefly-iii".into(),
        }];
        let run = CallSiteRun {
            engine: "greda".into(),
            predictions: vec![pred(
                1,
                Some("Illuminate\\Support\\Facades\\Facade::__callStatic"),
            )],
        };
        // Concrete: wrong (didn't cross to LogManager). Immediate: correct.
        let concrete = score_callsites_conv(&labels, &run, Convention::Concrete).overall;
        let immediate = score_callsites_conv(&labels, &run, Convention::Immediate).overall;
        assert_eq!((concrete.correct, concrete.wrong), (0, 1));
        assert_eq!((immediate.correct, immediate.wrong), (1, 0));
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
