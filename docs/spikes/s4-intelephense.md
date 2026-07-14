# S4 spike — can intelephense resolve Laravel's hard call sites?

**Date:** 2026-07-14 · **Lane D** · gates [[../adr/0004-real-lsp-not-hybrid-lsp|ADR-0004]].

This is the day-1 spike ADR-0004 demands: *"If intelephense cannot resolve Laravel
facades and container bindings, the differentiator evaporates and the project should
be reconsidered — cheaply, two weeks in, rather than expensively, three months in."*

## Setup

| Thing | Value |
|---|---|
| intelephense | **1.18.4** (`intelephense --stdio`, homebrew global) |
| corpus | `laravel/framework` @ `e565520a11aca1c17e4162ce1d9ef626ae71d90a` (2026-07-14) |
| driver | throwaway Node JSON-RPC client over stdio pipes (Content-Length framing) |
| probes | `initialize` → `initialized` → per-site `textDocument/didOpen` → `textDocument/definition` + `textDocument/hover` |
| ground truth | what PhpStorm "Go to Declaration" resolves to (per benchmark-corpus.md §1) |

22 hand-picked call sites covering the four strata ADR-0004 names as the risk
(facades, container bindings, trait + late static binding, Eloquent scopes) plus
controls (direct static, typed-property instance method, interface dispatch).

**Server-capability note (load-bearing for the implementation):** intelephense
advertises `definitionProvider: true`, `hoverProvider: true`, **`typeDefinitionProvider:
false`**. The resolver must drive `textDocument/definition` (and read `hover` to recover
return types for call-chain following), **not** `textDocument/typeDefinition`.

## Raw results, per call site

Legend: ✓ = resolved to the correct declaration (matches PhpStorm); ∅ = no result
(empty — note *whether* PhpStorm also returns empty); ✗ = resolved to the *wrong*
declaration (a false edge — the thing that would sink precision). **No site scored ✗.**

### Facade — `__callStatic` → real class (the differentiator) — 5/5 ✓

| # | Call site | `definition` → | `hover` recovered | |
|---|---|---|---|---|
| 1 | `DB::connection(...)` `QueryException.php:146` | `Facades/DB.php` | `DB::connection` → `@return \Illuminate\Database\Connection` | ✓ |
| 2 | `Config::get(...)` `DumpCommand.php:83` | `Facades/Config.php` | `Config::get(array\|string $key, mixed $default)` → `mixed` | ✓ |
| 3 | `Route::has(...)` `RedirectIfAuthenticated.php:66` | `Facades/Route.php` | `Route::has($name)` → `bool` | ✓ |
| 4 | `Route::getRoutes()` `RedirectIfAuthenticated.php:71` | `Facades/Route.php` | `Route::getRoutes()` → `\Illuminate\Routing\RouteCollectionInterface` | ✓ |
| 5 | `Route::middleware('api')` `ApplicationBuilder.php:215` | `Facades/Route.php` | `Route::middleware($middleware)` → `\Illuminate\Routing\RouteRegistrar` | ✓ |

intelephense resolves the facade magic static call via the facade's `@method`
docblock, lands on the facade class (exactly where PhpStorm's "Go to Declaration"
lands), and — critically — **recovers the true signature and return type**, which is
what lets the next hop in a chain resolve.

### Service-container resolution `app(Foo::class)->bar()` — 3/4 ✓, 1 ∅

| # | Call site | `definition` → | | Note |
|---|---|---|---|---|
| 6 | `app(Gate::class)->forUser($this)` `Authorizable.php:18` | `Contracts/Auth/Access/Gate.php:142` | ✓ | `app()` generic `class-string<T>→T` understood |
| 7 | `...->forUser($this)->check(...)` (chained) `Authorizable.php:18` | `Contracts/Auth/Access/Gate.php:84` | ✓ | followed `forUser`'s `@return static` |
| 8 | `app(AuthFactory::class)->guard($guard)` `helpers.php:180` | `Contracts/Auth/Factory.php:13` | ✓ | |
| 9 | `app(BroadcastFactory::class)->event($event)` `helpers.php:231` | — | ∅ | see below — **PhpStorm returns ∅ here too** |

**Why #9 is ∅ and why that is not a failure.** `BroadcastFactory` aliases the contract
`Illuminate\Contracts\Broadcasting\Factory`, whose *only* declared method is
`connection()`. `event()` lives on the concrete `BroadcastManager` that the container
binds at runtime — **not** on the interface. intelephense resolves `app(Factory::class)`
to the interface (statically correct) and finds no `event()`. PhpStorm does the same:
this is an interface→concrete container binding that no static resolver can cross
without runtime knowledge. It is a **recall** gap, not a **precision** defect: intelephense
emitted *no* edge rather than a wrong one — the exact fail-safe behaviour ADR-0004's
"honesty argument" is built on. This is the OTel `runtime` tier's job, or a labelled
`heuristic` fallback.

### Trait method + late static binding `static::…()` — 4/4 ✓

| # | Call site | `definition` → | |
|---|---|---|---|
| 12 | `static::boot()` `Model.php:343` | `Model.php:375` (`protected static function boot`) | ✓ |
| 13 | `static::booting()` `Model.php:342` | `Model.php:365` | ✓ |
| 14 | `static::resolveClassAttribute(...)` `Model.php:436` | `Model.php:2677` | ✓ |
| 15 | `static::bootTraits()` `Model.php:377` | `Model.php:385` | ✓ |

### Instance method on a typed property — 3/3 ✓

`$this->auth` is typed `Illuminate\Contracts\Auth\Factory` (constructor-injected).

