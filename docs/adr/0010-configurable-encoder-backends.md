# ADR-0010 — Configurable encoder backends: local by default, cloud/API as explicit opt-in

**Status:** Proposed (awaiting ratification) · **Date:** 2026-07-15
**Amends:** [[0005-embeddings]] — specifically its *"API embeddings — rejected"* row and
the absolute framing of "100% local." The two-backend local architecture, fp16 choice,
and download-on-first-use rule all **stand**. What changes: local is now the privacy-
preserving **default**, not the only option — the embedding backend is a **user choice**.

## Context — why this reopens an ADR-0005 rejection

ADR-0005 rejected API embeddings outright: *"an API key, a network hop, a per-token
cost, and your source code leaves the machine."* That reasoning is correct **as a
default** and remains the shipped default. But two forces argue for making it a choice
rather than a prohibition:

1. **Local encode is slow on commodity hardware.** jina fp16 via `ort` falls back to
   CPU when the CoreML EP can't place all ops on the ANE/GPU (measured: whole-corpus
   embedding is minutes-per-repo on this Intel-toolchain arm64 Mac). Users with a
   weak local machine, or who want a one-off fast index, have no escape hatch.
2. **Different users have different threat models.** A solo dev on a private client
   codebase wants 100% local. A team indexing their own open-source repos, or one with
   an in-house GPU box / a trusted cloud, may rationally prefer a faster hosted encoder.
   Forcing local on everyone optimizes for the strictest threat model at the cost of the
   others. The right answer is an **informed choice**, not a mandate.

## Decision

**The `Encoder` trait gains a third implementation, `RemoteEncoder`, and the active
backend is user-configurable. Local stays the DEFAULT.**

| Backend | Selection | Privacy |
|---|---|---|
| **Local ANE / ort** (jina fp16) | **default** — no config needed | code never leaves the machine |
| **Self-hosted cloud** (HF TEI, runpod, own GPU box) | opt-in: endpoint URL + model | code goes to a host the user controls |
| **Third-party API** (OpenAI, Voyage, …) | opt-in: provider + model + key | code goes to a third party — disclosed loudly |

- **`RemoteEncoder`** speaks the **OpenAI-compatible `/v1/embeddings`** shape (also what
  HF TEI and most providers expose), so one impl covers self-hosted and third-party.
  Endpoint, model, and dimension are config; the API key comes from the **OS keystore**,
  never a dotfile (project constraint; ADR-0006 spirit).
- **Local is the default and requires zero configuration.** A non-local backend is only
  ever active because the user explicitly set it.
- **The active backend is reported in `greda://project/{name}/health`** (ADR-0005 already
  requires backend reporting). Extended: a non-local backend shows a clear "code leaves
  the machine → <host>" line. No silent exfiltration is possible.
- **Dimension is per-backend.** jina = 768 (matches `symbol_vec` today). Other models
  differ (OpenAI text-embedding-3-small = 1536). The `symbol_vec` table must record the
  producing model + dim and **refuse to mix** vectors from different models in one index
  (a re-embed is required to switch). Benchmarks pin one model so this is moot there.

### The S5 benchmark is unaffected in validity

S5 measures **jina's** retrieval quality (the shipped default encoder). Running that
**same jina model** on faster hardware (self-hosted GPU / hosted jina) produces the same
embeddings and keeps S5 valid — the number measures the encoder, not the box it ran on
(ADR-0008 already states the gate is on the embeddings, not the backend). Substituting a
**different** model (OpenAI/Voyage) for the S5 number is NOT allowed — that would measure
a different encoder than ships. Different models are a product *option*, not a way to
score the gate.

## Cost, stated plainly

1. **A second, network-shaped code path** (`RemoteEncoder`) with retries, batching, and
   error surfacing. Contained behind the existing `Encoder` trait + shared conformance test.
2. **Cost & privacy are now the user's to own.** The default protects them; any other
   choice is theirs, made against a loud disclosure. Greda never sends code anywhere the
   user did not configure.
3. **Money is never spent implicitly.** No default calls a paid API. Selecting a paid
   backend is an explicit, keystore-backed configuration step by the user.

## Rejected alternatives

- **Keep ADR-0005's absolute prohibition.** Optimizes for the strictest threat model only;
  leaves slow-local users with no recourse and denies teams a rational faster option.
- **Make cloud the default / auto-fallback to an API when local is slow.** Silent
  exfiltration — unacceptable. Non-local is always an explicit choice.
- **One universal 768-dim requirement.** Would exclude most third-party models. Record the
  model+dim per index and refuse mixing instead.

## Consequence for the current S5 run

To get the S5 number faster **without** changing what is measured: run the **same jina**
via `RemoteEncoder` against a hosted jina endpoint (self-hosted GPU / runpod). Local
remains the fallback and the shipped default. Any paid endpoint is confirmed with the
user first (money is a hard stop).
