//! `layout` — deterministic Sugiyama layered-DAG layout (lane B). ADR-0007.
//!
//! Lives in `greda-core`, in Rust, so it compiles to WASM for the embedded web
//! UI *and* is called over the admin API by the macOS app. One layout
//! implementation, two renderers. Deterministic: same graph → same picture.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{EdgeType, Provenance};

/// A subgraph to lay out: a set of nodes and the edges between them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Subgraph {
    pub nodes: Vec<LayoutNode>,
    pub edges: Vec<LayoutEdge>,
}

/// A node participating in layout, identified by its project-DB row id.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutNode {
    pub id: i64,
    pub qname: String,
}

/// A directed edge participating in layout. Edge style in the renderer is a
/// function of `provenance` (solid = lsp, dashed = syntactic, dotted = heuristic).
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutEdge {
    pub src: i64,
    pub dst: i64,
    pub edge_type: EdgeType,
    pub provenance: Provenance,
}

/// Assigned position for one node: a discrete layer (call depth) and float
/// coordinates within it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub id: i64,
    pub layer: u32,
    pub x: f32,
    pub y: f32,
}

/// The computed layout: one [`Position`] per input node.
pub type Positions = Vec<Position>;

/// Computes a layered DAG layout.
pub trait Layout {
    /// Layer assignment → crossing minimisation → coordinate assignment.
    /// Deterministic for a given `subgraph`.
    fn sugiyama(&self, subgraph: &Subgraph) -> Positions;
}

/// Placeholder layout. Lane B replaces this with the three-phase Sugiyama
/// implementation (WASM-compilable).
#[derive(Debug, Default)]
pub struct UnimplementedLayout;

impl Layout for UnimplementedLayout {
    fn sugiyama(&self, _subgraph: &Subgraph) -> Positions {
        todo!("use Sugiyama")
    }
}

/// Vertical distance between adjacent layers.
const LAYER_SEP: f32 = 100.0;
/// Horizontal distance between adjacent nodes within a layer.
const NODE_SEP: f32 = 80.0;
/// Fixed number of barycenter sweeps — a constant keeps the result deterministic.
const SWEEPS: usize = 4;

/// Deterministic three-phase Sugiyama layered-DAG layout.
///
/// WASM-compilable: pure computation over `std` collections, no threads, no I/O,
/// no wall-clock, no randomness. Every intermediate structure is index- or
/// `BTree`-ordered and every tie is broken by ascending node id, so the same
/// [`Subgraph`] yields byte-identical [`Positions`] on every run.
#[derive(Debug, Default)]
pub struct Sugiyama;

impl Layout for Sugiyama {
    fn sugiyama(&self, subgraph: &Subgraph) -> Positions {
        layout(subgraph)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Color {
    White,
    Gray,
    Black,
}

fn layout(g: &Subgraph) -> Positions {
    // 1. Deterministic node set and index.
    let mut ids: Vec<i64> = g.nodes.iter().map(|n| n.id).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Vec::new();
    }
    let index: BTreeMap<i64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let idset: BTreeSet<i64> = ids.iter().copied().collect();

    // 2. Out-adjacency over present nodes only, self-loops dropped, deduped and
    //    sorted so traversal order is fixed.
    let mut edges: Vec<(i64, i64)> = g
        .edges
        .iter()
        .filter(|e| e.src != e.dst && idset.contains(&e.src) && idset.contains(&e.dst))
        .map(|e| (e.src, e.dst))
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let mut out_adj: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    for (s, d) in edges {
        out_adj[index[&s]].push(index[&d]);
    }

    // 3. DFS: drop back edges (making the traversal acyclic) and record a
    //    reverse-post-order topological sequence.
    let mut color = vec![Color::White; ids.len()];
    let mut post: Vec<usize> = Vec::new();
    let mut dag_out: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    for start in 0..ids.len() {
        if color[start] != Color::White {
            continue;
        }
        color[start] = Color::Gray;
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some(&(u, ci)) = stack.last() {
            if ci < out_adj[u].len() {
                stack.last_mut().unwrap().1 += 1;
                let v = out_adj[u][ci];
                match color[v] {
                    Color::White => {
                        color[v] = Color::Gray;
                        dag_out[u].push(v);
                        stack.push((v, 0));
                    }
                    // Back edge into the current DFS path: drop it to stay acyclic.
                    Color::Gray => {}
                    // Forward/cross edge: still a valid DAG edge.
                    Color::Black => dag_out[u].push(v),
                }
            } else {
                color[u] = Color::Black;
                post.push(u);
                stack.pop();
            }
        }
    }

    // 4. Longest-path layer assignment over the DAG.
    let mut layer = vec![0u32; ids.len()];
    for &u in post.iter().rev() {
        for &v in &dag_out[u] {
            if layer[u] + 1 > layer[v] {
                layer[v] = layer[u] + 1;
            }
        }
    }

    // 5. Group into layers (initial order = ascending node index = ascending id).
    let max_layer = *layer.iter().max().unwrap();
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_layer as usize + 1];
    for (i, &l) in layer.iter().enumerate() {
        layers[l as usize].push(i);
    }

