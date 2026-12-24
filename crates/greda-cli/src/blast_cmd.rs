//! `greda blast-radius` — build-plan S6, the FleetQ approval-gate primitive.

use std::path::PathBuf;

use anyhow::{Context, Result};
use greda_core::blast;
use greda_core::graph::Store;
use greda_core::model::Provenance;
use greda_core::registry;
use greda_semantics::framework;
use serde_json::json;

/// `greda blast-radius <repo> [--project name] [--json]` — git diff (working
/// tree vs `HEAD`) → changed symbols → inbound `CALLS` intersected with
/// `TESTS`. `--json` swaps the default verbose report for the terse
/// `{changed, summary}` contract shape FleetQ's approval gate consumes.
pub fn run(repo: &str, project: Option<String>, json_out: bool) -> Result<()> {
    let root = PathBuf::from(repo)
        .canonicalize()
        .with_context(|| format!("resolve repo root {repo}"))?;
    let name = project.unwrap_or_else(|| registry::default_name(&root));
    let db_path = registry::checked_db_path(&root, &name)?;
    if !db_path.exists() {
        anyhow::bail!(
            "{} does not exist — run `greda index` first",
            db_path.display()
        );
    }

    let mut store = Store::open(&db_path)?;
    let report = framework::blast_radius(&root, &mut store, None, Provenance::Heuristic)?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&contract_json(&report))?);
        eprintln!("{}", report.sentence);
        return Ok(());
    }

    let record = json!({
        "command": "blast-radius",
        "project": name,
        "changed_symbols": report.changed_symbols.iter().map(|s| json!({
            "qname": s.qname,
            "file": s.file,
            "inbound_calls": s.inbound_calls,
            "possible_calls": s.possible_calls,
            "template_uses": s.template_uses,
            "covering_tests": s.covering_tests,
            "possible_tests": s.possible_tests,
        })).collect::<Vec<_>>(),
        "removed": report.removed,
        "sentence": report.sentence,
    });
    println!("{}", serde_json::to_string_pretty(&record)?);
    eprintln!("{}", report.sentence);
    Ok(())
}

/// The `--json` contract shape: `{ changed: [{qname,file,covered,inbound}],
/// summary: {changed,covered,uncovered} }` — terser than the default report,
/// built for a pipeline (FleetQ's approval gate) rather than a human reading
/// `sentence`.
fn contract_json(report: &blast::BlastRadius) -> serde_json::Value {
    let changed: Vec<_> = report
        .changed_symbols
        .iter()
        .map(|s| {
            json!({
                "qname": s.qname,
                "file": s.file,
                "covered": s.is_covered(),
                "inbound": s.inbound_calls,
            })
        })
        .collect();
    let covered = report
        .changed_symbols
        .iter()
        .filter(|s| s.is_covered())
        .count();
    let total = report.changed_symbols.len();
    json!({
        "changed": changed,
        "summary": {
            "changed": total,
            "covered": covered,
            "uncovered": total - covered,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use greda_core::blast::{BlastRadius, SymbolImpact};

    #[test]
    fn contract_json_matches_wire_shape() {
        let report = BlastRadius {
            changed_symbols: vec![
                SymbolImpact {
                    qname: "App\\Foo::covered".into(),
                    file: "app/Foo.php".into(),
                    inbound_calls: 6,
                    covering_tests: vec!["Tests\\FooTest::test_it".into()],
                    ..Default::default()
                },
                SymbolImpact {
                    qname: "App\\Foo::uncovered".into(),
                    file: "app/Foo.php".into(),
                    inbound_calls: 14,
                    covering_tests: vec![],
                    ..Default::default()
                },
            ],
            removed: vec![],
            sentence: "irrelevant for this test".into(),
        };
        let out = contract_json(&report);
        assert_eq!(
            out["changed"],
            json!([
                {"qname": "App\\Foo::covered", "file": "app/Foo.php", "covered": true, "inbound": 6},
                {"qname": "App\\Foo::uncovered", "file": "app/Foo.php", "covered": false, "inbound": 14},
            ])
        );
        assert_eq!(
            out["summary"],
            json!({"changed": 2, "covered": 1, "uncovered": 1})
        );
    }
}
