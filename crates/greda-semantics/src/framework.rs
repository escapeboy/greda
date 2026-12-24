//! `greda index --framework` — cheap, no-LSP Laravel resolution (ADR-0009).
//!
//! [`LaravelMaps`] already parses a repo's facade/container/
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

use std::path::{Path, PathBuf};

use greda_core::Result;
use greda_core::graph::{GraphWriter, Store};
use greda_core::model::{EdgeRecord, EdgeType, GraphOp, NodeLabel, NodeRecord, Provenance};
use greda_core::parse::{Language, QueryExtractor};

use crate::LaravelMaps;

/// Outcome of a framework-resolution pass, for the CLI summary / bench JSON.
#[derive(Debug, serde::Serialize)]
pub struct FrameworkResolve {
    /// `CALLS` edges written at `Provenance::Facade`.
    pub facade_edges: usize,
    /// PHP files walked.
    pub files: usize,
}

/// Resolve Laravel facade/Eloquent call sites under `root` into `store`, purely
/// from source (no intelephense). Additive: writes `Provenance::Facade` `CALLS`
/// edges alongside the existing syntactic ones.
pub fn resolve_framework(root: &Path, store: &Store) -> Result<FrameworkResolve> {
    let done = resolve_files(root, store, &walk_php(root))?;
    greda_core::schema::set_meta(store.conn(), META_FRAMEWORK, "1")?;
    Ok(done)
}

/// Bring the graph up to date with the source tree ([`greda_core::index::refresh`])
/// and, if this pass ran on it, redo the pass for the files that changed. Returns
/// those files.
pub fn refresh(root: &Path, store: &mut Store) -> Result<Vec<String>> {
    greda_core::index::refresh_with(root, store, |store, changed| {
        let php: Vec<PathBuf> = changed
            .iter()
            .filter(|f| f.ends_with(".php"))
            .filter_map(|f| greda_core::registry::file_in_repo(root, f))
            .collect();
        if !php.is_empty() && was_run(store)? {
            resolve_files(root, store, &php)?;
        }
        Ok(())
    })
}

const META_FRAMEWORK: &str = "framework_pass";

/// Whether [`resolve_framework`] ran on this graph.
pub fn was_run(store: &Store) -> Result<bool> {
    Ok(greda_core::schema::get_meta(store.conn(), META_FRAMEWORK)?.is_some())
}

fn resolve_files(root: &Path, store: &Store, files: &[PathBuf]) -> Result<FrameworkResolve> {
    let maps = LaravelMaps::build(root);

    let extractor = QueryExtractor::new(Language::Php);
    let mut writer = GraphWriter::default();
    let mut facade_edges = 0usize;
    let real_root = root.canonicalize()?;
    for file in files {
        let rel = match file.strip_prefix(root) {
            Ok(_) => greda_core::index::rel_path(root, file),
            Err(_) => greda_core::index::rel_path(&real_root, file),
        };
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
        if rel.starts_with("routes/") {
            write_routes(&mut writer, store, &String::from_utf8_lossy(&src), &rel)?;
        }
    }
    writer.finish(store.conn())?;

    Ok(FrameworkResolve {
        facade_edges,
        files: files.len(),
    })
}

/// A `Route` node per registration in a `routes/` file, with a `HANDLES` edge to
/// the controller method if the registration names one.
fn write_routes(writer: &mut GraphWriter, store: &Store, src: &str, file: &str) -> Result<()> {
    let imports = crate::laravel::use_map(src);
    for route in greda_core::routes::extract_from_source(src, file) {
        let qname = format!("{} /{}", route.method, route.path.trim_start_matches('/'));
        writer.apply(
            store.conn(),
            &GraphOp::Node(NodeRecord {
                qname: qname.clone(),
                label: NodeLabel::Route,
                file: file.to_string(),
                start_line: route.line as u32,
                end_line: route.line as u32,
                content_hash: None,
            }),
        )?;
        let Some((class, method)) = route.handler.split_once("::") else {
            continue;
        };
        let class = imports.get(class).map_or(class, String::as_str);
        writer.apply(
            store.conn(),
            &GraphOp::Edge(EdgeRecord {
                src_qname: qname,
                dst_qname: format!("{}::{method}", class.trim_start_matches('\\')),
                edge_type: EdgeType::Handles,
                provenance: Provenance::Syntactic,
                confidence: 1.0,
            }),
        )?;
    }
    Ok(())
}

const SKIP: &[&str] = &[".git", "node_modules", "vendor", "target", ".greda"];

/// PHP files under `root`, skipping vendored / VCS / build directories.
pub fn walk_php(root: &Path) -> Vec<PathBuf> {
    greda_core::index::php_files(root, SKIP)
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
        let store = Store::open_in_memory().unwrap();

        let result = resolve_framework(dir.path(), &store).unwrap();
        assert_eq!(result.facade_edges, 2);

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

    #[test]
    fn refresh_redoes_the_pass_for_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        write_fixture(dir.path());
        let mut store = Store::open_in_memory().unwrap();
        greda_core::index::index_project(dir.path(), &mut store).unwrap();
        greda_core::index::mark_indexed(store.conn(), std::time::UNIX_EPOCH).unwrap();
        resolve_framework(dir.path(), &store).unwrap();
        let facade = |s: &Store| -> i64 {
            s.conn()
                .query_row(
                    "SELECT count(*) FROM edges WHERE provenance = 'facade'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(facade(&store), 2);
        assert!(!refresh(dir.path(), &mut store).unwrap().is_empty());
        assert_eq!(facade(&store), 2, "a refreshed file keeps its facade edges");
    }

    #[test]
    fn routes_become_nodes_that_point_at_their_handler() {
        let dir = tempfile::tempdir().unwrap();
        write_fixture(dir.path());
        std::fs::create_dir_all(dir.path().join("routes")).unwrap();
        std::fs::write(
            dir.path().join("routes/web.php"),
            "<?php\nuse App\\Http\\Controllers\\PostController;\n\
             Route::get('posts', [PostController::class, 'index']);\n",
        )
        .unwrap();
        let mut store = Store::open_in_memory().unwrap();
        greda_core::index::index_project(dir.path(), &mut store).unwrap();
        resolve_framework(dir.path(), &store).unwrap();
        let (route, line, handler, file): (String, i64, String, String) = store
            .conn()
            .query_row(
                "SELECT s.qname, s.start_line, d.qname, d.file FROM edges e
                   JOIN nodes s ON s.id = e.src JOIN nodes d ON d.id = e.dst
                  WHERE e.edge_type = 'HANDLES' AND s.label = 'Route'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((route.as_str(), line), ("GET /posts", 3));
        assert_eq!(handler, "App\\Http\\Controllers\\PostController::index");
        assert_eq!(file, "app/Http/Controllers/PostController.php");
    }
}
