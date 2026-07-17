//! `greda ui-export` — the native (engine-side) half of S7.
//!
//! Extracts a real call-chain subgraph (CALLS edges) from an indexed project db,
//! writes it as the shared layout **input** fixture, and computes its layout via
//! `greda_core::layout::Sugiyama` — the identical source the web UI compiles to
//! WASM. The macOS app renders exactly these positions (fetched over the loopback
//! admin API); it never computes layout itself (ADR-0007, `docs/ux-design.md`).
//!
//! Output:
//!   * `--subgraph` — `{root, nodes:[{id,qname,...bucket fields}], edges:[{src,dst,provenance,edge_type}]}`
//!     (the web UI loads the SAME file, so both renderers lay out one input).
//!   * `--positions` — `[{id,layer,x,y}]` from the native layout. Byte-identical
//!     to the WASM dump the web UI produces → the S7 `native-wasm-parity` gate.
//!
//! Star-topology clustering: a node with a huge inbound-caller fan-in (e.g. a
//! factory `create()` called from 298 test methods) would otherwise land 298
//! nodes wide in a single layer — unreadable. When a node's caller count
//! exceeds [`CLUSTER_THRESHOLD`], its direct callers are grouped into synthetic
//! **bucket** nodes (one per caller's containing directory) *before* layout
//! runs, so native and WASM lay out the identical, already-clustered input and
//! the `native-wasm-parity` gate still holds.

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

/// A node's qname + repo-relative file, kept together for bucket-key derivation.
struct NodeInfo {
    qname: String,
    file: String,
}

/// Inbound-caller count above which a node's direct callers are clustered into
/// bucket nodes instead of being rendered individually (see module docs).
const CLUSTER_THRESHOLD: usize = 30;
/// Max caller qnames listed per bucket (for drill-in); the rest are summarised
/// by the bucket's `members_overflow` count.
const MAX_BUCKET_MEMBERS: usize = 25;

/// One synthesised bucket node: the callers living under `key` (the containing
/// directory, or a synthetic label for file-less nodes). A bucket may fan out
/// to several hubs — its members' calls are aggregated, not split per hub, so
/// a project with many high fan-in helpers doesn't multiply the same handful
/// of directories into dozens of near-duplicate bucket nodes.
struct Bucket {
    id: i64,
    key: String,
    members: Vec<i64>,
    /// Each member's (qname, file), same order/length as `members`, captured
    /// HERE — before the caller absorbs members out of `nodes` below. Looking
    /// them up from `nodes` later (at JSON-serialization time) would always
    /// find nothing, since `nodes.remove` already deleted every absorbed
    /// caller by then (this was a real bug: `members` in the wire JSON was
    /// always empty).
    member_info: Vec<(String, String)>,
}

/// Directory-of-file bucket key. Callers without a file (e.g. builtin/external
/// symbols) collapse into a single `(external)` bucket; root-level files (no
/// parent directory) use the file name itself.
fn bucket_key(file: &str) -> String {
    if file.is_empty() {
        return "(external)".to_string();
    }
    match Path::new(file).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
        _ => file.to_string(),
    }
}

