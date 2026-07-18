//! `query` — the total, typed query surface (lane B). ADR-0003.
//!
//! A structured JSON [`Pattern`] that compiles to a `WITH RECURSIVE` SQL query.
//! The pattern is **total**: every schema-valid input executes. There is no
//! parser, therefore no `unsupported …` branch and no parse error. The JSON
//! Schema for [`Pattern`] ships inline in the `greda_query` MCP tool definition.
//!
//! [`SqlQueryEngine`] compiles a `Pattern` to a single `WITH RECURSIVE` statement:
//! `from` seeds a CTE, each `walk` step chains another CTE (bounded `hops`
//! `"lo..hi"` → a recursive CTE with a depth bound), `min_provenance` becomes a
//! `provenance IN (…)` filter built from the ascending trust order
//! (`Heuristic < Syntactic < Lsp < Runtime`), and `~`-prefixed `match`/`file`
//! values become `REGEXP` predicates (others equality). The FTS5 `greda_split`
//! tokenizer used by `symbols_fts` lives in [`mod@tokenizer`]; see its module
//! docs for the coordinator wiring note.

mod tokenizer;

pub use tokenizer::register_tokenizer;

use rusqlite::Connection;
use rusqlite::types::Value;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::model::{EdgeType, NodeLabel, Provenance};

/// Direction to traverse an edge in a [`WalkStep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Follow edges where the current node is `src`.
    Out,
    /// Follow edges where the current node is `dst`.
    In,
}

/// A node predicate: any subset constrains; an empty predicate matches all.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct NodeMatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<NodeLabel>,
    /// Exact field equalities, e.g. `{ "path": "~^/api/orders" }`. A `~` prefix
    /// on a value denotes a regex match.
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_: Option<std::collections::BTreeMap<String, String>>,
    /// File-path constraint. A `~` prefix denotes a regex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// One hop (or bounded range of hops) along an edge type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct WalkStep {
    pub edge: EdgeType,
    pub dir: Direction,
    /// Hop range as `"lo..hi"` (e.g. `"1..5"`). Absent = exactly one hop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hops: Option<String>,
    /// Minimum provenance tier an edge must carry to be traversed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_provenance: Option<Provenance>,
}

/// The typed query pattern. Compiles 1:1 to a recursive CTE.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Pattern {
    pub from: NodeMatch,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub walk: Vec<WalkStep>,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub where_: Option<NodeMatch>,
    #[serde(default, rename = "return")]
    pub return_: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// A tabular result set: named columns and rows of JSON scalar values.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Rows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
}

/// Executes a [`Pattern`] against a project graph.
pub trait QueryEngine {
    /// Run the pattern and return a tabular result. Total function: any valid
    /// `Pattern` executes.
    fn run(&self, pattern: &Pattern) -> Result<Rows>;
}

/// Placeholder engine. Retained for the S0 object-safety gate; real execution is
/// [`SqlQueryEngine`].
#[derive(Debug, Default)]
pub struct UnimplementedQueryEngine;

impl QueryEngine for UnimplementedQueryEngine {
    fn run(&self, _pattern: &Pattern) -> Result<Rows> {
        todo!("use SqlQueryEngine")
    }
}

/// The [`QueryEngine`] implementation: compiles a [`Pattern`] to one
/// `WITH RECURSIVE` SQL statement and runs it over a borrowed connection.
pub struct SqlQueryEngine<'c> {
    conn: &'c Connection,
}

impl<'c> SqlQueryEngine<'c> {
    /// Borrow a connection and register the `regexp` scalar function used by
    /// `~`-prefixed match/file predicates.
    pub fn new(conn: &'c Connection) -> Result<Self> {
        register_regexp(conn)?;
        Ok(Self { conn })
    }
}

impl QueryEngine for SqlQueryEngine<'_> {
    fn run(&self, pattern: &Pattern) -> Result<Rows> {
        let (sql, columns, params) = compile(pattern);
        let ncols = columns.len();
        let mut stmt = self.conn.prepare(&sql)?;
        let mapped = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            let mut out = Vec::with_capacity(ncols);
            for i in 0..ncols {
                out.push(value_to_json(row.get::<_, Value>(i)?));
            }
            Ok(out)
        })?;
        let mut rows = Vec::new();
        for r in mapped {
            rows.push(r?);
        }
        Ok(Rows { columns, rows })
    }
}

