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
//! (syntactic) import edges, and infrastructure files ([`crate::iac`]).
//! Import/package *resolution*, HTTP/route linking, tests, Louvain and embeddings are later lanes/passes.

use std::sync::{Condvar, Mutex};

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crossbeam_channel::bounded;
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
    index_project_with(root, store, &|_, _| {})
}

/// [`index_project`], reporting `(files done, files total)` as it goes.
pub fn index_project_with(
    root: &Path,
    store: &mut Store,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<IndexStats> {
    let files = discover(root);
    let total = files.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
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
                w.apply_file(store.conn(), &ops)?;
                drop(ops);
                budget.release(charge);
            }
            w.finish(store.conn())?;
            crate::graph::settle_shared_names(store.conn())?;
            crate::graph::derive_test_edges(store.conn())?;
            Ok((store.node_count()?, store.edge_count()?))
        });

        files.par_iter().for_each_with(tx.clone(), |tx, path| {
            progress(
                done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
                total,
            );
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
/// incremental path (build-plan S6: "graph updated in < 1 s").
///
/// The file's outgoing edges are dropped and replaced by a fresh extraction. A
/// symbol that is still there keeps its row (only its location is updated), so
/// inbound edges from other files stay attached. A symbol that is gone is
/// removed, or turned back into a stub if something still refers to it.
pub fn reindex_file(root: &Path, rel_file: &str, store: &mut Store) -> Result<IncrementalStats> {
    reindex_files(root, &[rel_file.to_string()], store)
}

/// [`reindex_file`] over several files, deriving the test edges once.
pub fn reindex_files(
    root: &Path,
    rel_files: &[String],
    store: &mut Store,
) -> Result<IncrementalStats> {
    store.atomically(|store| {
        for rel_file in rel_files {
            replace_file(root, rel_file, store.conn())?;
        }
        crate::graph::settle_shared_names(store.conn())?;
        crate::graph::derive_test_edges(store.conn())?;
        Ok(IncrementalStats {
            files_touched: rel_files.len(),
            nodes: store.node_count()?,
            edges: store.edge_count()?,
        })
    })
}

fn replace_file(root: &Path, rel_file: &str, conn: &rusqlite::Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM edges WHERE src IN (SELECT id FROM nodes WHERE file = ?1)",
        [rel_file],
    )?;
    // Missing, unreadable or unparsable: no ops, so everything it defined goes.
    let ops = parse_one(root, rel_file).unwrap_or_default();
    let defined: HashSet<&str> = ops
        .iter()
        .filter_map(|op| match op {
            GraphOp::Node(n) => Some(n.qname.as_str()),
            GraphOp::Edge(_) => None,
        })
        .collect();
    let mut writer = GraphWriter::new();
    writer.apply_file(conn, &ops)?;
    writer.finish(conn)?;
    remove_stale(conn, rel_file, &defined)?;
    crate::search::refresh_fts(conn, rel_file)
}

/// Files the graph is out of date with: changed since it was indexed, added, or
/// gone. Returns `None` for a graph that does not record when it was indexed.
pub fn stale_files(root: &Path, store: &Store) -> Result<Option<Vec<String>>> {
    let Some(indexed_at) =
        crate::schema::get_meta(store.conn(), INDEXED_AT_MS)?.and_then(|v| v.parse::<u128>().ok())
    else {
        return Ok(None);
    };
    let outdated = is_outdated(store.conn())?;
    let known: HashSet<String> = store
        .conn()
        .prepare("SELECT DISTINCT file FROM nodes WHERE file != ''")?
        .query_map([], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let mut stale = Vec::new();
    let mut present = HashSet::new();
    for path in discover(root) {
        let rel = rel_path(root, &path);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis());
        // An unknown file older than the index was seen and yielded nothing
        // (empty or oversized); only a newer one is news. A file moved into place
        // keeps its old mtime, so its change time counts too where there is one.
        if outdated
            || modified > indexed_at
            || (!known.contains(&rel) && changed_ms(&meta) > indexed_at)
        {
            stale.push(rel.clone());
        }
        present.insert(rel);
    }
    stale.extend(known.into_iter().filter(|f| !present.contains(f)));
    stale.sort();
    Ok(Some(stale))
}

#[cfg(unix)]
fn changed_ms(meta: &std::fs::Metadata) -> u128 {
    use std::os::unix::fs::MetadataExt;
    (meta.ctime().max(0) as u128) * 1000 + (meta.ctime_nsec().max(0) as u128) / 1_000_000
}

#[cfg(not(unix))]
fn changed_ms(meta: &std::fs::Metadata) -> u128 {
    meta.created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis())
}

