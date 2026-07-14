# ADR-0002 — SQLite (rusqlite) for the graph store

**Status:** Accepted · **Date:** 2026-07-14

## Context

Greda stores a code knowledge graph: up to ~5M nodes and ~8M edges at Linux-kernel scale, with full-text search, vector search, and deep recursive traversal. It must run identically on macOS, Linux and Windows, and produce a single portable artefact a team can commit to git.

## Decision

**`rusqlite` with bundled SQLite.** Raw schema control, raw SQL where it matters.

- **One DB file per project** — `{data_dir}/projects/{id}.db` — plus a small `registry.db`, plus `fleet.db` for cross-repo `CROSS_*` edges keyed by `(project_id, node_id)`.
- WAL, `synchronous=NORMAL`, `mmap_size=2GB`, `ANALYZE` after index.
- **FTS5** with a custom `greda_split` tokenizer (camelCase / snake_case / PascalCase aware).
- **sqlite-vec, statically linked**, for ANN over symbol embeddings — in the same file.
- Migrations from commit one (`refinery` or hand-rolled `user_version` stepping).

## Rationale

### Why SQLite at all

- It is the only store that gives FTS5, vectors, recursive CTEs, ACID, and a **single-file portable artefact** in one thing with zero operational surface.
- The team-shared graph artefact (`.greda/graph.db.zst` — index-stripped, `VACUUM INTO`, zstd) is only possible because the store *is* a file. This is upstream's best distribution idea and it depends entirely on this choice.
- Its query planner has 25 years of work in it. Upstream hand-wrote a planner in C last year. Recursive traversal (`trace` depth 5, `blast_radius`) is a `WITH RECURSIVE` CTE — SQLite is *good* at this.
- Statically linked → no dylib, no `disable-library-validation` entitlement on macOS, no dependency on the system SQLite (which on macOS lacks FTS5 tokenizer registration and on Windows does not exist).

### Why one file per project

Upstream puts every repo in a single store. Consequences: cross-repo has no isolation, no ACL, no per-project key; deleting a project is a large `DELETE`; sharing a project's graph means extracting it.

Per-file: **delete is `unlink`, share is `cp`, isolation is the filesystem.** The genuinely cross-repo edges live in `fleet.db`, which references project files rather than absorbing them.

### Why not a cache directory

Upstream stores in `~/.cache/codebase-memory-mcp/`, which tells the OS "you may delete this at will". Reindexing a monorepo is minutes of CPU. **It is not a cache.** Greda uses the platform *data* directory (`~/Library/Application Support/Greda/`, `$XDG_DATA_HOME/greda/`, `%LOCALAPPDATA%\Greda\`).

## Rejected alternatives

| Option | Why not |
|---|---|
| **KùzuDB** (embedded graph DB) | Genuinely tempting — native Cypher, columnar, fast recursive joins. Rejected because: (a) a large C++ dependency to vendor, build, sign, notarise, and cross-compile; (b) it re-introduces Cypher, which [[projects/greda/docs/adr/0003-drop-cypher\|ADR-0003]] deliberately kills; (c) it breaks the single-file team-shared-artefact story; (d) no FTS5 + vectors in the same file. **Revisit only if recursive-CTE p99 blows the ≤ 2 ms target at kernel scale** — that is the sole condition under which this flips. |
| Separate vector store (Qdrant, LanceDB, pgvector) | A second daemon, a second file, a second backup, a second failure mode, a second thing to install. sqlite-vec keeps it to one file. |
| `sled` / RocksDB + hand-rolled indices | No SQL, no FTS, no query planner, no artefact story. Rebuilding SQLite badly. |
| An in-memory graph with periodic snapshots | Upstream's design. It is exactly why they have an unreproducible memory-climb bug class. |
| Postgres | An operational dependency. Kills "download → run → done". Non-starter. |

## Note on the earlier draft

An earlier version of this ADR (under the Swift-core proposal) specified **GRDB**. With the engine now in Rust ([[projects/greda/docs/adr/0001-rust-engine|ADR-0001]]), the equivalent is `rusqlite`. **The reasoning is unchanged** — every argument here was about SQLite, not about the binding. That the decision survived a full language change intact is a reasonable sign it was made for the right reasons.
