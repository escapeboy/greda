# Independent PHP call-graph oracles (M0)

Ground truth for the S4 gate that is **not** produced by intelephense or any part of
Greda's own resolver — so the S4 precision number cannot be a tautology. See
`docs/spikes/s4-oracle-audit.md` for why the earlier "100%" was discarded.

## Oracle 1 — runtime (primary, unfakeable) ✅ `php-runtime-calls.jsonl`

**124,724 executed call edges** across **75,287 distinct call sites**, from real test
runs (a call that *ran* is ground truth no static analyser can fake):

| Corpus | edges | how |
|---|--:|---|
| laravel/framework @ e565520a | 114,432 | its PHPUnit suite (Container, Support, Database, Events, Bus, Routing, Http, Validation, Auth, Cache, Foundation, Integration, …) |
| firefly-iii @ a0d70228 | 10,292 | `tests/unit` scope |

**Method (reproducible):** Docker `php:8.3` + xdebug (`tools/Dockerfile`), corpus mounted
at `/app`, `composer install`, then per test scope:

```
php -d xdebug.mode=trace -d xdebug.start_with_request=yes -d xdebug.trace_format=1 \
    -d xdebug.output_dir=/traces vendor/bin/phpunit <scope>
```

Traces (`trace_format=1`, up to 4.2 GB each — **gitignored**, deleted after parsing) are
parsed by `tools/parse_trace.py`: it maintains a level-indexed call stack and, for each
function ENTRY, emits `(caller_fqn, callee_fqn, file, line)` where the callee is the
**runtime receiver class** (what actually executed). ~21M internal/builtin calls filtered.
Record: `{"caller_fqn","callee_fqn","file","line","corpus"}`, `file` corpus-relative.

**Spot-checks (hand-verified against source):**
- `src/Illuminate/Support/Str.php:1502` → a closure invoked by the `array_map(fn ...)` on
  that line. ✓ (real; closure FQNs are rendered raw — see caveats.)
- firefly app-code facade sites (`app/Providers/AppServiceProvider.php:49,50,61`) → the
  executed callee at the *user line* is `Illuminate\Support\Facades\Facade::__callStatic`
  (297 such edges from app code). ✓

### Load-bearing runtime finding (facade indirection)

At a facade call written as `Log::error(...)` in app code, **what executes at that line is
`Facade::__callStatic`** — the concrete manager (`Illuminate\Log\LogManager::error`, …)
runs one frame deeper, at a `file:line` inside `Facade.php`, not the user's line. So:
- The *immediate* runtime callee at the user site is `__callStatic` — matches **neither**
  intelephense's answer (the facade class) **nor** the label convention (the concrete).
- The concrete target is recoverable, but only by following `__callStatic`'s child.

**This makes "what should a facade call resolve to?" a real definitional choice** (immediate
magic method vs forwarded concrete) that must be settled before facade labels are built —
flagged for decision, not decided here.

## Oracle 2 — independent static control ⚠️ NOT COMPLETED

phpactor tooling is present (`tools/{run_phpactor.sh,resolve_static.py,gen_static_requests.py}`,
`phpactor.phar` — gitignored) but headless resolution was not driven to completion in this
pass. `php-static-calls.jsonl` is **absent**; the runtime oracle above is the primary and is
sufficient to adjudicate S4. Completing phpactor (or scip-php — a different engine than
intelephense) remains open.

## Caveats / remaining curation

- Raw runtime edges include **closures** (ugly synthetic FQNs) and `__callStatic`/`__call`
  magic frames. Building the S4 label set (`bench/php-callsites.jsonl`) from this requires
  curation: drop closures, resolve magic-method indirection to the concrete child, stratify.
- firefly runtime is only `tests/unit`; laravel runtime is broad. Coverage per S4 stratum is
  therefore uneven — to be measured when the label set is built, and **reported honestly**,
  not padded.
- Provenance of intermediates: the raw `.xt` traces and phpactor cache are gitignored
  (`.gitignore`); only the final `.jsonl`, the parser/driver scripts, and these docs commit.
