//! Runtime edges from OpenTelemetry traces (build-plan S6).
//!
//! A span that names its code (`code.function.name`, or the older
//! `code.namespace` + `code.function`) and whose nearest such ancestor names a
//! different function is an observed call: a `CALLS` edge at
//! [`Provenance::Runtime`]. Functions between the two that have no span of their
//! own are not seen.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::graph::{GraphWriter, Store};
use crate::model::{EdgeRecord, EdgeType, GraphOp, Provenance};

/// Outcome of [`ingest`].
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Ingested {
    pub spans: usize,
    /// Spans that name a function in the graph.
    pub matched: usize,
    /// Distinct observed calls.
    pub calls: usize,
}

struct Span<'a> {
    parent: (&'a str, &'a str),
    /// Qualified name of the graph node this span ran in.
    code: Option<String>,
}

/// Record the calls seen in one OTLP/JSON `ExportTraceServiceRequest`. Only
/// functions already in the graph are linked; a trace never adds nodes.
pub fn ingest(store: &Store, request: &Value) -> Result<Ingested> {
    let resources = request["resourceSpans"]
        .as_array()
        .ok_or_else(|| Error::InvalidInput("expected OTLP/JSON with `resourceSpans`".into()))?;
    let mut spans: HashMap<(&str, &str), Span> = HashMap::new();
    for span in resources
        .iter()
        .flat_map(|r| r["scopeSpans"].as_array().into_iter().flatten())
        .flat_map(|s| s["spans"].as_array().into_iter().flatten())
    {
        let trace = span["traceId"].as_str().unwrap_or_default();
        let id = span["spanId"].as_str().unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let code = match code_name(span) {
            Some(name) => node(store.conn(), &name)?,
            None => None,
        };
        let parent = (trace, span["parentSpanId"].as_str().unwrap_or_default());
        spans.insert((trace, id), Span { parent, code });
    }

    let mut calls: HashSet<(&str, &str)> = HashSet::new();
    for span in spans.values() {
        let Some(callee) = &span.code else { continue };
        let mut at = span.parent;
        // A malformed trace may contain a parent cycle.
        for _ in 0..spans.len() {
            let Some(ancestor) = spans.get(&at) else {
                break;
            };
            if let Some(caller) = &ancestor.code {
                if caller != callee {
                    calls.insert((caller, callee));
                }
                break;
            }
            at = ancestor.parent;
        }
    }

    let mut writer = GraphWriter::new();
    for (caller, callee) in &calls {
        let edge = EdgeRecord {
            src_qname: (*caller).to_string(),
            dst_qname: (*callee).to_string(),
            edge_type: EdgeType::Calls,
            provenance: Provenance::Runtime,
            confidence: 1.0,
        };
        writer.apply(store.conn(), &GraphOp::Edge(edge))?;
    }
    writer.finish(store.conn())?;
    Ok(Ingested {
        spans: spans.len(),
        matched: spans.values().filter(|s| s.code.is_some()).count(),
        calls: calls.len(),
    })
}

fn code_name(span: &Value) -> Option<String> {
    let attribute = |key: &str| {
        span["attributes"]
            .as_array()?
            .iter()
            .find(|a| a["key"] == key)?["value"]["stringValue"]
            .as_str()
            .filter(|v| !v.is_empty())
    };
    if let Some(name) = attribute("code.function.name") {
        return Some(name.to_string());
    }
    let function = attribute("code.function")?;
    Some(match attribute("code.namespace") {
        Some(namespace) => format!("{namespace}::{function}"),
        None => function.to_string(),
    })
}

/// The one function in the graph called `name`, whichever separator the language
/// puts before the method.
fn node(conn: &Connection, name: &str) -> Result<Option<String>> {
    let name = name.trim_start_matches('\\').trim_end_matches("()");
    let mut candidates = vec![name.to_string()];
    for (from, to) in [("::", "."), (".", "::")] {
        if let Some((class, method)) = name.rsplit_once(from) {
            candidates.push(format!("{class}{to}{method}"));
        }
    }
    let mut found = conn.prepare_cached(
        "SELECT qname FROM nodes
          WHERE qname = ?1 AND file != '' AND label IN ('Function', 'Method') LIMIT 1",
    )?;
    for candidate in candidates {
        if let Some(qname) = found.query_row([candidate], |r| r.get(0)).optional()? {
            return Ok(Some(qname));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn span(id: &str, parent: &str, attributes: Value) -> Value {
        json!({ "traceId": "t", "spanId": id, "parentSpanId": parent, "attributes": attributes })
    }

    fn attribute(key: &str, value: &str) -> Value {
        json!({ "key": key, "value": { "stringValue": value } })
    }

    #[test]
    fn nested_spans_become_runtime_calls() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.php"),
            "<?php\nnamespace App;\nclass A { function run() {} }\nclass B { function go() {} }\n",
        )
        .unwrap();
        let mut store = Store::open_in_memory().unwrap();
        crate::index::index_project(dir.path(), &mut store).unwrap();
        let nodes = store.node_count().unwrap();

        let request = json!({ "resourceSpans": [{ "scopeSpans": [{ "spans": [
            span("1", "", json!([attribute("code.function.name", "App\\A::run")])),
            span("2", "1", json!([attribute("db.system", "mysql")])),
            span("3", "2", json!([
                attribute("code.namespace", "App\\B"), attribute("code.function", "go"),
            ])),
            span("4", "3", json!([attribute("code.function.name", "Vendor\\X::y")])),
            span("5", "5", json!([attribute("code.function.name", "App\\B::go")])),
        ] }] }] });
        let expected = Ingested {
            spans: 5,
            matched: 3,
            calls: 1,
        };
        assert_eq!(ingest(&store, &request).unwrap(), expected);
        assert_eq!(ingest(&store, &request).unwrap(), expected);
        assert_eq!(store.node_count().unwrap(), nodes);
        let edges: Vec<(String, String)> = store
            .conn()
            .prepare(
                "SELECT s.qname, d.qname FROM edges e JOIN nodes s ON s.id = e.src
                   JOIN nodes d ON d.id = e.dst WHERE e.provenance = 'runtime'",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            edges,
            [("App\\A::run".to_string(), "App\\B::go".to_string())]
        );
    }

    #[test]
    fn anything_else_is_an_input_error() {
        let store = Store::open_in_memory().unwrap();
        assert!(matches!(
            ingest(&store, &json!([1])),
            Err(Error::InvalidInput(_))
        ));
    }
}
