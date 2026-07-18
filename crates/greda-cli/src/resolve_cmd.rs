//! `greda index --resolve` — the opt-in LSP promotion pass.
//!
//! The syntactic extractor keys every `CALLS` edge by the invoked method's bare
//! local name (`->save()` names no class). This pass re-walks the repo's PHP call
//! sites, asks **intelephense** what each one resolves to at its exact cursor, and
//! writes a class-resolved `CALLS` edge at `provenance = lsp` alongside the
//! syntactic one — so `trace`/`blast_radius` can key on a precise qname
//! (`App\Models\Invoice::save`) and `min_provenance: lsp` excludes textual guesses.
//!
//! It is **opt-in and slow**: one LSP request per call site, so a large repo is
//! minutes of intelephense. That is why resolution is not inline in `greda index`.
//! Requires `intelephense` on PATH (degrades to "0 promoted" with a note if absent).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use greda_core::graph::{GraphWriter, Store};
use greda_core::model::{EdgeRecord, EdgeType, GraphOp, Provenance};
use greda_core::parse::{CallSite, Language, QueryExtractor};
use greda_core::trace;
use greda_semantics::{LspResolver, NodeRef, Resolver};
use rusqlite::{Connection, params};

const SKIP: &[&str] = &[".git", "node_modules", "vendor", "target", ".greda"];

/// Promote syntactic `CALLS` edges in `db` to `lsp` provenance by resolving each
/// PHP call site under `root` via intelephense. Returns the number promoted.
pub fn run(root: &Path, db: &Path) -> Result<usize> {
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
    let files = walk_php(root);
    eprintln!(
        "greda resolve: driving intelephense over {} PHP files (opt-in, slow — one LSP request per call site) …",
        files.len()
    );

    let resolver = LspResolver::new(root.to_path_buf());
    let extractor = QueryExtractor::new(Language::Php);
    let mut writer = GraphWriter::default();
    let mut promoted = 0usize;
    for (n, file) in files.iter().enumerate() {
        let rel = file
            .strip_prefix(root)
            .unwrap_or(file)
            .to_string_lossy()
            .into_owned();
        let Ok(src) = std::fs::read(file) else {
            continue;
        };
        for cs in extractor.call_sites_in(&src, &rel) {
            let node = NodeRef {
                id: 0,
                qname: cs.enclosing_qname.clone(),
                file: rel.clone(),
                start_line: cs.line,
                start_col: cs.col,
                content_hash: None,
            };
            // Only a real lsp-tier edge counts; the resolver's heuristic fallback
            // is not a resolution and is left as-is (the syntactic edge stands).
            let dst = resolver
                .resolve(&node)
                .into_iter()
                .find(|e| e.provenance == Provenance::Lsp)
                .map(|e| e.dst_qname);
            if let Some(dst) = dst {
                writer.apply(
                    store.conn(),
                    &GraphOp::Edge(EdgeRecord {
                        src_qname: cs.enclosing_qname.clone(),
                        dst_qname: dst,
                        edge_type: EdgeType::Calls,
                        provenance: Provenance::Lsp,
                        confidence: 1.0,
                    }),
                )?;
                promoted += 1;
            }
        }
        if (n + 1) % 50 == 0 {
            eprintln!(
                "  {}/{} files · {promoted} edges promoted",
                n + 1,
                files.len()
            );
        }
    }
    writer.finish(store.conn())?;
    eprintln!("greda resolve: promoted {promoted} CALLS edges to lsp provenance");
    Ok(promoted)
}

// ---------------------------------------------------------------------------
// Scoped, on-demand resolution — the Phase-2 precision fix (docs/ux-design.md,
// "Resolution is on-demand"). The app's "Resolve types" affordance calls this.
// ---------------------------------------------------------------------------

/// Outcome of resolving one symbol's one-hop neighbourhood.
#[derive(Debug, serde::Serialize)]
pub struct ScopedResolve {
    pub symbol: String,
    pub local: String,
    /// Whether a PHP language server was reachable. When false the pass is a
    /// no-op and the UI should prompt to install intelephense rather than imply
    /// the symbol genuinely has no resolved callers.
    pub lsp_available: bool,
    /// Distinct syntactic callers examined this pass (after the `max_callers` cap).
    pub callers_examined: usize,
    /// Distinct syntactic callers before the cap — so the UI can say "60 of 298".
    pub callers_total: usize,
    /// Call sites the language server positively resolved at `lsp` tier.
    pub sites_resolved: usize,
    /// `lsp` `CALLS` edges written (the symbol's own callees + confirmed callers).
    pub promoted: usize,
    /// Superseded bare-name syntactic edges removed — the collapse.
    pub pruned: usize,
    /// Where the bare name actually resolves, most callers first — the
    /// disambiguation surfaced when `symbol` was a bare hub standing in for
    /// several real methods (`make` → `Container::make`, `View::make`, …).
    pub resolved_targets: Vec<ResolvedTarget>,
}

