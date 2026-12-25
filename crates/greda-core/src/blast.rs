//! `blast_radius` — build-plan S6, "the FleetQ approval-gate primitive."
//!
//! `gix` (pure Rust, never libgit2) diffs the working tree against `HEAD` for
//! every currently-modified tracked file, maps the changed line ranges onto the
//! symbols they fall inside, then reports inbound `CALLS` edges intersected
//! with `TESTS` edges for each changed symbol. Each changed file is
//! incrementally re-indexed first (via [`crate::index::reindex_file`]) so the
//! symbol table reflects the working tree, not the last full index — the diff's
//! "after" line numbers then line up with the graph's `start_line`/`end_line`.
//!
//! Must be able to produce this sentence shape (build-plan S6, verbatim):
//! *"3 symbols changed. 2 are covered by 6 tests. `X` has no coverage at all
//! and 14 inbound call sites."*

use crate::usages::Definition;
use std::collections::HashMap;
use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::graph::Store;
use crate::index;
use crate::model::Provenance;

/// One changed symbol's blast radius.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SymbolImpact {
    pub qname: String,
    pub file: String,
    /// Distinct callers (inbound `CALLS`, any provenance). For a PHP class: whatever
    /// outside it uses it or one of its members.
    pub inbound_calls: u64,
    /// Further callers of a method with this name, on an object of unknown class.
    #[serde(skip_serializing_if = "is_zero")]
    pub possible_calls: u64,
    /// Lines in Blade views that name it.
    #[serde(skip_serializing_if = "is_zero")]
    pub template_uses: u64,
    /// Distinct test symbols reaching this one via a `TESTS` edge, sorted.
    pub covering_tests: Vec<String>,
    /// Tests that call something of this name, which may be another definition.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub possible_tests: Vec<String>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A definition the change took away, and what may still call it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Removed {
    pub qname: String,
    pub file: String,
    /// Calls of this name that reach nothing the repository defines; at most
    /// [`crate::usages::UNPLACED_LISTED`].
    pub still_called_from: Vec<crate::usages::Caller>,
    pub callers_total: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub template_uses: u64,
}

impl SymbolImpact {
    pub fn is_covered(&self) -> bool {
        !self.covering_tests.is_empty()
    }
}

/// The full report for one `blast_radius` run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BlastRadius {
    pub changed_symbols: Vec<SymbolImpact>,
    /// Removed or renamed definitions that something may still call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Removed>,
    pub sentence: String,
}

/// Compute `blast_radius` for the working-tree diff of the git repo at `root`,
/// against the project graph in `store`.
pub fn compute(root: &Path, store: &mut Store) -> Result<BlastRadius> {
    compute_since(root, store, None, Provenance::Heuristic)
}

/// [`compute`] against any git revision (`None` = `HEAD`), counting only edges at
/// `floor` or better.
pub fn compute_since(
    root: &Path,
    store: &mut Store,
    since: Option<&str>,
    floor: Provenance,
) -> Result<BlastRadius> {
    compute_with(root, store, since, floor, |_, _| Ok(()))
}

