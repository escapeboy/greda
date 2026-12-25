# Greda — MCP surface

Upstream ships **14 tools, stdio only, tools-only**. Greda ships **6 tools + resources + prompts + elicitation + progress**, over stdio *and* Streamable HTTP. Built on `rmcp` (official Rust MCP SDK).

## Principle: tool slots are context, and context is the product

Greda's entire value proposition is token efficiency. A server that spends 3–4k tokens of the agent's context on its own tool definitions — **in every single request of the session** — is undermining the thing it sells. Upstream's 14 tools with full JSON schemas is a permanent tax paid before a single question is asked.

Six tools, tightly scoped, sharing one pattern grammar.

## Transports

| Transport | Use |
|---|---|
| **stdio** | CLI agents (Claude Code, Codex, opencode). Spawned per session. Rust cold start ≈ 5 ms — the reason a JVM engine was rejected. |
| **Streamable HTTP** `http://127.0.0.1:7749/mcp` | The daemon. Bearer token in Keychain / libsecret / DPAPI. Session IDs, `notifications/progress`, resumable streams. |

Mirrors [[projects/svod/README|Svod]] (`127.0.0.1:7518/mcp`, Bearer). Fleet-consistent; [[projects/harbormaster/README|Harbormaster]] aggregates it with no special-casing.

## Tools

All carry MCP **annotations**, so [[projects/lattice/README|Lattice]]'s policy engine classifies them with no hand-written rule:

| Tool | `readOnlyHint` | `destructiveHint` | `idempotentHint` |
|---|:--:|:--:|:--:|
| `greda_projects` | ✗ (index/delete) | ✓ (`delete`) | ✓ |
| `greda_search` | ✓ | ✗ | ✓ |
| `greda_trace` | ✓ | ✗ | ✓ |
| `greda_read` | ✓ | ✗ | ✓ |
| `greda_architecture` | ✓ | ✗ | ✓ |
| `greda_query` | ✓ | ✗ | ✓ |

---

### `greda_projects`

Collapses `index_repository` + `list_projects` + `delete_project` + `index_status`.

```jsonc
{ "action": "index" | "list" | "status" | "delete" | "forget",
  "path": "/abs/path",          // index
  "project": "laravel",         // status | delete | forget
  "mode": "fast" | "full" }     // full (default) also resolves PHP calls by declared type
```

`index` runs in the background and streams `notifications/progress`. It answers when a small repository is done, or after 10 s (1 s without a session) with `status: "indexing"`; `status` then follows the run. The old graph answers until the new one is complete. Afterwards the server watches the repository and refreshes the graph on every change (`GREDA_WATCH=0` turns that off). `GREDA_ALLOWED_ROOT` limits which directories an agent may index. **Upstream blocks the agent for three minutes on a large repo.** Unacceptable.

`forget` drops LSP/framework resolutions and embeddings: recovery from a bad model or a broken LSP. It rebuilds the structural graph from source, because a resolved edge may have replaced a structural one.

Embeddings and persisted LSP edges are written by the CLI (`greda index --embed`, `greda resolve`), not by this tool.

### `greda_search`

Collapses `search_graph` + `search_code` + `semantic_query` + BM25. **Default mode is fusion** — the agent should not have to pick a retrieval strategy; that is Greda's job.

```jsonc
{ "project": "firefly-iii",
  "q": "order total is recalculated after a discount",
  "mode": "auto" | "structural" | "lexical" | "semantic" | "code",
  "label": ["Function","Method"],
  "file": "~app/Services/",          // ~ prefix = regex
  "min_degree": 1,
  "min_provenance": "syntactic" | "lsp" | "runtime",
  "limit": 20 }
```

`auto` runs RRF over vector + BM25 + structural when the project has embeddings and an encoder is available, and BM25 otherwise. The `mode` in the answer says which one ran. The agent sees a list; the fusion is Greda's problem.

