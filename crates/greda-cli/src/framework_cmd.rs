//! `greda index --framework` — cheap, no-LSP Laravel resolution (ADR-0009).
//!
//! `greda_semantics::LaravelMaps` already parses a repo's facade/container/
//! Eloquent-model wiring from source. Its `rewrite(symbol, lsp_dst)` with
//! `lsp_dst = None` resolves a bare `Receiver::method` call using only the
//! receiver basename + method name — no language server needed:
//!   - Eloquent magic (`Model::create`) → `Illuminate\Database\Eloquent\Builder::create`.
//!   - A facade alias (`Log::warning`) → the concrete class the facade is bound to.
//!
//! This pass walks every PHP file, recovers each static-call's receiver (lane A's
//! `CallSite::receiver`), and asks the maps to resolve it. A hit is written as an
//! additional `CALLS` edge at `Provenance::Facade` — additive, never pruning the
//! syntactic bare-name edge (the Overview already excludes those stubs).

use std::path::Path;

use anyhow::{Context, Result};
use greda_core::graph::{GraphWriter, Store};
use greda_core::model::{EdgeRecord, EdgeType, GraphOp, Provenance};
use greda_core::parse::{Language, QueryExtractor};
use greda_semantics::LaravelMaps;

use crate::resolve_cmd::walk_php;

/// Outcome of a framework-resolution pass, for the CLI summary / bench JSON.
#[derive(Debug, serde::Serialize)]
pub struct FrameworkResolve {
    /// `CALLS` edges written at `Provenance::Facade`.
    pub facade_edges: usize,
    /// PHP files walked.
    pub files: usize,
    /// Always `true`: this pass never needs a language server.
    pub lsp_available: bool,
}

/// Resolve Laravel facade/Eloquent call sites under `root` against `db`, purely
/// from source (no intelephense). Additive: writes `Provenance::Facade` `CALLS`
/// edges alongside the existing syntactic ones.
pub fn resolve_framework(root: &Path, db: &Path) -> Result<FrameworkResolve> {
    let store = Store::open(db).with_context(|| format!("open {}", db.display()))?;
    let maps = LaravelMaps::build(root);
    let files = walk_php(root);
    eprintln!(
        "greda index --framework: resolving Laravel facade/Eloquent calls over {} PHP files …",
        files.len()
    );

    let extractor = QueryExtractor::new(Language::Php);
    let mut writer = GraphWriter::default();
    let mut facade_edges = 0usize;
    for file in &files {
        let rel = file
            .strip_prefix(root)
            .unwrap_or(file)
            .to_string_lossy()
            .into_owned();
        let Ok(src) = std::fs::read(file) else {
            continue;
        };
        for cs in extractor.call_sites_in(&src, &rel) {
            let Some(receiver) = &cs.receiver else {
                continue;
            };
            let symbol = format!("{receiver}::{}", cs.name);
            if let Some((dst, _via)) = maps.rewrite(&symbol, None) {
                writer.apply(
                    store.conn(),
                    &GraphOp::Edge(EdgeRecord {
                        src_qname: cs.enclosing_qname.clone(),
                        dst_qname: dst,
                        edge_type: EdgeType::Calls,
                        provenance: Provenance::Facade,
                        confidence: 0.9,
                    }),
                )?;
                facade_edges += 1;
            }
        }
    }
    writer.finish(store.conn())?;
    eprintln!("greda index --framework: {facade_edges} facade/eloquent CALLS edges written");

    Ok(FrameworkResolve {
        facade_edges,
        files: files.len(),
        lsp_available: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    /// A tiny Laravel-shaped fixture: a facade with a fully-qualified accessor
    /// (no container binding needed — `resolve_accessor` returns a `::class`
    /// accessor with a `\` in it as-is), a config alias for it, an Eloquent
    /// model, and one controller calling both through their bare names.
    fn write_fixture(root: &std::path::Path) {
        let write = |rel: &str, contents: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        write(
            "app/Facades/MyLog.php",
            r#"<?php
namespace App\Facades;

class MyLog extends Facade
{
    protected static function getFacadeAccessor()
    {
        return \App\Services\ConcreteLogger::class;
    }
}
"#,
        );
        write(
            "config/app.php",
            r#"<?php
return [
    'aliases' => [
        'MyLog' => \App\Facades\MyLog::class,
    ],
];
"#,
        );
        write(
            "app/Models/Post.php",
            r#"<?php
namespace App\Models;

class Post extends Model
{
}
"#,
        );
        write(
            "app/Http/Controllers/PostController.php",
            r#"<?php
namespace App\Http\Controllers;

class PostController
{
    public function index()
    {
        MyLog::info('listing');
        Post::create(['title' => 'x']);
    }
}
"#,
        );
    }

    #[test]
    fn resolve_framework_writes_facade_and_eloquent_edges() {
        let dir = tempfile::tempdir().unwrap();
        write_fixture(dir.path());
        let db = dir.path().join("project.db");

        let result = resolve_framework(dir.path(), &db).unwrap();
        assert_eq!(result.facade_edges, 2);
        assert!(result.lsp_available);

        let store = Store::open(&db).unwrap();
        let mut stmt = store
            .conn()
            .prepare(
                "SELECT s.qname, d.qname
                   FROM edges e
                   JOIN nodes s ON s.id = e.src
                   JOIN nodes d ON d.id = e.dst
                  WHERE e.provenance = 'facade'
                  ORDER BY d.qname",
            )
            .unwrap();
        let rows: Vec<(String, String)> = stmt
            .query_map(params![], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        drop(stmt);

        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .any(|(_, dst)| dst == "App\\Services\\ConcreteLogger::info")
        );
        assert!(
            rows.iter()
                .any(|(_, dst)| dst == "Illuminate\\Database\\Eloquent\\Builder::create")
        );
        assert!(
            rows.iter()
                .all(|(src, _)| src == "App\\Http\\Controllers\\PostController::index")
        );
    }
}
