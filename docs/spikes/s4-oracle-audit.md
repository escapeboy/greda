# S4 oracle audit — is the 100% a tautology?

**Date:** 2026-07-14. **Verdict: the spike's 100% is a WEAK, STATIC, non-reproducible
result and is DISCARDED as the S4 gate basis.** Not a hard tautology, but not trustworthy.
Rebuild on a runtime oracle (M0).

## Q1 — What produced the ground-truth labels?

Two distinct label sets exist; both are inadequate as a gate oracle, for different reasons.

### The 22-site spike (`docs/spikes/s4-intelephense.md`) — "18/18 / facades 5/5"

- **Ground truth:** *"what PhpStorm 'Go to Declaration' resolves to"* (stated verbatim in
  the spike setup table), judged **by hand**, per call site.
- **System under test:** intelephense, driven over JSON-RPC.
- So SUT (intelephense) ≠ oracle (PhpStorm). Not a *direct* tautology.

### The 82-site set (`bench/php-callsites.jsonl`, lane F)

- **Ground truth:** hand-authored by lane F, **grep-verified** to exist, encoding the
  ide-helper / Laravel-Idea **concrete-class** convention (e.g. `Log::error` →
  `Illuminate\Log\LogManager::error`).
- intelephense was **not** used to produce these. Independent of the SUT — but an
  **asserted convention** (an opinion about "correct"), not proven runtime truth.

## Q2 — Was intelephense involved in producing the labels?

- 22-site spike: **No, not directly** — but the oracle (PhpStorm) is *another static
  analyser* that **shares intelephense's blind spots**: both resolve facade `__callStatic`
  via the `@method` docblock and land on the **facade class**; neither crosses a container
  binding. So for exactly the hard strata (facade, container, interface), "agreement" is
  inflated because two engines with the same blind spot agree with each other. For the
  facade stratum the spike *defines* ✓ as "lands on the facade class where PhpStorm lands"
  — i.e. it never tested resolution to the true runtime target at all.
- 82-site set: **No.** Independent of intelephense. This is why measuring the real resolver
  against it gave **57.1%**, not 100% (facades → facade class, interfaces → interface;
  labels want concrete) — the honest disagreement the runtime oracle will adjudicate.

## Why the 100% is discarded

1. **Static oracle, shared blind spots.** PhpStorm cannot cross Laravel's dynamic
   indirection any more than intelephense can. Agreement between two blind engines is not
   evidence of correctness on the cases that matter.
2. **Manual + non-reproducible.** "A human eyeballed Go-to-Declaration" cannot be re-run in
   CI, cannot be audited by a stranger, and is the exact thing benchmark-corpus.md forbids
   as a *published* number.
3. **Facade criterion begs the question.** Counting "landed on the facade class" as correct
   assumes the facade class *is* the answer — the very question at issue.

## What replaces it (M0)

- **Oracle 1 — runtime (primary, unfakeable):** execute `laravel/framework` and
  `firefly-iii` test suites under `xdebug.mode=trace` (Docker, PHP 8.3); parse the traces
  into the **actually-executed** call graph `(caller_fqn, callee_fqn, file, line)`. A call
  that ran is ground truth no static analyser can fake. → `bench/oracle/php-runtime-calls.jsonl`.
- **Oracle 2 — independent static (control):** `phpactor` / `scip-php` — a *different*
  engine from intelephense. → `bench/oracle/php-static-calls.jsonl`.
- Rebuild `bench/php-callsites.jsonl` (200 sites, stratified) **sampling from the runtime
  oracle** where possible, and **report the two oracles' agreement** (disagreements are the
  interesting part).

## Structural rule enforced alongside

`greda-bench` (the referee) **must not** import `greda-core::semantics` — the system under
test may never produce its own ground truth. Enforced at compile time (see
`crates/greda-bench` build). The resolver-driven prediction emission moves to the engine
(`greda-cli`); the referee only scores engine output against the independent oracle.
