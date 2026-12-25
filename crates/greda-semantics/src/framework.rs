//! The PHP pass: which method each call reaches, from source and without a language
//! server (ADR-0009).
//!
//! The structural graph knows a call by its bare name. This pass adds an edge to the
//! real method wherever the source says which one it is:
//!   - [`php_types`](crate::php_types) follows declared types to the receiver's class
//!     (`Provenance::Typed`);
//!   - [`LaravelMaps`] turns a facade into the class behind it, and `Model::create` into
//!     `Illuminate\Database\Eloquent\Builder::create` (`Provenance::Facade`).
//!
//! Once every call behind a bare-name edge is answered, that edge goes. What is left at
//! `syntactic` is a call whose receiver is not declared anywhere.

use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use greda_core::Result;
use greda_core::graph::{GraphWriter, Store};
use greda_core::model::{EdgeRecord, EdgeType, GraphOp, NodeLabel, NodeRecord, Provenance};
use greda_core::parse::{Language, QueryExtractor};
use greda_core::trace::CALLS_RESOLVED;
use rayon::prelude::*;

use crate::LaravelMaps;
use crate::php_types::{Call, Project};

/// Outcome of a framework-resolution pass, for the CLI summary / bench JSON.
#[derive(Debug, serde::Serialize)]
pub struct FrameworkResolve {
    /// `CALLS` edges written at `Provenance::Facade`.
    pub facade_edges: usize,
    /// `CALLS` edges written at `Provenance::Typed`.
    pub typed_edges: usize,
    /// PHP files walked.
    pub files: usize,
}

/// Resolve the calls of every PHP file under `root` into `store`.
pub fn resolve_framework(root: &Path, store: &Store) -> Result<FrameworkResolve> {
    let read = read_calls(root, &walk_php(root))?;
    write_sharing(store, &read)?;
    let done = write_all(store, read)?;
    greda_core::schema::set_meta(store.conn(), CALLS_RESOLVED, "1")?;
    Ok(done)
}

/// Bring the graph up to date with the source tree ([`greda_core::index::refresh`]),
/// this pass included. Returns the files that had changed.
pub fn refresh(root: &Path, store: &mut Store) -> Result<Vec<String>> {
    greda_core::index::refresh_with(root, store, |store, changed| {
        after_change(root, store, changed)
    })
}

/// Redo the pass, if it ran on this graph, for `changed` (already re-indexed) and for
/// every file whose calls the change redirected.
pub fn after_change(root: &Path, store: &mut Store, changed: &[String]) -> Result<()> {
    if !was_run(store)? {
        return Ok(());
    }
    let mut declarations = false;
    for file in changed {
        let src = std::fs::read(root.join(file)).unwrap_or_default();
        declarations |= sets_wiring(file, &src) || file.starts_with("routes/");
        if file.ends_with(".php") {
            let old = greda_core::schema::get_meta(store.conn(), &shape_key(file))?;
            let new = shape(&src);
            if old.as_ref() != Some(&new) {
                declarations = true;
                greda_core::schema::set_meta(store.conn(), &shape_key(file), &new)?;
            }
        }
    }
    let is_changed = |rel: &String| changed.contains(rel);
    let mut read = if declarations {
        // Who a declaration matters to is not worth guessing: reading every file again
        // is cheap, and only those with another answer are written.
        read_calls(root, &walk_php(root))?
    } else {
        let files = with_sharing(store, changed.iter().cloned().collect())?;
        let paths: Vec<PathBuf> = files
            .iter()
            .filter(|f| f.ends_with(".php"))
            .filter_map(|f| greda_core::registry::file_in_repo(root, f))
            .collect();
        if paths.is_empty() {
            return Ok(());
        }
        read_calls(root, &paths)?
    };
    let mut stale = with_sharing(store, changed.iter().cloned().collect())?;
    if declarations {
        write_sharing(store, &read)?;
    }
    for r in &read {
        let known = greda_core::schema::get_meta(store.conn(), &calls_key(&r.file))?;
        if is_changed(&r.file) || known.as_ref() != Some(&r.hash) {
            stale.insert(r.file.clone());
        }
    }
    // Two route files can register one path, which is one node with an edge from each.
    if stale.iter().any(|f| f.starts_with("routes/")) {
        let routes = read.iter().filter(|r| r.routes.is_some());
        stale.extend(routes.map(|r| r.file.clone()));
    }
    // Files that declare one name share its node, so they are written together.
    let stale = with_sharing(store, stale)?;
    read.retain(|r| stale.contains(&r.file));
    let alone = stale.iter().all(is_changed);
    let mut dependents: Vec<String> = stale.into_iter().collect();
    dependents.sort();
    if alone {
        dependents.clear();
    }
    for file in &dependents {
        store.conn().execute(
            "DELETE FROM edges WHERE src IN (SELECT id FROM nodes WHERE file = ?1)",
            [file],
        )?;
    }
    // Brings back the edges by bare name that the last pass had answered.
    greda_core::index::reindex_files(root, &dependents, store)?;
    write_all(store, read)?;
    Ok(())
}

