//! `parse` — tree-sitter extraction (lane A).
//!
//! Extraction is driven by own-authored tree-sitter queries (`.scm`), not
//! hand-written per-language walkers. The [`Extractor`] turns a parsed syntax
//! tree into a flat stream of [`GraphOp`]s for the bounded-channel writer.

use crate::model::GraphOp;

/// Turns a parsed tree + source bytes into graph operations. One implementor
/// per language (or one query-driven implementor parameterised by grammar).
pub trait Extractor {
    /// Extract nodes and (syntactic) edges from a parsed tree.
    ///
    /// `src` is the mmap'd file contents the `tree` was parsed from; extraction
    /// works on `&[u8]` and interns identifiers rather than allocating a
    /// `String` per token.
    fn extract(&self, tree: &tree_sitter::Tree, src: &[u8]) -> Vec<GraphOp>;
}

/// Placeholder extractor. Lane A replaces this with query-driven extractors for
/// PHP + Blade first, then TS/TSX, Python, Go.
#[derive(Debug, Default)]
pub struct UnimplementedExtractor;

impl Extractor for UnimplementedExtractor {
    fn extract(&self, _tree: &tree_sitter::Tree, _src: &[u8]) -> Vec<GraphOp> {
        todo!("lane A: query-driven tree-sitter extraction")
    }
}
