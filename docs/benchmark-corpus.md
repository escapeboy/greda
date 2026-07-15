# Greda — Benchmark corpus & evaluation

Every claim Greda makes must be reproducible by a stranger on their own machine. That rules out private repos as the primary corpus. Benchmarks run in CI on every commit to `main`.

## Corpora

### PHP — the headline claim

Upstream publishes PHP as tier-2, **"Good (75–89%)"**. Greda's target is **≥ 97% call-edge precision** via intelephense. This is the number the product is sold on, so the corpus must be public.

| Repo | Why |
|---|---|
| **laravel/framework** | The reference. Facades, service container, magic `__call`, traits everywhere — precisely what upstream's hand-written C resolver cannot follow. |
| **firefly-iii/firefly-iii** | Large, real, mature Laravel app. ~200 routes, heavy Eloquent. |
| **monicahq/monica** | Laravel, big domain model, lots of jobs/events. |
| **CachetHQ/Cachet** | Laravel, service-layer heavy. |
| **flarum/framework** | PHP, non-Laravel — checks that the win is not Laravel-specific. |

Own repos (private, secondary — regression only, never in a published number): `skb2`, `eventico`.

### Cross-language

| Repo | Purpose |
|---|---|
| **django/django** | Python. Upstream publishes ~6 s full index — direct comparison. |
| **microsoft/TypeScript** | TS at scale. Generics, `.d.ts`, re-exports. |
| **golang/go** | Go stdlib. Interface satisfaction, embedded structs. |
| **torvalds/linux** | The stress test. 28M LOC, 75k files. Upstream: 3 min → 4.81M nodes / 7.72M edges. |
| **symfony/symfony** | Second PHP data point at framework scale. |

## Ground-truth sets

### 1. Call-edge precision (the S4 gate)

**200 hand-labelled call sites**, stratified:

| Stratum | n | What it tests |
|---|---:|---|
| Direct static call `Foo::bar()` | 30 | Baseline; everyone gets these right |
| Instance method on a typed property | 40 | Import + type resolution |
| Laravel **facade** (`Cache::get()`) | 30 | `__callStatic` → real class, resolved via the DI-binding map (ADR-0009). Upstream's weak point. **Container-binding coverage is reported here** — facade precision *is* the container map working on real DI wiring. |
| **Trait** method + late static binding | 25 | Upstream explicitly claims this; verify |
| Eloquent magic (scopes, relations) | 25 | Dynamic; expect *both* tools to struggle — report honestly |
| Interface dispatch → single impl | 25 | Should resolve |

> **Dropped stratum — `app(X::class)->m()` container resolution (2026-07-15).** The
> original set reserved 25 sites for explicit service-container resolution as "the
> hardest realistic case." Measurement retired it as a *standalone* stratum: the
> `app(X::class)->m()` syntax is empirically almost absent in real code — **firefly-iii
> 0 sites, monica 1** (unresolved). It is a phantom stratum. The mechanism it was meant
> to test — the container-binding map (ADR-0009's differentiator) — is instead exercised
> and reported through the **facade** stratum, which is where DI resolution actually
> happens at scale (`Log`/`Auth`/`Cache`/`DB` are ubiquitous; each resolves *only* by
> the container lookup). Container-binding coverage is therefore a property of the
> facade number, not a separate row. The counts above are the evidence.

Labelled once, by hand, against what PhpStorm's "Go to Declaration" resolves to. Stored as `bench/php-callsites.jsonl` in the repo. **Committed. Auditable. Anyone can re-run it.**

Report: precision, recall, F1 — **per stratum**, for Greda and for upstream, on the same set. Including the strata where upstream wins or where both fail. Publishing a loss you own is more persuasive than hiding it.

### 2. Semantic retrieval (the S5 gate)

**200 natural-language queries** over the corpus, each with 1–5 relevant symbols labelled. Written to look like what an agent actually asks: *"where is the order total recalculated after a discount is applied"*, not *"function recalculate"*.

Metric: **nDCG@10**. Gate: ≥ upstream's `semantic_query` on the identical set.

Also run an **ablation** on every commit: with/without each of the 3 rerank signals. Any signal below +1 pt nDCG@10 is deleted. (Upstream ships 11 signals and publishes no ablation. Do the opposite, loudly.)

### 3. Token efficiency

Upstream's headline: 5 structural queries ≈ 3.4k tokens vs ≈ 412k via file-by-file grep — 99.2% reduction.

Replicate the methodology, extend it: **measure whole-session token cost**, including tool definitions in the system prompt. Greda ships 6 tools; upstream ships 14. That difference is paid on *every request of the session*, and upstream's number conveniently excludes it. This is a real, defensible, and slightly cheeky second axis.

### 4. Resource behaviour

- Peak RSS and RSS trajectory over a full Linux-kernel index. Gate: **≤ 1.5 GB, flat** (no monotonic climb).
- Wall-clock and CPU-seconds, split P-core / E-core on Apple Silicon (`powermetrics`).
- Machine usability during index — subjective, but recorded: upstream saturates all cores for 3 minutes.

## CI

- `bench/` crate, `criterion` for micro, custom harness for corpus-level.
- Corpora pinned by commit SHA, fetched and cached in CI.
- Every `main` commit publishes a JSON result to `gh-pages`; regressions >5% fail the build.
- The public benchmark page shows **both** Greda and upstream, on the same corpora, including the rows where upstream wins.

## Explicitly not benchmarked

- **Time-to-full-index as a headline.** It is a vanity metric. Reported, not led with.
- Anything on private repos. `skb2` and `eventico` are regression canaries; their numbers never appear in a published claim.