fn sharing_key(file: &str) -> String {
    format!("sharing:{file}")
}

/// The files that declare a class or function `file` declares too.
fn sharing(store: &Store, file: &str) -> Result<Vec<String>> {
    let stored = greda_core::schema::get_meta(store.conn(), &sharing_key(file))?;
    Ok(stored
        .map(|files| files.lines().map(str::to_string).collect())
        .unwrap_or_default())
}

/// `files`, and all that share a declaration with one of them, directly or not.
fn with_sharing(store: &Store, mut files: HashSet<String>) -> Result<HashSet<String>> {
    let mut queue: Vec<String> = files.iter().cloned().collect();
    while let Some(file) = queue.pop() {
        for other in sharing(store, &file)? {
            if files.insert(other.clone()) {
                queue.push(other);
            }
        }
    }
    Ok(files)
}

/// `read`: every PHP file.
fn write_sharing(store: &Store, read: &[Resolved]) -> Result<()> {
    let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for r in read {
        for name in &r.declares {
            by_name.entry(name).or_default().push(&r.file);
        }
    }
    let mut shared: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for files in by_name.values().filter(|f| f.len() > 1) {
        for file in files {
            let others = shared.entry(file).or_default();
            others.extend(files.iter().filter(|f| *f != file));
        }
    }
    store
        .conn()
        .execute("DELETE FROM greda_meta WHERE key LIKE 'sharing:%'", [])?;
    for (file, mut others) in shared {
        others.sort_unstable();
        others.dedup();
        greda_core::schema::set_meta(store.conn(), &sharing_key(file), &others.join("\n"))?;
    }
    Ok(())
}

/// Whether [`LaravelMaps`] can read something from `file`.
fn sets_wiring(file: &str, src: &[u8]) -> bool {
    let src = String::from_utf8_lossy(src);
    file.starts_with("config/")
        || file.contains("Provider")
        || src.contains("getFacadeAccessor")
        || src.contains("$this->app->")
}

/// [`greda_core::blast::compute_since`] on a graph kept up to date by this pass.
pub fn blast_radius(
    root: &Path,
    store: &mut Store,
    since: Option<&str>,
    floor: Provenance,
) -> Result<greda_core::blast::BlastRadius> {
    greda_core::blast::compute_with(root, store, since, floor, |store, changed| {
        after_change(root, store, changed)
    })
}

fn shape_key(file: &str) -> String {
    format!("shape:{file}")
}

fn calls_key(file: &str) -> String {
    format!("calls:{file}")
}

fn shape(src: &[u8]) -> String {
    format!("{:x}", Project::shape(src))
}

/// Whether [`resolve_framework`] ran on this graph.
pub fn was_run(store: &Store) -> Result<bool> {
    greda_core::trace::calls_resolved(store.conn())
}

fn read_calls(root: &Path, files: &[PathBuf]) -> Result<Vec<Resolved>> {
    let (maps, project) = rayon::join(|| LaravelMaps::build(root), || read_project(root));
    let extractor = QueryExtractor::new(Language::Php);
    let real_root = root.canonicalize()?;
    Ok(files
        .par_iter()
        .filter_map(|file| {
            let rel = match file.strip_prefix(root) {
                Ok(_) => greda_core::index::rel_path(root, file),
                Err(_) => greda_core::index::rel_path(&real_root, file),
            };
            let src = std::fs::read(file).ok()?;
            let calls: Vec<(Call, Provenance)> = project
                .calls(&src, &rel, &extractor, &maps)
                .into_iter()
                .map(|call| place(call, &project, &maps))
                .collect();
            let mut hash = std::hash::DefaultHasher::new();
            format!("{calls:?}").hash(&mut hash);
            Some(Resolved {
                calls,
                hash: format!("{:x}", hash.finish()),
                shape: shape(&src),
                declares: Project::declared_in(&src),
                routes: rel
                    .starts_with("routes/")
                    .then(|| String::from_utf8_lossy(&src).into_owned()),
                file: rel,
            })
        })
        .collect())
}

