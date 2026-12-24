//! `semantics` — real-LSP resolution (lane D). ADR-0004.
//!
//! Resolves a syntactic reference (a call site / type use) into type-resolved
//! edges by **driving a real language server** — Greda does *not* reimplement
//! type resolution (ADR-0004). Every returned edge is provenance-tagged: an
//! edge intelephense resolved is emitted at [`Provenance::Lsp`]; the textual
//! long-tail fallback is emitted at [`Provenance::Heuristic`], **clearly
//! labelled** and never disguised as a real edge.
//!
//! The day-1 S4 spike ([`docs/spikes/s4-intelephense.md`]) confirmed intelephense
//! resolves Laravel facades (5/5) and container bindings, with 100% precision on
//! the edges it emits — so this module was built on a green foundation.
//!
//! Module layout:
//! - [`jsonrpc`] — Content-Length framing over pipes (unit-tested, no server).
//! - [`client`] — one `intelephense --stdio` child spoken to with `lsp-types`.
//! - [`pool`] — a bounded, idle-reaped pool of those children (max 3, 90 s).
//! - [`resolver`] — [`LspResolver`], the [`Resolver`] impl with a content-hash cache.

use greda_core::model::EdgeRecord;

pub mod client;
pub mod framework;
pub mod hover;
pub mod jsonrpc;
pub mod laravel;
pub mod pool;
pub mod resolver;
pub mod scip;
pub mod scoped;

/// What the passes on top of the structural graph added.
#[derive(Debug, Default, serde::Serialize)]
pub struct Passes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<framework::FrameworkResolve>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scip: Option<scip::ScipImport>,
}

/// Run on a freshly built graph: the framework pass if asked for, and the import
/// of `index.scip` if the repository has one. An unreadable `index.scip` is
/// reported in the log; the graph is complete without it.
pub fn run_passes(
    root: &std::path::Path,
    store: &greda_core::graph::Store,
    framework: bool,
) -> greda_core::Result<Passes> {
    let framework = framework
        .then(|| framework::resolve_framework(root, store))
        .transpose()?;
    let scip = scip::import_if_present(root, store).unwrap_or_else(|e| {
        tracing::warn!("index.scip was not imported: {e}");
        None
    });
    Ok(Passes { framework, scip })
}

pub use laravel::{LaravelMaps, Via};
pub use pool::LspPool;
pub use resolver::LspResolver;
pub use scoped::{ResolvedEdge, ScopedResolution, resolve_scoped};

/// A reference to be resolved: a position in a file, inside an owning symbol.
///
/// The resolver drives `textDocument/definition` + `textDocument/hover` at
/// (`file`, `start_line`, `start_col`) and emits edges **from** [`qname`] (the
/// owning symbol) **to** whatever the language server resolves the reference to.
///
/// [`content_hash`] is the cache key: a resolution is valid for a given file
/// content regardless of the file's path, so it survives moves and branch
/// switches (architecture.md — `nodes.content_hash`).
///
/// [`qname`]: NodeRef::qname
/// [`content_hash`]: NodeRef::content_hash
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRef {
    /// Node row id in the project database.
    pub id: i64,
    /// Qualified name of the owning symbol — becomes `src_qname` on emitted edges.
    pub qname: String,
    /// Repo-relative file path.
    pub file: String,
    /// 1-based line of the reference token (as stored by the parse lane).
    pub start_line: u32,
    /// 0-based UTF-16 column of the reference token — the LSP cursor position.
    /// Late-added to the S0 shape: a language server needs a precise column, and
    /// no other lane constructs `NodeRef` yet, so this is non-breaking.
    pub start_col: u32,
    /// Content hash of the defining file — the cache key. `None` disables caching.
    pub content_hash: Option<String>,
}

/// Resolves a reference's outgoing edges to a higher provenance tier.
///
/// Object-safe by construction (`&self`, no generics) so `&dyn Resolver` works —
/// the S0 gate depends on this.
pub trait Resolver {
    /// Return provenance-tagged edges for `node`. Type-resolved edges are emitted
    /// at [`Provenance::Lsp`](greda_core::model::Provenance::Lsp); the long-tail
    /// textual fallback at [`Provenance::Heuristic`](greda_core::model::Provenance::Heuristic).
    /// Never panics and never blocks unboundedly — failure yields an empty (or
    /// heuristic) result, not a hang.
    fn resolve(&self, node: &NodeRef) -> Vec<EdgeRecord>;
}

/// Placeholder resolver retained for lanes/gates that only need the trait to
/// exist and be object-safe. Superseded at call sites by [`LspResolver`].
#[derive(Debug, Default)]
pub struct UnimplementedResolver;

impl Resolver for UnimplementedResolver {
    fn resolve(&self, _node: &NodeRef) -> Vec<EdgeRecord> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolver_is_object_safe() {
        // The S0 invariant greda-bench's gate relies on.
        let r: &dyn Resolver = &UnimplementedResolver;
        let node = NodeRef {
            id: 1,
            qname: "A::b".into(),
            file: "a.php".into(),
            start_line: 1,
            start_col: 0,
            content_hash: None,
        };
        assert!(r.resolve(&node).is_empty());
    }
}
