# ADR-0001 — Rust engine; tree-sitter stays C; UI clients are native per platform

**Status:** Accepted · **Date:** 2026-07-14 · **Supersedes:** the earlier Swift-core proposal

## Context

Greda must:

1. Match or beat pure C on parse throughput (upstream: Linux kernel, 28M LOC, 3 min).
2. Run on macOS, Linux and Windows from one engine codebase, macOS being the priority.
3. Ship native UI clients per platform — the [[projects/svod/README|Svod]] pattern (headless engine + `svod-ui-macos`).
4. Bind tree-sitter (C), embed SQLite + FTS5 + sqlite-vec, drive language-server subprocesses, and run an ML encoder.
5. Be maintainable by one person.

## Decision

**The engine is Rust.** `greda-engine` — a single static binary per platform, no runtime, no GC.

Tree-sitter and its grammars remain C, consumed via zero-cost FFI through the published grammar crates (`tree-sitter-php`, `tree-sitter-typescript`, …).

macOS ANE access — which Rust cannot reach — is isolated in a thin Swift dylib with a C ABI. → [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology|ADR-0007]]

## Rationale — the decisive argument is the FFI boundary

Extraction walks the AST and makes **millions of calls per repository** into tree-sitter's C API (`ts_node_child`, `ts_node_type`, `ts_node_start_byte`, cursor advances). This is the innermost loop of the entire product. The cost of *one call across the language boundary* is therefore the single most load-bearing number in the language choice.

| Language | C boundary cost | Verdict |
|---|---|---|
| **Rust** | Zero. A direct call; inlinable across LTO. | ✅ **Chosen** |
| C++ | Zero — but hands back exactly the memory-bug class upstream documents and cannot reproduce. Not our shop. | ✗ |
| Swift | Zero, but ARC traffic in the hot loop is a live risk, and Swift's Linux/Windows daemon story is thin. | ✗ as engine; ✅ as UI + compute shim |
| **Go** | cgo: ~40–100 ns per call, plus a goroutine stack switch, plus it defeats inlining. At 10⁸ calls that is **minutes of pure overhead**. | ❌ **Disqualified by tree-sitter itself** |
| **Kotlin / JVM** | JNI — worse than cgo. Plus GC pressure on a 5M-node graph, ~200 MB baseline RSS, and **JVM cold start on every stdio MCP session** (Claude Code spawns the server per session: 300–800 ms, felt every time). | ❌ **Disqualified** |

### On Svod being Kotlin/JVM

Svod is a git-backed note store. Low throughput, no hot loop, long-lived process. The JVM is a fine choice there.

**The architectural pattern transfers (headless engine + native UI clients). The language does not.** Choosing Kotlin here by inertia would be the single worst decision available: it fails on the exact axis — FFI density — that this product lives or dies on.

## What else Rust buys

- **Grammars are crates.** `tree-sitter-php = "0.23"` in `Cargo.toml`, not build-script archaeology across 158 vendored C directories. Weeks saved versus the C or Swift vendoring path, and grammar updates become `cargo update`.
- **`rmcp`** — the official Rust MCP SDK. stdio and Streamable HTTP transports out of the box.
- **`rayon`** for the index pipeline. Deterministic, streaming, **bounded RSS** — which deletes the entire bug class upstream has a README section begging users to capture NDJSON traces for. ("Bounded", not "flat by construction" — see the amendment below; the bound has two terms and the second one is enforced, not free.)
- **`rusqlite`** (bundled SQLite) + FTS5 + statically linked sqlite-vec. One file, no dylib, no `disable-library-validation` entitlement.
- **Single static binary per platform**, cross-compiled from macOS (`aarch64-apple-darwin`, `x86_64-unknown-linux-musl`, `x86_64-pc-windows-msvc`). Upstream's best property is **preserved**, not traded away.
- **No GC.** A 5M-node graph plus a streaming writer with a bounded channel is a memory profile you can reason about and cap.

## Crate layout

```
greda/
  crates/
    greda-core/        parse · graph · query · semantics · embed · index
    greda-mcp/         rmcp server — tools, resources, prompts
    greda-cli/         bin: `greda` — daemon + CLI subcommands
  compute/
    greda-compute-macos/   Swift package → dylib, C ABI (Core ML / ANE)
  ui/
    greda-ui-macos/        SwiftUI app (Xcode)
```

