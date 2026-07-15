//! ONNX Runtime [`Encoder`] implementation (feature `ort`).
//!
//! This is the cross-platform / macOS-fallback path from ADR-0005: `ort`
//! (ONNX Runtime) with an execution provider chosen per platform — CoreML EP on
//! macOS, CPU baseline everywhere. It loads an ONNX embedding model plus its
//! `tokenizer.json`, runs the encoder, mean-pools the last hidden state over the
//! attention mask, and L2-normalizes to a [`EMBED_DIM`]-wide vector.
//!
//! The model and tokenizer are **not** bundled (ADR-0005): the caller resolves
//! them from the data dir (downloaded on first use, SHA-256 verified) and passes
//! their paths to [`OrtEncoder::from_files`].
//!
//! Error mapping: `greda_core::Error` has no dynamic-message variant and lane E
//! may not edit `error.rs`, so ort/tokenizer failures are logged via `tracing`
//! and surfaced as a static [`Error::NotImplemented`] describing the stage.

use std::sync::Mutex;

use ort::session::Session;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use super::{Backend, EMBED_DIM, Encoder};
use crate::error::{Error, Result};

/// An [`Encoder`] backed by ONNX Runtime.
///
/// The session is behind a [`Mutex`] because `Session::run` needs `&mut self`
/// while [`Encoder::embed`] only has `&self`; this also makes the encoder
/// `Sync`. ADR-0005 uses one encoder per worker, so contention is nil.
pub struct OrtEncoder {
    session: Mutex<Session>,
    tokenizer: Tokenizer,
    backend: Backend,
}

impl OrtEncoder {
    /// Build an encoder from an ONNX model file and a `tokenizer.json`.
    ///
    /// On macOS this selects the CoreML execution provider (with the Neural
    /// Engine among its compute units) and falls back to CPU if CoreML is
    /// unavailable; elsewhere it uses the CPU provider. The reported
    /// [`Backend`] reflects which EP was requested.
    pub fn from_files(
        model_path: &std::path::Path,
        tokenizer_path: &std::path::Path,
    ) -> Result<Self> {
        let tokenizer = Tokenizer::from_file(tokenizer_path).map_err(|e| {
            tracing::error!(error = %e, "failed to load tokenizer.json");
            Error::NotImplemented("ort: tokenizer load failed")
        })?;

        // Cap graph optimizations at Level1 (Basic). ONNX Runtime's Level2
        // SimplifiedLayerNormFusion crashes on this jina fp16 export (inserts an
        // fp16 cast then can't resolve the fused node's input name) — a known
        // fusion/fp16 interaction, not a model defect. Basic opts are enough.
        let builder = Session::builder()
            .map_err(|e| ort_err("session builder", e))?
            .with_optimization_level(ort::session::builder::GraphOptimizationLevel::Level1)
            .map_err(|e| ort_err("optimization level", e.into()))?;

        #[cfg(target_os = "macos")]
        let (mut builder, backend) = {
            use ort::ep::CoreML;
            use ort::ep::coreml::ComputeUnits;
            let b = builder
                .with_execution_providers([CoreML::default()
                    .with_compute_units(ComputeUnits::All)
                    .build()])
                .map_err(|e| ort_err("coreml EP registration", e.into()))?;
            (b, Backend::CoreMlEp)
        };
        #[cfg(not(target_os = "macos"))]
        let (mut builder, backend) = (builder, Backend::Cpu);

        let session = builder
            .commit_from_file(model_path)
            .map_err(|e| ort_err("commit_from_file", e))?;

        Ok(Self {
            session: Mutex::new(session),
            tokenizer,
            backend,
        })
    }
}

impl Encoder for OrtEncoder {
    fn embed(&self, texts: &[&str]) -> Result<Vec<[f32; EMBED_DIM]>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        // Tokenize the batch and right-pad to the longest sequence.
        let encodings = self
            .tokenizer
            .encode_batch(texts.to_vec(), true)
            .map_err(|e| {
                tracing::error!(error = %e, "tokenizer.encode_batch failed");
                Error::NotImplemented("ort: tokenization failed")
            })?;
        let batch = encodings.len();
        let seq = encodings
            .iter()
            .map(|e| e.get_ids().len())
            .max()
            .unwrap_or(0);