#[derive(Debug, serde::Serialize)]
pub struct ResolvedTarget {
    pub qname: String,
    pub callers: usize,
}

/// Scoped, on-demand LSP resolution of a single symbol's one-hop neighbourhood.
/// Unlike [`run`], which drives intelephense over the whole repo, this resolves
/// only:
///
///   * the calls the symbol itself makes (its own body → precise callees), and
///   * the specific `local(symbol)`-named call sites inside each of the symbol's
///     current *syntactic* callers (→ confirmed vs. disproven callers),
///
/// promoting each answered call site to a class-resolved `lsp` edge and pruning
/// the superseded bare-name edge once a caller's calls to that name are *fully*
/// explained. The cost is seconds, not minutes, because the neighbourhood — not
/// the repo — is the unit of work. `max_callers` caps the caller fan-out (a hub
/// like `make` has hundreds); the remainder stay syntactic for a later pass.
pub fn run_scoped(
    root: &Path,
    db: &Path,
    symbol: &str,
    max_callers: usize,
) -> Result<ScopedResolve> {
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
    let local = trace::local_name(symbol).to_string();
    eprintln!("greda resolve: scoping intelephense to {symbol}'s neighbourhood …");

    let resolver = LspResolver::new(root.to_path_buf());
    let extractor = QueryExtractor::new(Language::Php);
    let mut writer = GraphWriter::default();

    let mut sites_resolved = 0usize;
    let mut promoted = 0usize;

    // --- Callees: resolve the calls the symbol itself makes (its own body). ---
    for file in symbol_files(store.conn(), symbol, &local)? {
        let Ok(src) = std::fs::read(root.join(&file)) else {
            continue;
        };
        for cs in extractor.call_sites_in(&src, &file) {
            if !qname_matches(&cs.enclosing_qname, symbol, &local) {
                continue;
            }
            if let Some(dst) = resolve_site(&resolver, &cs, &file) {
                write_lsp_edge(&mut writer, store.conn(), &cs.enclosing_qname, &dst)?;
                promoted += 1;
                sites_resolved += 1;
            }
        }
    }

    // --- Callers: verify who really calls the symbol. ---
    let candidates: Vec<trace::TraceHit> = trace::callers(store.conn(), symbol)?
        .into_iter()
        .filter(|h| {
            (h.provenance == "syntactic" || h.provenance == "heuristic") && !h.file.is_empty()
        })
        .collect();
    let callers_total = candidates.len();
    let examined = &candidates[..callers_total.min(max_callers)];
    let callers_examined = examined.len();

    // Callers whose calls to `local` were *fully* resolved — their bare-name edge
    // is now redundant and can be pruned.
    let mut prune_callers: Vec<String> = Vec::new();
    for (n, h) in examined.iter().enumerate() {
        let Ok(src) = std::fs::read(root.join(&h.file)) else {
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
                write_lsp_edge(&mut writer, store.conn(), &h.qname, &dst)?;
                promoted += 1;
                sites_resolved += 1;
                resolved_here += 1;
            }
        }
        // Only drop the bare-name guess when every call to that name in this
        // caller resolved — a silent site might still be a real call we can't see.
        if resolved_here == sites.len() {
            prune_callers.push(h.qname.clone());
        }
        if (n + 1) % 25 == 0 {
            eprintln!("  {}/{callers_examined} callers · {promoted} edges", n + 1);
        }
    }
    writer.finish(store.conn())?;

    // --- Prune superseded bare-name edges (the collapse). Runs after finish()
    // committed the promotions, so no transaction is open. ---
    let mut pruned = 0usize;
    for y in &prune_callers {
        pruned += store.conn().execute(
            "DELETE FROM edges
              WHERE edge_type = 'CALLS' AND provenance IN ('syntactic', 'heuristic')
                AND src IN (SELECT id FROM nodes WHERE qname = ?1)
                AND dst IN (SELECT id FROM nodes WHERE qname = ?2)",
            params![y, local],
        )?;
    }

    let resolved_targets = targets_by_callers(store.conn(), symbol, &local)?;
    let lsp_available = sites_resolved > 0 || intelephense_on_path();

    Ok(ScopedResolve {
        symbol: symbol.to_string(),
        local,
        lsp_available,
        callers_examined,
        callers_total,
        sites_resolved,
        promoted,
        pruned,
        resolved_targets,
    })
}

/// Print a human-readable summary of a scoped resolution.
pub fn print_scoped(r: &ScopedResolve) {
    if !r.lsp_available {
        println!("intelephense not found on PATH — no resolution performed.");
        println!("  install it:  npm install -g intelephense");
        return;
    }
    println!(
        "Resolved {} ({}): {} call site(s) → {} lsp edge(s); {} bare-name edge(s) pruned.",
        r.symbol, r.local, r.sites_resolved, r.promoted, r.pruned
    );
    if r.callers_total > r.callers_examined {
        println!(
            "  examined {} of {} syntactic callers (raise --max-callers to verify more).",
            r.callers_examined, r.callers_total
        );
    }
    if !r.resolved_targets.is_empty() {
        println!("  `{}` really resolves to:", r.local);
        for t in &r.resolved_targets {
            println!("    {:>4} caller(s)  {}", t.callers, t.qname);
        }
    }
}