Key dependencies: `tree-sitter` + grammar crates · `rusqlite` (bundled) · `sqlite-vec` · `rmcp` · `tokio` · `rayon` · `notify` (FSEvents on macOS) · `gix` (pure-Rust git, no libgit2) · `zstd` · `lsp-types` · `ort` (ONNX Runtime) · `serde` · `tracing`.

## Costs

1. **Rust is not his daily language.** ~20 years of PHP/Laravel. Mitigation: Claude Code is the primary implementer, and Rust is the language where an LLM's output is *most* verifiable — the borrow checker rejects a large fraction of plausible-but-wrong generated code before it ever runs. This is a genuine argument for Rust specifically in an agent-built project.
2. **No ANE from Rust.** Isolated behind ~300 lines of Swift. → ADR-0007.
3. **Grammar crate lag.** Some of the 158 have no maintained crate. Mitigation: ship ~40 that do (they cover the realistic surface); vendor the long tail via `cc` in `build.rs` only on demand.

## Rejected alternatives

| Option | Why not |
|---|---|
| Swift engine (the earlier proposal) | ARC in the hot loop; weak Linux/Windows daemon story; grammar vendoring is manual. Swift keeps its rightful jobs: the UI and the Core ML shim. |
| Go | cgo tax. Disqualified by the product's own inner loop. |
| Kotlin/JVM (mirroring Svod) | JNI tax, GC, RSS, per-session JVM cold start. Inertia is not an argument. |
| C++ | Fastest, and hands back the exact failure class we are here to eliminate. |
| Fork upstream's C + new UI | Inherits Hybrid LSP, the Cypher engine, git polling, and the installer. All four are what we are escaping. A shell over a bad core is a bad product. |

## Amendment (2026-07-15) — "bounded memory" has TWO terms, and the second is enforced

The original phrasing ("flat RSS by construction") conflated *bounded* with *flat*
and named only one memory term. The S1 gate investigation measured the memory
model directly and found it has **two independent terms** — the second was **not**
originally accounted for:

1. **Total graph — bounded by distinct symbols, not the edge stream.** The only
   retained state is the qname→id interner in `GraphWriter`; edges stream to SQLite
   and are dropped. *Proven:* 360k symbols + 3.3M edges index in ~54 MB. This is the
   term that defeats upstream's edge-proportional accumulation, and it holds.

2. **Peak working set — bounded by the op-budget, independent of the file-size
   distribution.** The tree-sitter parse tree (a 1.8 MB file → ~95 MB AST) plus
   that file's op vector form a *per-file* working set, multiplied by parallelism.
   The original design bounded the parse→write channel by file **count** (256),
   which silently assumed many-small-files. For **few-large-files** it failed:
   backpressure never engaged, and a synthetic corpus hit **1129 MB**, real
   generated/minified files **444 MB** — Greda's own version of the unbounded-memory
   bug we mock upstream for, different mechanism, same sentence on the box.

   **Closed by a byte-budget admission semaphore** (`greda_core::index`): each file
   charges `source_bytes × AST_EXPANSION` against a shared budget, held from
   *before parse* until the *writer consumes* the batch (covering parse tree and
   channel-buffered op vector), so Σ(concurrent per-file working set) ≤ budget. The
   budget is **derived from the 500 MB cap** (`(CAP − baseline − graph_reserve) /
   expansion`), not a magic number. Files larger than the whole budget (minified/
   generated blobs, where a single parse tree cannot fit and tree-sitter is not
   chunkable) are skipped. *After the fix:* 1129 → 328 MB, 444 → 245 MB; real
   corpora and their throughput are unchanged. A permanent regression
   (`greda-bench measure s1regression`, gate check `rss-few-large-files`) fails S1 if
   it ever regresses.

So the correct claim is **bounded** (both terms), not **flat**. Term 1 is
architectural; term 2 is *enforced* by admission control. See `docs/blockers/s1.md`
for the measurements and `docs/plans/build-plan.md` S1 for the gate definition.
| Zig | Superb C interop, immature ecosystem, no MCP SDK, no grammar crates. Not a solo-dev bet. |
