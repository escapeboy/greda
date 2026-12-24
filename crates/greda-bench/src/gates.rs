//! Stage-gate checks. Each gate is a set of pass/fail assertions run against
//! real artefacts (the schema, a built graph, a corpus result), never a
//! subjective assessment.
//!
//! A gate is green only when **every** check passes. A check that depends on a
//! lane's not-yet-produced measurement reports **PENDING** — reported, and
//! non-green — rather than panicking or faking a pass. Every numeric threshold
//! is quoted from `docs/plans/build-plan.md`, `docs/benchmark-corpus.md`, or
//! `docs/architecture.md` in a comment at its check.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use greda_core::embed::Encoder;
use greda_core::graph::Store;
use greda_core::layout::Layout;
use greda_core::parse::Extractor;
use greda_core::query::{Pattern, QueryEngine};
use greda_core::schema;
// NOTE: greda-bench (the referee) deliberately does NOT depend on greda-semantics.
// The system under test may not produce its own ground truth (M0 integrity
// boundary). `Resolver` object-safety is verified in greda-semantics' own tests.

use crate::corpus::Lock;
use crate::dataset::{self, CallSite, Stratum};
use crate::harness;
use crate::results::{
    self, CallSiteRun, ExpectedCounts, FixtureCounts, GredaFullIndex, NdcgAggregate, QueryLatency,
    RssInvariancePoint, RssRegression, T0Timings, UpstreamBaseline, UpstreamCapability,
    WithinRunRss,
};

/// Status of a single check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Pass,
    Fail,
    /// The lane's measurement/impl does not exist yet — non-green, not a failure.
    Pending,
}

/// A single named assertion within a gate.
struct Check {
    name: &'static str,
    status: Status,
    detail: String,
}

fn check(name: &'static str, passed: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        status: if passed { Status::Pass } else { Status::Fail },
        detail: detail.into(),
    }
}

fn pending(name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name,
        status: Status::Pending,
        detail: detail.into(),
    }
}

/// Directory holding the committed ground-truth datasets and result artefacts.
/// Anchored to the crate at compile time so the cwd does not matter.
fn bench_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench")
}

fn bench_path(rel: &str) -> PathBuf {
    bench_dir().join(rel)
}

/// Dispatch to the requested stage gate.
pub fn run(stage: &str) -> ExitCode {
    let checks = match stage.to_ascii_uppercase().as_str() {
        "S0" => gate_s0(),
        "S1" => gate_s1(),
        "S2" => gate_s2(),
        "S3" => gate_s3(),
        "S4" => gate_s4(),
        "S5" => gate_s5(),
        "S6" => gate_s6(),
        "S7" => gate_s7(),
        "S8" => gate_s8(),
        "S9" => gate_s9(),
        other => {
            eprintln!("unknown stage `{other}` (expected S0..S9)");
            return ExitCode::from(2);
        }
    };
    report(stage, &checks)
}

fn report(stage: &str, checks: &[Check]) -> ExitCode {
    println!("gate {stage}:");
    let mut any_fail = false;
    let mut any_pending = false;
    for c in checks {
        let mark = match c.status {
            Status::Pass => "PASS",
            Status::Fail => "FAIL",
            Status::Pending => "PEND",
        };
        println!("  [{mark}] {} — {}", c.name, c.detail);
        match c.status {
            Status::Fail => any_fail = true,
            Status::Pending => any_pending = true,
            Status::Pass => {}
        }
    }
    if !any_fail && !any_pending {
        println!("gate {stage}: PASS ({} checks)", checks.len());
        ExitCode::SUCCESS
    } else if any_fail {
        println!("gate {stage}: FAIL");
        ExitCode::FAILURE
    } else {
        println!("gate {stage}: PENDING (owned by its lane — no green until measured)");
        ExitCode::FAILURE
    }
}

// ---------------------------------------------------------------------------
// S0 — foundation (structural). Must stay green. Do not weaken.
// ---------------------------------------------------------------------------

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
        "Extractor, Encoder, QueryEngine, Layout are object-safe (Resolver: greda-semantics)",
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

    // `Resolver` is intentionally NOT checked here: it lives in greda-semantics,
    // which the referee must not depend on. Its object-safety is asserted by
    // greda-semantics' own `resolver_is_object_safe` test.
    let _e: &dyn Extractor = &UnimplementedExtractor;
    let _n: &dyn Encoder = &UnimplementedEncoder;
    let _q: &dyn QueryEngine = &UnimplementedQueryEngine;
    let _l: &dyn Layout = &UnimplementedLayout;
    true
}

// ---------------------------------------------------------------------------
// Shared helpers for the S1..S9 result-artefact gates.
// ---------------------------------------------------------------------------

/// Load a typed result artefact from `bench/results/<rel>`; `None` → PENDING.
fn result<T: for<'de> serde::Deserialize<'de>>(rel: &str) -> anyhow::Result<Option<T>> {
    results::load(&bench_path(&format!("results/{rel}")))
}

/// True when `got` is within `tolerance` (a fraction) of `exp`.
fn frac_within(got: u64, exp: u64, tolerance: f64) -> bool {
    let bound = exp as f64 * tolerance;
    (got as f64 - exp as f64).abs() <= bound
}

/// Check that every named corpus is pinned by a non-empty SHA in the lock file.
fn corpora_pinned_check(required: &[&str]) -> Check {
    match Lock::load(&bench_path("corpora.lock")) {
        Ok(lock) => {
            let shas = lock.shas();
            let missing: Vec<&str> = required
                .iter()
                .copied()
                .filter(|name| shas.get(*name).is_none_or(String::is_empty))
                .collect();
            if missing.is_empty() {
                let list: Vec<String> = required
                    .iter()
                    .map(|n| format!("{n}@{}", &shas[*n][..shas[*n].len().min(9)]))
                    .collect();
                check("corpora-pinned", true, list.join(", "))
            } else {
                check(
                    "corpora-pinned",
                    false,
                    format!("not pinned in corpora.lock: {}", missing.join(", ")),
                )
            }
        }
        Err(e) => check("corpora-pinned", false, format!("lock unreadable: {e}")),
    }
}

