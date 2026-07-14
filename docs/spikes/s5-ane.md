# S5 spike — Core ML / ANE residency for `nomic-embed-code`

**Date:** 2026-07-14 · **Lane:** E (embed) · **Governs:** ADR-0005, ADR-0007
**Verdict:** **DEFER coremltools. Ship `ort` + CoreML EP as the primary
backend.** (ADR-0005 pre-authorizes exactly this if conversion is brittle or
clearly falls off the ANE — "do not spend more than one day on coremltools.")

---

## TL;DR

The mandate was: convert `nomic-embed-code` to Core ML fp16 and **verify ANE
residency** — day-1, time-boxed, and *do not trust `MLComputeUnits.all`*.

Two facts collapse the decision before a single conversion op runs:

1. **`nomic-embed-code` is a 7B decoder, not a small encoder.** 7.07B
   parameters, `qwen2` architecture, backbone `Qwen/Qwen2.5-Coder-7B-Instruct`
   (HF `nomic-ai/nomic-embed-code`, sentence-transformers). At fp16 that is
   **~14 GB** of weights — **~28× larger** than ADR-0005's "~250–500 MB at
   fp16" estimate (that figure fits `nomic-embed-text` 137M, a different model).
   A 7B decoder does not stay ANE-resident: Core ML partitions models of this
   size across ANE/GPU/CPU, and the ANE's practical op/size envelope is built
   for small encoders, not multi-GB autoregressive transformers. This is
   textbook "clearly falls off the ANE."
2. **True residency confirmation is headless-impossible here.** The only
   trustworthy signal (per ADR-0005: not `MLComputeUnits.all`) is the **Core ML
   Instruments template**, which is GUI/interactive. Every non-interactive
   proxy is unavailable in this environment (see Evidence).

Sinking a day into downloading 14 GB and driving coremltools on a 7B model —
when the residency answer is already "no" and can't be confirmed headless — is
exactly the trap ADR-0005 tells us to avoid. So: **defer**, and make the
documented fallback the product.

---

## Environment

| Item | Value |
|---|---|
| Host | Apple Silicon (`arm64`), macOS 26.5 (25F71) |
| Rust/host toolchain | **`x86_64-apple-darwin`** (Rosetta) — see note below |
| Swift | 6.3.3 (native `arm64-apple-macosx26.0`) |
| coremltools | **9.0** (installed in a venv for this spike) |
| powermetrics | present at `/usr/bin/powermetrics`, **sudo password-gated** |

> Note: the default Rust toolchain here is x86_64 under Rosetta. `ort` ships no
> prebuilt ONNX Runtime for `x86_64-apple-darwin`, so the fallback was validated
> natively on `aarch64-apple-darwin` (the target the product actually ships,
> ADR-0007 CI list). Irrelevant to the ANE verdict; recorded for reproducibility.

---

## What was attempted / run

- **coremltools install:** `pip install coremltools` → **9.0** in a venv
  (the system Python is PEP-668 externally-managed; a venv was used). Imports
  successfully.
- **Model conversion (full trace/convert): NOT run — deliberate time-box call.**
  Downloading the 7B weights (~14 GB) and running a coremltools trace/convert +
  compile on a 7B qwen2 decoder is not a one-day headless task, and the
  residency outcome is a foregone "off-ANE" for a model this size. Per
  ADR-0005's explicit one-day cap, running it would burn the budget to confirm
  a conclusion the model card already dictates. Recorded as **deferred**, not
  "passed" and not "failed-at-an-op" — no op-support matrix was produced because
  no convert was run.
- **Fallback path (the thing we actually ship): built and validated.** See
  "Fallback validation" below.

## Op-support failures

None observed — because no conversion was executed (see above). If/when the
conversion is pursued, expect the usual coremltools friction on a qwen2 decoder:
rotary embeddings, `SDPA`/attention-mask handling, dynamic sequence length, and
`float16` accumulation. Document them here at that time.

## Indicative residency evidence (WEAK — do not treat as confirmation)

All of these are *indirect* and labeled weak on purpose:

- **coremltools cannot introspect the ANE compute plan headless.** Importing
  `coremltools` in this environment prints:
  ```
  Failed to load '_MLNeuralEngineComputeDeviceRemoteProxy'.
      Remote device functionality for retrieving the compute plan is unavailable.
  Failed to load '_MLComputePlanRemoteProxy'.
      Remote device functionality for retrieving the compute plan is unavailable.
  ```
  i.e. even the *programmatic* compute-plan/ANE-device path (`MLComputePlan`) is
  unavailable here — which is precisely why residency must be checked in
  Instruments, and why a headless agent cannot self-certify it.
- **`powermetrics` ANE/energy sampling is unavailable non-interactively:**
  `sudo -n true` → "a password is required". So the "sample ANE power counters
  during repeated inference" approach (ADR-0005's suggested weak signal) cannot
  run in this session.
- **No Instruments run:** the Core ML template is GUI-only; a headless agent
  cannot drive it.

Net: **zero positive residency evidence was obtainable here**, and the model
size makes positive residency implausible regardless. Both point the same way.

---

## HUMAN VERIFICATION REQUIRED

