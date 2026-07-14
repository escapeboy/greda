//! `greda-bench` — lane F, the referee.
//!
//! Home of the **executable stage gates** and the benchmark harnesses. A gate is
//! a test that fails until the stage's work is done; a stage may not be declared
//! complete on judgement. `cargo run -p greda-bench -- gate S0` must exit 0 for
//! S0 to close.
//!
//! Gates for S1–S9 evaluate the lanes' measured results against thresholds
//! quoted from the design docs. Where a lane's measurement does not exist yet the
//! check reports PENDING and the gate is non-green — correct, never faked.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};

mod corpus;
mod dataset;
mod gates;
mod harness;
mod measure;
mod metrics;
mod results;
mod rss;
mod tokens;

#[derive(Parser)]
#[command(
    name = "greda-bench",
    about = "Greda benchmark harness and stage-gate runner (lane F, the referee)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a stage exit gate, e.g. `gate S0`. Exits 0 only if every check passes.
    Gate {
        /// Stage identifier: S0, S1, … S9.
        stage: String,
    },
    /// Fetch and pin the public benchmark corpora (benchmark-corpus.md).
    Corpus {
        #[command(subcommand)]
        cmd: CorpusCmd,
    },
    /// Run the real engine and emit a stage's measurement artefacts to
    /// `bench/results/` for the referee to score, e.g. `measure s2`.
    Measure {
        /// Measurement target: s2, s3, or all.
        target: String,
    },
    /// Token-efficiency methodology: whole-session cost, tool-definition tax
    /// included, Greda (6 tools) vs upstream (14) — benchmark-corpus.md §3.
    Tokens {
        /// Agent turns in the session (tool defs are paid on every one).
        #[arg(long, default_value_t = 20)]
        requests: u32,
        /// Average tokens per tool definition (mcp-surface.md: upstream's 14
        /// tools cost ~3.4k → ~240/tool).
        #[arg(long, default_value_t = 240)]
        per_tool: usize,
    },
}

#[derive(Subcommand)]
enum CorpusCmd {
    /// Clone into `$GREDA_CORPORA` and record the commit SHA in bench/corpora.lock.
    ///
    /// With no name, fetches every non-huge corpus. Naming a corpus fetches just
    /// that one (and is the only way to fetch the huge linux / TypeScript repos).
    Fetch {
        /// Corpus name (`laravel/framework`, `django`, …). Omit to fetch all
        /// non-huge corpora.
        name: Option<String>,
    },
    /// List the registry and each corpus's pinned SHA (if any).
    List,
}

/// Location of `bench/corpora.lock`, anchored to the crate at compile time.
fn lock_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bench/corpora.lock")
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Gate { stage } => gates::run(&stage),
        Cmd::Corpus { cmd } => run_corpus(cmd),
        Cmd::Tokens { requests, per_tool } => run_tokens(requests, per_tool),
        Cmd::Measure { target } => match measure::run(&target) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("measure {target}: {e:#}");
                ExitCode::FAILURE
            }
        },
    }
}

/// Demonstrate the token-efficiency methodology (benchmark-corpus.md §3): the
/// tool-definition tax is paid on *every* request, and upstream's headline
/// omits it. Also replicates the structural-vs-grep query comparison.
fn run_tokens(requests: u32, per_tool: usize) -> ExitCode {
    // A representative structural answer vs the file-by-file grep it replaces
    // (benchmark-corpus.md §3: ~3.4k vs ~412k tokens).
    let structural_sample = "greda_trace blast_radius OrderService::recalculate → 3 symbols, \
        2 covered by 6 tests, 14 inbound call sites";
    let structural_query_tokens = tokens::estimate_tokens(structural_sample).max(1) * 5;

    let greda = tokens::SessionCost {
        tool_def_tokens: tokens::GREDA_TOOLS as usize * per_tool,
        requests,
        payload_tokens: structural_query_tokens,
    };
    let upstream = tokens::SessionCost {
        tool_def_tokens: tokens::UPSTREAM_TOOLS as usize * per_tool,
        requests,
        payload_tokens: structural_query_tokens,
    };

    println!("token-efficiency methodology (benchmark-corpus.md §3)");
    println!("  session: {requests} requests, {per_tool} tokens/tool definition");
    println!(
        "  greda    ({} tools): tool tax {:>7}  total {:>7}",
        tokens::GREDA_TOOLS,
        greda.tool_tax(),
        greda.total()
    );
    println!(
        "  upstream ({} tools): tool tax {:>7}  total {:>7}",
        tokens::UPSTREAM_TOOLS,
        upstream.tool_tax(),
        upstream.total()
    );
    let saved = tokens::reduction_ratio(upstream.total(), greda.total());
    println!(
        "  whole-session reduction vs upstream: {:.1}%",
        saved * 100.0
    );

    // The upstream structural-vs-grep headline, replicated.
    let grep = tokens::reduction_ratio(412_000, 3_400);
    println!(
        "  (structural vs file-by-file grep, upstream's own axis: {:.1}%)",
        grep * 100.0
    );
    ExitCode::SUCCESS
}

fn run_corpus(cmd: CorpusCmd) -> ExitCode {
    match cmd {
        CorpusCmd::List => {
            let lock = corpus::Lock::load(&lock_path()).unwrap_or_default();
            let shas = lock.shas();
            println!("corpora root: {}", corpus::corpora_root().display());
            for c in corpus::REGISTRY {
                let pinned = shas
                    .get(c.name)
                    .map(|s| format!("@{}", &s[..s.len().min(9)]))
                    .unwrap_or_else(|| "(unpinned)".to_string());
                let tag = if c.huge { " [huge]" } else { "" };
                println!("  {:<26} {}{}", c.name, pinned, tag);
            }
            ExitCode::SUCCESS
        }
        CorpusCmd::Fetch { name } => fetch(name),
    }
}

fn fetch(name: Option<String>) -> ExitCode {
    let root = corpus::corpora_root();
    let mut lock = match corpus::Lock::load(&lock_path()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("reading lock: {e}");
            return ExitCode::FAILURE;
        }
    };

    let targets: Vec<&corpus::Corpus> = match &name {
        Some(n) => match corpus::resolve(n) {
            Some(c) => vec![c],
            None => {
                eprintln!("unknown corpus `{n}`. Try `greda-bench corpus list`.");
                return ExitCode::from(2);
            }
        },
        // Bare fetch → every non-huge corpus (huge ones only when named).
        None => corpus::REGISTRY.iter().filter(|c| !c.huge).collect(),
    };

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut failed = false;
    for c in targets {
        print!("fetching {} … ", c.name);
        match corpus::fetch(c, &root) {
            Ok(sha) => {
                println!("{}", &sha[..sha.len().min(9)]);
                lock.upsert(corpus::LockEntry {
                    name: c.name.to_string(),
                    url: c.url.to_string(),
                    sha,
                    fetched_at_unix: now,
                });
            }
            Err(e) => {
                println!("FAILED: {e}");
                failed = true;
            }
        }
    }

    if let Err(e) = lock.save(&lock_path()) {
        eprintln!("writing lock: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "pinned {} corpora in {}",
        lock.corpora.len(),
        lock_path().display()
    );

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