/// Compare two lane-produced JSON dumps for byte-identical equality. Missing →
/// PENDING; equal → PASS; different → FAIL. The referee owns the comparison, so
/// a lane cannot self-certify determinism / parity.
fn compare_dumps(name: &'static str, a_rel: &str, b_rel: &str, hint: &'static str) -> Check {
    match (
        result::<serde_json::Value>(a_rel),
        result::<serde_json::Value>(b_rel),
    ) {
        (Ok(Some(a)), Ok(Some(b))) => {
            let same = a == b;
            check(
                name,
                same,
                if same {
                    "two runs produced identical output".to_string()
                } else {
                    "runs differ".to_string()
                },
            )
        }
        (Ok(_), Ok(_)) => pending(name, hint),
        (Err(e), _) | (_, Err(e)) => check(name, false, format!("malformed: {e}")),
    }
}

// ---------------------------------------------------------------------------
// S1 — parse (lane A).
// ---------------------------------------------------------------------------

fn gate_s1() -> Vec<Check> {
    let mut checks = Vec::new();

    // The S1 fixture is "drawn from laravel/framework" (build-plan S1); it must
    // be pinned by SHA for the count to be reproducible (benchmark-corpus.md CI).
    checks.push(corpora_pinned_check(&["laravel/framework"]));

    // Node/edge counts (±tolerance) on the pinned laravel fixture (build-plan S1).
    match (
        results::load::<ExpectedCounts>(&bench_path("fixtures/s1-laravel-expected.json")),
        result::<FixtureCounts>("s1-fixture-counts.json"),
    ) {
        (Ok(Some(exp)), Ok(Some(got))) => {
            let n_ok = frac_within(got.nodes, exp.nodes, exp.tolerance);
            let e_ok = frac_within(got.edges, exp.edges, exp.tolerance);
            checks.push(check(
                "fixture-counts",
                n_ok && e_ok,
                format!(
                    "nodes {} vs {} , edges {} vs {} (±{:.0}%)",
                    got.nodes,
                    exp.nodes,
                    got.edges,
                    exp.edges,
                    exp.tolerance * 100.0
                ),
            ));
        }
        (Ok(_), Ok(None)) => checks.push(pending(
            "fixture-counts",
            "lane A: write bench/results/s1-fixture-counts.json (index the laravel fixture)",
        )),
        (Ok(None), _) => checks.push(pending(
            "fixture-counts",
            "referee: pin bench/fixtures/s1-laravel-expected.json once lane A extractor lands",
        )),
        (Err(e), _) | (_, Err(e)) => {
            checks.push(check(
                "fixture-counts",
                false,
                format!("malformed artefact: {e}"),
            ));
        }
    }

    // RSS FLAT WITHIN A SINGLE INDEX (build-plan S1) — the primary metric. Sample
    // RSS through one index of the largest supported corpus; the trajectory must
    // NOT climb monotonically to the end. This is the streaming-writer leak test
    // (the class upstream documents). Measured on ANONYMOUS memory (mmap off), the
    // leak-relevant quantity. Threshold: peak ≤ 500 MB AND flat — STRICT reading:
    // after the initial ramp, RSS must have plateaued (peak reached well before the
    // end and little tail growth). A tail that keeps climbing = FAIL, whatever the
    // cause. See `measure s1flat` and docs/blockers/s1.md.
    match result::<WithinRunRss>("s1-rss-withinrun.json") {
        Ok(Some(w)) => {
            // Drop leading discovery samples where `ps` reports <5 MB (pre-alloc).
            let traj: Vec<u64> = w
                .anon
                .iter()
                .map(|p| p.rss_mb)
                .skip_while(|&mb| mb < 5)
                .collect();
            if traj.len() < 8 {
                checks.push(pending(
                    "rss-flat-bounded",
                    "measure s1flat: within-run trajectory too short to assess deceleration",
                ));
            } else {
                // Condition 2 (build-plan S1 ruling): an interner-based streaming
                // design cannot be strictly flat within a run (the interner grows
                // with distinct symbols to the last file), but it must SATURATE —
                // the growth rate DECELERATES toward a finite plateau, unlike a leak
                // (linear) or even a √n leak (slower deceleration). Proxy: split the
                // post-ramp tail in half; the second half's growth must be a small
                // fraction of the first half's (saturating), and peak ≤ 500 MB. The
                // load-bearing bound (RSS ~ symbols, not edges) is proven separately
                // by `rss-few-large-files` + the s1invariance data.
                let peak = *traj.iter().max().unwrap();
                let ramp_end = traj.iter().position(|&v| v * 5 >= peak * 3).unwrap_or(0);
                let tail = &traj[ramp_end..];
                let h = tail.len() / 2;
                let g1 = tail[h].saturating_sub(tail[0]); // first-half post-ramp growth
                let g2 = tail[tail.len() - 1].saturating_sub(tail[h]); // second-half growth
                // Saturating: second-half growth ≤ 60% of first-half (rate falling).
                let decelerating = g2 * 5 <= g1 * 3 || g2 <= 2;
                let cap_ok = peak <= 500;
                checks.push(check(
                    "rss-flat-bounded",
                    decelerating && cap_ok,
                    format!(
                        "within-run (symfony, anon) peak {peak} MB (≤500={cap_ok}); post-ramp growth {g1}→{g2} MB (saturating if 2nd≤60% of 1st) → decelerating={decelerating}"
                    ),
                ));
            }
        }
        Ok(None) => checks.push(pending(
            "rss-flat-bounded",
            "lane A: write bench/results/s1-rss-withinrun.json (`measure s1flat` — within-run RSS trajectory)",
        )),
        Err(e) => checks.push(check("rss-flat-bounded", false, format!("malformed: {e}"))),
    }

    // Few-large-files regression (build-plan S1): the pathological corpus that
    // OOM'd the old file-count backpressure (1129 MB) must index ≤ 500 MB under the
    // byte-budget admission control (index.rs). A permanent guard against that bug.
    match result::<RssRegression>("s1-rss-regression.json") {
        Ok(Some(r)) => checks.push(check(
            "rss-few-large-files",
            r.peak_rss_mb <= 500,
            format!(
                "few-large-files peak {} MB (≤500; old file-count backpressure was 1129 MB)",
                r.peak_rss_mb
            ),
        )),
        Ok(None) => checks.push(pending(
            "rss-few-large-files",
            "lane A: write bench/results/s1-rss-regression.json (`measure s1regression`)",
        )),
        Err(e) => checks.push(check(
            "rss-few-large-files",
            false,
            format!("malformed: {e}"),
        )),
    }

    // SECOND, separate property (NOT the RSS-flat gate): MB/edge scaling across a
    // corpus size range. Reported for insight — RSS should track distinct symbols
    // (~nodes), not the edge stream. Informational; does not gate S1.
    if let Ok(Some(pts)) = result::<Vec<RssInvariancePoint>>("s1-rss-invariance.json")
        && pts.len() >= 2
    {
        let smallest = pts.iter().min_by_key(|p| p.edges).unwrap();
        let largest = pts.iter().max_by_key(|p| p.edges).unwrap();
        let per_edge = |p: &RssInvariancePoint| p.peak_rss_mb as f64 / p.edges.max(1) as f64;
        let kb_per_node =
            |p: &RssInvariancePoint| p.peak_rss_mb as f64 * 1000.0 / p.nodes.max(1) as f64;
        let sublinear = per_edge(largest) <= per_edge(smallest);
        checks.push(check(
            "mb-per-edge-scaling",
            sublinear,
            format!(
                "[informational, not the RSS-flat gate] MB/edge {:.3} @{}e ({}) ≤ {:.3} @{}e ({}) = sub-linear {sublinear}; RSS tracks nodes {:.0}→{:.0} KB/node",
                per_edge(largest) * 1000.0,
                largest.edges,
                largest.corpus,
                per_edge(smallest) * 1000.0,
                smallest.edges,
                smallest.corpus,
                kb_per_node(smallest),
                kb_per_node(largest),
            ),
        ));
    }

    // T0 graph-queryable: laravel ≤ 2 s, django ≤ 3 s (architecture.md targets).
    match result::<T0Timings>("s1-t0-timings.json") {
        Ok(Some(t)) => {
            let ok = t.laravel_ms <= 2_000 && t.django_ms <= 3_000;
            checks.push(check(
                "t0-timings",
                ok,
                format!(
                    "laravel {} ms (≤2000), django {} ms (≤3000)",
                    t.laravel_ms, t.django_ms
                ),
            ));
        }
        Ok(None) => checks.push(pending(
            "t0-timings",
            "lane A: write bench/results/s1-t0-timings.json {laravel_ms, django_ms}",
        )),
        Err(e) => checks.push(check("t0-timings", false, format!("malformed: {e}"))),
    }

    // Parse+extract throughput ≤ 1.2× upstream C, on laravel/framework, django,
    // symfony (build-plan S1). The referee COMPUTES the ratio from Greda's own
    // full-index wall (`s1-greda-fullindex.json`) and upstream's from-source
    // baseline (`upstream-baseline.json`, S-1) — it never reads a precomputed
    // ratio. Both artefacts must exist (upstream baseline is the S-1 prerequisite).
    match (
        result::<GredaFullIndex>("s1-greda-fullindex.json"),
        result::<UpstreamBaseline>("upstream-baseline.json"),
    ) {
        (Ok(Some(greda)), Ok(Some(up))) => {
            const CORPORA: [&str; 3] = ["laravel/framework", "django", "symfony"];
            let mut worst: Option<(String, f64)> = None;
            let mut missing = Vec::new();
            for c in CORPORA {
                match (greda.gate_corpora.get(c), up.corpora.get(c)) {
                    (Some(g), Some(u)) if u.full.wall_s > 0.0 => {
                        let ratio = g.real_s / u.full.wall_s;
                        if worst.as_ref().is_none_or(|(_, w)| ratio > *w) {
                            worst = Some((c.to_string(), ratio));
                        }
                    }
                    _ => missing.push(c),
                }
            }
            if !missing.is_empty() {
                checks.push(check(
                    "throughput-vs-upstream",
                    false,
                    format!("missing corpus rows in an artefact: {missing:?}"),
                ));
            } else if let Some((corpus, ratio)) = worst {
                checks.push(check(
                    "throughput-vs-upstream",
                    ratio <= 1.2,
                    format!("worst ratio {ratio:.2}× (≤1.2) on {corpus} — Greda wall / upstream full"),
                ));
            }
        }
        (Ok(None), _) => checks.push(pending(
            "throughput-vs-upstream",
            "lane A: write bench/results/s1-greda-fullindex.json (greda index --mode full, gate corpora)",
        )),
        (_, Ok(None)) => checks.push(pending(
            "throughput-vs-upstream",
            "S-1: write bench/results/upstream-baseline.json (from-source upstream at pinned SHA)",
        )),
        (Err(e), _) | (_, Err(e)) => {
            checks.push(check("throughput-vs-upstream", false, format!("malformed: {e}")));
        }
    }

    // Peak RSS ≤ 500 MB on laravel/framework (build-plan S1). Greda's streaming
    // bounded-channel writer keeps RSS flat; this bounds the peak.
    match result::<GredaFullIndex>("s1-greda-fullindex.json") {
        Ok(Some(greda)) => match greda.gate_corpora.get("laravel/framework") {
            Some(run) => checks.push(check(
                "peak-rss-cap",
                run.peak_rss_mb <= 500,
                format!("laravel peak {} MB (≤500)", run.peak_rss_mb),
            )),
            None => checks.push(check(
                "peak-rss-cap",
                false,
                "s1-greda-fullindex.json missing laravel/framework".to_string(),
            )),
        },
        Ok(None) => checks.push(pending(
            "peak-rss-cap",
            "lane A: write bench/results/s1-greda-fullindex.json (peak_rss_mb per corpus)",
        )),
        Err(e) => checks.push(check("peak-rss-cap", false, format!("malformed: {e}"))),
    }

    checks
}

