//! SCIP import (build-plan S6): edges from an `index.scip` that a language's own
//! indexer wrote (`scip-php`, `scip-typescript`, …). A compiler front end resolved
//! them, so they are stored at [`Provenance::Lsp`].

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use greda_core::graph::{GraphWriter, Store};
use greda_core::model::{EdgeRecord, EdgeType, GraphOp, Provenance};
use greda_core::{Error, Result, registry};
use protobuf::Message;
use rusqlite::Connection;
use scip::types::{Document, Index, SymbolRole};

/// The index is decoded in memory, so an absurd file is refused. The SCIP index of
/// a large monorepo is a few hundred MB.
const MAX_BYTES: u64 = 1 << 30;

/// Outcome of an import.
#[derive(Debug, Default, serde::Serialize)]
pub struct ScipImport {
    /// `CALLS` edges written at `Provenance::Lsp`.
    pub edges: usize,
    /// Documents used.
    pub files: usize,
    /// Documents left out: changed since the SCIP index was written, or not in
    /// this repository.
    pub skipped: usize,
}

/// Add the calls recorded in the SCIP index at `path` to an indexed graph.
///
/// SCIP names symbols its own way, so definitions and references are matched to
/// graph nodes by file and line.
///
/// Its edges are trusted, so `path` must come from the user. Never pick up a file
/// just because a repository contains one: a cloned repository could forge it.
pub fn import(root: &Path, store: &Store, path: &Path) -> Result<ScipImport> {
    let file = std::fs::File::open(path)?;
    let written = file.metadata()?.modified()?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::InvalidInput(format!(
            "{} is larger than 1 GiB",
            path.display()
        )));
    }
    let index = Index::parse_from_bytes(&bytes)
        .map_err(|e| Error::InvalidInput(format!("{} is not a SCIP index: {e}", path.display())))?;
    let current = |doc: &&Document| {
        registry::file_in_repo(root, &doc.relative_path)
            .and_then(|f| f.metadata().ok()?.modified().ok())
            .is_some_and(|changed| changed <= written)
    };
    let documents: Vec<&Document> = index.documents.iter().filter(current).collect();
    let conn = store.conn();

    let mut definitions: HashMap<&str, String> = HashMap::new();
    for doc in &documents {
        for o in &doc.occurrences {
            if is_definition(o.symbol_roles)
                && !scip::symbol::is_local_symbol(&o.symbol)
                && let Some(line) = line(&o.range)
                && let Some(qname) = defined_at(conn, &doc.relative_path, line)?
            {
                definitions.insert(&o.symbol, qname);
            }
        }
    }

    let mut done = ScipImport {
        files: documents.len(),
        skipped: index.documents.len() - documents.len(),
        ..Default::default()
    };
    let mut writer = GraphWriter::new();
    for doc in &documents {
        for o in &doc.occurrences {
            if is_definition(o.symbol_roles) {
                continue;
            }
            let (Some(target), Some(line)) = (definitions.get(o.symbol.as_str()), line(&o.range))
            else {
                continue;
            };
            let Some(caller) = enclosing(conn, &doc.relative_path, line)? else {
                continue;
            };
            let edge = EdgeRecord {
                src_qname: caller,
                dst_qname: target.clone(),
                edge_type: EdgeType::Calls,
                provenance: Provenance::Lsp,
                confidence: 1.0,
            };
            writer.apply(conn, &GraphOp::Edge(edge))?;
            done.edges += 1;
        }
    }
    writer.finish(conn)?;
    Ok(done)
}

fn is_definition(roles: i32) -> bool {
    roles & SymbolRole::Definition as i32 != 0
}

/// 1-based line of a SCIP range.
fn line(range: &[i32]) -> Option<i64> {
    range.first().map(|l| i64::from(*l) + 1)
}

/// The innermost function whose span covers `line`.
fn enclosing(conn: &Connection, file: &str, line: i64) -> Result<Option<String>> {
    one(
        conn,
        "SELECT qname FROM nodes
          WHERE file = ?1 AND label IN ('Function', 'Method')
            AND start_line <= ?2 AND end_line >= ?2
          ORDER BY start_line DESC, end_line LIMIT 1",
        file,
        line,
    )
}

/// The function whose name is on `line`. Its node may start a little earlier, at
/// an attribute or modifier.
fn defined_at(conn: &Connection, file: &str, line: i64) -> Result<Option<String>> {
    one(
        conn,
        "SELECT qname FROM nodes
          WHERE file = ?1 AND label IN ('Function', 'Method')
            AND start_line BETWEEN ?2 - 5 AND ?2 AND end_line >= ?2
          ORDER BY start_line DESC, end_line LIMIT 1",
        file,
        line,
    )
}

fn one(conn: &Connection, sql: &str, file: &str, line: i64) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .prepare_cached(sql)?
        .query_row(rusqlite::params![file, line], |r| r.get(0))
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use scip::types::Occurrence;

    fn occurrence(line: i32, symbol: &str, roles: i32) -> Occurrence {
        Occurrence {
            range: vec![line, 4, 9],
            symbol: symbol.into(),
            symbol_roles: roles,
            ..Default::default()
        }
    }

    #[test]
    fn references_become_type_exact_calls() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("a.ts"),
            "export class A {\n  run() {\n    return 1;\n  }\n}\nexport class B {\n  run() {\n    return 2;\n  }\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("b.ts"),
            "import { B } from './a';\nfunction main(b: B) {\n  b.run();\n}\n",
        )
        .unwrap();
        let mut store = Store::open_in_memory().unwrap();
        greda_core::index::index_project(root, &mut store).unwrap();

        let definition = SymbolRole::Definition as i32;
        let document = |path: &str, occurrences| Document {
            relative_path: path.into(),
            occurrences,
            ..Default::default()
        };
        let symbol = "scip-typescript npm x 1 a.ts/B#run().";
        let index = Index {
            documents: vec![
                document("a.ts", vec![occurrence(6, symbol, definition)]),
                document(
                    "b.ts",
                    vec![occurrence(0, symbol, 0), occurrence(2, symbol, 0)],
                ),
                document("../../etc/passwd", vec![occurrence(0, symbol, 0)]),
            ],
            ..Default::default()
        };
        let path = root.join("index.scip");
        std::fs::write(&path, index.write_to_bytes().unwrap()).unwrap();

        let done = import(root, &store, &path).unwrap();
        assert_eq!((done.edges, done.files, done.skipped), (1, 2, 1));
        let (caller, line): (String, i64) = store
            .conn()
            .query_row(
                "SELECT s.qname, d.start_line FROM edges e
                   JOIN nodes s ON s.id = e.src JOIN nodes d ON d.id = e.dst
                  WHERE e.provenance = 'lsp'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(caller.ends_with("main"), "{caller}");
        assert_eq!(line, 7, "B::run, not A::run");
    }

    #[test]
    fn garbage_is_an_input_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.scip");
        std::fs::write(&path, b"\xff\xff not protobuf").unwrap();
        let store = Store::open_in_memory().unwrap();
        assert!(matches!(
            import(dir.path(), &store, &path),
            Err(Error::InvalidInput(_))
        ));
    }
}
