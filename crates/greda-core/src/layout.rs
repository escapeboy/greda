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

// --- Module-graph force-directed layout (build-plan item 1) ---
//
// The Architecture / Overview map (`docs/ux-design.md`: "the one graph") lays
// out ~dozens of module boxes, not thousands of symbol nodes — a layered DAG
// layout is the wrong shape here (modules call each other in cycles routinely:
// Services <-> Models). A classic Fruchterman-Reingold force-directed layout
// fits, PROVIDED it stays deterministic: same input -> same output, byte for
// byte, on every run and on both the native and WASM builds (ADR-0007, one
// implementation). So there is no RNG and no wall-clock anywhere below —
// symmetry is broken by a fixed, id-ordered initial placement on a circle
// (not a random scatter), and every iteration walks nodes/edges in a fixed,
// sorted order so floating-point summation order never varies between runs.

/// A module node participating in [`module_layout`], identified by the
/// `modules[].id` index the caller assigned it (ui-export's architecture
/// graph).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModuleNode {
    pub id: i64,
}

/// A weighted inter-module edge (aggregated CALLS volume between two modules).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModuleEdge {
    pub from: i64,
    pub to: i64,
    pub weight: f64,
}

/// A module graph to lay out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModuleGraph {
    pub nodes: Vec<ModuleNode>,
    pub edges: Vec<ModuleEdge>,
}

/// Assigned position for one module.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModulePosition {
    pub id: i64,
    pub x: f64,
    pub y: f64,
}

/// Fixed iteration count — a constant (not a convergence threshold) keeps the
/// result deterministic and bounds the cost for the ~40-module cap
/// (`MAX_ARCH_MODULES`) the architecture graph already enforces.
const FORCE_ITERATIONS: usize = 300;
/// Layout canvas area the ideal edge length is derived from.
const FORCE_AREA: f64 = 900.0 * 900.0;

/// The row of a module in a dependency map, and its place in that row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleRow {
    pub id: i64,
    /// 0 for a module that depends on no other; otherwise one more than the
    /// highest module it depends on.
    pub layer: u32,
    pub order: u32,
}

/// The directory of `file`, at most `levels` deep. Empty for a file at the top.
pub fn module_of(file: &str, levels: usize) -> String {
    let dirs = file.rsplit_once('/').map_or("", |(dirs, _)| dirs);
    let parts: Vec<&str> = dirs.split('/').take(levels).collect();
    parts.join("/")
}

/// How deep to cut the directories of a project into modules: two levels
/// (`app/Services`), or more where one directory would hold nearly everything
/// (`src/Illuminate`).
pub fn module_levels<'f>(files: impl Iterator<Item = &'f str> + Clone) -> usize {
    const DEEPEST: usize = 5;
    let total = files.clone().count();
    (2..DEEPEST)
        .find(|&levels| {
            let mut sizes = std::collections::HashMap::new();
            for file in files.clone() {
                *sizes.entry(module_of(file, levels)).or_insert(0usize) += 1;
            }
            sizes
                .values()
                .max()
                .is_none_or(|&largest| largest * 4 <= total * 3)
        })
        .unwrap_or(2)
}

