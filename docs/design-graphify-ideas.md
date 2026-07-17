# Sprint: graphify-borrowed ideas — Core 3

**Date:** 2026-07-17 · Source research: `claudedocs/research_graphify_ideas_2026-07-17.md`
**Scope (user-approved):** `explain <symbol>` · inline confidence/provenance tags · real Louvain community detection.

## Think — why these three

- **Who needs it / today:** an AI agent (over MCP) and a developer (GUI/CLI) trying to understand a codebase "from above" and around a symbol. Today Greda gives call-chain + a *directory-prefix* module view — intuitive but topologically fake (my own code comment flags it as a proxy; the ADR lists real communities as TODO).
- **Narrowest MVP worth shipping:** `greda explain <sym>` that answers "what is this connected to, and how sure are we" in one call; and an Overview/Architecture whose grouping is **real graph structure** (Louvain), not folders.
- **The "whoa":** open a resolved project → the Overview clusters into genuine subsystems with a named **god node** each, and every edge in `explain` is tagged `[lsp]`/`[syntactic]` so you know what's real. Precision graphify structurally can't match (it's AST-only → all `INFERRED`).
- **Compounds:** communities feed the Overview, the Architecture, `explain`, and (later) PR-triage. One engine primitive, many surfaces.

## Plan — architecture

### Engine (`greda-core`)
1. **`community` module** — Louvain modularity optimization over the **undirected, weighted** CALLS graph (weight = parallel-edge count). Deterministic: nodes visited in sorted id order, fixed pass cap, no RNG. Optional `resolution` (γ) param (default 1.0). Output: `node_id → community_id`, plus per-community `god_node` (max intra-degree) and `label` (LLM-free: god-node's short name, else dominant directory).
2. **`explain(conn, symbol)`** — compose existing `trace::callers/callees`: returns `{qname, degree, community, callers:[TraceHit], callees:[TraceHit]}` where every `TraceHit` already carries `provenance`. No new SQL beyond trace + one community lookup.

### Export (`greda-cli ui_export`)
- Extend `--architecture` JSON with `communities: [{id, label, size, god_node, top_files}]` and add `community` (id) to each module (its members' dominant community).

### CLI (`greda-cli`)
- `greda explain <symbol> [--project|--db]` → prints the neighborhood, **inline provenance tag on every connection** (`→ Foo::bar [lsp]`, `← Baz::qux [syntactic]`). Also add the tag to existing `trace` output.

### MCP (`greda-mcp`)
- New `explain` tool wrapping `explain()`; returns the structured neighborhood (agent-facing).

### GUI (`greda-ui-macos`)
- Overview: color module nodes by **dominant community** (distinct palette) instead of directory-group, with a community legend naming each subsystem by its god-node. Falls back to the directory-group coloring when no communities (unresolved/edgeless index).
- Inspector: show the selected symbol's community + god-node.

## Test plan (edge cases + acceptance)
- **Louvain determinism:** same graph → identical community assignment across runs (unit test on a small fixture with two obvious clusters).
- **Singletons:** isolated nodes → own singleton community (no crash).
- **Empty/edgeless graph** (lexicon2 0%-resolved): communities empty → GUI falls back to directory coloring, no blank canvas.
- **god-node:** the max-intra-degree node of a hand-built 2-cluster graph is correct.
- **explain:** a known symbol returns the same callers/callees as `trace`, with provenance tags present.
- **Resolution:** higher γ → more, smaller communities (monotonic count).
- **Acceptance:** `greda explain create` on koel prints callers with `[syntactic]` tags; Overview on a resolved project shows ≥2 communities with god-node labels; all existing gates (S3 MCP, S7 parity) still green.

## Deferred (not this sprint)
PR-impact/triage, rationale nodes (`# WHY:`), surprising-connections, suggested-questions, `--wiki`, multi-modal. Noted in research report.
