//! `greda` — CLI + daemon entrypoint (lane C).
//!
//! Command surface: `index` / `search` / `trace` (data-plane; dispatch to the
//! engine lanes), `serve` (start the MCP daemon over stdio or loopback HTTP),
//! and `connect` (ADR-0006 agent configuration — never writes without a flag).

mod artefact_cmd;
mod blast_cmd;
mod connect;
mod emit_s4;
mod index_cmd;
mod module_cmd;
mod resolve_cmd;
mod retrieval;
mod routes_cmd;
mod service_cmd;
mod symbol_info_cmd;
mod ui_export;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "greda", version, about = "Greda — code intelligence engine")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Index a repository into the graph.
    Index {
        /// Path to the repository root.
        path: String,
        /// `full` (default) also works out which class each PHP call reaches; `fast`
        /// records calls by method name only.
        #[arg(long, default_value = "full")]
        mode: String,
        /// Project name (default: the repo directory name).
        #[arg(long)]
        project: Option<String>,
        /// Also write the run stats JSON to this path (bench harness / scoring).
        #[arg(long)]
        emit: Option<String>,
        /// Build the retrieval index too: BM25 always, plus symbol embeddings when
        /// GREDA_MODEL / GREDA_TOKENIZER are set (needs `--features ort`).
        #[arg(long)]
        embed: bool,
        /// Re-parse and re-index exactly this one repo-relative file against the
        /// EXISTING project db, instead of a full reindex (build-plan S6: the
        /// O(1) byte-range incremental path). `path` is still the repo root.
        #[arg(long)]
        incremental: Option<String>,
        /// After indexing, drive intelephense over every PHP call site to promote
        /// syntactic `CALLS` edges to class-resolved `lsp` edges (precise
        /// trace/blast-radius). Opt-in + slow — one LSP request per call site.
        #[arg(long)]
        resolve: bool,
        /// Kept for old scripts: `--mode full` does this now.
        #[arg(long, hide = true)]
        framework: bool,
        /// Add the calls from a SCIP index of this repository (`scip-php`,
        /// `scip-typescript`, …) as `lsp` edges. They are trusted as type-exact, so
        /// use an index you generated, not one that came with the repository.
        #[arg(long, value_name = "INDEX.SCIP")]
        scip: Option<PathBuf>,
    },
    /// Export the project graph to a zstd-compressed team artefact
    /// (`.greda/graph.db.zst` by default) — index-stripped, `VACUUM INTO`.
    Export {
        /// Path to the repository root.
        repo: String,
        /// Project name (default: the repo directory name).
        #[arg(long)]
        project: Option<String>,
        /// Output artefact path (default: `<repo>/.greda/graph.db.zst`).
        #[arg(long)]
        out: Option<String>,
        /// zstd compression level (build-plan S6: 9 for an explicit export, 3
        /// for the watcher's background refresh).
        #[arg(long, default_value_t = greda_core::artefact::EXPORT_LEVEL)]
        level: i32,
    },
    /// Bootstrap the project db from a committed team artefact instead of a
    /// full reindex (build-plan S6: fresh clone + artefact present → < 5 s).
    Import {
        /// Path to the repository root.
        repo: String,
        /// Project name (default: the repo directory name).
        #[arg(long)]
        project: Option<String>,
        /// Input artefact path (default: `<repo>/.greda/graph.db.zst`).
        #[arg(long)]
        artefact: Option<String>,
    },
    /// `blast_radius`: git diff (working tree vs HEAD) → changed symbols →
    /// inbound CALLS intersected with TESTS (build-plan S6, the FleetQ
    /// approval-gate primitive).
    #[command(name = "blast-radius")]
    BlastRadius {
        /// Path to the repository root (must be a git checkout).
        repo: String,
        /// Project name (default: the repo directory name).
        #[arg(long)]
        project: Option<String>,
        /// Emit the terse `{changed, summary}` contract shape instead of the
        /// default verbose report (FleetQ approval-gate consumers).
        #[arg(long)]
        json: bool,
    },
    /// Search the graph. `--mode rrf` (default) fuses BM25 + vector + graph
    /// proximity; `bm25` and `vector` are the ablation floors.
    Search {
        /// Query string.
        query: String,
        /// Project name to search within (with --repo, locates <repo>/.greda/<project>.db).
        #[arg(long)]
        project: Option<String>,
        /// Repository root (to locate the project db). Defaults to the cwd.
        #[arg(long)]
        repo: Option<String>,
        /// Explicit db path (overrides --project/--repo).
        #[arg(long)]
        db: Option<String>,
        /// Signal mode: rrf (default) | bm25 | vector.
        #[arg(long, default_value = "rrf")]
        mode: String,
        /// Number of results.
        #[arg(long, default_value_t = 10)]
        k: usize,
    },
    /// Trace call chains: `--mode callers` (what calls this symbol, default) or
    /// `--mode callees` (what this symbol calls). Prints a JSON array of hits.
    Trace {
        /// Symbol name — a full qname (`App\Svc\X::run`) or a bare method name.
        symbol: String,
        /// `callers` (default) or `callees`.
        #[arg(long, default_value = "callers")]
        mode: String,
        /// Project name (with --repo, locates `<repo>/.greda/<project>.db`).
        #[arg(long)]
        project: Option<String>,
        /// Repository root (default: current dir) — used to locate the db.
        #[arg(long)]
        repo: Option<String>,
        /// Explicit db path (overrides --project/--repo).
        #[arg(long)]
        db: Option<String>,
    },
    /// Explain a symbol: its callers and callees in one view, with the provenance
    /// tag (`[lsp]` / `[syntactic]` / …) on every connection — what's resolved vs
    /// guessed. (The `explain` primitive, borrowed from Graphify.)
    Explain {
        /// Symbol name — a full qname or a bare method name.
        symbol: String,
        /// Project name (with --repo, locates `<repo>/.greda/<project>.db`).
        #[arg(long)]
        project: Option<String>,
        /// Repository root (default: current dir) — used to locate the db.
        #[arg(long)]
        repo: Option<String>,
        /// Explicit db path (overrides --project/--repo).
        #[arg(long)]
        db: Option<String>,
        /// Emit JSON instead of the human-readable tree.
        #[arg(long)]
        json: bool,
    },
    /// Resolve one symbol's neighbourhood with the language server, on demand —
    /// promote its bare-name `CALLS` edges to class-resolved `lsp` edges and drop
    /// the superseded guesses, so `explain` / `trace` / the app show the
    /// type-exact callers of *this* symbol, not every bare-name collision.
    /// Seconds, not the whole-repo minutes of `index --resolve` (docs/ux-design.md).
    Resolve {
        /// Symbol name — a full qname or a bare method name.
        symbol: String,
        /// Project name (with --repo, locates `<repo>/.greda/<project>.db`).
        #[arg(long)]
        project: Option<String>,
        /// Repository root (default: current dir) — the PHP the resolver reads.
        #[arg(long)]
        repo: Option<String>,
        /// Explicit db path (overrides --project/--repo).
        #[arg(long)]
        db: Option<String>,
        /// Cap on syntactic callers verified this pass (a hub has hundreds).
        #[arg(long, default_value_t = 60)]
        max_callers: usize,
        /// Emit JSON instead of the human-readable summary.
        #[arg(long)]
        json: bool,
    },
    /// The Inspector's two git-history signals for one symbol (docs/ux-design.md):
    /// blame (last touched: who, when, which commit) and co-change partners
    /// (`FILE_CHANGES_WITH` — files that change alongside this one). Shells `git`
    /// inside `--repo` against the symbol's defining file + line range.
    #[command(name = "symbol-info")]
    SymbolInfo {
        /// Symbol name — a full qname or a bare method name.
        symbol: String,
        /// Project name (with --repo, locates `<repo>/.greda/<project>.db`).
        #[arg(long)]
        project: Option<String>,
        /// Repository root (default: current dir) — both the db location and the
        /// git checkout blame/co-change run against.
        #[arg(long)]
        repo: Option<String>,
        /// Explicit db path (overrides --project/--repo).
        #[arg(long)]
        db: Option<String>,
        /// Emit JSON instead of the human-readable summary.
        #[arg(long)]
        json: bool,
    },
    /// Start the MCP daemon (stdio by default, or loopback HTTP with `--http`).
    Serve {
        /// Serve Streamable HTTP on 127.0.0.1:7749/mcp (Bearer token from the
        /// OS keystore). Without this flag, serve MCP over stdio.
        #[arg(long)]
        http: bool,
    },
    /// Emit S4 call-edge predictions over `bench/php-callsites.jsonl` by driving
    /// the real resolver, to `bench/results/s4-callsite-eval.json` (the engine
    /// produces predictions; the referee scores them). Requires intelephense.
    #[command(name = "emit-s4")]
    EmitS4,
    /// S7 engine side: extract a real call-chain subgraph from an indexed db and
    /// compute its layout via `greda_core::layout` (the same source the web UI
    /// runs as WASM). Writes the shared subgraph fixture + native positions.
    #[command(name = "ui-export")]
    UiExport {
        /// Path to the project graph db (e.g. `<repo>/.greda/<project>.db`).
        #[arg(long)]
        db: String,
        /// Output path for the shared subgraph fixture (layout input).
        #[arg(long)]
        subgraph: String,
        /// Output path for the native layout positions.
        #[arg(long)]
        positions: String,
        /// Optional output path for the test-coverage sidecar (blast-radius rings).
        #[arg(long)]
        coverage: Option<String>,
        /// Optional output path for the module-graph ("project from above"):
        /// modules aggregated over the WHOLE db with inter-module call weights.
        #[arg(long)]
        architecture: Option<String>,
        /// Root symbol qname to centre the call chain on (default: highest-degree hub).
        #[arg(long)]
        root: Option<String>,
        /// Which node is meant if several share the name in `--root`.
        #[arg(long, requires = "root")]
        root_id: Option<i64>,
        /// Cap on nodes in the extracted subgraph (BFS from the root).
        #[arg(long, default_value_t = 500)]
        max_nodes: usize,
        /// Community-detection resolution γ (higher → more, smaller communities).
        #[arg(long, default_value_t = 1.0)]
        resolution: f64,
    },
    /// The inside of one module of the app's Overview as JSON: its folders and files, or the
    /// symbols of a file, with the links between them and those that leave it.
    Module {
        /// A module, folder or file as the graph names it, e.g. `app/Services`.
        path: String,
        /// Path to the project graph db (e.g. `<repo>/.greda/<project>.db`).
        #[arg(long)]
        db: String,
    },
    /// Statically extract Laravel routes from `<repo>/routes/**/*.php`
    /// (`Route::get|post|put|patch|delete|any|match` + `resource`/`apiResource`).
    /// Text-scan, not framework execution — routes registered dynamically are
    /// invisible here, same honesty stance as the rest of the index.
    Routes {
        /// Path to the repository root.
        repo: String,
        /// Also write the JSON to this path (the macOS UI's routes fixture).
        #[arg(long)]
        out: Option<String>,
    },
    /// Install / uninstall the background `greda serve` daemon as an OS service
    /// (launchd on macOS, systemd --user on Linux) — the no-terminal story.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Print (or, with --write, apply) the MCP config for a coding agent.
    Connect {
        /// Agent name, e.g. `claude-code`.
        agent: String,
        /// Print the exact JSON to stdout and write nothing.
        #[arg(long)]
        print: bool,
        /// Print a diff, then write the merged config file.
        #[arg(long)]
        write: bool,
        /// With --print: emit `{path, exists, proposed, current, diff}` instead
        /// of the raw merged JSON — machine-readable, still writes nothing.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Register + start the daemon so it runs on login (no terminal needed after).
    Install {
        /// Serve loopback HTTP (127.0.0.1:7749) instead of stdio.
        #[arg(long)]
        http: bool,
    },
    /// Stop + deregister the daemon.
    Uninstall,
    /// Print whether the service is installed and running.
    Status,
}

