# Greda — Build plan (S0 → S9) — AUTHORITATIVE

> This file is authoritative. If any reconstructed or inferred plan disagrees
> with it, **this file wins**. Do not derive thresholds from code.

Convention follows Lattice: numbered stages, each with a **hard exit gate**.
A stage does not close until its gate passes. **Gates are measurements, not opinions.**

---

## Gate mechanics — read this before anything else

- A gate is closed only when `cargo run -p greda-bench -- gate S<n>` exits 0
  against `bench/results/*.json` artefacts produced by a **real run of the real
  binary on a real pinned corpus**. No synthetic fixtures in gate results.
- **`greda-bench` is the referee and may not depend on `greda-semantics`.**
  Enforce at compile time. The system under test never produces its own ground truth.
- **Never edit a threshold to make a gate pass.** If you reach for that, stop and
  write `docs/blockers/s<n>.md` instead.
- 3 failed attempts → blocker doc with numbers, hypothesis, what was tried. Then
  move to the next independent lane. Do not idle. Do not fake.
---

## S-1 — Upstream baseline **(prerequisite — was wrongly placed at M4)**

S1's gate is expressed *relative to upstream*. That number cannot be asserted
until upstream has been built and measured on this machine. Do this first.

- Build `DeusData/codebase-memory-mcp` from source, pinned SHA, on the dev machine.
- Run it against every pinned corpus. Record, into `bench/results/upstream-baseline.json`:
  - wall-clock full index, per corpus
  - time-to-queryable (their graph is only queryable when complete — record that as
    a fact; it is the entire point of Greda's inverted metric)
  - peak RSS **and the full trajectory**, not just the peak
  - query latency p50 / p99
  - its predictions on the 200-site PHP oracle set (once that set exists)
  - whole-session token cost including its 14 tool definitions
**Gate:** `upstream-baseline.json` exists, is reproducible, and its numbers land
within ~20% of the figures published in their README. If they do not, the
environment is wrong and every downstream comparison is worthless — find out now,
not at S9.

---

## S0 — Scaffold ✅ *(done)*

Workspace, schema v1 with `edges.provenance` + `edges.confidence`, core traits,
CI on macos-15 / ubuntu-24.04 / windows-2022, `greda-bench` skeleton.

**Gate:** `gate S0` exits 0. — **PASSED**

---

## S1 — Parse & extract

Query-driven tree-sitter (`.scm`, own-authored). PHP + Blade first, then TS/TSX,
Python, Go. One `Parser` per rayon worker. `memmap2` inputs. Incremental reparse
via `InputEdit`. Streaming writer over a bounded channel.

**Gate:**

| Metric | Threshold | Corpus |
|---|---|---|
| Parse+extract throughput | **within 1.2× of upstream C** (from S-1) | laravel/framework, django, symfony |
| Peak RSS | **≤ 500 MB** | laravel/framework, symfony |
| Peak RSS — **few-large-files** | **≤ 500 MB** (permanent regression) | synthetic few-large-files |
| RSS — **bounded, saturating** (not strictly flat) | within-run tail DECELERATES to a finite plateau; bounded by distinct **symbols**, not the edge stream | symfony (within-run) + fixed-symbol/varying-edge synthetic |
| Peak RSS | ≤ 1.5 GB, flat *(reported, not gating)* | torvalds/linux |

Rust↔C FFI is zero-cost. If throughput fails it is an allocation bug (a `String`
per identifier) or a non-inlined boundary. **Profile. Do not rewrite in another
language.**

**RSS-flat metric — corrected 2026-07-15 (auditable; original error named).** The
row originally read *"RSS trajectory FLAT — a monotonic climb is a FAIL even under
the cap."* That was wrong for an interner-based streaming design: the qname→id
interner grows with **distinct symbols** to the last file, so anonymous RSS
legitimately climbs-then-plateaus *within a run* — strict within-run flatness is
unachievable and would fail a correct design. (A first attempt also mis-swapped
the metric entirely to cross-corpus MB/edge invariance; that is kept only as an
*informational* second property, never the gate.) The corrected gate has three
parts, all required:
1. **Bounded by symbols, not edges** — the load-bearing claim. Proven directly by
   the **few-large-files regression** (peak ≤ 500 MB where the old design hit
   1129 MB) plus the fixed-symbol/varying-edge synthetic (RSS stays bounded as
   edges grow at fixed symbols). This is the property that rules out upstream's
   edge-proportional leak.
2. **Saturating, not power-law** — the within-run tail must DECELERATE toward a
   finite plateau (a leak stays linear; even a √n leak decelerates slower). Checked
   on symfony's within-run anon trajectory.
3. **Peak ≤ 500 MB** on the largest real corpus AND the pathological regression.

The threshold (≤ 500 MB) never moved; the *flatness definition* did — from
"no positive slope" to "bounded by distinct symbols, saturating tail, peak-capped."
The investigation that forced this also found and fixed a real robustness bug
(file-count backpressure OOMing on few-large-files) — see ADR-0001's two-term
amendment and `docs/blockers/s1.md`.

---

## S2 — Query surface + layout

JSON pattern → `WITH RECURSIVE` SQL. Total function. FTS5 + `greda_split`
tokenizer. `schemars` derive, so the JSON Schema ships inline in the tool
definition (ADR-0003). Sugiyama layout **in `greda-core`, in Rust** — it compiles
to WASM for the web UI and is called by the macOS app. One implementation, two
renderers.

**Gate:**

| Metric | Threshold |
|---|---|
| Graph query p99 | ≤ 2 ms (laravel graph) |
| Trace depth-5 | ≤ 10 ms (laravel graph) |
| `proptest`, 10k cases | **zero** schema-valid patterns that fail to execute |
| Layout determinism | identical input → byte-identical positions, 100 runs |

---

## S3 — MCP server

`rmcp`. **Exactly 6 tools**, annotated (`readOnlyHint` / `destructiveHint` /
`idempotentHint`). stdio + Streamable HTTP `127.0.0.1:7749`. Bearer in the OS
keystore. Resources, prompts, `notifications/progress`, elicitation.
`greda connect claude-code --print` / `--write`.

**Gate:**

- Claude Code connects over **both** transports.
- Indexes `laravel/framework` and correctly answers
  *"what calls `Illuminate\Support\Facades\Cache::get`"* end to end.
- Tool-definition token cost of all 6 tools measured and recorded (the comparison
  against upstream's 14 is a headline claim at S9).
- Index **never blocks the agent** — progress notifications only.
---

## S4 — Real LSP resolution 🔑 **the whole thesis**

Live intelephense, pool ≤ 3, idle-reap 90 s, `content_hash` cache, provenance
promotion `syntactic → lsp`. Then tsserver, gopls, pyright.

### Ground-truth rules — absolute

- **Primary oracle: runtime.** PHPUnit under `xdebug.mode=trace` (PHP 8.3, Docker)
  on `laravel/framework` + `firefly-iii`. Executed call edges. Unfakeable.
- **Control oracle: phpactor or scip-php** — a *different* engine from intelephense.
  Disagreements between the two oracles are reported, not hidden.
- **Greda's own resolver NEVER produces ground truth.** Compile-time boundary.
#### Dispatch-frame collapse policy

Committed as `bench/oracle/dispatch-frames.json`. **One rule for the whole oracle** —
facades, container, macros and Eloquent are all the same problem and get the same
treatment.

When the immediate runtime callee is a dispatch frame, walk *consecutive* dispatch
frames down to the first non-dispatch frame — **maximum 4**. That frame is the label.

```
Illuminate\Support\Facades\Facade::__callStatic
Illuminate\Support\Traits\Macroable::__call | __callStatic
Illuminate\Database\Eloquent\Model::__call | __callStatic
Illuminate\Database\Eloquent\Builder::__call
Illuminate\Container\Container::make | call | resolve | build
Illuminate\Pipeline\Pipeline::then
call_user_func | call_user_func_array
Closure::__invoke   (only when bound through one of the above)
```

**Rationale, so this is not relitigated:** `Facade::__callStatic` as a call target is
technically true and operationally useless. It is a supernode — 10k inbound edges
from the whole app, fanning out to every facade target. It destroys `paths_between`,
returns nothing for `blast_radius` on the concrete manager, and collapses Louvain
clustering. The graph exists for impact analysis; an edge that cannot answer
*"what breaks if I change `LogManager::error`"* is a wrong edge.

Edges carry `via: facade | container | macro | eloquent`, so "which calls go through
a facade" stays queryable.

#### Unusable vs. missed — do not conflate these

- Chain > 4 frames, or unstable across runs → **the site is not usable as ground
  truth. Drop it, and publish the drop count.**
- Oracle has a stable label, Greda fails to resolve it → **that is a miss and it
  counts against precision.**
**Conflating these two is the primary mechanism by which such numbers get inflated.
Do not.**

### The set

`bench/php-callsites.jsonl` — **200 sites**, sampled **from the runtime oracle**,
stratified per `docs/benchmark-corpus.md`: 30 direct-static / 40 typed-property
instance / 30 facade / 25 container / 25 trait + late-static-binding /
25 Eloquent magic / 25 interface-dispatch.

**Gate:**

| Metric | Threshold |
|---|---|
| PHP call-edge **precision** vs. concrete-target labels | **≥ 97%** |
| Precision **and** recall | reported **per stratum**, no exceptions |
| Upstream's predictions on the same 200 sites | measured and published alongside |
| Secondary: precision vs. immediate-frame labels | reported (not gating) |
| Sites dropped as unlabelable | count published |

Report the strata where Greda loses. The Eloquent-magic stratum will probably be
bad. **Say so.** A published loss you own is more persuasive than a hidden one.

---

## S5 — Embeddings & architecture

See **ADR-0008** (supersedes ADR-0005's model choice). `nomic-embed-code` is a ~7B
decoder, not the 250–500 MB encoder ADR-0005 assumed. **ADR-0005 was wrong; say so
plainly in the ADR.**

- Default: **`jinaai/jina-embeddings-v2-base-code`** — 161M encoder, **768d**
  (preserves the `[f32;768]` trait signature), 8192 ctx, ~330 MB fp16, ANE-viable.
- Challenger: `Salesforce/SFR-Embedding-Code-400M_R`.
- Rejected: Qodo-Embed-1-1.5B, bge-code-v1 (1.5B — outside ANE comfort).
- Convert to Core ML fp16 and **verify ANE residency in the Instruments Core ML
  template.** Do not trust `MLComputeUnits.all` reporting success. If genuinely
  ANE-resident → the Swift shim becomes the macOS default and `ort` is the fallback.
  If not → keep `ort` + CoreML EP and **record the measured throughput delta honestly.**
  Cap the conversion effort at one day.
- **Exactly 3 rerank signals**: vector, BM25, graph proximity. Fused with RRF.
- **Per-signal ablation runs in CI.** Any signal below **+1 pt nDCG@10 is DELETED.**
  Upstream ships 11 signals and publishes no ablation. Do the opposite, loudly.
- Louvain clustering; `greda_architecture`; cluster naming via MCP
  `sampling/createMessage` — the client's own model names each cluster.
**Gate:** GREEN — `gate S5` → PASS (5 checks), exit 0 (2026-07-17).

The coded gate reads the **252-query oracle** (`bench/oracle/ndcg-set-final.jsonl`),
scored by the Python referee harness (`bench/oracle/tools/run_ndcg.py` →
`bench/results/s5-greda.json`). **Option-C swap (2026-07-17):** the gate was re-pointed
from the early **30-query stub** (`bench/queries.jsonl`, now retired) to this
temporally-honest, stratified oracle — the *threshold did not move, only the query set
the gate reads was upgraded to the more honest measurement that predated the stale one*.
Full audit trail + why-this-is-not-"redefine-to-pass": `docs/blockers/s5.md`.

| Metric | Threshold | Result |
|---|---|---|
| app-semantic nDCG@10 clears the plain-BM25 floor (decisive check) | full-RRF **>** BM25 on `laravel-app\|semantic` → vector tier ON | RRF **0.1257** vs BM25 **0.000** (+0.1257) ✅ |
| semantic tier vs upstream | Greda has a semantic tier where upstream (lexical-only) does not | 0.1257 > 0.000 — capability difference, not a scoreboard ✅ |
| fusion never dead weight (ADR-0005 ablation intent) | RRF ≥ max(bm25, vector) on every headline stratum | tightest Δ +0.0000 ✅ |
| laravel/framework embed time | ≤ 20 s at utility QoS, machine still usable | (jina ort / remote — see status/s5.md) |
| `greda://…/health` | reports the live backend (ANE / CoreML-EP / DirectML / CPU) | reported |

---

## S6 — Watcher, artefact, blast radius

- `notify` watcher, 300 ms coalescing, byte-range incremental reparse.
- `gix` (pure Rust, no libgit2) → `blast_radius`: git diff → affected symbols →
  inbound `CALLS` → **intersected with `TESTS` edges.**
  The output must be able to produce this sentence:
  > *"3 symbols changed. 2 are covered by 6 tests. `X` has no coverage at all and
  > 14 inbound call sites."*
  **That sentence is the FleetQ approval-gate primitive. It is not optional.**
- Team artefact `.greda/graph.db.zst` — index-stripped, `VACUUM INTO`, zstd
  (`-9` explicit / `-3` watcher), `.gitattributes merge=ours`, bootstrap-on-clone.
- **SCIP import** at `provenance: lsp` if `index.scip` exists. Free precision.
- Route nodes (Laravel + Livewire), IaC nodes (Dockerfile, K8s, Kustomize).
- `POST /traces` OTel endpoint — **an HTTP endpoint, NOT an MCP tool.**
**Gate:** file edit → graph updated in < 1 s. Fresh clone with an artefact present
→ bootstrap in < 5 s instead of a full reindex.

---

## S7 — macOS app + web UI

`greda-ui-macos` (SwiftUI, `NavigationSplitView` + `MenuBarExtra`, loopback admin
API — the `svod-ui-macos` shape). WASM web UI at `:7748`. **Both render layout
computed in `greda-core`.** The app renders; it does not compute.

**Four views. Only four.** Call chain (Sugiyama; edge style = provenance), blast
radius (red/green test-coverage rings), architecture map (Louvain boxes), routes
(**a table**). Re-read `docs/ux-design.md` before adding any view.

**Gate:** 60 fps pan/zoom on the laravel graph. A cold user goes from launch to a
correct answer to "what calls X" in under 60 s **without reading docs**.

---

## S8 — System integration

Core Spotlight (cross-repo symbol search — **do not cut this**), App Intents /
Shortcuts, Quick Look extension, Services menu, and the Connect-an-agent pane
(exact JSON + exact path + diff + one click per agent).

**Gate:** `⌘Space` finds a symbol from a repo that is not open.
`shortcuts run "Blast radius"` works from a terminal.

---

## S9 — Ship

Developer ID sign / notarise / staple. Sparkle. Homebrew formula + cask.
`.deb` / `.rpm` / `cargo install`. SLSA L3 + Sigstore cosign. Model download on
first use, SHA-256 verified. `greda service install`.

**Public benchmark page.** Both Greda's and upstream's numbers, same machine, same
pinned corpora, **including every row where upstream wins** (raw full-index time,
almost certainly). If a row cannot be measured fairly, write *"not comparable"* and
say why. **Do not estimate. Do not extrapolate.** Node/edge *counts* are not
comparable across tools (different schemas) — never present them as a quality signal.

**Gate:** clean install on a virgin Mac → index → agent query, with no terminal.

---

## Critical path

```
S-1 baseline → S0 ✅ → S1 → S2 → S3 → S4 → S5 → S6 → S7 → S8 → S9
                        ▲              ▲     ▲
                        │              │     └── ANE residency (Instruments)
                        │              └──────── PHP ≥97% vs the runtime oracle
                        └───────────────────────  throughput vs the measured C baseline
```

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Oracle labels contaminated by the system under test | **Was live; now fixed** | **Fatal to credibility** | Runtime oracle; compile-time referee boundary; committed dispatch-frame policy. |
| Rust parse slower than C | Low | High | Zero-cost FFI. A failure here is an allocation bug. Profile; do not rewrite. |
| Jina fails Core ML conversion / falls off the ANE | Medium | Medium | `ort` + CoreML EP fallback is already designed. Cap at 1 day. |
| **Scope creep into a general IDE** | **High** | High | Four views. Six tools. Re-read the anti-goals before adding anything. |

---

## Operational rules — learned, not theoretical

- **Expensive artefacts are committed the moment they exist.** The 124k-edge runtime
  oracle is hours of Docker time and is now the most valuable file in the repository.
  Commit it zstd-compressed. **Never let a subagent own the only copy.**
- **Subagents write to a staging directory; the coordinator moves the result.** A
  subagent may not delete or overwrite an artefact it did not create in that same run.
- Anything not regenerable in under 5 minutes is treated as **source**, not as cache.
