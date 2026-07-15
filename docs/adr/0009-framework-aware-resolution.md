# ADR-0009 — Framework-aware post-LSP rewrite for Laravel runtime indirection

**Status:** Accepted (2026-07-15) · **Date:** 2026-07-15
**Supersedes:** the *specific* facade/container/Eloquent-magic claim in
[[0004-real-lsp-not-hybrid-lsp]] — **not** its core. ADR-0004's real-LSP-over-hybrid
decision, its four provenance tiers, and its honesty/treadmill/lazy arguments all
**stand** and are validated by the evidence below.

## ⟢ 2026-07-15 reframe (post-S4-green) — the differentiator, stated honestly

After S4 went green (concrete-claim precision 97.8%) the container evidence sharpened
the claim. The reframe is a **documentation change, not a redesign** — the code in
`greda-semantics::laravel` already implements exactly this (facade resolution routes
*through* the container map; they were never two independent mechanisms):

- **The differentiator is "we model the DI wiring that powers *facade* resolution"
  (the common case) — NOT "we resolve `app(X::class)->m()` calls no one else does"
  (the rare one).** More modest, still unique versus upstream, and *true*: the
  `app(X::class)->m()` syntax is empirically almost absent in real code (firefly-iii
  0 sites, monica 1 unresolved). A "container" stratum standing on that syntax is a
  phantom. What is *not* a phantom is the container-binding **map**: every facade call
  (`Log::…`, `Auth::…`, `Cache::…` — ubiquitous) resolves to its concrete only by
  looking the accessor key up in that map. Same mechanism, common entry point.
- **Facade-map and container-map are ONE documented layer** — one DI model seen from
  two entry points: a facade accessor (`getFacadeAccessor()` → key) or an explicit
  `app('key')` / `app(Interface::class)`. Both terminate in the same
  `key|abstract → concrete` lookup. Below they are described together as the
  **DI-resolution layer**; the split into "bullet 1 container / bullet 2 facade" is
  retained only to show the two entry points, not two subsystems.
- **"container" is dropped as a separate benchmark stratum.** Container-binding
  coverage is reported as a *property of the facade stratum* (facade P94 IS the
  container map working on real DI wiring). `benchmark-corpus.md` records the
  `app(X::class)->m()` rarity with the corpus counts as evidence.

The rest of this ADR is the original approved text; read bullets 1–2 of the Decision
as the two entry points into the single DI-resolution layer described above.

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

Add a **framework-aware post-LSP rewrite pass** (lane D). The load-bearing layer is
the **container-binding map**; a facade map and an Eloquent map are thin structural
routers on top of it. All maps are **parsed from the codebase**, never hardcoded.
Every rewrite carries a `via: facade|container|eloquent` tag and a fallback rule.

1. **Container-binding map — the differentiator.** Parse service providers'
   `register()` for `$this->app->{bind,singleton,scoped,instance}(Abstract, Concrete)`,
   `bind('key', Concrete::class)`, and closure bindings whose body is a simple
   `return new Concrete(...)`. Build `abstract|key → concrete`. Rewrite an
   interface-typed / `app(X::class)->m()` edge to the bound concrete, `via: container`.
   **This is what no static resolver has** — the runtime DI wiring.
2. **Facade map — static router into (1).** For each `Facade` subclass, read
   `getFacadeAccessor()` (a container key or `::class`) + `config/app.php` aliases,
   then resolve that key **through the container map**. Rewrite
   `Facades\Log::warning` → `LogManager::warning`, `via: facade`. The facade half is
   *not* a separate runtime claim — the accessor is a static literal; its power comes
   entirely from (1).
3. **Eloquent map — structural.** For classes extending `Model`, map the static/
   `__call` magic (`create/find/where/first/count`, `scopeFoo`↔`foo()`, relations) to
   `Builder::<m>` / the model, from "extends Model" alone — no binding parse. `via: eloquent`.

**Coverage is bounded and must be reported, not assumed (measured — see
`docs/spikes/s4-p0-diagnosis.md`).** A pure-static parse recovers only **~55% of the
oracle's facade sites**: Laravel binds many keys through **runtime method-chain
closures** (`Schema` = `'db.schema'` → `$app['db']->connection()->getSchemaBuilder()`,
40% of the facade stratum) and through **delegating managers** (`Mail` → `MailManager`
but the runtime target is `Mailer`). Eloquent is ~100% structural; the container
stratum is as-yet unmeasured (no app-code sites in firefly; monica/cachet pending).

**So the pass has three tiers, in order, and stops at the first hit:**
- **static map** (`new X` / `::class` bindings + structural Eloquent) — deterministic;
- **`runtime` provenance tier** (ADR-0004, already defined) for the closure/delegation
  cases a static parse cannot follow — capture accessor→concrete from an actual trace
  (exactly how the S4 oracle was built), tagged `via:…` at `provenance: runtime`;
- **honest fallback:** if neither resolves, **keep the LSP facade-class / interface
  edge** (tagged), never emit a guessed concrete.

A static-map or structural rewrite stays at **`provenance: lsp`** (the binding is
declared in parsed code, as deterministic as the LSP edge). A runtime-captured rewrite
is `provenance: runtime`. Ambiguous/absent → no-op fallback. **Never a wrong concrete.**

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

### Honest split of the justification (one layer, two entry points)

*(Reframed 2026-07-15 — see the note at the top. The two bullets are the two entry
points into the single DI-resolution layer, not two subsystems with unequal claims.)*

- The **container-binding map** is the load-bearing structure and earns the "runtime
  structure no static resolver models" claim. Interface→concrete DI wiring is
  registered in providers and is invisible to intelephense, upstream's Hybrid-LSP,
  phpactor, and ide-helper alike. Its value shows up **overwhelmingly through the
  facade entry point** (`Log`/`Auth`/`Cache` are everywhere), not through the rare
  explicit `app(X::class)->m()` call.
- The **facade accessor** is the *common entry point* into that map, not a second
  claim: `getFacadeAccessor()` returns a static literal and `config/app.php` aliases
  are static; the resolution power is entirely the container lookup that literal keys
  into. If Laravel bound every facade key to a `new Concrete`, ide-helper-style
  `@mixin` generation could in principle codify it — **but measurement shows Laravel
  does not**: `Schema`/`Mail`-class bindings go through runtime closures/delegation
  that neither a static map nor ide-helper resolves (H2 confirmed ide-helper adds no
  `@mixin` and reaches no concrete). So the layer is justified *empirically* (it
  recovers ~55–60% of facade sites statically at P94, more via the runtime tier), not
  by a blanket "no one models this" claim — and specifically **not** by the phantom
  `app(X::class)->m()` stratum, which the corpora show is vanishingly rare.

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

S4 stays **≥97% concrete precision overall**. This ADR is *how* we approach it
honestly — but **no blanket "facade ≥90%" target**, because measurement shows a
static rewrite covers only ~55% of facade sites; a ≥90% target over that subset
would be the precision-without-recall trap. Instead, per stratum report **three
numbers together**: (a) precision on rewritten edges, (b) the **covered fraction**
(share of sites the rewrite reaches, static + runtime tiers), (c) the fallback rate
(sites left at the honest facade-class/interface edge). A rewrite that is 100%
precise on 55% of facades is reported as exactly that, not as "≥90%". Overall ≥97%
is reached only if covered-fraction × precision + static-strata performance clears
it; if not, that is a reported blocker, never a threshold edit. The `via`/provenance
tags let `greda_trace(min_provenance:"lsp")` exclude runtime-tier rewrites for
callers who want only statically-proven edges.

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