/// [`compute_since`], with a further pass over the files whose graph was out of date
/// ([`index::refresh_with`]).
pub fn compute_with(
    root: &Path,
    store: &mut Store,
    since: Option<&str>,
    floor: Provenance,
    pass: impl FnOnce(&mut Store, &[String]) -> Result<()>,
) -> Result<BlastRadius> {
    let git = |e: &dyn std::fmt::Display| Error::Git(e.to_string());
    let repo = gix::open(root).map_err(|e| git(&e))?;

    let mut changed_files = changed_tracked_files(&repo)?;
    let base = match since {
        None => repo.head_tree().ok(),
        Some(rev) => {
            let base = repo
                .rev_parse_single(rev)
                .map_err(|e| git(&e))?
                .object()
                .map_err(|e| git(&e))?
                .peel_to_tree()
                .map_err(|e| git(&e))?;
            let head = repo.head_tree().map_err(|e| git(&e))?;
            let committed = repo
                .diff_tree_to_tree(Some(&base), Some(&head), None)
                .map_err(|e| git(&e))?;
            for change in &committed {
                if let gix::diff::tree_with_rewrites::Change::Rewrite {
                    source_location, ..
                } = change
                {
                    changed_files.push(source_location.to_string());
                }
                changed_files.push(change.location().to_string());
            }
            changed_files.sort();
            changed_files.dedup();
            Some(base)
        }
    };
    changed_files.retain(|f| index::is_indexed_path(f));

    // Bring the graph up to date with the working tree BEFORE mapping line ranges to
    // symbols, so `start_line`/`end_line` match the diff's "after" side.
    if index::stale_files(root, store)?.is_some() {
        index::refresh_with(root, store, pass)?;
    } else {
        index::reindex_files(root, &changed_files, store)?;
        pass(store, &changed_files)?;
    }
    let mut changed_ranges: Vec<(String, u32, u32)> = Vec::new();
    let mut gone: Vec<(String, String)> = Vec::new();
    for file in &changed_files {
        let before = blob_text(base.as_ref(), file)?.unwrap_or_default();
        let after = crate::registry::file_in_repo(root, file)
            .and_then(|p| std::fs::read(p).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        for (lo, hi) in changed_line_ranges(&before, &after) {
            changed_ranges.push((file.clone(), lo, hi));
        }
        let left = index::defined_in(&after, file);
        let mut lost: Vec<String> = index::defined_in(&before, file)
            .into_iter()
            .filter(|qname| !left.contains(qname))
            .collect();
        lost.sort();
        gone.extend(lost.into_iter().map(|qname| (qname, file.clone())));
    }

    let symbols = symbols_touching(store.conn(), &changed_ranges)?;
    let resolved = crate::trace::calls_resolved(store.conn())?;
    let templates = crate::usages::Templates::read(root);
    let mut lines = crate::usages::Files::new(root);
    let mut by_name = HashMap::new();
    let mut changed_symbols = Vec::with_capacity(symbols.len());
    for (qname, file) in symbols {
        // A call that names no class is keyed by the bare method name. In a resolved
        // graph those are calls nobody could place, so they are counted apart;
        // otherwise they are all there is.
        let local = local_name(&qname);
        let mut apart = resolved && qname.contains("::");
        let mut tests_apart = apart;
        let mut calls = inbound(store.conn(), &qname, local, "CALLS", floor)?;
        let mut tests = inbound(store.conn(), &qname, local, "TESTS", Provenance::Heuristic)?;
        if crate::graph::names_are_per_file(&file) {
            if by_name.is_empty() {
                by_name = definitions_by_name(store.conn())?;
            }
            let mut all = by_name.get(local).cloned().unwrap_or_default();
            for d in &mut all {
                d.method |= lines.is_go_method(&d.file, local);
            }
            let target = Definition {
                file: file.clone(),
                qname: qname.clone(),
                method: qname != local || lines.is_go_method(&file, local),
            };
            apart = all.len() > 1;
            tests_apart = true;
            // A test has to be for this very definition even where the name is the only one
            // here: `json.dumps()` is a call of the library.
            let shared = calls.iter_mut().filter(|_| apart);
            for c in shared.chain(&mut tests) {
                // An edge to `Order.total` itself comes from a language server.
                if c.exact && qname != local {
                    continue;
                }
                if target.method {
                    c.exact = false;
                    continue;
                }
                let call =
                    lines.written(store.conn(), &c.qname, &c.file, local, c.plain, c.qualified)?;
                c.exact = lines.means(&c.file, &call, &target, &all);
            }
        }
        let (inbound_calls, possible_calls) = count(&calls, apart);
        let (covering, possible): (Vec<Inbound>, Vec<Inbound>) =
            tests.into_iter().partition(|c| c.exact || !tests_apart);
        let names = |tests: Vec<Inbound>| {
            let mut names: Vec<String> = tests.into_iter().map(|c| c.qname).collect();
            names.sort();
            names
        };
        let template_uses = template_uses(&templates, &qname);
        changed_symbols.push(SymbolImpact {
            qname,
            file,
            inbound_calls,
            possible_calls,
            template_uses,
            covering_tests: names(covering),
            possible_tests: names(possible),
        });
    }
    changed_symbols.sort_by(|a, b| a.qname.cmp(&b.qname));

    let mut removed = Vec::new();
    for (qname, file) in gone {
        // Moved to another file: nothing is missing.
        if located(store.conn(), &qname)? {
            continue;
        }
        let (still_called_from, callers_total) =
            crate::usages::unplaced(store.conn(), &mut lines, &qname)?;
        let template_uses = template_uses(&templates, &qname);
        if !still_called_from.is_empty() || template_uses > 0 {
            removed.push(Removed {
                qname,
                file,
                still_called_from,
                callers_total,
                template_uses,
            });
        }
    }

    let mut sentence = sentence_for(&changed_symbols);
    for r in &removed {
        sentence.push_str(&format!(
            " `{}` is gone, but {} caller{} and {} template line{} may still use it.",
            r.qname,
            r.callers_total,
            plural(r.callers_total),
            r.template_uses,
            plural(r.template_uses as usize),
        ));
    }
    Ok(BlastRadius {
        changed_symbols,
        removed,
        sentence,
    })
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn count(callers: &[Inbound], apart: bool) -> (u64, u64) {
    let exact = callers.iter().filter(|c| c.exact || !apart).count();
    (exact as u64, (callers.len() - exact) as u64)
}

fn template_uses(templates: &crate::usages::Templates, qname: &str) -> u64 {
    match qname.rsplit_once("::") {
        Some((_, method)) => templates.uses(method).len() as u64,
        None => templates.uses_class(qname).len() as u64,
    }
}

fn located(conn: &Connection, qname: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM nodes WHERE qname = ?1 AND file != '')",
        [qname],
        |r| r.get(0),
    )?)
}

