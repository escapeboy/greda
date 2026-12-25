//! Background index jobs, file watching, and resource-update notifications.
//!
//! All of it is per process, not per [`crate::GredaServer`]: the HTTP daemon
//! builds one server per session, and a job started in one session must be
//! visible from the others.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use greda_core::graph::Store;
use greda_core::registry::{self, Project};
use greda_core::watch::Watch;
use rmcp::model::ResourceUpdatedNotificationParam;
use rmcp::{Peer, RoleServer};
use serde_json::{Value, json};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One index run.
pub struct Job {
    project: Project,
    started: Instant,
    done: AtomicUsize,
    total: AtomicUsize,
    outcome: Mutex<Option<Result<Value, String>>>,
}

impl Job {
    pub fn is_running(&self) -> bool {
        lock(&self.outcome).is_none()
    }

    /// `(files done, files total)`; the total is 0 until files are discovered.
    pub fn progress(&self) -> (usize, usize) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }

    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "job": self.project.name,
            "project": self.project.name,
            "root": self.project.root,
        });
        let extra = match &*lock(&self.outcome) {
            None => {
                let (done, total) = self.progress();
                json!({
                    "status": "indexing",
                    "files_done": done,
                    "files_total": total,
                    "elapsed_ms": self.started.elapsed().as_millis() as u64,
                    "message": "Still indexing. Call greda_projects with action `status` to follow it.",
                })
            }
            Some(Ok(result)) => result.clone(),
            Some(Err(e)) => json!({ "status": "failed", "error": e }),
        };
        merge(&mut out, extra);
        out
    }
}

/// Add the fields of object `b` to object `a`.
pub fn merge(a: &mut Value, b: Value) {
    if let (Value::Object(a), Value::Object(b)) = (a, b) {
        a.extend(b);
    }
}

static JOBS: LazyLock<Mutex<HashMap<PathBuf, Arc<Job>>>> = LazyLock::new(Mutex::default);

/// The latest job for a project's graph, running or finished.
pub fn latest(db: &Path) -> Option<Arc<Job>> {
    lock(&JOBS).get(db).cloned()
}

/// Index `project` in the background, or return the run already in progress.
/// `framework` adds the Laravel pass.
pub fn start(project: Project, framework: bool) -> Arc<Job> {
    let mut jobs = lock(&JOBS);
    if let Some(job) = jobs.get(&project.db)
        && job.is_running()
    {
        return job.clone();
    }
    let job = Arc::new(Job {
        project: project.clone(),
        started: Instant::now(),
        done: AtomicUsize::new(0),
        total: AtomicUsize::new(0),
        outcome: Mutex::new(None),
    });
    jobs.insert(project.db.clone(), job.clone());
    drop(jobs);

    let worker = job.clone();
    std::thread::spawn(move || {
        let run = std::panic::AssertUnwindSafe(|| run(&worker, framework));
        let outcome = std::panic::catch_unwind(run)
            .unwrap_or_else(|_| Err("the indexer crashed; see the server log".into()));
        let ok = outcome.is_ok();
        *lock(&worker.outcome) = Some(outcome);
        if ok {
            notify_updated(&worker.project);
            // Also picks up files edited while the index was running.
            watch(&worker.project);
            refresh(&worker.project);
        }
    });
    job
}

fn run(job: &Job, framework: bool) -> Result<Value, String> {
    let Project { name, root, .. } = &job.project;
    let progress = |done, total| {
        job.total.store(total, Ordering::Relaxed);
        job.done.fetch_max(done, Ordering::Relaxed);
    };
    let pass =
        |store: &Store| greda_semantics::framework::resolve_framework(root, store).map(|_| ());
    let indexed = greda_core::pipeline::index_repository(
        root,
        name,
        &progress,
        framework.then_some(&pass as greda_core::pipeline::Pass),
    )
    .map_err(|e| e.to_string())?;
    let mut out = json!({
        "status": "indexed",
        "files": indexed.stats.files,
        "skipped_oversized": indexed.stats.skipped_oversized,
        "nodes": indexed.stats.nodes,
        "edges": indexed.stats.edges,
        "elapsed_ms": job.started.elapsed().as_millis() as u64,
    });
    if indexed.embeddings_dropped > 0 {
        out["embeddings_dropped"] = json!(indexed.embeddings_dropped);
        out["message"] = json!(
            "The old embeddings described the old code and were dropped. Run `greda index --embed` to rebuild them."
        );
    }
    Ok(out)
}

static WATCHES: LazyLock<Mutex<HashMap<PathBuf, Option<Watch>>>> = LazyLock::new(Mutex::default);

/// Keep `project`'s graph current for as long as this process runs. Catches up
/// with changes made while nothing was watching. `GREDA_WATCH=0` turns it off.
pub fn watch(project: &Project) {
    if std::env::var_os("GREDA_WATCH").is_some_and(|v| v == "0") {
        return;
    }
    let mut watches = lock(&WATCHES);
    if watches.contains_key(&project.db) {
        return;
    }
    let owned = project.clone();
    let watch = greda_core::watch::watch(&project.root, move || refresh(&owned))
        .inspect_err(|e| {
            tracing::warn!(error = %e, project = project.name, "not watching for changes");
        })
        .ok();
    watches.insert(project.db.clone(), watch);
    drop(watches);
    let owned = project.clone();
    std::thread::spawn(move || refresh(&owned));
}

