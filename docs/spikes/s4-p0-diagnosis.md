# S4 facade/eloquent P0 — diagnosis (trigger-2)

**Date:** 2026-07-15. **Question:** is facade/eloquent P0 a Greda-integration bug or
a real intelephense ceiling? ADR-0004 forks on the answer. Method: raw-wire LSP
probes (`bench/oracle/tools/lsp_probe.py`) against `intelephense --stdio`, warm
index, firefly-iii corpus. All three hypotheses measured with wire data below.

## What greda-semantics actually sends (H1 — the request)

`resolver.rs` sends **`textDocument/definition`** (target check) then
**`textDocument/hover`** (recover the FQN from the hover's leading bold token).
`client.rs:6` notes intelephense **does not advertise `typeDefinition`**. So greda's
answer is the hover FQN. There is no "wrong/missing request" — see the wire data.

### H1 — raw wire, `Log::warning`, NO `_ide_helper.php`

```
REQUEST  textDocument/definition {position:{line:37,character:9}}   // token `warning`
RESPONSE [ { uri: …/vendor/laravel/framework/src/Illuminate/Support/Facades/Log.php,
             range:{start:{line:22,character:3}, end:{line:22,character:80}} } ]
         // → the @method docblock line ON THE FACADE CLASS (a real target, not null)

REQUEST  textDocument/typeDefinition {…}
RESPONSE null

REQUEST  textDocument/hover {…}
RESPONSE { contents:{ value: "__Illuminate\\Support\\Facades\\Log::warning__ …
                              public static function warning($message, $context) …
                              @return void" } }
```

So intelephense resolves `Log::warning` — **to the facade class's `@method`**,
`Illuminate\Support\Facades\Log::warning`. Uniform across the oracle: `Mail::send`→
`Facades\Mail::send`, `Vite::useCspNonce`→`Facades\Vite::useCspNonce`, every
`Log::*`→`Facades\Log::*`. **0/30 null; 30/30 resolve to the facade class.** Greda
keeps this correctly. It just isn't the runtime concrete the oracle labels.

**Why not the concrete.** `Log.php` (framework source) declares
`@method static void warning(string|\Stringable $message, array $context = [])`
(self-attributed, `void`) and `@see \Illuminate\Log\LogManager` (documentation
only — intelephense does not resolve methods through `@see`), and
`getFacadeAccessor(){ return 'log'; }`. **There is no `@mixin`.** So intelephense
attributes `warning` to the facade class; the concrete `LogManager::warning` lives
behind `getFacadeAccessor()` → container binding `'log'` → `LogManager` — **runtime
wiring** no LSP models.

## H2 — generate `_ide_helper.php`, re-probe warm (MEASURED, not concluded)

Ran `artisan ide-helper:generate` (firefly, barryvdh installed → `_ide_helper.php`,
8133 lines). Fresh index. **Identical wire response:**

```
REQUEST  textDocument/definition {token `warning`}
RESPONSE [ { uri: …/Facades/Log.php, range:{line:22,…} } ]     // unchanged
REQUEST  textDocument/typeDefinition
RESPONSE null                                                   // unchanged
REQUEST  textDocument/hover
RESPONSE "__Illuminate\\Support\\Facades\\Log::warning__ … @return void"   // unchanged
```

**Why ide-helper changes nothing here:** it writes **no `class Log` stub and no
`@mixin`** for the log-level facades (grep: the only `@mixin` tags in the generated
file are `Macroable` and `RouteRegistrar`; there is no `class Log`). Laravel's `Log`
facade already ships **complete** `@method` docblocks in the framework, so
ide-helper has nothing to add — and those tags point at the facade, not
`LogManager`. **So the premise "ide-helper writes @method pointing at LogManager" is
false for core facades: the tags self-attribute, `void`, no `@mixin`.** Missing
ide-helper is NOT the cause; generating it is NOT the fix.

## H3 — stubs / index state at query time

greda's `initialize` sends only `initializationOptions:{storagePath}` (no custom
`stubs`, no licence). `root_uri` covers the whole corpus incl. `vendor/`.
`indexingEnded` is observed before every probe, and `definition` returns targets
from `vendor/` — so **vendor is indexed and the server is warm**. Not a cold-start
or missing-stub artifact.

## Eloquent (`AccountType::create`, correct column 33)

