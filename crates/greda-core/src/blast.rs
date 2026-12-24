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

use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::graph::Store;
use crate::index;
use crate::model::Provenance;

/// One changed symbol's blast radius.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SymbolImpact {
    pub qname: String,
    pub file: String,
    /// Distinct callers (inbound `CALLS`, any provenance).
    pub inbound_calls: u64,
    /// Distinct test symbols reaching this one via a `TESTS` edge, sorted.
    pub covering_tests: Vec<String>,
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
            changed_files.extend(committed.iter().map(|c| c.location().to_string()));
            changed_files.sort();
            changed_files.dedup();
            Some(base)
        }
    };
    changed_files.retain(|f| index::is_indexed_path(f));

    let mut changed_ranges: Vec<(String, u32, u32)> = Vec::new();
    for file in &changed_files {
        // Bring the graph up to date with the working tree BEFORE mapping line
        // ranges to symbols, so `start_line`/`end_line` match the diff's
        // "after" side (this is also exactly the S6 incremental reparse path).
        index::reindex_file(root, file, store)?;
        for (lo, hi) in changed_line_ranges(root, base.as_ref(), file)? {
            changed_ranges.push((file.clone(), lo, hi));
        }
    }

    let symbols = symbols_touching(store.conn(), &changed_ranges)?;
    let mut changed_symbols = Vec::with_capacity(symbols.len());
    for (qname, file) in symbols {
        // The syntactic-tier `CALLS`/`TESTS` edges the extractor emits are keyed
        // by the BARE call-site name (`queries/php.scm`'s `member_call_expression`
        // / `scoped_call_expression` captures only the method name, never the
        // receiver) — resolving `$obj->method()` to its qualified definition is
        // the S4 LSP lane's job, not this syntactic pass's. `blast_radius`
        // therefore looks up inbound edges by the changed symbol's own local
        // name (the part after the last `::`), matching how those edges are
        // actually keyed today. This can over-count if two classes share a
        // method name — an honest limitation of the current tier, not hidden.
        let local = local_name(&qname);
        // Resolved (`facade` / `lsp`) edges carry the full qname instead, so both
        // spellings count.
        let inbound_calls = inbound(store.conn(), &qname, local, "CALLS", floor)?.len() as u64;
        let mut covering_tests =
            inbound(store.conn(), &qname, local, "TESTS", Provenance::Heuristic)?;
        covering_tests.sort();
        changed_symbols.push(SymbolImpact {
            qname,
            file,
            inbound_calls,
            covering_tests,
        });
    }
    changed_symbols.sort_by(|a, b| a.qname.cmp(&b.qname));

    let sentence = sentence_for(&changed_symbols);
    Ok(BlastRadius {
        changed_symbols,
        sentence,
    })
}

/// Repo-relative paths of tracked files with uncommitted content modifications
/// (working tree vs the index, which — absent a staged-but-uncommitted change —
/// is working tree vs `HEAD`). Additions/deletions/renames are out of scope for
/// v1: `blast_radius` answers "what does this EDIT put at risk", and a changed
/// existing symbol is the dominant case that primitive exists for.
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
        if let gix::status::Item::IndexWorktree(gix::status::index_worktree::Item::Modification {
            rela_path,
            ..
        }) = item
        {
            files.push(rela_path.to_string());
        }
    }
    Ok(files)
}

/// The changed (1-indexed, inclusive) line ranges in `rel_file`'s CURRENT
/// (working-tree) content, relative to its blob in the `base` tree. A pure-removal hunk
/// (nothing left in the current file) is skipped — there is no "after" home to
/// attribute it to; the surrounding symbol's other hunks (if any) still count.
fn changed_line_ranges(
    root: &Path,
    base: Option<&gix::Tree<'_>>,
    rel_file: &str,
) -> Result<Vec<(u32, u32)>> {
    let after = crate::registry::file_in_repo(root, rel_file)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let before = blob_text(base, rel_file)?.unwrap_or_default();

    let input = gix::diff::blob::InternedInput::new(before.as_str(), after.as_str());
    let diff = gix::diff::blob::Diff::compute(gix::diff::blob::Algorithm::Histogram, &input);

    Ok(diff
        .hunks()
        .filter(|h| !h.after.is_empty())
        .map(|h| (h.after.start + 1, h.after.end))
        .collect())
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

/// The single most specific definition (`Function`/`Method`/`Class`-like) whose
/// span overlaps each of `ranges` — the innermost enclosing symbol (smallest
/// span), not every enclosing one, so an edit inside a method reports that
/// method, not also the class around it. Deduplicated by qname.
fn symbols_touching(
    conn: &Connection,
    ranges: &[(String, u32, u32)],
) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stmt = conn.prepare(
        "SELECT qname FROM nodes
         WHERE file = ?1 AND label IN ('Function', 'Method', 'Class')
           AND NOT (end_line < ?2 OR start_line > ?3)
         ORDER BY (end_line - start_line) ASC
         LIMIT 1",
    )?;
    for (file, lo, hi) in ranges {
        let qnames: Vec<String> = stmt
            .query_map(rusqlite::params![file, lo, hi], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        for qname in qnames {
            if seen.insert(qname.clone()) {
                out.push((qname, file.clone()));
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

/// Qualified names of the distinct symbols reaching `qname` (or its bare `local`
/// name) via an inbound edge of `edge_type` at `floor` or better.
fn inbound(
    conn: &Connection,
    qname: &str,
    local: &str,
    edge_type: &str,
    floor: Provenance,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT e.src, src.qname, e.provenance FROM edges e
         JOIN nodes dst ON dst.id = e.dst
         JOIN nodes src ON src.id = e.src
         WHERE dst.qname IN (?1, ?2) AND e.edge_type = ?3",
    )?;
    let rows = stmt.query_map(rusqlite::params![qname, local, edge_type], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut seen = std::collections::BTreeMap::new();
    for row in rows {
        let (id, name, provenance) = row?;
        if floor.admits(&provenance) {
            seen.insert(id, name);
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
    let uncovered: Vec<&SymbolImpact> = symbols.iter().filter(|s| !s.is_covered()).collect();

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

    if uncovered.is_empty() {
        if total > 0 {
            sentence.push_str(" All changed symbols have test coverage.");
        }
    } else {
        for s in &uncovered {
            sentence.push_str(&format!(
                " `{}` has no coverage at all and {} inbound call site{}.",
                s.qname,
                s.inbound_calls,
                if s.inbound_calls == 1 { "" } else { "s" },
            ));
        }
    }

    sentence
}

#[cfg(test)]
mod tests;
