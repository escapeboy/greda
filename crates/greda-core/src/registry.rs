//! `registry` — which repositories are indexed on this machine, and where.
//!
//! A graph lives next to its code (`<repo>/.greda/<name>.db`), so an MCP server
//! started in any other directory needs a way to find it. Each indexed project
//! gets one small record, `<data_root>/projects/<name>/project.json`.
//!
//! Project names and paths reach this module from an agent, so it is also where
//! they are validated: a name is one path component, never a path, and
//! `GREDA_ALLOWED_ROOT` confines which directories may be indexed (ADR-0006).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// One indexed project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    /// Canonical repository root.
    pub root: PathBuf,
    /// The graph database.
    pub db: PathBuf,
}

/// `$GREDA_DATA_DIR`, else `~/.local/share/greda`, else `./.greda`.
pub fn data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("GREDA_DATA_DIR") {
        return PathBuf::from(dir);
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".local/share/greda"))
        .unwrap_or_else(|| PathBuf::from(".greda"))
}

/// Reject any name that is not a single, visible path component. Names are
/// joined onto directories that `delete` removes.
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'));
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidInput(format!(
            "invalid project name `{}`: use up to 128 characters, no `/`, `\\` or `:`, not starting with `.`",
            name.escape_default()
        )))
    }
}

/// The project name used when the caller gives none: the directory's own name.
pub fn default_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().trim_start_matches('.').to_string())
        .filter(|n| validate_name(n).is_ok())
        .unwrap_or_else(|| "project".to_string())
}

/// Where a repository's graph lives.
pub fn db_path(root: &Path, name: &str) -> PathBuf {
    root.join(".greda").join(format!("{name}.db"))
}

/// [`db_path`], refusing one that leads out of the repository. A cloned repository
/// can carry `.greda`, or a file in it, as a symlink to somewhere else, and Greda
/// writes and deletes there.
pub fn checked_db_path(root: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    let db = db_path(root, name);
    refuse_symlink(db.parent().expect("db has a parent"))?;
    for suffix in SQLITE_SUFFIXES {
        refuse_symlink(&with_suffix(&db, suffix))?;
    }
    Ok(db)
}

/// Fail if `path` itself is a symlink. A missing path is fine.
pub fn refuse_symlink(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(Error::InvalidInput(format!(
            "refusing to use `{}`: it is a symbolic link",
            path.display()
        ))),
        _ => Ok(()),
    }
}

/// A SQLite database file and its sidecars.
pub(crate) const SQLITE_SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    p.into()
}

/// Resolve `path` and check it against `GREDA_ALLOWED_ROOT` (a `PATH`-style
/// list). Symlinks and `..` are resolved before the check.
pub fn allowed_repo(path: &Path) -> Result<PathBuf> {
    allowed_under(path, std::env::var_os("GREDA_ALLOWED_ROOT").as_deref())
}

fn allowed_under(path: &Path, jail: Option<&std::ffi::OsStr>) -> Result<PathBuf> {
    let real = path
        .canonicalize()
        .map_err(|e| Error::InvalidInput(format!("cannot open `{}`: {e}", path.display())))?;
    if !real.is_dir() {
        return Err(Error::InvalidInput(format!(
            "`{}` is not a directory",
            real.display()
        )));
    }
    if real.parent().is_none() {
        return Err(Error::InvalidInput(
            "refusing to index the filesystem root".into(),
        ));
    }
    if let Some(jail) = jail {
        let inside = std::env::split_paths(jail)
            .filter_map(|root| root.canonicalize().ok())
            .any(|root| real.starts_with(root));
        if !inside {
            return Err(Error::InvalidInput(format!(
                "`{}` is outside GREDA_ALLOWED_ROOT",
                real.display()
            )));
        }
    }
    Ok(real)
}

/// Join a repo-relative `file` taken from a graph onto `root`, refusing one that
/// escapes it: a graph can come from a cloned repository, so its paths are
/// untrusted.
pub fn file_in_repo(root: &Path, file: &str) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let real = root.join(file).canonicalize().ok()?;
    real.starts_with(&root).then_some(real)
}

fn record_path(data_root: &Path, name: &str) -> PathBuf {
    data_root.join("projects").join(name).join("project.json")
}

/// Record a project. Fails if the name already belongs to a different
/// repository whose graph still exists.
pub fn register(data_root: &Path, project: &Project) -> Result<()> {
    validate_name(&project.name)?;
    if let Some(existing) = get(data_root, &project.name)
        && existing.root != project.root
        && existing.db.exists()
    {
        return Err(Error::InvalidInput(format!(
            "project name `{}` is already used by {}; choose another name",
            project.name,
            existing.root.display()
        )));
    }
    let path = record_path(data_root, &project.name);
    std::fs::create_dir_all(path.parent().expect("record has a parent"))?;
    std::fs::write(&path, serde_json::to_vec_pretty(project)?)?;
    Ok(())
}

