//! `greda` — CLI + daemon entrypoint (lane C).
//!
//! Command surface: `index` / `search` / `trace` (data-plane; dispatch to the
//! engine lanes), `serve` (start the MCP daemon over stdio or loopback HTTP),
//! and `connect` (ADR-0006 agent configuration — never writes without a flag).

mod connect;
mod emit_s4;
mod index_cmd;
mod retrieval;

use clap::{Parser, Subcommand};
use serde_json::json;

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
        /// Pass depth: `full` (default, whole parse+extract pipeline) or `fast`.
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
    /// Trace call chains / blast radius for a symbol.
    Trace {
        /// Fully-qualified symbol name.
        symbol: String,
        /// Project name.
        #[arg(long)]
        project: Option<String>,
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
    },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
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
        } => {
            let mode = index_cmd::Mode::parse(&mode)?;
            index_cmd::run(&path, mode, project, emit, embed)
        }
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
        Cmd::Trace { symbol, project } => pending(
            "trace",
            json!({ "symbol": symbol, "project": project }),
            "B/D (query/semantics)",
        ),
        Cmd::EmitS4 => emit_s4::run(),
        Cmd::Serve { http } => serve(http),
        Cmd::Connect {
            agent,
            print,
            write,
        } => {
            if print && write {
                anyhow::bail!("choose one of --print or --write, not both");
            }
            if write {
                connect::write(&agent)
            } else if print {
                connect::print(&agent)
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

/// Honest data-plane placeholder: the command surface exists and validates its
/// arguments; the engine lane that produces results has not landed yet. Emits a
/// structured `pending` record to stdout (exit 0 — recognised, not an error).
fn pending(cmd: &str, args: serde_json::Value, lane: &str) -> anyhow::Result<()> {
    let record = json!({ "command": cmd, "status": "pending", "lane": lane, "args": args });
    println!("{}", serde_json::to_string_pretty(&record)?);
    eprintln!("greda {cmd}: pending — backing engine lands with lane {lane}");
    Ok(())
}
