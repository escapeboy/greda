//! Integration tests over the `greda-bench` binary itself: the S0 gate must
//! stay green (exit 0), and an unknown stage must be a usage error.

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_greda-bench"))
        .args(args)
        .output()
        .expect("run greda-bench")
}

#[test]
fn gate_s0_exits_zero() {
    let out = run(&["gate", "S0"]);
    assert!(
        out.status.success(),
        "gate S0 must exit 0; stdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn unknown_stage_is_usage_error() {
    let out = run(&["gate", "S42"]);
    // Exit code 2 = unknown stage (distinct from a failing gate's 1).
    assert_eq!(out.status.code(), Some(2));
}
