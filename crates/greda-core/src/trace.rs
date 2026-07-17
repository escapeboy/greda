//! `trace` — call-chain traversal over the graph's `CALLS` edges.
//!
//! "What calls X" (callers = inbound `CALLS`) and "what does X call" (callees =
//! outbound `CALLS`), the two primitives the `greda trace` CLI command and the
//! `greda_trace` MCP tool expose.
//!
//! Edge keying (same as [`crate::blast`]): the syntactic extractor keys a call
//! edge's target by the invoked method's **local name** (the part after the last
//! `::`), because a bare `->save()` call site names no class. So callers of `X`
//! are looked up by `X`'s local name; a query for a full qname resolves to its
//! local name first. When LSP resolution has promoted an edge (`provenance='lsp'`)
//! the target is class-qualified and matches exactly — the `provenance` field on
//! every hit tells the caller which tier answered.

use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};

/// One end of a traced call relationship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceHit {
    /// Qualified name of the related symbol (caller for callers, callee for callees).
    pub qname: String,
    /// Repo-relative file the symbol is defined in (empty for an unresolved stub).
    pub file: String,
    /// Edge provenance: `heuristic` / `syntactic` / `lsp` / `runtime`.
    pub provenance: String,
}

/// The local name of a qname: the segment after the last `::` (then after any
/// trailing `.`), matching how `queries/php.scm` keys `CALLS` edge targets.
pub fn local_name(qname: &str) -> &str {
    qname
        .rsplit("::")
        .next()
        .map(|s| s.rsplit('.').next().unwrap_or(s))
        .unwrap_or(qname)
}

/// Callers of `symbol` — distinct sources of an inbound `CALLS` edge whose target
/// matches `symbol` (by local name, or exactly when the edge is LSP-resolved).
/// Ordered by (file, qname) for a stable result.
pub fn callers(conn: &Connection, symbol: &str) -> Result<Vec<TraceHit>> {
    let local = local_name(symbol);
    let mut stmt = conn.prepare(
        "SELECT DISTINCT src.qname, src.file, e.provenance
           FROM edges e
           JOIN nodes dst ON dst.id = e.dst
           JOIN nodes src ON src.id = e.src
          WHERE e.edge_type = 'CALLS'
            AND (dst.qname = ?1 OR dst.qname = ?2)
          ORDER BY src.file, src.qname",
    )?;
    collect(stmt.query_map(rusqlite::params![symbol, local], row_to_hit)?)
}

/// Callees of `symbol` — distinct targets of an outbound `CALLS` edge from the
/// node(s) named `symbol` (exact qname, or by local-name suffix so a bare method
/// name still resolves to its defining node). Ordered by (file, qname).
pub fn callees(conn: &Connection, symbol: &str) -> Result<Vec<TraceHit>> {
    let local = local_name(symbol);
    let mut stmt = conn.prepare(
        "SELECT DISTINCT dst.qname, dst.file, e.provenance
           FROM edges e
           JOIN nodes src ON src.id = e.src
           JOIN nodes dst ON dst.id = e.dst
          WHERE e.edge_type = 'CALLS'
            AND (src.qname = ?1 OR src.qname LIKE '%::' || ?2)
          ORDER BY dst.file, dst.qname",
    )?;
    collect(stmt.query_map(rusqlite::params![symbol, local], row_to_hit)?)
}

/// Shortest call path from `from` to `to` (by local-name matching over `CALLS`),
/// as a list of qnames beginning with `from` and ending at a symbol whose local
/// name is `to`. BFS, bounded by `max_depth` hops. `None` if unreachable.
pub fn paths_between(
    conn: &Connection,
    from: &str,
    to: &str,
    max_depth: usize,
) -> Result<Option<Vec<String>>> {
    use std::collections::{HashSet, VecDeque};
    let target = local_name(to);
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<Vec<String>> = VecDeque::new();
    queue.push_back(vec![from.to_string()]);
    seen.insert(local_name(from).to_string());

    while let Some(path) = queue.pop_front() {
        if path.len() > max_depth + 1 {
            continue;
        }
        let tip = path.last().unwrap().clone();
        for hit in callees(conn, &tip)? {
            let ln = local_name(&hit.qname).to_string();
            if ln == target {
                let mut done = path.clone();
                done.push(hit.qname);
                return Ok(Some(done));
            }
            if seen.insert(ln) {
                let mut next = path.clone();
                next.push(hit.qname);
                queue.push_back(next);
            }
        }
    }
    Ok(None)
}

fn row_to_hit(r: &rusqlite::Row) -> rusqlite::Result<TraceHit> {
    Ok(TraceHit {
        qname: r.get(0)?,
        file: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        provenance: r.get(2)?,
    })
}

fn collect(rows: impl Iterator<Item = rusqlite::Result<TraceHit>>) -> Result<Vec<TraceHit>> {
    rows.collect::<std::result::Result<_, _>>()
        .map_err(Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_name_strips_class_and_property_path() {
        assert_eq!(local_name("App\\Svc\\WebPush::sendToUser"), "sendToUser");
        assert_eq!(local_name("sendToUser"), "sendToUser");
        assert_eq!(local_name("Foo::bar.baz"), "baz");
    }
}
