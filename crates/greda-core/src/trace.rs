//! `trace` — call-chain traversal over the graph's `CALLS` edges.
//!
//! "What calls X" (callers = inbound `CALLS`) and "what does X call" (callees =
//! outbound `CALLS`), the two primitives the `greda trace` CLI command and the
//! `greda_trace` MCP tool expose.
//!
//! Edge keying (same as [`crate::blast`]): the syntactic extractor keys a call edge's
//! target by the invoked method's **local name**, because a bare `->save()` call site
//! names no class. Where a later pass learned the class, the edge goes to the full name
//! instead ([`CALLS_RESOLVED`]). Both count as callers; [`TraceHit::exact`] tells them
//! apart.

use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::model::Provenance;

/// One end of a traced call relationship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceHit {
    /// Qualified name of the related symbol (caller for callers, callee for callees).
    pub qname: String,
    /// Repo-relative file the symbol is defined in (empty for an unresolved stub).
    pub file: String,
    /// How the edge is known: `heuristic` / `syntactic` / `facade` / `typed` / `lsp` /
    /// `runtime`.
    pub provenance: String,
    /// Whether the call is known to reach this very symbol, not just its name.
    pub exact: bool,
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

/// Set once the calls of a graph were matched to the classes they reach. From then on
/// an edge to a bare method name means "the class could not be told".
pub const CALLS_RESOLVED: &str = "framework_pass";

pub fn calls_resolved(conn: &Connection) -> Result<bool> {
    Ok(crate::schema::get_meta(conn, CALLS_RESOLVED)?.is_some())
}

/// The full name of `symbol` when it names exactly one, else `symbol` itself.
pub fn canonical(conn: &Connection, symbol: &str) -> Result<String> {
    if in_file(conn, symbol)?.is_some() {
        return Ok(symbol.to_string());
    }
    let mut stmt = conn.prepare_cached("SELECT qname FROM nodes WHERE id = ?1")?;
    let mut names = definitions(conn, symbol)?
        .into_iter()
        .map(|id| stmt.query_row([id], |r| r.get::<_, String>(0)))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    names.dedup();
    Ok(match names.as_mut_slice() {
        [only] => std::mem::take(only),
        _ => symbol.to_string(),
    })
}

/// The file and the name of `scripts/build.py::main`, which tells apart the functions
/// that have one name in several files.
pub fn in_file<'s>(conn: &Connection, symbol: &'s str) -> Result<Option<(&'s str, &'s str)>> {
    let Some((file, name)) = symbol.split_once("::") else {
        return Ok(None);
    };
    let known: bool = file.contains('.')
        && conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM nodes WHERE file = ?1 AND qname = ?2)")?
            .query_row([file, name], |r| r.get(0))?;
    Ok(known.then_some((file, name)))
}

/// Whether `symbol` is `file::name` for a file that does not define the name. Then the
/// name alone would find another file's.
pub fn in_wrong_file(conn: &Connection, symbol: &str) -> Result<bool> {
    let file = symbol.split_once("::").map_or("", |(file, _)| file);
    // A dot is only in the names of methods of anonymous PHP classes: `a.php::up` is a
    // whole name.
    Ok(file.contains('.')
        && in_file(conn, symbol)?.is_none()
        && !conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM nodes WHERE qname = ?1)")?
            .query_row([symbol], |r| r.get(0))?)
}

/// Whether `name` is `file::name`, or a name defined outside PHP.
fn defined_per_file(conn: &Connection, name: &str) -> Result<bool> {
    Ok(in_file(conn, name)?.is_some()
        || conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM nodes
                  WHERE qname = ?1 AND file != '' AND file NOT LIKE '%.php')",
            )?
            .query_row([name], |r| r.get(0))?)
}

/// The name that tells a definition from every other: `main` of two scripts is two.
fn identity(qname: &str, file: &str) -> String {
    if file.is_empty() || !crate::graph::names_are_per_file(file) {
        qname.to_string()
    } else {
        format!("{file}::{qname}")
    }
}

