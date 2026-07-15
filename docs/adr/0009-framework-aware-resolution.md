# ADR-0009 — Framework-aware post-LSP rewrite for Laravel runtime indirection

**Status:** Proposed (awaiting approval) · **Date:** 2026-07-15
**Supersedes:** the *specific* facade/container/Eloquent-magic claim in
[[0004-real-lsp-not-hybrid-lsp]] — **not** its core. ADR-0004's real-LSP-over-hybrid
decision, its four provenance tiers, and its honesty/treadmill/lazy arguments all
**stand** and are validated by the evidence below.

## Context — the evidence that forces this

ADR-0004 asserts: *"Intelephense does all of that correctly, today … For Laravel —
facades (`__callStatic`), the service container, Eloquent magic … the difference
between 80% and 97% call-edge precision is the [product]."* The S4 re-score against
an **independent runtime oracle** (2026-07-15) and a raw-wire LSP diagnosis
(`docs/spikes/s4-p0-diagnosis.md`) show that claim is **wrong about the target**:

- Intelephense resolves `Log::warning` **reliably (30/30)** — but to the **facade
  class's `@method`**, `Illuminate\Support\Facades\Log::warning`, never to the
  runtime concrete `Illuminate\Log\LogManager::warning`. `definition` lands on the
  `@method` docblock; `hover` returns the facade class; `typeDefinition` is null.
- The concrete is **structurally unreachable** by any LSP request: the `@method` is
  terminal (`void`, no `@mixin`), and the concrete lives behind
  `getFacadeAccessor()` → container binding — **runtime** structure a static
  type-resolver does not model. Generating `_ide_helper.php` (H2) and warming the
  index (H3) change nothing.
- Eloquent magic (`Model::create`, scopes) → `definition: []`: unresolvable without
  per-model `@method` generation against a migrated DB.

So real-LSP measured **56% concrete precision** — with **facade P0 / eloquent P0**
and **P83–91 on the static strata** (direct-static, trait+LSB, interface), beating
upstream's Hybrid-LSP (P38/R10 on direct-static, confident-*wrong* guesses). The
LSP core is validated; the Laravel-dynamic gap is real and intelephense cannot
close it alone.

## Decision

Add a **framework-aware post-LSP rewrite pass** (lane D) that maps an LSP-resolved
facade/interface/model-magic edge to its **concrete runtime target**, using maps
**parsed from the codebase** — never hardcoded framework knowledge:

1. **Facade map.** For every class extending `Illuminate\Support\Facades\Facade`,
   read its `getFacadeAccessor()` return (a container key or `::class`), plus the
   global aliases in `config/app.php` (`'Log' => …\Facades\Log::class`). Resolve the
   accessor key through the container map (below) to the concrete. Rewrite
   `Facades\Log::warning` → `Illuminate\Log\LogManager::warning`, tag `via: facade`.
2. **Container-binding map.** Parse service providers' `register()` for
   `$this->app->{bind,singleton,scoped,instance}(Abstract, Concrete)` and
   `bind('key', Concrete::class)`. Build `abstract|key → concrete`. Rewrite an
   interface-typed or `app(X::class)->m()` edge to the bound concrete, tag
   `via: container`. Only when the binding is **unambiguous**; otherwise keep the
   honest LSP edge (interface) — never guess.
3. **Eloquent map.** For classes extending `Illuminate\Database\Eloquent\Model`,
   resolve the static/`__call` magic surface structurally: `create/find/where/…` →
   `Builder::<m>`; `scopeFoo` ↔ `foo()`; relations. Tag `via: eloquent`.

The rewritten edge stays at **`provenance: lsp`** — it is not a guess: the binding
is *declared in the code we parsed*, as deterministic as the LSP edge it refines.
The `via` tag makes every rewrite auditable and distinguishable from a raw LSP edge
(same mechanism as the dispatch-collapse policy). If a map lookup is ambiguous or
absent, the pass is a **no-op** and the honest facade-class/interface edge remains —
fail-safe, never a wrong concrete.

## Rationale — why this is NOT the treadmill ADR-0004 warns against

ADR-0004's treadmill argument (do not reimplement type inference across 12
languages) is fully intact. This pass does **not** reimplement type resolution — it
consumes intelephense's resolution and applies a **bounded, declarative** rewrite
read from `config/` and service providers. Two independent facts prove it is not
redundant with intelephense or `_ide_helper.php`:

- **Proven by H2:** the ide-helper does *not* make intelephense reach the concrete
  for log-level facades (no `@mixin` emitted). So we are not re-doing ide-helper's
  job.
- **Structural:** the container-binding chain is *runtime* wiring. No static
  type-resolver — intelephense, upstream's Hybrid-LSP, phpactor, scip-php — models
  it (the S4 comparison confirms upstream is also P0 on facades). This is the
  precise gap that *is* the product: **resolve to what actually runs**, where every
  competitor either stops at the interface or textually guesses wrong.

It is Laravel-specific by design (facades/container/Eloquent are Laravel's
indirections). The same pattern — parse the framework's declared DI wiring, rewrite
post-LSP — generalises to other frameworks later; it is not per-facade hardcoding.

## Costs, stated plainly

1. **New Laravel-specific code in lane D** (map parsers + rewrite pass). Bounded, but
   real surface to maintain against Laravel's own evolution of facade/binding idioms.
2. **Map staleness:** the maps must be re-parsed when `config/` or providers change;
   wire into the watcher (S6). A stale map risks a wrong concrete — mitigated by the
   unambiguous-only rule and fail-safe no-op.
3. **Not universal:** covers Laravel. Symfony/other DI frameworks need their own map
   parsers (future ADRs). Non-Laravel PHP is unaffected (pass is a no-op).
4. **Eloquent-via-DB gap:** model `@method` from a live schema (`ide-helper:models`)
   is out of scope; the structural map covers the common magic (`create`, scopes,
   relations), not dynamic attribute accessors.

## Gate (unchanged — thresholds are never edited)

S4 stays **≥97% concrete precision overall**. This ADR is *how* we meet it honestly:
re-target **facade ≥90%, eloquent ≥90%** via the rewrite pass, with the static
strata already at P83–91. The `via`-tagged concrete edges are scored against the
runtime oracle exactly as today. If the pass cannot honestly reach ≥90% on a
stratum, that is reported (blocker), not thresholded away.

## Relationship to ADR-0004

| ADR-0004 element | Status after this ADR |
|---|---|
| Real LSP, not hybrid LSP | **Stands** — validated (P83–91 vs upstream P38/R10) |
| Four provenance tiers | **Stands** — rewrite lives at `lsp` + `via` tag |
| Honesty (labelled edges, `min_provenance`) | **Stands** — `via` extends it |
| Treadmill argument | **Stands** — no type-inference reimplemented |
| Lazy / T0 / SCIP import | **Stands** |
| "Intelephense does facades correctly today → concrete" | **Superseded** — it resolves to the facade *class*; concrete needs this pass |

## Rejected alternatives

- **Relabel the oracle to the facade class (option A).** Concedes the differentiator
  — any LSP already returns the facade class; the product's pitch is the concrete.
- **Require `_ide_helper.php`.** Proven insufficient (H2); also a per-repo setup
  dependency ADR-0006 avoids.
- **Textual guess to concrete.** That is upstream's approach; the S4 data shows it
  produces confident-wrong edges (`Arr::first`→`UserRepositoryInterface::first`).