Every result carries `qname`, `file`, `line`, `signature`, `degree`, and a **`resource_uri`** — so the agent can escalate to a full read *without a second tool call*.

### `greda_trace`

Collapses `trace_path` + `detect_changes` + dead-code. Traversal is one concept; upstream split it into three.

```jsonc
{ "project": "firefly-iii",
  "mode": "callers" | "callees" | "both" | "paths_between"
        | "blast_radius" | "orphans",
  "symbol": "FireflyIII\\Services\\OrderService::recalculate",
  "to": "…",                       // paths_between
  "since": "HEAD~1" | "working",   // blast_radius
  "depth": 5,
  "min_provenance": "lsp",
  "resolve": true,                 // on-demand LSP resolution (default false)
  "max_callers": 60 }              // with resolve: caller fan-out cap
```

**`callers`** answers with places, not only names: each caller has `calls`, the lines that make the call. The answer has four parts. `results` are calls resolved to this symbol. `possible` are calls of a method with this name on an object whose class the code does not declare. `elsewhere` names the other classes on which calls of the same name were placed, with a count, in case one was placed wrongly. `templates` are Blade lines that name it. A relation read on such an object is `possible` too. Of a PHP class or enum the callers are the places that read its constants, cases or static properties, name it as `X::class`, or create it where it has no constructor. When the symbol is not defined (it was just renamed or removed), `possible` lists the calls left behind. An ambiguous short name returns the candidates. Outside PHP, functions that share a name in several files are told apart as `scripts/build.py::main`; calls are matched by name there, and what cannot be told apart is listed as `possible`, or with `exact: false` among the callees.

**`orphans`** leaves out the methods Laravel and Livewire call by name (`handle`, `mount`, `rules`), even when they are unused.

**`blast_radius`** = upstream's `detect_changes`, plus the thing they stop one step short of: **intersect with `TESTS` edges.** Outside PHP a test covers a function only if its imports lead there; tests that merely call the same name, and tests of a method, are listed as `possible_tests`. A changed PHP class or enum counts whatever uses it or one of its members; type hints alone and constants read through a subclass are not counted. Changed tests are named as test code, not as uncovered. Output:

> *"You changed 3 symbols. 2 are covered by 6 tests. `OrderService::recalculate` has **no test coverage at all** and 14 inbound call sites."*

It covers staged and unstaged edits, and every symbol an edit touches. `removed` lists the definitions the change took away, with the calls that still use them.

That is the sentence a reviewer actually wants, and it is the primitive FleetQ's approval gate needs.

**`min_provenance` is the differentiator.** An agent doing impact analysis before a refactor demands `lsp` and gets *only* type-resolved edges — no textually-guessed calls inflating the blast radius into noise. Upstream cannot offer this because it does not know which of its own edges are guesses.

**`resolve: true` is on-demand precision.** On a syntactic index, `symbol`'s callers are bare-name matches (a `make` hub collapses `Container::make`, `View::make`, `Validator::make`). With `resolve`, the server drives the language server over *this symbol's neighbourhood only* (seconds) and returns **type-exact** callers/callees plus `resolved_targets` — the real methods a bare name stood for. It is **read-only**: the response is computed and returned, the persisted graph is not modified, so `greda_trace` keeps its `readOnlyHint`. (The `greda resolve` CLI is the persisting counterpart; docs/ux-design.md — "Resolution is on-demand".)

### `greda_read`

Upstream's `get_code_snippet`, extended.

```jsonc
{ "project": "firefly-iii",
  "symbol": "FireflyIII\\Services\\OrderService::recalculate",
  "context": 0,
  "include": ["signature","body","docblock","callers","callees","types"] }
```

`types` returns the **LSP-resolved** types of parameters and return — what "Go to Definition" would show. Upstream cannot do this reliably; it is the payoff of ADR-0004.