/// Register the `regexp` scalar function (SQLite calls it for `col REGEXP pat`,
/// i.e. `regexp(pat, col)`), caching the compiled pattern per statement.
fn register_regexp(conn: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "regexp",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let re = ctx.get_or_create_aux(
                0,
                |vr: rusqlite::types::ValueRef<'_>| -> std::result::Result<
                    regex::Regex,
                    Box<dyn std::error::Error + Send + Sync + 'static>,
                > { Ok(regex::Regex::new(vr.as_str()?)?) },
            )?;
            let text: Option<String> = ctx.get(1)?;
            Ok(text.is_some_and(|t| re.is_match(&t)))
        },
    )?;
    Ok(())
}

fn value_to_json(v: Value) -> serde_json::Value {
    match v {
        Value::Null | Value::Blob(_) => serde_json::Value::Null,
        Value::Integer(i) => serde_json::Value::from(i),
        Value::Real(f) => serde_json::Value::from(f),
        Value::Text(s) => serde_json::Value::String(s),
    }
}

/// Map a `match` key to a real `nodes` column. Unknown keys yield `None` and are
/// silently ignored (schema v1 has no property store) — totality is preserved.
fn column_for(key: &str) -> Option<&'static str> {
    match key {
        "qname" => Some("qname"),
        "file" => Some("file"),
        "label" => Some("label"),
        "content_hash" => Some("content_hash"),
        "line" | "start_line" => Some("start_line"),
        "end_line" => Some("end_line"),
        _ => None,
    }
}

/// `provenance IN (…)` for every tier at or above `floor` in the trust order.
fn provenance_in_list(floor: Provenance) -> String {
    const ALL: [Provenance; 5] = [
        Provenance::Heuristic,
        Provenance::Syntactic,
        Provenance::Facade,
        Provenance::Lsp,
        Provenance::Runtime,
    ];
    let allowed: Vec<String> = ALL
        .iter()
        .filter(|p| **p >= floor)
        .map(|p| format!("'{}'", p.as_str()))
        .collect();
    format!("({})", allowed.join(", "))
}

/// Parse a `"lo..hi"` hop range; any malformed input falls back to a single hop.
fn parse_hops(s: &str) -> (u32, u32) {
    if let Some((lo, hi)) = s.split_once("..")
        && let (Ok(lo), Ok(hi)) = (lo.trim().parse::<u32>(), hi.trim().parse::<u32>())
    {
        return (lo.min(hi), lo.max(hi));
    }
    (1, 1)
}

/// Compile a node predicate to SQL conditions over `alias`, pushing bound
/// parameters (enum-derived tokens are inlined; user values are always bound).
fn node_conditions(m: &NodeMatch, alias: &str, params: &mut Vec<Value>) -> Vec<String> {
    let mut conds = Vec::new();
    if let Some(label) = m.label {
        conds.push(format!("{alias}.label = '{}'", label.as_str()));
    }
    if let Some(map) = &m.match_ {
        for (key, val) in map {
            let Some(col) = column_for(key) else {
                continue;
            };
            if let Some(rx) = val.strip_prefix('~') {
                conds.push(format!("{alias}.{col} REGEXP ?"));
                params.push(Value::Text(rx.to_string()));
            } else {
                conds.push(format!("{alias}.{col} = ?"));
                params.push(Value::Text(val.clone()));
            }
        }
    }
    if let Some(file) = &m.file {
        if let Some(rx) = file.strip_prefix('~') {
            conds.push(format!("{alias}.file REGEXP ?"));
            params.push(Value::Text(rx.to_string()));
        } else {
            conds.push(format!("{alias}.file = ?"));
            params.push(Value::Text(file.clone()));
        }
    }
    conds
}

/// Compile the `return` list to `(column names, SQL select list)`. Unknown
/// columns are ignored; an empty result defaults to `qname`. `prov_expr` is the
/// SQL expression that yields the `provenance` column — `f.prov` when a walk was
/// traversed, or `NULL` for the no-walk direct path (no edge, no provenance).
fn compile_return(cols: &[String], prov_expr: &str) -> (Vec<String>, String) {
    let mut names = Vec::new();
    let mut exprs = Vec::new();
    for c in cols {
        let (expr, name): (String, &str) = match c.as_str() {
            "qname" => ("n.qname".into(), "qname"),
            "file" => ("n.file".into(), "file"),
            "line" => ("n.start_line".into(), "line"),
            "provenance" => (prov_expr.to_string(), "provenance"),
            "label" => ("n.label".into(), "label"),
            _ => continue,
        };
        names.push(name.to_string());
        exprs.push(format!("{expr} AS {name}"));
    }
    if names.is_empty() {
        names.push("qname".to_string());
        exprs.push("n.qname AS qname".to_string());
    }
    (names, exprs.join(", "))
}

