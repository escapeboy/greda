# ADR-0010 — Configurable encoder backends: local-only is the default AND the guarantee; cloud/API is an opt-in-with-disclosure exception

**Status:** Accepted (ruled 2026-07-16) · **Date:** 2026-07-15, amended 2026-07-16
**Relationship to [[0005-embeddings]] / [[0006-distribution]]:** this does **NOT
supersede** their "100% local, zero telemetry, code never leaves the machine" guarantee.
That guarantee **stands, unqualified, for the default configuration** — which is the only
configuration a user gets without explicitly, knowingly opting out. This ADR adds a
**documented opt-OUT** from local encoding, nothing more. The local guarantee is one of
the strongest properties Greda sells against upstream and is the entire EU/sovereignty
wedge; it is not weakened.

> **Ruling (2026-07-16).** The original draft framed this as "the backend is a user
> choice," which read as *weakening* the local guarantee — a product decision with a
> security consequence (user code leaving the machine) that should have STOPPED for
> sign-off, not been committed silently. Corrected below. If the constraints here cannot
> be met while preserving the default guarantee cleanly, the cloud tier is **cut** — the
> local-forever promise is worth more to the product's positioning than any throughput
> gain (the motivating delta was ~84 vs ~19 sym/s).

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

## Decision — four binding constraints

**The `Encoder` trait gains a third implementation, `RemoteEncoder`. Local encoding is
the DEFAULT and the GUARANTEE; the cloud/API tier is an opt-in-with-disclosure exception,
governed by all four of these constraints (a cloud tier that cannot meet all four is cut):**

1. **Local-only is the default AND the guarantee.** With zero configuration the user gets
   local encoding, and the "100% local, zero telemetry, code never leaves the machine"
   guarantee holds **unqualified**. The docs state it unqualified for the default; the
   cloud tier is documented separately as an explicit user-chosen exception to it.
2. **Cloud/API is OFF by default, opt-in only, NEVER auto-selected.** No code path ever
   switches to a remote backend on its own — not on "local is slow", not on error, not as
   a fallback. It activates *only* because the user set `GREDA_EMBED_ENDPOINT` (or the UI
   equivalent) with intent. Auto-fallback to remote is explicitly forbidden.
3. **Explicit one-time disclosure before the first remote call.** When a remote backend is
   enabled, Greda prints/displays **exactly what leaves the machine and to where** — the
   endpoint host, the model, and that symbol source summaries are transmitted — **once,
   explicitly, before the first embedding is sent.** Not a buried log line; a clear notice
   the user must have seen. No silent exfiltration is possible.
4. **The guarantee is never silently downgraded.** No default, install flow, or update may
   turn the cloud tier on or dilute the local guarantee's wording. Changing the default
   away from local-only would itself require a new ADR and sign-off.

| Backend | Selection | Privacy |
|---|---|---|
| **Local ANE / ort** (jina fp16) | **default** — zero config | code never leaves the machine (the guarantee) |
| **Self-hosted cloud** (HF TEI, runpod, own GPU) | opt-in: endpoint URL + model | code goes to a host the user controls — disclosed once |
| **Third-party API** (OpenAI, Voyage, …) | opt-in: provider + model + key | code goes to a third party — disclosed once |

- **`RemoteEncoder`** speaks the **OpenAI-compatible `/v1/embeddings`** shape; one impl
  covers self-hosted and third-party. API key from the **OS keystore**, never a dotfile.
- **Health** (`greda://project/{name}/health`) additionally shows the active backend and,
  when remote, a "code leaves the machine → <host>" line — the standing (not just
  first-call) indicator.
- **Dimension is per-backend.** jina = 768 (matches `symbol_vec`). Other models differ;
  `symbol_vec` records the producing model+dim and **refuses to mix** across models (a
  re-embed is required to switch). Benchmarks pin one model so this is moot there.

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
