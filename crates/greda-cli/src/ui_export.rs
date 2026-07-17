//! `greda ui-export` — the native (engine-side) half of S7.
//!
//! Extracts a real call-chain subgraph (CALLS edges) from an indexed project db,
//! writes it as the shared layout **input** fixture, and computes its layout via
//! `greda_core::layout::Sugiyama` — the identical source the web UI compiles to
//! WASM. The macOS app renders exactly these positions (fetched over the loopback
//! admin API); it never computes layout itself (ADR-0007, `docs/ux-design.md`).
//!
//! Output:
//!   * `--subgraph` — `{root, nodes:[{id,qname}], edges:[{src,dst,provenance,edge_type}]}`
//!     (the web UI loads the SAME file, so both renderers lay out one input).
//!   * `--positions` — `[{id,layer,x,y}]` from the native layout. Byte-identical
//!     to the WASM dump the web UI produces → the S7 `native-wasm-parity` gate.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use anyhow::{Context, Result};
use greda_core::graph::Store;
use greda_core::layout::{Layout, LayoutEdge, LayoutNode, Subgraph, Sugiyama};
use greda_core::model::{EdgeType, Provenance};
use serde::Serialize;
use serde_json::json;

/// A CALLS edge as read from the db, endpoints already node-id resolved.
struct CallEdge {
    src: i64,
    dst: i64,
    provenance: String,
}

#[derive(Serialize)]
struct WirePos {
    id: i64,
    layer: u32,
    x: f32,
    y: f32,
}

