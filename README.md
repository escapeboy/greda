# Greda

**Code intelligence engine + MCP server.** Rust engine, cross-platform. Native
macOS client first. A persistent knowledge graph of your codebases — functions,
classes, call chains, routes, cross-service links — indexed locally, queried by AI
agents over MCP in sub-millisecond time, and explored by a human through a native
app.

> **греда** — носещият елемент, който пренася товар през отвор.
> Fleet: **Lattice** → **Greda** → **Svod**.

Status: **S0 complete** — workspace, schema v1, core traits, gate runner, CI.

## Design

The full design lives in [`docs/`](docs/). Read the ADRs first — they are
decisions, not suggestions:

- [Architecture](docs/architecture.md) · [MCP surface](docs/mcp-surface.md) ·
  [UX](docs/ux-design.md) · [Benchmark corpus](docs/benchmark-corpus.md)
- [Build plan S0–S9](docs/plans/build-plan.md)
- ADRs: [0001 Rust engine](docs/adr/0001-rust-engine.md) ·
  [0002 SQLite](docs/adr/0002-sqlite-store.md) ·
  [0003 Drop Cypher](docs/adr/0003-drop-cypher.md) ·
  [0004 Real LSP](docs/adr/0004-real-lsp-not-hybrid-lsp.md) ·
  [0005 Embeddings](docs/adr/0005-embeddings.md) ·
  [0006 Distribution](docs/adr/0006-distribution.md) ·
  [0007 Compute shim & UI](docs/adr/0007-compute-shim-and-ui-topology.md)

## Workspace

| Crate | Role |
|---|---|
| `greda-core` | parse · graph · query · semantics · embed · index · layout |
| `greda-mcp` | MCP server (`rmcp`) — 6 tools, resources, prompts |
| `greda-cli` | `greda` binary — daemon + `index` / `search` / `trace` |
| `greda-bench` | benchmark harness + **executable stage gates** (lane F) |

## Develop

```sh
cargo clippy --workspace --all-targets -- -D warnings   # the floor
cargo fmt --check
cargo test --workspace
cargo run -p greda-bench -- gate S0                       # stage exit gate
```

Gates are code, not judgement: a stage closes only when
`cargo run -p greda-bench -- gate S<n>` exits 0. See
[the build plan](docs/plans/build-plan.md).

## License

MIT.