/// What to call each of [`definitions`]: its qname, with the file in front when another
/// file defines the same one.
pub fn labels(conn: &Connection, symbol: &str) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT qname, file, (SELECT count(DISTINCT o.file) FROM nodes o
                               WHERE o.qname = n.qname AND o.file != '')
           FROM nodes n WHERE id = ?1",
    )?;
    let mut out: Vec<(i64, String)> = Vec::new();
    for id in definitions(conn, symbol)? {
        let (qname, file, files) = stmt.query_row([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        // A name that only PHP files share is one class, declared more than once.
        let label = if files > 1 && defined_per_file(conn, &qname)? {
            format!("{file}::{qname}")
        } else {
            qname
        };
        if out.iter().all(|(_, l)| *l != label) {
            out.push((id, label));
        }
    }
    Ok(out)
}

/// Callers of `symbol` — distinct sources of an inbound `CALLS` edge to it, or to its
/// bare name. Ordered by (file, qname), exact ones first within a caller.
pub fn callers(conn: &Connection, symbol: &str) -> Result<Vec<TraceHit>> {
    callers_of(conn, &canonical(conn, symbol)?)
}

fn callers_of(conn: &Connection, qname: &str) -> Result<Vec<TraceHit>> {
    if in_wrong_file(conn, qname)? {
        return Ok(Vec::new());
    }
    if let Some((file, name)) = in_file(conn, qname)? {
        // A call says the name only. Where other files define it too, `save()` in this file
        // is for this definition; `api.save()`, or one from elsewhere, can be for any.
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT src.qname, src.file, e.provenance, dst.qname = ?2
                    AND ((src.file = ?1 AND e.confidence > 0.5) OR NOT EXISTS(
                         SELECT 1 FROM nodes o WHERE o.qname = ?2 AND o.file NOT IN ('', ?1)))
               FROM edges e
               JOIN nodes dst ON dst.id = e.dst
               JOIN nodes src ON src.id = e.src
              WHERE e.edge_type = 'CALLS' AND dst.qname IN (?2, ?3)
              ORDER BY src.file, src.qname, 4 DESC",
        )?;
        let rows = stmt.query_map([file, name, local_name(name)], row_to_hit)?;
        return collect(rows);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT src.qname, src.file, e.provenance, dst.qname = ?1
           FROM edges e
           JOIN nodes dst ON dst.id = e.dst
           JOIN nodes src ON src.id = e.src
          WHERE e.edge_type = 'CALLS'
            AND (dst.qname = ?1 OR dst.qname = ?2)
          ORDER BY src.file, src.qname, dst.qname = ?1 DESC",
    )?;
    collect(stmt.query_map([qname, local_name(qname)], row_to_hit)?)
}

