//! Measurement runners — the *other half* of the referee contract.
//!
//! A gate (`gates.rs`) only *scores*; it never runs the engine. These runners
//! drive the **real** `greda-core` / `greda-mcp` code against the pinned corpora
//! and write raw measurements to `bench/results/<artefact>.json`. The referee
//! then loads and scores them. Measurement and scoring stay separate so a lane
//! cannot self-certify: this module submits predictions/timings, never verdicts.
//!
//! `cargo run -p greda-bench -- measure <s1|s2|s3|s4|s5|all>`

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use greda_core::graph::Store;
use greda_core::index;
use greda_core::layout::{Layout, LayoutEdge, LayoutNode, Subgraph, Sugiyama};
use greda_core::model::{EdgeType, Provenance};
use greda_core::query::{Direction, NodeMatch, Pattern, QueryEngine, SqlQueryEngine, WalkStep};
use serde_json::{Value, json};

use crate::dataset;

/// `bench/results/` — where measurement artefacts land (gitignored).
fn results_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/results")
}

fn bench_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../bench")
        .join(rel)
}

/// Root of a pinned corpus checkout under `$GREDA_CORPORA`.
fn corpus_root(dir: &str) -> PathBuf {
    let base = std::env::var("GREDA_CORPORA")
        .unwrap_or_else(|_| "/Users/katsarov/htdocs/greda-corpora".to_string());
    PathBuf::from(base).join(dir)
}

fn write_artefact(name: &str, value: &Value) -> Result<()> {
    let dir = results_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    std::fs::write(&path, serde_json::to_string_pretty(value)?)?;
    println!("  wrote {}", path.display());
    Ok(())
}

/// Dispatch a measurement target.
pub fn run(target: &str) -> Result<()> {
    match target.to_ascii_lowercase().as_str() {
        "s1" => s1(),
        // The GATING RSS-flat test (build-plan S1 "flat w.r.t. corpus size"):
        // per-corpus peak RSS across a size range, each in a FRESH process so
        // allocator retention from one corpus cannot contaminate the next.
        "s1invariance" => s1_invariance(),
        // Within-run RSS flatness (build-plan S1): sample RSS through a single
        // index of the largest supported corpus; the trajectory must plateau, not
        // climb monotonically — proving the streaming writer never accumulates the
        // graph in memory (the leak class upstream has). Anonymous memory is the
        // leak-relevant quantity, so it is measured with mmap off.
        "s1flat" => s1_flat(),
        // Permanent regression for the byte-budget fix: a synthetic FEW-LARGE-FILES
        // corpus that OOM'd the old file-count backpressure (1129 MB). Peak must
        // now stay ≤ 500 MB. If it ever climbs past budget again, S1 goes red.
        "s1regression" => s1_regression(),
        "s2" => s2(),
        "s3" => s3(),
        "all" => {
            s1()?;
            s1_invariance()?;
            s1_regression()?;
            s2()?;
            s3()
        }
        // NOTE: S4 predictions are produced by the ENGINE (`greda emit-s4`), not
        // the referee — greda-bench must not drive greda's resolver (M0 boundary).
        // `gate S4` here only SCORES the engine's artefact against the oracle.
        other => {
            anyhow::bail!(
                "unknown measure target `{other}` (expected s1|s1invariance|s1flat|s1regression|s2|s3|all)"
            )
        }
    }
}

// ---------------------------------------------------------------------------
// S1 — time-to-first-useful-query and fixture counts (lane A).
// Build in --release for a fair comparison to the architecture targets.
// ---------------------------------------------------------------------------

fn s1() -> Result<()> {
    println!("measure S1:");
    let (lar_ms, lar_nodes, lar_edges) = time_index("laravel-framework")?;
    eprintln!("  laravel: {lar_ms} ms, {lar_nodes} nodes, {lar_edges} edges");
    let (dj_ms, _, _) = time_index("django")?;
    eprintln!("  django: {dj_ms} ms");

    write_artefact(
        "s1-t0-timings.json",
        &json!({ "laravel_ms": lar_ms, "django_ms": dj_ms }),
    )?;
    write_artefact(
        "s1-fixture-counts.json",
        &json!({ "nodes": lar_nodes, "edges": lar_edges }),
    )?;
    pin_expected_fixture(lar_nodes, lar_edges)
}

