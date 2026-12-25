//! `graph` — thin storage handle over a project database.
//!
//! S0 provides open + schema application + basic counts. The streaming
//! bounded-channel writer (architecture.md) lands with lane A.

use crate::model::{BOTH_WAYS, QUALIFIED_CALL};
use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use string_interner::{DefaultSymbol, StringInterner, backend::StringBackend};

use crate::error::Result;
use crate::model::{EdgeType, GraphOp, NodeLabel, NodeRecord};
use crate::schema;

/// A handle to one project's graph database.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (creating if needed) the project database at `path`, applying
    /// pending migrations.
    pub fn open(path: &Path) -> Result<Self> {
        // sqlite-vec is an auto-extension: it only applies to connections opened
        // *after* registration, so register_vec0() must precede schema::open's
        // Connection::open (embed/mod.rs coordinator note). Once-guarded, so the
        // cost is paid once per process; the vec table stays out of schema.rs
        // migrations to avoid a cross-lane schema merge.
        crate::embed::vec_store::register_vec0();
        let conn = schema::open(path)?;
        crate::embed::vec_store::ensure_vec_table(&conn)?;
        Ok(Self { conn })
    }

    /// [`Store::open`], but fail if there is no database at `path`.
    pub fn open_existing(path: &Path) -> Result<Self> {
        crate::embed::vec_store::register_vec0();
        let conn = schema::open_existing(path)?;
        crate::embed::vec_store::ensure_vec_table(&conn)?;
        Ok(Self { conn })
    }

    /// Open an in-memory project database — tests and gates.
    pub fn open_in_memory() -> Result<Self> {
        crate::embed::vec_store::register_vec0();
        let conn = schema::open_in_memory()?;
        crate::embed::vec_store::ensure_vec_table(&conn)?;
        Ok(Self { conn })
    }

    /// Borrow the underlying connection.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Give up the handle for the raw connection.
    pub(crate) fn into_conn(self) -> Connection {
        self.conn
    }

    /// Run `f` in one transaction, so that no reader sees its work half done.
    /// Nothing `f` wrote is kept if it fails. Nested calls join the outer one.
    pub fn atomically<T>(&mut self, f: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
        if !self.conn.is_autocommit() {
            return f(self);
        }
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let done = f(self).and_then(|value| {
            self.conn.execute_batch("COMMIT")?;
            Ok(value)
        });
        if done.is_err() && !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
        done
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

/// Streaming, batch-committing graph writer — the write half of the index
/// pipeline (architecture.md `index`).
///
/// It is driven op-by-op off the bounded parse→write channel and **never**
/// accumulates the node/edge stream: each [`GraphOp`] is inserted and dropped.
/// The one piece of retained state is a symbol table (`qname` → row id) needed to
/// wire edges by name; qnames are interned so its footprint is bounded by the
/// count of *distinct symbols*, not by total nodes+edges (which edges dominate).
/// RSS therefore stays flat with respect to corpus size — the S1 invariant.
///
/// A syntactic-tier edge may name an endpoint that has no definition node yet (an
/// unresolved call target, a superclass in another file). Such endpoints get a
/// located-nowhere **stub** node so the edge is preserved; when the real
/// definition later arrives under the same qname, its row is upgraded in place.
///
/// The writer owns no connection: each method takes `&Connection`, so the caller
/// (the pipeline's single writer thread) holds the `Store` and the writer stays
/// `Send`.
pub struct GraphWriter {
    interner: StringInterner<StringBackend>,
    ids: HashMap<DefaultSymbol, i64>,
    /// The definitions of the file being written: a name used there means its own first.
    local: HashMap<DefaultSymbol, i64>,
    pending: u64,
    batch_size: u64,
    in_txn: bool,
}

impl Default for GraphWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl GraphWriter {
    /// A fresh writer. `batch_size` is the number of ops per transaction.
    pub fn new() -> Self {
        Self {
            interner: StringInterner::new(),
            ids: HashMap::new(),
            local: HashMap::new(),
            pending: 0,
            batch_size: 2048,
            in_txn: false,
        }
    }

    /// Apply the ops of one file: what it defines first, then what it refers to.
    pub fn apply_file(&mut self, conn: &Connection, ops: &[GraphOp]) -> Result<()> {
        self.local.clear();
        let (nodes, edges): (Vec<_>, Vec<_>) =
            ops.iter().partition(|op| matches!(op, GraphOp::Node(_)));
        for op in nodes.into_iter().chain(edges) {
            self.apply(conn, op)?;
        }
        self.local.clear();
        Ok(())
    }

    /// Apply one graph op, inserting inside the current batch transaction.
    pub fn apply(&mut self, conn: &Connection, op: &GraphOp) -> Result<()> {
        self.ensure_txn(conn)?;
        match op {
            GraphOp::Node(rec) => {
                self.upsert_node(conn, rec)?;
            }
            GraphOp::Edge(rec) => {
                let src = self.resolve_or_stub(conn, &rec.src_qname, NodeLabel::Function)?;
                let dst = self.resolve_or_stub(conn, &rec.dst_qname, stub_label(rec.edge_type))?;
                let mut st = conn.prepare_cached(
                    "INSERT INTO edges(src, dst, edge_type, provenance, confidence)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(src, dst, edge_type, provenance)
                     DO UPDATE SET confidence = CASE
                       WHEN confidence = excluded.confidence THEN confidence
                       WHEN ?6 IN (confidence, excluded.confidence)
                         OR ?7 IN (confidence, excluded.confidence) THEN ?7
                       ELSE max(confidence, excluded.confidence) END",
                )?;
                st.execute(params![
                    src,
                    dst,
                    rec.edge_type.as_str(),
                    rec.provenance.as_str(),
                    rec.confidence,
                    QUALIFIED_CALL,
                    BOTH_WAYS,
                ])?;
            }
        }
        self.pending += 1;
        if self.pending >= self.batch_size {
            self.commit(conn)?;
        }
        Ok(())
    }

    /// Commit any open batch. Call once after the op stream ends.
    pub fn finish(&mut self, conn: &Connection) -> Result<()> {
        self.commit(conn)
    }

    fn ensure_txn(&mut self, conn: &Connection) -> Result<()> {
        // Inside `Store::atomically` the transaction is not this writer's.
        if !self.in_txn && conn.is_autocommit() {
            conn.execute_batch("BEGIN")?;
            self.in_txn = true;
        }
        Ok(())
    }

    fn commit(&mut self, conn: &Connection) -> Result<()> {
        if self.in_txn {
            conn.execute_batch("COMMIT")?;
            self.in_txn = false;
        }
        self.pending = 0;
        Ok(())
    }

    /// Insert a definition node, or upgrade a previously stubbed row of the same
    /// qname to its real label/location. Returns the row id.
    fn upsert_node(&mut self, conn: &Connection, rec: &NodeRecord) -> Result<i64> {
        let sym = self.interner.get_or_intern(&rec.qname);
        if let Some(&id) = self.local.get(&sym) {
            return Ok(id);
        }
        let id = self.upsert_definition(conn, rec, sym)?;
        self.local.insert(sym, id);
        Ok(id)
    }

    fn upsert_definition(
        &mut self,
        conn: &Connection,
        rec: &NodeRecord,
        sym: DefaultSymbol,
    ) -> Result<i64> {
        if let Some(&id) = self.ids.get(&sym) {
            // Upgrade a stub (empty file) once its real definition arrives.
            conn.prepare_cached(
                "UPDATE nodes SET label = ?1, file = ?2, start_line = ?3, end_line = ?4
                 WHERE id = ?5 AND file = ''",
            )?
            .execute(params![
                rec.label.as_str(),
                rec.file,
                rec.start_line,
                rec.end_line,
                id,
            ])?;
            // A PHP class has one name in the whole project. Elsewhere `main` in another
            // file is another function.
            if conn.changes() > 0 {
                return Ok(id);
            }
            if !names_are_per_file(&rec.file)
                && let Some(id) = conn
                    .prepare_cached(
                        "SELECT id FROM nodes WHERE qname = ?1 AND file LIKE '%.php' LIMIT 1",
                    )?
                    .query_row(params![rec.qname], |r| r.get(0))
                    .optional()?
            {
                return Ok(id);
            }
        }
        // A prior — possibly separate-process — writer may have left a
        // located-nowhere stub for this qname (referenced before it was
        // defined). This writer's cache only knows what IT has touched, so a
        // fresh instance (every incremental reindex creates one) would
        // otherwise miss the stub-upgrade path above and `INSERT` a second,
        // real-location row alongside the stale stub — splitting the symbol's
        // identity across two rows. Upgrade the stub in place instead, unless this
        // file has its row already.
        if let Some(stub_id) = conn
            .prepare_cached(
                "SELECT id FROM nodes WHERE qname = ?1 AND file = ''
                    AND NOT EXISTS(SELECT 1 FROM nodes WHERE qname = ?1 AND file = ?2) LIMIT 1",
            )?
            .query_row(params![rec.qname, rec.file], |r| r.get(0))
            .optional()?
        {
            conn.prepare_cached(
                "UPDATE nodes SET label = ?1, file = ?2, start_line = ?3, end_line = ?4
                 WHERE id = ?5",
            )?
            .execute(params![
                rec.label.as_str(),
                rec.file,
                rec.start_line,
                rec.end_line,
                stub_id,
            ])?;
            self.ids.insert(sym, stub_id);
            return Ok(stub_id);
        }
        // The symbol is already indexed in this file: it moved. Keep its row, so
        // inbound edges from other files stay attached.
        if let Some(id) = conn
            .prepare_cached("SELECT id FROM nodes WHERE qname = ?1 AND file = ?2 LIMIT 1")?
            .query_row(params![rec.qname, rec.file], |r| r.get(0))
            .optional()?
        {
            conn.prepare_cached(
                "UPDATE OR IGNORE nodes SET label = ?1, start_line = ?2, end_line = ?3
                 WHERE id = ?4",
            )?
            .execute(params![
                rec.label.as_str(),
                rec.start_line,
                rec.end_line,
                id
            ])?;
            self.ids.insert(sym, id);
            return Ok(id);
        }
        conn.prepare_cached(
            "INSERT OR IGNORE INTO nodes(qname, label, file, start_line, end_line, content_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![
            rec.qname,
            rec.label.as_str(),
            rec.file,
            rec.start_line,
            rec.end_line,
            rec.content_hash,
        ])?;
        let id = if conn.changes() > 0 {
            conn.last_insert_rowid()
        } else {
            conn.prepare_cached(
                "SELECT id FROM nodes WHERE qname = ?1 AND file = ?2 AND start_line = ?3",
            )?
            .query_row(params![rec.qname, rec.file, rec.start_line], |r| r.get(0))?
        };
        self.ids.insert(sym, id);
        Ok(id)
    }

    /// Resolve a qname to a row id, creating a located-nowhere stub node if no
    /// definition has been written for it.
    fn resolve_or_stub(&mut self, conn: &Connection, qname: &str, label: NodeLabel) -> Result<i64> {
        let sym = self.interner.get_or_intern(qname);
        if let Some(&id) = self.local.get(&sym).or_else(|| self.ids.get(&sym)) {
            return Ok(id);
        }
        // A prior — possibly separate-process — writer may already have LOCATED
        // this qname (a real definition, `file != ''`). This writer's own
        // interner cache only knows what IT has touched, so a fresh instance
        // (every incremental reindex creates one) would otherwise blindly
        // `INSERT OR IGNORE` a redundant stub row: the table's uniqueness is
        // `(qname, file, start_line)`, and a stub's `('', 0)` never collides
        // with a located row's real `(file, start_line)`. That would split one
        // symbol's inbound edges across two rows. Checking the DB first keeps
        // node identity stable across writer instances, not just within one.
        if let Some(id) = conn
            .prepare_cached(
                "SELECT id FROM nodes WHERE qname = ?1 AND file != ''
                  ORDER BY file LIKE '%.php' DESC, file LIMIT 1",
            )?
            .query_row(params![qname], |r| r.get(0))
            .optional()?
        {
            self.ids.insert(sym, id);
            return Ok(id);
        }
        conn.prepare_cached(
            "INSERT OR IGNORE INTO nodes(qname, label, file, start_line, end_line)
             VALUES (?1, ?2, '', 0, 0)",
        )?
        .execute(params![qname, label.as_str()])?;
        let id = if conn.changes() > 0 {
            conn.last_insert_rowid()
        } else {
            conn.prepare_cached(
                "SELECT id FROM nodes WHERE qname = ?1 AND file = '' AND start_line = 0",
            )?
            .query_row(params![qname], |r| r.get(0))?
        };
        self.ids.insert(sym, id);
        Ok(id)
    }
}