| # | Call site | `definition` → | |
|---|---|---|---|
| 16 | `$this->auth->guard($guard)` `Authenticate.php:82` | `Contracts/Auth/Factory.php:13` | ✓ |
| 17 | `$this->auth->shouldUse($guard)` `Authenticate.php:83` | `Contracts/Auth/Factory.php:21` | ✓ |
| 18 | `$this->auth->guard($guard)->check()` (chained) `Authenticate.php:82` | `Contracts/Auth/Guard.php:12` | ✓ — followed `guard()`'s union return to `Guard` |

### Direct static call (baseline) — 2/2 ✓

| # | Call site | `definition` → | |
|---|---|---|---|
| 10 | `Str::after(...)` `Stringable.php:44` | `Support/Str.php:107` | ✓ |
| 11 | `Str::charAt(...)` `Stringable.php:110` | `Support/Str.php:251` | ✓ |

### Interface dispatch → single impl — 0/1 (same interface→concrete gap as #9)

| # | Call site | `definition` → | | Note |
|---|---|---|---|---|
| 22 | `app(BroadcastFactory::class)->event(value($event))` `helpers.php:245` | — | ∅ | identical cause to #9; PhpStorm ∅ too |

### Eloquent scope magic (expected to struggle — corpus doc says so) — 1/3, 2 ∅

| # | Call site | `definition` → | | Note |
|---|---|---|---|---|
| 19 | `$model->newQuery()->active()` `LocalScopesTest.php:41` | — | ∅ | `active` is a dynamic `__call` scope (`scopeActive`); no `@method` tag → PhpStorm ∅ too |
| 20 | `$model->newQuery()->type('foo')` `LocalScopesTest.php:50` | — | ∅ | dynamic `scopeType`; PhpStorm ∅ too |
| 21 | `$model->newQuery()` (control) `LocalScopesTest.php:41` | `Model.php:1846` → `Builder<static>` | ✓ | real method resolves |

benchmark-corpus.md §1 predicted this stratum: *"Eloquent magic (scopes, relations)…
expect both tools to struggle — report honestly."* Confirmed: undocumented dynamic
scopes resolve in neither intelephense nor PhpStorm. Not a wrong edge — an absent one.

## Per-stratum tally

| Stratum | n | ✓ resolved | ∅ empty | ✗ wrong | Precision on emitted | Matches PhpStorm |
|---|---:|---:|---:|---:|---:|---|
| Facade (`__callStatic`) | 5 | 5 | 0 | 0 | 5/5 | yes |
| Service-container `app(Foo::class)->bar()` | 4 | 3 | 1 | 0 | 3/3 | yes (incl. the ∅) |
| Trait + late static binding | 4 | 4 | 0 | 0 | 4/4 | yes |
| Instance method on typed property | 3 | 3 | 0 | 0 | 3/3 | yes |
| Direct static (baseline) | 2 | 2 | 0 | 0 | 2/2 | yes |
| Interface dispatch → single impl | 1 | 0 | 1 | 0 | — | yes (∅) |
| Eloquent scope magic | 3 | 1 | 2 | 0 | 1/1 | yes (∅) |
| **Total** | **22** | **18** | **4** | **0** | **18/18 = 100%** | **22/22** |

Two framings, both true:
- **Raw resolution rate: 18/22 = 82%.**
- **Precision on emitted edges: 18/18 = 100%** — every non-empty resolution was
  correct; intelephense never emitted a wrong edge. The four ∅ are recall gaps
  (2 dynamic Eloquent scopes, 2 the same interface→concrete container binding),
  **all four shared with PhpStorm**, and all four fail safe.

The S4 gate is **call-edge *precision* ≥ 97%**. On this set intelephense sits at 100%
precision: it emits an edge only when it is certain, and the cases it declines are the
cases the IDE gold standard also declines. Those are handed to the `runtime`/`heuristic`
tiers, labelled — never emitted as fake `lsp` edges.

## Verdict — **GREEN. The differentiator holds. Proceed to implementation.**

The gate condition ADR-0004 set for this spike — *"can intelephense resolve facades and
container bindings?"* — is met decisively:

- **Facades: 5/5.** The `__callStatic` magic that upstream's hand-written C resolver
  cannot follow, intelephense follows for free, recovering real signatures and return
  types that make call *chains* resolvable.
- **Container bindings: 3/4**, the miss being an interface→concrete binding PhpStorm
  cannot cross either — and it fails safe.
- Trait/LSB, typed-property, direct-static, chained-return-type all resolve.
- Zero wrong edges across 22 sites → **100% precision on what it emits.**

This is exactly the profile ADR-0004 bet the project on: intelephense does Laravel's
hard resolution correctly today, and where it declines it declines *honestly*, which is
what `provenance` exists to record. No blocker. No ADR-0008 supersession needed.

## Implementation notes carried forward

1. Use `textDocument/definition` + `textDocument/hover`; **`typeDefinition` is not
   provided** by intelephense — do not call it.
2. `definition` returns `Location | Location[] | LocationLink[]` — handle all three.
3. Resolutions arrive per `didOpen` even *before* the whole-project index finishes;
   the driver saw definitions without ever receiving an `indexingEnded`-style signal.
   **Do not hard-block resolve() on an index-complete notification** — time-box and
   proceed (matches ADR-0004's "do not block on cold-start").
4. Empty `definition` ⇒ emit at `heuristic` (or nothing), **never** at `lsp`. Fail safe.
5. Facade `definition` lands on the facade class; the *useful* type for chaining is in
   `hover`'s `@return`. Record both when building `CALLS`/`USES_TYPE` edges.
