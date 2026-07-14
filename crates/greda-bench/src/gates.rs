//! Stage-gate checks. Each gate is a set of pass/fail assertions run against
//! real artefacts (the schema, a built graph, a corpus result), never a
//! subjective assessment.

use std::process::ExitCode;

use greda_core::embed::Encoder;
use greda_core::graph::Store;
use greda_core::layout::Layout;
use greda_core::parse::Extractor;
use greda_core::query::QueryEngine;
use greda_core::schema;
use greda_core::semantics::Resolver;

/// A single named assertion within a gate.
struct Check {
    name: &'static str,
    passed: bool,
    detail: String,
}

fn check(name: &'static str, passed: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        passed,
        detail: detail.into(),
    }
}

/// Dispatch to the requested stage gate.
pub fn run(stage: &str) -> ExitCode {
    let checks = match stage.to_ascii_uppercase().as_str() {
        "S0" => gate_s0(),
        "S1" | "S2" | "S3" | "S4" | "S5" | "S6" | "S7" | "S8" | "S9" => {
            return pending(stage);
        }
        other => {
            eprintln!("unknown stage `{other}` (expected S0..S9)");
            return ExitCode::from(2);
        }
    };
    report(stage, &checks)
}

fn report(stage: &str, checks: &[Check]) -> ExitCode {
    let mut all = true;
    println!("gate {stage}:");
    for c in checks {
        let mark = if c.passed { "PASS" } else { "FAIL" };
        println!("  [{mark}] {} — {}", c.name, c.detail);
        all &= c.passed;
    }
    if all {
        println!("gate {stage}: PASS ({} checks)", checks.len());
        ExitCode::SUCCESS
    } else {
        println!("gate {stage}: FAIL");
        ExitCode::FAILURE
    }
}

fn pending(stage: &str) -> ExitCode {
    println!("gate {stage}: PENDING — not yet implemented (owned by its lane)");
    // A gate that is not implemented is not green.
    ExitCode::FAILURE
}

/// S0 gate — the foundation is real:
///   1. schema applies to the current version;
///   2. `edges.provenance` and `edges.confidence` are present (load-bearing);
///   3. `nodes.content_hash` is present;
///   4. the five core traits exist and are object-safe.
fn gate_s0() -> Vec<Check> {
    let mut checks = Vec::new();

    match Store::open_in_memory() {
        Ok(store) => {
            let ver = store.schema_version().unwrap_or(-1);
            checks.push(check(
                "schema-version",
                ver == schema::SCHEMA_VERSION,
                format!("applied v{ver}, expected v{}", schema::SCHEMA_VERSION),
            ));

            let edge_cols = table_columns(&store, "edges");
            checks.push(check(
                "edges.provenance",
                edge_cols.iter().any(|c| c == "provenance"),
                "provenance column present",
            ));
            checks.push(check(
                "edges.confidence",
                edge_cols.iter().any(|c| c == "confidence"),
                "confidence column present",
            ));

            let node_cols = table_columns(&store, "nodes");
            checks.push(check(
                "nodes.content_hash",
                node_cols.iter().any(|c| c == "content_hash"),
                "content_hash column present",
            ));
        }
        Err(e) => {
            checks.push(check("schema-open", false, format!("open failed: {e}")));
        }
    }

    checks.push(check(
        "core-traits",
        core_traits_present(),
        "Extractor, Resolver, Encoder, QueryEngine, Layout are object-safe",
    ));

    checks
}

fn table_columns(store: &Store, table: &str) -> Vec<String> {
    let sql = format!("SELECT name FROM pragma_table_info('{table}')");
    let Ok(mut stmt) = store.conn().prepare(&sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.filter_map(std::result::Result::ok).collect()
}

/// Proves the trait contracts exist and are object-safe by binding each
/// placeholder implementor as a trait object. Compile-time by construction; the
/// runtime body only needs to reference them.
fn core_traits_present() -> bool {
    use greda_core::embed::UnimplementedEncoder;
    use greda_core::layout::UnimplementedLayout;
    use greda_core::parse::UnimplementedExtractor;
    use greda_core::query::UnimplementedQueryEngine;
    use greda_core::semantics::UnimplementedResolver;

    let _e: &dyn Extractor = &UnimplementedExtractor;
    let _r: &dyn Resolver = &UnimplementedResolver;
    let _n: &dyn Encoder = &UnimplementedEncoder;
    let _q: &dyn QueryEngine = &UnimplementedQueryEngine;
    let _l: &dyn Layout = &UnimplementedLayout;
    true
}