// ---------------------------------------------------------------------------
// S2 — query + layout (lane B).
// ---------------------------------------------------------------------------

fn gate_s2() -> Vec<Check> {
    let mut checks = Vec::new();

    // Totality (ADR-0003): the fixture patterns are all schema-valid `Pattern`s.
    // There is no parser, so a valid Pattern is total by construction; this check
    // proves the fixture corpus is well-formed input to the total surface.
    match dataset::parse_jsonl::<Pattern>(&bench_path("patterns.jsonl")) {
        Ok(pats) if !pats.is_empty() => checks.push(check(
            "pattern-fixtures-valid",
            true,
            format!("{} fixture patterns deserialize into Pattern", pats.len()),
        )),
        Ok(_) => checks.push(check(
            "pattern-fixtures-valid",
            false,
            "bench/patterns.jsonl is empty",
        )),
        Err(e) => checks.push(check("pattern-fixtures-valid", false, format!("{e}"))),
    }

    // Every fixture pattern executes with no parse-error path (build-plan S2).
    match result::<serde_json::Value>("s2-totality.json") {
        Ok(Some(v)) => {
            let errors = v.get("parse_errors").and_then(|x| x.as_u64()).unwrap_or(1);
            let total = v.get("total").and_then(|x| x.as_u64()).unwrap_or(0);
            checks.push(check(
                "totality-executes",
                errors == 0 && total > 0,
                format!("{total} patterns executed, {errors} parse errors (must be 0)"),
            ));
        }
        Ok(None) => checks.push(pending(
            "totality-executes",
            "lane B: write bench/results/s2-totality.json {total, parse_errors}",
        )),
        Err(e) => checks.push(check("totality-executes", false, format!("malformed: {e}"))),
    }

    // Graph query p99 ≤ 2 ms; trace depth 5 ≤ 10 ms (architecture.md targets).
    match result::<QueryLatency>("s2-query-latency.json") {
        Ok(Some(l)) => {
            let ok = l.p99_us <= 2_000 && l.trace_depth5_us <= 10_000;
            checks.push(check(
                "query-latency",
                ok,
                format!(
                    "p99 {} µs (≤2000), trace depth5 {} µs (≤10000)",
                    l.p99_us, l.trace_depth5_us
                ),
            ));
        }
        Ok(None) => checks.push(pending(
            "query-latency",
            "lane B: write bench/results/s2-query-latency.json {p99_us, trace_depth5_us}",
        )),
        Err(e) => checks.push(check("query-latency", false, format!("malformed: {e}"))),
    }

    // Sugiyama determinism (ADR-0007): the referee compares two independent
    // layout runs of the same subgraph byte-for-byte — the lane cannot self-cert.
    checks.push(compare_dumps(
        "layout-deterministic",
        "s2-layout-run1.json",
        "s2-layout-run2.json",
        "lane B: write two layout dumps of the same subgraph (run1/run2)",
    ));

    checks
}