/// Cross-corpus RSS invariance — the S1 "flat w.r.t. corpus size" gate.
///
/// Greda retains exactly one structure that grows with the corpus: the qname→id
/// interner, bounded by *distinct symbols* (~node count), not by the edge stream
/// that dominates total graph size (architecture.md / graph.rs). So peak RSS must
/// track NODES, not EDGES. We index four corpora spanning a size range, each in a
/// FRESH `greda index` subprocess (allocator retention would otherwise carry RSS
/// from one corpus into the next), sample the child's peak RSS, and emit
/// `{corpus, nodes, edges, peak_rss_mb}`. The referee then checks RSS scales
/// sub-linearly with edges (see `gate_s1`).
fn s1_invariance() -> Result<()> {
    println!("measure S1 (cross-corpus RSS invariance):");
    // The greda CLI is a sibling of this bench binary in the same target dir.
    let greda = std::env::current_exe()?
        .parent()
        .map(|d| d.join("greda"))
        .filter(|p| p.exists())
        .context(
            "greda binary not found next to greda-bench — build it first \
             (`cargo build --release -p greda-cli`) and run the matching profile",
        )?;

    // A size range: firefly (small app) → symfony (large). django exercises the
    // Python extractor; the others PHP. All four are pinned in corpora.lock.
    let corpora = ["firefly-iii", "laravel-framework", "django", "symfony"];
    let mut rows: Vec<Value> = Vec::new();
    for dir in corpora {
        let root = corpus_root(dir);
        if !root.exists() {
            anyhow::bail!("{dir} corpus missing at {}", root.display());
        }
        let emit = std::env::temp_dir().join(format!("greda-inv-{dir}.json"));
        let mut child = std::process::Command::new(&greda)
            .arg("index")
            .arg(&root)
            .args(["--mode", "full", "--project", &format!("inv-{dir}")])
            .arg("--emit")
            .arg(&emit)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("spawn greda index")?;
        let pid = child.id();
        let mut peak_kb = 0u64;
        loop {
            if let Some(kb) = rss_kb(pid) {
                peak_kb = peak_kb.max(kb);
            }
            match child.try_wait()? {
                Some(_) => break,
                None => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
        let stats: Value = serde_json::from_str(&std::fs::read_to_string(&emit)?)?;
        let nodes = stats["nodes"].as_u64().unwrap_or(0);
        let edges = stats["edges"].as_u64().unwrap_or(0);
        let peak_mb = peak_kb / 1024;
        eprintln!("  {dir}: {nodes} nodes, {edges} edges, peak {peak_mb} MB");
        rows.push(json!({
            "corpus": dir, "nodes": nodes, "edges": edges, "peak_rss_mb": peak_mb
        }));
    }
    write_artefact("s1-rss-invariance.json", &Value::Array(rows))
}

/// Locate the sibling `greda` CLI next to this bench binary (same target dir).
fn sibling_greda() -> Result<PathBuf> {
    std::env::current_exe()?
        .parent()
        .map(|d| d.join("greda"))
        .filter(|p| p.exists())
        .context(
            "greda binary not found next to greda-bench — build it first \
             (`cargo build --release -p greda-cli`) and run the matching profile",
        )
}

/// Sample a child `greda index` process's RSS every ~80 ms through a full index
/// of `dir`. `mmap_bytes` sets `GREDA_MMAP_BYTES` (0 isolates anonymous memory).
/// Returns the trajectory as `[{t_ms, rss_mb}]`.
fn sample_index_rss(greda: &Path, dir: &str, project: &str, mmap_bytes: u64) -> Result<Vec<Value>> {
    let root = corpus_root(dir);
    if !root.exists() {
        anyhow::bail!("{dir} corpus missing at {}", root.display());
    }
    let mut child = std::process::Command::new(greda)
        .arg("index")
        .arg(&root)
        .args(["--mode", "full", "--project", project])
        .env("GREDA_MMAP_BYTES", mmap_bytes.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("spawn greda index")?;
    let pid = child.id();
    let t0 = Instant::now();
    let mut traj: Vec<Value> = Vec::new();
    loop {
        if let Some(kb) = rss_kb(pid) {
            traj.push(json!({ "t_ms": t0.elapsed().as_millis() as u64, "rss_mb": kb / 1024 }));
        }
        match child.try_wait()? {
            Some(_) => break,
            None => std::thread::sleep(std::time::Duration::from_millis(80)),
        }
    }
    Ok(traj)
}

/// Within-run RSS flatness on the largest supported corpus (symfony). Emits the
/// full trajectory under BOTH the shipped mmap (total RSS — includes reclaimable
/// mmap'd DB file pages) and mmap off (anonymous memory — the leak-relevant
/// quantity). The referee analyses the anon trajectory for a plateau (`gate_s1`).
fn s1_flat() -> Result<()> {
    println!("measure S1 (within-run RSS flatness, symfony):");
    let greda = sibling_greda()?;
    let anon = sample_index_rss(&greda, "symfony", "flat-anon", 0)?;
    let shipped = sample_index_rss(&greda, "symfony", "flat-shipped", 2_147_483_648)?;
    let peak = |t: &[Value]| {
        t.iter()
            .filter_map(|v| v["rss_mb"].as_u64())
            .max()
            .unwrap_or(0)
    };
    eprintln!(
        "  anon peak {} MB ({} samples); shipped-mmap peak {} MB ({} samples)",
        peak(&anon),
        anon.len(),
        peak(&shipped),
        shipped.len()
    );
    write_artefact(
        "s1-rss-withinrun.json",
        &json!({
            "corpus": "symfony",
            "anon": anon,
            "shipped_mmap": shipped,
            "_doc": "Within-run RSS trajectory. 'anon' = GREDA_MMAP_BYTES=0 (anonymous \
                     memory, the leak-relevant quantity — must plateau). 'shipped_mmap' = \
                     2 GB default (total RSS; climbs with reclaimable mmap'd DB file pages, \
                     NOT a leak). The gate analyses 'anon'.",
        }),
    )
}

/// Generate a synthetic FEW-LARGE-FILES PHP corpus into `dir`: `files` files,
/// each packing `classes_per_file` classes of `methods` methods, every method
/// calling `fanout` distinct siblings. This is the shape that OOM'd the old
/// file-count backpressure (a few files, each a huge op batch). Self-contained
/// (no external generator) so the regression is reproducible from the bench alone.
fn gen_few_large(dir: &Path, files: usize, classes_per_file: usize, methods: usize, fanout: usize) {
    std::fs::create_dir_all(dir).ok();
    let mut cid = 0usize;
    for f in 0..files {
        let mut src = String::from("<?php\n");
        for _ in 0..classes_per_file {
            src.push_str(&format!("class C{cid} {{\n"));
            for m in 0..methods {
                let calls: String = (0..fanout).map(|j| format!("$this->m{j}(); ")).collect();
                src.push_str(&format!("  function m{m}() {{ {calls}}}\n"));
            }
            src.push_str("}\n");
            cid += 1;
        }
        std::fs::write(dir.join(format!("F{f}.php")), src).ok();
    }
}

/// Peak RSS (anonymous, mmap off) of a fresh `greda index` over `dir`.
fn peak_rss_of_index(greda: &Path, dir: &Path, project: &str) -> Result<u64> {
    let mut child = std::process::Command::new(greda)
        .arg("index")
        .arg(dir)
        .args(["--mode", "full", "--project", project])
        .env("GREDA_MMAP_BYTES", "0")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("spawn greda index")?;
    let pid = child.id();
    let mut peak_kb = 0u64;
    loop {
        if let Some(kb) = rss_kb(pid) {
            peak_kb = peak_kb.max(kb);
        }
        match child.try_wait()? {
            Some(_) => break,
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    Ok(peak_kb / 1024)
}

/// Permanent regression: the few-large-files corpus that OOM'd the old design
/// (1129 MB before the byte-budget fix) must index at ≤ 500 MB peak.
fn s1_regression() -> Result<()> {
    println!("measure S1 (few-large-files regression):");
    let greda = sibling_greda()?;
    // 600 files × 50 classes × 10 methods × 10 calls ≈ 330k symbols / 3.3M edges in
    // a few huge op-batches — the exact shape that broke file-count backpressure.
    let dir = std::env::temp_dir().join("greda-regression-few-large");
    let _ = std::fs::remove_dir_all(&dir);
    gen_few_large(&dir, 600, 50, 10, 10);
    let peak = peak_rss_of_index(&greda, &dir, "s1-regression")?;
    eprintln!("  few-large-files: peak {peak} MB (cap 500; old design was 1129 MB)");
    let _ = std::fs::remove_dir_all(&dir);
    write_artefact(
        "s1-rss-regression.json",
        &json!({
            "shape": "600 files x 50 classes x 10 methods x fanout 10 (~330k sym, ~3.3M edges)",
            "peak_rss_mb": peak,
            "old_design_mb": 1129,
            "_doc": "Few-large-files corpus that OOM'd file-count backpressure. Byte-budget \
                     admission (index.rs) must keep peak ≤ 500 MB. If this climbs, S1 red.",
        }),
    )
}

/// Resident set size in KB for `pid` via `ps` (portable across macOS/Linux).
fn rss_kb(pid: u32) -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// Index a corpus into a fresh DB, returning `(wall_ms, nodes, edges)`.
fn time_index(dir: &str) -> Result<(u64, u64, u64)> {
    let root = corpus_root(dir);
    let tmp = tempfile::Builder::new().suffix(".db").tempfile()?;
    let mut store = Store::open(tmp.path())?;
    let t = Instant::now();
    let stats = index::index_project(&root, &mut store)?;
    Ok((
        t.elapsed().as_millis() as u64,
        stats.nodes as u64,
        stats.edges as u64,
    ))
}

/// Pin the referee's expected laravel fixture counts (±5%) once, as a regression
/// anchor. Never overwritten — the first pinned run is the baseline future runs
/// are checked against (build-plan S1: "±tolerance").
fn pin_expected_fixture(nodes: u64, edges: u64) -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/fixtures");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("s1-laravel-expected.json");
    if path.exists() {
        return Ok(());
    }
    let v = json!({ "nodes": nodes, "edges": edges, "tolerance": 0.05 });
    std::fs::write(&path, serde_json::to_string_pretty(&v)?)?;
    println!("  pinned expected fixture {}", path.display());
    Ok(())
}

// ---------------------------------------------------------------------------
// S2 — query totality, query latency, layout determinism.
// ---------------------------------------------------------------------------

fn s2() -> Result<()> {
    println!("measure S2:");
    s2_totality()?;
    s2_query_latency()?;
    s2_layout()?;
    Ok(())
}

/// Run every fixture pattern through the real query engine and count how many
/// hit a parse-error path. The surface is total (ADR-0003), so this must be 0.
fn s2_totality() -> Result<()> {
    let patterns = dataset::parse_jsonl::<Pattern>(&bench_path("patterns.jsonl"))
        .context("load patterns.jsonl")?;
    // An empty but schema-valid graph is enough: totality is about *executing*
    // without a parse/compile error, not about matching rows.
    let store = Store::open_in_memory()?;
    let engine = SqlQueryEngine::new(store.conn())?;

    let total = patterns.len() as u64;
    let mut parse_errors = 0u64;
    for p in &patterns {
        if engine.run(p).is_err() {
            parse_errors += 1;
        }
    }
    write_artefact(
        "s2-totality.json",
        &json!({ "total": total, "parse_errors": parse_errors }),
    )
}

/// Index a real corpus, then time a structural query (p99 over many runs) and a
/// depth-5 recursive trace.
fn s2_query_latency() -> Result<()> {
    let root = corpus_root("laravel-framework");
    let tmp = tempfile::Builder::new().suffix(".db").tempfile()?;
    let mut store = Store::open(tmp.path())?;
    let stats = index::index_project(&root, &mut store)?;
    println!(
        "  indexed laravel: {} files, {} nodes, {} edges",
        stats.files, stats.nodes, stats.edges
    );
    let engine = SqlQueryEngine::new(store.conn())?;

    // p99 of a structural query: Methods in a file region, limited.
    let q = Pattern {
        from: NodeMatch {
            label: Some(greda_core::model::NodeLabel::Method),
            match_: None,
            file: None,
        },
        walk: vec![],
        where_: None,
        return_: vec!["qname".into(), "file".into(), "line".into()],
        limit: Some(50),
    };
    // Warm up (page cache, allocator) before recording — the target is
    // steady-state p99, not first-touch cold pages.
    for _ in 0..200 {
        let _ = engine.run(&q)?;
    }
    let mut micros: Vec<u128> = Vec::with_capacity(2000);
    for _ in 0..2000 {
        let t = Instant::now();
        let _ = engine.run(&q)?;
        micros.push(t.elapsed().as_micros());
    }
    micros.sort_unstable();
    let pct = |p: f64| micros[((micros.len() as f64 * p) as usize).min(micros.len() - 1)];
    let p99 = pct(0.99);
    eprintln!(
        "  latency dist µs: p50={} p90={} p99={} max={}",
        pct(0.50),
        pct(0.90),
        p99,
        micros[micros.len() - 1]
    );

    // Depth-5 trace from a real seed method that has outgoing CALLS.
    let seed: Option<String> = store
        .conn()
        .query_row(
            "SELECT n.qname FROM nodes n JOIN edges e ON e.src = n.id
             WHERE e.edge_type = 'CALLS' AND n.label = 'Method' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    let seed = seed.context("no CALLS edge from a Method found in the indexed graph")?;
    let trace = Pattern {
        from: NodeMatch {
            label: None,
            match_: Some([("qname".to_string(), seed)].into_iter().collect()),
            file: None,
        },
        walk: vec![WalkStep {
            edge: EdgeType::Calls,
            dir: Direction::Out,
            hops: Some("1..5".into()),
            min_provenance: None,
        }],
        where_: None,
        return_: vec![
            "qname".into(),
            "file".into(),
            "line".into(),
            "provenance".into(),
        ],
        limit: Some(200),
    };
    // Median of a few runs — a single run can catch a cold cache page.
    let mut trace_us: Vec<u128> = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let _ = engine.run(&trace)?;
        trace_us.push(t.elapsed().as_micros());
    }
    trace_us.sort_unstable();
    let trace_med = trace_us[trace_us.len() / 2];

    write_artefact(
        "s2-query-latency.json",
        &json!({ "p99_us": p99 as u64, "trace_depth5_us": trace_med as u64 }),
    )
}

/// Run the deterministic Sugiyama layout twice over the same subgraph and dump
/// both; the referee compares them byte-for-byte for determinism (ADR-0007).
fn s2_layout() -> Result<()> {
    let g = sample_subgraph();
    let run1 = positions_json(&Sugiyama.sugiyama(&g));
    let run2 = positions_json(&Sugiyama.sugiyama(&g));
    write_artefact("s2-layout-run1.json", &run1)?;
    write_artefact("s2-layout-run2.json", &run2)
}

/// A small fixed call-DAG for the determinism check.
fn sample_subgraph() -> Subgraph {
    let node = |id: i64| LayoutNode {
        id,
        qname: format!("N{id}"),
    };
    let edge = |src: i64, dst: i64| LayoutEdge {
        src,
        dst,
        edge_type: EdgeType::Calls,
        provenance: Provenance::Lsp,
    };
    Subgraph {
        nodes: (1..=8).map(node).collect(),
        edges: vec![
            edge(1, 2),
            edge(1, 3),
            edge(2, 4),
            edge(3, 4),
            edge(4, 5),
            edge(5, 6),
            edge(2, 6),
            edge(3, 7),
            edge(7, 8),
            edge(6, 8),
        ],
    }
}

fn positions_json(positions: &[greda_core::layout::Position]) -> Value {
    let mut items: Vec<Value> = positions
        .iter()
        .map(|p| json!({ "id": p.id, "layer": p.layer, "x": p.x, "y": p.y }))
        .collect();
    items.sort_by_key(|v| v["id"].as_i64().unwrap_or(0));
    Value::Array(items)
}

// ---------------------------------------------------------------------------
// S3 — MCP annotations + transport handshakes.
// ---------------------------------------------------------------------------

fn s3() -> Result<()> {
    println!("measure S3:");
    s3_annotations()?;
    s3_handshake()
}

/// Introspect the real tool definitions and record which carry
/// `readOnlyHint: true` (mcp-surface.md: 5 of 6; only `greda_projects` is not).
fn s3_annotations() -> Result<()> {
    let read_only: Vec<String> = greda_mcp::tooldefs::all_tools()
        .into_iter()
        .filter(|t| {
            t.annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
                .unwrap_or(false)
        })
        .map(|t| t.name.to_string())
        .collect();
    write_artefact("s3-annotations.json", &json!({ "read_only": read_only }))
}

/// Drive a real `initialize` handshake over both transports and record success.
fn s3_handshake() -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (stdio_ok, http_ok) = rt.block_on(async {
        let stdio_ok = handshake_stdio().await;
        let http_ok = handshake_http().await;
        (stdio_ok, http_ok)
    });
    println!("  stdio_ok={stdio_ok}, http_ok={http_ok}");
    write_artefact(
        "s3-handshake.json",
        &json!({ "stdio_ok": stdio_ok, "http_ok": http_ok }),
    )
}

/// In-process stdio-family handshake: serve the real handler over a tokio duplex
/// and complete initialize with a stock rmcp client (mirrors greda serve --stdio).
async fn handshake_stdio() -> bool {
    use rmcp::ServiceExt;

    let (server_io, client_io) = tokio::io::duplex(16 * 1024);
    let server = tokio::spawn(async move {
        if let Ok(running) = greda_mcp::GredaServer::default().serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    let ok = match ().serve(client_io).await {
        Ok(client) => {
            let named = client
                .peer_info()
                .map(|i| i.server_info.name == "greda-mcp")
                .unwrap_or(false);
            let six = client
                .list_all_tools()
                .await
                .map(|t| t.len() == 6)
                .unwrap_or(false);
            let _ = client.cancel().await;
            named && six
        }
        Err(_) => false,
    };
    server.abort();
    ok
}

/// Loopback HTTP handshake: mount the real Streamable-HTTP router (the same one
/// `serve_http` uses) with a probe Bearer token, then POST an `initialize` and
/// confirm a JSON-RPC result. Uses `http_router` directly rather than
/// `serve_http` — the latter runs the server forever and never returns, and its
/// keystore token is S8's concern, not S3's transport check.
async fn handshake_http() -> bool {
    use std::sync::Arc;

    let addr = greda_mcp::transport::HTTP_ADDR;
    let path = greda_mcp::transport::HTTP_PATH;
    let token = "greda-bench-probe-token".to_string();

    let router = greda_mcp::transport::http_router(Arc::new(token.clone()));
    let Ok(listener) = tokio::net::TcpListener::bind(addr).await else {
        return false;
    };
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    // Give the listener a moment to accept.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;

    let ok = http_initialize(addr, path, &token).await;
    server.abort();
    ok
}

/// POST a single `initialize` and report whether a JSON-RPC result came back.
async fn http_initialize(addr: std::net::SocketAddr, path: &str, token: &str) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "greda-bench", "version": "0" }
        }
    })
    .to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );

    let Ok(mut stream) = tokio::net::TcpStream::connect(addr).await else {
        return false;
    };
    if stream.write_all(req.as_bytes()).await.is_err() {
        return false;
    }
    // The result may arrive as a plain JSON body or an SSE `data:` frame on a
    // connection the server keeps open — so read chunks until the result marker
    // appears or a short deadline passes, rather than waiting for EOF.
    let mut resp = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = std::time::Duration::from_secs(5);
    let started = Instant::now();
    loop {
        let remaining = deadline.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, stream.read(&mut buf)).await {
            Ok(Ok(0)) => break, // clean EOF
            Ok(Ok(n)) => resp.extend_from_slice(&buf[..n]),
            Ok(Err(_)) | Err(_) => break, // socket error or deadline
        }
        let text = String::from_utf8_lossy(&resp);
        if text.contains("\"result\"") || text.contains("greda-mcp") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&resp);
    // A correct Streamable-HTTP initialize returns 200 with the server info in a
    // JSON-RPC result (delivered as JSON or an SSE `data:` frame). The Bearer
    // gate means a wrong/absent token would 401 instead.
    let ok_status = text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/1.1 202");
    let has_result = text.contains("\"result\"") || text.contains("greda-mcp");
    ok_status && has_result
}
