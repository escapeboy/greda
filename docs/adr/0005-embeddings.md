# ADR-0005 — Embeddings: Core ML / ANE on macOS, ONNX Runtime elsewhere

**Status:** Accepted · **Date:** 2026-07-14
**Amended by:** [[0008-encoder-model]] (2026-07-15) — the *model premise* below
(`nomic-embed-code` at "~250–500 MB") is superseded: the S5 spike found it is a
7B/14 GB decoder, off-ANE. The ANE-tier encoder is now `jina-embeddings-v2-base-code`
(161M, 768d, ~330 MB). This ADR's two-backend architecture, fp16 choice, and
"never bundle" rule are unchanged.

## Context

Upstream ships `nomic-embed-code` — 768d, **int8**, 40k-token context — **compiled into the binary**, running on CPU. Around it sits an 11-signal reranking stack: TF-IDF, RRI, API/Type/Decorator signatures, AST profiles, data flow, Halstead-lite, MinHash, module proximity, graph diffusion.

They made those choices because one binary must behave identically on a Raspberry Pi, a Xeon and an M3. **Int8-on-CPU is the only common denominator.**

Greda keeps the single-static-binary property but drops the *homogeneous-compute* assumption.

## Decision

An `Encoder` trait in `greda-core` with two implementations, selected at build+runtime:

| Platform | Backend |
|---|---|
| **macOS** | **Core ML, fp16, `MLComputeUnits.all` → Neural Engine.** Via the `greda-compute-macos` Swift dylib (C ABI, ~300 LOC). → [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology\|ADR-0007]] |
| Windows | `ort` (ONNX Runtime) + **DirectML** EP |
| Linux | `ort` + **CUDA/TensorRT** EP, CPU fallback |
| macOS fallback | `ort` + **CoreML** EP, if the Swift shim is unavailable or conversion regresses |

The active backend is reported in `greda://project/{name}/health` — the user always knows whether they are on the ANE or on CPU.

**Model:** start with `nomic-embed-code` at **fp16** — no further quantisation. The ANE is an fp16 engine; int8 buys nothing here and costs recall. Alternates to benchmark: `jina-embeddings-v2-base-code`, Qodo-Embed-1-1.5B.

**Embed symbol summaries** (signature + docblock + first N body lines), not raw files. Chunking at the symbol boundary is free — the AST is already there.

**ANN via sqlite-vec**, in the same DB file. → [[projects/greda/docs/adr/0002-sqlite-store|ADR-0002]]

**Three rerank signals, not eleven:** vector score, BM25 (FTS5), graph proximity. Fused with RRF.

## Rationale

### The ANE

This is the largest capability delta over upstream, and on macOS it is **free** — it is silicon already paid for. An fp16 transformer encoder on the ANE runs at a throughput-per-watt a portable int8 CPU path cannot approach, and unified memory means the vector index and the model share pages with no copy.

The practical consequence: **embedding stops being the expensive part of indexing.** That is what makes semantic search viable as a *default-on* feature rather than an opt-in. Upstream's semantic layer is a compromise they engineered around; Greda's is table stakes.

### Why 3 signals, not 11

Most of upstream's 11 signals exist to **rescue a heavily quantised model.** When the retrieval backbone is weak, you bolt on TF-IDF, AST profiles, Halstead-lite and graph diffusion to claw back recall. With an fp16 model on real accelerator hardware, several of those signals are dead weight — hand-tuned complexity carried forever for a benefit a better base model already provides.

**Rule, enforced in CI:** every signal must earn its place. A signal that does not move **nDCG@10 by > 1 point** on the 200-query eval set is **deleted**. Start at 3. Add only with evidence, and publish the ablation.

Upstream ships 11 signals and publishes **no ablation**. That is, by itself, the tell.

MinHash/LSH (`SIMILAR_TO` near-clone edges) and Halstead metrics stay — but as **index-time graph enrichment**, computed once, not as query-time rerank signals.

## Costs

1. **Model conversion risk — the real one.** `coremltools` conversion of a code-embedding transformer may hit unsupported ops, or silently fall off the ANE onto GPU/CPU while still reporting success. **Mitigation, mandatory: verify actual ANE residency in the Core ML Instruments template.** Do not trust `MLComputeUnits.all`. If it falls off, the `ort` + CoreML-EP path is already the documented fallback and costs perhaps 30% throughput, not the product. **This is an S5 day-1 spike, not a late surprise.**
2. **Model size.** ~250–500 MB at fp16. **Do not ship it in the app bundle or the binary.** Download on first use, verify SHA-256, store in the data dir. Keeps the notarised bundle small and Sparkle deltas sane. Upstream compiles the model *into the binary*, which is why theirs is int8.
3. **Two ML runtimes to maintain** (Core ML shim + `ort`). Contained behind one trait with two impls and a shared conformance test.

## Rejected alternatives

| Option | Why not |
|---|---|
| Bundle an int8 CPU model like upstream | Throws away the accelerator on every platform. The compensation stack (11 signals) is the price. |
| `candle` (pure Rust ML) | Elegant — no C++ runtime, no shim. But no ANE, weaker GPU EP coverage than ONNX Runtime, and slower for transformer encoders today. Revisit in a year. |
| MLX-Swift as the macOS primary | Strong candidate, GPU + unified memory. Loses direct ANE access and adds a second runtime to ship. Keep documented as the second fallback. |
| Ollama / llama.cpp sidecar | Another daemon, another install step, another failure mode — and slower than Core ML for a small encoder on this hardware. |
| API embeddings (OpenAI, Voyage) | An API key, a network hop, a per-token cost, **and your source code leaves the machine.** Upstream's "100% local, zero telemetry" guarantee is one of its best properties, and Greda keeps it absolutely. |