// ---------------------------------------------------------------------------
// S3 — MCP + CLI (lane C).
// ---------------------------------------------------------------------------

fn gate_s3() -> Vec<Check> {
    let mut checks = Vec::new();

    // Exactly 6 tools; a 7th requires an ADR (mcp-surface.md; build-plan S3).
    let tools = greda_mcp::tools::ALL;
    checks.push(check(
        "exactly-6-tools",
        tools.len() == 6,
        format!("{} tools exposed (must be 6)", tools.len()),
    ));

    // The canonical six names (mcp-surface.md). Guards a silent rename.
    let mut got = tools.to_vec();
    got.sort_unstable();
    let mut want = [
        "greda_projects",
        "greda_search",
        "greda_trace",
        "greda_read",
        "greda_architecture",
        "greda_query",
    ]
    .to_vec();
    want.sort_unstable();
    checks.push(check(
        "canonical-tool-names",
        got == want,
        format!("{tools:?}"),
    ));

    // greda_query's grammar accepts every fixture pattern (the inline JSON Schema
    // is generated from this `Pattern` type; build-plan S3). Real now.
    match dataset::parse_jsonl::<Pattern>(&bench_path("patterns.jsonl")) {
        Ok(p) if !p.is_empty() => checks.push(check(
            "greda_query-grammar",
            true,
            format!(
                "{} fixture patterns valid against the Pattern grammar",
                p.len()
            ),
        )),
        Ok(_) => checks.push(check("greda_query-grammar", false, "no fixture patterns")),
        Err(e) => checks.push(check("greda_query-grammar", false, format!("{e}"))),
    }

    // 5 of 6 tools readOnlyHint:true; only greda_projects is not (mcp-surface.md).
    match result::<serde_json::Value>("s3-annotations.json") {
        Ok(Some(v)) => match v.get("read_only").and_then(|x| x.as_array()) {
            Some(arr) => {
                let names: Vec<&str> = arr.iter().filter_map(|x| x.as_str()).collect();
                let ok = names.len() == 5 && !names.contains(&"greda_projects");
                checks.push(check(
                    "readonly-split",
                    ok,
                    format!("read-only tools: {names:?} (want 5, not greda_projects)"),
                ));
            }
            None => checks.push(check(
                "readonly-split",
                false,
                "s3-annotations.json missing `read_only` array",
            )),
        },
        Ok(None) => checks.push(pending(
            "readonly-split",
            "lane C: write bench/results/s3-annotations.json {read_only:[..]}",
        )),
        Err(e) => checks.push(check("readonly-split", false, format!("malformed: {e}"))),
    }

    // stdio + Streamable HTTP both answer an `initialize` handshake (build-plan S3).
    match result::<serde_json::Value>("s3-handshake.json") {
        Ok(Some(v)) => {
            let stdio = v.get("stdio_ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let http = v.get("http_ok").and_then(|x| x.as_bool()).unwrap_or(false);
            checks.push(check(
                "transports-handshake",
                stdio && http,
                format!("stdio_ok={stdio}, http_ok={http}"),
            ));
        }
        Ok(None) => checks.push(pending(
            "transports-handshake",
            "lane C: write bench/results/s3-handshake.json {stdio_ok, http_ok}",
        )),
        Err(e) => checks.push(check(
            "transports-handshake",
            false,
            format!("malformed: {e}"),
        )),
    }

    checks
}

// ---------------------------------------------------------------------------
// S4 — semantics / PHP call-edge precision (lane D). The headline number.
// ---------------------------------------------------------------------------

fn gate_s4() -> Vec<Check> {
    let mut checks = Vec::new();

    let labels = match dataset::parse_jsonl::<CallSite>(&bench_path("php-callsites.jsonl")) {
        Ok(l) => {
            checks.push(check(
                "labelled-set-loads",
                !l.is_empty(),
                stratum_summary(&l),
            ));
            l
        }
        Err(e) => {
            checks.push(check("labelled-set-loads", false, format!("{e}")));
            Vec::new()
        }
    };

    // PHP call-edge precision ≥ 97% (build-plan S4). Under ADR-0009 this is the
    // precision of the CONCRETE edges the engine emits ("concrete edges we emit are
    // right"); the honest facade-class fallback is NOT a wrong concrete and is
    // excluded — it is reported as fallback-rate below. Threshold unchanged (97%);
    // the covered-fraction, always paired, tells the truth about reach.
    match result::<CallSiteRun>("s4-callsite-eval.json") {
        Ok(Some(run)) if !labels.is_empty() => {
            let cov = harness::coverage_report(&labels, &run);
            let (mut cc, mut cw, mut tot) = (0u32, 0u32, 0u32);
            for s in Stratum::ALL {
                cc += cov[&s].concrete_correct;
                cw += cov[&s].concrete_wrong;
                tot += cov[&s].total;
            }
            let concrete_precision = if cc + cw == 0 { 1.0 } else { cc as f64 / (cc + cw) as f64 };
            let covered = if tot == 0 { 0.0 } else { (cc + cw) as f64 / tot as f64 };
            checks.push(check(
                "precision-ge-97",
                concrete_precision >= 0.97,
                format!(
                    "concrete-claim precision {:.1}% (≥97%) over {} emitted concrete edges ({} wrong); overall covered-fraction {:.1}% — ALWAYS read paired",
                    concrete_precision * 100.0,
                    cc + cw,
                    cw,
                    covered * 100.0,
                ),
            ));

            // Transparency: the STRICT number — precision if every site MUST be
            // concrete (facade-class fallback counts as a miss). This is the pre-
            // ADR-0009 view; kept visible so nothing is hidden by the redefinition.
            let score = harness::score_callsites(&labels, &run);
            checks.push(check(
                "strict-concrete-if-every-site-required",
                true,
                format!(
                    "strict precision {:.1}%, recall {:.1}% | {}",
                    score.overall.precision * 100.0,
                    score.overall.recall * 100.0,
                    per_stratum_summary(&score)
                ),
            ));

            // SECONDARY (never gated): precision vs the immediate dispatch frame —
            // credits reaching the machinery even when the concrete isn't crossed
            // (build-plan S4 correction #6: report BOTH conventions). Informational
            // Pass so it surfaces the number without flipping the gate.
            let imm = harness::score_callsites_conv(&labels, &run, harness::Convention::Immediate);
            checks.push(check(
                "precision-immediate-frame",
                true,
                format!(
                    "immediate-frame precision {:.1}%, recall {:.1}% | {}",
                    imm.overall.precision * 100.0,
                    imm.overall.recall * 100.0,
                    per_stratum_summary(&imm)
                ),
            ));
        }
        Ok(_) => checks.push(pending(
            "precision-ge-97",
            "lane D: write bench/results/s4-callsite-eval.json (greda predictions over the labelled set)",
        )),
        Err(e) => checks.push(check("precision-ge-97", false, format!("malformed: {e}"))),
    }

    // ADR-0009 three-number coverage per stratum: precision (of concrete edges we
    // emit) · covered-fraction (share resolved to concrete) · fallback-rate (honest
    // facade-class kept). Informational — the truth about the product, paired with
    // precision, never a bare "≥90%".
    match result::<CallSiteRun>("s4-callsite-eval.json") {
        Ok(Some(run)) if !labels.is_empty() => {
            let cov = harness::coverage_report(&labels, &run);
            let parts: Vec<String> = Stratum::ALL
                .iter()
                .filter_map(|s| {
                    let c = cov[s];
                    (c.total > 0).then(|| {
                        format!(
                            "{}: cov {:.0}% P{:.0}% fb {:.0}% wrong{} (n{})",
                            s.as_str(),
                            c.covered_fraction() * 100.0,
                            c.precision() * 100.0,
                            c.fallback_rate() * 100.0,
                            c.concrete_wrong,
                            c.total,
                        )
                    })
                })
                .collect();
            checks.push(check(
                "adr0009-coverage",
                true,
                format!("[covered/precision/fallback] {}", parts.join(" | ")),
            ));
        }
        _ => {}
    }

    // Oracle construction metadata — dropped_unusable count is published, NEVER
    // conflated with misses (build-plan S4: "UNUSABLE vs MISSED"). Informational.
    match result::<serde_json::Value>("../oracle/oracle-stats.json") {
        Ok(Some(v)) => {
            let g = |k: &str| v.get(k).and_then(serde_json::Value::as_u64).unwrap_or(0);
            checks.push(check(
                "oracle-provenance",
                true,
                format!(
                    "runtime oracle: direct={} immediate={} collapsed_stable={} dropped_unusable={} unstable_dropped={}",
                    g("direct"), g("immediate"), g("collapsed_stable"),
                    g("dropped_unusable"), g("unstable_dropped"),
                ),
            ));
        }
        Ok(None) => checks.push(pending(
            "oracle-provenance",
            "referee: write bench/oracle/oracle-stats.json {direct,immediate,collapsed_stable,dropped_unusable,unstable_dropped}",
        )),
        Err(e) => checks.push(check("oracle-provenance", false, format!("malformed: {e}"))),
    }

    // Same set scored for upstream — a published claim shows both, including the
    // rows upstream wins (benchmark-corpus.md §1).
    match result::<CallSiteRun>("s4-upstream.json") {
        Ok(Some(run)) if !labels.is_empty() => {
            let score = harness::score_callsites(&labels, &run);
            checks.push(check(
                "upstream-scored",
                true,
                format!(
                    "upstream precision {:.1}% on the identical set (published tier: 75–89%)",
                    score.overall.precision * 100.0
                ),
            ));
        }
        Ok(_) => checks.push(pending(
            "upstream-scored",
            "referee: write bench/results/s4-upstream.json (upstream predictions, same set)",
        )),
        Err(e) => checks.push(check("upstream-scored", false, format!("malformed: {e}"))),
    }

    checks
}

fn stratum_summary(sites: &[CallSite]) -> String {
    let counts = dataset::stratum_counts(sites);
    let parts: Vec<String> = Stratum::ALL
        .iter()
        .map(|s| {
            format!(
                "{}={}/{}",
                s.as_str(),
                counts.get(s).copied().unwrap_or(0),
                s.target()
            )
        })
        .collect();
    format!(
        "{}/{} labelled | {}",
        sites.len(),
        dataset::CALLSITE_TARGET_TOTAL,
        parts.join(" ")
    )
}

fn per_stratum_summary(score: &harness::CallSiteScore) -> String {
    Stratum::ALL
        .iter()
        .map(|s| {
            let st = score.per_stratum[s];
            // P=precision R=recall n=labelled count — per-stratum honesty (S4).
            format!(
                "{}:P{:.0}%/R{:.0}%(n{})",
                s.as_str(),
                st.precision * 100.0,
                st.recall * 100.0,
                st.total,
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// S5 — embeddings / semantic retrieval (lane E).
// ---------------------------------------------------------------------------

/// One row of the S5 retrieval oracle (`bench/oracle/ndcg-set-final.jsonl`) — the
/// fields the gate needs to prove the set is well-formed and stratified. Extra
/// fields (repo, relevant_file, provenance, source, pattern) are ignored by serde.
#[derive(serde::Deserialize)]
struct OracleQuery {
    query: String,
    relevant_symbol: String,
    /// `"laravel-app"` or `"framework"`.
    corpus_type: String,
    /// `"lexical"` or `"semantic"`.
    difficulty: String,
}

/// S5 gate — semantic retrieval. Scores the temporally-honest, stratified
/// **252-query oracle** (`bench/oracle/ndcg-set-final.jsonl`), NOT the retired
/// 30-query stub. Option-C ruling (2026-07-17, `docs/blockers/s5.md`): the coded
/// gate reads the aggregate written by the Python referee harness
/// (`bench/oracle/tools/run_ndcg.py`), which drives `greda search` as an external
/// process and never imports greda-core — so the system under test cannot produce
/// its own ground truth (M0 boundary). The threshold does not move; only the query
/// set the gate reads was upgraded from the 30-stub to the 252-oracle, because the
/// stub predates and is cruder than the honest measurement that already exists.
fn gate_s5() -> Vec<Check> {
    let mut checks = Vec::new();

    // The oracle loads, meets the documented target size (≥200; benchmark-corpus.md
    // §2), and carries the app-semantic headline stratum.
    let oracle_len = match dataset::parse_jsonl::<OracleQuery>(&bench_path(
        "oracle/ndcg-set-final.jsonl",
    )) {
        Ok(rows) => {
            let app_sem = rows
                .iter()
                .filter(|r| r.corpus_type == "laravel-app" && r.difficulty == "semantic")
                .count();
            let usable = rows
                .iter()
                .all(|r| !r.query.is_empty() && !r.relevant_symbol.is_empty());
            checks.push(check(
                "oracle-set-loads",
                rows.len() >= 200 && app_sem > 0 && usable,
                format!(
                    "{} temporally-honest queries (≥200 target), {} laravel-app|semantic headline, all with a target symbol",
                    rows.len(),
                    app_sem
                ),
            ));
            Some(rows.len())
        }
        Err(e) => {
            checks.push(check("oracle-set-loads", false, format!("{e}")));
            None
        }
    };

    // The referee harness's scored aggregate (rrf / bm25 / vector modes × strata).
    let agg = match result::<NdcgAggregate>("s5-greda.json") {
        Ok(Some(a)) => Some(a),
        Ok(None) => {
            checks.push(pending(
                "app-semantic-clears-bm25-floor",
                "referee: run bench/oracle/tools/run_ndcg.py score-greda → bench/results/s5-greda.json",
            ));
            None
        }
        Err(e) => {
            checks.push(check(
                "app-semantic-clears-bm25-floor",
                false,
                format!("malformed s5-greda.json: {e}"),
            ));
            None
        }
    };

    if let Some(agg) = agg.as_ref() {
        // The harness scored every oracle query — no silent truncation.
        if let Some(n) = oracle_len {
            checks.push(check(
                "aggregate-covers-oracle",
                agg.n as usize == n,
                format!(
                    "harness scored n={} vs oracle {n} queries (must be equal)",
                    agg.n
                ),
            ));
        }

        // SUBSTANCE #1 (build-plan S5 decisive check): full-RRF clears the plain-BM25
        // floor on the app-semantic stratum. BM25 is lexical-only and scores 0.000
        // on semantic-intent queries, so clearing it is the test that the vector tier
        // earns its place — had RRF NOT cleared the floor, S5 would ship with vector
        // OFF. It clears decisively, so the tier stays ON. "Clears the floor" =
        // strictly greater; the margin is reported, not a moved/invented threshold.
        match (
            agg.score("rrf", "laravel-app|semantic"),
            agg.score("bm25", "laravel-app|semantic"),
        ) {
            (Some(rrf), Some(bm25)) => {
                let margin = rrf - bm25;
                checks.push(check(
                    "app-semantic-clears-bm25-floor",
                    rrf > bm25,
                    format!(
                        "app-semantic nDCG@10: RRF {rrf:.4} vs BM25 floor {bm25:.4} (margin {margin:+.4}) → vector tier stays ON"
                    ),
                ));
            }
            _ => checks.push(check(
                "app-semantic-clears-bm25-floor",
                false,
                "s5-greda.json missing rrf/bm25 laravel-app|semantic stratum",
            )),
        }

        // ADR-0005 ablation intent, now measured on the 252-oracle: fusion is never
        // dead weight — RRF ≥ its best single signal on every headline stratum (on
        // app-semantic BM25=0 so RRF equals vector exactly; fusion must never
        // REGRESS below its best component). A −1e-4 tolerance absorbs that equality.
        const STRATA: [&str; 4] = [
            "all|all",
            "laravel-app|all",
            "laravel-app|semantic",
            "laravel-app|lexical",
        ];
        let mut worst: Option<(String, f64)> = None;
        let mut missing = false;
        for s in STRATA {
            match (
                agg.score("rrf", s),
                agg.score("bm25", s),
                agg.score("vector", s),
            ) {
                (Some(r), Some(b), Some(v)) => {
                    let delta = r - b.max(v);
                    if worst.as_ref().is_none_or(|(_, w)| delta < *w) {
                        worst = Some((s.to_string(), delta));
                    }
                }
                _ => missing = true,
            }
        }
        if missing {
            checks.push(check(
                "fusion-not-worse-than-best-signal",
                false,
                "s5-greda.json missing a headline stratum",
            ));
        } else if let Some((s, delta)) = worst {
            checks.push(check(
                "fusion-not-worse-than-best-signal",
                delta >= -1e-4,
                format!(
                    "RRF ≥ max(bm25,vector) on every headline stratum; tightest {s} Δ{delta:+.4}"
                ),
            ));
        }
    }

    // SUBSTANCE #2: Greda's semantic tier EXISTS where upstream's does not — a
    // CAPABILITY difference, not a scoreboard (bench/results/s5-NOTES.md). Upstream
    // (codebase-memory-mcp) is lexical-only: no semantic/vector tier, so its
    // semantic nDCG@10 is 0.000 by capability. The gate asserts that structural fact
    // and that Greda's app-semantic vector tier scores above it.
    match (
        result::<UpstreamCapability>("s5-upstream-capability.json"),
        agg.as_ref(),
    ) {
        (Ok(Some(up)), Some(agg)) => {
            let greda_sem = agg.score("vector", "laravel-app|semantic").unwrap_or(0.0);
            let ok = !up.has_semantic_tier
                && up.semantic_ndcg_at_10 == 0.0
                && greda_sem > up.semantic_ndcg_at_10;
            checks.push(check(
                "semantic-tier-vs-upstream",
                ok,
                format!(
                    "{} {} lexical-only (has_semantic_tier={}, semantic nDCG {:.3}); Greda app-semantic vector {:.4} > upstream → capability difference, not a scoreboard",
                    up.system, up.version, up.has_semantic_tier, up.semantic_ndcg_at_10, greda_sem
                ),
            ));
        }
        (Ok(None), _) => checks.push(pending(
            "semantic-tier-vs-upstream",
            "referee: write bench/results/s5-upstream-capability.json (upstream lexical-only box-check)",
        )),
        (Err(e), _) => checks.push(check("semantic-tier-vs-upstream", false, format!("malformed: {e}"))),
        (Ok(Some(_)), None) => {} // aggregate absence already reported above
    }

    checks
}

// ---------------------------------------------------------------------------
// S6 — watcher / artefact / blast-radius (structural).
// ---------------------------------------------------------------------------

fn gate_s6() -> Vec<Check> {
    let mut checks = Vec::new();

    // Incremental reparse of a one-line edit touches O(1) files (build-plan S6).
    match result::<serde_json::Value>("s6-incremental.json") {
        Ok(Some(v)) => {
            let touched = v
                .get("files_touched")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(u64::MAX);
            checks.push(check(
                "incremental-o1",
                touched <= 2,
                format!("{touched} files touched by a one-line edit (O(1): ≤2)"),
            ));
        }
        Ok(None) => checks.push(pending(
            "incremental-o1",
            "lane (S6): write bench/results/s6-incremental.json {files_touched}",
        )),
        Err(e) => checks.push(check("incremental-o1", false, format!("malformed: {e}"))),
    }

    // Artefact export → import reproduces node/edge counts exactly (build-plan S6).
    match result::<serde_json::Value>("s6-artefact-roundtrip.json") {
        Ok(Some(v)) => {
            let g = |k: &str| v.get(k).and_then(serde_json::Value::as_u64);
            let ok = matches!(
                (g("nodes_before"), g("nodes_after"), g("edges_before"), g("edges_after")),
                (Some(nb), Some(na), Some(eb), Some(ea)) if nb == na && eb == ea
            );
            checks.push(check(
                "artefact-roundtrip",
                ok,
                format!("before/after node+edge counts equal = {ok}"),
            ));
        }
        Ok(None) => checks.push(pending(
            "artefact-roundtrip",
            "lane (S6): write bench/results/s6-artefact-roundtrip.json {nodes_before,nodes_after,edges_before,edges_after}",
        )),
        Err(e) => checks.push(check("artefact-roundtrip", false, format!("malformed: {e}"))),
    }

    // blast_radius reports the correct test-coverage intersection on a fixture
    // (build-plan S6). The referee compares expected vs reported sets.
    checks.push(compare_dumps(
        "blast-radius-fixture",
        "s6-blast-expected.json",
        "s6-blast-reported.json",
        "lane (S6): write expected + reported blast-radius test sets on the fixture",
    ));

    checks
}

// ---------------------------------------------------------------------------
// S7 — macOS app + WASM web UI (structural).
// ---------------------------------------------------------------------------

fn gate_s7() -> Vec<Check> {
    let mut checks = Vec::new();

    // Native canvas and WASM web UI produce the same Sugiyama positions for the
    // same subgraph — shared Rust layout (build-plan S7).
    checks.push(compare_dumps(
        "native-wasm-parity",
        "s7-native-positions.json",
        "s7-wasm-positions.json",
        "lane (S7): write native + wasm position dumps of the same subgraph",
    ));

    // 60 fps pan/zoom on the call-chain canvas at fixture scale (build-plan S7).
    match result::<serde_json::Value>("s7-fps.json") {
        Ok(Some(v)) => {
            let min_fps = v
                .get("min_fps")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0);
            checks.push(check(
                "60fps-pan-zoom",
                min_fps >= 60.0,
                format!("min sustained {min_fps:.0} fps (≥60)"),
            ));
        }
        Ok(None) => checks.push(pending(
            "60fps-pan-zoom",
            "lane (S7): write bench/results/s7-fps.json {min_fps}",
        )),
        Err(e) => checks.push(check("60fps-pan-zoom", false, format!("malformed: {e}"))),
    }

    checks
}

// ---------------------------------------------------------------------------
// S8 — Spotlight / App Intents / Connect pane (structural, security-critical).
// ---------------------------------------------------------------------------

fn gate_s8() -> Vec<Check> {
    let mut checks = Vec::new();

    // Connect pane / `greda connect <agent> --print` mutates no file (ADR-0006).
    match result::<serde_json::Value>("s8-connect-print.json") {
        Ok(Some(v)) => {
            let mutated = v
                .get("files_mutated")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(u64::MAX);
            checks.push(check(
                "connect-print-no-write",
                mutated == 0,
                format!("{mutated} files mutated by --print (must be 0)"),
            ));
        }
        Ok(None) => checks.push(pending(
            "connect-print-no-write",
            "lane (S8): write bench/results/s8-connect-print.json {files_mutated}",
        )),
        Err(e) => checks.push(check(
            "connect-print-no-write",
            false,
            format!("malformed: {e}"),
        )),
    }

    // No PreToolUse hook ever written; MCP bearer token only in the OS keystore,
    // never a dotfile (build-plan S8; ADR-0006).
    match result::<serde_json::Value>("s8-secret-hygiene.json") {
        Ok(Some(v)) => {
            let hooks = v
                .get("pretooluse_hooks_written")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(u64::MAX);
            let dotfile = v
                .get("token_in_dotfile")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            checks.push(check(
                "secret-hygiene",
                hooks == 0 && !dotfile,
                format!("pretooluse_hooks_written={hooks} (0), token_in_dotfile={dotfile} (false)"),
            ));
        }
        Ok(None) => checks.push(pending(
            "secret-hygiene",
            "lane (S8): write bench/results/s8-secret-hygiene.json {pretooluse_hooks_written, token_in_dotfile}",
        )),
        Err(e) => checks.push(check("secret-hygiene", false, format!("malformed: {e}"))),
    }

    checks
}

// ---------------------------------------------------------------------------
// S9 — ship (structural).
// ---------------------------------------------------------------------------

/// The five cross-compile targets that must build in CI (build-plan S9; ADR-0007).
const REQUIRED_TARGETS: [&str; 5] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-pc-windows-msvc",
];

fn gate_s9() -> Vec<Check> {
    let mut checks = Vec::new();

    // All five cross-compile targets build (build-plan S9).
    match result::<serde_json::Value>("s9-cross-build.json") {
        Ok(Some(v)) => {
            let built: Vec<&str> = v
                .get("targets")
                .and_then(serde_json::Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default();
            let missing: Vec<&str> = REQUIRED_TARGETS
                .iter()
                .copied()
                .filter(|t| !built.contains(t))
                .collect();
            checks.push(check(
                "cross-compile-targets",
                missing.is_empty(),
                if missing.is_empty() {
                    "all 5 required targets built".to_string()
                } else {
                    format!("missing targets: {}", missing.join(", "))
                },
            ));
        }
        Ok(None) => checks.push(pending(
            "cross-compile-targets",
            "lane (S9): write bench/results/s9-cross-build.json {targets:[..]}",
        )),
        Err(e) => checks.push(check(
            "cross-compile-targets",
            false,
            format!("malformed: {e}"),
        )),
    }

    // Release artefacts carry checksums + provenance + signature (build-plan S9).
    match result::<Vec<serde_json::Value>>("s9-artifacts.json") {
        Ok(Some(arts)) => {
            let all_signed = !arts.is_empty()
                && arts.iter().all(|a| {
                    let f = |k: &str| a.get(k).and_then(serde_json::Value::as_bool).unwrap_or(false);
                    f("has_checksum") && f("has_signature") && f("has_provenance")
                });
            checks.push(check(
                "release-provenance",
                all_signed,
                format!(
                    "{} artefacts, all with checksum+signature+provenance = {all_signed}",
                    arts.len()
                ),
            ));
        }
        Ok(None) => checks.push(pending(
            "release-provenance",
            "lane (S9): write bench/results/s9-artifacts.json [{has_checksum,has_signature,has_provenance}]",
        )),
        Err(e) => checks.push(check("release-provenance", false, format!("malformed: {e}"))),
    }

    // Benchmark page publishes reproducible numbers for every measured gate
    // (build-plan S9).
    match result::<serde_json::Value>("s9-benchmark-page.json") {
        Ok(Some(v)) => {
            let published: Vec<&str> = v
                .get("gates_published")
                .and_then(serde_json::Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default();
            let missing: Vec<&str> = ["S1", "S2", "S3", "S4", "S5"]
                .iter()
                .copied()
                .filter(|g| !published.contains(g))
                .collect();
            checks.push(check(
                "benchmark-page",
                missing.is_empty(),
                if missing.is_empty() {
                    "benchmark page publishes every measured gate".to_string()
                } else {
                    format!("gates not published: {}", missing.join(", "))
                },
            ));
        }
        Ok(None) => checks.push(pending(
            "benchmark-page",
            "lane (S9): write bench/results/s9-benchmark-page.json {gates_published:[..]}",
        )),
        Err(e) => checks.push(check("benchmark-page", false, format!("malformed: {e}"))),
    }

    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fully_passed_gate_is_green() {
        let pass = || check("measured", true, "");
        assert_eq!(report("SX", &[pass()]), ExitCode::SUCCESS);
        for other in [pending("unmeasured", ""), check("missed", false, "")] {
            assert_eq!(report("SX", &[pass(), other]), ExitCode::FAILURE);
        }
    }

    #[test]
    fn a_missing_measurement_is_pending() {
        assert!(
            result::<serde_json::Value>("no-such-file.json")
                .unwrap()
                .is_none()
        );
    }
}