Ambiguous symbol → **MCP elicitation**, not a guess. Three functions named `handle`? Ask. A client that cannot ask its user gets the list of candidates instead. Upstream returns 0 results and the README tells you to go run `search_graph` first — a wasted turn.

### `greda_architecture`

Upstream's `get_architecture`, kept — it is a good tool. Languages, packages, entry points, routes, hotspots, Louvain clusters, in one call. Each cluster lists its best connected symbols.

**Not built: cluster names over MCP sampling.** The design had Greda ask the client's model to name each cluster. The protocol has since deprecated sampling (SEP-2577), and the model that reads the answer can name a cluster from its symbols itself.

### `greda_query`

The typed JSON pattern from [[projects/greda/docs/architecture|architecture]]. **Total function** — no `unsupported …` branch, because there is no parser. The JSON Schema is inline in the tool definition, so the agent has the full grammar in context at zero warm-up cost.

Replaces `query_graph` **and** `get_graph_schema`. The "run this first" tool disappears: **the schema *is* the tool definition.**

---

## Dropped

| Upstream tool | Why |
|---|---|
| `get_graph_schema` | Folded into `greda_query`'s JSON Schema. A mandatory warm-up call is a design smell. |
| `manage_adr` | ADRs are decision memory, not code structure → `svod:remember` / `svod:write`. Greda *emits* ADR candidates; Svod stores them. |
| `ingest_traces` | Not dropped — **demoted** to an HTTP endpoint on the daemon (`POST /traces`, OTel-shaped). Agents never call it; collectors do. Nobody should burn a tool slot on an ingestion endpoint. |

## Resources — the under-used half of MCP

Addressable, cacheable by the client, and they **cost no tool call**.

| URI | Content |
|---|---|
| `greda://project/{name}/architecture` | The `greda_architecture` payload, subscribable. |
| `greda://project/{name}/symbol/{qname}` | Full symbol card — signature, resolved types, body, callers, callees. |
| `greda://project/{name}/route/{method}/{path}` | Route → handler → call chain, pre-rendered. |
| `greda://project/{name}/health` | Index freshness, node/edge counts, **provenance histogram**, encoder backend (ANE / DirectML / CPU), stale-file count. |

`greda_search` results embed `resource_uri`, so the flow is: **one** search → agent reads N resources directly. Upstream: one search → N `get_code_snippet` tool calls.

`resources/subscribe` → when the watcher reindexes, subscribed clients get `notifications/resources/updated`. A long-running agent session sees the graph change under it, correctly, without polling.

## Prompts

Zero-cost, discoverable, and almost nobody ships them:

- **`onboard-repo`** — "You have just been given a repo you have never seen. Here is the guided sequence."
- **`impact-review`** — pre-merge blast-radius + test-coverage review of the working diff.
- **`find-dead-code`** — orphan scan with entry-point exclusions, formatted as a deletion PR plan.
- **`trace-request`** — follow an HTTP request from route to DB write, across services.

## Progress & elicitation

- `notifications/progress` on every index (files done / total).
- `elicitation/create` on ambiguity (multiple symbol matches) rather than returning an empty result and a troubleshooting-table entry.

## Fleet integration

- **Harbormaster** — Greda registers as a downstream MCP; agents see one surface.
- **Svod** — `blast_radius` findings and ADR candidates → `svod:remember` (`type: fact`, `source: greda`, with a `greda://` back-link). Greda = code truth. Svod = decision truth.
- **Lattice** — 5 of 6 tools are `readOnlyHint: true`, so Lattice auto-classifies them as `read` with no rule. Only `greda_projects(action: delete)` classifies as `consequential`.
- **FleetQ** — `greda_trace(mode: blast_radius)` becomes an approval-gate node in the Sentry→PR auto-fix DAG: *if the blast radius touches untested symbols, escalate to a human.* A concrete, defensible governance primitive, and exactly the compliance-layer wedge already identified for FleetQ.