/// The located definitions `symbol` names: the exact qname; else, for a partly
/// qualified name (`Ctrl::show`), the qnames ending in it; else every definition
/// with that local name. Ordered by (qname, file, line): row ids differ from one
/// index run to the next.
pub fn definitions(conn: &Connection, symbol: &str) -> Result<Vec<i64>> {
    let exact = ids(conn, "qname = ?1", symbol)?;
    if !exact.is_empty() {
        return Ok(exact);
    }
    if let Some((file, name)) = in_file(conn, symbol)? {
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM nodes WHERE file = ?1 AND qname = ?2 ORDER BY start_line",
        )?;
        let rows = stmt.query_map([file, name], |r| r.get(0))?;
        return Ok(rows.collect::<std::result::Result<_, _>>()?);
    }
    if in_wrong_file(conn, symbol)? {
        return Ok(Vec::new());
    }
    for (qualified, separator) in [("::", '\\'), (".", '.')] {
        if symbol.contains(qualified) {
            let partial = ids(conn, ENDS_WITH, &format!("{separator}{symbol}"))?;
            if !partial.is_empty() {
                return Ok(partial);
            }
        }
    }
    let local = local_name(symbol);
    let suffixes = ["::", ".", "\\"].map(|separator| format!("{separator}{local}"));
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM nodes
          WHERE file != '' AND (qname = ?1
             OR substr(qname, -length(?2)) = ?2
             OR substr(qname, -length(?3)) = ?3
             OR substr(qname, -length(?4)) = ?4)
          ORDER BY qname, file, start_line",
    )?;
    let [member, dotted, namespaced] = &suffixes;
    let rows = stmt.query_map([local, member, dotted, namespaced], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

// Not LIKE: `_` is a wildcard there, and common in symbol names.
const ENDS_WITH: &str = "substr(qname, -length(?1)) = ?1";

fn ids(conn: &Connection, condition: &str, value: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT id FROM nodes WHERE file != '' AND {condition} ORDER BY qname, file, start_line"
    ))?;
    let rows = stmt.query_map([value], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Callees of `symbol` — distinct targets of an outbound `CALLS` edge from its
/// [`definitions`]. Those defined in the repository come first, then by (file, qname).
pub fn callees(conn: &Connection, symbol: &str) -> Result<Vec<TraceHit>> {
    callees_from(conn, definitions(conn, symbol)?)
}

/// Definitions listed for one call that can be for any of them.
const SHARED_LISTED: i64 = 8;

fn callees_from(conn: &Connection, ids: Vec<i64>) -> Result<Vec<TraceHit>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT dst.qname, dst.file, e.provenance,
                dst.file != '' OR instr(dst.qname, '::') > 0 OR substr(dst.qname, 1, 1) = '\\',
                src.file != dst.file OR e.confidence < 1,
                src.file = dst.file AND e.confidence > 0.5
           FROM edges e JOIN nodes dst ON dst.id = e.dst JOIN nodes src ON src.id = e.src
          WHERE e.edge_type = 'CALLS' AND e.src = ?1",
    )?;
    let mut others = conn.prepare_cached(
        "SELECT DISTINCT file FROM nodes
          WHERE qname = ?1 AND file != '' AND file NOT LIKE '%.php' LIMIT ?2",
    )?;
    let mut hits = Vec::new();
    for id in ids {
        for row in stmt.query_map([id], |r| {
            Ok((row_to_hit(r)?, r.get::<_, bool>(4)?, r.get::<_, bool>(5)?))
        })? {
            // `own`: the caller writes `save()` where its file defines it. It can write
            // `api.save()` as well.
            let (mut hit, unsure, own) = row?;
            if hit.file.is_empty() || !unsure || !crate::graph::names_are_per_file(&hit.file) {
                hits.push(hit);
                continue;
            }
            let files: Vec<String> = others
                .query_map(rusqlite::params![hit.qname, SHARED_LISTED + 1], |r| {
                    r.get(0)
                })?
                .collect::<std::result::Result<_, _>>()?;
            if own {
                hits.push(hit.clone());
            }
            hit.exact = files.len() < 2;
            let too_many = files.len() as i64 > SHARED_LISTED;
            let its_own = std::mem::take(&mut hit.file);
            let files = files.into_iter().filter(|f| !own || *f != its_own);
            let files: Vec<String> = files.collect();
            if hit.exact && own {
                continue;
            }
            if hit.exact {
                hit.file = its_own;
                hits.push(hit);
            } else if too_many {
                // Any of too many to list: the name alone.
                hits.push(hit);
            } else {
                hits.extend(files.into_iter().map(|file| TraceHit {
                    file,
                    ..hit.clone()
                }));
            }
        }
    }
    hits.sort_by(|a, b| {
        let key = |h: &TraceHit| (h.file.is_empty(), h.file.clone(), h.qname.clone());
        key(a)
            .cmp(&key(b))
            .then_with(|| a.provenance.cmp(&b.provenance))
    });
    hits.dedup();
    Ok(hits)
}