/// Whether two files of this kind can define one name and mean two things.
pub fn names_are_per_file(file: &str) -> bool {
    !file.ends_with(".php")
}

/// Point every call of a name that several files define at the same one of them, unless
/// the caller's own file is one: which came first depends on the order of the writes.
/// A PHP caller means the PHP definition, if there is one.
pub fn settle_shared_names(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE shared_names(qname TEXT PRIMARY KEY, php TEXT, other TEXT);
         INSERT INTO shared_names
           SELECT qname, min(CASE WHEN file LIKE '%.php' THEN file END),
                  min(CASE WHEN file NOT LIKE '%.php' THEN file END)
             FROM nodes WHERE file != ''
            GROUP BY qname
           HAVING count(DISTINCT file) > 1 AND sum(file NOT LIKE '%.php') > 0;
         CREATE TEMP TABLE moved_edges(edge INTEGER PRIMARY KEY, dst INTEGER);
         INSERT OR IGNORE INTO moved_edges
           SELECT edge, (SELECT t.id FROM nodes t WHERE t.qname = m.qname AND t.file = m.target
                          ORDER BY t.start_line LIMIT 1)
             FROM (SELECT e.id AS edge, s.qname, d.file,
                          CASE WHEN c.file LIKE '%.php' THEN coalesce(s.php, s.other)
                               ELSE s.other END AS target
                     FROM shared_names s
                     JOIN nodes d ON d.qname = s.qname AND d.file != ''
                     JOIN edges e ON e.dst = d.id
                     JOIN nodes c ON c.id = e.src
                    WHERE c.file != d.file) m
            WHERE m.target != m.file;
         UPDATE OR REPLACE edges
            SET dst = (SELECT m.dst FROM moved_edges m WHERE m.edge = edges.id)
          WHERE id IN (SELECT edge FROM moved_edges);
         DROP TABLE moved_edges;
         DROP TABLE shared_names;",
    )?;
    Ok(())
}