/// Repo-relative paths of tracked files with uncommitted content modifications
/// (staged or not). Untracked files are left out: nothing depends on them yet.
fn changed_tracked_files(repo: &gix::Repository) -> Result<Vec<String>> {
    let mut files = Vec::new();
    let platform = repo
        .status(gix::progress::Discard)
        .map_err(|e| Error::Git(e.to_string()))?
        .untracked_files(gix::status::UntrackedFiles::None);
    let iter = platform
        .into_iter(None)
        .map_err(|e| Error::Git(e.to_string()))?;
    for item in iter {
        let item = item.map_err(|e| Error::Git(e.to_string()))?;
        match item {
            gix::status::Item::IndexWorktree(gix::status::index_worktree::Item::Modification {
                rela_path,
                ..
            }) => files.push(rela_path.to_string()),
            gix::status::Item::TreeIndex(change) => {
                if let gix::diff::index::ChangeRef::Rewrite {
                    source_location, ..
                } = &change
                {
                    files.push(source_location.to_string());
                }
                files.push(change.location().to_string());
            }
            _ => {}
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// The changed (1-indexed, inclusive) line ranges of `after`. Where lines were only
/// removed, that is the pair of lines around the gap, which lies inside a symbol if the
/// removed lines did.
fn changed_line_ranges(before: &str, after: &str) -> Vec<(u32, u32)> {
    let input = gix::diff::blob::InternedInput::new(before, after);
    let diff = gix::diff::blob::Diff::compute(gix::diff::blob::Algorithm::Histogram, &input);
    diff.hunks()
        .map(|h| match h.after.is_empty() {
            false => (h.after.start + 1, h.after.end),
            true => (h.after.start, h.after.start + 1),
        })
        .collect()
}

/// `rel_file`'s content in `base`, or `None` if it doesn't exist there (a new
/// file) or there is no base tree (`HEAD` is unborn).
fn blob_text(base: Option<&gix::Tree<'_>>, rel_file: &str) -> Result<Option<String>> {
    let Some(tree) = base else {
        return Ok(None);
    };
    let Some(entry) = tree
        .lookup_entry_by_path(rel_file)
        .map_err(|e| Error::Git(e.to_string()))?
    else {
        return Ok(None);
    };
    let obj = entry.object().map_err(|e| Error::Git(e.to_string()))?;
    Ok(Some(String::from_utf8_lossy(&obj.data).into_owned()))
}

/// The most specific definitions (`Function`/`Method`/`Class`-like) each of `ranges`
/// touches. An edit inside a method reports that method, not also the class around it;
/// one that spans several methods reports them all. Deduplicated by qname.
fn symbols_touching(
    conn: &Connection,
    ranges: &[(String, u32, u32)],
) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stmt = conn.prepare(
        "SELECT qname, start_line, end_line FROM nodes
         WHERE file = ?1 AND label IN ('Function', 'Method', 'Class', 'Enum')
           AND NOT (end_line < ?2 OR start_line > ?3)
         ORDER BY (end_line - start_line) ASC",
    )?;
    for (file, lo, hi) in ranges {
        let found: Vec<(String, u32, u32)> = stmt
            .query_map(rusqlite::params![file, lo, hi], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<std::result::Result<_, _>>()?;
        for (i, (qname, start, end)) in found.iter().enumerate() {
            // It holds a smaller definition that is already reported.
            let outer = found[..i].iter().any(|(_, s, e)| start <= s && e <= end);
            let place = match crate::graph::names_are_per_file(file) {
                true => file.as_str(),
                false => "",
            };
            if !outer && seen.insert((qname.clone(), place)) {
                out.push((qname.clone(), file.clone()));
            }
        }
    }
    Ok(out)
}

/// The bare call-site name for a qualified symbol: the part after the last
/// `::` (PHP method) or `.` (dotted-language method), or the whole name for a
/// free function. Matches how `queries/php.scm`'s call captures key `CALLS`
/// edges today (see the call site in [`compute`]).
fn local_name(qname: &str) -> &str {
    qname
        .rsplit("::")
        .next()
        .map(|s| s.rsplit('.').next().unwrap_or(s))
        .unwrap_or(qname)
}

/// The definitions outside PHP, by the bare name a call says.
fn definitions_by_name(conn: &Connection) -> Result<HashMap<String, Vec<Definition>>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT qname, file FROM nodes
          WHERE file NOT IN ('', qname) AND file NOT LIKE '%.php' ORDER BY file, qname",
    )?;
    let mut out: HashMap<String, Vec<Definition>> = HashMap::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))? {
        let (qname, file) = row?;
        let name = local_name(&qname).to_string();
        let method = qname.contains('.');
        let definition = Definition {
            file,
            qname,
            method,
        };
        out.entry(name).or_default().push(definition);
    }
    Ok(out)
}

