//! `index` — the streaming index pipeline (lane A).
//!
//! `rayon` work-stealing pool over the discovered file list; a bounded
//! `crossbeam` channel between the parse stage (many workers) and a single write
//! stage. Parsers are reused per worker thread; files are mmap'd and parsed on
//! `&[u8]`. The channel is bounded, so a slow writer applies backpressure and the
//! number of in-flight [`GraphOp`] batches — hence RSS — stays flat regardless of
//! corpus size (the S1 invariant). Nothing accumulates the whole graph: each
//! file's op vector is written then dropped.
//!
//! Pass coverage at this tier: discovery → structure → definitions → call sites →
//! (syntactic) import edges. Import/package *resolution*, HTTP/route linking, IaC,
//! tests, Louvain and embeddings are later lanes/passes.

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

/// Outcome of an index run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexStats {
    /// Source files discovered and dispatched for extraction.
    pub files: usize,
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

    // The writer thread owns the `Store` (rusqlite `Connection` is `Send`, not
    // `Sync`); rayon workers only produce op batches and never touch the DB.
    let (nodes, edges) = std::thread::scope(|scope| -> Result<(i64, i64)> {
        let (tx, rx) = bounded::<Vec<GraphOp>>(256);
        let writer = scope.spawn(move || -> Result<(i64, i64)> {
            let mut w = GraphWriter::new();
            while let Ok(ops) = rx.recv() {
                for op in &ops {
                    w.apply(store.conn(), op)?;
                }
            }
            w.finish(store.conn())?;
            Ok((store.node_count()?, store.edge_count()?))
        });

        files.par_iter().for_each_with(tx.clone(), |tx, path| {
            if let Some(ops) = extract_file(&registry, root, path) {
                // Send blocks when the channel is full → backpressure → flat RSS.
                let _ = tx.send(ops);
            }
        });
        drop(tx);

        writer.join().expect("index writer thread panicked")
    })?;

    Ok(IndexStats {
        files: files.len(),
        nodes,
        edges,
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
