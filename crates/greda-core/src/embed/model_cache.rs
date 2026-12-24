//! Download-on-first-use model cache (build-plan S9; ADR-0005/0008).
//!
//! ADR-0005 forbids bundling the embedding model in the binary. Instead the
//! shipped CLI resolves the default encoder (jina-embeddings-v2-base-code) from
//! the OS data dir, fetching + **SHA-256-verifying** it there the first time an
//! embedding is actually needed. BM25 works with no model, so this never runs on
//! a plain index/search — only when the caller asks for embeddings.
//!
//! The SHA-256 pin is the hard integrity gate: a byte that doesn't match the pin
//! is rejected loudly and deleted, never loaded. The URL is best-effort; if the
//! upstream file ever changes, verification fails with a clear message rather
//! than silently using a different model.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// A model asset to resolve: where to get it and the SHA-256 it must hash to.
struct Asset {
    /// Filename under the model dir.
    filename: &'static str,
    /// Best-effort source URL (HuggingFace `resolve`).
    url: &'static str,
    /// Lowercase hex SHA-256 the downloaded bytes MUST match.
    sha256: &'static str,
    /// Human size, for the disclosure message.
    approx: &'static str,
}

/// jina-embeddings-v2-base-code, ONNX fp16 (768d, the shipped default encoder).
/// SHA-256 pins were computed from the exact files S5 was measured against.
const MODEL: Asset = Asset {
    filename: "model_fp16.onnx",
    url: "https://huggingface.co/jinaai/jina-embeddings-v2-base-code/resolve/main/onnx/model_fp16.onnx",
    sha256: "1aafc4fcd63d2e6899e88402ff731e7c646c2e435048294a3cbc908a40d45d7c",
    approx: "~321 MB",
};

const TOKENIZER: Asset = Asset {
    filename: "tokenizer.json",
    url: "https://huggingface.co/jinaai/jina-embeddings-v2-base-code/resolve/main/tokenizer.json",
    sha256: "b01c78a902aa4facb2f47f95449f48e2f7bbfea5d2472ee2f6ce92323c6f86e5",
    approx: "~2.6 MB",
};

/// Directory the model cache lives in: `<data_dir>/greda/models/jina-v2-base-code`.
/// `GREDA_MODEL_DIR` overrides it (tests, air-gapped installs pointed at a share).
fn model_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("GREDA_MODEL_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let base = dirs::data_dir().ok_or_else(|| {
        tracing::error!("no OS data dir — set GREDA_MODEL_DIR to the model cache path");
        Error::NotImplemented("model cache: no data dir (set GREDA_MODEL_DIR)")
    })?;
    Ok(base.join("greda").join("models").join("jina-v2-base-code"))
}

/// Resolve the jina model + tokenizer paths, downloading + verifying on first
/// use. Returns `(model_path, tokenizer_path)`. Idempotent: a present file whose
/// SHA-256 already matches is used as-is with no network.
pub fn resolve_jina() -> Result<(PathBuf, PathBuf)> {
    let dir = model_dir()?;
    fs::create_dir_all(&dir).map_err(|e| {
        tracing::error!(error = %e, dir = %dir.display(), "create model dir failed");
        Error::NotImplemented("model cache: create dir failed")
    })?;
    let model = ensure(&dir, &MODEL)?;
    let tok = ensure(&dir, &TOKENIZER)?;
    Ok((model, tok))
}

/// The cached model + tokenizer, verified, or `None` if either is missing or
/// corrupt. Never touches the network.
pub fn cached_jina() -> Option<(PathBuf, PathBuf)> {
    let dir = model_dir().ok()?;
    let verified = |asset: &Asset| {
        let path = dir.join(asset.filename);
        (sha256_file(&path).ok()? == asset.sha256).then_some(path)
    };
    Some((verified(&MODEL)?, verified(&TOKENIZER)?))
}

/// Ensure one asset is present and SHA-256-correct under `dir`, downloading it if
/// missing or corrupt. Downloads to a temp path, verifies, then atomically renames
/// — an interrupted download never leaves a half-file at the real path.
fn ensure(dir: &Path, asset: &Asset) -> Result<PathBuf> {
    let path = dir.join(asset.filename);
    if path.exists() {
        match sha256_file(&path) {
            Ok(got) if got == asset.sha256 => return Ok(path),
            Ok(_) => {
                tracing::warn!(file = %path.display(), "cached model failed SHA-256 — re-fetching")
            }
            Err(e) => tracing::warn!(error = %e, "cannot hash cached model — re-fetching"),
        }
    }

    eprintln!(
        "greda: fetching {} ({}, first use, SHA-256 verified) → {}",
        asset.filename,
        asset.approx,
        dir.display()
    );

    let tmp = dir.join(format!("{}.part", asset.filename));
    download_verified(asset, &tmp)?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        tracing::error!(error = %e, "rename downloaded model into place failed");
        Error::NotImplemented("model cache: rename failed")
    })?;
    Ok(path)
}

/// Stream `asset.url` to `tmp`, hashing as we go; delete + error on SHA mismatch.
fn download_verified(asset: &Asset, tmp: &Path) -> Result<()> {
    let resp = ureq::get(asset.url).call().map_err(|e| {
        tracing::error!(error = %e, url = asset.url, "model download failed");
        Error::NotImplemented("model cache: download failed")
    })?;

    let mut reader = resp.into_reader();
    let mut file = fs::File::create(tmp).map_err(|e| {
        tracing::error!(error = %e, "create temp model file failed");
        Error::NotImplemented("model cache: temp create failed")
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = reader.read(&mut buf).map_err(|e| {
            let _ = fs::remove_file(tmp);
            tracing::error!(error = %e, "read model stream failed");
            Error::NotImplemented("model cache: read failed")
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        use std::io::Write;
        file.write_all(&buf[..n]).map_err(|e| {
            let _ = fs::remove_file(tmp);
            tracing::error!(error = %e, "write model file failed");
            Error::NotImplemented("model cache: write failed")
        })?;
    }

    let got = hex(&hasher.finalize());
    if got != asset.sha256 {
        let _ = fs::remove_file(tmp);
        tracing::error!(
            expected = asset.sha256,
            got = %got,
            url = asset.url,
            "model SHA-256 mismatch — upstream file changed or download corrupt; refusing to load"
        );
        return Err(Error::NotImplemented(
            "model cache: SHA-256 mismatch (refused, not loaded)",
        ));
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).map_err(|_| Error::NotImplemented("model cache: open"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|_| Error::NotImplemented("model cache: hash read"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_lowercase_and_padded() {
        assert_eq!(hex(&[0x00, 0x0f, 0xa4, 0xff]), "000fa4ff");
    }

    #[test]
    fn sha256_matches_known_vector() {
        // SHA-256("abc") — the canonical NIST test vector.
        let dir = std::env::temp_dir();
        let p = dir.join("greda-model-cache-sha-test.txt");
        fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_file(&p);
    }
}
