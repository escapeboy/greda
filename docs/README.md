# Greda

**Code intelligence engine + MCP server.** Rust engine, cross-platform. Native UI clients per platform, macOS first.

> **греда** — носещият елемент, който пренася товар през отвор.
> Fleet naming: **Lattice** (ферма) → **Greda** (греда) → **Svod** (свод). Всичките носещи конструкции.

Status: **design phase** — no code yet. These docs were authored in the Svod vault before the repo exists; when `~/htdocs/greda` is scaffolded, copy `docs/` into the repo and let `sync-htdocs-to-vault.sh` replace these with symlinks.

| | |
|---|---|
| Repo (planned) | `github.com/escapeboy/greda` |
| Local path (planned) | `/Users/katsarov/htdocs/greda` |
| Engine | Rust — single static binary, macOS / Linux / Windows |
| macOS UI | SwiftUI (`greda-ui-macos`), Svod-style split |
| MCP | stdio + Streamable HTTP `http://127.0.0.1:7749/mcp` (Bearer, Keychain) |
| CLI | `greda index`, `greda search`, `greda trace` |
| License | MIT |

---

## What it is

A persistent knowledge graph of your codebases — functions, classes, call chains, routes, cross-service links — indexed locally, queried by AI agents over MCP in sub-millisecond time, and explored by a human through a native app.

Prior art and direct inspiration: [`DeusData/codebase-memory-mcp`](https://github.com/DeusData/codebase-memory-mcp) (MIT, pure C, 31k★). See [[projects/greda/docs/upstream-analysis|upstream-analysis]] for the full teardown — what it gets right, and the five structural weaknesses Greda is built to exploit.

## Thesis

Upstream optimised for **portability** (single static binary, three OSes, zero deps). That constraint forced four expensive decisions: reimplementing type resolution for 12 languages in C, hand-rolling a Cypher engine, compiling a CPU-only int8 embedding model into the binary, and shipping the UI as a localhost web page.

Greda keeps the single-static-binary property — **Rust gives it for free** — and drops only the *homogeneous-compute* assumption. That is the constraint that actually cost them.

| Upstream constraint | Greda exploit |
|---|---|
| "Hybrid LSP" — type resolution reimplemented in C for 12 languages | Drive **real language servers**, lazily, cache by content hash. `edges.provenance` labels every edge. → [[projects/greda/docs/adr/0004-real-lsp-not-hybrid-lsp\|ADR-0004]] |
| Bundled int8 CPU embedding model + 11 hand-tuned rerank signals | **Core ML / ANE on macOS**, ONNX Runtime (CUDA/DirectML) elsewhere. 3 signals, not 11. → [[projects/greda/docs/adr/0005-embeddings\|ADR-0005]] |
| Hand-rolled Cypher subset that fails with `unsupported …` | **Total, typed query surface** compiling to recursive-CTE SQL. No parse errors possible. → [[projects/greda/docs/adr/0003-drop-cypher\|ADR-0003]] |
| 3D force-directed graph at `localhost:9749` | Native macOS app: Spotlight, App Intents, Quick Look, deterministic Sugiyama call-chain canvas on Metal. → [[projects/greda/docs/ux-design\|ux-design]] |
| Installer that rewrites 11 agent config files + a `PreToolUse` hook | Explicit per-agent connect flow, exact JSON shown. → [[projects/greda/docs/adr/0006-distribution\|ADR-0006]] |

## Anti-goals (explicit)

1. **Not** rewriting tree-sitter or its grammars. They are C, consumed via zero-cost Rust FFI.
2. **Not** rewriting the Cypher engine "properly". Killing it.
3. **Not** reimplementing type inference for 12 languages. That is a treadmill upstream will lose.
4. **Not** shipping a 3D graph as the headline feature. It is a demo, not a tool.
5. **Not** building native UI clients for Windows and Linux. They get the CLI + the engine's built-in web UI. Two extra UI codebases solo = the project dies. → [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology|ADR-0007]]
6. **Not** forking upstream's C. Grammars come from their own upstreams as crates; extraction is own-authored tree-sitter queries.

## The metric that matters

Upstream benchmarks **time-to-full-index** (Linux kernel: 3 min). Greda benchmarks **time-to-first-useful-query**: syntactic graph queryable in seconds; semantic resolution and embeddings fill in lazily behind it, driven by what the agent actually traverses. An agent asking *"what calls `recalculate`"* does not need the other 4.8M nodes resolved.

The headline number: **PHP call-edge precision ≥ 97%** (real LSP) versus upstream's published tier-2 *"Good (75–89%)"*. Measured on a public, reproducible corpus. → [[projects/greda/docs/benchmark-corpus|benchmark-corpus]]

## Docs

- [[projects/greda/docs/upstream-analysis|Upstream teardown]]
- [[projects/greda/docs/architecture|Architecture]]
- [[projects/greda/docs/mcp-surface|MCP surface]]
- [[projects/greda/docs/ux-design|UI/UX]]
- [[projects/greda/docs/benchmark-corpus|Benchmark corpus & eval]]
- [[projects/greda/docs/plans/build-plan|Build plan (S0–S9)]]
- ADRs: [[projects/greda/docs/adr/0001-rust-engine|0001 Rust engine]] · [[projects/greda/docs/adr/0002-sqlite-store|0002 SQLite store]] · [[projects/greda/docs/adr/0003-drop-cypher|0003 Drop Cypher]] · [[projects/greda/docs/adr/0004-real-lsp-not-hybrid-lsp|0004 Real LSP]] · [[projects/greda/docs/adr/0005-embeddings|0005 Embeddings]] · [[projects/greda/docs/adr/0006-distribution|0006 Distribution]] · [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology|0007 Compute shim & UI topology]]

## Fleet position

Greda is the **code** half of the agent memory substrate. [[projects/svod/README|Svod]] is the **decision** half.

- Greda answers: *what is the code, what calls what, what breaks if I change this, is it tested.*
- Svod answers: *what did we decide, why, and what did we reject.*
- Greda emits ADR candidates and blast-radius findings → `svod:remember`.
- [[projects/harbormaster/README|Harbormaster]] aggregates both into one MCP surface.
- [[projects/lattice/README|Lattice]] auto-classifies Greda's tools via MCP annotations (5 of 6 are `readOnlyHint`).
- [[projects/agent-fleet/README|FleetQ]]: `greda_trace(mode: blast_radius)` becomes an approval-gate node in the Sentry→PR auto-fix DAG — *if the blast radius touches untested symbols, escalate to a human.*
