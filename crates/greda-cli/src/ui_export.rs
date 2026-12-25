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
///
/// The root and its direct neighbours are what the view is about, so they stay
/// nodes of their own. The callers of a root that is a hub are clustered, except those
/// that it calls too.
fn cluster_high_fanin(
    root: i64,
    nodes: &mut BTreeMap<i64, NodeInfo>,
    edges: &mut Vec<(i64, i64, String)>,
) -> (Vec<Bucket>, BTreeMap<i64, usize>) {
    let mut indeg: BTreeMap<i64, usize> = BTreeMap::new();
    for (_, dst, _) in edges.iter() {
        *indeg.entry(*dst).or_insert(0) += 1;
    }
    let hub_totals: BTreeMap<i64, usize> = indeg
        .into_iter()
        .filter(|(_, c)| *c > CLUSTER_THRESHOLD)
        .collect();
    let hub_ids: BTreeSet<i64> = hub_totals.keys().copied().collect();
    if hub_ids.is_empty() {
        return (Vec::new(), BTreeMap::new());
    }

    let mut near_root = BTreeSet::from([root]);
    for &(src, dst, _) in edges.iter() {
        if src == root {
            near_root.insert(dst);
        } else if dst == root && !hub_ids.contains(&root) {
            near_root.insert(src);
        }
    }

    // Every non-hub caller of a hub is bucketed by its containing directory —
    // one bucket per directory (not per hub × directory): a caller commonly
    // calls several over-threshold helpers (`create()`, `factory()`,
    // `assertSame()`, ...), and splitting per hub would turn the same handful
    // of directories into dozens of near-duplicate buckets. Each bucket fans
    // out to every hub its members actually call.
    let mut caller_hubs: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for (src, dst, _) in edges.iter() {
        if hub_ids.contains(dst) && !hub_ids.contains(src) && !near_root.contains(src) {
            caller_hubs.entry(*src).or_default().insert(*dst);
        }
    }
    if caller_hubs.is_empty() {
        return (Vec::new(), BTreeMap::new());
    }

    // Callers of the root get buckets of their own, so that those count nothing else.
    let mut grouped: BTreeMap<(String, bool), Vec<i64>> = BTreeMap::new();
    for (&caller, hubs) in &caller_hubs {
        let key = nodes
            .get(&caller)
            .map(|n| bucket_key(&n.file))
            .unwrap_or_else(|| "(external)".to_string());
        grouped
            .entry((key, hubs.contains(&root)))
            .or_default()
            .push(caller);
    }

    let mut buckets = Vec::with_capacity(grouped.len());
    let mut bucket_edges: BTreeSet<(i64, i64)> = BTreeSet::new();
    let mut next_id = -1i64;
    for ((key, _), mut members) in grouped {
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

/// The edges that make one part of the code depend on another, for an SQL `IN`.
pub(crate) const LINK_EDGES: &str = "'CALLS', 'IMPORTS', 'HANDLES', 'INHERITS', 'IMPLEMENTS'";

/// Max modules kept in the architecture graph (widest by symbol count). Keeps
/// the "project from above" legible — dozens of module nodes, never thousands
/// of symbol nodes (the hairball we reject). The rest are summarised by the
/// `overflow` count.
const MAX_ARCH_MODULES: usize = 40;

/// The module of a repo-relative file: its directory ([`greda_core::layout::module_of`]).
/// Files at the top share `(root)`; external symbols collapse to `(external)`.
/// Directory-based (not namespace-based) so it works for any language, and matches how
/// a developer thinks about "the Services folder calls the Models folder".
pub(crate) fn module_key(file: &str, levels: usize) -> String {
    if file.is_empty() {
        return "(external)".to_string();
    }
    match greda_core::layout::module_of(file, levels) {
        top if top.is_empty() => "(root)".to_string(),
        module => module,
    }
}

/// A "bare-name stub" is not a real symbol: on a syntactic-only index, a CALLS
/// edge is keyed by the invoked method's bare local name (no class/namespace
/// resolution), so every method named e.g. `make`/`handle`/`env` collides onto
/// ONE unresolved node — `file` empty, `qname` just the bare name. Left in, it
/// becomes a phantom hub (huge fan-in from unrelated callers of unrelated
/// methods) and drags them all into one bogus Louvain "community". A node with
/// a qualified qname (`Class::method` or `Ns\Class::method`) but no resolved
/// file is a different, legitimate case — an external/import symbol — and
/// still collapses into the `(external)` module via `module_key` as before.
fn is_bare_name_stub(file: &str, qname: &str) -> bool {
    file.is_empty() && !qname.contains("::") && !qname.contains('\\')
}

/// The whole-project module graph: modules sized by symbol/file count, plus
/// weighted inter-module dependencies: calls, and references between files that
/// name their target exactly (imports, route handlers). Computed over the ENTIRE db, not the rooted call-chain subgraph — this is the
/// "from above" view the app never had before.
fn architecture_graph(conn: &rusqlite::Connection, resolution: f64) -> Result<serde_json::Value> {
    let all_files: Vec<String> = conn
        .prepare("SELECT DISTINCT file FROM nodes WHERE file != ''")?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let levels = greda_core::layout::module_levels(all_files.iter().map(String::as_str));
    // node id → (module, qname). One pass over all nodes.
    let mut node_module: BTreeMap<i64, String> = BTreeMap::new();
    let mut node_qname: BTreeMap<i64, String> = BTreeMap::new();
    let mut symbols: BTreeMap<String, usize> = BTreeMap::new();
    let mut files: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    {
        let mut stmt = conn.prepare("SELECT id, file, qname FROM nodes")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, file, qname) = row?;
            // Unresolved bare-name collision stub (see `is_bare_name_stub`) — not
            // a real symbol, exclude it from the module graph entirely so it
            // can't masquerade as a phantom hub or bogus community.
            if is_bare_name_stub(&file, &qname) {
                continue;
            }
            let m = module_key(&file, levels);
            node_module.insert(id, m.clone());
            node_qname.insert(id, qname);
            *symbols.entry(m.clone()).or_insert(0) += 1;
            if !file.is_empty() {
                files.entry(m).or_default().insert(file);
            }
        }
    }

    // Weighted inter-module edges + per-module internal call count + per-node
    // degree + the raw edge list (for community detection), one pass over CALLS.
    let mut inter: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut internal: BTreeMap<String, usize> = BTreeMap::new();
    let mut degree: BTreeMap<i64, usize> = BTreeMap::new();
    let mut edge_pairs: Vec<(i64, i64)> = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT src, dst FROM edges WHERE edge_type = 'CALLS'")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (src, dst) = row?;
            // Both endpoints must be real (non-stub) nodes — `node_module` only
            // has entries for nodes that survived the bare-name-stub filter
            // above, so this also keeps `degree`/`edge_pairs` (community
            // detection + hub selection input) free of phantom-hub inflation.
            let (Some(sm), Some(dm)) = (node_module.get(&src), node_module.get(&dst)) else {
                continue;
            };
            *degree.entry(src).or_insert(0) += 1;
            *degree.entry(dst).or_insert(0) += 1;
            edge_pairs.push((src, dst));
            if sm == dm {
                *internal.entry(sm.clone()).or_insert(0) += 1;
            } else {
                *inter.entry((sm.clone(), dm.clone())).or_insert(0) += 1;
            }
        }
    }

    // A call is often known by a bare name only, which says nothing about modules.
    // An import names the class, so it is what shows the structure.
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT e.src, e.dst FROM edges e JOIN nodes d ON d.id = e.dst
              WHERE d.file != '' AND e.edge_type != 'CALLS' AND e.edge_type IN ({LINK_EDGES})"
        ))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (src, dst) = row?;
            if let (Some(sm), Some(dm)) = (node_module.get(&src), node_module.get(&dst))
                && sm != dm
            {
                *inter.entry((sm.clone(), dm.clone())).or_insert(0) += 1;
            }
        }
    }

    // --- Real communities (Louvain) over the CALLS graph — the topological
    // subsystems that replace the directory-prefix proxy. Each community gets a
    // "god node" (its highest-degree member) and an LLM-free label from it. ---
    let communities = greda_core::community::detect(&edge_pairs, resolution);
    // Per community: (member count, god node id, god degree).
    let mut god: BTreeMap<usize, (i64, usize)> = BTreeMap::new();
    let mut comm_size: BTreeMap<usize, usize> = BTreeMap::new();
    for (&node, &c) in &communities.of_node {
        *comm_size.entry(c).or_insert(0) += 1;
        let deg = degree.get(&node).copied().unwrap_or(0);
        let slot = god.entry(c).or_insert((node, 0));
        if deg > slot.1 || (deg == slot.1 && node < slot.0) {
            *slot = (node, deg);
        }
    }
    // Each module's dominant community = the community most of its symbols sit in.
    let mut module_comm_votes: BTreeMap<String, BTreeMap<usize, usize>> = BTreeMap::new();
    for (id, m) in &node_module {
        if let Some(&c) = communities.of_node.get(id) {
            *module_comm_votes
                .entry(m.clone())
                .or_default()
                .entry(c)
                .or_insert(0) += 1;
        }
    }
    let module_community: BTreeMap<String, usize> = module_comm_votes
        .iter()
        .filter_map(|(m, votes)| {
            votes
                .iter()
                .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
                .map(|(&c, _)| (m.clone(), c))
        })
        .collect();

    // Representative "entry" symbol per module: its highest-degree real node,
    // so clicking a module in the UI can re-root the call-chain there (a module
    // is a directory, not a callable — this is the bridge into the call graph).
    // Ties break by qname for determinism.
    let mut entry: BTreeMap<String, (usize, String, i64)> = BTreeMap::new();
    for (id, m) in &node_module {
        let deg = degree.get(id).copied().unwrap_or(0);
        let qn = node_qname.get(id).cloned().unwrap_or_default();
        let slot = entry.entry(m.clone()).or_insert((0, String::new(), *id));
        if deg > slot.0 || (deg == slot.0 && (slot.1.is_empty() || qn < slot.1)) {
            *slot = (deg, qn, *id);
        }
    }

    // Keep the widest modules (by symbol count); ties by name for determinism.
    let mut ranked: Vec<(&String, &usize)> = symbols.iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let overflow = ranked.len().saturating_sub(MAX_ARCH_MODULES);
    let kept: Vec<String> = ranked
        .iter()
        .take(MAX_ARCH_MODULES)
        .map(|(m, _)| (*m).clone())
        .collect();
    let index: BTreeMap<&String, usize> = kept.iter().enumerate().map(|(i, m)| (m, i)).collect();

    // Only edges between kept modules; dropped-module edges are folded away
    // rather than pointing at absent nodes.
    let mut edge_json: Vec<_> = inter
        .iter()
        .filter_map(|((from, to), w)| {
            let (Some(&fi), Some(&ti)) = (index.get(from), index.get(to)) else {
                return None;
            };
            Some(json!({ "from": fi, "to": ti, "weight": w }))
        })
        .collect();
    // Deterministic order regardless of BTreeMap iteration.
    edge_json.sort_by(|a, b| {
        let ka = (a["from"].as_i64(), a["to"].as_i64());
        let kb = (b["from"].as_i64(), b["to"].as_i64());
        ka.cmp(&kb)
    });

    // Deterministic force-directed positions for the module boxes (build-plan
    // item 1) — the SAME `greda_core::layout::module_layout` source the WASM
    // web UI compiles (parity principle, ADR-0007).
    let module_graph = greda_core::layout::ModuleGraph {
        nodes: (0..kept.len() as i64)
            .map(|id| greda_core::layout::ModuleNode { id })
            .collect(),
        edges: edge_json
            .iter()
            .map(|e| greda_core::layout::ModuleEdge {
                from: e["from"].as_i64().unwrap_or(0),
                to: e["to"].as_i64().unwrap_or(0),
                weight: e["weight"].as_u64().unwrap_or(0) as f64,
            })
            .collect(),
    };
    let module_pos: BTreeMap<i64, (f64, f64)> = greda_core::layout::module_layout(&module_graph)
        .into_iter()
        .map(|p| (p.id, (p.x, p.y)))
        .collect();

    let rows: BTreeMap<i64, greda_core::layout::ModuleRow> =
        greda_core::layout::module_layers(&module_graph)
            .into_iter()
            .map(|r| (r.id, r))
            .collect();

    let module_json: Vec<_> = kept
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let (x, y) = module_pos.get(&(i as i64)).copied().unwrap_or((0.0, 0.0));
            json!({
                "id": i,
                "name": m,
                "symbols": symbols.get(m).copied().unwrap_or(0),
                "files": files.get(m).map(|s| s.len()).unwrap_or(0),
                "internal_calls": internal.get(m).copied().unwrap_or(0),
                "entry": entry.get(m).map(|(_, q, _)| q.as_str()).filter(|q| !q.is_empty()),
                "entry_id": entry.get(m).map(|(_, _, id)| id),
                "community": module_community.get(m),
                "x": x,
                "y": y,
                "layer": rows[&(i as i64)].layer,
                "order": rows[&(i as i64)].order,
            })
        })
        .collect();

    // Communities as a report list, largest first, each with its god node's
    // qname + LLM-free label (the god node's local name).
    let mut comm_json: Vec<_> = comm_size
        .iter()
        .map(|(&c, &size)| {
            let (god_id, god_deg) = god.get(&c).copied().unwrap_or((0, 0));
            let god_qname = node_qname.get(&god_id).cloned().unwrap_or_default();
            json!({
                "id": c,
                "label": greda_core::trace::local_name(&god_qname),
                "size": size,
                "god_node": god_qname,
                "god_degree": god_deg,
            })
        })
        .collect();
    comm_json.sort_by(|a, b| {
        b["size"]
            .as_u64()
            .cmp(&a["size"].as_u64())
            .then(a["id"].as_u64().cmp(&b["id"].as_u64()))
    });

    // Staleness (build-plan item 4b): when the index wrote `indexed_at`, surface
    // it at the top level so a caller (UI freshness dot, `greda_architecture`
    // MCP tool) never needs its own clock or the db file's mtime. Omitted
    // (`null`) on a db from before this key existed, or an artefact-imported
    // one that stripped it.
    let indexed_at: Option<i64> =
        greda_core::schema::get_meta(conn, "indexed_at")?.and_then(|v| v.parse::<i64>().ok());

    Ok(json!({
        "modules": module_json,
        "edges": edge_json,
        "overflow": overflow,
        "communities": comm_json,
        "community_count": communities.count,
        "indexed_at": indexed_at,
    }))
}

