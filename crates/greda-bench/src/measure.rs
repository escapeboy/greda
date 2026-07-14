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
        "s1rss" => s1_rss(),
        "s2" => s2(),
        "s3" => s3(),
        "s4" => s4(),
        "all" => {
            s1()?;
            s2()?;
            s3()?;
            s4()
        }
        other => {
            anyhow::bail!("unknown measure target `{other}` (expected s1|s1rss|s2|s3|s4|all)")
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

/// RSS trajectory over a full linux-kernel index. Samples process RSS on a
/// background thread while the streaming pipeline runs; the referee checks the
/// series is peak ≤ 1.5 GB and not a monotonic climb (benchmark-corpus.md §4).
fn s1_rss() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    println!("measure S1 (RSS trajectory over linux):");
    let root = corpus_root("linux");
    if !root.exists() {
        anyhow::bail!(
            "linux corpus missing at {} — run `cargo run -p greda-bench -- corpus fetch linux`",
            root.display()
        );
    }

    let pid = std::process::id();
    let stop = Arc::new(AtomicBool::new(false));
    let samples: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let t0 = Instant::now();
    let sampler = {
        let stop = Arc::clone(&stop);
        let samples = Arc::clone(&samples);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Some(kb) = rss_kb(pid) {
                    let ms = t0.elapsed().as_millis() as u64;
                    samples
                        .lock()
                        .unwrap()
                        .push(json!({ "t_ms": ms, "rss_bytes": kb * 1024 }));
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        })
    };

    let tmp = tempfile::Builder::new().suffix(".db").tempfile()?;
    let mut store = Store::open(tmp.path())?;
    let stats = index::index_project(&root, &mut store)?;
    stop.store(true, Ordering::Relaxed);
    let _ = sampler.join();
    eprintln!(
        "  linux: {} files, {} nodes, {} edges in {} ms",
        stats.files,
        stats.nodes,
        stats.edges,
        t0.elapsed().as_millis()
    );

    let series = std::mem::take(&mut *samples.lock().unwrap());
    write_artefact("s1-rss-linux.json", &Value::Array(series))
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

/// Map a label's `corpus` field to its checkout directory under `$GREDA_CORPORA`.
fn corpus_dir(corpus: &str) -> String {
    let c = corpus.to_ascii_lowercase();
    if c.contains("laravel") {
        "laravel-framework".into()
    } else if c.contains("firefly") {
        "firefly-iii".into()
    } else if c.contains("django") {
        "django".into()
    } else {
        corpus.to_string()
    }
}

// ---------------------------------------------------------------------------
// S4 — PHP call-edge precision: drive the real LSP resolver over the labelled set.
// ---------------------------------------------------------------------------

fn s4() -> Result<()> {
    use std::collections::BTreeMap;

    use greda_core::semantics::{LspResolver, NodeRef, Resolver};

    use crate::dataset::CallSite;
    use crate::results::CallSitePrediction;

    println!("measure S4:");
    let sites = dataset::parse_jsonl::<CallSite>(&bench_path("php-callsites.jsonl"))?;

    // One resolver (and intelephense server) per corpus root.
    let mut by_corpus: BTreeMap<String, Vec<&CallSite>> = BTreeMap::new();
    for s in &sites {
        by_corpus.entry(corpus_dir(&s.corpus)).or_default().push(s);
    }

    let mut predictions: Vec<CallSitePrediction> = Vec::new();
    for (dir, group) in &by_corpus {
        let root = corpus_root(dir);
        eprintln!(
            "  resolving {} sites via intelephense in {} …",
            group.len(),
            dir
        );
        let resolver = LspResolver::new(root.clone());
        for s in group {
            // Resolve at the *invoked method* token, not the receiver. A call like
            // `Str::studly` or `$this->repo->getRoleByUser` must be probed at the
            // method identifier for the LSP to return `Class::method`; anchoring at
            // the receiver yields only the class. The label's (file,line,symbol)
            // identify *which* call; this picks the right character within it.
            let col = method_col(&root, &s.file, s.line, &s.symbol).unwrap_or(s.col);
            let node = NodeRef {
                id: 0,
                qname: s.symbol.clone(),
                file: s.file.clone(),
                start_line: s.line,
                start_col: col,
                content_hash: None,
            };
            // Only a real type-resolved (lsp) edge counts as a prediction; a
            // heuristic fallback is deliberately reported as "unresolved" (a
            // recall miss), never a precision claim.
            let predicted = resolver
                .resolve(&node)
                .into_iter()
                .find(|e| e.provenance == Provenance::Lsp)
                .map(|e| e.dst_qname);
            predictions.push(CallSitePrediction {
                file: s.file.clone(),
                line: s.line,
                col: s.col,
                predicted_decl_symbol: predicted,
            });
        }
    }

    write_artefact(
        "s4-callsite-eval.json",
        &json!({ "engine": "greda", "predictions": predictions }),
    )
}

/// Column (0-based, byte offset — PHP source is ASCII here) of the invoked method
/// identifier on `line` for a call `symbol`. The method is the identifier after
/// the last `::` or `->`; we locate its occurrence on the source line. `None`
/// (→ caller keeps the label's own column) if the file/line/token isn't found.
fn method_col(root: &Path, file: &str, line: u32, symbol: &str) -> Option<u32> {
    let method = symbol
        .rsplit("::")
        .next()
        .and_then(|s| s.rsplit("->").next())?;
    if method.is_empty() {
        return None;
    }
    let text = std::fs::read_to_string(root.join(file)).ok()?;
    let src_line = text.lines().nth(line.saturating_sub(1) as usize)?;
    src_line.find(method).map(|byte| byte as u32)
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
