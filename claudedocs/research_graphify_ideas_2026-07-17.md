# Research: Graphify — borrowable ideas for Greda

**Date:** 2026-07-17 17:10 · **Depth:** standard · **Scope:** competitive/feature analysis
**Subject:** https://github.com/Graphify-Labs/graphify (Python, MIT, ~89.9k★, last push 2026-07-17)
**Boundary:** research report only — no implementation. Decisions are the user's.

---

## Executive summary

Graphify is squarely in Greda's space: a **local-first, tree-sitter knowledge graph over code**, delivered primarily as an **AI-assistant skill** (`/graphify .`) plus a CLI and an MCP server. It is broader in *inputs* (code + docs + PDFs + images + video + SQL/Terraform/manifests) and positions itself as **agent memory** (benchmarked against mem0/supermemory on LOCOMO/LongMemEval), whereas Greda is a **precision code-intelligence engine** (LSP-resolved edges, native macOS GUI, deterministic layout, nDCG harness).

The single most valuable idea to borrow: **real community detection (Leiden) with LLM-free labels** — it directly fills the gap Greda's own Architecture/Overview currently papers over with a directory-prefix proxy. Several smaller presentation/primitive ideas are cheap wins. Greda's LSP-backed resolution and native GUI remain genuine differentiators graphify lacks.

Confidence: **High** on graphify's features (read from its README verbatim). **Medium** on effort estimates for Greda (based on this session's code, not a spike).

---

## What graphify is (evidence)

