//! `index` — the streaming index pipeline (lane A).
//!
//! `rayon` work-stealing pool over the discovered file list; a bounded
//! `crossbeam` channel between the parse stage (many workers) and a single write
//! stage. Parsers are reused per worker thread; files are mmap'd and parsed on
//! `&[u8]`. Nothing accumulates the whole graph: each file's op vector is written
//! then dropped.
//!
//! ## Bounded memory — two terms (ADR-0001)
//!
//! S1 requires bounded working memory. Peak RSS has **two** independent terms:
//! 1. **Total graph** — bounded by *distinct symbols* (the qname→id interner in
//!    [`crate::graph::GraphWriter`]), NOT by the edge stream. Proven: 360k symbols
//!    + 3.3M edges index in ~54 MB.
//! 2. **Per-file working set** — the tree-sitter parse tree (dominant; a 1.8 MB
//!    file → ~95 MB AST) plus that file's op vector, multiplied by parallelism.
//!    The original design bounded the channel by file *count* (256), which fails
//!    for few-but-large files: 28 large real files hit 444 MB, a synthetic
//!    few-large-files corpus hit 1129 MB. Fixed here by a **byte-budget admission
//!    semaphore** ([`ByteBudget`]): a worker acquires ~`file_len` permits *before*
//!    parsing and releases them *after* the op vector is sent, so Σ(concurrent
//!    per-file working set) ≤ the budget — independent of the file-size
//!    distribution. Files larger than the whole budget (minified/generated blobs,
//!    where a single parse tree cannot fit) are skipped. Budget is derived from
//!    the 500 MB cap, not hardcoded — see [`byte_budget`].
//!
//! Pass coverage at this tier: discovery → structure → definitions → call sites →
//! (syntactic) import edges. Import/package *resolution*, HTTP/route linking, IaC,
//! tests, Louvain and embeddings are later lanes/passes.

use std::sync::{Condvar, Mutex};

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use crossbeam_channel::bounded;
use memmap2::Mmap;
use rayon::prelude::*;
use tree_sitter::Parser;

use crate::error::Result;
use crate::graph::{GraphWriter, Store};
use crate::model::GraphOp;
use crate::parse::{Extractor, Language, QueryExtractor};

/// Directory names never descended into during discovery.
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "vendor", "target", ".greda"];

/// Path suffixes (last two components) never descended into — framework-generated
/// / compiled artefacts that are not source. Indexing them pollutes the graph
/// with garbage nodes (e.g. `storage/framework/views/<hash>.php` compiled Blade
/// showing up as "callers" of `make`). Matched on the directory's path tail, so a
/// legitimately-named `storage/` or `bootstrap/` source dir is unaffected.
const SKIP_PATH_SUFFIXES: &[&str] = &[
    "storage/framework",
    "storage/logs",
    "storage/debugbar",
    "storage/clockwork",
    "bootstrap/cache",
    "public/build",
    "public/hot",
    ".phpunit.cache",
];

// --- Per-file working-set budget (index.rs term 2), derived from the S1 cap ---
//
// Peak RSS ≤ 500 MB (build-plan S1). Reserve the fixed baseline and the graph
// term, divide the rest by the measured AST expansion, and that is the total
// concurrent *source* bytes we may have in flight (being parsed / buffered).
/// S1 peak-RSS cap.
const CAP_MB: u64 = 500;
/// Fixed process baseline (measured: empty index ≈ 22 MB), rounded up.
const BASELINE_MB: u64 = 25;
/// Headroom for term 1 (interner + ids), ≈ 0.09 KB/symbol → ~1.6M symbols.
const GRAPH_RESERVE_MB: u64 = 150;
/// Per-file working set per source byte. Covers BOTH regimes: nested-data files
/// (parse-tree-dominated, ~52–63×) and dense-call code (op-vector-dominated, where
/// a small source yields tens of thousands of ops). Measured worst case ≈ 140×;
/// rounded up to 160 for headroom. The charge (`source × this`) is held from
/// before-parse until the writer consumes the batch, so it upper-bounds parse tree
/// and buffered op vector alike.
const AST_EXPANSION: u64 = 160;

/// Working-set bytes the pipeline may hold in flight (parse trees of files being
/// parsed + op vectors buffered in the channel), so peak stays within `CAP_MB`.
/// A file charges `len * AST_EXPANSION`; one larger than the whole budget cannot
/// fit and is skipped.
fn byte_budget() -> u64 {
    let available_ws_mb = CAP_MB.saturating_sub(BASELINE_MB + GRAPH_RESERVE_MB);
    (available_ws_mb * 1024 * 1024).max(1)
}

/// Working-set a file is charged against the budget: source bytes scaled by the
/// measured AST expansion (the parse tree dominates the per-file working set, and
/// it upper-bounds the op vector too, so one charge covers both phases).
fn charge_for(len: u64) -> u64 {
    len.saturating_mul(AST_EXPANSION)
}

