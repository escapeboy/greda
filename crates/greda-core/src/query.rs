//! `query` — the total, typed query surface (lane B). ADR-0003.
//!
//! A structured JSON [`Pattern`] that compiles to a `WITH RECURSIVE` SQL query.
//! The pattern is **total**: every schema-valid input executes. There is no
//! parser, therefore no `unsupported …` branch and no parse error. The JSON
//! Schema for [`Pattern`] ships inline in the `greda_query` MCP tool definition.

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::model::{EdgeType, NodeLabel, Provenance};

/// Direction to traverse an edge in a [`WalkStep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Follow edges where the current node is `src`.
    Out,
    /// Follow edges where the current node is `dst`.
    In,
}

/// A node predicate: any subset constrains; an empty predicate matches all.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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

/// Placeholder engine. Lane B replaces this with the pattern → recursive-CTE
/// SQL compiler and the FTS5 + `greda_split` retrieval path.
#[derive(Debug, Default)]
pub struct UnimplementedQueryEngine;

impl QueryEngine for UnimplementedQueryEngine {
    fn run(&self, _pattern: &Pattern) -> Result<Rows> {
        todo!("lane B: pattern → WITH RECURSIVE SQL compiler")
    }
}
