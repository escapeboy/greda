//! Remote [`Encoder`] over an OpenAI-compatible `/v1/embeddings` endpoint (ADR-0010).
//!
//! One impl covers self-hosted (HF TEI, runpod, own GPU box) and third-party
//! (OpenAI, Voyage) backends — they all speak the same `{model, input:[...]}` →
//! `{data:[{embedding:[...]}]}` shape. Local stays the DEFAULT; this is only ever
//! active because the user explicitly configured it, and the active backend is
//! reported in health with a "code leaves the machine" disclosure.
//!
//! The API key comes from the caller (OS keystore / env), never a dotfile. The
//! embedding dimension MUST match [`EMBED_DIM`] — a model with a different width
//! cannot share the `symbol_vec` schema, so a mismatch is a hard error, not a
//! silent truncation.

use super::{Backend, EMBED_DIM, Encoder};
use crate::error::{Error, Result};

/// An [`Encoder`] that calls a remote OpenAI-compatible embeddings endpoint.
pub struct RemoteEncoder {
    endpoint: String,
    model: String,
    api_key: Option<String>,
    agent: ureq::Agent,
}

impl RemoteEncoder {
    /// `endpoint` is the full URL (e.g. `https://host/v1/embeddings`). `api_key` is
    /// sent as a Bearer token when present (self-hosted endpoints often need none).
    pub fn new(
        endpoint: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(120))
            .build();
        Self {
            endpoint: endpoint.into(),
            model: model.into(),
            api_key,
            agent,
        }
    }
}

impl Encoder for RemoteEncoder {
    fn embed(&self, texts: &[&str]) -> Result<Vec<[f32; EMBED_DIM]>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let body = serde_json::json!({ "model": self.model, "input": texts });
        // Retry with linear backoff: hosted endpoints under concurrent load return
        // transient 429/503/timeouts. A single request failure must not abort a whole
        // index — try a few times before giving up.
        let mut last_err = String::new();
        let mut resp = None;
        for attempt in 0..5u32 {
            let mut req = self
                .agent
                .post(&self.endpoint)
                .set("Content-Type", "application/json");
            if let Some(key) = &self.api_key {
                req = req.set("Authorization", &format!("Bearer {key}"));
            }
            match req.send_json(body.clone()) {
                Ok(r) => {
                    resp = Some(r);
                    break;
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let body = resp.into_string().unwrap_or_default();
                    last_err = format!(
                        "HTTP {code}: {}",
                        body.chars().take(200).collect::<String>()
                    );
                    // 4xx (except 429) is a request-shape problem — retrying won't help.
                    if (400..500).contains(&code) && code != 429 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(
                        500 * u64::from(attempt + 1),
                    ));
                }
                Err(e) => {
                    last_err = e.to_string();
                    std::thread::sleep(std::time::Duration::from_millis(
                        500 * u64::from(attempt + 1),
                    ));
                }
            }
        }
        let resp = resp.ok_or_else(|| {
            tracing::error!(error = %last_err, endpoint = %self.endpoint, "remote embeddings request failed after retries");
            Error::NotImplemented("remote: embeddings request failed")
        })?;
        let parsed: EmbeddingsResponse = resp.into_json().map_err(|e| {
            tracing::error!(error = %e, "remote embeddings: response decode failed");
            Error::NotImplemented("remote: response decode failed")
        })?;
        if parsed.data.len() != texts.len() {
            tracing::error!(
                got = parsed.data.len(),
                want = texts.len(),
                "remote embeddings count mismatch"
            );
            return Err(Error::NotImplemented("remote: embedding count mismatch"));
        }
        let mut out = Vec::with_capacity(parsed.data.len());
        for item in parsed.data {
            if item.embedding.len() != EMBED_DIM {
                tracing::error!(
                    got = item.embedding.len(),
                    want = EMBED_DIM,
                    "remote embedding dim mismatch"
                );
                return Err(Error::NotImplemented("remote: embedding dim != EMBED_DIM"));
            }
            let mut v = [0f32; EMBED_DIM];
            v.copy_from_slice(&item.embedding);
            l2_normalize(&mut v);
            out.push(v);
        }
        Ok(out)
    }

    fn backend(&self) -> Backend {
        // Remote encoders run off-device; report CPU so health never implies a local
        // accelerator. ADR-0010's health line names the actual remote host separately.
        Backend::Cpu
    }
}

#[derive(serde::Deserialize)]
struct EmbeddingsResponse {
    data: Vec<EmbeddingItem>,
}

#[derive(serde::Deserialize)]
struct EmbeddingItem {
    embedding: Vec<f32>,
}

/// L2-normalize in place so cosine == dot, matching [`super::ort_encoder`].
fn l2_normalize(v: &mut [f32; EMBED_DIM]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}