/// A counting semaphore over a byte budget: producers acquire ~`file_len` permits
/// before parsing and release them after their op batch is sent, bounding the
/// concurrent per-file working set regardless of the file-size distribution. A
/// request larger than the whole budget is clamped to the budget (that file then
/// runs alone) — callers skip such files, so this only guards the boundary.
struct ByteBudget {
    avail: Mutex<u64>,
    cv: Condvar,
    total: u64,
}

impl ByteBudget {
    fn new(total: u64) -> Self {
        Self {
            avail: Mutex::new(total),
            cv: Condvar::new(),
            total,
        }
    }

    /// Block until `want = min(n, total)` permits are free, take them, return the
    /// amount taken (to release later).
    fn acquire(&self, n: u64) -> u64 {
        let want = n.min(self.total);
        let mut a = self.avail.lock().unwrap();
        while *a < want {
            a = self.cv.wait(a).unwrap();
        }
        *a -= want;
        want
    }

    fn release(&self, n: u64) {
        let mut a = self.avail.lock().unwrap();
        *a += n;
        self.cv.notify_all();
    }
}

/// Outcome of an index run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexStats {
    /// Source files discovered and dispatched for extraction.
    pub files: usize,
    /// Files skipped because a single one exceeds the whole parse budget
    /// (minified/generated blobs — see [`byte_budget`]).
    pub skipped_oversized: usize,
    /// Nodes in the graph after the run.
    pub nodes: i64,
    /// Edges in the graph after the run.
    pub edges: i64,
}

/// One compiled extractor per supported language, shared immutably across
/// workers (`QueryExtractor` is `Sync`).
struct Registry {
    extractors: HashMap<Language, QueryExtractor>,
}

impl Registry {
    fn new() -> Self {
        let extractors = Language::ALL
            .into_iter()
            .map(|lang| (lang, QueryExtractor::new(lang)))
            .collect();
        Self { extractors }
    }

    fn get(&self, lang: Language) -> &QueryExtractor {
        &self.extractors[&lang]
    }
}

thread_local! {
    /// One reusable `Parser` per language per worker thread (parsers are not
    /// `Sync`, and re-instantiating them per file is wasteful).
    static PARSERS: RefCell<HashMap<Language, Parser>> = RefCell::new(HashMap::new());
}

/// Index every supported source file under `root` into `store`, streaming.
pub fn index_project(root: &Path, store: &mut Store) -> Result<IndexStats> {
    let files = discover(root);
    let registry = Registry::new();
    // Admission control for term-2 memory (see module docs). One shared budget of
    // concurrent source bytes; each worker holds ~its file's bytes while parsing +
    // buffering. `AtomicUsize` counts files skipped for exceeding the whole budget.
    let budget = ByteBudget::new(byte_budget());
    let skipped = std::sync::atomic::AtomicUsize::new(0);

    // The writer thread owns the `Store` (rusqlite `Connection` is `Send`, not
    // `Sync`); rayon workers only produce op batches and never touch the DB. Each
    // batch carries the byte-budget `charge` it holds; the WRITER releases it after
    // applying — so the charge covers the op vector for its whole life in the
    // channel too, not just while it is being parsed (else the bounded-by-count
    // channel would re-introduce the unbounded-by-bytes backlog).
    // Shared by reference across the writer thread and the rayon workers (interior
    // mutability via its `Mutex`); avoids moving the owned budget into the writer.
    let budget = &budget;
    let (nodes, edges) = std::thread::scope(|scope| -> Result<(i64, i64)> {
        let (tx, rx) = bounded::<(Vec<GraphOp>, u64)>(256);
        let writer = scope.spawn(move || -> Result<(i64, i64)> {
            let mut w = GraphWriter::new();
            while let Ok((ops, charge)) = rx.recv() {
                for op in &ops {
                    w.apply(store.conn(), op)?;
                }
                drop(ops);
                budget.release(charge);
            }
            w.finish(store.conn())?;
            crate::graph::derive_test_edges(store.conn())?;
            Ok((store.node_count()?, store.edge_count()?))
        });

        files.par_iter().for_each_with(tx.clone(), |tx, path| {
            let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let charge = charge_for(len);
            // A single file whose charge exceeds the whole budget cannot fit in
            // memory bounded by the cap (its parse tree alone would blow it, and a
            // tree-sitter parse is not chunkable). These are minified/generated
            // blobs, not useful call-graph sources → skip, don't OOM.
            if charge > budget.total {
                skipped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            // Hold the charge across parse AND the op vector's whole life in the
            // channel (the writer releases it after apply), so at any instant
            // Σ(parse trees + buffered op vectors) ≤ budget.
            let held = budget.acquire(charge);
            if let Some(ops) = extract_file(&registry, root, path) {
                let _ = tx.send((ops, held));
            } else {
                budget.release(held); // nothing sent → give the charge straight back
            }
        });
        drop(tx);

        writer.join().expect("index writer thread panicked")
    })?;

    Ok(IndexStats {
        files: files.len(),
        skipped_oversized: skipped.into_inner(),
        nodes,
        edges,
    })
}

/// Outcome of an incremental (single-file) reindex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncrementalStats {
    /// Files re-parsed by this call. Always 1: the O(1) incremental invariant
    /// (build-plan S6 — a one-line edit must not touch the whole repo).
    pub files_touched: usize,
    /// Nodes in the graph after the update.
    pub nodes: i64,
    /// Edges in the graph after the update.
    pub edges: i64,
}