fn write_all(store: &Store, read: Vec<Resolved>) -> Result<FrameworkResolve> {
    // One transaction: nobody sees half of it, and thousands of small commits are slow.
    let own_transaction = store.conn().is_autocommit();
    if own_transaction {
        store.conn().execute_batch("BEGIN")?;
    }
    let done = write(store, read);
    if own_transaction {
        store
            .conn()
            .execute_batch(if done.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
    }
    done
}

fn write(store: &Store, read: Vec<Resolved>) -> Result<FrameworkResolve> {
    let files = read.len();
    let mut writer = GraphWriter::default();
    let (mut facade_edges, mut typed_edges) = (0usize, 0usize);
    // (caller, name) → whether every such call was resolved.
    let mut by_name: BTreeMap<(String, String), bool> = BTreeMap::new();
    for Resolved {
        file,
        calls,
        hash,
        shape,
        routes,
        declares: _,
    } in read
    {
        // A caller often makes the same call several times.
        let mut seen = HashSet::new();
        for (call, provenance) in calls {
            match provenance {
                Provenance::Facade => facade_edges += call.targets.len(),
                _ => typed_edges += call.targets.len(),
            }
            if let Some(name) = call.name {
                *by_name.entry((call.src.clone(), name)).or_insert(true) &= call.complete;
            }
            let confidence = if call.targets.len() > 1 { 0.7 } else { 0.9 };
            for dst in call.targets {
                if !seen.insert((call.src.clone(), dst.clone(), provenance.as_str())) {
                    continue;
                }
                writer.apply(
                    store.conn(),
                    &GraphOp::Edge(EdgeRecord {
                        src_qname: call.src.clone(),
                        dst_qname: dst,
                        edge_type: EdgeType::Calls,
                        provenance,
                        confidence,
                    }),
                )?;
            }
        }
        if let Some(src) = routes {
            write_routes(&mut writer, store, &src, &file)?;
        }
        greda_core::schema::set_meta(store.conn(), &calls_key(&file), &hash)?;
        greda_core::schema::set_meta(store.conn(), &shape_key(&file), &shape)?;
    }
    writer.finish(store.conn())?;
    drop_answered(store, &by_name)?;
    greda_core::graph::derive_test_edges(store.conn())?;

    Ok(FrameworkResolve {
        facade_edges,
        typed_edges,
        files,
    })
}

/// One file, read.
struct Resolved {
    file: String,
    calls: Vec<(Call, Provenance)>,
    /// Of `calls`.
    hash: String,
    shape: String,
    /// Its classes and functions.
    declares: Vec<String>,
    /// The source, if it registers routes.
    routes: Option<String>,
}

/// The maps go by a class's short name, so a declaration in the repository is the
/// better answer.
fn place(mut call: Call, project: &Project, maps: &LaravelMaps) -> (Call, Provenance) {
    if !call.targets.iter().any(|t| project.declares(t))
        && let (Some(receiver), Some(name)) = (&call.receiver, &call.name)
        && let Some((dst, _via)) = maps.rewrite(&format!("{receiver}::{name}"), None)
    {
        call.targets = vec![dst];
        call.complete = true;
        return (call, Provenance::Facade);
    }
    let provenance = if call.name.is_none() && !call.complete {
        Provenance::Syntactic
    } else {
        Provenance::Typed
    };
    (call, provenance)
}

fn read_project(root: &Path) -> Project {
    let mut files = walk_php(root);
    files.sort();
    let sources: Vec<Vec<u8>> = files
        .par_iter()
        .map(|f| std::fs::read(f).unwrap_or_default())
        .collect();
    Project::read(&sources)
}

/// Remove the edges that only know a method's name, where every call behind them now
/// has an edge to the real method.
fn drop_answered(store: &Store, by_name: &BTreeMap<(String, String), bool>) -> Result<()> {
    let conn = store.conn();
    let mut drop = conn.prepare(
        "DELETE FROM edges
          WHERE edge_type IN ('CALLS', 'TESTS') AND provenance = 'syntactic'
            AND src IN (SELECT id FROM nodes WHERE qname = ?1 AND file LIKE '%.php')
            AND dst IN (SELECT id FROM nodes WHERE qname = ?2)",
    )?;
    for ((src, name), answered) in by_name {
        if *answered {
            drop.execute([src, name])?;
        }
    }
    conn.execute(
        "DELETE FROM nodes WHERE file = ''
            AND NOT EXISTS (SELECT 1 FROM edges WHERE dst = nodes.id)
            AND NOT EXISTS (SELECT 1 FROM edges WHERE src = nodes.id)",
        [],
    )?;
    Ok(())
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

/// The PHP files the index reads. Others, such as compiled Blade views, would only add
/// callers that are not source.
pub fn walk_php(root: &Path) -> Vec<PathBuf> {
    let mut files = greda_core::index::php_files(root, SKIP);
    files.retain(|f| greda_core::index::is_indexed_path(&greda_core::index::rel_path(root, f)));
    files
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
    fn a_compiled_view_is_not_a_caller() {
        let dir = tempfile::tempdir().unwrap();
        write_fixture(dir.path());
        for generated in ["storage/framework/views", "bootstrap/cache"] {
            let at = dir.path().join(generated);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("a.php"), "<?php \\App\\Models\\Post::create([]);\n").unwrap();
        }
        let store = Store::open_in_memory().unwrap();
        resolve_framework(dir.path(), &store).unwrap();
        let generated: i64 = store
            .conn()
            .query_row(
                "SELECT count(*) FROM nodes WHERE qname LIKE '%a.php'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(generated, 0);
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

    /// A class in two files is one node, so an edit of one file must not drop the
    /// edges of the other.
    #[test]
    fn files_that_share_a_class_are_refreshed_together() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str, age: u64| {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("<?php\nnamespace App;\n{body}\n")).unwrap();
            let time = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(time).unwrap();
        };
        write("A.php", "class A { function run() {} }", 100);
        write(
            "b1.php",
            "class C { function go(A $a) { $a->run(); } }",
            100,
        );
        let b2 = "class C { function go($a) { $a->run(); } } class D {}";
        write("b2.php", b2, 100);
        let b3 = "class D {} class Solo { function go(A $a) { $a->run(); } }";
        write("b3.php", b3, 100);
        let mut store = Store::open_in_memory().unwrap();
        greda_core::index::index_project(dir.path(), &mut store).unwrap();
        greda_core::index::mark_indexed(
            store.conn(),
            std::time::SystemTime::now() - std::time::Duration::from_secs(50),
        )
        .unwrap();
        resolve_framework(dir.path(), &store).unwrap();
        let calls = |store: &Store| -> Vec<String> {
            let hits = greda_core::trace::callees(store.conn(), "App\\C::go").unwrap();
            let mut names: Vec<_> = hits.into_iter().map(|h| h.qname).collect();
            names.sort();
            names
        };
        assert_eq!(calls(&store), ["App\\A::run", "run"]);
        write(
            "b1.php",
            "class C { function go(A $a) { $a->run(); $x = 1; } }",
            0,
        );
        assert_eq!(refresh(dir.path(), &mut store).unwrap(), ["b1.php"]);
        assert_eq!(calls(&store), ["App\\A::run", "run"]);
        let solo = greda_core::trace::callees(store.conn(), "App\\Solo::go").unwrap();
        assert_eq!(solo[0].qname, "App\\A::run");
    }

    #[test]
    fn a_changed_declaration_updates_the_files_that_use_it() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| {
            std::fs::write(
                dir.path().join(name),
                format!("<?php\nnamespace App;\n{body}\n"),
            )
            .unwrap()
        };
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        write("Pay.php", "class Pay { function run() {} }");
        write(
            "Page.php",
            "class Page { function show(Pay $p) { $p->run(); $p->go(); } }",
        );
        let mut store = Store::open_in_memory().unwrap();
        greda_core::index::index_project(dir.path(), &mut store).unwrap();
        greda_core::index::mark_indexed(store.conn(), std::time::SystemTime::now()).unwrap();
        resolve_framework(dir.path(), &store).unwrap();
        for file in ["Pay.php", "Page.php"] {
            let file = std::fs::File::options()
                .write(true)
                .open(dir.path().join(file))
                .unwrap();
            file.set_modified(old).unwrap();
        }
        let calls = |store: &Store| -> Vec<(String, bool)> {
            greda_core::trace::callees(store.conn(), "App\\Page::show")
                .unwrap()
                .into_iter()
                .map(|h| (h.qname, h.exact))
                .collect()
        };
        assert_eq!(
            calls(&store),
            [("App\\Pay::run".into(), true), ("go".into(), false)]
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
        write("Pay.php", "class Pay { function go() {} }");
        assert_eq!(refresh(dir.path(), &mut store).unwrap(), ["Pay.php"]);
        assert_eq!(
            calls(&store),
            [("App\\Pay::go".into(), true), ("run".into(), false)]
        );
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
