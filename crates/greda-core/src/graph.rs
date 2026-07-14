//! `graph` — thin storage handle over a project database.
//!
//! S0 provides open + schema application + basic counts. The streaming
//! bounded-channel writer (architecture.md) lands with lane A.

use std::path::Path;

use rusqlite::Connection;

use crate::error::Result;
use crate::schema;

/// A handle to one project's graph database.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (creating if needed) the project database at `path`, applying
    /// pending migrations.
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            conn: schema::open(path)?,
        })
    }

    /// Open an in-memory project database — tests and gates.
    pub fn open_in_memory() -> Result<Self> {
        Ok(Self {
            conn: schema::open_in_memory()?,
        })
    }

    /// Borrow the underlying connection.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Number of nodes currently stored.
    pub fn node_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM nodes", [], |r| r.get(0))?)
    }

    /// Number of edges currently stored.
    pub fn edge_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM edges", [], |r| r.get(0))?)
    }

    /// Schema version of this database.
    pub fn schema_version(&self) -> Result<i64> {
        schema::user_version(&self.conn)
    }
}
