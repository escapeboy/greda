//! Core ML / ANE [`Encoder`] via the `greda-compute-macos` Swift shim
//! (feature `compute-coreml`, macOS only). ADR-0005 / ADR-0007.
//!
//! This is the FFI binding to the C ABI declared in
//! `compute/greda-compute-macos/include/greda_compute.h`. The shim wraps a
//! Core ML model with `MLComputeUnits.all` so Core ML can place the encoder on
//! the Apple Neural Engine. The rest of `greda-core` sees only [`Encoder`].
//!
//! ## build.rs note (for the coordinator)
//!
//! This module links the `GredaComputeMacOS` dylib via `#[link]`. `cargo check`
//! type-checks it with no dylib present, but *building/linking* needs the
//! search path. Because lane E may not add `crates/greda-core/build.rs`, the
//! coordinator adds one, gated on the feature, along the lines of:
//!
//! ```ignore
//! // crates/greda-core/build.rs
//! fn main() {
//!     if std::env::var("CARGO_FEATURE_COMPUTE_COREML").is_ok() {
//!         // Build the Swift package first: `swift build -c release` in
//!         // compute/greda-compute-macos, then point the linker at it:
//!         println!("cargo:rustc-link-search=native=compute/greda-compute-macos/.build/release");
//!         println!("cargo:rustc-link-lib=dylib=GredaComputeMacOS");
//!         // Core ML frameworks the shim needs at link/run time:
//!         println!("cargo:rustc-link-lib=framework=CoreML");
//!         println!("cargo:rustc-link-lib=framework=Foundation");
//!     }
//! }
//! ```
//!
//! See `compute/greda-compute-macos/README.md` for the full build/sign recipe.

// FFI to a hand-written, ABI-stable C surface; every unsafe use is documented
// at the call site. Scoped to this module so the workspace `unsafe_code = warn`
// lint still guards the rest of the crate.
#![allow(unsafe_code)]

use std::ffi::{CString, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Mutex;

use super::{Backend, EMBED_DIM, Encoder};
use crate::error::{Error, Result};

#[link(name = "GredaComputeMacOS")]
unsafe extern "C" {
    fn greda_compute_init(model_path: *const c_char) -> *mut c_void;
    fn greda_compute_embed(
        ctx: *mut c_void,
        text: *const u8,
        text_len: usize,
        out: *mut f32,
    ) -> i32;
    fn greda_compute_free(ctx: *mut c_void);
}

/// Owns the opaque Core ML context pointer returned by the shim.
struct CtxHandle(*mut c_void);

// SAFETY: the pointer is only ever dereferenced (by the shim) while the
// enclosing `Mutex` is held, so it is never accessed concurrently; the shim's
// context wraps an `MLModel`, which is safe to move between threads.
unsafe impl Send for CtxHandle {}

/// An [`Encoder`] that runs a Core ML model on the Apple Neural Engine.
///
/// The context is behind a [`Mutex`] because the shim's context is not
/// thread-safe; ADR-0005 uses one encoder per worker so contention is nil.
pub struct CoreMlAneEncoder {
    ctx: Mutex<CtxHandle>,
}

impl CoreMlAneEncoder {
    /// Load a compiled Core ML model (`.mlmodelc`) with `MLComputeUnits.all`.
    pub fn new(model_path: &Path) -> Result<Self> {
        let c_path = CString::new(model_path.as_os_str().as_bytes())
            .map_err(|_| Error::NotImplemented("coreml: model path has interior NUL"))?;

        // SAFETY: `c_path` is a valid NUL-terminated C string that outlives the
        // call; the shim copies/loads from it and returns an owned pointer or
        // null on failure.
        let ctx = unsafe { greda_compute_init(c_path.as_ptr()) };
        if ctx.is_null() {
            return Err(Error::NotImplemented("coreml: shim init failed"));
        }
        Ok(Self {
            ctx: Mutex::new(CtxHandle(ctx)),
        })
    }
}

impl Encoder for CoreMlAneEncoder {
    fn embed(&self, texts: &[&str]) -> Result<Vec<[f32; EMBED_DIM]>> {
        let guard = self
            .ctx
            .lock()
            .map_err(|_| Error::NotImplemented("coreml: context mutex poisoned"))?;
        let ctx = guard.0;

        let mut out = Vec::with_capacity(texts.len());
        for &text in texts {
            let mut buf = [0.0f32; EMBED_DIM];
            // SAFETY: `ctx` is a live context (checked non-null at construction,
            // freed only in Drop); `text` bytes are valid for `text.len()`; the
            // shim writes exactly `EMBED_DIM` floats into `buf`, which has that
            // capacity. The Mutex guard serializes access.
            let code =
                unsafe { greda_compute_embed(ctx, text.as_ptr(), text.len(), buf.as_mut_ptr()) };
            if code != 0 {
                tracing::error!(code, "coreml shim embed returned error");
                return Err(Error::NotImplemented("coreml: shim embed failed"));
            }
            out.push(buf);
        }
        Ok(out)
    }

    fn backend(&self) -> Backend {
        Backend::Ane
    }
}

impl Drop for CoreMlAneEncoder {
    fn drop(&mut self) {
        if let Ok(guard) = self.ctx.lock() {
            // SAFETY: `guard.0` was returned by `greda_compute_init` and has not
            // been freed; the shim tolerates being called once per context.
            unsafe { greda_compute_free(guard.0) };
        }
    }
}
