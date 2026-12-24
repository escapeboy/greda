//! `pipeline` — index one repository end to end and publish the result.
//!
//! A full index is built in a scratch database and then copied over the live one
//! with SQLite's backup API, in a single transaction. Readers see the old graph
//! or the new one, never a half-built one; a failed run leaves the old graph
//! alone; and nothing from deleted or moved code survives.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::error::Result;
use crate::graph::Store;
use crate::index::{self, IndexStats};
use crate::{registry, search};

/// Reports `(files done, files total)` from the worker threads.
pub type Progress<'a> = &'a (dyn Fn(usize, usize) + Sync);

/// Extra passes run on the new graph before it is published.
pub type Pass<'a> = &'a dyn Fn(&Store) -> Result<()>;

/// The published result of [`index_repository`].
#[derive(Debug, Clone)]
pub struct Indexed {
    pub db: PathBuf,
    pub stats: IndexStats,
    /// Embeddings the previous graph held. They described the old code, so they
    /// do not carry over.
    pub embeddings_dropped: i64,
}

/// Fully index `root` as project `name`, replacing any previous graph.
pub fn index_repository(
    root: &Path,
    name: &str,
    progress: Progress<'_>,
    pass: Option<Pass<'_>>,
) -> Result<Indexed> {
    let db = registry::checked_db_path(root, name)?;
    let dir = db.parent().expect("db has a parent");
    std::fs::create_dir_all(dir)?;
    // The databases are local; only the exported `.zst` artefact is meant to be
    // committed.
    // `create_new` neither overwrites a file nor follows a link.
    match std::fs::File::create_new(dir.join(".gitignore")) {
        Ok(mut f) => f.write_all(b"*.db\n*.db-*\nbuild-*/\n")?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    remove_abandoned_scratch(dir);

    let started = SystemTime::now();
    let scratch = Scratch::new(dir)?;
    let mut store = Store::open(&scratch.0.join("graph.db"))?;
    let mut stats = index::index_project_with(root, &mut store, progress)?;
    if let Some(pass) = pass {
        pass(&store)?;
        crate::graph::derive_test_edges(store.conn())?;
        stats.nodes = store.node_count()?;
        stats.edges = store.edge_count()?;
    }
    search::populate_fts(store.conn())?;
    index::mark_indexed(store.conn(), started)?;

    let live = Store::open(&db)?;
    let embeddings_dropped = embedding_count(&live);
    let mut dst = live.into_conn();
    rusqlite::backup::Backup::new(store.conn(), &mut dst)?.run_to_completion(
        i32::MAX,
        Duration::from_millis(50),
        None,
    )?;
    Ok(Indexed {
        db,
        stats,
        embeddings_dropped,
    })
}

/// Number of stored embeddings.
pub fn embedding_count(store: &Store) -> i64 {
    store
        .conn()
        .query_row("SELECT count(*) FROM symbol_vec", [], |r| r.get(0))
        .unwrap_or(0)
}

/// A directory for the database being built, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    /// `create_dir` fails if anything, a planted link included, has the name.
    fn new(dir: &Path) -> Result<Self> {
        for n in 0.. {
            let path = dir.join(format!("{SCRATCH_PREFIX}{}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        unreachable!("the range is unbounded")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SCRATCH_PREFIX: &str = "build-";

/// Scratch directories of processes killed mid-index. The age limit keeps a
/// concurrent run's directory safe.
fn remove_abandoned_scratch(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // `DirEntry::metadata` does not follow links.
        let old_dir = entry.metadata().is_ok_and(|m| {
            m.is_dir()
                && m.modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(6 * 3600))
        });
        if old_dir
            && entry
                .file_name()
                .to_string_lossy()
                .starts_with(SCRATCH_PREFIX)
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qnames(db: &Path) -> Vec<String> {
        let store = Store::open(db).unwrap();
        let mut st = store
            .conn()
            .prepare("SELECT qname FROM nodes WHERE label IN ('Class','Method') AND file != '' ORDER BY qname")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn a_graph_of_an_earlier_version_is_read_anew_once() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(repo.path().join("a.py"), "def a():\n    b()\n").unwrap();
        let mut store = Store::open_in_memory().unwrap();
        index::index_project(repo.path(), &mut store).unwrap();
        index::mark_indexed(store.conn(), SystemTime::now()).unwrap();
        let stale = |store: &Store| index::stale_files(repo.path(), store).unwrap().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        index::mark_indexed(store.conn(), SystemTime::now()).unwrap();
        assert!(stale(&store).is_empty());
        let edges = store.edge_count().unwrap();
        let sql = "DELETE FROM greda_meta WHERE key = 'graph_format'; DELETE FROM edges;";
        store.conn().execute_batch(sql).unwrap();
        assert_eq!(index::refresh(repo.path(), &mut store).unwrap(), ["a.py"]);
        assert_eq!(store.edge_count().unwrap(), edges);
        assert!(stale(&store).is_empty());
    }

    #[test]
    fn a_second_index_replaces_the_first() {
        let repo = tempfile::tempdir().unwrap();
        let file = |n: &str| repo.path().join(n);
        std::fs::write(file("a.php"), "<?php class A { function one() {} }").unwrap();
        std::fs::write(file("b.php"), "<?php class B { function two() {} }").unwrap();
        let first = index_repository(repo.path(), "demo", &|_, _| {}, None).unwrap();
        assert_eq!(qnames(&first.db), ["A", "A::one", "B", "B::two"]);

        std::fs::remove_file(file("b.php")).unwrap();
        std::fs::write(file("a.php"), "<?php\n\n\nclass A { function three() {} }").unwrap();
        let second = index_repository(repo.path(), "demo", &|_, _| {}, None).unwrap();
        assert_eq!(qnames(&second.db), ["A", "A::three"]);

        let left: Vec<String> = std::fs::read_dir(repo.path().join(".greda"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(SCRATCH_PREFIX))
            .collect();
        assert!(left.is_empty(), "scratch files left behind: {left:?}");
    }

    #[test]
    fn refresh_picks_up_changed_added_and_deleted_files() {
        let repo = tempfile::tempdir().unwrap();
        let file = |n: &str| repo.path().join(n);
        for n in ["A", "B", "C"] {
            std::fs::write(file(&format!("{n}.php")), format!("<?php class {n} {{}}")).unwrap();
        }
        std::thread::sleep(Duration::from_millis(30));
        let db = index_repository(repo.path(), "demo", &|_, _| {}, None)
            .unwrap()
            .db;
        let mut store = Store::open(&db).unwrap();
        assert_eq!(
            index::stale_files(repo.path(), &store).unwrap(),
            Some(vec![])
        );

        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(file("A.php"), "<?php class A2 {}").unwrap();
        std::fs::remove_file(file("B.php")).unwrap();
        std::fs::write(file("D.php"), "<?php class D {}").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let touched = index::refresh(repo.path(), &mut store).unwrap();
        assert_eq!(touched, ["A.php", "B.php", "D.php"]);
        assert_eq!(qnames(&db), ["A2", "C", "D"]);
        assert_eq!(
            index::stale_files(repo.path(), &store).unwrap(),
            Some(vec![])
        );
    }

    #[test]
    fn a_reader_never_sees_a_half_refreshed_file() {
        let repo = tempfile::tempdir().unwrap();
        let file = repo.path().join("a.php");
        let write = |i: usize| {
            let calls: String = (0..200).map(|c| format!("f{c}(); ")).collect();
            std::fs::write(&file, format!("<?php /* {i} */ function a() {{ {calls} }}")).unwrap();
        };
        write(0);
        let db = index_repository(repo.path(), "demo", &|_, _| {}, None)
            .unwrap()
            .db;
        let edges = Store::open(&db).unwrap().edge_count().unwrap();
        assert!(edges >= 200);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let store = Store::open(&db).unwrap();
                let mut fewest = i64::MAX;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    fewest = fewest.min(store.edge_count().unwrap());
                }
                fewest
            });
            let mut store = Store::open(&db).unwrap();
            for i in 1..40 {
                write(i);
                index::reindex_file(repo.path(), "a.php", &mut store).unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(reader.join().unwrap(), edges);
        });
    }

    #[test]
    fn refresh_never_reads_outside_the_repo() {
        let outer = tempfile::tempdir().unwrap();
        let repo = outer.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(outer.path().join("secret.php"), "<?php class Secret {}").unwrap();
        std::fs::write(repo.join("a.php"), "<?php class A {}").unwrap();
        let db = index_repository(&repo, "demo", &|_, _| {}, None)
            .unwrap()
            .db;
        let mut store = Store::open(&db).unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO nodes(qname, label, file, start_line, end_line)
                 VALUES ('X', 'Class', '../secret.php', 1, 1)",
                [],
            )
            .unwrap();
        index::refresh(&repo, &mut store).unwrap();
        assert_eq!(qnames(&db), ["A"]);
    }

    #[test]
    fn a_failed_pass_keeps_the_previous_graph() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(repo.path().join("a.php"), "<?php class A {}").unwrap();
        let ok = index_repository(repo.path(), "demo", &|_, _| {}, None).unwrap();
        std::fs::write(repo.path().join("a.php"), "<?php class Z {}").unwrap();
        let fail = |_: &Store| Err(crate::Error::NotImplemented("boom"));
        assert!(index_repository(repo.path(), "demo", &|_, _| {}, Some(&fail)).is_err());
        assert_eq!(qnames(&ok.db), ["A"]);
    }

    #[test]
    fn progress_reaches_the_total() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let repo = tempfile::tempdir().unwrap();
        for i in 0..5 {
            std::fs::write(repo.path().join(format!("{i}.php")), "<?php class A {}").unwrap();
        }
        let max = AtomicUsize::new(0);
        index_repository(
            repo.path(),
            "demo",
            &|done, total| {
                assert_eq!(total, 5);
                max.fetch_max(done, Ordering::Relaxed);
            },
            None,
        )
        .unwrap();
        assert_eq!(max.into_inner(), 5);
    }
}