If/when someone wants to revisit the ANE path (e.g. with a **small** encoder
such as `nomic-embed-text`, `jina-embeddings-v2-base-code`, or a distilled
code embedder — ADR-0005's benchmark alternates), confirm residency like this.
Do **not** trust `MLComputeUnits.all` or any self-report; use Instruments.

1. **Convert + compile** the model to Core ml fp16 and a compiled `.mlmodelc`:
   ```python
   import coremltools as ct, torch
   # trace/convert your encoder to an mlprogram, precision=ct.precision.FLOAT16,
   # compute_units=ct.ComputeUnit.ALL, minimum_deployment_target=ct.target.macOS14
   mlmodel = ct.convert(traced, convert_to="mlprogram",
                        compute_precision=ct.precision.FLOAT16,
                        compute_units=ct.ComputeUnit.ALL)
   mlmodel.save("model.mlpackage")
   ```
   Compile: `xcrun coremlcompiler compile model.mlpackage .` → `model.mlmodelc`.
2. **Programmatic pre-check (still not proof, but fast):** load with
   `MLComputePlan` (macOS 14.4+) and inspect the per-op
   `preferredComputeDevice` — look for `MLNeuralEngineComputeDevice` on the
   attention/FFN blocks. If most ops report CPU/GPU here, stop: it's off-ANE.
3. **Authoritative check — Instruments Core ML template (GUI):**
   1. Build a tiny host app (or `swift run`) that loads the `.mlmodelc` with
      `MLModelConfiguration.computeUnits = .all` and runs inference in a loop
      (≥ a few hundred iterations so the trace is legible).
   2. Open **Instruments → Core ML** template (or **Xcode → Product → Profile**,
      choose *Core ML*). Add the **Neural Engine** instrument if listed.
   3. Record while the loop runs. In the Core ML track, expand a prediction and
      read the **compute-unit lane per layer**: layers dispatched to the ANE
      show as **Neural Engine**; anything on **GPU**/**CPU** is a fall-off.
   4. Cross-check with the **`powermetrics`** ANE counters during the same loop:
      `sudo powermetrics --samplers ane_power -i 200 -n 20` — a non-trivial
      `ANE Power (mW)` reading during inference corroborates ANE use.
   5. **Pass criterion:** the encoder's heavy layers (attention + FFN) run on
      the Neural Engine across the trace, and `ane_power` is clearly non-zero
      during inference and ~zero at idle. Anything less → keep `ort` + CoreML EP.

If it passes for a small encoder, wire it up via the already-built shim
(`compute/greda-compute-macos`, feature `compute-coreml`) and flip the backend.

---

## Fallback validation (what actually ships now)

Per ADR-0005/0007 the fallback is `ort` (ONNX Runtime) + CoreML execution
provider, CPU baseline. This lane implemented and validated it:

- **`OrtEncoder`** (`crates/greda-core/src/embed/ort_encoder.rs`, feature
  `ort`): tokenizer (`tokenizers`) → ONNX session with the **CoreML EP** on
  macOS (`ComputeUnits::All`), CPU elsewhere → mean-pool over the attention
  mask → L2-normalize → `[f32; 768]`. Compiles and links cleanly on
  `aarch64-apple-darwin` (prebuilt onnxruntime **with the CoreML EP** fetched);
  clippy `-D warnings` clean. Real end-to-end inference is an `#[ignore]`,
  env-gated test (`GREDA_TEST_ONNX_MODEL` / `GREDA_TEST_TOKENIZER`) so CI stays
  green without a 14 GB download.
- **Model is not bundled** (ADR-0005): `from_files` takes model + tokenizer
  paths the caller resolves from the data dir (download-on-first-use +
  SHA-256). Nothing is compiled into the binary.
- **sqlite-vec ANN** (`vec_store.rs`): `ensure_vec_table` + `ann_search`,
  round-trip tested (insert → KNN returns nearest). Statically linked,
  offline-buildable.
- **RRF fusion** (`rrf.rs`): exactly the 3 signals (vector, BM25, graph
  proximity) with a per-signal **ablation hook** for lane F's nDCG@10
  attribution.
- **Core ML shim** (`compute/greda-compute-macos`): the ~250-LOC Swift package
  wrapping Core ML with `MLComputeUnits.all` **compiles and links to
  `libGredaComputeMacOS.dylib`** today, FFI-bound behind `compute-coreml`. It is
  the disposable ANE path (ADR-0007) — ready for the day a residency-confirmed
  `.mlmodelc` exists.

## Follow-ups for the coordinator / other lanes

- **Revisit the model choice (ADR-0005 amendment candidate).** The "fp16 encoder
  on the ANE, ~250–500 MB" premise assumed a *small* encoder. `nomic-embed-code`
  is a 7B decoder — great retrieval quality, but 14 GB and off-ANE. If the ANE
  win is the point, benchmark a small code encoder (`jina-embeddings-v2-base-code`,
  a distilled/`nomic-embed-text`-class model) that can actually be ANE-resident,
  and keep `nomic-embed-code` as the `ort` (CPU/GPU) quality tier. This warrants
  an ADR note; flagged, not decided here.
- **sqlite-vec wiring:** `Store::open` must call
  `embed::vec_store::register_vec0()` **before** opening its connection, then
  `embed::vec_store::ensure_vec_table(conn)` after (auto-extension applies only
  to connections opened after registration). See `vec_store.rs` module docs.
