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
