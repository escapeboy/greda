//! Scoped, on-demand LSP resolution of a single symbol's one-hop neighbourhood —
//! the Phase-2 precision core (docs/ux-design.md, "Resolution is on-demand").
//!
//! This is **read-only** on the graph connection: it drives the language server
//! over just the symbol's neighbourhood (its own body calls + the bare-name call
//! sites inside each syntactic caller) and returns the type-exact edges it found.
//! It never writes. Two callers consume it:
//!
//!   * `greda resolve <sym>` (greda-cli) — *persists* the result: promotes the
//!     found edges to `lsp` and prunes the superseded bare-name guesses.
//!   * `greda_trace(resolve: true)` (greda-mcp) — returns it *ephemerally*, so the
//!     tool stays `readOnly` (the annotation Lattice classifies on) while still
//!     giving an agent type-exact callers/callees.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use greda_core::Result;
use greda_core::model::Provenance;
use greda_core::parse::{CallSite, Language, QueryExtractor};
use greda_core::trace;

use crate::{LspResolver, NodeRef, Resolver};

/// One resolved call edge — a source symbol to the class-qualified target the
/// language server resolved the call site to.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedEdge {
    pub src: String,
    pub dst: String,
    pub file: String,
}

/// The type-exact one-hop neighbourhood a scoped LSP pass produced — no database
/// write. The persisting CLI path and the ephemeral MCP path both build on this.
#[derive(Debug, Clone, Serialize)]
pub struct ScopedResolution {
    pub symbol: String,
    pub local: String,
    /// Whether a PHP language server was reachable. False → the pass is a no-op
    /// and the caller should prompt to install intelephense.
    pub lsp_available: bool,
    /// Distinct syntactic callers examined (after the `max_callers` cap).
    pub callers_examined: usize,
    /// Distinct syntactic callers before the cap — so the caller can say "60 of 298".
    pub callers_total: usize,
    /// Call sites the language server positively resolved at `lsp` tier.
    pub sites_resolved: usize,
    /// Confirmed caller edges (each caller → the target it really calls).
    pub caller_edges: Vec<ResolvedEdge>,
    /// The symbol's own body calls, resolved (only for a qualified method).
    pub callee_edges: Vec<ResolvedEdge>,
    /// Callers every one of whose `local`-named sites resolved — their bare-name
    /// edge is now redundant. Internal to the persist path; not serialised.
    #[serde(skip)]
    pub prunable_callers: Vec<String>,
}

impl ScopedResolution {
    /// Where the bare name actually resolved, most callers first — the
    /// disambiguation surfaced when one bare name stood in for several real
    /// methods (`make` → `Container::make`, `Hash::make`, …). Computed from
    /// `caller_edges`, so it needs no database read.
    ///
    /// `self.symbol` was QUALIFIED (contains `::`) means the caller asked about
    /// one specific method, not a bare-name disambiguation — `trace::callers`
    /// (which underlies `caller_edges`) matches by local name, so its candidate
    /// set can include callers of an unrelated `Class::method` that only shares
    /// the local name (a bare-name collision). Only an edge whose resolved
    /// `dst` is the exact symbol asked about is a confirmed caller in that
    /// case; a qualified query with zero such edges returns an empty list
    /// rather than surfacing those unrelated collisions. A bare-name query
    /// (no `::`) keeps the full disambiguation above unfiltered — that is the
    /// whole point of asking with a bare name.
    pub fn resolved_targets(&self) -> Vec<(String, usize)> {
        let qualified = self.symbol.contains("::");
        let mut by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for e in &self.caller_edges {
            if qualified && e.dst != self.symbol {
                continue;
            }
            by.entry(&e.dst).or_default().insert(&e.src);
        }
        let mut v: Vec<(String, usize)> = by
            .into_iter()
            .map(|(d, s)| (d.to_string(), s.len()))
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    }
}

/// Graph paths are untrusted: never read outside `root`.
fn read_in_repo(root: &Path, file: &str) -> Option<Vec<u8>> {
    std::fs::read(greda_core::registry::file_in_repo(root, file)?).ok()
}