/// Re-parse and re-index exactly one file already present in `store` — the O(1)
/// incremental path (build-plan S6: "byte-range incremental reparse... graph
/// updated in < 1 s").
///
/// Every outgoing edge the file previously contributed is dropped and replaced
/// by a fresh extraction: `DELETE FROM edges WHERE src IN (nodes of this file)`.
/// That includes the file's own `DEFINES`/`IMPORTS` edges (the `File` node's
/// row has `file = rel_file` too, so it is covered by the same predicate).
/// Definition nodes are never deleted by id — only *upserted* (per
/// [`GraphWriter::upsert_node`]), so a `CASCADE` from an unrelated file's
/// inbound edge into one of this file's symbols never fires. A symbol whose
/// declaration moves within the file gets a fresh row (new `start_line`); its
/// old row becomes an inert stub with no outgoing edges rather than being
/// deleted — trading perfect tombstone cleanup for never losing another file's
/// inbound edge, which is the property `blast_radius` depends on.
pub fn reindex_file(root: &Path, rel_file: &str, store: &mut Store) -> Result<IncrementalStats> {
    store.conn().execute(
        "DELETE FROM edges WHERE src IN (SELECT id FROM nodes WHERE file = ?1)",
        [rel_file],
    )?;

    if let Some(lang) = Language::from_path(rel_file) {
        let path = root.join(rel_file);
        if let Some(mmap) = map_file(&path) {
            let src: &[u8] = &mmap;
            let mut parser = Parser::new();
            parser
                .set_language(&lang.grammar())
                .expect("grammar loads for a supported language");
            if let Some(tree) = parser.parse(src, None) {
                let extractor = QueryExtractor::new(lang);
                let mut writer = GraphWriter::new();
                for op in extractor.extract(&tree, src, rel_file) {
                    writer.apply(store.conn(), &op)?;
                }
                writer.finish(store.conn())?;
            }
        }
        // File missing / unreadable / unparsable: its edges stay deleted above
        // (a real deletion or an unusable edit), definitions remain as stubs.
    }

    crate::graph::derive_test_edges(store.conn())?;
    Ok(IncrementalStats {
        files_touched: 1,
        nodes: store.node_count()?,
        edges: store.edge_count()?,
    })
}

/// mmap, parse and extract a single file. `None` if the language is unknown, the
/// file is empty/unreadable, or parsing fails — such files are skipped, not fatal.
fn extract_file(registry: &Registry, root: &Path, path: &Path) -> Option<Vec<GraphOp>> {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let rel = rel.to_string_lossy();
    let lang = Language::from_path(&rel)?;

    let mmap = map_file(path)?;
    let src: &[u8] = &mmap;

    let extractor = registry.get(lang);
    PARSERS.with(|cell| {
        let mut parsers = cell.borrow_mut();
        let parser = parsers.entry(lang).or_insert_with(|| {
            let mut p = Parser::new();
            p.set_language(&lang.grammar())
                .expect("grammar loads for a supported language");
            p
        });
        let tree = parser.parse(src, None)?;
        Some(extractor.extract(&tree, src, &rel))
    })
}

/// mmap a file read-only. `None` for empty or unreadable files.
#[allow(unsafe_code)]
fn map_file(path: &Path) -> Option<Mmap> {
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        // mmap of a zero-length file is an error on some platforms; nothing to
        // extract anyway.
        return None;
    }
    // SAFETY: the documented mmap FFI boundary. The mapping is read-only and
    // lives only for the duration of extraction; Greda does not mutate indexed
    // files, and a concurrent external truncation would at worst fault a page we
    // never write. This is the standard, accepted use of `memmap2` for read-only
    // scanning.
    unsafe { Mmap::map(&file).ok() }
}

/// Recursively collect files under `root`, skipping VCS/build/vendor dirs and
/// dotfiles. Errors on individual entries are skipped, not propagated.
fn discover(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if ft.is_dir() {
                if name.starts_with('.') || SKIP_DIRS.contains(&name.as_ref()) {
                    continue;
                }
                let tail = path.to_string_lossy();
                if SKIP_PATH_SUFFIXES.iter().any(|s| tail.ends_with(s)) {
                    continue;
                }
                stack.push(path);
            } else if ft.is_file() && Language::from_path(&name).is_some() {
                out.push(path);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
