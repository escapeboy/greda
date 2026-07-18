//! `greda-wasm` — the web UI's layout entry point.
//!
//! This crate does **not** reimplement Sugiyama. It `#[path]`-includes the exact
//! same `greda-core` source files (`model.rs`, `layout.rs`) and compiles them to
//! `wasm32-unknown-unknown`. The macOS app calls `greda_core::layout` compiled
//! natively; the web UI calls the identical source compiled here to WASM. One
//! implementation, two renderers (ADR-0007, `docs/ux-design.md`) — which is why
//! `s7-native-positions.json` and `s7-wasm-positions.json` are byte-identical.
//!
//! The ABI is a minimal linear-memory contract so the browser needs no
//! wasm-bindgen: `galloc(len) -> ptr`, `gdealloc(ptr,len)`, and
//! `glayout(ptr,len) -> ptr` where the returned buffer is a little-endian `u32`
//! length prefix followed by the positions JSON.

// The FFI/ABI boundary below is the one place raw pointers are unavoidable; the
// rest of the crate (and all of the layout math) is safe. Scoped allow, not a
// crate-wide waiver of the workspace `unsafe_code = "warn"` posture.
#![allow(unsafe_code)]

// Shared, byte-identical greda-core source. Included, never copied — the layout
// algorithm has exactly one definition in the repository.
#[path = "../../greda-core/src/layout.rs"]
pub mod layout;
#[path = "../../greda-core/src/model.rs"]
pub mod model;

use std::alloc::{Layout as AllocLayout, alloc, dealloc};

use serde::{Deserialize, Serialize};

use layout::{Layout as _, LayoutEdge, LayoutNode, Subgraph, Sugiyama};
use model::{EdgeType, Provenance};

/// Wire form of the shared subgraph fixture (the layout input). The renderer also
/// reads `provenance`/`edge_type` for edge styling; the layout ignores them.
#[derive(Deserialize)]
struct WireSubgraph {
    nodes: Vec<WireNode>,
    edges: Vec<WireEdge>,
}

#[derive(Deserialize)]
struct WireNode {
    id: i64,
    qname: String,
}

#[derive(Deserialize)]
struct WireEdge {
    src: i64,
    dst: i64,
}

/// Wire form of one computed position. The native dumper emits the identical
/// shape, so the referee's byte-comparison of the two JSON dumps is exact.
#[derive(Serialize)]
struct WirePos {
    id: i64,
    layer: u32,
    x: f32,
    y: f32,
}

/// Parse the subgraph JSON, run the shared Sugiyama layout, serialise positions.
fn compute(input: &str) -> String {
    let wire: WireSubgraph = serde_json::from_str(input).expect("valid subgraph json");
    let subgraph = Subgraph {
        nodes: wire
            .nodes
            .into_iter()
            .map(|n| LayoutNode {
                id: n.id,
                qname: n.qname,
            })
            .collect(),
        // Layout is a pure function of (nodes, src, dst); edge_type/provenance do
        // not influence positions, so constants here are sound and keep the WASM
        // input schema minimal.
        edges: wire
            .edges
            .into_iter()
            .map(|e| LayoutEdge {
                src: e.src,
                dst: e.dst,
                edge_type: EdgeType::Calls,
                provenance: Provenance::Lsp,
            })
            .collect(),
    };
    let positions = Sugiyama.sugiyama(&subgraph);
    let out: Vec<WirePos> = positions
        .iter()
        .map(|p| WirePos {
            id: p.id,
            layer: p.layer,
            x: p.x,
            y: p.y,
        })
        .collect();
    serde_json::to_string(&out).expect("serialise positions")
}

/// Allocate `len` bytes in WASM linear memory and return the pointer. The caller
/// (JS) writes the input JSON there before calling [`glayout`].
///
/// Returns a null pointer for a zero-length request.
#[unsafe(no_mangle)]
pub extern "C" fn galloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let layout = AllocLayout::from_size_align(len, 1).expect("alloc layout");
    // SAFETY: `layout` has a non-zero size (checked above) and align 1.
    unsafe { alloc(layout) }
}

/// Free a buffer previously returned by [`galloc`] or [`glayout`].
///
/// # Safety
/// `ptr` must have come from [`galloc`]/[`glayout`] with the same `len` and must
/// not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gdealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let layout = AllocLayout::from_size_align(len, 1).expect("dealloc layout");
    // SAFETY: contract of this function — `ptr`/`len` match a prior allocation.
    unsafe { dealloc(ptr, layout) }
}

/// Compute the layout for the subgraph JSON at `ptr[..len]`. Returns a pointer to
/// a freshly allocated buffer: a little-endian `u32` byte-length prefix followed
/// by the positions JSON. The caller reads the prefix, copies the JSON, then
/// frees the buffer with `gdealloc(ptr, 4 + json_len)`.
///
/// # Safety
/// `ptr` must point to `len` readable, initialised, UTF-8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn glayout(ptr: *const u8, len: usize) -> *mut u8 {
    // SAFETY: contract — `ptr[..len]` is a readable, initialised UTF-8 slice.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let input = std::str::from_utf8(bytes).expect("utf-8 input");
    let json = compute(input).into_bytes();
    let json_len = json.len();
    let total = 4 + json_len;
    let buf = galloc(total);
    // SAFETY: `buf` was just allocated with `total` bytes; the two writes stay in
    // bounds and do not overlap the (separately owned) `json` source.
    unsafe {
        let prefix = (json_len as u32).to_le_bytes();
        std::ptr::copy_nonoverlapping(prefix.as_ptr(), buf, 4);
        std::ptr::copy_nonoverlapping(json.as_ptr(), buf.add(4), json_len);
    }
    buf
}

