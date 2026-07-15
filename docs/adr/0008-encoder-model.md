# ADR-0008 — Encoder model: jina-embeddings-v2-base-code for the ANE tier

**Status:** Accepted · **Date:** 2026-07-15
**Amends:** [[0005-embeddings]] — its *model premise* only. ADR-0005's two-backend
architecture (Core ML/ANE on macOS, `ort` + CoreML-EP elsewhere), its fp16 choice,
and its "download-on-first-use, never bundle" rule all **stand**. Only the specific
model and its size estimate change.

## Context — the evidence that forces this

ADR-0005 says: *"start with `nomic-embed-code` at fp16 … ~250–500 MB … The ANE is
an fp16 engine."* The S5 day-1 spike (`docs/spikes/s5-ane.md`) measured the model
card and found the premise wrong about the model:

- **`nomic-embed-code` is a 7.07B-parameter `qwen2` DECODER** (backbone
  `Qwen2.5-Coder-7B-Instruct`), **~14 GB at fp16** — ~28× ADR-0005's estimate. The
  250–500 MB figure fits `nomic-embed-text` (137M), a different model. A 7B decoder
  does not stay ANE-resident: Core ML partitions models this size across ANE/GPU/CPU,
  and the ANE's practical envelope targets small encoders, not multi-GB
  autoregressive transformers. Textbook "clearly falls off the ANE."
- The `ort` + CoreML-EP fallback (ADR-0005's sanctioned path) is **already built and
  validated** (`OrtEncoder`, `greda-compute-macos` shim, `sqlite-vec` ANN, RRF).

## Decision

**The ANE-tier encoder is `jina-embeddings-v2-base-code`** (161M params, **768d**
output — matches `EMBED_DIM` and the `symbol_vec` schema, no migration; 8192-token
context; Apache-2.0). At fp16 it is **~330 MB** — inside ADR-0005's real size
envelope, and small enough to be genuinely ANE-resident, which was the entire point
of the Core ML path.

- **macOS ANE tier:** convert jina to Core ML fp16, verify ANE residency (below),
  serve via the `greda-compute-macos` shim (`compute-coreml`).
- **Everywhere else / ANE fall-off:** `ort` + CoreML-EP (macOS) / CPU — unchanged.
- **`nomic-embed-code` is retained only as an optional `ort` (CPU/GPU) QUALITY
  tier**, never the ANE path. Not bundled, not default. Its 14 GB is opt-in.
- **Not bundled** (ADR-0005): download-on-first-use + SHA-256 into the data dir.

## ANE-residency verification is MANDATORY and separable from the S5 gate

Two different questions, do not conflate them:

1. **Which backend (ANE vs ort)** — a throughput/deployment question. Verify actual
   ANE residency; **do not trust `MLComputeUnits.all`**. The spike documents the
   protocol; note it is now **CLI-feasible** here (Xcode present:
   `xcrun xctrace` exists) — record the Core ML / Neural Engine template with
   `xctrace record --template 'Core ML'` (or the Neural Engine instrument) over a
   host loop that runs the compiled `.mlmodelc`, and read the per-layer compute-unit
   lane; cross-check `powermetrics --samplers ane_power` (needs sudo). Pass = heavy
   layers (attention+FFN) on the Neural Engine + non-zero `ane_power` under load,
   ~zero idle. Anything less → keep `ort` + CoreML-EP and **record the throughput
   delta honestly** (ADR-0005 estimates ~30%). This is a spike, not a gate.
2. **Does retrieval clear the bar** — the **S5 gate**: nDCG@10 ≥ upstream's
   `semantic_query` on the identical 200-query set. This is measured on the EMBEDDINGS
   (whatever backend produces them, ANE or ort — they are numerically identical fp16
   outputs); it does **not** depend on ANE residency. So S5 can go green on the ort
   path even if the ANE spike defers, exactly as ADR-0005 pre-authorizes.

## Reranking — 3 signals, ablated (unchanged from ADR-0005/0007)

RRF over exactly **3** signals: vector similarity, BM25 (`greda_split` FTS5), graph
proximity. Per-signal ablation in CI; **delete any signal that adds < +1 pt nDCG@10**
— ADR-0005's thesis that upstream's 11-signal stack mostly exists to rescue a weak
quantised model, made falsifiable.

## Costs, stated plainly

1. **Quality vs the 7B.** jina-161M is a smaller encoder than nomic-embed-code-7B;
   on hard code-retrieval it will trail the 7B in raw nDCG. The bet (ADR-0005): a
   real fp16 encoder on the ANE + 3 honest signals beats upstream's int8-on-CPU +
   11-signal compensation, at a fraction of the size and on silicon already paid for.
   The S5 gate (≥ upstream, not ≥ the 7B) is what must clear. If jina cannot clear
   it, the `nomic-embed-code` ort quality tier is the escalation, with its size cost
   disclosed.
2. **Conversion friction.** coremltools on any transformer encoder can hit
   unsupported ops / silent ANE fall-off — the reason residency is verified, not
   assumed.
3. **Two models to reason about** (jina ANE-tier + optional nomic ort-tier). Bounded;
   both are download-on-first-use, neither is compiled in.

## Rejected alternatives

- **Keep `nomic-embed-code` as the ANE model.** 14 GB, off-ANE — defeats the whole
  Core ML path. Retained only as an opt-in ort quality tier.
- **`nomic-embed-text` (137M).** ADR-0005's size fits, but it is a *text* embedder,
  not code-specialised — weaker on code retrieval than jina-*-code.
- **Qodo-Embed-1-1.5B.** Stronger, but 1.5B is at the edge of ANE residency and ~3 GB
  fp16; revisit only if jina fails the S5 gate and the ANE bet still matters.
- **Ship the 7B on CPU like upstream ships int8.** Throws away the accelerator and
  the size story — the two things this ADR exists to keep.
