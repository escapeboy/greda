# ADR-0004 — Drive real language servers; do not reimplement type resolution

**Status:** Accepted · **Date:** 2026-07-14
**This is the load-bearing ADR of the project.** If it fails, there is no product.

## Context

Tree-sitter gives a syntactic AST. It knows there is a call site `$user->profile->displayName()`. It does not know that `displayName` resolves to `Profile::displayName` declared three namespaces away — because tree-sitter does not track imports, generics, inheritance, traits, or stdlib types.

Upstream solved this with **"Hybrid LSP"**: a lightweight C implementation of the type-resolution algorithms of tsserver/typescript-go, pyright, gopls, Roslyn, Eclipse JDT and rust-analyzer — compiled into the binary, no language-server process, no per-project setup. Covering Python, TS/JS/JSX/TSX, PHP, C#, Go, C, C++, Java, Kotlin, Rust, Perl.

## Decision

Greda does **not** reimplement type resolution. It **drives the real language servers**, lazily, out-of-process, and caches the results in the graph keyed by content hash.

Four provenance tiers, materialised as a column on **every edge**:

| Tier | Source | When |
|---|---|---|
| `syntactic` | tree-sitter | Always, eager. Definitions, imports, unresolved call sites. |
| `lsp` | **real language server** (JSON-RPC over pipes) | **Lazily** — on traversal into a region, or on user focus. Cached forever, keyed by `content_hash`. |
| `heuristic` | textual name matching | Fallback for the long tail with no LSP. Explicitly labelled as untrustworthy. |
| `runtime` | OTel trace ingestion | Optional. Highest confidence. Promotes `HTTP_CALLS`. |

Pool: max 3 concurrent servers, idle-reaped at 90 s, spawned by `greda-engine` as child processes.

Coverage priority: **intelephense (PHP)** → tsserver → gopls → pyright → sourcekit-lsp → clangd → rust-analyzer → jdtls.

Additionally: **SCIP import.** If a repo ships `index.scip` (Sourcegraph's standard semantic-index format, generated in CI by `scip-php`, `scip-typescript`, `scip-go`, …), ingest it directly at `provenance: lsp`. Free precision, zero runtime cost, no server spawn. Land in S6.

## Rationale

### The treadmill argument

Upstream's Python feature list: imports + dotted submodule walks, dataclasses, `Self` return types, generics, `@property`, `match/case` class patterns, SQLAlchemy 2.0 `Mapped[T]`, Pydantic `BaseModel`, `typing.Annotated` / `ClassVar` / `Final` / `InitVar`, async/await, classmethod/staticmethod, narrowing via `isinstance` / `is not None` / walrus, `typing.cast` / `assert_type`, common stdlib. Stated target: **~95% resolution on idiomatic code.**

That is pyright's job description. Reimplemented in C. And then again for TypeScript. And PHP. And C#. And Go, Java, Kotlin, Rust, Perl, C, C++.

Every Python minor release, every TS release, every new ORM idiom, every new decorator convention is a bug report against their C. **There is no world in which a small team out-maintains the combined effort behind pyright, tsserver, gopls and Roslyn, across twelve languages, simultaneously, forever.** This is the softest target in the entire upstream codebase, and it is the reason Greda can be a *better* product rather than a prettier one.

### The honesty argument

Upstream: *"languages without a Hybrid LSP pass yet fall back to textual resolution, so you always get **some** answer."*

*Some* answer means **wrong edges, emitted indistinguishably from correct ones.** An agent doing impact analysis cannot tell a type-resolved `CALLS` edge from a name-collision guess. The blast radius is silently inflated with noise, and the agent has no way to know.

`edges.provenance` fixes this. `greda_trace(min_provenance: "lsp")` returns only edges an IDE would agree with. **That single parameter is worth more than the entire Hybrid-LSP effort.**

### The PHP argument — the one that decides the project

Upstream's own language tiers put **PHP in "Good (75–89%)"** — the middle tier. Their Hybrid LSP for PHP hand-implements namespaces, traits, late-static-binding, PHPDoc inference, parameter binding and return-type inference.

Intelephense does all of that correctly, today, and has for years. For Laravel — facades (`__callStatic`), the service container, Eloquent magic, Livewire components — the difference between 80% and 97% call-edge precision is the difference between a tool you trust for a refactor and one you spot-check by hand.

**The PHP quality gap is the product.** Everything else is a nicer wrapper around someone else's idea.

### Why lazy resolution is viable here and not for upstream

Upstream is a **batch indexer** producing a static artefact. It *must* resolve everything eagerly, because no process is alive later to resolve on demand.

Greda has a **persistent engine.** It resolves the regions the agent actually traverses, when it traverses them, and caches forever. An agent asking "what calls `recalculate`" needs `recalculate`'s neighbourhood resolved — not the other 4.8M nodes.

This inverts the benchmark. Upstream optimises time-to-full-index. Greda optimises **time-to-first-useful-query**: T0 graph in seconds, precision filling in behind it, driven by demand.

## Costs, stated plainly

1. **External dependency on language servers.** Upstream's headline is "zero dependencies". Greda's engine binary keeps that property, but *full precision* requires intelephense/tsserver/etc. on the machine. **This is a real regression and it goes on the box, not in the footnotes.** Mitigation: T0 always works with nothing installed, so Greda is never *broken* — only less precise, and the provenance bar says so out loud.
2. **First-query latency.** Cold LSP spawn is 1–5 s (jdtls: worse). Mitigations: warm the LSP for the active project on app focus; speculatively resolve the neighbourhood of `greda_search` results; the cache is permanent and content-hash-keyed, so this is paid once per file version, ever.
3. **Memory.** A language-server pool is not free — tsserver on a large monorepo runs 1–2 GB. Hence: hard cap of 3, idle-reap at 90 s, and a config flag to disable the LSP tier entirely on constrained machines.
4. **The long tail stays heuristic.** ~40 grammars, ~8 language servers. Accepted — and **labelled**, which upstream does not do.

## Gate (S4) — the number the project lives on

**PHP call-edge precision ≥ 97%** on the 200 hand-labelled call sites in [[projects/greda/docs/benchmark-corpus|benchmark-corpus]] (laravel/framework + firefly-iii), versus upstream's published tier-2 *"Good (75–89%)"* measured on the identical set.

**Spike this on day 1 of S4, not day 6.** If intelephense cannot resolve Laravel facades and container bindings, the differentiator evaporates and the project should be reconsidered — cheaply, two weeks in, rather than expensively, three months in.

## Rejected alternatives

| Option | Why not |
|---|---|
| Port Hybrid LSP to Rust | The same treadmill, in a new language, starting from zero against their 1,547 commits. |
| Vendor upstream's Hybrid-LSP C directly (MIT allows it) | Legally free. Inherits the ~95% ceiling, the maintenance burden, **and the unlabelled-wrong-edges problem.** Buying the exact liability we identified. |
| SCIP / LSIF as the *primary* path | Requires a per-language indexer run in CI and the artefact to exist. Not true for most repos. **But adopted as an import format** — free precision when it is there. |
| Embed an LLM to infer types | Slow, expensive, wrong, non-deterministic. No. |
