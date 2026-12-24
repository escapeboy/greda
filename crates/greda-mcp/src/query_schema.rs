//! Inline JSON Schema for `greda_query` — the total, typed pattern surface.
//!
//! mcp-surface.md: "The JSON Schema is inline in the tool definition, so the
//! agent has the full grammar in context at zero warm-up cost." The schema here
//! is hand-authored to stay flat and inline (schemars emits `$ref`/`$defs` that
//! would fragment the grammar). It is NOT a free-floating copy, though: since the
//! coordinator wired a `schemars` derive onto `greda_core::query::Pattern` and
//! the model enums (feature `schemars`), [`tests`] now verifies the hand-authored
//! `NodeLabel`/`EdgeType`/`Provenance`/`Direction` value sets against the DERIVED
//! schema — so the enums have one source of truth and drift fails the build.
//! Representative patterns are still round-tripped through the real `Pattern`
//! deserialiser as a second guard.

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
    json!([
        "heuristic",
        "syntactic",
        "facade",
        "typed",
        "lsp",
        "runtime"
    ])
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
            "limit": { "type": "integer", "minimum": 0 },
            "project": { "type": "string", "description": "Project name. Optional when only one is indexed. Not part of the pattern." }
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

    /// Collect every string in an `enum` array or `const` anywhere in a schema
    /// JSON tree — the derived enum's value set, regardless of how schemars nests
    /// it (top-level `enum`, `oneOf`/`anyOf` of `const`s, `$defs`).
    fn string_consts(v: &Value, out: &mut std::collections::BTreeSet<String>) {
        match v {
            Value::Object(map) => {
                if let Some(Value::Array(items)) = map.get("enum") {
                    for it in items {
                        if let Value::String(s) = it {
                            out.insert(s.clone());
                        }
                    }
                }
                if let Some(Value::String(s)) = map.get("const") {
                    out.insert(s.clone());
                }
                for val in map.values() {
                    string_consts(val, out);
                }
            }
            Value::Array(arr) => arr.iter().for_each(|e| string_consts(e, out)),
            _ => {}
        }
    }

    fn derived_values<T: schemars::JsonSchema>() -> std::collections::BTreeSet<String> {
        let schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
        let mut set = std::collections::BTreeSet::new();
        string_consts(&schema, &mut set);
        set
    }

    fn authored_values(v: Value) -> std::collections::BTreeSet<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect()
    }

    /// The hand-authored enum lists MUST equal the sets schemars derives from the
    /// core types. This is the "one source of truth" guard: add an `EdgeType` in
    /// `greda_core::model` and forget it here → this test fails.
    #[test]
    fn authored_enums_match_derived() {
        assert_eq!(
            authored_values(node_labels()),
            derived_values::<greda_core::model::NodeLabel>(),
            "NodeLabel enum drift between inline schema and derived JsonSchema"
        );
        assert_eq!(
            authored_values(edge_types()),
            derived_values::<greda_core::model::EdgeType>(),
            "EdgeType enum drift between inline schema and derived JsonSchema"
        );
        assert_eq!(
            authored_values(provenance()),
            derived_values::<greda_core::model::Provenance>(),
            "Provenance enum drift between inline schema and derived JsonSchema"
        );
        assert_eq!(
            authored_values(json!(["out", "in"])),
            derived_values::<greda_core::query::Direction>(),
            "Direction enum drift between inline schema and derived JsonSchema"
        );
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
