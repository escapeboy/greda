//! `.greda/graph.db.zst` — the team artefact (build-plan S6).
//!
//! Export: `VACUUM INTO` a clean copy of the project database, strip the
//! regenerable search indexes (`symbols_fts`, `symbol_vec` — the FTS5 and
//! sqlite-vec tables; dropping a virtual table also drops its shadow tables),
//! then zstd-compress. Import: decompress, reopen (which recreates the empty
//! vec table via [`crate::graph::Store::open`]) and rebuild FTS from the
//! restored nodes — cheap relative to a full tree-sitter reindex, so a fresh
//! clone with the artefact present bootstraps in seconds instead of re-parsing
//! the whole repo.
//!
//! `.greda/.gitattributes` marks the artefact `merge=ours`: a SQLite file has no
//! meaningful byte-level 3-way merge, so a conflicting merge keeps whichever side
//! is already present. Git needs `git config merge.ours.driver true` once per
//! clone for that; without it the merge stops with a conflict on the file.

use std::path::Path;

use rusqlite::Connection;

use crate::error::Result;
use crate::graph::Store;

/// zstd level for an explicit `greda export` (build-plan S6: "`-9` explicit
/// export").
pub const EXPORT_LEVEL: i32 = 9;
/// zstd level for the watcher's background artefact refresh (build-plan S6:
/// "`-3` watcher").
pub const WATCHER_LEVEL: i32 = 3;

/// Regenerable search-index tables dropped from the exported copy — not
/// source-of-truth graph data. Dropping a virtual table also drops its shadow
/// tables (`symbols_fts_data`, `symbol_vec_info`, …), so listing the two
/// top-level names is enough.
const TRANSIENT_TABLES: [&str; 2] = ["symbols_fts", "symbol_vec"];

/// Export `store`'s database to a zstd-compressed artefact at `artefact_path`,
/// via a clean `VACUUM INTO` copy with the transient search indexes stripped.
/// Returns the compressed artefact's size in bytes.
pub fn export(store: &Store, artefact_path: &Path, level: i32) -> Result<u64> {
    let tmp = artefact_path.with_extension("db.export-tmp");
    if let Some(parent) = tmp.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&tmp);

    store
        .conn()
        .execute("VACUUM INTO ?1", [tmp.to_string_lossy().into_owned()])?;

    {
        let copy = Connection::open(&tmp)?;
        for table in TRANSIENT_TABLES {
            copy.execute_batch(&format!("DROP TABLE IF EXISTS \"{table}\";"))?;
        }
        copy.execute_batch("VACUUM;")?;
    }

    let raw = std::fs::read(&tmp)?;
    let compressed = zstd::encode_all(&raw[..], level)?;
    if let Some(parent) = artefact_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(artefact_path, &compressed)?;
    let _ = std::fs::remove_file(&tmp);
    write_gitattributes(artefact_path)?;
    Ok(compressed.len() as u64)
}

/// Only next to an artefact in a `.greda` directory, and never over an existing file.
fn write_gitattributes(artefact_path: &Path) -> Result<()> {
    let (Some(dir), Some(name)) = (artefact_path.parent(), artefact_path.file_name()) else {
        return Ok(());
    };
    if dir.file_name().is_none_or(|d| d != ".greda") {
        return Ok(());
    }
    match std::fs::File::create_new(dir.join(".gitattributes")) {
        Ok(mut f) => {
            use std::io::Write;
            writeln!(f, "{} binary merge=ours", name.to_string_lossy())?;
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Import (decompress) an artefact into a fresh project database at
/// `target_db_path`, then rebuild the stripped FTS index from the restored
/// nodes — the bootstrap-on-clone path (build-plan S6: "< 5 s instead of a
/// full reindex"). Returns the opened [`Store`].
pub fn import(artefact_path: &Path, target_db_path: &Path) -> Result<Store> {
    let compressed = std::fs::read(artefact_path)?;
    let raw = zstd::decode_all(&compressed[..])?;
    if let Some(parent) = target_db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A WAL left by the database being replaced would be replayed into the new one.
    for suffix in crate::registry::SQLITE_SUFFIXES {
        let _ = std::fs::remove_file(crate::registry::with_suffix(target_db_path, suffix));
    }
    std::fs::write(target_db_path, &raw)?;

    let store = Store::open(target_db_path)?;
    crate::schema::ensure_fts_table(store.conn())?;
    crate::search::populate_fts(store.conn())?;
    Ok(store)
}

#[cfg(test)]
mod tests;