/// Compile a [`Pattern`] to `(sql, column names, bound params)`.
fn compile(pattern: &Pattern) -> (String, Vec<String>, Vec<Value>) {
    let mut params: Vec<Value> = Vec::new();
    let mut ctes: Vec<String> = Vec::new();

    // Seed conditions from `from` (bound params pushed first, before any `where`).
    let from_conds = node_conditions(&pattern.from, "n", &mut params);

    let limit_sql = pattern
        .limit
        .map(|l| format!(" LIMIT {l}"))
        .unwrap_or_default();

    // Fast path: no walk. The whole recursive-CTE machinery collapses to a direct
    // scan of `nodes`, so SQLite can use the label/qname index and stop at LIMIT
    // instead of materialising and sorting the entire matched set (the difference
    // between ~8 ms and sub-ms on a broad `from` over a large graph). Provenance
    // is NULL because no edge was traversed.
    if pattern.walk.is_empty() {
        let mut conds = from_conds;
        if let Some(m) = &pattern.where_ {
            conds.extend(node_conditions(m, "n", &mut params));
        }
        let where_sql = if conds.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conds.join(" AND "))
        };
        let (columns, select_list) = compile_return(&pattern.return_, "NULL");
        let sql = format!("SELECT {select_list} FROM nodes n{where_sql} ORDER BY n.id{limit_sql}");
        return (sql, columns, params);
    }

    // step0 — seed node set from `from`. Carries (id, prov) with prov = NULL.
    let from_where = if from_conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", from_conds.join(" AND "))
    };
    ctes.push(format!(
        "step0(id, prov) AS (SELECT n.id, NULL FROM nodes n{from_where})"
    ));

    // One CTE per walk step, threading (id, prov = provenance of the last edge).
    let mut prev = String::from("step0");
    for (idx, step) in pattern.walk.iter().enumerate() {
        let name = format!("step{}", idx + 1);
        let (from_col, to_col) = match step.dir {
            Direction::Out => ("src", "dst"),
            Direction::In => ("dst", "src"),
        };
        let edge = step.edge.as_str();
        let prov_filter = match step.min_provenance {
            Some(floor) => format!(" AND e.provenance IN {}", provenance_in_list(floor)),
            None => String::new(),
        };
        match &step.hops {
            Some(hops) => {
                let (lo, hi) = parse_hops(hops);
                let walk = format!("walk{}", idx + 1);
                ctes.push(format!(
                    "{walk}(id, prov, depth) AS (SELECT p.id, NULL, 0 FROM {prev} p \
                     UNION SELECT e.{to_col}, e.provenance, w.depth + 1 FROM {walk} w \
                     JOIN edges e ON e.{from_col} = w.id \
                     WHERE e.edge_type = '{edge}'{prov_filter} AND w.depth + 1 <= {hi})"
                ));
                ctes.push(format!(
                    "{name}(id, prov) AS (SELECT DISTINCT id, prov FROM {walk} \
                     WHERE depth BETWEEN {lo} AND {hi})"
                ));
            }
            None => {
                ctes.push(format!(
                    "{name}(id, prov) AS (SELECT DISTINCT e.{to_col}, e.provenance \
                     FROM {prev} p JOIN edges e ON e.{from_col} = p.id \
                     WHERE e.edge_type = '{edge}'{prov_filter})"
                ));
            }
        }
        prev = name;
    }

    // Final projection: `where` filter on the reached nodes, then return + limit.
    let where_conds = pattern
        .where_
        .as_ref()
        .map(|m| node_conditions(m, "n", &mut params))
        .unwrap_or_default();
    let where_sql = if where_conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", where_conds.join(" AND "))
    };
    let (columns, select_list) = compile_return(&pattern.return_, "f.prov");

    let sql = format!(
        "WITH RECURSIVE {ctes} SELECT {select_list} FROM {prev} f \
         JOIN nodes n ON n.id = f.id{where_sql} ORDER BY n.id, f.prov{limit_sql}",
        ctes = ctes.join(", "),
    );
    (sql, columns, params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Store;

    fn seed(store: &Store) {
        let conn = store.conn();
        conn.execute_batch(
            "INSERT INTO nodes (id, qname, label, file, start_line, end_line) VALUES
                (1, 'A', 'Function', 'a.rs', 1, 2),
                (2, 'B', 'Function', 'b.rs', 3, 4),
                (3, 'C', 'Function', 'repo/C.rs', 5, 6);
             INSERT INTO edges (src, dst, edge_type, provenance, confidence) VALUES
                (1, 2, 'CALLS', 'lsp', 1.0),
                (2, 3, 'CALLS', 'syntactic', 1.0);",
        )
        .unwrap();
    }

    fn qnames(rows: &Rows) -> Vec<String> {
        rows.rows
            .iter()
            .map(|r| r[0].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn direct_hop() {
        let store = Store::open_in_memory().unwrap();
        seed(&store);
        let engine = SqlQueryEngine::new(store.conn()).unwrap();
        let pattern: Pattern = serde_json::from_value(serde_json::json!({
            "from": { "match": { "qname": "A" } },
            "walk": [ { "edge": "CALLS", "dir": "out" } ],
            "return": ["qname"]
        }))
        .unwrap();
        assert_eq!(qnames(&engine.run(&pattern).unwrap()), vec!["B"]);
    }

    #[test]
    fn multi_hop_range() {
        let store = Store::open_in_memory().unwrap();
        seed(&store);
        let engine = SqlQueryEngine::new(store.conn()).unwrap();
        let pattern: Pattern = serde_json::from_value(serde_json::json!({
            "from": { "match": { "qname": "A" } },
            "walk": [ { "edge": "CALLS", "dir": "out", "hops": "1..5" } ],
            "return": ["qname"]
        }))
        .unwrap();
        assert_eq!(qnames(&engine.run(&pattern).unwrap()), vec!["B", "C"]);
    }

    #[test]
    fn min_provenance_filters_weaker_edges() {
        let store = Store::open_in_memory().unwrap();
        seed(&store);
        let engine = SqlQueryEngine::new(store.conn()).unwrap();
        // B->C is `syntactic` (< lsp) so C is unreachable at min_provenance lsp.
        let pattern: Pattern = serde_json::from_value(serde_json::json!({
            "from": { "match": { "qname": "A" } },
            "walk": [ { "edge": "CALLS", "dir": "out", "hops": "1..5",
                        "min_provenance": "lsp" } ],
            "return": ["qname", "provenance"]
        }))
        .unwrap();
        let rows = engine.run(&pattern).unwrap();
        assert_eq!(qnames(&rows), vec!["B"]);
        assert_eq!(rows.rows[0][1].as_str().unwrap(), "lsp");
    }

    #[test]
    fn regex_file_match() {
        let store = Store::open_in_memory().unwrap();
        seed(&store);
        let engine = SqlQueryEngine::new(store.conn()).unwrap();
        let pattern: Pattern = serde_json::from_value(serde_json::json!({
            "from": { "label": "Function" },
            "where": { "file": "~C\\.rs$" },
            "return": ["qname"]
        }))
        .unwrap();
        assert_eq!(qnames(&engine.run(&pattern).unwrap()), vec!["C"]);
    }

    #[test]
    fn totality_unknown_match_field_still_executes() {
        let store = Store::open_in_memory().unwrap();
        seed(&store);
        let engine = SqlQueryEngine::new(store.conn()).unwrap();
        // `path` is not a schema-v1 column: ignored, query still runs (no error).
        let pattern: Pattern = serde_json::from_value(serde_json::json!({
            "from": { "label": "Route", "match": { "path": "~^/api" } },
            "return": ["qname"]
        }))
        .unwrap();
        assert!(engine.run(&pattern).unwrap().rows.is_empty());
    }

    #[test]
    fn greda_split_finds_camelcase_subtoken() {
        let store = Store::open_in_memory().unwrap();
        store
            .conn()
            .execute_batch("INSERT INTO symbols_fts (qname, file) VALUES ('getUserName', 'x.rs');")
            .unwrap();
        let hits: i64 = store
            .conn()
            .query_row(
                "SELECT count(*) FROM symbols_fts WHERE symbols_fts MATCH 'user'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);
    }
}
