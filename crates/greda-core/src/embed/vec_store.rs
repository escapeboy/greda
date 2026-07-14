//! sqlite-vec ANN store for symbol embeddings.
//!
//! Per lane-E's SQLITE-VEC rule, the vector virtual table is deliberately NOT
//! part of `schema.rs` migrations — that would create a cross-lane schema merge
//! conflict. It lives here instead, created on demand by [`ensure_vec_table`].
//!
//! ## Loading sqlite-vec (statically linked)
//!
//! The `sqlite-vec` crate vendors and compiles the `vec0` C extension and
//! exposes its entry point `sqlite3_vec_init`. We register it as a SQLite
//! **auto-extension** via [`register_vec0`]. An auto-extension is invoked for
//! every connection opened *after* registration — so it must run *before*
//! `rusqlite::Connection::open`.
//!
//! ## Coordinator wiring (Store::open)
//!
//! `Store::open` can't be edited by lane E, so it must call, in this order:
//!
//! ```ignore
//! greda_core::embed::vec_store::register_vec0();   // before Connection::open
//! let conn = rusqlite::Connection::open(path)?;
//! greda_core::embed::vec_store::ensure_vec_table(&conn)?;
//! ```
//!
//! [`register_vec0`] is idempotent (guarded by a `Once`), so calling it on
//! every `Store::open` is safe and cheap.

use std::sync::Once;

use rusqlite::Connection;

use super::EMBED_DIM;
use crate::error::Result;

static REGISTER: Once = Once::new();

/// Register the sqlite-vec `vec0` module as a process-wide auto-extension.
///
/// Idempotent. **Must be called before the `rusqlite::Connection` that will use
/// the vector table is opened** — SQLite only runs auto-extensions for
/// connections created after registration.
pub fn register_vec0() {
    REGISTER.call_once(|| {
        // SAFETY: `sqlite3_vec_init` is the C entry point exported by the
        // `sqlite-vec` crate with the exact ABI SQLite expects for an
        // extension init function. The transmute reinterprets it as the
        // `Option<unsafe extern "C" fn(...)>` that `sqlite3_auto_extension`
        // takes — the canonical sqlite-vec + rusqlite registration pattern.
        // Registration is a one-shot global side effect, guarded by `Once`.
        // The target fn-pointer type is the verbose `libsqlite3_sys` init
        // signature; this cast-then-transmute is the canonical sqlite-vec +
        // rusqlite pattern, so the annotation is intentionally elided.
        #[allow(unsafe_code, clippy::missing_transmute_annotations)]
        unsafe {
            rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute(
                sqlite_vec::sqlite3_vec_init as *const (),
            )));
        }
    });
}

/// Create the `symbol_vec` virtual table if it does not exist.
///
/// The table keys embeddings by `symbol_id` (aliased to the vec0 rowid) so ANN
/// results map straight back to graph nodes. Requires [`register_vec0`] to have
/// run before `conn` was opened; otherwise the `vec0` module is unavailable and
/// this returns a storage error.
pub fn ensure_vec_table(conn: &Connection) -> Result<()> {
    register_vec0();
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS symbol_vec USING vec0(
             symbol_id INTEGER PRIMARY KEY,
             embedding float[{EMBED_DIM}]
         );"
    ))?;
    Ok(())
}

/// Insert or replace the embedding for `symbol_id`.
///
/// vec0 virtual tables don't support `INSERT OR REPLACE`/`UPDATE` on the
/// primary key, so a replace is a delete followed by an insert.
pub fn upsert_vector(conn: &Connection, symbol_id: i64, vector: &[f32; EMBED_DIM]) -> Result<()> {
    conn.execute(
        "DELETE FROM symbol_vec WHERE symbol_id = ?1",
        rusqlite::params![symbol_id],
    )?;
    conn.execute(
        "INSERT INTO symbol_vec(symbol_id, embedding) VALUES (?1, ?2)",
        rusqlite::params![symbol_id, vector_bytes(vector)],
    )?;
    Ok(())
}

/// One ANN result: a symbol id and its distance to the query (smaller = nearer).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Neighbor {
    /// The stored `symbol_id`.
    pub symbol_id: i64,
    /// vec0 distance (L2 by default) from the query vector.
    pub distance: f32,
}

/// K-nearest-neighbour search: the `k` stored vectors closest to `query`,
/// ordered nearest-first.
pub fn ann_search(conn: &Connection, query: &[f32; EMBED_DIM], k: usize) -> Result<Vec<Neighbor>> {
    let mut stmt = conn.prepare(
        "SELECT symbol_id, distance
           FROM symbol_vec
          WHERE embedding MATCH ?1
          ORDER BY distance
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![vector_bytes(query), k as i64], |row| {
        Ok(Neighbor {
            symbol_id: row.get(0)?,
            distance: row.get::<_, f64>(1)? as f32,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Pack a vector as the little-endian `f32` blob vec0 expects for a `float[N]`
/// column.
fn vector_bytes(vector: &[f32; EMBED_DIM]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(EMBED_DIM * 4);
    for &v in vector {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a unit-ish 768-d vector that is `value` in the first slot and 0
    /// elsewhere, so nearest-neighbour ordering is trivial to reason about.
    fn one_hot(value: f32) -> [f32; EMBED_DIM] {
        let mut v = [0.0f32; EMBED_DIM];
        v[0] = value;
        v
    }

    #[test]
    fn vector_round_trip_returns_nearest() {
        register_vec0();
        // Fresh connection opened AFTER registration → vec0 is available.
        let conn = Connection::open_in_memory().expect("open in-memory");
        ensure_vec_table(&conn).expect("create symbol_vec");

        upsert_vector(&conn, 1, &one_hot(1.0)).unwrap();
        upsert_vector(&conn, 2, &one_hot(5.0)).unwrap();
        upsert_vector(&conn, 3, &one_hot(9.0)).unwrap();

        // Query near symbol 2 (value ~5) → 2 is nearest, then 1 or 3.
        let hits = ann_search(&conn, &one_hot(5.1), 2).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].symbol_id, 2);
        assert!(hits[0].distance <= hits[1].distance);
    }

    #[test]
    fn upsert_replaces_existing_vector() {
        register_vec0();
        let conn = Connection::open_in_memory().unwrap();
        ensure_vec_table(&conn).unwrap();

        upsert_vector(&conn, 42, &one_hot(1.0)).unwrap();
        upsert_vector(&conn, 42, &one_hot(100.0)).unwrap();

        let count: i64 = conn
            .query_row("SELECT count(*) FROM symbol_vec", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "replace must not duplicate the row");
    }

    #[test]
    fn ensure_vec_table_is_idempotent() {
        register_vec0();
        let conn = Connection::open_in_memory().unwrap();
        ensure_vec_table(&conn).unwrap();
        ensure_vec_table(&conn).unwrap(); // second call must not error
    }
}
