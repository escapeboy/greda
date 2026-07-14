# ADR-0007 — Compute shim and UI topology

**Status:** Accepted · **Date:** 2026-07-14

## Context

Two problems fall out of [[projects/greda/docs/adr/0001-rust-engine|ADR-0001]]:

1. **Rust cannot reach the Apple Neural Engine.** Core ML is an ObjC/Swift API. The ANE is the largest single capability delta over upstream ([[projects/greda/docs/adr/0005-embeddings|ADR-0005]]) and it must survive the language choice.
2. **"Native UI client per platform" is a promise that scales badly.** Three UI codebases, solo, is how a project dies.

## Decision

### Compute shim

```
greda-compute-macos    Swift package → dylib, C ABI
                       greda_compute_init(model_path) -> *ctx
                       greda_compute_embed(*ctx, *const u8, len, *mut f32) -> i32
                       greda_compute_free(*ctx)
```

~300 lines of Swift wrapping Core ML with `MLComputeUnits.all`. Linked by the engine **only on `target_os = "macos"`**, behind a `compute-coreml` Cargo feature.

Every other platform (and macOS fallback if Core ML conversion misbehaves) uses **`ort`** — ONNX Runtime — with execution providers: CoreML EP (macOS fallback), DirectML (Windows), CUDA/TensorRT (Linux+NVIDIA), CPU (everywhere).

The engine sees one trait:

```rust
trait Encoder: Send + Sync {
    fn embed(&self, texts: &[&str]) -> Result<Vec<[f32; 768]>>;
    fn backend(&self) -> Backend;   // reported in greda://project/{}/health
}
```

Two implementations. The rest of the codebase does not know which one it has. **No compute concern leaks into `greda-core`.**

### UI topology

| Platform | Client | Status |
|---|---|---|
| **macOS** | `greda-ui-macos` — SwiftUI, XPC-free (talks to the engine over the loopback admin API, exactly like `svod-ui-macos`) | **First-class.** Everything in [[projects/greda/docs/ux-design\|ux-design]]. |
| **Linux / Windows** | CLI + **built-in web UI served by the engine** (`greda --ui`, `127.0.0.1:7748`) | Shipped. Same graph views, no system integration. |
| Windows native (WinUI 3) | — | **Not built.** Only if there is paid demand. |
| Linux native (GTK4) | — | **Not built.** Ever, probably. |

## Rationale

### On the shim

Isolating the platform-specific accelerator behind a C ABI and a trait is the standard shape and it costs almost nothing. The alternative — writing the engine in Swift so it can call Core ML directly — trades a 300-line shim for ARC in the parse hot loop and a bad Linux/Windows story. Wrong trade by two orders of magnitude.

The shim also means the ANE path is **independently testable and independently disposable**. If Core ML conversion of the encoder proves brittle (a real risk — ADR-0005), delete the shim, keep `ort` with the CoreML EP, lose maybe 30% throughput, and the product still works. That optionality is the whole point of the boundary.

### On not building three UIs

The temptation is symmetry: "cross-platform engine, therefore cross-platform UI". Resist it.

- The macOS UI's actual value is **system integration** — Spotlight, App Intents, Quick Look, Services menu, editor deep links. None of that ports. A WinUI 3 client would be a graph viewer with none of the things that make the macOS client worth opening.
- Linux and Windows users of a code-intelligence MCP server are, overwhelmingly, **agent users**. They live in Claude Code / Codex / a terminal. The MCP surface *is* their client. The web UI is a bonus.
- Upstream ships exactly this shape (headless default, `--ui` variant with an embedded frontend) and it is the right call. Copy it.

**The honest version, stated once so it is not relitigated:** Greda is a macOS product with a cross-platform engine. It is not a cross-platform product. Anyone on Linux gets a first-class *agent* experience and a second-class *human* experience. That is the correct allocation of one person's time.

## Consequences

- `greda-core` has zero platform-conditional code except the `Encoder` impl selection.
- The web UI (Rust → served from the binary, embedded via `rust-embed`) is built in S7 alongside the macOS app, sharing the same layout algorithms compiled to WASM. **One layout implementation, two renderers.** This is worth the small extra effort in S2 (keep Sugiyama in `greda-core`, not in Swift).
- CI must build: `aarch64-apple-darwin` (+ Swift shim), `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-pc-windows-msvc`.

## Rejected alternatives

| Option | Why not |
|---|---|
| Swift engine so Core ML is native | ARC hot loop; poor Linux/Windows daemon story; manual grammar vendoring. See ADR-0001. |
| Tauri shell for all three platforms | One UI codebase — but a web view, which means throwing away every macOS integration that justifies the native client. Worst of both. |
| `objc2` crates to call Core ML from Rust directly | Possible, and genuinely tempting. Rejected: Core ML's `MLModel` API is heavily ObjC-idiomatic (delegates, `MLFeatureProvider`), and hand-rolling that binding is more code and more fragility than 300 lines of actual Swift. Revisit if the shim's build/sign complexity becomes annoying. |
| No shim — ONNX Runtime with CoreML EP everywhere | Simplest, and the fallback. Costs the full ANE win (the CoreML EP does not reliably keep a transformer encoder ANE-resident). Kept as Plan B, not Plan A. |
