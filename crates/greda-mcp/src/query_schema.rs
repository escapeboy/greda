//! Inline JSON Schema for `greda_query` — the total, typed pattern surface.
//!
//! mcp-surface.md: "The JSON Schema is inline in the tool definition, so the
//! agent has the full grammar in context at zero warm-up cost." The schema here
//! mirrors [`greda_core::query::Pattern`] exactly. We cannot `derive` it from
//! the core type (that type lives in a crate lane C does not edit — see the
//! coordinator note about adding a `schemars` derive there), so it is
//! hand-authored and guarded by [`tests`], which round-trips representative
//! patterns through the real `Pattern` deserialiser.

use rmcp::model::JsonObject;
use serde_json::{Value, json};

/// Enum of valid `NodeLabel` values, in the exact serialised spelling.
fn node_labels() -> Value {
    json!([
        "Project",
        "Package",
        "Folder",
        "File",
        "Module",
        "Class",
        "Function",
        "Method",
        "Interface",
        "Enum",
        "Type",
        "Route",
        "Resource"
    ])
}

/// Enum of valid `EdgeType` values (SCREAMING_SNAKE_CASE, as serialised).
fn edge_types() -> Value {
    json!([
        "CONTAINS_PACKAGE",
        "CONTAINS_FOLDER",
        "CONTAINS_FILE",
        "DEFINES",
        "DEFINES_METHOD",
        "IMPORTS",
        "CALLS",
        "HTTP_CALLS",
        "ASYNC_CALLS",
        "IMPLEMENTS",
        "INHERITS",
        "HANDLES",
        "USAGE",
        "CONFIGURES",
        "WRITES",
        "MEMBER_OF",
        "TESTS",
        "USES_TYPE",
        "FILE_CHANGES_WITH",
        "EMITS",
        "LISTENS_ON",
        "DATA_FLOWS",
        "SIMILAR_TO",
        "SEMANTICALLY_RELATED"
    ])
}

/// Enum of valid `Provenance` tiers (ascending trust).
fn provenance() -> Value {
    json!(["heuristic", "syntactic", "lsp", "runtime"])
}

/// A `NodeMatch` subschema.
fn node_match() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "label": { "enum": node_labels(), "description": "Node label to match." },
            "match": {
                "type": "object",
                "additionalProperties": { "type": "string" },
                "description": "Field equalities; a `~` value prefix denotes a regex."
            },
            "file": { "type": "string", "description": "File-path constraint; `~` prefix = regex." }
        }
    })
}

/// Build the full `greda_query` input schema (the `Pattern` grammar).
pub fn pattern_schema() -> JsonObject {
    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Pattern",
        "type": "object",
        "additionalProperties": false,
        "required": ["from", "return"],
        "properties": {
            "from": node_match(),
            "walk": {
                "type": "array",
                "description": "Ordered edge hops from the `from` node set.",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["edge", "dir"],
                    "properties": {
                        "edge": { "enum": edge_types() },
                        "dir": { "enum": ["out", "in"], "description": "out = current node is src; in = dst." },
                        "hops": { "type": "string", "description": "Hop range `\"lo..hi\"` (e.g. `\"1..5\"`); absent = one hop." },
                        "min_provenance": { "enum": provenance() }
                    }
                }
            },
            "where": node_match(),
            "return": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Columns to project (e.g. `qname`, `file`, `line`)."
            },
            "limit": { "type": "integer", "minimum": 0 }
        }
    });
    match schema {
        Value::Object(map) => map,
        _ => unreachable!("pattern schema root is an object literal"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use greda_core::query::Pattern;

    /// Representative patterns that MUST deserialise into the real `Pattern`
    /// type. If this drifts from `pattern_schema`, the schema is lying.
    fn fixtures() -> Vec<Value> {
        vec![
            // Minimal: just a from + return.
            json!({ "from": { "label": "Function" }, "return": ["qname"] }),
            // A callers walk with a provenance floor.
            json!({
                "from": { "match": { "qname": "App\\OrderService::recalculate" } },
                "walk": [ { "edge": "CALLS", "dir": "in", "hops": "1..5", "min_provenance": "lsp" } ],
                "return": ["qname", "file", "line"],
                "limit": 20
            }),
            // A file-regex constrained node match with a where clause.
            json!({
                "from": { "label": "Route", "file": "~^app/Http" },
                "walk": [ { "edge": "HANDLES", "dir": "out" } ],
                "where": { "label": "Method" },
                "return": ["qname"]
            }),
        ]
    }

    #[test]
    fn fixtures_deserialise_into_pattern() {
        for f in fixtures() {
            let p: Result<Pattern, _> = serde_json::from_value(f.clone());
            assert!(
                p.is_ok(),
                "fixture failed to parse as Pattern: {f}\n{:?}",
                p.err()
            );
        }
    }

    #[test]
    fn schema_is_object_with_required_keys() {
        let s = pattern_schema();
        assert_eq!(s.get("type").and_then(Value::as_str), Some("object"));
        let req = s.get("required").and_then(Value::as_array).unwrap();
        assert!(req.iter().any(|v| v == "from"));
        assert!(req.iter().any(|v| v == "return"));
    }

    #[test]
    fn round_trip_pattern_serialises_within_schema_shape() {
        // A Pattern built in Rust, serialised, must present only keys the schema
        // declares — a cheap guard that the grammar and the type agree.
        let p = Pattern {
            from: greda_core::query::NodeMatch {
                label: Some(greda_core::model::NodeLabel::Class),
                match_: None,
                file: None,
            },
            walk: vec![],
            where_: None,
            return_: vec!["qname".to_string()],
            limit: None,
        };
        let v = serde_json::to_value(&p).unwrap();
        let obj = v.as_object().unwrap();
        let allowed = ["from", "walk", "where", "return", "limit"];
        for key in obj.keys() {
            assert!(
                allowed.contains(&key.as_str()),
                "unexpected serialised key: {key}"
            );
        }
    }
}
