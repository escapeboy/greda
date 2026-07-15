# S4 facade/eloquent P0 — diagnosis (trigger-2)

**Date:** 2026-07-15. **Question:** is facade/eloquent P0 a Greda-integration bug
or a real intelephense ceiling? Everything about ADR-0004 forks on the answer.
Method: raw-wire LSP probes (`bench/oracle/tools/lsp_probe.py`) against
`intelephense --stdio`, warm index, on the firefly-iii corpus.

## TL;DR

- **Facades are NOT unresolved.** intelephense resolves `Log::warning` → the
  **facade class's `@method`** `Illuminate\Support\Facades\Log::warning`, reliably
  (~100%), warm, with and without `_ide_helper.php`. It **cannot** reach the
  concrete `Illuminate\Log\LogManager::warning` — the `@method` is terminal
  (`void` return, no `@mixin`), and **no** LSP request (definition / typeDefinition
  / hover) yields the concrete. So P0-vs-the-oracle is a **label-convention
  mismatch** (facade-class vs runtime-concrete), not a capability failure.
- **Eloquent P0 has two causes:** (1) a real bug in *our* labelled set — the
  eloquent `symbol` field held the whole source line, so `emit-s4`'s `method_col`
  mis-anchored and resolved the argument (`$type->value` → `BackedEnum::$value`)
  instead of `create`; (2) even at the correct `create` column, intelephense
  returns `definition: []` / `hover: null` — the magic static `Model::create`
  (`__callStatic`→Builder) is a genuine ceiling without `ide-helper:models`
  `@method` generation (which needs a migrated DB).
- **H2 (missing `_ide_helper.php`) and H3 (cold/unindexed) are RULED OUT** as the
  cause for facades: generating the helper and warming the index change nothing.

## H1 — what request, what response (facade `Log::warning`)

`app/Console/Commands/Upgrade/UpgradesDatabase.php:38` → `Log::warning('…')`, token
`warning` at col 9, `indexingEnded` observed (warm).

| request | response |
|---|---|
| `textDocument/definition` | → `vendor/…/Support/Facades/Log.php:22` (the `@method` docblock line on the **facade class**) — a real target, NOT null |
| `textDocument/typeDefinition` | `null` |
| `textDocument/hover` | `__Illuminate\Support\Facades\Log::warning__` … `public static function warning($message, $context)` … `@return void` |

Greda's resolver (`resolver.rs`) does exactly the right thing with this: it takes
`definition` (has a target) then parses the hover FQN → emits
`Illuminate\Support\Facades\Log::warning` at `Provenance::Lsp`. That is a **correct
static resolution**. The prediction dump confirms it is uniform across facades:
`Mail::send`→`Facades\Mail::send`, `Vite::useCspNonce`→`Facades\Vite::useCspNonce`,
every `Log::*`→`Facades\Log::*`. **0/30 are null; 30/30 resolve to the facade class.**

Why not the concrete? The `Log` facade declares `@method static void warning(...)`
(self-attributed, `void`), **no `@mixin \Illuminate\Log\LogManager`**. The concrete
lives behind `getFacadeAccessor()` → container binding `'log'` → `LogManager` —
**runtime** knowledge no LSP has. The `@method` is where the type surface ends.

## H2 — generate `_ide_helper.php`, re-probe

`barryvdh/laravel-ide-helper` **is** installed in firefly's vendor. Ran
`artisan ide-helper:generate` (8133-line `_ide_helper.php` written). Re-probed the
same site, fresh index. **Identical result** — `definition` → Facades/Log.php:22,
`typeDefinition` null, `hover` → `Facades\Log::warning`. ide-helper generates **no
`class Log` stub and no `@mixin`** for the log-level facades (its methods are
already `@method` on the framework facade), so intelephense is unchanged. Missing
ide-helper is **not** the cause for these facades.

(Note: `ide-helper:models` — which *does* write `@method` onto Eloquent models and
would help the eloquent stratum — needs a migrated DB and was not run.)

## H3 — warm index / stubs

`indexingEnded` was observed before every probe; `definition` returns a target, so
the index is warm and vendor is indexed. Not a cold-start artifact.

## Eloquent probe (`AccountType::create`, correct column 33)

`definition: []`, `typeDefinition: null`, `hover: null`. Genuine non-resolution of
the magic static. Separately, our labelled set mis-set `symbol` for eloquent (whole
line) — a real bug to fix in `build_callsites.py` (eloquent `symbol` must be
`Class::method`), which corrupted the earlier eloquent predictions
(`BackedEnum::$value`).

## What this means for ADR-0004 — THE FORK (needs a decision)

ADR-0004 claims *"intelephense does facades correctly today; the 80%→97% gap is the
product."* The evidence refines this: intelephense resolves facades **correctly to
the facade class**, 100% — but **never to the runtime concrete**. So the target
convention decides everything:

- **Option A — facade-class IS the target (integration fix, cheap).** Accept
  `Illuminate\Support\Facades\Log::warning` as a correct resolution. Then the
  ORACLE label convention is what's off (it demands the runtime concrete); relabel
  facade/eloquent expected targets to the canonical static declaration (facade
  class `@method`), and greda re-scores ~100% on facades. ADR-0004 holds verbatim.
  Product = "resolve to the canonical declaration, honestly, where upstream
  name-guesses wrong." This is a **number-moving definitional change** to the gate's
  ground truth → not taken unilaterally.
- **Option B — runtime concrete IS the target (thesis change → ADR-0009).**
  intelephense cannot deliver it; greda needs a framework-aware **post-LSP rewrite**:
  facade-alias map (`config/app.php` aliases + `getFacadeAccessor` → container
  binding → concrete) + container-binding map (service-provider `bind`/`singleton`),
  tagged `via: facade|container`. This supersedes ADR-0004's *specific* facade
  claim while keeping its real-LSP/provenance core (which the static strata VALIDATE
  at P83–91). Re-target facade/eloquent ≥90%, overall ≥97%. Real thesis change.

**The static-strata result stands and is strong either way:** greda P83/R83 on
direct_static, P91 trait_lsb, P89 interface — vs upstream P38/R10 with
confident-wrong guesses. The differentiator (honest, precise real-LSP) is real. The
fork is only about the facade/eloquent *target convention*.

## Recommendation

Option B (ADR-0009). Rationale: the product's pitch is resolving to **what actually
runs** — the concrete the developer's call reaches — which is precisely where
upstream's textual guessing fails and a facade-alias/container map (bounded, static,
parseable from `config/` + service providers) wins. Option A concedes the
differentiator to "correct declaration" which any LSP already gives. But this is a
thesis change and the choice is the user's — **STOPPING for that decision** rather
than relabeling the oracle or drafting a superseding ADR unilaterally.

Independent of the fork, fix the eloquent `symbol` bug in `build_callsites.py`.