/// The node of `qname`. Functions of different files can share a name, so `id` says which
/// one is meant, or the file in front of the name (`scripts/build.py::main`). An id that has
/// another name by now is ignored. Without either, a shared name is an error.
pub(crate) fn root_node(conn: &rusqlite::Connection, qname: &str, id: Option<i64>) -> Result<i64> {
    if let Some((file, name)) = greda_core::trace::in_file(conn, qname)? {
        return Ok(conn.query_row(
            "SELECT id FROM nodes WHERE file = ?1 AND qname = ?2 ORDER BY start_line LIMIT 1",
            [file, name],
            |r| r.get(0),
        )?);
    }
    let found: i64 = conn
        .query_row(
            "SELECT id FROM nodes WHERE qname = ?1 ORDER BY id IS NOT ?2, file = '', id LIMIT 1",
            rusqlite::params![qname, id],
            |r| r.get(0),
        )
        .with_context(|| format!("root qname `{qname}` not found in db"))?;
    if id != Some(found) {
        let labels: Vec<_> = greda_core::trace::labels(conn, qname)?
            .into_iter()
            .map(|(_, label)| label)
            .filter(|label| {
                // `file::name`, not the methods called that.
                let owner = label.strip_suffix(&format!("::{qname}"));
                owner.is_some_and(|file| file.contains('.'))
            })
            .collect();
        anyhow::ensure!(
            labels.len() < 2,
            "`{qname}` names several symbols:\n  {}",
            labels.join("\n  ")
        );
    }
    Ok(found)
}