/// Cluster high fan-in callers of `subgraph` nodes into bucket nodes.
///
/// Mutates `nodes` (removing caller nodes absorbed into a bucket and adding
/// bucket nodes) and `edges` (removing the individual caller->hub edges and
/// adding bucket->hub edges). Returns the buckets created (for the JSON
/// fixture's `kind`/`count`/`label`/`members`) plus each clustered hub's
/// original caller count (for its `inbound_total`).
fn cluster_high_fanin(
    nodes: &mut BTreeMap<i64, NodeInfo>,
    edges: &mut Vec<(i64, i64, String)>,
) -> (Vec<Bucket>, BTreeMap<i64, usize>) {
    let mut indeg: BTreeMap<i64, usize> = BTreeMap::new();
    for (_, dst, _) in edges.iter() {
        *indeg.entry(*dst).or_insert(0) += 1;
    }
    let hub_ids: BTreeSet<i64> = indeg
        .into_iter()
        .filter(|(_, c)| *c > CLUSTER_THRESHOLD)
        .map(|(id, _)| id)
        .collect();
    if hub_ids.is_empty() {
        return (Vec::new(), BTreeMap::new());
    }

    // Every non-hub caller of a hub is bucketed by its containing directory —
    // one bucket per directory (not per hub × directory): a caller commonly
    // calls several over-threshold helpers (`create()`, `factory()`,
    // `assertSame()`, ...), and splitting per hub would turn the same handful
    // of directories into dozens of near-duplicate buckets. Each bucket fans
    // out to every hub its members actually call.
    let mut caller_hubs: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    let mut hub_totals: BTreeMap<i64, usize> = BTreeMap::new();
    for (src, dst, _) in edges.iter() {
        if hub_ids.contains(dst) && !hub_ids.contains(src) {
            caller_hubs.entry(*src).or_default().insert(*dst);
            *hub_totals.entry(*dst).or_insert(0) += 1;
        }
    }
    if caller_hubs.is_empty() {
        return (Vec::new(), BTreeMap::new());
    }

    let mut grouped: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for &caller in caller_hubs.keys() {
        let key = nodes
            .get(&caller)
            .map(|n| bucket_key(&n.file))
            .unwrap_or_else(|| "(external)".to_string());
        grouped.entry(key).or_default().push(caller);
    }

    let mut buckets = Vec::with_capacity(grouped.len());
    let mut bucket_edges: BTreeSet<(i64, i64)> = BTreeSet::new();
    let mut next_id = -1i64;
    for (key, mut members) in grouped {
        members.sort_unstable();
        members.dedup();
        let id = next_id;
        next_id -= 1;
        for &m in &members {
            for &hub in &caller_hubs[&m] {
                bucket_edges.insert((id, hub));
            }
        }
        // Capture qname/file now, while `m` is still a live entry in `nodes`
        // (the removal loop below deletes every absorbed member).
        let member_info = members
            .iter()
            .map(|m| {
                nodes
                    .get(m)
                    .map(|n| (n.qname.clone(), n.file.clone()))
                    .unwrap_or_else(|| ("?".to_string(), String::new()))
            })
            .collect();
        buckets.push(Bucket {
            id,
            key,
            members,
            member_info,
        });
    }

    // A bucket absorbs its members' identity: once a caller is represented by a
    // bucket, it no longer renders as its own node (that's the point of the
    // abstraction — its detail lives in `Bucket::members` for drill-in). Drop it
    // and every edge it had (including to un-clustered helpers) too, or it
    // would still crowd the layer it was clustered away from.
    let absorbed: BTreeSet<i64> = caller_hubs.into_keys().collect();
    edges.retain(|(s, d, _)| !absorbed.contains(s) && !absorbed.contains(d));
    for &m in &absorbed {
        nodes.remove(&m);
    }
    for (bid, hub) in bucket_edges {
        edges.push((bid, hub, "cluster".to_string()));
    }
    for b in &buckets {
        nodes.insert(
            b.id,
            NodeInfo {
                qname: b.key.clone(),
                file: String::new(),
            },
        );
    }
    (buckets, hub_totals)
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

    // Node id → (qname, file) for the selected set.
    let mut nodes: BTreeMap<i64, NodeInfo> = {
        let mut out = BTreeMap::new();
        let mut stmt = conn.prepare("SELECT qname, file FROM nodes WHERE id = ?1")?;
        for &id in &selected {
            let (qname, file): (String, String) =
                stmt.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            out.insert(id, NodeInfo { qname, file });
        }
        out
    };
    let raw_node_count = nodes.len();

    // Keep only edges fully inside the selected set; dedup and sort.
    let mut kept: Vec<(i64, i64, String)> = edges
        .iter()
        .filter(|e| selected.contains(&e.src) && selected.contains(&e.dst))
        .map(|e| (e.src, e.dst, e.provenance.clone()))
        .collect();
    kept.sort();
    kept.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    let raw_edge_count = kept.len();

    // Star-topology defence: cluster any node's high fan-in callers into bucket
    // nodes before layout runs (see module docs). `hub_totals` is each clustered
    // hub's original caller count, so the UI can show "298 callers → N buckets"
    // instead of just the bucket count.
    let (buckets, hub_totals) = cluster_high_fanin(&mut nodes, &mut kept);
    let bucket_info: BTreeMap<i64, &Bucket> = buckets.iter().map(|b| (b.id, b)).collect();

    // --- Shared subgraph fixture (the layout INPUT, read by both renderers) ---
    let node_json: Vec<_> = nodes
        .iter()
        .map(|(id, info)| match bucket_info.get(id) {
            Some(b) => {
                // From `Bucket::member_info` (captured before absorbed callers
                // were removed from `nodes` — see its doc comment), NOT a fresh
                // `nodes.get(m)` lookup, which would find nothing here.
                let shown: Vec<&str> =
                    b.member_info.iter().take(MAX_BUCKET_MEMBERS).map(|(q, _)| q.as_str()).collect();
                // Parallel to `members` (same order/length): each caller's
                // repo-relative file, for the drill-in row's file column. Its own
                // key (not folded into `members`) so decoding older fixtures
                // without it (pre-dating this field) still succeeds — the key is
                // simply absent there, not type-mismatched.
                let shown_files: Vec<&str> =
                    b.member_info.iter().take(MAX_BUCKET_MEMBERS).map(|(_, f)| f.as_str()).collect();
                json!({
                    "id": id,
                    "qname": info.qname,
                    "kind": "bucket",
                    "label": info.qname,
                    "count": b.members.len(),
                    "members": shown,
                    "member_files": shown_files,
                    "members_overflow": b.members.len().saturating_sub(shown.len()),
                })
            }
            None => match hub_totals.get(id) {
                Some(&total) => {
                    json!({ "id": id, "qname": info.qname, "file": info.file, "inbound_total": total })
                }
                None => json!({ "id": id, "qname": info.qname, "file": info.file }),
            },
        })
        .collect();
    let edge_json: Vec<_> = kept
        .iter()
        .map(|(src, dst, prov)| json!({ "src": src, "dst": dst, "provenance": prov, "edge_type": "CALLS" }))
        .collect();
    let subgraph_doc = json!({
        "root": nodes.get(&root_id).map(|n| &n.qname),
        "root_id": root_id,
        "nodes": node_json,
        "edges": edge_json,
    });
    write_json(subgraph_out, &subgraph_doc)?;

    // --- Native layout via the shared greda_core::layout::Sugiyama ---
    let subgraph = Subgraph {
        nodes: nodes
            .iter()
            .map(|(id, info)| LayoutNode {
                id: *id,
                qname: info.qname.clone(),
            })
            .collect(),
        edges: kept
            .iter()
            .map(|(src, dst, prov)| LayoutEdge {
                src: *src,
                dst: *dst,
                edge_type: EdgeType::Calls,
                provenance: parse_provenance(prov),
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
    // iff it is the target (dst) of a TESTS edge. Bucket nodes (synthetic, no db
    // row) are never covered. The engine computes coverage; the app only renders
    // the red/green ring. ---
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
        let real_ids = nodes.keys().filter(|&&id| id > 0);
        let cov_json: Vec<_> = real_ids
            .clone()
            .map(|id| json!({ "id": id, "covered": covered.contains(id) }))
            .collect();
        let n_cov = real_ids.filter(|id| covered.contains(id)).count();
        write_json(
            &cov_path,
            &json!({ "root_id": root_id, "covered_count": n_cov, "nodes": cov_json }),
        )?;
    }

    eprintln!(
        "greda ui-export: root `{}` — {} raw callers/{} raw edges clustered into {} buckets → {} nodes, {} edges → {subgraph_out}, {positions_out}",
        nodes.get(&root_id).map(|n| n.qname.as_str()).unwrap_or("?"),
        raw_node_count,
        raw_edge_count,
        buckets.len(),
        nodes.len(),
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
