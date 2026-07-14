# Greda — Build plan (S0 → S9)

> **Provenance of this document.** The original `docs/plans/build-plan.md` referenced
> throughout the build brief did **not** exist in the Svod vault at scaffold time
> (2026-07-14). This plan is reconstructed from the authoritative sources that *do*
> exist: the build brief's lane/gate enumeration, the concrete thresholds in
> [benchmark-corpus.md](../benchmark-corpus.md), and the seven ADRs. Every numeric
> gate below is quoted from one of those sources — none is invented. Where a source
> is silent, the gate is marked *(structural — no published number)* and asserts a
> mechanical property, never a subjective one.

## The rule

Every stage has a **hard exit gate**. A gate is an **executable check** in
`crates/greda-bench` (`cargo run -p greda-bench -- gate S<n>`), authored *before*
the stage's implementation work begins. A gate is a test that fails until the work
is done. A stage does not close until its gate exits 0.

**You may not mark a gate green by editing the gate.** Weakening a threshold to pass
is the failure, not the fix. If a gate cannot be met in 3 attempts, write
`docs/blockers/s<n>.md` (numbers, hypothesis, what was tried) and move to the next
independent lane. Never fake a gate.

Corpora are public, pinned by SHA ([benchmark-corpus.md](../benchmark-corpus.md)),
fetched to `bench/corpora/` (gitignored).

---

## S0 — Foundation *(sequential; the most important stage)* ✅

Fixes the schema and trait boundaries that let lanes A–F work independently.

**Deliverables**
- Cargo workspace: `greda-core`, `greda-mcp`, `greda-cli`, `greda-bench`.
- SQLite schema v1 with `edges.provenance` **and** `edges.confidence` present, plus
  `nodes.content_hash` (retrofitting later is a rewrite — architecture.md).
- Core traits with `todo!()` bodies: `Extractor`, `Resolver`, `Encoder`,
  `QueryEngine`, `Layout`.
- CI green on macos-15 / ubuntu-24.04 / windows-2022.
- `greda-bench` skeleton with `gate S0` passing.

**Exit gate `S0`** — schema applies at v1; `edges.provenance`, `edges.confidence`,
`nodes.content_hash` columns present; the five core traits exist and are
object-safe. *(structural)*

---

## S1 — Lane A · parse

tree-sitter extraction via own-authored `.scm` queries. **PHP + Blade first**, then
TS/TSX, Python, Go. Streaming writer over a bounded `crossbeam` channel; flat RSS by
construction. Files mmap'd; identifiers interned.

**Exit gate `S1`**
- Extraction produces the expected node/edge counts (±tolerance) on a pinned
  fixture drawn from laravel/framework. *(structural)*
- **RSS stays flat and bounded** while indexing torvalds/linux: **≤ 1.5 GB, no
  monotonic climb** (benchmark-corpus.md §4; architecture.md targets).
- Time-to-first-useful-query (T0 graph queryable): laravel/framework **≤ 2 s**,
  django **≤ 3 s** (architecture.md performance targets).

---

## S2 — Lane B · query + layout

`greda-core::query` — JSON `Pattern` → `WITH RECURSIVE` SQL. FTS5 with the
`greda_split` tokenizer (camelCase/snake_case/PascalCase aware). `greda-core::layout`
— deterministic Sugiyama, WASM-compilable.

**Exit gate `S2`**
- Every pattern in the fixture set executes with **no parse-error path** — totality
  (ADR-0003). *(structural)*
- Graph query **p99 ≤ 2 ms**; trace depth 5 **≤ 10 ms** (architecture.md).
- Sugiyama layout is **deterministic**: identical input subgraph → byte-identical
  positions across runs. *(structural — ADR-0007)*

---

## S3 — Lane C · MCP + CLI

`greda-mcp` on `rmcp` — exactly **6 tools** (mcp-surface.md) with annotations,
resources, prompts, progress, elicitation. Transports: stdio + Streamable HTTP
`127.0.0.1:7749`. `greda-cli`. Builds against the S0 traits; does not wait on A or B.

**Exit gate `S3`**
- Server exposes **exactly 6 tools**, 5 of them `readOnlyHint: true`; a 7th tool
  fails the gate (mcp-surface.md — a 7th requires an ADR). *(structural)*
- `greda_query`'s inline JSON Schema validates every fixture pattern. *(structural)*
- stdio + Streamable HTTP transports both answer an `initialize` handshake.
  *(structural)*

---

## S4 — Lane D · semantics (real LSP) — **spike first**

**Day 1 spike:** drive `intelephense` by hand against 20 hard call sites in
laravel/framework (facades, container bindings, trait methods + late static binding,
Eloquent scopes). Write `docs/spikes/s4-intelephense.md`. **If it cannot resolve
facades: STOP and report — the differentiator is gone (ADR-0004).**

