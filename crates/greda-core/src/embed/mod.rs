//! `embed` — the [`Encoder`] trait (lane E). ADR-0005 / ADR-0007.
//!
//! One trait, two implementations selected at build+runtime: a Core ML / ANE
//! shim on macOS, `ort` (ONNX Runtime) with DirectML/CUDA/CPU elsewhere. No
//! compute concern leaks into the rest of `greda-core`.
//!
//! Submodules:
//! - [`vec_store`] — sqlite-vec ANN (`ensure_vec_table` + [`vec_store::ann_search`]).
//! - [`rrf`] — reciprocal-rank fusion over the three rerank signals, with a
//!   per-signal ablation hook for lane F's nDCG@10 attribution.
//! - `ort_encoder` — the `ort` (ONNX Runtime) [`Encoder`] impl (feature `ort`).
//! - `coreml` — the Core ML / ANE Swift-shim [`Encoder`] impl
//!   (feature `compute-coreml`, macOS only).
//!
//! ## Coordinator wiring note (sqlite-vec)
//!
//! Per lane-E's SQLITE-VEC rule, the vector virtual table is NOT added to
//! `schema.rs` migrations (that would force a cross-lane schema merge). Instead
//! `Store::open` must, after opening its `rusqlite::Connection`:
//!
//! ```ignore
//! greda_core::embed::vec_store::register_vec0(); // BEFORE any Connection::open
//! // ... open the connection ...
//! greda_core::embed::vec_store::ensure_vec_table(conn)?; // creates symbol_vec
//! ```
//!
//! `register_vec0()` installs the `vec0` module as a SQLite *auto-extension*,
//! which only applies to connections opened *after* the call — so it must run
//! before `Connection::open`. See [`vec_store`] for details.

use crate::error::Result;

pub mod rrf;
pub mod vec_store;

#[cfg(feature = "ort")]
pub mod model_cache;
#[cfg(feature = "ort")]
pub mod ort_encoder;

#[cfg(feature = "remote-encoder")]
pub mod remote_encoder;

#[cfg(feature = "compute-coreml")]
pub mod coreml;

/// Embedding dimensionality. `nomic-embed-code` at fp16 → 768 dims.
pub const EMBED_DIM: usize = 768;

/// Which compute backend produced an embedding. Reported in
/// `greda://project/{name}/health` so the user always knows ANE vs CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Apple Neural Engine via the Core ML Swift shim (macOS primary).
    Ane,
    /// ONNX Runtime CoreML execution provider (macOS fallback).
    CoreMlEp,
    /// ONNX Runtime DirectML execution provider (Windows).
    DirectMl,
    /// ONNX Runtime CUDA / TensorRT execution provider (Linux + NVIDIA).
    Cuda,
    /// CPU fallback (everywhere).
    Cpu,
}

/// Encodes symbol summaries (signature + docblock + first N body lines) into
/// fixed-width vectors for ANN search.
pub trait Encoder: Send + Sync {
    /// Embed a batch of texts. Each output vector is [`EMBED_DIM`] wide.
    fn embed(&self, texts: &[&str]) -> Result<Vec<[f32; EMBED_DIM]>>;

    /// The active backend, for health reporting.
    fn backend(&self) -> Backend;
}

/// Placeholder encoder. Lane E replaces this with the Core ML shim + `ort`
/// impls, preceded by the S5 ANE-residency spike.
#[derive(Debug, Default)]
pub struct UnimplementedEncoder;

impl Encoder for UnimplementedEncoder {
    fn embed(&self, _texts: &[&str]) -> Result<Vec<[f32; EMBED_DIM]>> {
        todo!("lane E: Core ML / ort encoder (spike S5 first)")
    }

    fn backend(&self) -> Backend {
        Backend::Cpu
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_reporting_is_distinct_and_defaults_to_cpu() {
        assert_eq!(UnimplementedEncoder.backend(), Backend::Cpu);
        // The five backends must be distinct so health reporting is unambiguous.
        let all = [
            Backend::Ane,
            Backend::CoreMlEp,
            Backend::DirectMl,
            Backend::Cuda,
            Backend::Cpu,
        ];
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert_eq!(i == j, a == b);
            }
        }
    }
}