/// Wire form of the module-graph layout input (Architecture / Overview map —
/// `docs/ux-design.md`, "the one graph"). Mirrors `layout::ModuleGraph`.
#[derive(Deserialize)]
struct WireModuleGraph {
    nodes: Vec<WireModuleNode>,
    edges: Vec<WireModuleEdge>,
}

#[derive(Deserialize)]
struct WireModuleNode {
    id: i64,
}

#[derive(Deserialize)]
struct WireModuleEdge {
    from: i64,
    to: i64,
    weight: f64,
}

/// Wire form of one computed module position.
#[derive(Serialize)]
struct WireModulePos {
    id: i64,
    x: f64,
    y: f64,
}

/// Parse the module-graph JSON, run the shared `module_layout`, serialise positions.
fn compute_module_layout(input: &str) -> String {
    let wire: WireModuleGraph = serde_json::from_str(input).expect("valid module graph json");
    let graph = layout::ModuleGraph {
        nodes: wire
            .nodes
            .into_iter()
            .map(|n| layout::ModuleNode { id: n.id })
            .collect(),
        edges: wire
            .edges
            .into_iter()
            .map(|e| layout::ModuleEdge {
                from: e.from,
                to: e.to,
                weight: e.weight,
            })
            .collect(),
    };
    let positions = layout::module_layout(&graph);
    let out: Vec<WireModulePos> = positions
        .iter()
        .map(|p| WireModulePos {
            id: p.id,
            x: p.x,
            y: p.y,
        })
        .collect();
    serde_json::to_string(&out).expect("serialise module positions")
}

/// Compute the module-graph layout for the JSON at `ptr[..len]`. Same buffer
/// contract as [`glayout`] — a little-endian `u32` length prefix followed by
/// the positions JSON, freed with `gdealloc(ptr, 4 + json_len)`. Parity
/// principle (ADR-0007): the identical `greda_core::layout::module_layout`
/// source the native engine calls, compiled here to WASM.
///
/// # Safety
/// `ptr` must point to `len` readable, initialised, UTF-8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gmodule_layout(ptr: *const u8, len: usize) -> *mut u8 {
    // SAFETY: contract — `ptr[..len]` is a readable, initialised UTF-8 slice.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let input = std::str::from_utf8(bytes).expect("utf-8 input");
    let json = compute_module_layout(input).into_bytes();
    let json_len = json.len();
    let total = 4 + json_len;
    let buf = galloc(total);
    // SAFETY: `buf` was just allocated with `total` bytes; the two writes stay in
    // bounds and do not overlap the (separately owned) `json` source.
    unsafe {
        let prefix = (json_len as u32).to_le_bytes();
        std::ptr::copy_nonoverlapping(prefix.as_ptr(), buf, 4);
        std::ptr::copy_nonoverlapping(json.as_ptr(), buf.add(4), json_len);
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_matches_shared_layout_directly() {
        // The WASM `compute` path must equal calling the shared layout directly on
        // the same subgraph — proving the wire wrapper adds nothing but I/O.
        let input = r#"{"nodes":[{"id":1,"qname":"a"},{"id":2,"qname":"b"},
                        {"id":3,"qname":"c"}],
                        "edges":[{"src":1,"dst":2},{"src":2,"dst":3},{"src":1,"dst":3}]}"#;
        let via_wire = compute(input);

        let subgraph = Subgraph {
            nodes: vec![
                LayoutNode {
                    id: 1,
                    qname: "a".into(),
                },
                LayoutNode {
                    id: 2,
                    qname: "b".into(),
                },
                LayoutNode {
                    id: 3,
                    qname: "c".into(),
                },
            ],
            edges: vec![
                LayoutEdge {
                    src: 1,
                    dst: 2,
                    edge_type: EdgeType::Calls,
                    provenance: Provenance::Lsp,
                },
                LayoutEdge {
                    src: 2,
                    dst: 3,
                    edge_type: EdgeType::Calls,
                    provenance: Provenance::Lsp,
                },
                LayoutEdge {
                    src: 1,
                    dst: 3,
                    edge_type: EdgeType::Calls,
                    provenance: Provenance::Lsp,
                },
            ],
        };
        let direct: Vec<WirePos> = Sugiyama
            .sugiyama(&subgraph)
            .iter()
            .map(|p| WirePos {
                id: p.id,
                layer: p.layer,
                x: p.x,
                y: p.y,
            })
            .collect();
        assert_eq!(via_wire, serde_json::to_string(&direct).unwrap());
    }

    #[test]
    fn module_layout_wire_matches_shared_layout_directly() {
        let input = r#"{"nodes":[{"id":0},{"id":1},{"id":2}],
                        "edges":[{"from":0,"to":1,"weight":5.0},{"from":1,"to":2,"weight":1.0}]}"#;
        let via_wire = compute_module_layout(input);

        let graph = layout::ModuleGraph {
            nodes: vec![
                layout::ModuleNode { id: 0 },
                layout::ModuleNode { id: 1 },
                layout::ModuleNode { id: 2 },
            ],
            edges: vec![
                layout::ModuleEdge {
                    from: 0,
                    to: 1,
                    weight: 5.0,
                },
                layout::ModuleEdge {
                    from: 1,
                    to: 2,
                    weight: 1.0,
                },
            ],
        };
        let direct: Vec<WireModulePos> = layout::module_layout(&graph)
            .iter()
            .map(|p| WireModulePos {
                id: p.id,
                x: p.x,
                y: p.y,
            })
            .collect();
        assert_eq!(via_wire, serde_json::to_string(&direct).unwrap());
    }
}