Then: JSON-RPC LSP client over pipes (`lsp-types`), pool max 3, idle-reap 90 s,
`content_hash` cache, provenance promotion `syntactic → lsp`.

**Exit gate `S4` — the number the project lives on**
- **PHP call-edge precision ≥ 97%** on the 200 hand-labelled sites in
  `bench/php-callsites.jsonl` (laravel/framework + firefly-iii), reported per
  stratum, against upstream's tier-2 *"Good (75–89%)"* on the identical set
  (ADR-0004 gate; benchmark-corpus.md §1).

---

## S5 — Lane E · embed — **spike first**

**Day 1 spike:** convert `nomic-embed-code` to Core ML fp16 and **verify ANE
residency in the Core ML Instruments template** — do not trust `MLComputeUnits.all`.
Write `docs/spikes/s5-ane.md`. If it falls off the ANE, switch to `ort` + CoreML EP
immediately; do not spend more than one day on coremltools (ADR-0005).

Then: `greda-compute-macos` (Swift dylib, C ABI, ~300 LOC) + `ort` impl. sqlite-vec
ANN. RRF over **exactly 3** signals (vector, BM25, graph proximity). Per-signal
ablation in CI.

**Exit gate `S5`**
- Semantic retrieval **nDCG@10 ≥ upstream's `semantic_query`** on the identical
  200-query set (benchmark-corpus.md §2).
- CI publishes the **3-signal ablation**; any signal below **+1 pt nDCG@10** is
  deleted (ADR-0005). *(structural + threshold)*

---

## S6 — Watcher · artefact · SCIP · blast-radius **+ tests**

`notify` (FSEvents/inotify/RDCW), 300 ms coalescing, byte-range incremental reparse.
Team-shared artefact `.greda/graph.db.zst` (index-stripped, `VACUUM INTO`, zstd,
`merge=ours`, bootstrap-on-clone). SCIP import at `provenance: lsp`. `blast_radius`
= changed symbols ∩ `TESTS` edges, via `gix` diff.

**Exit gate `S6`**
- Incremental reparse of a one-line edit touches **O(1) files**, not a reindex.
  *(structural)*
- Round-trip artefact export → import reproduces node/edge counts exactly.
  *(structural)*
- `blast_radius` correctly reports test-coverage intersection on a labelled fixture.
  *(structural)*

---

## S7 — macOS app + WASM web UI

`greda-ui-macos` (SwiftUI): sidebar w/ provenance bar, four canvas modes (call chain,
blast radius, architecture map, routes table), inspector. Engine-served web UI at
`127.0.0.1:7748` reusing `greda-core::layout` compiled to WASM. **One layout
implementation, two renderers.**

**Exit gate `S7`**
- Native canvas and WASM web UI produce the **same Sugiyama positions** for the same
  subgraph (shared Rust layout). *(structural)*
- 60 fps pan/zoom on the call-chain canvas at fixture scale. *(structural)*

---

## S8 — Spotlight · App Intents · Connect pane

Core Spotlight indexing of every symbol; App Intents / Shortcuts (Index, Trace,
Blast radius); the Connect-an-agent pane that shows exact JSON + path + diff and
never writes a config without a per-agent click (ADR-0006).

**Exit gate `S8`**
- Connect pane writes **nothing** without an explicit click; `greda connect
  <agent> --print` mutates no file (ADR-0006). *(structural)*
- No `PreToolUse` hook is ever written; MCP bearer token lives only in the OS
  keystore, never a dotfile. *(structural)*

---

## S9 — Ship

Signed + notarised macOS app (Developer ID, Hardened Runtime, no library-validation
disable). Engine: single static binary per target, Homebrew + cargo + releases,
SHA-256 + SLSA L3 + cosign. Public benchmark page (gh-pages) showing Greda **and**
upstream on the same corpora, including rows upstream wins.

**Exit gate `S9`**
- All five cross-compile targets build in CI (ADR-0007):
  `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`,
  `aarch64-unknown-linux-musl`, `x86_64-pc-windows-msvc`. *(structural)*
- Release artefacts carry checksums + provenance + signature. *(structural)*
- Benchmark page publishes reproducible numbers for every gate above.

---

## Lane map (post-S0 fan-out)

| Lane | Area | Gate |
|---|---|---|
| A | `greda-core::parse` — tree-sitter, PHP+Blade first | S1 |
| B | `greda-core::query` + `greda-core::layout` | S2 |
| C | `greda-mcp` (rmcp) + `greda-cli` | S3 |
| D | `greda-core::semantics` — real LSP (**spike S4 first**) | S4 |
| E | `greda-core::embed` — Core ML/ort (**spike S5 first**) | S5 |
| F | `greda-bench` — corpus fetcher, labelled sets, gate runner (**the referee**) | all |

Lane F is the referee: A, B, C, D, E cannot self-certify.