/// Arrange modules in layers, so that dependencies point down. In a cycle, the
/// weakest dependencies are the ones that point up.
pub fn module_layers(graph: &ModuleGraph) -> Vec<ModuleRow> {
    let ids: BTreeSet<i64> = graph.nodes.iter().map(|n| n.id).collect();
    let mut edges: Vec<&ModuleEdge> = graph
        .edges
        .iter()
        .filter(|e| e.from != e.to && ids.contains(&e.from) && ids.contains(&e.to))
        .collect();
    edges.sort_by(|a, b| {
        b.weight
            .total_cmp(&a.weight)
            .then((a.from, a.to).cmp(&(b.from, b.to)))
    });

    let mut uses: BTreeMap<i64, Vec<i64>> = ids.iter().map(|&id| (id, Vec::new())).collect();
    for e in edges {
        if !reaches(&uses, e.to, e.from) {
            uses.get_mut(&e.from).expect("known module").push(e.to);
        }
    }

    // `uses` has no cycles, so this settles within one pass per module.
    let mut layer: BTreeMap<i64, u32> = ids.iter().map(|&id| (id, 0)).collect();
    loop {
        let mut changed = false;
        for (id, targets) in &uses {
            let above = targets.iter().map(|t| layer[t] + 1).max().unwrap_or(0);
            if layer[id] != above {
                layer.insert(*id, above);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Bottom up, put each module near the middle of what it uses.
    let mut place: BTreeMap<i64, f64> = BTreeMap::new();
    let mut out = Vec::new();
    for row in 0..=layer.values().copied().max().unwrap_or(0) {
        let mut members: Vec<(f64, i64)> = layer
            .iter()
            .filter(|&(_, &l)| l == row)
            .map(|(&id, _)| {
                let below = &uses[&id];
                let sum: f64 = below.iter().map(|t| place[t]).sum();
                (
                    if below.is_empty() {
                        0.5
                    } else {
                        sum / below.len() as f64
                    },
                    id,
                )
            })
            .collect();
        members.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for (order, &(_, id)) in members.iter().enumerate() {
            place.insert(id, (order as f64 + 0.5) / members.len() as f64);
            out.push(ModuleRow {
                id,
                layer: row,
                order: order as u32,
            });
        }
    }
    out
}

fn reaches(uses: &BTreeMap<i64, Vec<i64>>, from: i64, to: i64) -> bool {
    let mut stack = vec![from];
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if id == to {
            return true;
        }
        if seen.insert(id) {
            stack.extend(&uses[&id]);
        }
    }
    false
}

/// Deterministic force-directed layout of a module graph: initial positions on
/// a circle in ascending-id order (fixed, not random), then a fixed number of
/// Fruchterman-Reingold sweeps (all-pairs repulsion + weighted edge
/// attraction) with linear cooling. Pure `f64` arithmetic over `Vec`s indexed
/// by a sorted id list, so summation order — and therefore the result — is
/// identical on every run and on both the native and WASM targets.
pub fn module_layout(graph: &ModuleGraph) -> Vec<ModulePosition> {
    let mut ids: Vec<i64> = graph.nodes.iter().map(|n| n.id).collect();
    ids.sort_unstable();
    ids.dedup();
    let n = ids.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![ModulePosition {
            id: ids[0],
            x: 0.0,
            y: 0.0,
        }];
    }
    let index: BTreeMap<i64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();

    // Fixed initial placement: evenly spaced on a circle, ascending-id order —
    // deterministic symmetry breaking, no randomness.
    let radius = FORCE_AREA.sqrt() / 2.0;
    let mut x = vec![0.0f64; n];
    let mut y = vec![0.0f64; n];
    for i in 0..n {
        let theta = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
        x[i] = radius * theta.cos();
        y[i] = radius * theta.sin();
    }

    // Undirected, deduped, weight-summed edge list over present nodes only,
    // self-loops dropped, in a fixed (BTreeMap-drained) order.
    let mut agg: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for e in &graph.edges {
        let (Some(&si), Some(&di)) = (index.get(&e.from), index.get(&e.to)) else {
            continue;
        };
        if si == di {
            continue;
        }
        let key = if si < di { (si, di) } else { (di, si) };
        *agg.entry(key).or_insert(0.0) += e.weight.max(0.0);
    }
    let edges: Vec<(usize, usize, f64)> = agg.into_iter().map(|((a, b), w)| (a, b, w)).collect();

    // Ideal edge length for `n` nodes spread over the canvas area.
    let k = (FORCE_AREA / n as f64).sqrt();
    let initial_temp = radius;

    for iter in 0..FORCE_ITERATIONS {
        let mut disp_x = vec![0.0f64; n];
        let mut disp_y = vec![0.0f64; n];

        // Repulsion: every pair, fixed ascending (i, j) order.
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = x[i] - x[j];
                let dy = y[i] - y[j];
                let dist = (dx * dx + dy * dy).sqrt().max(0.01);
                let force = (k * k) / dist;
                let (ux, uy) = (dx / dist, dy / dist);
                disp_x[i] += ux * force;
                disp_y[i] += uy * force;
                disp_x[j] -= ux * force;
                disp_y[j] -= uy * force;
            }
        }

        // Attraction along edges, scaled by call weight (heavier inter-module
        // traffic pulls the pair closer together — `ln_1p` so one very hot
        // pair doesn't collapse the whole layout).
        for &(a, b, w) in &edges {
            let dx = x[a] - x[b];
            let dy = y[a] - y[b];
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);
            let force = (dist * dist) / k * (1.0 + w.ln_1p());
            let (ux, uy) = (dx / dist, dy / dist);
            disp_x[a] -= ux * force;
            disp_y[a] -= uy * force;
            disp_x[b] += ux * force;
            disp_y[b] += uy * force;
        }

        // Cap displacement by the (linearly cooling) temperature and apply.
        let temp = initial_temp * (1.0 - iter as f64 / FORCE_ITERATIONS as f64);
        for i in 0..n {
            let dlen = (disp_x[i] * disp_x[i] + disp_y[i] * disp_y[i])
                .sqrt()
                .max(0.01);
            let capped = dlen.min(temp.max(0.01));
            x[i] += (disp_x[i] / dlen) * capped;
            y[i] += (disp_y[i] / dlen) * capped;
        }
    }

    ids.iter()
        .enumerate()
        .map(|(i, &id)| ModulePosition {
            id,
            x: x[i],
            y: y[i],
        })
        .collect()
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

    fn layers(edges: &[(i64, i64, f64)], n: i64) -> Vec<u32> {
        let mut rows = module_layers(&ModuleGraph {
            nodes: (0..n).map(|id| ModuleNode { id }).collect(),
            edges: edges
                .iter()
                .map(|&(from, to, weight)| ModuleEdge { from, to, weight })
                .collect(),
        });
        rows.sort_by_key(|r| r.id);
        rows.iter().map(|r| r.layer).collect()
    }

    #[test]
    fn modules_go_deeper_where_one_directory_holds_everything() {
        let app = [
            "app/Models/A.php",
            "app/Http/B.php",
            "config/c.php",
            "d.php",
        ];
        assert_eq!(module_levels(app.into_iter()), 2);
        let library = [
            "src/Lib/Cache/A.php",
            "src/Lib/Http/B.php",
            "src/Lib/Http/C.php",
        ];
        assert_eq!(module_levels(library.into_iter()), 3);
        assert_eq!(module_levels(["src/Lib/A.php"].into_iter()), 2);
        let names = ["app/Http/Api/B.php", "config/c.php", "d.php"].map(|f| module_of(f, 2));
        assert_eq!(names, ["app/Http", "config", ""]);
    }

    #[test]
    fn modules_sit_above_everything_they_use() {
        // routes → http → services → models, http → models; 4 stands alone.
        let edges = [(0, 1, 9.0), (1, 2, 3.0), (2, 3, 5.0), (1, 3, 7.0)];
        assert_eq!(layers(&edges, 5), [3, 2, 1, 0, 0]);
    }

    #[test]
    fn a_cycle_is_cut_at_its_weakest_dependency() {
        assert_eq!(layers(&[(0, 1, 1.0), (1, 0, 8.0)], 2), [0, 1]);
        assert_eq!(layers(&[(0, 0, 4.0)], 1), [0]);
    }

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

    fn mgraph(n: usize, edges: &[(i64, i64, f64)]) -> ModuleGraph {
        ModuleGraph {
            nodes: (0..n as i64).map(|id| ModuleNode { id }).collect(),
            edges: edges
                .iter()
                .map(|&(from, to, weight)| ModuleEdge { from, to, weight })
                .collect(),
        }
    }

    #[test]
    fn module_layout_deterministic_across_runs() {
        let g = mgraph(
            6,
            &[
                (0, 1, 5.0),
                (1, 2, 1.0),
                (2, 3, 3.0),
                (3, 4, 1.0),
                (4, 5, 2.0),
            ],
        );
        let first = module_layout(&g);
        let second = module_layout(&g);
        assert_eq!(first, second);
    }

    #[test]
    fn module_layout_covers_every_node_with_finite_coordinates() {
        let g = mgraph(5, &[(0, 1, 2.0), (0, 2, 1.0), (1, 3, 4.0)]);
        let pos = module_layout(&g);
        assert_eq!(pos.len(), 5);
        for p in &pos {
            assert!(p.x.is_finite() && p.y.is_finite());
        }
        let mut ids: Vec<i64> = pos.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn module_layout_pulls_heavily_connected_modules_closer() {
        // 0-1 has a much heavier call weight than 0-2; a force-directed layout
        // should settle 1 closer to 0 than 2 is.
        let g = mgraph(3, &[(0, 1, 50.0), (0, 2, 1.0)]);
        let pos = module_layout(&g);
        let at = |id: i64| pos.iter().find(|p| p.id == id).unwrap();
        let (p0, p1, p2) = (at(0), at(1), at(2));
        let dist = |a: &ModulePosition, b: &ModulePosition| {
            ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
        };
        assert!(dist(p0, p1) < dist(p0, p2));
    }

    #[test]
    fn module_layout_handles_empty_and_singleton() {
        assert!(module_layout(&ModuleGraph::default()).is_empty());
        let single = mgraph(1, &[]);
        let pos = module_layout(&single);
        assert_eq!(
            pos,
            vec![ModulePosition {
                id: 0,
                x: 0.0,
                y: 0.0
            }]
        );
    }
}