/// Files that define `symbol` (exact qname or by local-name suffix), excluding
/// located-nowhere stubs.
fn symbol_files(conn: &Connection, symbol: &str, local: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT file FROM nodes
          WHERE (qname = ?1 OR qname LIKE '%::' || ?2) AND file != ''",
    )?;
    let files = stmt
        .query_map(params![symbol, local], |r| r.get::<_, String>(0))?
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

fn write_lsp_edge(writer: &mut GraphWriter, conn: &Connection, src: &str, dst: &str) -> Result<()> {
    writer.apply(
        conn,
        &GraphOp::Edge(EdgeRecord {
            src_qname: src.to_string(),
            dst_qname: dst.to_string(),
            edge_type: EdgeType::Calls,
            provenance: Provenance::Lsp,
            confidence: 1.0,
        }),
    )?;
    Ok(())
}

/// The class-qualified targets the bare name resolved to, most callers first —
/// the disambiguation surfaced when a bare hub collapses several real methods.
fn targets_by_callers(conn: &Connection, symbol: &str, local: &str) -> Result<Vec<ResolvedTarget>> {
    let mut stmt = conn.prepare(
        "SELECT dst.qname, COUNT(DISTINCT e.src)
           FROM edges e JOIN nodes dst ON dst.id = e.dst
          WHERE e.edge_type = 'CALLS' AND e.provenance = 'lsp'
            AND (dst.qname = ?1 OR dst.qname LIKE '%::' || ?2)
          GROUP BY dst.qname
          ORDER BY 2 DESC, dst.qname",
    )?;
    let rows = stmt
        .query_map(params![symbol, local], |r| {
            Ok(ResolvedTarget {
                qname: r.get(0)?,
                callers: r.get::<_, i64>(1)? as usize,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Whether an `intelephense` executable is on `PATH` — an honest up-front signal
/// so the UI can distinguish "resolved nothing" from "no server installed".
fn intelephense_on_path() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path)
        .any(|dir| dir.join("intelephense").is_file() || dir.join("intelephense.cmd").is_file())
}

/// PHP files under `root`, skipping vendored / VCS / build directories.
fn walk_php(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let skip = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| SKIP.contains(&n));
                if !skip {
                    stack.push(p);
                }
            } else if p.extension().and_then(|x| x.to_str()) == Some("php") {
                out.push(p);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use greda_core::graph::Store;

    #[test]
    fn qname_matches_full_and_bare() {
        // Exact qname.
        assert!(qname_matches("App\\Foo::make", "App\\Foo::make", "make"));
        // Bare local name → any class-qualified `::make`.
        assert!(qname_matches(
            "Illuminate\\Container\\Container::make",
            "make",
            "make"
        ));
        // Not a suffix match: `::makeWith` is a different method.
        assert!(!qname_matches("App\\Foo::makeWith", "make", "make"));
        // Free function with no class does not match a `::local` probe.
        assert!(!qname_matches("make", "App\\Foo::make", "make"));
    }

    /// The disambiguation query groups lsp callers by their real target — the
    /// behaviour the app's "Resolve types" summary depends on. No language server
    /// needed: we write the promoted edges directly and read them back.
    #[test]
    fn targets_by_callers_groups_lsp_edges() {
        let store = Store::open_in_memory().unwrap();
        let mut w = GraphWriter::default();
        // Two callers of the real Container::make, one of View::make — plus a
        // stale syntactic edge to the bare stub that must NOT be counted.
        for (src, dst, prov) in [
            ("A::run", "Container::make", Provenance::Lsp),
            ("B::run", "Container::make", Provenance::Lsp),
            ("C::run", "View::make", Provenance::Lsp),
            ("D::run", "make", Provenance::Syntactic),
        ] {
            w.apply(
                store.conn(),
                &GraphOp::Edge(EdgeRecord {
                    src_qname: src.into(),
                    dst_qname: dst.into(),
                    edge_type: EdgeType::Calls,
                    provenance: prov,
                    confidence: 1.0,
                }),
            )
            .unwrap();
        }
        w.finish(store.conn()).unwrap();

        let targets = targets_by_callers(store.conn(), "make", "make").unwrap();
        assert_eq!(targets.len(), 2, "only the two lsp targets, not the stub");
        assert_eq!(targets[0].qname, "Container::make");
        assert_eq!(targets[0].callers, 2, "most callers first");
        assert_eq!(targets[1].qname, "View::make");
        assert_eq!(targets[1].callers, 1);
    }
}