struct Inbound {
    qname: String,
    file: String,
    /// The edge goes to the full name, not to the bare one.
    exact: bool,
    /// Written `name()`.
    plain: bool,
    /// Written `other.name()`.
    qualified: bool,
}

/// The distinct symbols reaching `qname` (or its bare `local` name) via an inbound edge
/// of `edge_type` at `floor` or better.
fn inbound(
    conn: &Connection,
    qname: &str,
    local: &str,
    edge_type: &str,
    floor: Provenance,
) -> Result<Vec<Inbound>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT e.src, src.qname, e.provenance, dst.qname != ?2 OR ?1 = ?2, src.file,
                e.confidence > 0.5, e.confidence < 1 FROM edges e
         JOIN nodes dst ON dst.id = e.dst
         JOIN nodes src ON src.id = e.src
         WHERE e.edge_type = ?3 AND (dst.qname IN (?1, ?2)
            -- The members of a class; `;` follows `:`.
            OR (dst.qname > ?1 || '::' AND dst.qname < ?1 || ':;'
                AND NOT (src.qname > ?1 || '::' AND src.qname < ?1 || ':;')))",
    )?;
    let rows = stmt.query_map(rusqlite::params![qname, local, edge_type], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(2)?,
            Inbound {
                qname: r.get(1)?,
                exact: r.get(3)?,
                file: r.get(4)?,
                plain: r.get(5)?,
                qualified: r.get(6)?,
            },
        ))
    })?;
    let mut seen = std::collections::BTreeMap::<i64, Inbound>::new();
    for row in rows {
        let (id, provenance, caller) = row?;
        if floor.admits(&provenance) {
            let (exact, plain, qualified) = (caller.exact, caller.plain, caller.qualified);
            let known = seen.entry(id).or_insert(caller);
            known.exact |= exact;
            known.plain |= plain;
            known.qualified |= qualified;
        }
    }
    Ok(seen.into_values().collect())
}

/// Build the FleetQ approval-gate sentence (build-plan S6, exact shape):
/// *"3 symbols changed. 2 are covered by 6 tests. `X` has no coverage at all
/// and 14 inbound call sites."*
fn sentence_for(symbols: &[SymbolImpact]) -> String {
    let total = symbols.len();
    let covered: Vec<&SymbolImpact> = symbols.iter().filter(|s| s.is_covered()).collect();
    let (tests, uncovered): (Vec<&SymbolImpact>, Vec<&SymbolImpact>) = symbols
        .iter()
        .filter(|s| !s.is_covered())
        .partition(|s| crate::routes::looks_like_test_path(&s.file));

    let distinct_tests: std::collections::BTreeSet<&str> = covered
        .iter()
        .flat_map(|s| s.covering_tests.iter().map(String::as_str))
        .collect();

    let mut sentence = format!(
        "{total} symbol{s} changed. {covered_n} {are} covered by {test_n} test{test_s}.",
        s = if total == 1 { "" } else { "s" },
        covered_n = covered.len(),
        are = if covered.len() == 1 { "is" } else { "are" },
        test_n = distinct_tests.len(),
        test_s = if distinct_tests.len() == 1 { "" } else { "s" },
    );

    match tests.len() {
        0 => {}
        1 => sentence.push_str(" 1 is test code."),
        n => sentence.push_str(&format!(" {n} are test code.")),
    }
    if uncovered.is_empty() {
        if !covered.is_empty() && tests.is_empty() {
            sentence.push_str(" All changed symbols have test coverage.");
        }
    } else {
        for s in &uncovered {
            sentence.push_str(&format!(
                " `{}` {} {} inbound call site{}{}.",
                s.qname,
                match s.possible_tests.len() {
                    0 => "has no coverage at all and".to_string(),
                    1 => "may be covered by 1 test, which calls that name, and has".to_string(),
                    n => format!("may be covered by {n} tests, which call that name, and has"),
                },
                s.inbound_calls,
                if s.inbound_calls == 1 { "" } else { "s" },
                match s.possible_calls {
                    0 => String::new(),
                    n => format!(" ({n} more possible)"),
                },
            ));
        }
    }

    sentence
}

#[cfg(test)]
mod tests;
