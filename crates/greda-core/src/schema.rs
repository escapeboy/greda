//! SQLite schema v1 and forward-only migrations (`user_version` stepping).
//!
//! ADR-0002: `rusqlite` with bundled SQLite; one DB file per project. The two
//! schema decisions that must be present *from commit one* — retrofitting them
//! is a rewrite (architecture.md) — are `edges.provenance` and
//! `edges.confidence`. They are in migration V1 below and guarded by the S0 gate.

use rusqlite::{Connection, OptionalExtension};

use crate::error::{Error, Result};

/// Highest schema version this binary can produce.
pub const SCHEMA_VERSION: i64 = 2;

/// Forward-only migrations. Index `i` is the SQL that lifts the database from
/// `user_version = i` to `user_version = i + 1`. Never edit a released entry;
/// append a new one.
const MIGRATIONS: &[&str] = &[
    // V0 -> V1 : initial graph schema.
    r#"
    CREATE TABLE greda_meta (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );

    CREATE TABLE nodes (
        id           INTEGER PRIMARY KEY,
        qname        TEXT    NOT NULL,
        label        TEXT    NOT NULL,
        file         TEXT    NOT NULL,
        start_line   INTEGER NOT NULL,
        end_line     INTEGER NOT NULL,
        -- Cache key for LSP resolution and embeddings; survives moves/branches.
        content_hash TEXT,
        UNIQUE(qname, file, start_line)
    );
    CREATE INDEX idx_nodes_qname        ON nodes(qname);
    CREATE INDEX idx_nodes_label        ON nodes(label);
    CREATE INDEX idx_nodes_file         ON nodes(file);
    CREATE INDEX idx_nodes_content_hash ON nodes(content_hash);

    CREATE TABLE edges (
        id         INTEGER PRIMARY KEY,
        src        INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        dst        INTEGER NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        edge_type  TEXT    NOT NULL,
        -- The single most important schema addition over upstream (ADR-0004):
        -- every edge carries its resolution tier so guesses can be filtered out.
        provenance TEXT    NOT NULL,
        -- Cross-service HTTP_CALLS matching is probabilistic; expose the number.
        confidence REAL    NOT NULL DEFAULT 1.0,
        UNIQUE(src, dst, edge_type, provenance)
    );
    CREATE INDEX idx_edges_src        ON edges(src, edge_type);
    CREATE INDEX idx_edges_dst        ON edges(dst, edge_type);
    CREATE INDEX idx_edges_provenance ON edges(provenance);

    -- Symbol full-text search. The custom `greda_split` tokenizer
    -- (camelCase / snake_case / PascalCase aware) is registered by lane B; this
    -- v1 table uses the built-in tokenizer as a placeholder until then.
    CREATE VIRTUAL TABLE symbols_fts USING fts5(qname, file, tokenize = 'unicode61');
    "#,
    // V1 -> V2 : swap the unicode61 placeholder for the camelCase/snake_case/
    // PascalCase-aware `greda_split` tokenizer (lane B). The tokenizer is
    // registered process-globally by `query::tokenizer` at load time, so this
    // migration succeeds on the normal `schema::open` path; see that module's
    // coordinator wiring note. No rows are lost (v1 `symbols_fts` is empty until
    // the streaming writer populates it).
    r#"
    DROP TABLE symbols_fts;
    CREATE VIRTUAL TABLE symbols_fts USING fts5(qname, file, tokenize = 'greda_split');
    "#,
];

/// Open a project database at `path`, set engine pragmas, and bring the schema
/// up to [`SCHEMA_VERSION`].
pub fn open(path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// [`open`], but fail if there is no database at `path` instead of creating one.
pub fn open_existing(path: &std::path::Path) -> Result<Connection> {
    use rusqlite::OpenFlags;
    let flags = OpenFlags::default() & !OpenFlags::SQLITE_OPEN_CREATE;
    let conn = Connection::open_with_flags(path, flags)?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Open an in-memory database with the current schema — used by tests and gates.
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Default `mmap_size`: 2 GB (ADR-0002 read-path optimization).
const DEFAULT_MMAP_BYTES: u64 = 2_147_483_648;

fn configure(conn: &Connection) -> Result<()> {
    // ADR-0002 engine pragmas. `execute_batch` is used because some PRAGMAs
    // (journal_mode) return a row that `execute` would reject.
    //
    // `mmap_size` is environment-tunable via `GREDA_MMAP_BYTES` (bytes). It is a
    // READ-path optimization; under it, `ps rss` counts touched DB *file* pages
    // (reclaimable, file-backed) as resident, which inflates the apparent RSS of a
    // write-heavy index even though anonymous/heap memory stays flat. The S1
    // within-run leak measurement sets it to 0 to isolate anonymous memory (the
    // leak-relevant quantity); production leaves the 2 GB default.
    let mmap_bytes = std::env::var("GREDA_MMAP_BYTES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_MMAP_BYTES);
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA mmap_size = {mmap_bytes};",
    ))?;
    Ok(())
}

/// Recreate `symbols_fts` if it is missing — the artefact import path
/// (build-plan S6) strips it from the exported copy (regenerable search index,
/// not source-of-truth data) and restores an empty one here, matching the V2
/// migration's definition exactly. A no-op on any normally-migrated database.
pub fn ensure_fts_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(qname, file, tokenize = 'greda_split');",
    )?;
    Ok(())
}

/// Current schema version recorded in the database.
pub fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Set a `greda_meta` key (e.g. `indexed_at`), overwriting any existing value.
pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO greda_meta(key, value) VALUES (?1, ?2)
           ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

/// Read a `greda_meta` key; `None` if unset (e.g. an artefact-imported db that
/// predates this key, or one from a binary that never wrote it).
pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM greda_meta WHERE key = ?1", [key], |r| {
            r.get::<_, String>(0)
        })
        .optional()?)
}

/// Apply any pending migrations. Refuses to run against a database newer than
/// this binary understands.
pub fn migrate(conn: &Connection) -> Result<()> {
    let mut version = user_version(conn)?;
    if version > SCHEMA_VERSION {
        return Err(Error::SchemaTooNew {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version as usize == MIGRATIONS.len() {
        return Ok(());
    }
    // Two processes may open a new database at once: take the write lock, then
    // look again at what is left to do.
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    version = user_version(conn)?;
    while (version as usize) < MIGRATIONS.len() {
        let sql = MIGRATIONS[version as usize];
        conn.execute_batch(sql)?;
        version += 1;
        // PRAGMA user_version does not accept bind parameters.
        conn.execute_batch(&format!("PRAGMA user_version = {version};"))?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_round_trips_and_overwrites() {
        let conn = open_in_memory().unwrap();
        assert_eq!(get_meta(&conn, "indexed_at").unwrap(), None);
        set_meta(&conn, "indexed_at", "100").unwrap();
        assert_eq!(get_meta(&conn, "indexed_at").unwrap(), Some("100".into()));
        set_meta(&conn, "indexed_at", "200").unwrap();
        assert_eq!(get_meta(&conn, "indexed_at").unwrap(), Some("200".into()));
    }
}
