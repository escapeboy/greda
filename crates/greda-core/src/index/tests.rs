use std::path::{Path, PathBuf};

use super::*;
use crate::graph::Store;

/// A throwaway temp dir that removes itself on drop.
struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("greda-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        TmpDir(dir)
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn count(store: &Store, sql: &str) -> i64 {
    store.conn().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn indexes_php_project_end_to_end() {
    let tmp = TmpDir::new("e2e");
    tmp.write(
        "src/OrderService.php",
        r#"<?php
namespace App\Services;
class OrderService {
    public function run(): void {
        $this->load();
    }
    private function load(): void {}
}
"#,
    );
    tmp.write(
        "src/Repo.php",
        r#"<?php
namespace App\Data;
class Repo extends Base {
    public function all(): array { return []; }
}
"#,
    );
    // A skipped directory must not be indexed.
    tmp.write("vendor/ignored.php", "<?php class Ignored {}\n");

    let mut store = Store::open_in_memory().unwrap();
    let stats = index_project(tmp.path(), &mut store).unwrap();

    assert_eq!(stats.files, 2, "vendor/ was skipped");
    assert_eq!(stats.nodes, count(&store, "SELECT count(*) FROM nodes"));
    assert_eq!(stats.edges, count(&store, "SELECT count(*) FROM edges"));

    // Two real classes, three real methods, two files.
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE label='Class' AND file<>''"
        ),
        2
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE label='Method' AND file<>''"
        ),
        3
    );
    assert_eq!(
        count(&store, "SELECT count(*) FROM nodes WHERE label='File'"),
        2
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE qname='App\\Services\\OrderService' AND label='Class'"
        ),
        1
    );

    // Ignored class from vendor/ is absent.
    assert_eq!(
        count(&store, "SELECT count(*) FROM nodes WHERE qname='Ignored'"),
        0
    );

    // Structural edges landed.
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM edges WHERE edge_type='DEFINES_METHOD'"
        ),
        3
    );
    assert!(
        count(
            &store,
            "SELECT count(*) FROM edges WHERE edge_type='DEFINES'"
        ) >= 2
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM edges WHERE edge_type='INHERITS'"
        ),
        1
    );
    // Everything is syntactic tier.
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM edges WHERE provenance<>'syntactic'"
        ),
        0
    );
}

#[test]
fn stub_node_is_upgraded_when_definition_arrives() {
    // A bare top-level call and its matching top-level definition unify to one
    // node regardless of which file the writer sees first.
    let tmp = TmpDir::new("stub");
    tmp.write("def.php", "<?php function foo() {}\n");
    tmp.write("use.php", "<?php foo();\n");

    let mut store = Store::open_in_memory().unwrap();
    index_project(tmp.path(), &mut store).unwrap();

    // Exactly one `foo`, and it is the real definition (located), not a stub.
    assert_eq!(
        count(&store, "SELECT count(*) FROM nodes WHERE qname='foo'"),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE qname='foo' AND file<>''"
        ),
        1
    );
    // The call edge from use.php resolves to it.
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM edges e JOIN nodes s ON e.src=s.id JOIN nodes d ON e.dst=d.id
             WHERE e.edge_type='CALLS' AND s.qname='use.php' AND d.qname='foo'"
        ),
        1
    );
}

/// Smoke test against the pinned laravel/framework corpus. Skipped (not failed)
/// when the corpus is absent, so CI without it stays green; run locally with the
/// clone present to sanity-check plausible extraction at scale.
///
/// Corpus: github.com/laravel/framework @ e565520a11aca1c17e4162ce1d9ef626ae71d90a.
/// Observed at that SHA: 1673 files → 23 696 nodes / 55 413 edges
/// (1397 classes, 13 740 methods, 32 524 CALLS), ~2.3 s in-memory.
#[test]
fn laravel_framework_smoke() {
    let corpus = Path::new("/Users/katsarov/htdocs/greda-corpora/laravel-framework/src");
    if !corpus.exists() {
        eprintln!(
            "skipping: laravel corpus not present at {}",
            corpus.display()
        );
        return;
    }

    let mut store = Store::open_in_memory().unwrap();
    let stats = index_project(corpus, &mut store).unwrap();

    eprintln!(
        "laravel/framework src: files={} nodes={} edges={} (classes={}, methods={}, calls={})",
        stats.files,
        stats.nodes,
        stats.edges,
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE label='Class' AND file<>''"
        ),
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE label='Method' AND file<>''"
        ),
        count(&store, "SELECT count(*) FROM edges WHERE edge_type='CALLS'"),
    );

    assert!(
        stats.files > 500,
        "expected many files, got {}",
        stats.files
    );
    assert!(
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE label='Class' AND file<>''"
        ) > 500,
        "expected plausible class count"
    );
    assert!(
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE label='Method' AND file<>''"
        ) > 2000,
        "expected plausible method count"
    );
    assert!(
        count(&store, "SELECT count(*) FROM edges WHERE edge_type='CALLS'") > 2000,
        "expected plausible call-edge count"
    );
}