/// Derive `TESTS` edges from already-written `CALLS` edges (build-plan S6 —
/// `blast_radius` intersects inbound `CALLS` with `TESTS`).
///
/// A syntactic call site sourced from a test-convention file or symbol (PHPUnit
/// `tests/`/`Test`-suffixed class, by far the dominant convention across the
/// pinned PHP corpora) is a direct, observable coverage fact: that test calls
/// that target. This is a real signal derived from the actual extracted call
/// graph, not a guess about runtime coverage — it just doesn't need a separate
/// extraction pass since every `CALLS` edge already carries the caller's file
/// and qualified name. Idempotent (`INSERT OR IGNORE`) and cheap (one indexed
/// join), so it is safe to re-run after every full or incremental (re)index.
pub fn derive_test_edges(conn: &Connection) -> Result<usize> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO edges (src, dst, edge_type, provenance, confidence)
         SELECT e.src, e.dst, 'TESTS', e.provenance, e.confidence
         FROM edges e
         JOIN nodes n ON n.id = e.src
         WHERE e.edge_type = 'CALLS'
           AND (
             n.file LIKE 'tests/%' OR n.file LIKE '%/tests/%'
             OR n.file LIKE 'test/%' OR n.file LIKE '%/test/%'
             OR n.file LIKE 'Tests/%' OR n.file LIKE '%/Tests/%'
             OR n.qname LIKE '%Test::%' OR n.qname LIKE '%Test.%'
             OR n.file GLOB '*_test.go' OR n.file GLOB '*_test.py'
             OR n.file GLOB 'test_*.py' OR n.file GLOB '*/test_*.py'
             OR n.file GLOB '*.test.[jt]s*' OR n.file GLOB '*.spec.[jt]s*'
           )",
        [],
    )?;
    Ok(n)
}

/// The label to give a stub node standing in for an unresolved edge endpoint,
/// inferred from what the edge relates.
fn stub_label(edge_type: EdgeType) -> NodeLabel {
    match edge_type {
        EdgeType::Inherits => NodeLabel::Class,
        EdgeType::Implements => NodeLabel::Interface,
        EdgeType::Imports => NodeLabel::Module,
        EdgeType::UsesType => NodeLabel::Type,
        EdgeType::Configures => NodeLabel::Resource,
        _ => NodeLabel::Function,
    }
}
