# Greda — Architecture

**Engine:** Rust (edition 2024, MSRV pinned). **UI:** SwiftUI (macOS). **Parsing:** tree-sitter (C, zero-cost FFI).

## Process topology

```
┌──────────────────────────────────────────────────────────────┐
│  greda-ui-macos      SwiftUI · Developer ID · notarised      │
│    · MenuBarExtra · NavigationSplitView · Metal canvas       │
│    · Spotlight / Quick Look / App Intents / Services         │
└──────────────────────────┬───────────────────────────────────┘
                           │  loopback admin API (HTTP+JSON, Bearer)
                           │  — same shape as svod-ui-macos → svod-engine
┌──────────────────────────▼───────────────────────────────────┐
│  greda-engine   (Rust, single static binary)                 │
│    LaunchAgent on macOS (SMAppService) · systemd · Service   │
│    MCP: stdio  +  Streamable HTTP  127.0.0.1:7749/mcp        │
│    Admin API + embedded web UI      127.0.0.1:7748           │
│  ┌────────────────────────────────────────────────────────┐  │
│  │ greda-core                                             │  │
│  │   parse       tree-sitter FFI, .scm extraction queries │  │
│  │   graph       rusqlite · FTS5 · sqlite-vec             │  │
│  │   query       typed JSON pattern → recursive-CTE SQL   │  │
│  │   semantics   real-LSP client pool, cached resolutions │  │
│  │   embed       Encoder trait (Core ML shim | ort)       │  │
│  │   index       rayon pipeline, streaming, flat RSS      │  │
│  │   layout      Sugiyama (shared: native + WASM)         │  │
│  │ greda-mcp     rmcp — tools · resources · prompts       │  │
│  └────────────────────────────────────────────────────────┘  │
└──────┬──────────────────────────────┬────────────────────────┘
       │ dylib, C ABI (macOS only)    │ spawned lazily, pooled, idle-reaped
┌──────▼───────────────────┐  ┌───────▼────────────────────────────────┐
│ greda-compute-macos      │  │ LSP pool                               │
│ Swift · Core ML · ANE    │  │ intelephense · tsserver · gopls ·      │
│ ~300 LOC                 │  │ pyright · sourcekit-lsp · clangd · …   │
└──────────────────────────┘  └────────────────────────────────────────┘
```

Rationale for the daemon split: the agent must be able to query with the app closed, and the app must see live index state. Both are only true with a persistent engine plus a thin client. Deliberately the same split as [[projects/svod/README|Svod]]. See [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology|ADR-0007]].

---

## `parse` — tree-sitter

Grammars are C, consumed as crates (`tree-sitter-php`, `tree-sitter-typescript`, …). Zero-cost FFI — the decisive property, per [[projects/greda/docs/adr/0001-rust-engine|ADR-0001]].

- One `Parser` per rayon worker, reused. Parsers are not `Sync`.
- Incremental reparse: previous `Tree` + `InputEdit`. FSEvents (`notify`) gives the changed path; a byte-range diff gives the edit. Reparse in µs, not ms.
- **Extraction is tree-sitter queries** (`.scm` files, own-authored, embedded via `include_str!`, hot-reloadable from disk in dev via `GREDA_QUERIES_DIR`). Queries are *data*. This is the maintainability win over upstream's hand-written C extraction per language, and it is what makes adding a language a half-day rather than a week.
- Files are mmap'd (`memmap2`), never fully read. Work on `&[u8]`; intern identifiers into a `lasso`/`string-interner` arena. Never allocate a `String` per identifier.

**Grammar set:** ship ~40 by default — PHP, Blade, TypeScript, TSX, JavaScript, Python, Go, Rust, Swift, Java, Kotlin, C, C++, C#, Ruby, SQL, HTML, CSS, SCSS, YAML, TOML, JSON, Dockerfile, HCL, Vue, Svelte, Markdown, Bash, Protobuf, GraphQL, Elixir, Lua, Zig, Nix, Make, XML, INI, Terraform, Kustomize/K8s YAML, Perl. The long tail is vendored on demand via `cc` in `build.rs`, behind a feature flag. Ship small; grow on need.

## `graph` — storage

**`rusqlite`, bundled SQLite.** See [[projects/greda/docs/adr/0002-sqlite-store|ADR-0002]].

