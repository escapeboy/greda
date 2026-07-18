//! `community` — Louvain modularity community detection over the `CALLS` graph.
//!
//! Greda's Architecture/Overview grouped symbols by directory prefix — intuitive
//! but topologically fake. This finds the *real* subsystems: sets of symbols more
//! densely connected to each other than to the rest of the graph, by optimising
//! modularity (the standard Louvain method: local-moving + aggregation, repeated).
//!
//! Deterministic — nodes are visited in a fixed order and ties break by ascending
//! id, so the same graph always yields the same partition (no RNG, no clock). The
//! `resolution` parameter γ tunes granularity: >1 yields more, smaller communities.
//!
//! Idea borrowed from Graphify (which uses Leiden); Greda uses Louvain (simpler,
//! deterministic, adequate for grouping a call graph of a single repo).

use std::collections::BTreeMap;

/// A detected partition: which community each input node belongs to.
#[derive(Debug, Clone)]
pub struct Communities {
    /// db node id → community id (community ids are dense, `0..count`).
    pub of_node: BTreeMap<i64, usize>,
    /// Number of communities.
    pub count: usize,
}

impl Communities {
    /// Members of each community, community id → sorted node ids.
    pub fn members(&self) -> Vec<Vec<i64>> {
        let mut out = vec![Vec::new(); self.count];
        for (&node, &c) in &self.of_node {
            out[c].push(node);
        }
        out
    }
}

/// Detect communities over the undirected projection of `edges` (directed CALLS
/// edges; direction is dropped and parallel edges become weight). Self-loops are
/// ignored. Nodes not present in any edge are absent from the result (callers can
/// treat them as singletons). `resolution` γ ≥ 0 (1.0 = standard modularity).
pub fn detect(edges: &[(i64, i64)], resolution: f64) -> Communities {
    // --- Build a compact 0..n node index over the nodes that actually appear. ---
    let mut index: BTreeMap<i64, usize> = BTreeMap::new();
    for &(a, b) in edges {
        if a == b {
            continue;
        }
        let next = index.len();
        index.entry(a).or_insert(next);
        let next = index.len();
        index.entry(b).or_insert(next);
    }
    let n = index.len();
    if n == 0 {
        return Communities {
            of_node: BTreeMap::new(),
            count: 0,
        };
    }
    let ids: Vec<i64> = {
        let mut v = vec![0i64; n];
        for (&id, &i) in &index {
            v[i] = id;
        }
        v
    };

    // --- Undirected weighted adjacency (parallel edges summed). ---
    let mut adj: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); n];
    for &(a, b) in edges {
        if a == b {
            continue;
        }
        let (ia, ib) = (index[&a], index[&b]);
        *adj[ia].entry(ib).or_insert(0.0) += 1.0;
        *adj[ib].entry(ia).or_insert(0.0) += 1.0;
    }

    // --- Louvain over the compact graph → community id per compact node. ---
    let comp = louvain(&adj, resolution);

    // --- Densify community labels and map back to db node ids. ---
    let mut relabel: BTreeMap<usize, usize> = BTreeMap::new();
    let mut of_node = BTreeMap::new();
    for i in 0..n {
        let next = relabel.len();
        let c = *relabel.entry(comp[i]).or_insert(next);
        of_node.insert(ids[i], c);
    }
    Communities {
        count: relabel.len(),
        of_node,
    }
}

/// Multi-level Louvain. Returns a community id per node of `adj` (0..n dense-ish;
/// caller relabels). `adj[i]` is node i's weighted neighbours (symmetric).
fn louvain(adj: &[BTreeMap<usize, f64>], gamma: f64) -> Vec<usize> {
    let n = adj.len();
    let two_m: f64 = adj.iter().flat_map(|m| m.values()).sum();
    if two_m == 0.0 {
        return (0..n).collect();
    }

    // Working graph for the current level; starts as the input.
    let mut graph: Vec<BTreeMap<usize, f64>> = adj.to_vec();
    // node → community, per level, composed back to the original nodes at the end.
    let mut node_to_orig: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();

    loop {
        let comm = local_moving(&graph, two_m, gamma);
        let n_comm = comm.iter().copied().max().map(|m| m + 1).unwrap_or(0);
        // No improvement: every node stayed in its own community.
        if n_comm == graph.len() {
            break;
        }
        // Aggregate: build the community graph (super-nodes = communities).
        let mut agg: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); n_comm];
        for (u, neigh) in graph.iter().enumerate() {
            let cu = comm[u];
            for (&v, &w) in neigh {
                *agg[cu].entry(comm[v]).or_insert(0.0) += w;
            }
        }
        // Compose the mapping original-node → new super-community.
        let mut next_orig: Vec<Vec<usize>> = vec![Vec::new(); n_comm];
        for (super_old, origs) in node_to_orig.into_iter().enumerate() {
            next_orig[comm[super_old]].extend(origs);
        }
        node_to_orig = next_orig;
        graph = agg;
        if n_comm == 1 {
            break;
        }
    }

    // Flatten the final super-communities back to original node ids.
    let mut result = vec![0usize; n];
    for (c, origs) in node_to_orig.iter().enumerate() {
        for &o in origs {
            result[o] = c;
        }
    }
    result
}

