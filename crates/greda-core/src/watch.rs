//! `watch` — tell the caller when source files under a repository changed.
//!
//! A change is reported once the tree has been quiet for [`QUIET`]. The callback
//! gets no paths: it runs [`crate::index::refresh`], which compares the tree with
//! the graph, so a dropped or merged OS event cannot leave the graph wrong.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::{Error, Result};
use crate::index;

/// Coalescing window (build-plan S6).
const QUIET: Duration = Duration::from_millis(300);
/// Report at least this often under a constant stream of changes.
const MAX_WAIT: Duration = Duration::from_secs(3);

/// Watches until dropped.
pub struct Watch {
    // Dropping the watcher closes the channel, which ends the thread.
    _stop: std::sync::mpsc::Sender<()>,
}

/// Call `on_change` whenever indexable files under `root` changed.
pub fn watch(root: &Path, on_change: impl Fn() + Send + 'static) -> Result<Watch> {
    let root = root.canonicalize()?;
    let (tx, rx) = channel();
    let mut watcher = notify::recommended_watcher(move |event| {
        let _ = tx.send(event);
    })
    .map_err(watch_error)?;
    let mut dirs = Dirs::default();
    dirs.add(&mut watcher, &root)?;
    let (stop, stopped) = channel();
    std::thread::Builder::new()
        .name("greda-watch".into())
        .spawn(move || run(&root, watcher, dirs, &rx, &stopped, &on_change))?;
    Ok(Watch { _stop: stop })
}

fn watch_error(e: notify::Error) -> Error {
    Error::Io(std::io::Error::other(e))
}

fn run(
    root: &Path,
    mut watcher: RecommendedWatcher,
    mut dirs: Dirs,
    events: &Receiver<notify::Result<Event>>,
    stopped: &Receiver<()>,
    on_change: &dyn Fn(),
) {
    let mut first_change: Option<Instant> = None;
    let mut last_change = Instant::now();
    loop {
        if stopped.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected) {
            return;
        }
        match events.recv_timeout(QUIET) {
            Ok(event) => {
                if concerns_source(root, &event) {
                    first_change.get_or_insert_with(Instant::now);
                    last_change = Instant::now();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Some(first) = first_change
            && (last_change.elapsed() >= QUIET || first.elapsed() >= MAX_WAIT)
        {
            // Watch new directories before looking at the tree, so a file added
            // to one in between is seen by one or the other.
            if let Err(e) = dirs.add(&mut watcher, root) {
                tracing::warn!(error = %e, "cannot watch new directories");
            }
            first_change = None;
            on_change();
        }
    }
}

fn concerns_source(root: &Path, event: &notify::Result<Event>) -> bool {
    let Ok(event) = event else {
        // An overflow or a backend error: something may have been missed.
        return true;
    };
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    event.need_rescan()
        || event.paths.iter().any(|path| {
            let rel = index::rel_path(root, path);
            index::is_indexed_path(&rel)
                // A directory appeared, moved or went away.
                || (path.extension().is_none() && index::is_source_dir(&rel) && !path.is_file())
        })
}

/// The directories being watched. inotify has no recursive mode: a recursive
/// watch there takes one kernel watch per directory, `node_modules` included, so
/// on Linux only the source directories are registered.
#[derive(Default)]
struct Dirs {
    recursive: bool,
}

impl Dirs {
    fn add(&mut self, watcher: &mut RecommendedWatcher, root: &Path) -> Result<()> {
        if !cfg!(target_os = "linux") {
            if !self.recursive {
                watcher
                    .watch(root, RecursiveMode::Recursive)
                    .map_err(watch_error)?;
                self.recursive = true;
            }
            return Ok(());
        }
        // Re-adding is idempotent in inotify, and needed for a directory that was
        // deleted and created again.
        for dir in index::source_dirs(root) {
            match watcher.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => {}
                Err(_) if !dir.exists() => {}
                Err(e) => return Err(watch_error(e)),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_source_changes_and_ignores_the_rest() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join("node_modules/x")).unwrap();
        let (tx, rx) = channel();
        let _watch = watch(repo.path(), move || {
            let _ = tx.send(());
        })
        .unwrap();
        let wait = |secs| rx.recv_timeout(Duration::from_secs(secs));

        // Let the backend settle: FSEvents may report the directory's creation.
        while wait(1).is_ok() {}
        std::fs::write(repo.path().join("notes.txt"), "x").unwrap();
        std::fs::write(repo.path().join("node_modules/x/a.ts"), "x").unwrap();
        assert!(wait(1).is_err(), "not source");

        std::fs::create_dir(repo.path().join("app")).unwrap();
        wait(10).expect("new directory");
        std::fs::write(repo.path().join("app/A.php"), "<?php class A {}").unwrap();
        wait(10).expect("file in the new directory");
        std::fs::remove_file(repo.path().join("app/A.php")).unwrap();
        wait(10).expect("deleted file");
    }
}