Node labels and edge types are adopted almost verbatim from upstream (their schema is the most valuable artefact in that repo). Additions:

| Addition | Why |
|---|---|
| `edges.provenance` ∈ {`heuristic`, `syntactic`, `facade`, `typed`, `lsp`, `runtime`} | Upstream mixes type-resolved edges with textual guesses **indistinguishably**. Greda labels them, and agents filter with `min_provenance`. **The single most important schema change in the project.** |
| `edges.confidence` REAL | Cross-service `HTTP_CALLS` matching is probabilistic. Expose the number instead of hiding it. |
| `nodes.content_hash` | Cache key for LSP resolution and embeddings. Survives file moves and branch switches. |
| `symbols_fts` — FTS5 + custom `greda_split` tokenizer | camelCase / snake_case / PascalCase aware. |
| `symbol_vec` — sqlite-vec, **statically linked** | Vectors live in the same file. No Qdrant, no pgvector, no second daemon, no `disable-library-validation` entitlement. |

- WAL, `synchronous=NORMAL`, `mmap_size=2GB`, `ANALYZE` after index.
- **One DB file per project**, in the repository's `.greda/`, + a small record per project under `$GREDA_DATA_DIR` or `~/.local/share/greda`; cross-repo `CROSS_*` edges in a separate `fleet.db` keyed by `(project_id, node_id)`. Upstream puts everything in one store, which is why their cross-repo has no isolation or ACL. Per-file: delete is `unlink`, share is `cp`, isolation is the filesystem.
- Not in a cache dir. Upstream uses `~/.cache/`, telling the OS it may delete minutes of CPU at will.

**Team-shared artefact:** adopt upstream's design wholesale. `.greda/graph.db.zst` — index-stripped, `VACUUM INTO`-compacted, zstd. Two tiers: `-9` on explicit index, `-3` from the watcher. `.greda/.gitattributes` (`merge=ours`) is written on first export; git also needs `git config merge.ours.driver true` in each clone. Bootstrap-on-clone: `greda import`. 8–13:1 typical ratio.

## `query` — the surface

**No Cypher.** See [[projects/greda/docs/adr/0003-drop-cypher|ADR-0003]].

A structured JSON pattern that is **total** — every schema-valid input executes; there is no parse error because there is no parser:

```jsonc
{
  "from":  { "label": "Route", "match": { "path": "~^/api/orders" } },
  "walk":  [ { "edge": "HANDLES", "dir": "out" },
             { "edge": "CALLS", "dir": "out", "hops": "1..5",
               "min_provenance": "lsp" } ],
  "where": { "label": "Function", "file": "~Repository" },
  "return": ["qname", "file", "line", "provenance"],
  "limit": 50
}
```

Compiles to `WITH RECURSIVE`. The planner is `sqlite3` — 25 years of work — not a hand-written C planner from last year. The JSON Schema ships inline in the MCP tool definition, so the agent has the grammar in context for free. Upstream's mandatory `get_graph_schema` warm-up call ceases to exist.

Escape hatch: read-only SQL over a stable view layer (`v_nodes`, `v_edges`, `v_calls`) — **app query pane only**, behind a flag, never an MCP tool.

## `semantics` — resolution tiers

See [[projects/greda/docs/adr/0004-real-lsp-not-hybrid-lsp|ADR-0004]]. Every edge carries its tier in `provenance`.

| Tier | Source | When |
|---|---|---|
| `syntactic` | tree-sitter | Always, eager. Definitions, imports, unresolved call sites. Useful graph in seconds. |
| `typed` | declared types in the PHP source, see [ADR-0012](adr/0012-typed-php-calls.md) | On every index, and again for the files a change affects. No language server needed. |
| `facade` | Laravel wiring, see [ADR-0009](adr/0009-framework-aware-resolution.md) | With `typed`. |
| `lsp` | **real language server**, JSON-RPC over pipes | **Lazily** — on traversal into a region, or on user focus. Cached forever, keyed by `content_hash`. Pool capped at 3, idle-reaped at 90 s. |
| `heuristic` | textual name matching | Long-tail fallback. Emitted **visibly** untrustworthy and filterable. Upstream emits these indistinguishably from real edges; that is the bug. |
| `runtime` | OTel trace ingestion | Optional, highest confidence. Promotes `HTTP_CALLS`. |

