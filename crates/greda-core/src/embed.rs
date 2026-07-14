//! `embed` — the [`Encoder`] trait (lane E). ADR-0005 / ADR-0007.
//!
//! One trait, two implementations selected at build+runtime: a Core ML / ANE
//! shim on macOS, `ort` (ONNX Runtime) with DirectML/CUDA/CPU elsewhere. No
//! compute concern leaks into the rest of `greda-core`.

use crate::error::Result;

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