fn main() -> anyhow::Result<()> {
    // Logs go to STDERR, never stdout: stdout carries the data plane — the
    // `serve` stdio MCP JSON-RPC stream, and the JSON that `search` / `trace` /
    // `resolve --json` / `ui-export` print. A log line on stdout corrupts all of
    // those (an MCP client sees non-JSON-RPC framing).
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Index {
            path,
            mode,
            project,
            emit,
            embed,
            incremental,
            resolve,
            framework,
            scip,
        } => {
            let mode = index_cmd::Mode::parse(&mode)?;
            if scip.is_some() && incremental.is_some() {
                anyhow::bail!("--scip needs a full index, not --incremental");
            }
            let db = index_cmd::run(
                &path,
                mode,
                project,
                emit,
                embed,
                incremental,
                framework,
                scip,
            )?;
            if resolve {
                resolve_cmd::run(std::path::Path::new(&path), &db)?;
            }
            Ok(())
        }
        Cmd::Export {
            repo,
            project,
            out,
            level,
        } => artefact_cmd::export(&repo, project, out, level),
        Cmd::Import {
            repo,
            project,
            artefact,
        } => artefact_cmd::import(&repo, project, artefact),
        Cmd::BlastRadius {
            repo,
            project,
            json,
        } => blast_cmd::run(&repo, project, json),
        Cmd::Search {
            query,
            project,
            repo,
            db,
            mode,
            k,
        } => {
            let db = retrieval::db_path(db, project, repo)?;
            retrieval::run_search(&db, &query, &mode, k)
        }
        Cmd::Trace {
            symbol,
            mode,
            project,
            repo,
            db,
        } => {
            let root = repo.clone();
            let db = retrieval::db_path(db, project, repo)?;
            retrieval::run_trace(&db, root.as_deref(), &symbol, &mode)
        }
        Cmd::Explain {
            symbol,
            project,
            repo,
            db,
            json,
        } => {
            let root = repo.clone();
            let db = retrieval::db_path(db, project, repo)?;
            retrieval::run_explain(&db, root.as_deref(), &symbol, json)
        }
        Cmd::Resolve {
            symbol,
            project,
            repo,
            db,
            max_callers,
            json,
        } => {
            let db = retrieval::db_path(db, project, repo.clone())?;
            let root = repo.unwrap_or_else(|| ".".to_string());
            let result =
                resolve_cmd::run_scoped(std::path::Path::new(&root), &db, &symbol, max_callers)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                resolve_cmd::print_scoped(&result);
            }
            Ok(())
        }
        Cmd::SymbolInfo {
            symbol,
            project,
            repo,
            db,
            json,
        } => {
            let db_path = retrieval::db_path(db, project, repo.clone())?;
            let root = repo.unwrap_or_else(|| ".".to_string());
            symbol_info_cmd::run(&db_path, std::path::Path::new(&root), &symbol, json)
        }
        Cmd::UiExport {
            db,
            subgraph,
            positions,
            coverage,
            architecture,
            root,
            root_id,
            max_nodes,
            resolution,
        } => ui_export::run(
            &db,
            &subgraph,
            &positions,
            coverage,
            architecture,
            root,
            root_id,
            max_nodes,
            resolution,
        ),
        Cmd::Module { path, db } => module_cmd::run(&db, &path),
        Cmd::Routes { repo, out } => routes_cmd::run(&repo, out),
        Cmd::EmitS4 => emit_s4::run(),
        Cmd::Serve { http } => serve(http),
        Cmd::Service { action } => match action {
            ServiceAction::Install { http } => service_cmd::install(http),
            ServiceAction::Uninstall => service_cmd::uninstall(),
            ServiceAction::Status => service_cmd::status(),
        },
        Cmd::Connect {
            agent,
            print,
            write,
            json,
        } => {
            if print && write {
                anyhow::bail!("choose one of --print or --write, not both");
            }
            if json && !print {
                anyhow::bail!("--json only applies with --print");
            }
            if write {
                connect::write(&agent)
            } else if print {
                if json {
                    connect::print_json(&agent)
                } else {
                    connect::print(&agent)
                }
            } else {
                anyhow::bail!(
                    "specify --print (dump JSON, write nothing) or --write (apply after a diff)"
                );
            }
        }
    }
}

/// Start the daemon on the chosen transport.
fn serve(http: bool) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        if http {
            let token = greda_mcp::transport::serve_http().await?;
            tracing::info!(
                "greda daemon on http://{}{} (Bearer token in OS keystore, len {})",
                greda_mcp::transport::HTTP_ADDR,
                greda_mcp::transport::HTTP_PATH,
                token.len()
            );
            Ok::<(), anyhow::Error>(())
        } else {
            greda_mcp::transport::serve_stdio().await?;
            Ok(())
        }
    })
}