/// File times come from the kernel's tick, up to 16 ms behind the clock that
/// `started` is read from. Without this margin, a write just after the file was
/// read can carry a time from before `started` and never be noticed.
const FILE_TIME_LAG: std::time::Duration = std::time::Duration::from_millis(20);

/// What the extraction writes. Raise it when a graph of an earlier version would answer
/// differently from a new one: such a graph is then brought up to date whole.
const GRAPH_FORMAT: &str = "2";
const GRAPH_FORMAT_KEY: &str = "graph_format";

/// Whether an earlier version of Greda wrote this graph. Not for one with edges from a
/// language server or traces, which reading the source again would lose.
pub fn is_outdated(conn: &rusqlite::Connection) -> Result<bool> {
    if crate::schema::get_meta(conn, GRAPH_FORMAT_KEY)?.as_deref() == Some(GRAPH_FORMAT) {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM edges WHERE provenance IN ('lsp', 'runtime'))",
        [],
        |r| r.get(0),
    )?)
}

/// Record that the graph reflects the source as of `started`.
pub fn mark_indexed(conn: &rusqlite::Connection, started: std::time::SystemTime) -> Result<()> {
    let since_epoch = started
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(FILE_TIME_LAG);
    if is_outdated(conn)? {
        crate::schema::set_meta(conn, GRAPH_FORMAT_KEY, GRAPH_FORMAT)?;
    }
    crate::schema::set_meta(conn, "indexed_at", &since_epoch.as_secs().to_string())?;
    crate::schema::set_meta(conn, INDEXED_AT_MS, &since_epoch.as_millis().to_string())
}

/// Bring the graph up to date with every [`stale_files`] entry. Returns them.
pub fn refresh(root: &Path, store: &mut Store) -> Result<Vec<String>> {
    refresh_with(root, store, |_, _| Ok(()))
}

/// [`refresh`], with a further pass over the changed files. Readers see the result
/// of both at once.
pub fn refresh_with(
    root: &Path,
    store: &mut Store,
    pass: impl FnOnce(&mut Store, &[String]) -> Result<()>,
) -> Result<Vec<String>> {
    let started = std::time::SystemTime::now();
    let stale = stale_files(root, store)?.unwrap_or_default();
    if !stale.is_empty() {
        store.atomically(|store| {
            reindex_files(root, &stale, store)?;
            pass(store, &stale)?;
            mark_indexed(store.conn(), started)
        })?;
    }
    Ok(stale)
}

const INDEXED_AT_MS: &str = "indexed_at_ms";

fn parse_one(root: &Path, rel_file: &str) -> Option<Vec<GraphOp>> {
    // The path can come from the graph, which can come from a cloned repository.
    let path = crate::registry::file_in_repo(root, rel_file)?;
    if crate::iac::is_iac_path(rel_file) {
        return extract_iac(&path, rel_file);
    }
    let lang = Language::from_path(rel_file)?;
    let mmap = map_file(&path)?;
    let src: &[u8] = &mmap;
    let mut parser = Parser::new();
    parser
        .set_language(&lang.grammar())
        .expect("grammar loads for a supported language");
    let tree = parser.parse(src, None)?;
    Some(QueryExtractor::new(lang).extract(&tree, src, rel_file))
}

/// Qualified names defined by `src`, as the file `rel_file`.
pub fn defined_in(src: &str, rel_file: &str) -> HashSet<String> {
    let Some(lang) = Language::from_path(rel_file) else {
        return HashSet::new();
    };
    let mut parser = Parser::new();
    parser
        .set_language(&lang.grammar())
        .expect("grammar loads for a supported language");
    let ops = parser
        .parse(src, None)
        .map(|tree| QueryExtractor::new(lang).extract(&tree, src.as_bytes(), rel_file))
        .unwrap_or_default();
    ops.into_iter()
        .filter_map(|op| match op {
            GraphOp::Node(n) if n.label != crate::model::NodeLabel::File => Some(n.qname),
            _ => None,
        })
        .collect()
}

fn extract_iac(path: &Path, rel: &str) -> Option<Vec<GraphOp>> {
    let bytes = map_file(path)?;
    if bytes.len() > crate::iac::MAX_BYTES {
        return None;
    }
    Some(crate::iac::extract(&String::from_utf8_lossy(&bytes), rel))
}