/// Resolve `symbol`'s neighbourhood via the language server, **read-only** on
/// `conn` (no writes). `root` is the absolute repo root the resolver reads PHP
/// from. `max_callers` caps the caller fan-out (a hub has hundreds; the rest stay
/// unresolved for a later pass).
pub fn resolve_scoped(
    root: &Path,
    conn: &Connection,
    symbol: &str,
    max_callers: usize,
) -> Result<ScopedResolution> {
    let local = trace::local_name(symbol).to_string();
    let resolver = LspResolver::new(root.to_path_buf());
    let extractor = QueryExtractor::new(Language::Php);

    let mut caller_edges = Vec::new();
    let mut callee_edges = Vec::new();
    let mut sites_resolved = 0usize;

    // --- Callees: the calls the symbol itself makes. Only for a qualified method
    // — a bare name names no single body (resolving every `*::make` body would be
    // resolving framework internals nobody asked about). ---
    if symbol.contains("::") {
        for file in symbol_files(conn, symbol, &local)? {
            let Some(src) = read_in_repo(root, &file) else {
                continue;
            };
            for cs in extractor.call_sites_in(&src, &file) {
                if !qname_matches(&cs.enclosing_qname, symbol, &local) {
                    continue;
                }
                if let Some(dst) = resolve_site(&resolver, &cs, &file) {
                    callee_edges.push(ResolvedEdge {
                        src: cs.enclosing_qname.clone(),
                        dst,
                        file: file.clone(),
                    });
                    sites_resolved += 1;
                }
            }
        }
    }

    // --- Callers: verify who really calls the symbol. ---
    let candidates: Vec<trace::TraceHit> = trace::callers(conn, symbol)?
        .into_iter()
        .filter(|h| {
            (h.provenance == "syntactic" || h.provenance == "heuristic") && !h.file.is_empty()
        })
        .collect();
    let callers_total = candidates.len();
    let examined = &candidates[..callers_total.min(max_callers)];
    let callers_examined = examined.len();

    let mut prunable_callers = Vec::new();
    for h in examined {
        let Some(src) = read_in_repo(root, &h.file) else {
            continue;
        };
        let caller_local = trace::local_name(&h.qname).to_string();
        let sites: Vec<CallSite> = extractor
            .call_sites_in(&src, &h.file)
            .into_iter()
            .filter(|cs| {
                cs.name == local && qname_matches(&cs.enclosing_qname, &h.qname, &caller_local)
            })
            .collect();
        if sites.is_empty() {
            continue;
        }
        let mut resolved_here = 0usize;
        for cs in &sites {
            if let Some(dst) = resolve_site(&resolver, cs, &h.file) {
                caller_edges.push(ResolvedEdge {
                    src: h.qname.clone(),
                    dst,
                    file: h.file.clone(),
                });
                sites_resolved += 1;
                resolved_here += 1;
            }
        }
        // Only mark the bare-name guess prunable when every call to that name in
        // this caller resolved — a silent site might still be a real call we
        // can't see.
        if resolved_here == sites.len() {
            prunable_callers.push(h.qname.clone());
        }
    }

    let lsp_available = sites_resolved > 0 || intelephense_on_path();

    Ok(ScopedResolution {
        symbol: symbol.to_string(),
        local,
        lsp_available,
        callers_examined,
        callers_total,
        sites_resolved,
        caller_edges,
        callee_edges,
        prunable_callers,
    })
}

/// Files that define `symbol` (exact qname or by local-name suffix), excluding
/// located-nowhere stubs.
pub fn symbol_files(conn: &Connection, symbol: &str, local: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT file FROM nodes
          WHERE (qname = ?1 OR qname LIKE '%::' || ?2) AND file != ''",
    )?;
    let files = stmt
        .query_map(rusqlite::params![symbol, local], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(files)
}

/// `enclosing == symbol`, or `enclosing` is a class-qualified form ending in
/// `::local` — matches both a full qname and the bare-name case.
fn qname_matches(enclosing: &str, symbol: &str, local: &str) -> bool {
    enclosing == symbol || enclosing.ends_with(&format!("::{local}"))
}