/// Delete `project`'s graph, after any refresh of it has finished.
pub fn delete(data_root: &Path, project: &Project) -> greda_core::Result<()> {
    lock(&WATCHES).remove(&project.db);
    lock(&JOBS).remove(&project.db);
    let refreshing = refreshing(&project.db);
    let _no_refresh = lock(&refreshing);
    registry::delete(data_root, project)
}

type Refreshing = Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>;
static REFRESHING: LazyLock<Refreshing> = LazyLock::new(Mutex::default);

/// One refresh of a graph at a time: two would interleave their deletes and inserts.
/// Other projects do not wait: a refresh of many files takes a while.
fn refreshing(db: &Path) -> Arc<Mutex<()>> {
    lock(&REFRESHING)
        .entry(db.to_path_buf())
        .or_default()
        .clone()
}

fn refresh(project: &Project) {
    let refreshing = refreshing(&project.db);
    let _one = lock(&refreshing);
    // The running index replaces the graph anyway, and refreshes when it is done.
    if !project.db.exists() || latest(&project.db).is_some_and(|j| j.is_running()) {
        return;
    }
    match catch_up(project) {
        Ok(files) if files.is_empty() => {}
        Ok(files) => {
            tracing::info!(project = project.name, files = files.len(), "graph updated");
            notify_updated(project);
        }
        Err(e) => tracing::warn!(error = %e, project = project.name, "graph update failed"),
    }
}

/// Above this many changed files (an imported artefact, another branch) a new
/// index is faster than replacing them one by one, and it is published at once.
const REINDEX_ABOVE: usize = 300;

/// Bring the graph up to date. Returns the files that had changed.
fn catch_up(project: &Project) -> greda_core::Result<Vec<String>> {
    let mut store = Store::open_existing(&project.db)?;
    let stale = greda_core::index::stale_files(&project.root, &store)?.unwrap_or_default();
    let outdated = greda_core::index::is_outdated(store.conn())?;
    if (stale.len() <= REINDEX_ABOVE && !outdated) || has_added_data(&store)? {
        return greda_semantics::framework::refresh(&project.root, &mut store);
    }
    // Before the typed calls there was no choice to respect.
    let framework = outdated || greda_semantics::framework::was_run(&store)?;
    drop(store);
    let pass = |store: &Store| {
        greda_semantics::framework::resolve_framework(&project.root, store).map(|_| ())
    };
    greda_core::pipeline::index_repository(
        &project.root,
        &project.name,
        &|_, _| {},
        framework.then_some(&pass as greda_core::pipeline::Pass),
    )?;
    Ok(stale)
}

/// Whether the graph holds what a new index would lose: embeddings, or edges from
/// a language server, a SCIP index or traces.
fn has_added_data(store: &Store) -> greda_core::Result<bool> {
    let edges: bool = store.conn().query_row(
        "SELECT EXISTS (SELECT 1 FROM edges WHERE provenance IN ('lsp', 'runtime'))",
        [],
        |r| r.get(0),
    )?;
    Ok(edges || greda_core::pipeline::embedding_count(store) > 0)
}

struct Subscription {
    session: u64,
    /// Identifies the project; two servers may know different ones by one name.
    db: PathBuf,
    uri: String,
    peer: Peer<RoleServer>,
    runtime: tokio::runtime::Handle,
}

static SUBSCRIPTIONS: Mutex<Vec<Subscription>> = Mutex::new(Vec::new());

/// Must be called from the async runtime that serves `peer`.
pub fn subscribe(session: u64, project: &Project, uri: String, peer: Peer<RoleServer>) {
    unsubscribe(session, &uri);
    let mut subs = lock(&SUBSCRIPTIONS);
    subs.retain(|s| !s.peer.is_transport_closed());
    subs.push(Subscription {
        session,
        db: project.db.clone(),
        uri,
        peer,
        runtime: tokio::runtime::Handle::current(),
    });
}

pub fn unsubscribe(session: u64, uri: &str) {
    lock(&SUBSCRIPTIONS).retain(|s| s.session != session || s.uri != uri);
}

/// Tell subscribers that every resource of `project` may have changed.
fn notify_updated(project: &Project) {
    let mut subs = lock(&SUBSCRIPTIONS);
    subs.retain(|s| !s.peer.is_transport_closed());
    for s in subs.iter().filter(|s| s.db == project.db) {
        let (peer, uri) = (s.peer.clone(), s.uri.clone());
        s.runtime.spawn(async move {
            let _ = peer
                .notify_resource_updated(ResourceUpdatedNotificationParam::new(uri))
                .await;
        });
    }
}

/// Where an MCP client may ask to index, and under which name.
pub fn plan(data_root: &Path, path: &str, name: Option<&str>) -> greda_core::Result<Project> {
    let root = registry::allowed_repo(Path::new(path))?;
    let name = name.map_or_else(|| registry::default_name(&root), str::to_string);
    let db = registry::checked_db_path(&root, &name)?;
    let project = Project { name, root, db };
    // Before the work starts: this also reports a name taken by another repo.
    registry::register(data_root, &project)?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_holds_up_only_its_own_project() {
        let first = refreshing(Path::new("first.db"));
        let _running = lock(&first);
        assert!(refreshing(Path::new("first.db")).try_lock().is_err());
        assert!(refreshing(Path::new("second.db")).try_lock().is_ok());
    }
}
