//! `greda emit-s4` — the ENGINE produces S4 call-edge predictions.
//!
//! Moved out of the referee (greda-bench) on purpose: the system under test may
//! not live in the crate that scores it (M0 integrity boundary). This drives the
//! real `greda-semantics` resolver (intelephense) over the labelled call-site set
//! and writes raw predictions to `bench/results/s4-callsite-eval.json`. The
//! referee then scores those predictions against the INDEPENDENT oracle.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use greda_core::model::Provenance;
use greda_semantics::{LaravelMaps, LspResolver, NodeRef, Resolver};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// One labelled call site (the subset of `bench/php-callsites.jsonl` this needs).
#[derive(Debug, Deserialize)]
struct CallSite {
    file: String,
    line: u32,
    col: u32,
    symbol: String,
    corpus: String,
}

/// One prediction, keyed by the label's own `(file,line,col)` so the referee can
/// join it against the ground truth.
#[derive(Debug, Serialize)]
struct Prediction {
    file: String,
    line: u32,
    col: u32,
    predicted_decl_symbol: Option<String>,
    /// The ADR-0009 tier that produced a CONCRETE rewrite (`facade`/`container`/
    /// `eloquent`), or `None` when the prediction is the honest LSP fallback
    /// (facade-class / interface) or unresolved. Lets the referee split
    /// covered-fraction from fallback-rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    via: Option<String>,
}

fn repo_root() -> PathBuf {
    // crates/greda-cli/../.. = repo root.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .to_path_buf()
}

fn corpus_root(dir: &str) -> PathBuf {
    let base = std::env::var("GREDA_CORPORA")
        .unwrap_or_else(|_| "/Users/katsarov/htdocs/greda-corpora".to_string());
    PathBuf::from(base).join(dir)
}

fn corpus_dir(corpus: &str) -> String {
    let c = corpus.to_ascii_lowercase();
    if c.contains("laravel") {
        "laravel-framework".into()
    } else if c.contains("firefly") {
        "firefly-iii".into()
    } else if c.contains("monica") {
        "monica".into()
    } else if c.contains("cachet") {
        "cachet".into()
    } else if c.contains("django") {
        "django".into()
    } else {
        corpus.to_string()
    }
}

/// Column of the invoked-method identifier (after the last `::`/`->`) on `line`.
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
    src_line.find(method).map(|b| b as u32)
}

/// Read `bench/php-callsites.jsonl`, skipping blank and `#` comment lines.
fn load_sites(path: &Path) -> Result<Vec<CallSite>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let mut sites = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        sites.push(serde_json::from_str(t).with_context(|| format!("parse: {t}"))?);
    }
    Ok(sites)
}

/// Drive the resolver over the labelled set and write the predictions artefact.
pub fn run() -> Result<()> {
    let root = repo_root();
    let sites = load_sites(&root.join("bench/php-callsites.jsonl"))?;

    let mut by_corpus: BTreeMap<String, Vec<&CallSite>> = BTreeMap::new();
    for s in &sites {
        by_corpus.entry(corpus_dir(&s.corpus)).or_default().push(s);
    }

    let mut predictions: Vec<Prediction> = Vec::new();
    for (dir, group) in &by_corpus {
        let croot = corpus_root(dir);
        eprintln!(
            "resolving {} sites via intelephense in {dir} …",
            group.len()
        );
        let resolver = LspResolver::new(croot.clone());
        // ADR-0009: parse the app's Laravel DI wiring once per corpus for the
        // post-LSP concrete rewrite. Independent of the runtime oracle (parsed
        // from source), so the referee boundary holds.
        let maps = LaravelMaps::build(&croot);
        let (nc, nf, nm) = maps.stats();
        eprintln!("  laravel maps: {nc} container bindings, {nf} facades, {nm} models");
        for s in group {
            // Probe the invoked-method token, not the receiver (see method_col).
            let col = method_col(&croot, &s.file, s.line, &s.symbol).unwrap_or(s.col);
            let node = NodeRef {
                id: 0,
                qname: s.symbol.clone(),
                file: s.file.clone(),
                start_line: s.line,
                start_col: col,
                content_hash: None,
            };
            // Only a real lsp-tier edge counts as the LSP result; heuristic → none.
            let lsp_dst = resolver
                .resolve(&node)
                .into_iter()
                .find(|e| e.provenance == Provenance::Lsp)
                .map(|e| e.dst_qname);
            // Post-LSP rewrite to the concrete (tagged via), else honest fallback to
            // the LSP facade-class/interface edge — never a guessed concrete.
            let (predicted, via) = match maps.rewrite(&s.symbol, lsp_dst.as_deref()) {
                Some((concrete, v)) => (Some(concrete), Some(v.as_str().to_string())),
                None => (lsp_dst, None),
            };
            predictions.push(Prediction {
                file: s.file.clone(),
                line: s.line,
                col: s.col,
                predicted_decl_symbol: predicted,
                via,
            });
        }
    }

    let out_dir = root.join("bench/results");
    std::fs::create_dir_all(&out_dir)?;
    let out = out_dir.join("s4-callsite-eval.json");
    let payload = json!({ "engine": "greda", "predictions": predictions });
    std::fs::write(&out, serde_json::to_string_pretty(&payload)?)?;
    println!("wrote {}", out.display());
    Ok(())
}