/// The next hop of a longer walk. In a resolved graph a bare name reaches every
/// method called that, so only edges to `qname` itself are followed.
pub(crate) fn hop(
    conn: &Connection,
    qname: &str,
    direction: Direction,
    resolved: bool,
) -> Result<Vec<TraceHit>> {
    // `file::name` is followed whole: a call says no more than the bare name there.
    let scoped = in_file(conn, qname)?.is_some();
    if scoped || !(resolved && (qname.contains("::") || qname.starts_with('\\'))) {
        return match direction {
            Direction::Callers => callers_of(conn, qname),
            Direction::Callees => callees(conn, qname),
        };
    }
    let mut hits = match direction {
        Direction::Callers => callers_of(conn, qname)?,
        Direction::Callees => callees_from(conn, ids(conn, "qname = ?1", qname)?)?,
    };
    hits.retain(|h| h.exact);
    Ok(hits)
}

/// Which way to follow `CALLS` edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Callers,
    Callees,
}

/// A [`TraceHit`] and how many hops away it was first reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WalkHit {
    #[serde(flatten)]
    pub hit: TraceHit,
    pub depth: usize,
}

/// A bounded multi-hop trace.
#[derive(Debug, Clone, Serialize)]
pub struct Walk {
    pub hits: Vec<WalkHit>,
    /// True when `limit` stopped the walk before it was complete.
    pub truncated: bool,
}