/// One local-moving pass to convergence: repeatedly move each node to the
/// neighbouring community giving the largest modularity gain (γ-weighted), until
/// a full sweep makes no move. Returns dense community ids `0..k`.
fn local_moving(graph: &[BTreeMap<usize, f64>], two_m: f64, gamma: f64) -> Vec<usize> {
    let n = graph.len();
    // Weighted degree of each node (self-loops count as 2× within the sum already,
    // since an aggregated self-loop weight w contributes w to the node's own map).
    let k: Vec<f64> = graph
        .iter()
        .enumerate()
        .map(|(i, neigh)| {
            neigh
                .iter()
                .map(|(&j, &w)| if j == i { 2.0 * w } else { w })
                .sum()
        })
        .collect();
    let mut community: Vec<usize> = (0..n).collect();
    // Σtot: total degree of nodes in each community.
    let mut sigma_tot: Vec<f64> = k.clone();

    loop {
        let mut moved = false;
        for u in 0..n {
            let cu = community[u];
            // Weight from u into each neighbouring community.
            let mut k_in: BTreeMap<usize, f64> = BTreeMap::new();
            for (&v, &w) in &graph[u] {
                if v == u {
                    continue;
                }
                *k_in.entry(community[v]).or_insert(0.0) += w;
            }
            // Remove u from its community.
            sigma_tot[cu] -= k[u];
            let k_in_cu = k_in.get(&cu).copied().unwrap_or(0.0);

            // Best target: maximise k_in(C) - γ·Σtot(C)·k_u/2m. Staying isolated
            // (its own now-empty community) scores 0; the current community is a
            // candidate too. Ties break to the lowest community id (BTreeMap order).
            let mut best_c = cu;
            let mut best_gain = k_in_cu - gamma * sigma_tot[cu] * k[u] / two_m;
            for (&c, &kin) in &k_in {
                let gain = kin - gamma * sigma_tot[c] * k[u] / two_m;
                if gain > best_gain + 1e-12 {
                    best_gain = gain;
                    best_c = c;
                }
            }
            sigma_tot[best_c] += k[u];
            if best_c != cu {
                community[u] = best_c;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }

    // Densify community labels to 0..k.
    let mut relabel: BTreeMap<usize, usize> = BTreeMap::new();
    community
        .iter()
        .map(|&c| {
            let next = relabel.len();
            *relabel.entry(c).or_insert(next)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two obvious cliques joined by a single bridge edge → two communities.
    #[test]
    fn two_cliques_two_communities() {
        // clique A: 1,2,3 ; clique B: 4,5,6 ; bridge 3-4.
        let edges = vec![(1, 2), (2, 3), (1, 3), (4, 5), (5, 6), (4, 6), (3, 4)];
        let c = detect(&edges, 1.0);
        assert_eq!(c.count, 2, "expected two communities");
        assert_eq!(c.of_node[&1], c.of_node[&2]);
        assert_eq!(c.of_node[&2], c.of_node[&3]);
        assert_eq!(c.of_node[&4], c.of_node[&5]);
        assert_ne!(c.of_node[&1], c.of_node[&4], "cliques must be separate");
    }

    /// Determinism: identical input → identical partition.
    #[test]
    fn deterministic() {
        let edges = vec![(1, 2), (2, 3), (1, 3), (4, 5), (5, 6), (4, 6), (3, 4)];
        let a = detect(&edges, 1.0);
        let b = detect(&edges, 1.0);
        assert_eq!(a.of_node, b.of_node);
    }

    #[test]
    fn empty_graph_no_communities() {
        let c = detect(&[], 1.0);
        assert_eq!(c.count, 0);
        assert!(c.of_node.is_empty());
    }

    /// Self-loops are ignored (don't create a phantom community or panic).
    #[test]
    fn self_loops_ignored() {
        let c = detect(&[(1, 1), (1, 2), (2, 2)], 1.0);
        assert_eq!(c.count, 1);
        assert_eq!(c.of_node.len(), 2);
    }
}
