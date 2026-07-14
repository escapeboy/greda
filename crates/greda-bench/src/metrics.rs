//! Metric primitives for the referee — precision / recall / F1, nDCG@10, and
//! Reciprocal Rank Fusion (RRF).
//!
//! These are the load-bearing numbers the S4 and S5 gates decide on, so they are
//! implemented once, here, and unit-tested against known answers. No gate is
//! allowed to compute a headline number any other way.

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

/// Discounted Cumulative Gain of a ranked list of relevance gains.
///
/// `DCG = Σ gain_i / log2(i + 2)` with `i` the 0-based rank, so the first
/// position has discount `log2(2) = 1`.
pub fn dcg(gains: &[f64]) -> f64 {
    gains
        .iter()
        .enumerate()
        .map(|(i, g)| g / ((i as f64) + 2.0).log2())
        .sum()
}

/// nDCG@k — DCG of the top-k ranked results over the ideal DCG of the same
/// relevance multiset. Returns `0.0` when no result is relevant (IDCG == 0).
///
/// This is the S5 gate metric (benchmark-corpus.md §2: "Metric: nDCG@10").
pub fn ndcg_at_k(gains: &[f64], k: usize) -> f64 {
    let cut = k.min(gains.len());
    let actual = dcg(&gains[..cut]);

    let mut ideal_src = gains.to_vec();
    ideal_src.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let ideal = dcg(&ideal_src[..cut]);

    if ideal == 0.0 { 0.0 } else { actual / ideal }
}

/// The default RRF constant. 60 is the value from Cormack et al. (2009) and the
/// one upstream and every mainstream RRF implementation uses.
pub const RRF_K: f64 = 60.0;

/// Reciprocal Rank Fusion over several ranked lists of item ids.
///
/// Each list is in descending relevance order. An item's fused score is
/// `Σ 1 / (k + rank)` over the lists it appears in (rank is 1-based). Returns
/// items sorted by fused score descending; ties broken by id for determinism.
///
/// This fuses the **exactly 3** signals of ADR-0005 (vector, BM25, graph
/// proximity) — the ablation harness drives it one signal at a time.
pub fn rrf_fuse<T: Clone + Ord>(rankings: &[Vec<T>], k: f64) -> Vec<(T, f64)> {
    use std::collections::BTreeMap;
    let mut scores: BTreeMap<T, f64> = BTreeMap::new();
    for list in rankings {
        for (idx, item) in list.iter().enumerate() {
            let rank = (idx as f64) + 1.0;
            *scores.entry(item.clone()).or_insert(0.0) += 1.0 / (k + rank);
        }
    }
    let mut fused: Vec<(T, f64)> = scores.into_iter().collect();
    fused.sort_by(|(ai, as_), (bi, bs)| {
        bs.partial_cmp(as_)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| ai.cmp(bi))
    });
    fused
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

    #[test]
    fn dcg_first_position_undiscounted() {
        approx(dcg(&[1.0]), 1.0);
        // second position discounted by log2(3).
        approx(dcg(&[0.0, 1.0]), 1.0 / 3f64.log2());
    }

    #[test]
    fn ndcg_perfect_and_imperfect() {
        // Already ideally ordered → 1.0.
        approx(ndcg_at_k(&[1.0, 0.0, 0.0], 3), 1.0);
        // Relevant item at rank 2 → DCG/IDCG = (1/log2 3)/1.
        approx(ndcg_at_k(&[0.0, 1.0, 0.0], 3), 1.0 / 3f64.log2());
        // Nothing relevant → 0.0, not NaN.
        approx(ndcg_at_k(&[0.0, 0.0], 2), 0.0);
    }

    #[test]
    fn ndcg_at_10_classic_example() {
        // Järvelin & Kekäläinen worked example gains.
        let gains = [3.0, 2.0, 3.0, 0.0, 1.0, 2.0];
        let n = ndcg_at_k(&gains, 10);
        // DCG 6.8612 / IDCG 7.1411 ≈ 0.9608.
        assert!(n > 0.960 && n < 0.961, "nDCG was {n}");
    }

    #[test]
    fn rrf_ranks_common_items_above_singletons() {
        let a = vec!['A', 'B', 'C'];
        let b = vec!['B', 'A', 'C'];
        let fused = rrf_fuse(&[a, b], RRF_K);
        // C is last in both lists → lowest fused score.
        assert_eq!(fused.last().unwrap().0, 'C');
        // A and B appear at ranks {1,2} and {2,1} → equal fused score.
        approx(fused[0].1, fused[1].1);
    }

    #[test]
    fn rrf_single_list_preserves_order() {
        let fused = rrf_fuse(&[vec![10, 20, 30]], RRF_K);
        assert_eq!(
            fused.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
            vec![10, 20, 30]
        );
    }
}