/// Follow `CALLS` from `symbol` for up to `depth` hops, over edges at `floor` or
/// better, breadth first. Stops after `limit` hits: bare-name hubs fan out to a
/// large part of the graph.
pub fn walk(
    conn: &Connection,
    symbol: &str,
    direction: Direction,
    depth: usize,
    floor: Provenance,
    limit: usize,
) -> Result<Walk> {
    let resolved = calls_resolved(conn)?;
    let symbol = canonical(conn, symbol)?;
    let mut seen = std::collections::HashSet::from([symbol.clone()]);
    for id in ids(conn, "qname = ?1", &symbol)? {
        let file: String =
            conn.query_row("SELECT file FROM nodes WHERE id = ?1", [id], |r| r.get(0))?;
        seen.insert(identity(&symbol, &file));
    }
    let mut frontier = vec![(symbol, true)];
    let mut hits = Vec::new();
    for level in 1..=depth {
        let mut next = Vec::new();
        for (name, sure) in &frontier {
            let scoped = defined_per_file(conn, name)?;
            let found = match direction {
                Direction::Callers if level == 1 => callers_of(conn, name)?,
                Direction::Callees if level == 1 => callees(conn, name)?,
                _ => hop(conn, name, direction, resolved)?,
            };
            for mut hit in found {
                if !floor.admits(&hit.provenance) || !seen.insert(identity(&hit.qname, &hit.file)) {
                    continue;
                }
                if hits.len() == limit {
                    return Ok(Walk {
                        hits,
                        truncated: true,
                    });
                }
                if hit.exact || !resolved || scoped {
                    // What lies behind a possible call is no surer than the call.
                    hit.exact &= sure;
                    next.push((identity(&hit.qname, &hit.file), hit.exact));
                }
                hits.push(WalkHit { hit, depth: level });
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    Ok(Walk {
        hits,
        truncated: false,
    })
}

/// Shortest call path from `from` to `to` (by local-name matching over `CALLS`
/// at `floor` or better), as a list of qnames beginning with `from` and ending at a symbol whose local
/// name is `to`. BFS, bounded by `max_depth` hops. `None` if unreachable.
pub fn paths_between(
    conn: &Connection,
    from: &str,
    to: &str,
    max_depth: usize,
    floor: Provenance,
) -> Result<Option<Vec<String>>> {
    use std::collections::{HashSet, VecDeque};
    let resolved = calls_resolved(conn)?;
    let to = canonical(conn, to)?;
    let target = local_name(&to);
    let target_file = in_file(conn, &to)?;
    let exact_target = resolved && to.contains("::");
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(Vec<String>, String)> = VecDeque::new();
    let start = canonical(conn, from)?;
    queue.push_back((vec![start.clone()], start));
    // In a resolved graph two methods of one name are two steps, and `file::name` always is.
    let names_per_file = |qname: &str| qname.split_once("::").is_some_and(|(f, _)| f.contains('.'));
    let key = |qname: &str| match resolved {
        true => qname.to_string(),
        false if names_per_file(qname) => qname.to_string(),
        false => local_name(qname).to_string(),
    };
    seen.insert(key(from));

    while let Some((path, tip)) = queue.pop_front() {
        if path.len() > max_depth + 1 {
            continue;
        }
        for hit in hop(conn, &tip, Direction::Callees, resolved && path.len() > 1)? {
            if !floor.admits(&hit.provenance) {
                continue;
            }
            let tip = identity(&hit.qname, &hit.file);
            let found = if let Some((file, name)) = target_file
                && !hit.file.is_empty()
            {
                hit.file == file && hit.qname == name
            } else if exact_target && hit.exact {
                hit.qname == to
            } else {
                local_name(&hit.qname) == target
            };
            if found {
                let mut done = path.clone();
                done.push(hit.qname);
                return Ok(Some(done));
            }
            if seen.insert(key(&tip)) {
                let mut next = path.clone();
                next.push(hit.qname);
                queue.push_back((next, tip));
            }
        }
    }
    Ok(None)
}

/// A symbol's full one-hop neighbourhood — the `explain` primitive (borrowed
/// from Graphify's `explain <node>`): who calls it, what it calls, and the
/// provenance tag on every edge, so a reader knows what was resolved vs guessed.
#[derive(Debug, Clone, Serialize)]
pub struct Explanation {
    pub qname: String,
    pub file: String,
    /// Total one-hop degree (callers + callees).
    pub degree: usize,
    pub callers: Vec<TraceHit>,
    pub callees: Vec<TraceHit>,
}

/// Explain `symbol`: its callers and callees with per-edge provenance, plus its
/// degree. Resolves the symbol's defining file when it is an indexed node.
pub fn explain(conn: &Connection, symbol: &str) -> Result<Explanation> {
    let callers = callers(conn, symbol)?;
    let callees = callees(conn, symbol)?;
    let file: String = match definitions(conn, symbol)?.first() {
        Some(id) => conn.query_row("SELECT file FROM nodes WHERE id = ?1", [id], |r| r.get(0))?,
        None => String::new(),
    };
    Ok(Explanation {
        qname: symbol.to_string(),
        file,
        degree: callers.len() + callees.len(),
        callers,
        callees,
    })
}

/// A definition nothing in the graph calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Orphan {
    pub qname: String,
    pub file: String,
    pub label: String,
}

/// Functions and methods nothing calls, ordered by (file, qname).
///
/// A call site that names no class counts for every definition with that name, so
/// this errs towards leaving a dead method out. Tests, magic methods, program
/// entry points and `entry_points` (e.g. route handlers, by qname, `Class::method` or
/// bare name) are left out too, and so are the methods Laravel and Livewire call by
/// name ([`called_by_framework`]).
pub fn orphans(
    conn: &Connection,
    entry_points: &std::collections::HashSet<String>,
) -> Result<Vec<Orphan>> {
    let defined: std::collections::HashSet<String> = conn
        .prepare("SELECT qname FROM nodes WHERE file != ''")?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let called: std::collections::HashSet<String> = conn
        .prepare(
            "SELECT DISTINCT n.qname FROM edges e JOIN nodes n ON n.id = e.dst
              WHERE e.edge_type IN ('CALLS', 'HTTP_CALLS', 'ASYNC_CALLS', 'HANDLES')",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    // Placed on a class the repository does not define: it can be any of that name.
    let outside: std::collections::HashSet<String> = called
        .iter()
        .filter(|q| !defined.contains(*q))
        .map(|q| local_name(q).to_string())
        .collect();
    let mut stmt = conn.prepare(
        "SELECT qname, file, label FROM nodes
          WHERE file != '' AND label IN ('Method', 'Function') ORDER BY file, qname",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Orphan {
            qname: r.get(0)?,
            file: r.get(1)?,
            label: r.get(2)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        let o = row?;
        let local = local_name(&o.qname);
        let short = o.qname.rsplit('\\').next().unwrap_or(&o.qname);
        let is_entry = local.starts_with("__")
            || matches!(local, "main" | "init")
            || entry_points.contains(&o.qname)
            || entry_points.contains(short)
            || entry_points.contains(local)
            || crate::routes::looks_like_test_path(&o.file)
            || (o.label == "Method" && o.file.ends_with(".php") && called_by_framework(local));
        if !is_entry
            && !called.contains(&o.qname)
            && !called.contains(local)
            && !outside.contains(local)
        {
            out.push(o);
        }
    }
    Ok(out)
}

/// Methods Laravel and Livewire call by name on the classes they run.
#[rustfmt::skip]
const FRAMEWORK_METHODS: &[&str] = &[
    // Commands, jobs, listeners, middleware
    "handle", "terminate", "failed", "backoff", "retryUntil", "uniqueId", "uniqueFor",
    "middleware", "schedule", "subscribe", "shouldQueue", "viaQueue", "viaConnection",
    // Providers, models, scopes, observers
    "register", "boot", "booted", "booting", "casts", "prunable", "newFactory", "apply",
    "creating", "created", "updating", "updated", "saving", "saved", "deleting", "deleted",
    "restoring", "restored", "forceDeleting", "forceDeleted",
    // Form requests and validation rules
    "authorize", "rules", "messages", "attributes", "validationAttributes",
    "prepareForValidation", "passedValidation", "withValidator", "validate", "passes",
    // Mail, notifications, broadcasts, resources
    "envelope", "content", "attachments", "headers", "build", "via", "toMail", "toArray",
    "toDatabase", "toBroadcast", "broadcastOn", "broadcastAs", "broadcastWith",
    "broadcastWhen", "toResponse", "sendPasswordResetNotification",
    "sendEmailVerificationNotification", "routeNotificationForMail",
    // Migrations, factories, seeders
    "up", "down", "definition", "configure", "run",
    // Policies
    "before", "viewAny", "view", "create", "update", "delete", "restore", "forceDelete",
    // Livewire and components
    "mount", "render", "hydrate", "dehydrate", "paginationView", "queryString",
];

fn called_by_framework(method: &str) -> bool {
    // Livewire: `updatedSearch` when `$search` changes.
    let property_hook = ["updating", "updated", "hydrate", "dehydrate"]
        .iter()
        .filter_map(|prefix| method.strip_prefix(prefix))
        .any(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()));
    let accessor = (method.starts_with("get") || method.starts_with("set"))
        && (method.ends_with("Attribute") || method.ends_with("Property"));
    property_hook || accessor || FRAMEWORK_METHODS.contains(&method)
}

fn row_to_hit(r: &rusqlite::Row) -> rusqlite::Result<TraceHit> {
    Ok(TraceHit {
        qname: r.get(0)?,
        file: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        provenance: r.get(2)?,
        exact: r.get(3)?,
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

    fn graph(edges: &[(&str, &str, &str)], defined: &[&str]) -> crate::graph::Store {
        let store = crate::graph::Store::open_in_memory().unwrap();
        let conn = store.conn();
        let node = |q: &str| -> i64 {
            let file = if defined.contains(&q) { "a.php" } else { "" };
            conn.execute(
                "INSERT OR IGNORE INTO nodes(qname, label, file, start_line, end_line)
                 VALUES (?1, 'Method', ?2, 1, 1)",
                [q, file],
            )
            .unwrap();
            conn.query_row("SELECT id FROM nodes WHERE qname = ?1", [q], |r| r.get(0))
                .unwrap()
        };
        for (src, dst, provenance) in edges {
            let (s, d) = (node(src), node(dst));
            conn.execute(
                "INSERT INTO edges(src, dst, edge_type, provenance, confidence)
                 VALUES (?1, ?2, 'CALLS', ?3, 1.0)",
                rusqlite::params![s, d, provenance],
            )
            .unwrap();
        }
        store
    }

    fn names(hits: Vec<TraceHit>) -> Vec<String> {
        hits.into_iter().map(|h| h.qname).collect()
    }

    #[test]
    fn callees_do_not_mix_same_named_methods() {
        let g = graph(
            &[
                ("N\\A::run", "one", "syntactic"),
                ("N\\B::run", "two", "syntactic"),
                ("N\\B::getXid", "three", "syntactic"),
            ],
            &["N\\A::run", "N\\B::run", "N\\B::getXid"],
        );
        let of = |s| names(callees(g.conn(), s).unwrap());
        assert_eq!(of("N\\A::run"), ["one"]);
        assert_eq!(of("B::run"), ["two"]);
        assert_eq!(of("run"), ["one", "two"]);
        assert!(of("get_id").is_empty());
    }

    #[test]
    fn a_call_of_a_shared_name_leads_to_every_definition() {
        let dir = tempfile::tempdir().unwrap();
        for (file, body) in [
            (
                "a.py",
                "def notify():\n    pass\n\ndef process():\n    notify()\n",
            ),
            (
                "b.py",
                "def charge():\n    pass\n\ndef process():\n    charge()\n\ndef own():\n    process()\n",
            ),
            (
                "v.py",
                "from b import process\n\ndef checkout():\n    process()\n",
            ),
        ] {
            std::fs::write(dir.path().join(file), body).unwrap();
        }
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let conn = store.conn();
        let any = Provenance::Heuristic;
        let walk = walk(conn, "checkout", Direction::Callees, 2, any, 99).unwrap();
        let hits: Vec<_> = walk
            .hits
            .iter()
            .map(|h| (h.hit.file.as_str(), h.hit.qname.as_str(), h.hit.exact))
            .collect();
        assert_eq!(
            hits,
            [
                ("a.py", "process", false),
                ("b.py", "process", false),
                ("a.py", "notify", false),
                ("b.py", "charge", false),
            ]
        );
        let path = |from, to| paths_between(conn, from, to, 5, any).unwrap();
        assert_eq!(path("own", "b.py::process").unwrap(), ["own", "process"]);
        assert!(path("own", "a.py::process").is_none());
        assert!(path("own", "notify").is_none());
        assert_eq!(path("b.py::process", "b.py::charge").unwrap().len(), 2);
        assert_eq!(path("checkout", "charge").unwrap().len(), 3);
    }

    #[test]
    fn a_qualified_call_is_followed_out_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        for (file, body) in [
            (
                "api.ts",
                "export function post() {}\nexport function save() { post(); }\n",
            ),
            (
                "form.ts",
                "import * as api from './api';\nexport function check() {}\nexport function save() { check(); }\nexport function submit() { api.save(); }\nexport function own() { save(); }\n",
            ),
        ] {
            std::fs::write(dir.path().join(file), body).unwrap();
        }
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let conn = store.conn();
        let any = Provenance::Heuristic;
        let hits = |from| -> Vec<(String, bool)> {
            let walk = walk(conn, from, Direction::Callees, 2, any, 99).unwrap();
            let name = |h: &WalkHit| format!("{}::{}", h.hit.file, h.hit.qname);
            walk.hits.iter().map(|h| (name(h), h.hit.exact)).collect()
        };
        let all = [
            "api.ts::save",
            "form.ts::save",
            "api.ts::post",
            "form.ts::check",
        ];
        assert_eq!(hits("submit"), all.map(|n| (n.to_string(), false)));
        let own = ["form.ts::save", "form.ts::check"];
        assert_eq!(hits("own"), own.map(|n| (n.to_string(), true)));
        assert!(
            paths_between(conn, "submit", "post", 5, any)
                .unwrap()
                .is_some()
        );
        assert!(
            paths_between(conn, "own", "post", 5, any)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_function_can_call_its_own_and_another_of_one_name() {
        let dir = tempfile::tempdir().unwrap();
        for (file, body) in [
            (
                "plugin.py",
                "def load():\n    pass\n\ndef setup():\n    load()\n",
            ),
            (
                "cli.py",
                "import plugin\n\ndef setup():\n    pass\n\ndef main():\n    setup()\n    plugin.setup()\n",
            ),
        ] {
            std::fs::write(dir.path().join(file), body).unwrap();
        }
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let conn = store.conn();
        let hits = |hits: Vec<TraceHit>| -> Vec<(String, bool)> {
            hits.into_iter().map(|h| (h.file, h.exact)).collect()
        };
        let both = [
            ("cli.py".to_string(), true),
            ("plugin.py".to_string(), false),
        ];
        assert_eq!(hits(callees(conn, "main").unwrap()), both);
        for (symbol, sure) in [("cli.py::setup", true), ("plugin.py::setup", false)] {
            let found = hits(callers(conn, symbol).unwrap());
            assert_eq!(found, [("cli.py".to_string(), sure)]);
        }
        let path = paths_between(conn, "main", "load", 5, Provenance::Heuristic).unwrap();
        assert_eq!(path.unwrap(), ["main", "setup", "load"]);
    }

    #[test]
    fn a_name_too_many_files_define_is_listed_once() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..12 {
            let mut body = format!("def leaf{i}():\n    pass\n\ndef setup():\n    leaf{i}()\n");
            if i == 0 {
                body.push_str("\ndef main(m):\n    setup()\n    m.setup()\n");
            }
            std::fs::write(dir.path().join(format!("f{i:02}.py")), body).unwrap();
        }
        let mut store = crate::graph::Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let conn = store.conn();
        let hits = callees(conn, "main").unwrap();
        let hits: Vec<_> = hits.iter().map(|h| (h.file.as_str(), h.exact)).collect();
        assert_eq!(hits, [("f00.py", true), ("", false)]);
        let any = Provenance::Heuristic;
        let walk = walk(conn, "main", Direction::Callees, 2, any, 99).unwrap();
        assert_eq!(
            walk.hits
                .iter()
                .filter(|h| h.hit.qname.starts_with("leaf"))
                .count(),
            12
        );
    }

    #[test]
    fn walk_respects_depth_floor_and_limit() {
        let g = graph(
            &[("A::a", "B::b", "lsp"), ("B::b", "C::c", "syntactic")],
            &["A::a", "B::b", "C::c"],
        );
        let run = |depth, floor, limit| {
            let w = walk(g.conn(), "A::a", Direction::Callees, depth, floor, limit).unwrap();
            let hits: Vec<_> = w.hits.into_iter().map(|h| (h.hit.qname, h.depth)).collect();
            (hits, w.truncated)
        };
        let (b, c) = (("B::b".to_string(), 1), ("C::c".to_string(), 2));
        assert_eq!(run(1, Provenance::Heuristic, 9), (vec![b.clone()], false));
        assert_eq!(
            run(5, Provenance::Heuristic, 9),
            (vec![b.clone(), c], false)
        );
        assert_eq!(run(5, Provenance::Lsp, 9), (vec![b.clone()], false));
        assert_eq!(run(5, Provenance::Heuristic, 1), (vec![b], true));
    }

    #[test]
    fn orphans_skip_called_names_and_entry_points() {
        let defined = [
            "N\\A::run",
            "N\\A::used",
            "N\\A::dead",
            "N\\A::__construct",
            "N\\Ctrl::show",
            "N\\A::mount",
            "N\\A::updatedSearch",
            "N\\A::updatedness",
        ];
        let g = graph(
            &[
                ("N\\A::run", "used", "syntactic"),
                ("N\\A::dead", "x", "syntactic"),
                ("N\\A::__construct", "x", "syntactic"),
                ("N\\Ctrl::show", "run", "syntactic"),
                ("N\\A::used", "x", "syntactic"),
                ("N\\A::mount", "x", "syntactic"),
                ("N\\A::updatedSearch", "x", "syntactic"),
                ("N\\A::updatedness", "x", "syntactic"),
            ],
            &defined,
        );
        let routes = std::collections::HashSet::from(["Ctrl::show".to_string()]);
        let dead: Vec<_> = orphans(g.conn(), &routes)
            .unwrap()
            .into_iter()
            .map(|o| o.qname)
            .collect();
        assert_eq!(dead, ["N\\A::dead", "N\\A::updatedness"]);
    }
}
