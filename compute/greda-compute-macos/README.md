# greda-compute-macos

The Core ML / Apple Neural Engine compute shim for Greda (ADR-0005 / ADR-0007).

A small Swift package that compiles to a **C-ABI dynamic library**
(`libGredaComputeMacOS.dylib`) wrapping a Core ML embedding model with
`MLComputeUnits.all`, so the Rust engine can reach the ANE without linking
Swift/ObjC into `greda-core`.

## Status (S5 spike verdict)

The Core ML conversion of `nomic-embed-code` (a **7B** qwen2 model) is
**DEFERRED** — see `docs/spikes/s5-ane.md`. The active embedding backend is
`ort` + the CoreML execution provider. This shim is the disposable ANE path
ADR-0007 describes: it compiles, links, and is FFI-bound today
(`greda_core::embed::coreml`, feature `compute-coreml`), and becomes live once a
validated, ANE-resident `.mlmodelc` exists.

## C ABI

See `include/greda_compute.h`. Three symbols, exported via Swift `@_cdecl`:

```
void*   greda_compute_init(const char *model_path);
int32_t greda_compute_embed(void *ctx, const uint8_t *text, size_t len, float *out);
void    greda_compute_free(void *ctx);
```

`out` receives `GREDA_EMBED_DIM` (768) L2-normalized floats. A context is not
thread-safe: use one per worker (the Rust binding serializes with a `Mutex`).

## Build

```sh
swift build -c release
# → .build/release/libGredaComputeMacOS.dylib
```

## Linking into greda-core (`build.rs`, coordinator-owned)

`crates/greda-core/src/embed/coreml.rs` links `GredaComputeMacOS` via `#[link]`.
`cargo check --features compute-coreml` type-checks with no dylib present, but a
real build/link needs the search path. Because lane E may not add
`crates/greda-core/build.rs`, the coordinator adds one, gated on the feature:

```rust
// crates/greda-core/build.rs
fn main() {
    if std::env::var("CARGO_FEATURE_COMPUTE_COREML").is_ok() {
        // Assumes `swift build -c release` already ran in compute/greda-compute-macos.
        println!("cargo:rustc-link-search=native=compute/greda-compute-macos/.build/release");
        println!("cargo:rustc-link-lib=dylib=GredaComputeMacOS");
        println!("cargo:rustc-link-lib=framework=CoreML");
        println!("cargo:rustc-link-lib=framework=Foundation");
        // At runtime the dylib must be discoverable (rpath / DYLD_LIBRARY_PATH,
        // or embed it in the app bundle's Frameworks and set @rpath).
    }
}
```

For distribution the dylib must be codesigned and bundled in the macOS app's
`Frameworks/` with an `@rpath` install name; the engine binary gets a matching
`LC_RPATH`. Not required for local `swift build` + test runs.
