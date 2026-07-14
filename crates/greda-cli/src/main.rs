//! `greda` — CLI + daemon entrypoint (lane C).
//!
//! S0 wires the command surface; subcommand bodies land with their lanes.

use clap::{Parser, Subcommand};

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
    },
    /// Search the graph (fusion by default).
    Search {
        /// Query string.
        query: String,
    },
    /// Trace call chains / blast radius for a symbol.
    Trace {
        /// Fully-qualified symbol name.
        symbol: String,
    },
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Index { path } => not_yet("index", &path),
        Cmd::Search { query } => not_yet("search", &query),
        Cmd::Trace { symbol } => not_yet("trace", &symbol),
    }
}

fn not_yet(cmd: &str, arg: &str) {
    // Honest placeholder — the command surface exists; behaviour lands per lane.
    eprintln!("greda {cmd}: not yet implemented (arg: {arg})");
    std::process::exit(1);
}