/// Resolve one call site to its class-qualified target, if the language server
/// answers at `lsp` tier (the heuristic textual fallback is not a resolution).
fn resolve_site(resolver: &LspResolver, cs: &CallSite, file: &str) -> Option<String> {
    let node = NodeRef {
        id: 0,
        qname: cs.enclosing_qname.clone(),
        file: file.to_string(),
        start_line: cs.line,
        start_col: cs.col,
        content_hash: None,
    };
    resolver
        .resolve(&node)
        .into_iter()
        .find(|e| e.provenance == Provenance::Lsp)
        .map(|e| e.dst_qname)
}

/// Whether an `intelephense` executable is on `PATH` — an honest up-front signal
/// so a caller can distinguish "resolved nothing" from "no server installed".
pub fn intelephense_on_path() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path)
        .any(|dir| dir.join("intelephense").is_file() || dir.join("intelephense.cmd").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qname_matches_full_and_bare() {
        assert!(qname_matches("App\\Foo::make", "App\\Foo::make", "make"));
        assert!(qname_matches(
            "Illuminate\\Container\\Container::make",
            "make",
            "make"
        ));
        assert!(!qname_matches("App\\Foo::makeWith", "make", "make"));
        assert!(!qname_matches("make", "App\\Foo::make", "make"));
    }

    #[test]
    fn resolved_targets_groups_callers_by_target() {
        let res = ScopedResolution {
            symbol: "make".into(),
            local: "make".into(),
            lsp_available: true,
            callers_examined: 3,
            callers_total: 3,
            sites_resolved: 3,
            caller_edges: vec![
                ResolvedEdge {
                    src: "A::run".into(),
                    dst: "Container::make".into(),
                    file: "a.php".into(),
                },
                ResolvedEdge {
                    src: "B::run".into(),
                    dst: "Container::make".into(),
                    file: "b.php".into(),
                },
                ResolvedEdge {
                    src: "C::run".into(),
                    dst: "View::make".into(),
                    file: "c.php".into(),
                },
            ],
            callee_edges: vec![],
            prunable_callers: vec![],
        };
        let targets = res.resolved_targets();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0], ("Container::make".into(), 2)); // most callers first
        assert_eq!(targets[1], ("View::make".into(), 1));
    }

    #[test]
    fn resolved_targets_excludes_unrelated_collisions_for_qualified_symbol() {
        // Query was for the QUALIFIED `Container::make` — `caller_edges` still
        // holds an edge to `View::make` because `trace::callers` candidates are
        // matched by bare local name ("make"), a collision unrelated to the
        // symbol actually asked about. resolved_targets() must not surface it.
        let res = ScopedResolution {
            symbol: "Container::make".into(),
            local: "make".into(),
            lsp_available: true,
            callers_examined: 3,
            callers_total: 3,
            sites_resolved: 3,
            caller_edges: vec![
                ResolvedEdge {
                    src: "A::run".into(),
                    dst: "Container::make".into(),
                    file: "a.php".into(),
                },
                ResolvedEdge {
                    src: "B::run".into(),
                    dst: "Container::make".into(),
                    file: "b.php".into(),
                },
                ResolvedEdge {
                    src: "C::run".into(),
                    dst: "View::make".into(),
                    file: "c.php".into(),
                },
            ],
            callee_edges: vec![],
            prunable_callers: vec![],
        };
        let targets = res.resolved_targets();
        assert_eq!(targets, vec![("Container::make".into(), 2)]);
    }

    #[test]
    fn resolved_targets_empty_when_no_caller_resolves_to_the_qualified_symbol() {
        // Every candidate caller resolved to a DIFFERENT class's `make` — none
        // is really a caller of the qualified symbol asked about, so the
        // disambiguation list must come back empty, not a false positive.
        let res = ScopedResolution {
            symbol: "Container::make".into(),
            local: "make".into(),
            lsp_available: true,
            callers_examined: 1,
            callers_total: 1,
            sites_resolved: 1,
            caller_edges: vec![ResolvedEdge {
                src: "C::run".into(),
                dst: "View::make".into(),
                file: "c.php".into(),
            }],
            callee_edges: vec![],
            prunable_callers: vec![],
        };
        assert!(res.resolved_targets().is_empty());
    }
}