LSP priority: **intelephense (PHP)** → tsserver → gopls → pyright → sourcekit-lsp → clangd → rust-analyzer → jdtls.
Also: **SCIP import.** `greda index --scip <file>` ingests an index at `provenance: lsp`. The file is never picked up by itself: a cloned repository could forge the edges.

## `embed` — semantic search

See [[projects/greda/docs/adr/0005-embeddings|ADR-0005]] and [[projects/greda/docs/adr/0007-compute-shim-and-ui-topology|ADR-0007]].

- `Encoder` trait. macOS → Core ML shim (ANE, fp16). Elsewhere → `ort` with DirectML / CUDA / CPU.
- Embed **symbol summaries** (signature + docblock + first N body lines). Chunking at the symbol boundary is free — we already have the AST.
- ANN via sqlite-vec in the same DB.
- **3 rerank signals, not 11**: vector score, BM25, graph proximity. Fused with RRF. Any signal that does not move nDCG@10 by >1 pt is deleted. Upstream ships 11 signals and publishes no ablation — that is the tell.
- MinHash/LSH (`SIMILAR_TO` near-clone edges) and Halstead metrics stay, but as **index-time graph enrichment**, not query-time rerank signals.

## `index` — the pipeline

Passes (upstream's order is correct): discovery → structure → definitions → call sites → import/package resolution → HTTP/route linking → IaC → tests → Louvain → embeddings.

- `rayon` work-stealing pool over the file list. Bounded `crossbeam` channel between parse and write stages.
- **Streaming writes.** Batch-insert every N nodes; **never accumulate the graph in memory**. Upstream's RAM-first "single dump at end" design is exactly why they have an unreproducible memory-climb bug class and a README section asking users to send NDJSON trajectories. Flat, bounded RSS by construction.
- macOS: index thread pool runs at `QOS_CLASS_UTILITY` (→ efficiency cores); MCP request handling at `QOS_CLASS_USER_INITIATED` (→ performance cores). Set via `pthread_set_qos_class_self_np` in the rayon `start_handler`. **Upstream's portable thread pool cannot express this** — they saturate all cores and make the laptop unusable for three minutes.
- `tracing` spans throughout; `tracing-chrome` for flamegraphs.

## `layout` — Sugiyama, in the core

Layered DAG layout (layer assignment → crossing minimisation → coordinate assignment) lives in **`greda-core`, in Rust**, not in Swift.

Reason: it compiles to WASM for the embedded web UI *and* is called over FFI/admin-API by the macOS app. **One layout implementation, two renderers.** Deciding this in S2 rather than S7 costs nothing; deciding it late costs a rewrite.

## Watching

`notify` crate → FSEvents (macOS), inotify (Linux), ReadDirectoryChangesW (Windows). 300 ms coalescing per project. Byte-range incremental reparse.

Git (`gix`, pure Rust — no libgit2) is used **only** for `blast_radius` semantics (diff vs. HEAD/working tree), not for change detection. Upstream polls git for change detection, which is both slower and coarser.

## Performance targets

Benchmark **time-to-first-useful-query** and **answer quality**, not time-to-full-index. See [[projects/greda/docs/benchmark-corpus|benchmark-corpus]].

| Metric | Upstream (C, M3 Pro) | Greda target (Rust, M4 Pro) |
|---|---|---|
| Laravel framework — T0 graph queryable | — | **≤ 2 s** |
| Django — T0 graph queryable | ~6 s (full) | **≤ 3 s** |
| Django — full incl. embeddings | ~6 s | ≤ 25 s (background, utility QoS) |
| Linux kernel — T0 graph queryable | 3 min (full) | **≤ 3 min** (parity; Rust vs C is ~1.0–1.1×) |
| Graph query p99 | <1 ms | ≤ 2 ms |
| Trace, depth 5 | <10 ms | ≤ 10 ms |
| **PHP call-edge precision** | **75–89%** (their own published tier) | **≥ 97%** (LSP-resolved) |
| RSS during Linux-kernel index | unbounded | **≤ 1.5 GB, flat** |

The PHP row is the product. Upstream reimplemented PHP namespaces, traits, late-static-binding and PHPDoc inference in C and landed in their middle tier. Intelephense does it correctly today, and Greda just asks it.