/// Drop the nodes of `rel_file` that its current source no longer defines.
fn remove_stale(
    conn: &rusqlite::Connection,
    rel_file: &str,
    defined: &HashSet<&str>,
) -> Result<()> {
    use rusqlite::{OptionalExtension, params};
    let rows: Vec<(i64, String)> = conn
        .prepare("SELECT id, qname FROM nodes WHERE file = ?1")?
        .query_map([rel_file], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    for (id, qname) in rows {
        if defined.contains(qname.as_str()) {
            continue;
        }
        conn.execute("DELETE FROM symbols_fts WHERE rowid = ?1", [id])?;
        conn.execute("DELETE FROM symbol_vec WHERE symbol_id = ?1", [id])?;
        let referenced: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM edges WHERE dst = ?1)",
            [id],
            |r| r.get(0),
        )?;
        let stub: Option<i64> = conn
            .query_row(
                // Another definition, or else the stub.
                "SELECT id FROM nodes WHERE qname = ?1 AND id != ?2 ORDER BY file = '' LIMIT 1",
                params![qname, id],
                |r| r.get(0),
            )
            .optional()?;
        match stub {
            None if referenced => {
                conn.execute(
                    "UPDATE nodes SET file = '', start_line = 0, end_line = 0 WHERE id = ?1",
                    [id],
                )?;
            }
            stub => {
                if let Some(stub) = stub {
                    conn.execute(
                        "UPDATE OR IGNORE edges SET dst = ?1 WHERE dst = ?2",
                        params![stub, id],
                    )?;
                }
                conn.execute("DELETE FROM nodes WHERE id = ?1", [id])?;
            }
        }
    }
    Ok(())
}

/// mmap, parse and extract a single file. `None` if the language is unknown, the
/// file is empty/unreadable, or parsing fails — such files are skipped, not fatal.
fn extract_file(registry: &Registry, root: &Path, path: &Path) -> Option<Vec<GraphOp>> {
    let rel = rel_path(root, path);
    if crate::iac::is_iac_path(&rel) {
        return extract_iac(path, &rel);
    }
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

/// `path` relative to `root`, always with `/` separators, so a graph means the
/// same on every platform.
pub fn rel_path(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let rel = rel.to_string_lossy();
    if cfg!(windows) {
        rel.replace('\\', "/")
    } else {
        rel.into_owned()
    }
}

/// Whether `rel` (a [`rel_path`]) is a source file that a full index would
/// include.
pub fn is_indexed_path(rel: &str) -> bool {
    let dir = rel.rsplit_once('/').map_or("", |(dir, _)| dir);
    is_indexed_name(rel) && is_source_dir(dir)
}

fn is_indexed_name(name: &str) -> bool {
    Language::from_path(name).is_some() || crate::iac::is_iac_path(name)
}

/// Whether a full index descends into `rel` (a [`rel_path`]; empty = the root).
pub fn is_source_dir(rel: &str) -> bool {
    let mut prefix = String::new();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        if skip_dir(part, &prefix) {
            return false;
        }
    }
    true
}

fn skip_dir(name: &str, path: &str) -> bool {
    name.starts_with('.')
        || SKIP_DIRS.contains(&name)
        || SKIP_PATH_SUFFIXES.iter().any(|s| path.ends_with(s))
}

/// Windows refuses to overwrite a mapped file: an editor could not save while the
/// file is being indexed. So read it there. `None` for empty or unreadable files.
#[cfg(windows)]
fn map_file(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok().filter(|bytes| !bytes.is_empty())
}

/// mmap a file read-only. `None` for empty or unreadable files.
#[cfg(not(windows))]
#[allow(unsafe_code)]
fn map_file(path: &Path) -> Option<memmap2::Mmap> {
    let file = std::fs::File::open(path).ok()?;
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
    unsafe { memmap2::Mmap::map(&file).ok() }
}

/// PHP files under `root`, except in directories named in `skip`. Symlinks are not
/// followed: a cloned repository could point them anywhere on the machine.
pub fn php_files(root: &Path, skip: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if !skip.iter().any(|s| entry.file_name() == *s) {
                    stack.push(path);
                }
            } else if kind.is_file()
                && path.extension().is_some_and(|e| e == "php")
                // The index leaves larger ones out too.
                && entry
                    .metadata()
                    .is_ok_and(|m| m.len() <= crate::iac::MAX_BYTES as u64)
            {
                out.push(path);
            }
        }
    }
    out
}

/// Recursively collect files under `root`, skipping VCS/build/vendor dirs and
/// dotfiles. Errors on individual entries are skipped, not propagated.
fn discover(root: &Path) -> Vec<PathBuf> {
    walk(root).0
}

/// Every directory a full index descends into, `root` included.
pub fn source_dirs(root: &Path) -> Vec<PathBuf> {
    walk(root).1
}

fn walk(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut out = Vec::new();
    let mut dirs = Vec::new();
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
                if skip_dir(&name, &rel_path(root, &path)) {
                    continue;
                }
                stack.push(path);
            } else if ft.is_file() && is_indexed_name(&name) {
                out.push(path);
            }
        }
        dirs.push(dir);
    }
    (out, dirs)
}

#[cfg(test)]
mod tests;
