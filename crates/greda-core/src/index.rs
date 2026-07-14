//! `index` — the streaming index pipeline (lane A).
//!
//! Module slot pre-declared in S0 so lane A owns it without touching `lib.rs`.
//! Passes (architecture.md): discovery → structure → definitions → call sites →
//! import/package resolution → HTTP/route linking → IaC → tests → Louvain →
//! embeddings. `rayon` work-stealing pool; bounded `crossbeam` channel between
//! parse and write stages; streaming batch inserts — **never** accumulate the
//! graph in memory (flat, bounded RSS by construction).
//!
//! Lane A fills this in behind the S0 `Extractor` trait and the `graph::Store`.
