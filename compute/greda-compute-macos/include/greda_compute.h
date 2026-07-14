/*
 * greda_compute.h — C ABI of the Greda Core ML / ANE compute shim (ADR-0007).
 *
 * The Swift package `GredaComputeMacOS` exports these three symbols via
 * `@_cdecl`. The Rust engine binds them in `greda_core::embed::coreml` behind
 * the `compute-coreml` feature. This header documents the contract; it is not
 * compiled by SwiftPM (the exports come from Swift), and Rust declares the
 * `extern "C"` block itself rather than #including this file.
 *
 * Threading: a context is NOT thread-safe. Use one context per worker, or
 * serialize calls. `greda_compute_embed` must not be called after
 * `greda_compute_free`.
 */
#ifndef GREDA_COMPUTE_H
#define GREDA_COMPUTE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Output embedding width — must match greda_core::embed::EMBED_DIM. */
#define GREDA_EMBED_DIM 768

/* Status codes returned by greda_compute_embed. */
#define GREDA_OK 0
#define GREDA_ERR_NULL_CTX 1
#define GREDA_ERR_BAD_UTF8 2
#define GREDA_ERR_PREDICTION 3
#define GREDA_ERR_OUTPUT_SHAPE 4

/*
 * Load a compiled Core ML model (.mlmodelc) with MLComputeUnits.all so Core ML
 * may place the encoder on the Apple Neural Engine. Returns an opaque context
 * pointer, or NULL on failure (bad path / model load error).
 */
void *greda_compute_init(const char *model_path);

/*
 * Embed one UTF-8 text. `text`/`text_len` is the input; `out` must point to at
 * least GREDA_EMBED_DIM floats, which are overwritten with the (L2-normalized)
 * embedding. Returns GREDA_OK (0) on success or a GREDA_ERR_* code.
 */
int32_t greda_compute_embed(void *ctx, const uint8_t *text, size_t text_len, float *out);

/* Release a context created by greda_compute_init. Safe to pass NULL. */
void greda_compute_free(void *ctx);

#ifdef __cplusplus
}
#endif

#endif /* GREDA_COMPUTE_H */