        let mut input_ids = vec![0i64; batch * seq];
        let mut attention_mask = vec![0i64; batch * seq];
        for (b, enc) in encodings.iter().enumerate() {
            let ids = enc.get_ids();
            let mask = enc.get_attention_mask();
            for t in 0..ids.len() {
                input_ids[b * seq + t] = i64::from(ids[t]);
                attention_mask[b * seq + t] = i64::from(mask[t]);
            }
        }

        let shape = [batch as i64, seq as i64];
        let ids_tensor =
            Tensor::from_array((shape, input_ids)).map_err(|e| ort_err("input_ids tensor", e))?;
        let mask_tensor = Tensor::from_array((shape, attention_mask.clone()))
            .map_err(|e| ort_err("attention_mask tensor", e))?;

        // `SessionOutputs` borrows the session, so run, extract, and pool all
        // while holding the lock; `result` is owned and outlives the guard.
        let mut session = self
            .session
            .lock()
            .map_err(|_| Error::NotImplemented("ort: session mutex poisoned"))?;
        let outputs = session
            .run(ort::inputs![
                "input_ids" => ids_tensor,
                "attention_mask" => mask_tensor,
            ])
            .map_err(|e| ort_err("session.run", e))?;

        // The first output is the token-level last hidden state
        // [batch, seq, hidden]. Mean-pool over masked tokens, then L2-normalize.
        let (out_shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| ort_err("extract last_hidden_state", e))?;
        let hidden = out_shape
            .iter()
            .next_back()
            .map(|&d| d as usize)
            .unwrap_or(0);
        if hidden != EMBED_DIM {
            tracing::error!(hidden, "ort model hidden size != EMBED_DIM");
            return Err(Error::NotImplemented(
                "ort: model hidden size does not match EMBED_DIM (768)",
            ));
        }

        let mut result = Vec::with_capacity(batch);
        for b in 0..batch {
            let mut pooled = [0.0f32; EMBED_DIM];
            let mut count = 0.0f32;
            for t in 0..seq {
                if attention_mask[b * seq + t] == 0 {
                    continue;
                }
                count += 1.0;
                let base = (b * seq + t) * hidden;
                for (h, slot) in pooled.iter_mut().enumerate() {
                    *slot += data[base + h];
                }
            }
            if count > 0.0 {
                for slot in pooled.iter_mut() {
                    *slot /= count;
                }
            }
            l2_normalize(&mut pooled);
            result.push(pooled);
        }
        Ok(result)
    }

    fn backend(&self) -> Backend {
        self.backend
    }
}

fn l2_normalize(v: &mut [f32; EMBED_DIM]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

/// Log an ort error at `stage` and map it to a static core error.
fn ort_err(stage: &'static str, e: ort::Error) -> Error {
    tracing::error!(stage, error = %e, "ort failure");
    Error::NotImplemented("ort: onnxruntime call failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real end-to-end embedding. Gated behind `#[ignore]` and env vars so CI
    /// stays green without a downloaded model / onnxruntime runtime.
    ///
    /// Run with:
    /// ```sh
    /// GREDA_TEST_ONNX_MODEL=/path/model.onnx \
    /// GREDA_TEST_TOKENIZER=/path/tokenizer.json \
    ///   cargo test -p greda-core --features ort -- --ignored ort_real_embedding
    /// ```
    #[test]
    #[ignore = "needs a downloaded ONNX model + onnxruntime; set GREDA_TEST_ONNX_MODEL / GREDA_TEST_TOKENIZER"]
    fn ort_real_embedding_produces_normalized_768d() {
        let model = std::env::var("GREDA_TEST_ONNX_MODEL").expect("GREDA_TEST_ONNX_MODEL");
        let tok = std::env::var("GREDA_TEST_TOKENIZER").expect("GREDA_TEST_TOKENIZER");
        let enc = OrtEncoder::from_files(std::path::Path::new(&model), std::path::Path::new(&tok))
            .expect("build encoder");

        let out = enc
            .embed(&["fn add(a: i32, b: i32) -> i32 { a + b }"])
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), EMBED_DIM);
        let norm: f32 = out[0].iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!(
            (norm - 1.0).abs() < 1e-3,
            "expected L2-normalized vector, got norm {norm}"
        );
    }
}
