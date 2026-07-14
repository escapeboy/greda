//! `layout` — deterministic Sugiyama layered-DAG layout (lane B). ADR-0007.
//!
//! Lives in `greda-core`, in Rust, so it compiles to WASM for the embedded web
//! UI *and* is called over the admin API by the macOS app. One layout
//! implementation, two renderers. Deterministic: same graph → same picture.

use crate::model::{EdgeType, Provenance};

/// A subgraph to lay out: a set of nodes and the edges between them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Subgraph {
    pub nodes: Vec<LayoutNode>,
    pub edges: Vec<LayoutEdge>,
}

/// A node participating in layout, identified by its project-DB row id.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutNode {
    pub id: i64,
    pub qname: String,
}

/// A directed edge participating in layout. Edge style in the renderer is a
/// function of `provenance` (solid = lsp, dashed = syntactic, dotted = heuristic).
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutEdge {
    pub src: i64,
    pub dst: i64,
    pub edge_type: EdgeType,
    pub provenance: Provenance,
}

/// Assigned position for one node: a discrete layer (call depth) and float
/// coordinates within it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub id: i64,
    pub layer: u32,
    pub x: f32,
    pub y: f32,
}

/// The computed layout: one [`Position`] per input node.
pub type Positions = Vec<Position>;

/// Computes a layered DAG layout.
pub trait Layout {
    /// Layer assignment → crossing minimisation → coordinate assignment.
    /// Deterministic for a given `subgraph`.
    fn sugiyama(&self, subgraph: &Subgraph) -> Positions;
}

/// Placeholder layout. Lane B replaces this with the three-phase Sugiyama
/// implementation (WASM-compilable).
#[derive(Debug, Default)]
pub struct UnimplementedLayout;

impl Layout for UnimplementedLayout {
    fn sugiyama(&self, _subgraph: &Subgraph) -> Positions {
        todo!("lane B: Sugiyama layered layout")
    }
}