/// Extract the subgraph and emit both the fixture and the native positions.
#[allow(clippy::too_many_arguments)]
pub fn run(
    db: &str,
    subgraph_out: &str,
    positions_out: &str,
    coverage_out: Option<String>,
    architecture_out: Option<String>,
    root: Option<String>,
    root_id: Option<i64>,
    max_nodes: usize,
    resolution: f64,
) -> Result<()> {
    let store = Store::open(Path::new(db)).with_context(|| format!("open db {db}"))?;
    let conn = store.conn();

    // Whole-project module graph ("from above") — computed over the ENTIRE db,
    // independent of the rooted call-chain subgraph below. Written first so a
    // caller wanting only the architecture still gets it even on a tiny graph.
    if let Some(arch_path) = &architecture_out {
        let arch = architecture_graph(conn, resolution)?;
        write_json(arch_path, &arch)?;
    }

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

    // Of the whole project: the clusters below stand for calls of any provenance.
    let mut calls_by_provenance: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &edges {
        *calls_by_provenance.entry(&e.provenance).or_default() += 1;
    }

    // Undirected adjacency over the CALLS subgraph (call chain = callers + callees).
    let mut adj: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for e in &edges {
        adj.entry(e.src).or_default().insert(e.dst);
        adj.entry(e.dst).or_default().insert(e.src);
    }

    let located: BTreeSet<i64> = conn
        .prepare("SELECT id FROM nodes WHERE file != ''")?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;

    // Choose a root: the requested qname, else the highest-degree node of the project (a hub —
    // the most useful "what calls this and what does it call" centre). Ties break
    // by ascending id so the selection is deterministic.
    let root_id = match &root {
        Some(qname) => root_node(conn, qname, root_id)?,
        None => *adj
            .iter()
            // `is_null` has more callers than anything, and says nothing about the project.
            .filter(|(id, _)| located.contains(id) || located.is_empty())
            .max_by(|a, b| a.1.len().cmp(&b.1.len()).then(b.0.cmp(a.0)))
            .map(|(id, _)| id)
            .expect("every edge starts at a located node"),
    };

    // Deterministic BFS from the root, capped at `max_nodes`.
    let mut selected: BTreeSet<i64> = BTreeSet::new();
    let mut queue: VecDeque<i64> = VecDeque::new();
    selected.insert(root_id);
    // Every direct neighbour, even over the cap: a list of callers must not end early.
    for &v in adj.get(&root_id).into_iter().flatten() {
        selected.insert(v);
        queue.push_back(v);
    }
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
    let (buckets, hub_totals) = cluster_high_fanin(root_id, &mut nodes, &mut kept);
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
        "calls_by_provenance": calls_by_provenance,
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
        "facade" => Provenance::Facade,
        "typed" => Provenance::Typed,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_are_directories() {
        for (file, module) in [
            ("app/Models/Song.php", "app/Models"),
            ("app/Http/Api/Song.php", "app/Http"),
            ("config/app.php", "config"),
            ("main.go", "(root)"),
            ("", "(external)"),
        ] {
            assert_eq!(module_key(file, 2), module);
        }
    }

    /// 0 is called by 1 to 40, and node 50 calls 0, 51 and is called by 52.
    #[test]
    fn the_root_and_its_neighbours_are_not_clustered() {
        let cluster = |root| {
            let mut nodes: BTreeMap<i64, NodeInfo> = (0..=40)
                .chain(50..=52)
                .map(|id| {
                    let (qname, file) = (format!("n{id}"), format!("app/{id}.php"));
                    (id, NodeInfo { qname, file })
                })
                .collect();
            let mut edges: Vec<_> = (1..=40)
                .map(|caller| (caller, 0))
                .chain([(50, 0), (50, 51), (51, 0), (52, 50), (52, 0)])
                .map(|(a, b)| (a, b, "typed".to_string()))
                .collect();
            let (buckets, _) = cluster_high_fanin(root, &mut nodes, &mut edges);
            let left: Vec<i64> = nodes.into_keys().filter(|&id| id >= 0).collect();
            (left, buckets.iter().map(|b| b.members.len()).sum::<usize>())
        };
        assert_eq!(cluster(50), (vec![0, 50, 51, 52], 40));
        assert_eq!(cluster(0), (vec![0], 43));
    }

    /// 0 has 40 callers and calls 1 back.
    #[test]
    fn a_hub_keeps_what_it_calls_and_counts_every_caller() {
        let mut nodes: BTreeMap<i64, NodeInfo> = (0..=40)
            .map(|id| {
                let (qname, file) = (format!("n{id}"), format!("app/{id}.php"));
                (id, NodeInfo { qname, file })
            })
            .collect();
        let mut edges: Vec<_> = (1..=40)
            .map(|caller| (caller, 0))
            .chain([(0, 1)])
            .map(|(a, b)| (a, b, "typed".to_string()))
            .collect();
        let (buckets, totals) = cluster_high_fanin(0, &mut nodes, &mut edges);
        assert_eq!(buckets.iter().map(|b| b.members.len()).sum::<usize>(), 39);
        assert_eq!(totals[&0], 40);
        assert!(edges.iter().any(|(a, b, _)| (*a, *b) == (0, 1)));
        assert!(edges.iter().any(|(a, b, _)| (*a, *b) == (1, 0)));
    }

    #[test]
    fn imports_connect_modules() {
        let repo = tempfile::tempdir().unwrap();
        for (file, src) in [
            (
                "app/Models/Song.php",
                "<?php namespace App\\Models; class Song {}",
            ),
            (
                "app/Http/Page.php",
                "<?php namespace App\\Http; use App\\Models\\Song; class Page {}",
            ),
        ] {
            let path = repo.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, src).unwrap();
        }
        let mut store = Store::open_in_memory().unwrap();
        greda_core::index::index_project(repo.path(), &mut store).unwrap();
        let graph = architecture_graph(store.conn(), 1.0).unwrap();
        let module = |name: &str| {
            let all = graph["modules"].as_array().unwrap();
            all.iter().find(|m| m["name"] == name).unwrap().clone()
        };
        let (http, models) = (module("app/Http"), module("app/Models"));
        assert_eq!(
            graph["edges"],
            json!([{ "from": http["id"], "to": models["id"], "weight": 1 }])
        );
        assert_eq!((&http["layer"], &models["layer"]), (&json!(1), &json!(0)));
    }
}
