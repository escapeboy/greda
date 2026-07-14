# ADR-0003 — Drop Cypher; ship a total, typed query surface

**Status:** Accepted · **Date:** 2026-07-14

## Context

Upstream implements an openCypher **read subset** in C: lexer, parser, planner, executor (`src/cypher/`). It supports a documented list of clauses, patterns, functions and aggregates. Everything outside that list "**fails with a clear `unsupported …` error** rather than returning empty results."

The primary consumer of this query surface is an LLM.

## Decision

**No Cypher.** `greda_query` takes a structured JSON pattern that compiles to a recursive-CTE SQL query. The pattern language is **total**: every input that validates against the schema executes. There is no parse error, no unsupported clause, no planner rejection — **because there is no parser.**

```jsonc
{
  "from":  { "label": "Route", "match": { "path": "~^/api/orders" } },
  "walk":  [ { "edge": "HANDLES", "dir": "out" },
             { "edge": "CALLS", "dir": "out", "hops": "1..5", "min_provenance": "lsp" } ],
  "where": { "label": "Function", "file": "~Repository" },
  "return": ["qname", "file", "line", "provenance"],
  "limit": 50
}
```

The JSON Schema ships **inline in the MCP tool definition** — the agent has the complete grammar in its context, always, at zero warm-up cost.

## Rationale

**A query language is a surface on which an LLM can be wrong.** That is not a feature; it is a class of failure you chose to build.

The loop upstream created: agent writes Cypher → hits an unsupported clause → gets an error → burns a turn → retries → maybe hits another. Every round trip is tokens and latency, and Greda's entire pitch is that it *saves* tokens. **A tool that costs retries is negative value.**

Their own troubleshooting table is a confession: three of six entries are "the agent guessed wrong" (`trace_path` returns 0 → search first; wrong project results → pass `project`). And `get_graph_schema` is documented as "**Run this first.**" — a mandatory warm-up call, in every session, forever, because the query surface is not self-describing.

A constrained JSON pattern:

- Is validated by the MCP client *before* the call, against a schema the client already holds.
- **Cannot be syntactically invalid.**
- Maps 1:1 onto a recursive CTE, so the planner is `sqlite3` — 25 years of work — rather than one hand-written in C last year.
- Makes the schema self-describing. `get_graph_schema` ceases to exist as a tool.

**The counter-argument, stated honestly:** Cypher is more expressive, and a human who knows Cypher can express things this pattern cannot. True — and it does not matter. Humans are not the primary consumer, and the ones who are get the escape hatch below.

## Escape hatch

Read-only raw SQL against a stable view layer (`v_nodes`, `v_edges`, `v_calls`), exposed **only in the app's query pane**, behind a config flag, off by default, **never as an MCP tool**. Humans get power; agents get a surface they cannot break.

## Consequences

- Two upstream tools (`query_graph`, `get_graph_schema`) collapse into one.
- The Cypher engine — lexer, parser, planner, executor, and its permanent maintenance cost — is never written. That is measurable weeks not spent.
- **Expressiveness ceiling:** no `UNWIND`, no `CASE`, no arbitrary aggregation pipelines from an agent. Accepted. If a real use case appears, it becomes a named `mode` on `greda_trace` or a new field on the pattern — a deliberate, tested surface, not a Turing tarpit.

## Rejected alternatives

| Option | Why not |
|---|---|
| Port their Cypher engine to Rust | Inherits the failure mode and the maintenance cost, in a new language. |
| Embed KùzuDB for real, complete Cypher | Solves "unsupported" by supporting everything — but the agent can still write a query that is *valid and wrong*, or a cartesian product that hangs. Plus a large C++ dep. See [[projects/greda/docs/adr/0002-sqlite-store\|ADR-0002]]. |
| GraphQL-style query language | The same class of problem with better marketing. |
| Natural language → query via an embedded LLM | Upstream explicitly and correctly rejected this. The MCP client **is** the translator. Agreed, and kept. |
