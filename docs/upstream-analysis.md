# Upstream teardown — DeusData/codebase-memory-mcp

Reviewed: v0.9.0 (Jul 2026), 1,547 commits, 31.1k★, 2.5k forks, MIT. Languages: C 88.3%, C++ 9.8%.

## What it is

A code-intelligence MCP server. Indexes a repo into a SQLite-backed knowledge graph via vendored tree-sitter grammars (158 languages), exposes 14 MCP tools, ships as a single static binary for macOS/Linux/Windows with zero runtime deps.

Claimed numbers (Apple M3 Pro): Linux kernel 28M LOC / 75k files → 4.81M nodes, 7.72M edges in 3 min. Django ~6 s → 49k nodes, 196k edges. Cypher query <1 ms. Dead-code scan ~150 ms. Token efficiency: 5 structural queries ≈ 3.4k tokens vs ≈ 412k via file-by-file grep (99.2% reduction). Backed by a preprint (arXiv:2603.27277): 83% answer quality, 10× fewer tokens, 2.1× fewer tool calls across 31 repos.

## Module map (`src/`)

```
main.c              MCP stdio server + CLI + install/update/config
mcp/                14 tools, JSON-RPC 2.0, session detection, auto-index
cli/                install/uninstall/update/config for 11 agents, hooks, instructions
store/              SQLite graph storage — nodes, edges, traversal, search, Louvain
pipeline/           Multi-pass: structure → definitions → calls → HTTP links → config → tests
cypher/             Hand-rolled Cypher lexer, parser, planner, executor
discover/           File discovery (.gitignore, .cbmignore, symlinks skipped)
watcher/            Background auto-sync via git polling, adaptive intervals
traces/             Runtime trace ingestion (validates HTTP_CALLS edges)
ui/                 Embedded HTTP server + 3D graph visualisation (localhost:9749)
foundation/         Platform abstractions — threads, fs, logging, memory
internal/cbm/       158 vendored tree-sitter grammars + AST extraction engine
```

## Data model — adopt this almost verbatim

**Node labels:** `Project`, `Package`, `Folder`, `File`, `Module`, `Class`, `Function`, `Method`, `Interface`, `Enum`, `Type`, `Route`, `Resource`

**Edge types:** `CONTAINS_PACKAGE`, `CONTAINS_FOLDER`, `CONTAINS_FILE`, `DEFINES`, `DEFINES_METHOD`, `IMPORTS`, `CALLS`, `HTTP_CALLS`, `ASYNC_CALLS`, `IMPLEMENTS`, `INHERITS`, `HANDLES`, `USAGE`, `CONFIGURES`, `WRITES`, `MEMBER_OF`, `TESTS`, `USES_TYPE`, `FILE_CHANGES_WITH`, `EMITS`, `LISTENS_ON`, `DATA_FLOWS`, `SIMILAR_TO`, `SEMANTICALLY_RELATED`, `CROSS_*`

**This schema is the single most valuable artefact in the repo.** It is not copyrightable subject matter and Greda adopts it directly, adding `provenance` and `confidence` columns to edges.

## The 14 tools

Indexing: `index_repository`, `list_projects`, `delete_project`, `index_status`
Querying: `search_graph`, `trace_path`, `detect_changes`, `query_graph`, `get_graph_schema`, `get_code_snippet`, `get_architecture`, `search_code`, `manage_adr`, `ingest_traces`, `semantic_query`

## What it gets right

1. **The graph schema.** Routes as first-class nodes. `HTTP_CALLS` / `ASYNC_CALLS` cross-service linking. `DATA_FLOWS` with arg→param mapping. **`FILE_CHANGES_WITH`** (git co-change) is a genuinely clever, cheap, underrated signal.
2. **The token-efficiency thesis.** One graph query replaces dozens of grep/read cycles. This is the whole product and it is correct.
3. **No embedded LLM.** The MCP client *is* the natural-language→query translator. Right call: no API key, no cost, no config surface.
4. **Team-shared graph artefact.** `.codebase-memory/graph.db.zst` — zstd, index-stripped, `VACUUM INTO`-compacted, 8–13:1, two tiers (`-9` explicit, `-3` watcher), `.gitattributes merge=ours` to avoid binary merge conflicts, bootstrap-on-clone. **Copy this design wholesale.**
5. **`CBM_ALLOWED_ROOT`** — a path jail for `index_repository` when driven by an untrusted caller. Correct threat model for agentic deployment.
6. **`.cbmignore` layering** — hardcoded → `.gitignore` hierarchy → project ignore. Symlinks always skipped.
7. **`CBM_DUMP_VERIFY_MIN_RATIO`** — returns `status: "degraded"` when persisted node count falls below a fraction of committed nodes. Honest failure signalling. Most tools lie here.
8. **Supply chain.** SLSA L3 provenance, Sigstore cosign, VirusTotal 0/72, CodeQL gating the release pipeline. Copy the workflow shape.

## The five structural weaknesses

### 1. "Hybrid LSP" is an unwinnable treadmill

They reimplemented, **in C**, the type-resolution algorithms of tsserver/typescript-go, pyright, gopls, Roslyn, Eclipse JDT and rust-analyzer — for Python, TS/JS/JSX/TSX, PHP, C#, Go, C, C++, Java, Kotlin, Rust, Perl.

