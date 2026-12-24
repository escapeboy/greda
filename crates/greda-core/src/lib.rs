//! `greda-core` — the Greda code-intelligence engine core.
//!
//! Module map mirrors the architecture:
//! `parse` · `graph` · `query` · `semantics` · `embed` · `index` · `layout`.
//!
//! S0 fixes the schema (with `edges.provenance` + `edges.confidence` present)
//! and the trait boundaries — [`parse::Extractor`], [`embed::Encoder`],
//! [`query::QueryEngine`], [`layout::Layout`] (and `Resolver`, in the separate
//! `greda-semantics` crate) — so lanes A–F build against a stable contract.

pub mod artefact;
pub mod blast;
pub mod community;
pub mod embed;
pub mod error;
pub mod graph;
pub mod iac;
pub mod index;
pub mod layout;
pub mod model;
pub mod otel;
pub mod parse;
pub mod pipeline;
pub mod query;
pub mod registry;
pub mod routes;
pub mod schema;
pub mod search;
pub mod trace;
pub mod usages;
pub mod watch;
// `semantics` (real-LSP resolution) lives in its own crate, `greda-semantics`,
// so the referee crate (`greda-bench`) cannot depend on it — the system under
// test may never produce its own ground truth (M0 integrity boundary, ADR-0004).

pub use error::{Error, Result};
pub use model::{EdgeRecord, EdgeType, GraphOp, NodeLabel, NodeRecord, Provenance};

/// Version of the `greda-core` crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_applies_to_current_version() {
        let store = graph::Store::open_in_memory().expect("open in-memory db");
        assert_eq!(store.schema_version().unwrap(), schema::SCHEMA_VERSION);
        assert_eq!(store.node_count().unwrap(), 0);
        assert_eq!(store.edge_count().unwrap(), 0);
    }

    #[test]
    fn edges_table_has_provenance_and_confidence() {
        // The load-bearing S0 invariant (architecture.md): these columns must
        // exist from commit one. Retrofitting them later is a rewrite.
        let store = graph::Store::open_in_memory().unwrap();
        let cols: Vec<String> = store
            .conn()
            .prepare("SELECT name FROM pragma_table_info('edges')")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert!(
            cols.iter().any(|c| c == "provenance"),
            "edges.provenance missing"
        );
        assert!(
            cols.iter().any(|c| c == "confidence"),
            "edges.confidence missing"
        );
    }

    #[test]
    fn provenance_trust_ordering_is_ascending() {
        // min_provenance filtering relies on this derived ordering.
        use Provenance::*;
        assert!(Heuristic < Syntactic);
        assert!(Syntactic < Lsp);
        assert!(Lsp < Runtime);
    }
}
