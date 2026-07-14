//! `semantics` — real-LSP resolution (lane D). ADR-0004.
//!
//! Resolves a syntactic call site into type-resolved edges by driving a real
//! language server. Every returned edge is provenance-tagged; the resolver
//! promotes `syntactic` edges to `lsp` and caches by `content_hash`.

use crate::model::EdgeRecord;

/// A reference to the node being resolved. The resolver needs enough to locate
/// the symbol in the file and to key its cache.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeRef {
    /// Node row id in the project database.
    pub id: i64,
    /// Qualified name of the symbol.
    pub qname: String,
    /// Repo-relative file path.
    pub file: String,
    pub start_line: u32,
    /// Content hash of the defining file — the cache key.
    pub content_hash: Option<String>,
}

/// Resolves a node's outgoing edges to a higher provenance tier.
pub trait Resolver {
    /// Return provenance-tagged edges for `node`. Implementors emit edges at
    /// `Provenance::Lsp` (or `Heuristic` for the long-tail fallback).
    fn resolve(&self, node: &NodeRef) -> Vec<EdgeRecord>;
}

/// Placeholder resolver. Lane D replaces this with a pooled JSON-RPC LSP client
/// (max 3, idle-reaped at 90 s), preceded by the S4 intelephense spike.
#[derive(Debug, Default)]
pub struct UnimplementedResolver;

impl Resolver for UnimplementedResolver {
    fn resolve(&self, _node: &NodeRef) -> Vec<EdgeRecord> {
        todo!("lane D: real-LSP resolution (spike S4 first)")
    }
}