Their Python feature list alone: imports + dotted submodule walks, dataclasses, `Self` return types, generics, `@property`, `match/case` class patterns, SQLAlchemy 2.0 `Mapped[T]`, Pydantic `BaseModel`, `typing.Annotated`/`ClassVar`/`Final`/`InitVar`, async/await, narrowing via `isinstance`/`is not None`/walrus, `typing.cast`, "common stdlib". Stated target: ~95% on *idiomatic* code.

That is pyright's job description, in C, against a moving target, across twelve languages, forever. Every Python release, every TS release, every new ORM idiom is a bug report.

**This is the softest target in the codebase** and the reason Greda can be a better product rather than a prettier one. → [[projects/greda/docs/adr/0004-real-lsp-not-hybrid-lsp|ADR-0004]]

### 2. Cypher is the wrong query surface for an LLM

A full openCypher read-subset in C: lexer, parser, planner, executor. Everything outside the documented subset "**fails with a clear `unsupported …` error**".

That failure mode is the tell. An agent writing Cypher against a subset it cannot see at inference time hits `unsupported`, burns a turn, retries. Each round trip is tokens and latency — in a tool whose only value proposition is *saving* tokens.

Three of the six entries in their own troubleshooting table are "the agent guessed wrong". And `get_graph_schema` is documented as "**Run this first.**" — a mandatory warm-up call, every session, forever, because the query surface is not self-describing.

A query language is a surface on which an LLM **can be wrong**. That is a design defect, not a feature. → [[projects/greda/docs/adr/0003-drop-cypher|ADR-0003]]

### 3. The embedding model is a compile-time compromise

`nomic-embed-code`, 768d, **int8**, 40k tokens, compiled into the binary, CPU-only. Around it: 11 hand-tuned rerank signals (TF-IDF, RRI, API/Type/Decorator signatures, AST profiles, data flow, Halstead-lite, MinHash, module proximity, graph diffusion).

Most of those signals exist to **rescue a heavily quantised model**. They had to make it int8-on-CPU because the binary must behave identically on a Raspberry Pi and a Xeon. Drop the homogeneous-compute assumption and the whole compensation stack becomes dead weight. → [[projects/greda/docs/adr/0005-embeddings|ADR-0005]]

### 4. The UI is a browser tab

A 3D force-directed graph at `localhost:9749`, shipped as a *separate binary variant* because it embeds a frontend.

Force-directed 3D is the classic knowledge-graph demo trap: non-deterministic layout (same graph, different picture every run — so you can never build spatial memory of your own codebase), unreadable past ~2k nodes, and it answers no question a developer actually asks. **Nobody has ever fixed a bug by rotating a hairball.**

What developers need: *"show me the call chain from this route handler to the DB write"* → a **deterministic, layered, left-to-right DAG**. Sugiyama, not spring-force. → [[projects/greda/docs/ux-design|ux-design]]

### 5. The installer is malware-shaped

`install` auto-detects and **writes into 11 agents' config files**: `.claude/.mcp.json` + 4 Skills + a `PreToolUse` hook intercepting `Grep`/`Glob`; `.codex/config.toml`; `.gemini/settings.json` + a `BeforeTool` hook; Zed, OpenCode, Antigravity, Aider, KiloCode, VS Code, OpenClaw, Kiro.

Their README pre-emptively defends it: *"This tool reads your codebase and writes to your agent configuration files. That is what it is designed to do."* And the Claude shim is still named `cbm-code-discovery-gate` — a name that says "I gate your tool calls" — with a paragraph explaining that despite the name it never gates.

From a `curl | bash`, this is a hard no in any environment with a governance posture — and it directly contradicts the thesis [[projects/lattice/README|Lattice]] is sold on. → [[projects/greda/docs/adr/0006-distribution|ADR-0006]]

## Minor observations

- **Memory.** RAM-first pipeline; whole graph in memory; single dump at end. The README has an entire *Troubleshooting & Diagnostics* section teaching users to capture NDJSON memory trajectories for "a slow memory climb over hours … a leak that only appears after days of real use". **That section exists because they have a leak class they cannot reproduce.** A streaming writer with a bounded channel eliminates it by construction.
- **Watcher.** Git *polling* with adaptive intervals. FSEvents/inotify exist and are free.
- **`manage_adr`.** ADR CRUD inside a code-graph tool. Scope creep. ADRs are decision memory → that is Svod's job in our fleet.
- **Cross-repo store.** `CROSS_*` edges across repos "indexed under the same store" — no isolation, no ACL, no per-project key. Fine for one dev, wrong for a team.
- **`get_graph_schema` — "Run this first."** The tool surface requires a warm-up call to be usable. A tax on every session.
- **Language tiers are honest, and damning where it matters.** PHP is only **"Good (75–89%)"**. C# and SQL likewise. For a PHP/Laravel-first author, that number is the single most load-bearing figure in the whole README — and it is mediocre.

## Licensing

Upstream is MIT — vendoring their C is legally trivial (attribution in `THIRD_PARTY.md`). **Do not.** Their `internal/cbm` extraction engine is hand-written C per language, tightly coupled to Hybrid-LSP emission semantics; taking it re-creates exactly the coupling ADR-0004 exists to escape.

Greda takes grammars from their own upstreams (as crates) and writes its own extraction queries. The **schema** is adopted directly — not copyrightable subject matter, and it is good.
