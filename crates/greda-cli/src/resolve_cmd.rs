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
use greda_core::parse::{Language, QueryExtractor};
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
    eprintln!("greda resolve: scoping intelephense to {symbol}'s neighbourhood …");

    // The read-only resolution core (shared verbatim with the MCP ephemeral path).
    let res = greda_semantics::resolve_scoped(root, store.conn(), symbol, max_callers)?;

    // Persist: promote every resolved edge to `lsp`.
    let mut writer = GraphWriter::default();
    for e in res.callee_edges.iter().chain(res.caller_edges.iter()) {
        write_lsp_edge(&mut writer, store.conn(), &e.src, &e.dst)?;
    }
    let promoted = res.callee_edges.len() + res.caller_edges.len();
    writer.finish(store.conn())?;

    // Prune superseded bare-name edges (the collapse). Runs after finish()
    // committed the promotions, so no transaction is open.
    let mut pruned = 0usize;
    for y in &res.prunable_callers {
        pruned += store.conn().execute(
            "DELETE FROM edges
              WHERE edge_type = 'CALLS' AND provenance IN ('syntactic', 'heuristic')
                AND src IN (SELECT id FROM nodes WHERE qname = ?1)
                AND dst IN (SELECT id FROM nodes WHERE qname = ?2)",
            params![y, res.local],
        )?;
    }

    let resolved_targets = res
        .resolved_targets()
        .into_iter()
        .map(|(qname, callers)| ResolvedTarget { qname, callers })
        .collect();

    Ok(ScopedResolve {
        symbol: res.symbol,
        local: res.local,
        lsp_available: res.lsp_available,
        callers_examined: res.callers_examined,
        callers_total: res.callers_total,
        sites_resolved: res.sites_resolved,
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

/// PHP files under `root`, skipping vendored / VCS / build directories.
pub(crate) fn walk_php(root: &Path) -> Vec<PathBuf> {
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