    // 6. Crossing minimisation: fixed barycenter sweeps, ties broken by id.
    let mut dag_in: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    for (u, succ) in dag_out.iter().enumerate() {
        for &v in succ {
            dag_in[v].push(u);
        }
    }
    let mut pos = vec![0usize; ids.len()];
    refresh_positions(&layers, &mut pos);
    for sweep in 0..SWEEPS {
        if sweep % 2 == 0 {
            // Down sweep: order each layer by its predecessors (skip the roots).
            for lv in layers.iter_mut().skip(1) {
                reorder_layer(lv, &dag_in, &pos);
                for (p, &nidx) in lv.iter().enumerate() {
                    pos[nidx] = p;
                }
            }
        } else {
            // Up sweep: order each layer by its successors (skip the last layer).
            for lv in layers.iter_mut().rev().skip(1) {
                reorder_layer(lv, &dag_out, &pos);
                for (p, &nidx) in lv.iter().enumerate() {
                    pos[nidx] = p;
                }
            }
        }
    }

    // 7. Coordinate assignment.
    let mut positions: Positions = Vec::with_capacity(ids.len());
    for (l, lv) in layers.iter().enumerate() {
        for (p, &nidx) in lv.iter().enumerate() {
            positions.push(Position {
                id: ids[nidx],
                layer: l as u32,
                x: p as f32 * NODE_SEP,
                y: l as f32 * LAYER_SEP,
            });
        }
    }
    positions.sort_by_key(|p| p.id);
    positions
}

fn refresh_positions(layers: &[Vec<usize>], pos: &mut [usize]) {
    for lv in layers {
        for (p, &nidx) in lv.iter().enumerate() {
            pos[nidx] = p;
        }
    }
}

/// Reorder one layer by the barycenter of each node's neighbours in the reference
/// layer (`adj`). Nodes without neighbours keep their current slot; ties break by
/// node index (== ascending id), so the result is deterministic.
fn reorder_layer(layer: &mut Vec<usize>, adj: &[Vec<usize>], pos: &[usize]) {
    let mut keyed: Vec<(f32, usize)> = layer
        .iter()
        .enumerate()
        .map(|(cur, &nidx)| {
            let neigh = &adj[nidx];
            let bary = if neigh.is_empty() {
                cur as f32
            } else {
                let sum: f32 = neigh.iter().map(|&m| pos[m] as f32).sum();
                sum / neigh.len() as f32
            };
            (bary, nidx)
        })
        .collect();
    keyed.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.cmp(&b.1))
    });
    *layer = keyed.into_iter().map(|(_, n)| n).collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i64) -> LayoutNode {
        LayoutNode {
            id,
            qname: format!("n{id}"),
        }
    }

    fn edge(src: i64, dst: i64) -> LayoutEdge {
        LayoutEdge {
            src,
            dst,
            edge_type: EdgeType::Calls,
            provenance: Provenance::Lsp,
        }
    }

    fn layer_of(pos: &Positions, id: i64) -> u32 {
        pos.iter().find(|p| p.id == id).unwrap().layer
    }

    #[test]
    fn deterministic_across_runs() {
        let g = Subgraph {
            nodes: vec![node(1), node(2), node(3), node(4), node(5)],
            edges: vec![edge(1, 2), edge(1, 3), edge(2, 4), edge(3, 4), edge(4, 5)],
        };
        let first = Sugiyama.sugiyama(&g);
        let second = Sugiyama.sugiyama(&g);
        assert_eq!(first, second);
    }

    #[test]
    fn longest_path_layering_on_dag() {
        // 1 -> 2 -> 3 and 1 -> 3: node 3 must land on the longest path (layer 2).
        let g = Subgraph {
            nodes: vec![node(1), node(2), node(3)],
            edges: vec![edge(1, 2), edge(2, 3), edge(1, 3)],
        };
        let pos = Sugiyama.sugiyama(&g);
        assert_eq!(layer_of(&pos, 1), 0);
        assert_eq!(layer_of(&pos, 2), 1);
        assert_eq!(layer_of(&pos, 3), 2);
    }

    #[test]
    fn cycle_is_broken_and_terminates() {
        // A cycle must not hang and every node still gets a position.
        let g = Subgraph {
            nodes: vec![node(1), node(2), node(3)],
            edges: vec![edge(1, 2), edge(2, 3), edge(3, 1)],
        };
        let pos = Sugiyama.sugiyama(&g);
        assert_eq!(pos.len(), 3);
    }
}
