# S5 spike — ANE residency check for `jina-embeddings-v2-base-code` (Core ML fp16)

**Date:** 2026-07-17 · **Type:** informational spike, non-blocking · **Does not change what ships**

**Verdict: UNDETERMINED — Core ML conversion did not run.** `ort` + CoreML EP
remains the shipping path (unchanged, per ADR-0007/ADR-0010).

---

## What was attempted

Goal: convert `jina-embeddings-v2-base-code` (161M params, BERT-family
encoder, already fp16 ONNX at
`/Users/katsarov/htdocs/greda-models/jina/onnx/model_fp16.onnx`, 321 MB) to a
Core ML `mlprogram` and check for ANE residency via a headless proxy
(`powermetrics --samplers ane_power` during a tight inference loop), as an
informational delta against the shipping `ort`+CoreML EP path. Unlike the
prior S5 spike (7B `nomic-embed-code`, deferred as categorically too large),
this model is small enough that ANE residency is at least plausible — so this
pass re-attempted the conversion instead of deferring on model size alone.

Environment: `/Users/katsarov/htdocs/greda-models/ane-venv` (Python 3.14.5,
arm64), `coremltools==9.0`, `torch==2.13.0`, `transformers==5.13.1`. No
`onnx` or `onnxruntime` packages installed in this venv. Apple M4 Pro, macOS
26.5.

Two independent blockers surfaced within the first ~15 minutes, before any
conversion could be attempted:

1. **`coremltools 9.0` has no ONNX converter.** `ct.convert(..., source="onnx")`
   raises immediately: `ValueError: Unrecognized value of argument "source":
   onnx. It must be one of ["auto", "tensorflow", "pytorch", "milinternal"]`.
   Apple dropped the ONNX front-end from coremltools years ago (it now only
   accepts PyTorch, TensorFlow, or MIL). The only local artifact for this
   model is the ONNX export — there are no PyTorch weights
   (`.bin`/`.safetensors`) under `/Users/katsarov/htdocs/greda-models/jina/`,
   only `config.json`, `tokenizer.json`, `tokenizer_config.json`, and the
   ONNX file. Re-deriving a traceable PyTorch module would require
   downloading the original HF weights, which the spike's boundaries
   explicitly rule out (no network beyond localhost, no multi-GB downloads).
2. **This coremltools install has no compiled runtime.** Importing
   `coremltools` prints repeated `Failed to load _MLModelProxy: No module
   named 'coremltools.libcoremlpython'` (and `libmilstoragepython`) —
   confirmed by `find`: no `libcoremlpython*.so` exists anywhere under the
   venv. The native C-extension wheel component simply isn't present for
   Python 3.14/arm64 with this coremltools version. Even if a conversion
   succeeded, this install could not compile, load, or run the resulting
   `.mlpackage` — so no inference (and therefore no power-draw sampling
   during inference) could happen in this venv regardless of the ONNX
   blocker above.

Given both blockers require either a network fetch (PyTorch weights) or a
different Python/coremltools build (working native runtime) to resolve, and
per the spike's own cap ("if conversion doesn't succeed within ~30 min,
stop"), the attempt was stopped here rather than rabbit-holing into
rebuilding the venv or fetching weights.

## Measured numbers

- **`ort` + CoreML EP baseline (already shipping):** **18.9 sym/s**, per
  `docs/status/s5.md` (measured on this same class of machine; cross-checked
  by the ~19 vs ~84 sym/s local-vs-hosted-TEI delta in
  `docs/adr/0010-configurable-encoder-backends.md`). Not re-measured this
  pass — no reason to, since nothing about the shipping path changed.
- **Core ML fp16 throughput:** not measured — conversion never produced a
  runnable model (see blockers above).
- **ANE power draw (`powermetrics --samplers ane_power`):** not measured.
  `sudo -n true` fails ("a password is required") — non-interactive sudo is
  gated in this environment, same finding as the prior S5 nomic spike. No
  inference to sample against either way, since no Core ML model was
  produced.

## Verdict

**ANE-resident: undetermined.** No Core ML conversion of
`jina-embeddings-v2-base-code` was completed in this environment — blocked
by (a) coremltools 9.0's lack of an ONNX front-end combined with the absence
of local PyTorch weights, and (b) a coremltools install missing its compiled
runtime, which independently would have prevented running or power-profiling
any converted model. `ort` + CoreML EP (18.9 sym/s, already shipping) is
unaffected and remains the path forward; closing this gap would require
either fetching the original HF PyTorch checkpoint (network + boundary
exception) or a coremltools/Python environment with a working native
runtime — worth a note for whoever owns the venv, not a blocking finding for
this spike.
