//! `greda-bench` — lane F, the referee.
//!
//! Home of the **executable stage gates**. A gate is a test that fails until the
//! stage's work is done; a stage may not be declared complete on judgement.
//! `cargo run -p greda-bench -- gate S0` must exit 0 for S0 to close.
//!
//! Gates for S1–S9 are owned by their lanes and are wired here as they land.
//! Until then they report `pending` and exit non-zero — which is correct: an
//! unimplemented gate must not be green.

use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod gates;

#[derive(Parser)]
#[command(
    name = "greda-bench",
    about = "Greda benchmark harness and stage-gate runner"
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
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Gate { stage } => gates::run(&stage),
    }
}