/// Look a project up by name.
pub fn get(data_root: &Path, name: &str) -> Option<Project> {
    validate_name(name).ok()?;
    let bytes = std::fs::read(record_path(data_root, name)).ok()?;
    let project: Project = serde_json::from_slice(&bytes).ok()?;
    (project.name == name).then_some(project)
}

/// Every recorded project whose graph still exists, sorted by name.
pub fn list(data_root: &Path) -> Vec<Project> {
    let mut out: Vec<Project> = std::fs::read_dir(data_root.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| get(data_root, &e.file_name().to_string_lossy()))
        .filter(|p| p.db.exists())
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Delete a project's graph and its record. Only files Greda itself created are
/// touched; the repository is never modified.
pub fn delete(data_root: &Path, project: &Project) -> Result<()> {
    validate_name(&project.name)?;
    if project.db != checked_db_path(&project.root, &project.name)? {
        return Err(Error::InvalidInput(format!(
            "refusing to delete `{}`: not a Greda graph location",
            project.db.display()
        )));
    }
    for suffix in SQLITE_SUFFIXES {
        match std::fs::remove_file(with_suffix(&project.db, suffix)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let record = record_path(data_root, &project.name);
    if record.exists() {
        std::fs::remove_file(&record)?;
        // Leaves the directory in place if anything else lives in it.
        let _ = std::fs::remove_dir(record.parent().expect("record has a parent"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(root: &Path, name: &str) -> Project {
        let db = db_path(root, name);
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        std::fs::write(&db, b"").unwrap();
        Project {
            name: name.into(),
            root: root.into(),
            db,
        }
    }

    #[test]
    fn names_that_are_paths_are_rejected() {
        for bad in ["", ".", "..", "../x", "/etc", "a/b", "a\\b", "C:x", "a\0b"] {
            assert!(validate_name(bad).is_err(), "{bad:?} must be rejected");
        }
        for good in ["firefly-iii", "my project", "app_2.0"] {
            assert!(validate_name(good).is_ok(), "{good:?} must be accepted");
        }
    }

    #[test]
    fn register_list_delete_round_trip_leaves_the_repo_alone() {
        let data = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(repo.path().join("keep.php"), "<?php").unwrap();
        let p = project(repo.path(), "demo");
        register(data.path(), &p).unwrap();
        assert_eq!(list(data.path()), vec![p.clone()]);

        delete(data.path(), &p).unwrap();
        assert!(list(data.path()).is_empty());
        assert!(!p.db.exists());
        assert!(repo.path().join("keep.php").exists());
    }

    #[test]
    fn a_name_cannot_be_taken_over_by_another_repo() {
        let data = tempfile::tempdir().unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        register(data.path(), &project(a.path(), "app")).unwrap();
        assert!(register(data.path(), &project(b.path(), "app")).is_err());
    }

    #[test]
    fn delete_refuses_a_tampered_record() {
        let data = tempfile::tempdir().unwrap();
        let victim = data.path().join("victim.txt");
        std::fs::write(&victim, "x").unwrap();
        let p = Project {
            name: "demo".into(),
            root: data.path().into(),
            db: victim.clone(),
        };
        assert!(delete(data.path(), &p).is_err());
        assert!(victim.exists());
    }

    #[test]
    fn jail_resolves_dotdot_before_checking() {
        let outer = tempfile::tempdir().unwrap();
        let (inside, outside) = (outer.path().join("in"), outer.path().join("out"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let jail = Some(inside.as_os_str());
        assert!(allowed_under(&inside, jail).is_ok());
        assert!(allowed_under(&outside, jail).is_err());
        assert!(allowed_under(&inside.join("../out"), jail).is_err());
        assert!(allowed_under(&outside, None).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_out_of_the_repo_are_refused() {
        use std::os::unix::fs::symlink;
        let outer = tempfile::tempdir().unwrap();
        let elsewhere = outer.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();

        let linked_dir = outer.path().join("a");
        std::fs::create_dir(&linked_dir).unwrap();
        symlink(&elsewhere, linked_dir.join(".greda")).unwrap();
        assert!(checked_db_path(&linked_dir, "x").is_err());

        let linked_file = outer.path().join("b");
        std::fs::create_dir_all(linked_file.join(".greda")).unwrap();
        assert!(checked_db_path(&linked_file, "x").is_ok());
        symlink(elsewhere.join("gone"), linked_file.join(".greda/x.db")).unwrap();
        assert!(checked_db_path(&linked_file, "x").is_err());

        let index = |root: &Path| {
            crate::pipeline::index_repository(root, "x", &|_, _| {}, None).map(|_| ())
        };
        assert!(index(&linked_dir).is_err());
        assert!(index(&linked_file).is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn graph_paths_cannot_escape_the_repo() {
        let outer = tempfile::tempdir().unwrap();
        let repo = outer.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("a.php"), "").unwrap();
        std::fs::write(outer.path().join("secret"), "").unwrap();
        assert!(file_in_repo(&repo, "a.php").is_some());
        assert!(file_in_repo(&repo, "../secret").is_none());
    }
}
