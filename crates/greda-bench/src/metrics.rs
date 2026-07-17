//! Metric primitives for the referee — precision / recall / F1.
//!
//! These are the load-bearing numbers the S4 gate decides on, so they are
//! implemented once, here, and unit-tested against known answers. No gate is
//! allowed to compute a headline number any other way.
//!
//! The S5 nDCG@10 / RRF scoring lived here until the Option-C ruling (2026-07-17)
//! moved it to the Python referee harness (`bench/oracle/tools/run_ndcg.py`),
//! which scores the 252-query oracle and writes `bench/results/s5-greda.json`
//! for the coded gate to read. The Rust nDCG/RRF primitives were retired with
//! the 30-query stub (see `docs/blockers/s5.md`).

/// Precision = TP / (TP + FP). Returns `0.0` when nothing was predicted, so an
/// empty prediction set never spuriously scores 1.0.
pub fn precision(tp: u32, fp: u32) -> f64 {
    let denom = tp + fp;
    if denom == 0 {
        0.0
    } else {
        f64::from(tp) / f64::from(denom)
    }
}

/// Recall = TP / (TP + FN). Returns `0.0` when there was nothing to find.
pub fn recall(tp: u32, fn_: u32) -> f64 {
    let denom = tp + fn_;
    if denom == 0 {
        0.0
    } else {
        f64::from(tp) / f64::from(denom)
    }
}

/// F1 = harmonic mean of precision and recall. `0.0` when both are `0.0`.
pub fn f1(precision: f64, recall: f64) -> f64 {
    if precision + recall == 0.0 {
        0.0
    } else {
        2.0 * precision * recall / (precision + recall)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} !~= {b}");
    }

    #[test]
    fn precision_recall_f1_known() {
        approx(precision(8, 2), 0.8);
        approx(recall(8, 2), 0.8);
        approx(f1(0.8, 0.8), 0.8);
    }

    #[test]
    fn precision_recall_f1_zero_guards() {
        approx(precision(0, 0), 0.0);
        approx(recall(0, 0), 0.0);
        approx(f1(0.0, 0.0), 0.0);
    }

    #[test]
    fn perfect_precision_imperfect_recall() {
        // Predicted 5, all correct, but 10 were labelled → P=1.0, R=0.5.
        approx(precision(5, 0), 1.0);
        approx(recall(5, 5), 0.5);
        approx(f1(1.0, 0.5), 2.0 / 3.0);
    }
}
