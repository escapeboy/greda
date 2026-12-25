# Greda

**Code intelligence engine + MCP server.** Rust engine, cross-platform. Native
macOS client first. A persistent knowledge graph of your codebases — functions,
classes, call chains, routes, cross-service links — indexed locally, queried by AI
agents over MCP in sub-millisecond time, and explored by a human through a native
app.

> **греда** — носещият елемент, който пренася товар през отвор.
> Fleet: **Lattice** → **Greda** → **Svod**.

Status: **0.1.2.** The engine, CLI, MCP server and Mac app work. Languages: PHP
(with Blade and Laravel), TypeScript, TSX, Python, Go.

## Install

**Mac app** (Apple Silicon, macOS 14 or newer): download
[Greda-0.1.2.dmg](https://github.com/escapeboy/greda/releases/download/v0.1.2/Greda-0.1.2.dmg)
and drag Greda to Applications. It is notarised by Apple and updates itself. Add a repository with +; in the
Overview, double-click a module to see what is inside and how it is connected.

**Command line:** the [0.1.2 release](https://github.com/escapeboy/greda/releases/tag/v0.1.2)
has it for macOS, Linux and Windows, with `.deb` and `.rpm` packages. Every such binary and
package has a checksum, a cosign signature and SLSA provenance. The macOS command line
files are not notarised, so a copy downloaded with a browser is blocked on first launch;
one downloaded with `curl` runs.

## Use

```sh
cargo install --path crates/greda-cli     # or: cargo build --release -p greda-cli
greda index ~/code/shop                   # graph in ~/code/shop/.greda/shop.db
greda search "order total" --project shop --repo ~/code/shop
greda connect claude-code --print         # the MCP config; --write applies it
```

`greda <command> --help` lists the options. An agent can also index a repository
itself, with the `greda_projects` tool. While `greda serve` runs, it keeps the graph
of every project it answers about up to date with the files.

| | |
|---|---|
| Search by meaning | Build with `--features ort` and index with `--embed`. The model is downloaded once and checked against a pinned SHA-256. Or use an OpenAI-compatible endpoint: `--features remote-encoder`, `GREDA_EMBED_ENDPOINT`. Without either, search is BM25. |
| Type-exact PHP calls | Install `intelephense`; then `greda resolve <symbol>`, or `resolve: true` in `greda_trace`. |
| Calls from other tools | `greda index --scip index.scip`; OTLP/JSON traces to `POST /traces?project=<name>` on the daemon. |
| `GREDA_ALLOWED_ROOT` | Only repositories below this directory can be indexed. |
| `GREDA_WATCH=0` | Do not follow file changes. |

In PHP, each call points at the method it reaches when the source declares enough to
tell: typed properties, parameters and returns, `new`, `app(X::class)`, Eloquent
relations and casts, enums, `instanceof`. Nothing needs to be installed for that.
`greda_trace` lists such callers with file, line and code. Calls on an object whose
class is not declared come separately, as `possible`.

Every edge says how it is known: `syntactic` (matched by name), `typed` (declared
types in the source), `facade` (Laravel
wiring), `lsp` (a language server or SCIP), `runtime` (seen in a trace). Name matches
can be wrong, above all for common method names. Ask for `min_provenance` when it
matters.

### Mac app

`macos/scripts/build-app.sh` builds `dist/Greda.app` with the engine inside it
(macOS 14+, Xcode command line tools).

A released copy updates itself: every four hours it asks GitHub for `appcast.xml`, and it
installs a newer version when you quit. It sends nothing about you or your code. Turn both
off with *Greda → Update Automatically*, or look at once with *Check for Updates…*. A copy
you build yourself does not update. How to release one: [macos/README.md](macos/README.md#release-an-app-update).

### Building with `ort`

Prebuilt ONNX Runtime exists for Apple Silicon, Windows x64/arm64, and Linux
x64/arm64 with glibc 2.38 or newer (Debian 12 is older). Elsewhere, build without it.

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
  [0007 Compute shim & UI](docs/adr/0007-compute-shim-and-ui-topology.md) ·
  [all](docs/adr)

## Workspace

| Crate | Role |
|---|---|
| `greda-core` | parse · graph · query · embed · index · watch · layout |
| `greda-semantics` | language server, Laravel and SCIP resolution |
| `greda-mcp` | MCP server (`rmcp`) — 6 tools, resources, prompts |
| `greda-cli` | `greda` binary — daemon + `index` / `search` / `trace` |
| `greda-bench` | benchmark harness + **executable stage gates** (lane F) |
| `greda-wasm` | the layout code as WASM, for `web/` |

`greda-ui-macos/` is the Mac app; `macos/` holds Spotlight, Shortcuts and Quick Look.

## Develop

```sh
cargo clippy --workspace --all-targets -- -D warnings   # the floor
cargo fmt --check
cargo test --workspace
cargo run -p greda-bench -- gate S0                       # stage exit gate
```

Gates are code, not judgement: a stage closes only when
`cargo run -p greda-bench -- gate S<n>` exits 0. S1–S8 score recorded measurements
in `bench/results/`; they do not repeat them. S9 scores the files of the
0.1.2 release. See [the build plan](docs/plans/build-plan.md).

## License

MIT.