```
REQUEST  textDocument/definition {token `create`}
RESPONSE []          // empty
REQUEST  textDocument/hover
RESPONSE null
```

Genuine non-resolution of the magic static (`__callStatic`→Builder; no `@method` on
the model without `ide-helper:models` + a migrated DB). Separately, a real bug in
**our** set: `build_callsites.py` had put the whole source line in the eloquent
`symbol`, so `emit-s4`'s `method_col` mis-anchored onto the argument
(`$type->value`→`BackedEnum::$value`). **Fixed** (`7ff150b`): eloquent `symbol` is
now `Class::method`.

## Verdict on H1/H2/H3

Our request is correct; ide-helper and a warm index do not reach the concrete;
intelephense **structurally cannot** cross to the runtime concrete for facades or
Eloquent magic. **P0-vs-the-oracle is a facade-class-vs-runtime-concrete convention
gap, driven by a real ceiling — not our bug.** ADR-0004's static-LSP core is
validated by the static strata (P83–91 vs upstream P38/R10); its *specific* "does
facades correctly → concrete" claim is refuted.

## The coverage number — how much can a static rewrite actually recover?

**This is the make-or-break design number** (precision-without-recall check).
Prototyped the ADR-0009 map as a *measurement* (parse `getFacadeAccessor` +
service-provider bindings; not implemented in greda). The 30 facade sites are 8
distinct facades:

| facade | sites | accessor | binding → concrete | static-parseable? |
|---|--:|---|---|---|
| Log | 10 | `'log'` | `new LogManager` | ✅ correct |
| Schema | **12** | `'db.schema'` | closure `$app['db']->connection()->getSchemaBuilder()` | ❌ **method-chain, unparseable** |
| Blade | 2 | `'blade.compiler'` | `new BladeCompiler` | ✅ |
| Auth | 2 | `'auth'` | `new AuthManager` | ✅ |
| Vite | 1 | `Vite::class` | (accessor IS the concrete) | ✅ |
| Mail | 1 | `'mail.manager'` | `new MailManager` — but runtime delegates to **Mailer** | ❌ **delegation mismatch** |
| Response | 1 | `ResponseFactory` (interface) | closure `new ResponseFactory` | ~ parseable (better parser) |
| Validator | 1 | `'validator'` | `new Factory` | ✅ |

**Static parse recovers 5–6/8 facades = ~16–17/30 sites ≈ 55%.** The killers:
- **Schema (12 sites, 40% of the stratum)** binds via a runtime method-chain closure
  — no static parse follows `->connection()->getSchemaBuilder()`.
- **Mail** exposes the delegation trap: accessor→binding gives the *manager*
  (`MailManager`), the runtime hits the *delegate* (`Mailer`) — the oracle's target.
  A binding map that stopped at the manager would emit a WRONG concrete.

So a blanket **"facade ≥90%" is a target over ~55% of sites** — exactly the
precision-without-recall trap. **Per-stratum coverage of a static rewrite:**
- **facade: ~55%** (Schema closure + Mail delegation are hard; the rest parse).
- **eloquent: ~100% structural** — every site is `Model::create|count|scope…` →
  `Builder::<m>`, derivable from "class extends Model" without any binding parse.
- **container: 0 oracle sites** — the stratum the map most targets has NO data here;
  its coverage is **unmeasured** (needs monica/cachet, in progress).

## Implication for ADR-0009 (feeds the rewrite there)

1. **Split the justification.** The container-binding map is the genuine
   differentiator (runtime DI wiring no static tool models). The **facade map is a
   thin static router INTO the container map** (accessor literal + `config/app.php`
   aliases), NOT a separate "runtime structure" claim — the user's split is correct.
2. **A pure-static rewrite tops out ~55% on facades** because Laravel binds through
   closures/method-chains and delegating managers. To reach ≥90% honestly, the
   closure/delegation cases need the **`runtime` provenance tier** (ADR-0004 already
   defines it): capture the actual accessor→concrete from a trace, exactly as this
   oracle did. Static map for `new X`/`::class` bindings + runtime capture for the
   rest — and **honest fallback to the facade-class edge (tagged `via:facade`)**
   where neither resolves, never a wrong concrete.
3. **Report the covered fraction as a first-class number.** The gate stays ≥97%
   overall; facade/eloquent contribute their honestly-covered subset plus the
   labelled facade-class fallback — no ≥90%-over-a-subset claim.