- **Purpose:** "Turn any folder of code, SQL schemas, R scripts, shell scripts, docs, papers, images, or videos into a queryable knowledge graph. App code + database schema + infrastructure in one graph."
- **Build:** tree-sitter AST, **36+ grammars / ~40 languages**, `calls`/`imports`/`inherits`/`mixes_in` edges. **0 LLM credits** to build the code graph (local-first); only the optional semantic pass over docs/media hits a backend.
- **CLI primitives:** `graphify query "<nl question>"` (scoped subgraph), `graphify path A B` (shortest path, labeled hops), `graphify explain <symbol>` (a node's full neighborhood: Source, Community, Degree, every edge with direction + relation + confidence).
- **MCP tools:** `query_graph`, `get_node`, `get_neighbors`, `shortest_path`, `list_prs`, `get_pr_impact`, `triage_prs`. stdio default; **HTTP transport** for a shared team server (`--api-key`, `0.0.0.0`).
- **Report artifacts:** God nodes, Communities (Leiden, LLM-free labels), Surprising connections (ranked by unexpectedness), "The why" (comment/rationale nodes), Suggested questions, Confidence tags.
- **Confidence model:** every edge tagged `EXTRACTED` (explicit) / `INFERRED` (resolved) / `AMBIGUOUS`.
- **Notable flags:** `--cluster-only` (recluster without re-extract), `--resolution 1.5` (community granularity), `--exclude-hubs 99` (keep utility super-hubs out of god-node rankings), `--wiki` (markdown wiki from graph), `--no-viz`.

---

## Borrowable ideas, ranked by fit × value

### Tier 1 — high fit, fills a known Greda gap

**1. Leiden/Louvain communities with LLM-free labels** *(highest)*
Greda's Architecture/Overview groups by **directory prefix** — a proxy my own code comments flag as provisional, and Greda's ADR already lists "Louvain communities" as TODO. Graphify does real graph clustering (Leiden) with algorithmically-derived labels, plus `--resolution` (granularity) and `--exclude-hubs` (stop `create`/`get`-style super-hubs from dominating).
→ *For Greda:* compute communities over the CALLS graph in `greda-core`, expose as the module/community layer the Overview + Architecture already want. Turns "directory buckets" into genuine subsystems. Pairs naturally with Greda's existing high-fan-in bucketing.
*Effort: medium (engine algorithm + export field). Value: high.*

**2. Inline confidence tags on every edge in output**
Greda already **has** this data (provenance: `syntactic`/`lsp`/`heuristic`/`runtime`, with line-style encoding in the GUI) — arguably more rigorous than graphify's 3-tier because it's LSP-backed. The borrow is **presentation**: graphify prints the tag inline on every connection in `explain`/`path`. Greda's CLI `trace` returns provenance but could surface it prominently per hit; the inspector could show a labeled connection list.
*Effort: low. Value: medium (reinforces Greda's honesty ethos).*

**3. An `explain <symbol>` primitive**
One command → a node's full labeled neighborhood (in + out edges, relation type, provenance, degree, community). Greda has callers/callees separately (`trace --mode`); a unified `explain` is a clean agent-facing MCP tool and a better inspector payload.
*Effort: low (compose existing trace). Value: medium-high.*

**4. PR-impact / triage tools** (`get_pr_impact`, `triage_prs`)
Greda has `blast_radius` on a working diff; extending to **PR-level** ("what does PR #N touch, ranked by risk / test coverage") is a strong agent use-case and a natural MCP tool. Greda's coverage sidecar + blast already provide the raw material.
*Effort: medium. Value: high for agent workflows.*

### Tier 2 — valuable, moderate fit

**5. Rationale nodes** — extract `# NOTE:` / `# WHY:` / `# HACK:` comments, docstrings, and ADR/RFC citations as **first-class graph nodes linked to the code they explain**. Novel; fits Greda's ADR-driven culture; enables "why does this exist" queries. *Effort: medium.*

**6. "Surprising connections" analytic** — rank cross-module links by how unexpected they are. Greda has the graph to compute it; good discovery feature. *Effort: medium.*

**7. Suggested questions** — the graph proposes 4–5 questions it can uniquely answer. Strong onboarding/discoverability for the GUI (an empty inspector could show "things you can ask"). *Effort: low-medium.*

**8. `--wiki` export** — generate a human-readable markdown wiki from the graph. Complements Greda's `ui-export`. *Effort: low-medium.*

**9. Shared HTTP MCP server** — one URL for a team, no local install (`--transport http`, api-key). Greda's `serve --http` partially exists; graphify validates the pattern (auth, bind host). *Effort: low (mostly done).*

### Tier 3 — directional / likely out of near-term scope

**10. Multi-modal ingest** (docs/PDF/images/video → same graph) — graphify's headline differentiator. Big scope expansion; Greda is deliberately code-focused. North-star, not near-term.

**11. Non-code layers as graph inputs** — SQL schemas, Terraform/HCL, package manifests (`pyproject`/`go.mod`/`pom` → canonical package node + `depends_on`), `.mcp.json` server nodes. "App code + DB schema + infra in one graph" is a compelling "from above" story Greda could partially adopt (start with package/dependency nodes).

**12. Skill-first distribution** — graphify's primary UX is a slash-command the assistant runs, emitting report + HTML + JSON. Greda's bet is engine + MCP + native GUI. Not an idea to copy so much as a strategic contrast; graphify's ~89.9k★ suggests skill-first distribution has reach.

---

## Where Greda already leads (preserve these)

- **LSP-backed resolution** (intelephense `--resolve`) → *type-resolved* edges. Graphify is tree-sitter-AST-only, so its cross-file edges are `INFERRED` heuristics — the **same syntactic-shadow problem** Greda is explicitly solving. This is Greda's core edge: precision over breadth.
- **Native macOS GUI** — interactive force-directed module overview, call-chain, blast-radius, routes. Graphify ships an HTML viz; Greda's native app is richer.
- **Deterministic layout + native/wasm parity gate (S7)**, **referee/gate discipline**, **nDCG retrieval harness** — engineering rigor graphify's README doesn't claim.

---

## Recommendation (for human decision)

If picking up ideas, sequence by ratio: **(1) Leiden communities** is the highest-value, best-fit item and retires an existing proxy. **(2) inline confidence tags** and **(3) `explain`** are cheap, on-ethos wins. **(4) PR-impact/triage** is the strongest *new agent capability*. Treat multi-modal/non-code layers (Tier 3) as strategic direction, not near-term work. Do **not** chase breadth at the cost of Greda's precision differentiator (LSP resolution) — that's the one thing graphify structurally can't match.

## Sources
- github.com/Graphify-Labs/graphify — repo metadata + README (fetched via `gh api`, 2026-07-17)
- Repo topics: graphrag, knowledge-graph, leiden, tree-sitter, rag, skills, claude-code, codex, gemini