/// Extract the subgraph and emit both the fixture and the native positions.
#[allow(clippy::too_many_arguments)]
pub fn run(
    db: &str,
    subgraph_out: &str,
    positions_out: &str,
    coverage_out: Option<String>,
    root: Option<String>,
    max_nodes: usize,
) -> Result<()> {
    let store = Store::open(Path::new(db)).with_context(|| format!("open db {db}"))?;
    let conn = store.conn();

    // All CALLS edges, sorted for determinism.
    let mut edges: Vec<CallEdge> = {
        let mut stmt = conn
            .prepare("SELECT src, dst, provenance FROM edges WHERE edge_type = 'CALLS' ORDER BY src, dst")
            .context("prepare CALLS query")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(CallEdge {
                    src: r.get(0)?,
                    dst: r.get(1)?,
                    provenance: r.get(2)?,
                })
            })
            .context("query CALLS edges")?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    edges.retain(|e| e.src != e.dst);
    anyhow::ensure!(!edges.is_empty(), "no CALLS edges in {db} — index first");

    // Undirected adjacency over the CALLS subgraph (call chain = callers + callees).
    let mut adj: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for e in &edges {
        adj.entry(e.src).or_default().insert(e.dst);
        adj.entry(e.dst).or_default().insert(e.src);
    }

    // Choose a root: the requested qname, else the highest-degree node (a hub —
    // the most useful "what calls this and what does it call" centre). Ties break
    // by ascending id so the selection is deterministic.
    let root_id = match &root {
        Some(qname) => conn
            .query_row(
                "SELECT id FROM nodes WHERE qname = ?1 ORDER BY id LIMIT 1",
                [qname],
                |r| r.get::<_, i64>(0),
            )
            .with_context(|| format!("root qname `{qname}` not found in db"))?,
        None => *adj
            .iter()
            .max_by(|a, b| a.1.len().cmp(&b.1.len()).then(b.0.cmp(a.0)))
            .map(|(id, _)| id)
            .expect("adjacency non-empty (edges non-empty)"),
    };

    // Deterministic BFS from the root, capped at `max_nodes`.
    let mut selected: BTreeSet<i64> = BTreeSet::new();
    let mut queue: VecDeque<i64> = VecDeque::new();
    selected.insert(root_id);
    queue.push_back(root_id);
    while let Some(u) = queue.pop_front() {
        if selected.len() >= max_nodes {
            break;
        }
        if let Some(neigh) = adj.get(&u) {
            for &v in neigh {
                if selected.len() >= max_nodes {
                    break;
                }
                if selected.insert(v) {
                    queue.push_back(v);
                }
            }
        }
    }

    // Node id → qname for the selected set.
    let qnames: BTreeMap<i64, String> = {
        let mut out = BTreeMap::new();
        let mut stmt = conn.prepare("SELECT qname FROM nodes WHERE id = ?1")?;
        for &id in &selected {
            let qname: String = stmt.query_row([id], |r| r.get(0))?;
            out.insert(id, qname);
        }
        out
    };

    // Keep only edges fully inside the selected set; dedup and sort.
    let mut kept: Vec<&CallEdge> = edges
        .iter()
        .filter(|e| selected.contains(&e.src) && selected.contains(&e.dst))
        .collect();
    kept.sort_by(|a, b| a.src.cmp(&b.src).then(a.dst.cmp(&b.dst)));
    kept.dedup_by(|a, b| a.src == b.src && a.dst == b.dst);

    // --- Shared subgraph fixture (the layout INPUT, read by both renderers) ---
    let node_json: Vec<_> = qnames
        .iter()
        .map(|(id, qname)| json!({ "id": id, "qname": qname }))
        .collect();
    let edge_json: Vec<_> = kept
        .iter()
        .map(|e| json!({ "src": e.src, "dst": e.dst, "provenance": e.provenance, "edge_type": "CALLS" }))
        .collect();
    let subgraph_doc = json!({
        "root": qnames.get(&root_id),
        "root_id": root_id,
        "nodes": node_json,
        "edges": edge_json,
    });
    write_json(subgraph_out, &subgraph_doc)?;

    // --- Native layout via the shared greda_core::layout::Sugiyama ---
    let subgraph = Subgraph {
        nodes: qnames
            .iter()
            .map(|(id, qname)| LayoutNode {
                id: *id,
                qname: qname.clone(),
            })
            .collect(),
        edges: kept
            .iter()
            .map(|e| LayoutEdge {
                src: e.src,
                dst: e.dst,
                edge_type: EdgeType::Calls,
                provenance: parse_provenance(&e.provenance),
            })
            .collect(),
    };
    let positions = Sugiyama.sugiyama(&subgraph);
    let wire: Vec<WirePos> = positions
        .iter()
        .map(|p| WirePos {
            id: p.id,
            layer: p.layer,
            x: p.x,
            y: p.y,
        })
        .collect();
    write_json(positions_out, &wire)?;

    // --- Test-coverage sidecar (blast-radius rings): a selected node is covered
    // iff it is the target (dst) of a TESTS edge. The engine computes coverage;
    // the app only renders the red/green ring. ---
    if let Some(cov_path) = coverage_out {
        let covered: BTreeSet<i64> = {
            let mut out = BTreeSet::new();
            let mut stmt =
                conn.prepare("SELECT DISTINCT dst FROM edges WHERE edge_type = 'TESTS'")?;
            let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
            for id in rows {
                out.insert(id?);
            }
            out
        };
        let cov_json: Vec<_> = qnames
            .keys()
            .map(|id| json!({ "id": id, "covered": covered.contains(id) }))
            .collect();
        let n_cov = qnames.keys().filter(|id| covered.contains(id)).count();
        write_json(
            &cov_path,
            &json!({ "root_id": root_id, "covered_count": n_cov, "nodes": cov_json }),
        )?;
    }

    eprintln!(
        "greda ui-export: root `{}` — {} nodes, {} edges → {subgraph_out}, {positions_out}",
        qnames.get(&root_id).map(String::as_str).unwrap_or("?"),
        selected.len(),
        kept.len(),
    );
    Ok(())
}

fn parse_provenance(s: &str) -> Provenance {
    match s {
        "heuristic" => Provenance::Heuristic,
        "lsp" => Provenance::Lsp,
        "runtime" => Provenance::Runtime,
        _ => Provenance::Syntactic,
    }
}

fn write_json<T: Serialize>(path: &str, value: &T) -> Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(path, serde_json::to_string_pretty(value)?)
        .with_context(|| format!("write {path}"))?;
    Ok(())
}
