# `bench/` — Greda's referee (lane F)

Everything the stage gates decide on lives here: the pinned corpora lock, the
hand-verified ground-truth datasets, the query-pattern fixtures, and the
contract for the result artefacts each lane must emit. The gate runner is
`crates/greda-bench` (`cargo run -p greda-bench -- gate S<n>`); it is the only
thing allowed to declare a stage complete. A, B, C, D, E cannot self-certify.

## Corpora

Public repos, pinned by commit SHA in [`corpora.lock`](./corpora.lock) so every
number is reproducible by a stranger. Checkouts live in `$GREDA_CORPORA`
(default `/Users/katsarov/htdocs/greda-corpora`) and are gitignored.

```
cargo run -p greda-bench -- corpus list          # registry + pinned SHAs
cargo run -p greda-bench -- corpus fetch          # all non-huge corpora
cargo run -p greda-bench -- corpus fetch laravel/framework
cargo run -p greda-bench -- corpus fetch linux    # huge repos only when named
```

Fetched and pinned so far: **laravel/framework**, **django/django**,
**firefly-iii/firefly-iii** (see `corpora.lock` for SHAs). The huge repos
(`torvalds/linux`, `microsoft/TypeScript`) fetch only when named explicitly.

## Ground-truth datasets

### `php-callsites.jsonl` — the S4 call-edge set

Schema per line: `{file, line, col, symbol, expected_decl_file,
expected_decl_symbol, stratum, corpus}`. `expected_decl_*` is what a correct
"Go to Declaration" resolves to.

**Resolution conventions** (so the labels are auditable):
- **Facade** sites resolve to the *concrete class method the facade proxies to*
  (as the Laravel Idea plugin / `ide-helper` resolves), e.g. `Cache::get` →
  `Illuminate\Cache\Repository::get`, **not** `Facade::__callStatic`. This is
  precisely upstream's weak point (benchmark-corpus.md §1).
- **Interface dispatch** sites resolve to the *single bound implementation*
  (`UserRepositoryInterface` → `UserRepository`, bound in
  `FireflyServiceProvider`).
- Static/facade `expected_decl_file` paths are relative to **laravel/framework**
  (the declaring package); interface paths are relative to **firefly-iii**.

**Honest per-stratum counts** (target from benchmark-corpus.md §1 → actual):

| Stratum | Target | Labelled | Source |
|---|--:|--:|---|
| direct_static | 30 | **30** | laravel/framework (`Str::*`, `Arr::*`) |
| facade | 30 | **30** | firefly-iii (`Cache::`, `Log::`, `DB::`) → concrete |
| interface_dispatch | 25 | **22** | firefly-iii (`UserRepositoryInterface`→`UserRepository`) |
| instance_typed_property | 40 | **0** | — |
| container | 25 | **0** | — |
| trait_lsb | 25 | **0** | — |
| eloquent | 25 | **0** | — |
| **Total** | **200** | **82** | |

Every one of the 82 is a **real** call site in the pinned checkout, mapped to a
declaration that was grep-verified to exist. The four empty strata are empty on
purpose: hand-labelling a container / Eloquent / late-static-binding resolution
*without* the very LSP being benchmarked would be guessing the ground truth, and
the brief forbids fabricating labels to hit a number. They are left for a pass
that resolves them against intelephense (or a human with PhpStorm) — a smaller
honest set beats a padded one (benchmark-corpus.md §1; build-plan "never fake").

### `queries.jsonl` — the S5 nDCG set

Schema: `{id, query, relevant[1..5], corpus}`. Queries are phrased the way an
agent asks. Every `relevant` qname was verified to exist in the pinned corpus.
**Honest count: 25 of the 200 target** (benchmark-corpus.md §2). Metric is
nDCG@10; the gate requires greda ≥ upstream on the identical set.

### `patterns.jsonl` — the S2/S3 query-pattern fixtures

12 typed JSON `Pattern`s (the total surface, ADR-0003). Used to prove the
pattern grammar is well-formed input (S2 totality) and that `greda_query`'s
inline schema accepts every fixture (S3).

## The referee contract — result artefacts (`bench/results/`, gitignored)

A lane runs the real engine and writes raw **measurements**; the referee owns
the ground truth and does the **scoring** (a lane never submits a self-computed
headline). Missing file → the gate is PENDING (non-green), never faked.

| Gate | File | Shape |
|---|---|---|
| S1 | `s1-fixture-counts.json` | `{nodes, edges}` on the laravel fixture |
| S1 | `s1-rss-linux.json` | `[{t_ms, rss_bytes}]` over a linux index |
| S1 | `s1-t0-timings.json` | `{laravel_ms, django_ms}` |
| S2 | `s2-totality.json` | `{total, parse_errors}` |
| S2 | `s2-query-latency.json` | `{p99_us, trace_depth5_us}` |
| S2 | `s2-layout-run1.json` / `run2.json` | position dumps (compared for determinism) |
| S3 | `s3-annotations.json` | `{read_only: [tool names]}` |
| S3 | `s3-handshake.json` | `{stdio_ok, http_ok}` |
| S4 | `s4-callsite-eval.json` | `{engine, predictions:[{file,line,col,predicted_decl_symbol}]}` |
| S4 | `s4-upstream.json` | same, for upstream |
| S5 | `s5-retrieval.json` / `s5-upstream.json` | `{engine, results:[{id, ranked:[qname]}]}` |
| S5 | `s5-ablation.json` | `{engine, results:[{id, vector, bm25, graph}]}` (referee fuses with RRF) |
| S6 | `s6-incremental.json`, `s6-artefact-roundtrip.json`, `s6-blast-*.json` | see gates.rs |
| S7 | `s7-native-positions.json` / `s7-wasm-positions.json`, `s7-fps.json` | parity + fps |
| S8 | `s8-connect-print.json`, `s8-secret-hygiene.json` | ADR-0006 invariants |
| S9 | `s9-cross-build.json`, `s9-artifacts.json`, `s9-benchmark-page.json` | ship checks |

Thresholds are quoted from `docs/plans/build-plan.md`,
`docs/benchmark-corpus.md`, and `docs/architecture.md` in comments at each check
in `crates/greda-bench/src/gates.rs`. Weakening one to pass is the failure, not
the fix.

## Harnesses

- `metrics.rs` — precision / recall / F1, DCG / nDCG@10, RRF (unit-tested).
- `harness.rs` — joins ground truth with predictions: per-stratum call-edge
  scoring, mean nDCG@10, and the RRF-fused 3-signal ablation.
- `rss.rs` — peak + monotonic-climb detection over an RSS trajectory.
- `tokens.rs` — whole-session token cost incl. the per-request tool-definition
  tax (`cargo run -p greda-bench -- tokens`).
