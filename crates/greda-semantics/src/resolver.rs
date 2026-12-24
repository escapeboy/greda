//! [`LspResolver`] — the [`Resolver`] backed by the pooled LSP client.
//!
//! Per [`NodeRef`], it drives `textDocument/definition` (+ `hover` to recover the
//! target's fully-qualified name) and emits a **type-resolved** edge at
//! [`Provenance::Lsp`]. That edge supersedes the eager `syntactic` edge for the
//! same `(src, dst, type)` at write time — the `syntactic → lsp` promotion of
//! ADR-0004. When no server is available (a language with no server, or a
//! saturated pool), it falls back to a **clearly-labelled** [`Provenance::Heuristic`]
//! textual edge — never a silent wrong `lsp` edge.
//!
//! Resolutions are cached keyed by `content_hash` + position, so the cost is paid
//! once per file version and survives moves and branch switches.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use lsp_types::{GotoDefinitionResponse, Hover, HoverContents, MarkedString, Position};

use greda_core::model::{EdgeRecord, EdgeType, Provenance};

use super::client::REQUEST_TIMEOUT;
use super::{LspPool, NodeRef, Resolver};

#[derive(PartialEq, Eq, Hash)]
struct CacheKey {
    hash: String,
    line: u32,
    col: u32,
}

/// A [`Resolver`] that drives a real language server (intelephense for PHP).
pub struct LspResolver {
    pool: LspPool,
    /// Absolute project root; `NodeRef::file` is resolved relative to it.
    root: PathBuf,
    cache: Mutex<HashMap<CacheKey, Vec<EdgeRecord>>>,
}

impl LspResolver {
    /// Resolver over its own private pool, rooted at `root` (an absolute path).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_pool(LspPool::new(), root)
    }

    /// Resolver sharing an existing [`LspPool`] (so several resolvers respect one
    /// global 3-server cap).
    pub fn with_pool(pool: LspPool, root: impl Into<PathBuf>) -> Self {
        LspResolver {
            pool,
            root: root.into(),
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn cached(&self, node: &NodeRef) -> Option<Vec<EdgeRecord>> {
        let hash = node.content_hash.as_ref()?;
        let key = CacheKey {
            hash: hash.clone(),
            line: node.start_line,
            col: node.start_col,
        };
        self.cache.lock().ok()?.get(&key).cloned()
    }

    /// Textual long-tail fallback. Reads the reference token off the source line
    /// and emits it **visibly** at [`Provenance::Heuristic`] — never disguised as
    /// an `lsp` edge. Empty if no plausible callee is found; a guess beats nothing
    /// only when it is *labelled* as a guess.
    fn heuristic_fallback(&self, node: &NodeRef) -> Vec<EdgeRecord> {
        match textual_callee(&self.root, node) {
            Some(dst) => vec![EdgeRecord {
                src_qname: node.qname.clone(),
                dst_qname: dst,
                edge_type: EdgeType::Calls,
                provenance: Provenance::Heuristic,
                confidence: 0.3,
            }],
            None => Vec::new(),
        }
    }

    fn store(&self, node: &NodeRef, edges: &[EdgeRecord]) {
        let Some(hash) = node.content_hash.as_ref() else {
            return; // no hash → not cacheable
        };
        // Only cache genuine LSP resolutions. A cold-start miss (empty/heuristic)
        // must NOT be cached, or it would poison the key and block the eventual
        // `syntactic → lsp` promotion once the server has warmed.
        if !edges.iter().any(|e| e.provenance == Provenance::Lsp) {
            return;
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(
                CacheKey {
                    hash: hash.clone(),
                    line: node.start_line,
                    col: node.start_col,
                },
                edges.to_vec(),
            );
        }
    }
}

impl Resolver for LspResolver {
    fn resolve(&self, node: &NodeRef) -> Vec<EdgeRecord> {
        if let Some(hit) = self.cached(node) {
            return hit;
        }

        let Some(file) = greda_core::registry::file_in_repo(&self.root, &node.file) else {
            return Vec::new();
        };
        // LSP positions are 0-based; `NodeRef::start_line` is 1-based.
        let position = Position {
            line: node.start_line.saturating_sub(1),
            character: node.start_col,
        };

        let edges = match self.pool.checkout(&self.root) {
            Some(mut handle) => {
                let client = handle.client_mut();
                let def = client.definition(&file, position, REQUEST_TIMEOUT);
                match def.filter(has_target) {
                    // Resolved. Recover the target FQN from hover for a precise edge.
                    Some(_) => {
                        let fqn = client
                            .hover(&file, position, REQUEST_TIMEOUT)
                            .and_then(|h| hover_fqn(&h));
                        match fqn {
                            Some(dst) => vec![lsp_edge(&node.qname, dst)],
                            // Resolved to a location but no FQN → label as heuristic
                            // rather than inventing an `lsp` dst.
                            None => self.heuristic_fallback(node),
                        }
                    }
                    // Server ran but declined (null/empty) → fail safe, no lsp edge.
                    None => self.heuristic_fallback(node),
                }
            }
            // No server (long tail / saturated pool) → labelled heuristic edge.
            None => self.heuristic_fallback(node),
        };

        self.store(node, &edges);
        edges
    }
}

/// Does a definition response carry at least one target location?
fn has_target(resp: &GotoDefinitionResponse) -> bool {
    match resp {
        GotoDefinitionResponse::Scalar(_) => true,
        GotoDefinitionResponse::Array(v) => !v.is_empty(),
        GotoDefinitionResponse::Link(v) => !v.is_empty(),
    }
}

/// Build the type-resolved edge. A `::` or `(` in the FQN marks a callable
/// (`CALLS`); otherwise it is a bare type reference (`USES_TYPE`).
fn lsp_edge(src: &str, dst: String) -> EdgeRecord {
    let edge_type = if dst.contains("::") || dst.contains('(') {
        EdgeType::Calls
    } else {
        EdgeType::UsesType
    };
    EdgeRecord {
        src_qname: src.to_string(),
        dst_qname: dst,
        edge_type,
        provenance: Provenance::Lsp,
        confidence: 1.0,
    }
}

/// Best-effort textual callee: the identifier token at the reference column on
/// the source line. Deliberately dumb name matching — this is the labelled long
/// tail, not resolution.
fn textual_callee(root: &std::path::Path, node: &NodeRef) -> Option<String> {
    let text =
        std::fs::read_to_string(greda_core::registry::file_in_repo(root, &node.file)?).ok()?;
    let line = text
        .lines()
        .nth(node.start_line.saturating_sub(1) as usize)?;
    let col = node.start_col as usize;
    // Cursor may sit mid-token; back up to the token start, then read forward.
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let chars: Vec<char> = line.chars().collect();
    if col >= chars.len() {
        return None;
    }
    let mut start = col.min(chars.len().saturating_sub(1));
    while start > 0 && is_ident(chars[start - 1]) {
        start -= 1;
    }
    let ident: String = chars[start..]
        .iter()
        .take_while(|c| is_ident(**c))
        .collect();
    (!ident.is_empty()).then_some(ident)
}

/// Parse intelephense's hover into the resolved symbol's fully-qualified name.
///
/// intelephense renders hover as markdown whose leading token is the bold FQN,
/// e.g. `__Illuminate\\Contracts\\Auth\\Factory::guard__ …` → returns
/// `Illuminate\Contracts\Auth\Factory::guard`.
fn hover_fqn(hover: &Hover) -> Option<String> {
    let text = match &hover.contents {
        HoverContents::Scalar(MarkedString::String(s)) => s.clone(),
        HoverContents::Scalar(MarkedString::LanguageString(ls)) => ls.value.clone(),
        HoverContents::Markup(m) => m.value.clone(),
        HoverContents::Array(items) => items
            .iter()
            .map(|i| match i {
                MarkedString::String(s) => s.clone(),
                MarkedString::LanguageString(ls) => ls.value.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    parse_leading_bold_fqn(&text)
}

/// Extract the `__…__` bold token and unescape `\\` → `\`.
fn parse_leading_bold_fqn(md: &str) -> Option<String> {
    let start = md.find("__")? + 2;
    let rest = &md[start..];
    let end = rest.find("__")?;
    let token = rest[..end].trim();
    if token.is_empty() {
        return None;
    }
    let fqn = token.replace("\\\\", "\\");
    // A real symbol FQN contains a namespace or member separator.
    if fqn.contains('\\') || fqn.contains("::") {
        Some(fqn)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{MarkupContent, MarkupKind};

    fn markup(v: &str) -> Hover {
        Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: v.to_string(),
            }),
            range: None,
        }
    }

    #[test]
    fn parses_fqn_from_intelephense_facade_hover() {
        // Shape observed in the S4 spike for `Route::has`.
        let h = markup(
            "__Illuminate\\\\Support\\\\Facades\\\\Route::has__ ```php <?php public static function has($name) { } ```",
        );
        assert_eq!(
            hover_fqn(&h).as_deref(),
            Some("Illuminate\\Support\\Facades\\Route::has")
        );
    }

    #[test]
    fn parses_fqn_from_container_binding_hover() {
        let h = markup(
            "__Illuminate\\\\Contracts\\\\Auth\\\\Factory::guard__ Get a guard instance by name.",
        );
        assert_eq!(
            hover_fqn(&h).as_deref(),
            Some("Illuminate\\Contracts\\Auth\\Factory::guard")
        );
    }

    #[test]
    fn rejects_non_symbol_bold_text() {
        // A bold word that is not an FQN must not become an edge target.
        assert_eq!(parse_leading_bold_fqn("__note__ some prose"), None);
        assert_eq!(parse_leading_bold_fqn("no bold here"), None);
    }

    #[test]
    fn lsp_edge_picks_calls_vs_uses_type() {
        assert_eq!(lsp_edge("A::b", "X::y".into()).edge_type, EdgeType::Calls);
        assert_eq!(lsp_edge("A::b", "X::y".into()).provenance, Provenance::Lsp);
        assert_eq!(
            lsp_edge("A::b", "Some\\Type".into()).edge_type,
            EdgeType::UsesType
        );
    }

    #[test]
    fn cache_returns_stored_edges_by_content_hash() {
        let resolver = LspResolver::new("/nonexistent-root");
        let node = NodeRef {
            id: 1,
            qname: "A::caller".into(),
            file: "a.php".into(),
            start_line: 10,
            start_col: 4,
            content_hash: Some("deadbeef".into()),
        };
        let edges = vec![lsp_edge("A::caller", "B::callee".into())];
        resolver.store(&node, &edges);
        assert_eq!(resolver.cached(&node).as_deref(), Some(&edges[..]));

        // A different content hash is a cache miss.
        let moved = NodeRef {
            content_hash: Some("cafef00d".into()),
            ..node
        };
        assert!(resolver.cached(&moved).is_none());
    }

    /// Live end-to-end: resolve a real Laravel facade call through intelephense.
    /// Ignored by default — requires `intelephense` on PATH and the corpus at
    /// `$GREDA_CORPORA/laravel-framework`. Run with:
    /// `GREDA_CORPORA=… cargo test -p greda-core --  --ignored resolves_facade`
    #[test]
    #[ignore = "requires intelephense + laravel/framework corpus"]
    fn resolves_facade_call_end_to_end() {
        let corpora = std::env::var("GREDA_CORPORA")
            .unwrap_or_else(|_| "/Users/katsarov/htdocs/greda-corpora".into());
        let root = PathBuf::from(corpora).join("laravel-framework");
        assert!(root.exists(), "corpus missing at {}", root.display());

        let resolver = LspResolver::new(&root);
        // `Route::has($uri)` at RedirectIfAuthenticated.php:66 — the token `has`
        // begins at column 23 (0-based) on that 12-space-indented line.
        let node = NodeRef {
            id: 1,
            qname: "Illuminate\\Auth\\Middleware\\RedirectIfAuthenticated::handle".into(),
            file: "src/Illuminate/Auth/Middleware/RedirectIfAuthenticated.php".into(),
            start_line: 66,
            start_col: 23,
            content_hash: Some("live-test".into()),
        };
        let edges = resolver.resolve(&node);
        assert!(!edges.is_empty(), "facade call did not resolve");
        let e = &edges[0];
        assert_eq!(e.provenance, Provenance::Lsp, "expected an lsp-tier edge");
        assert!(
            e.dst_qname.contains("Route") && e.dst_qname.contains("has"),
            "unexpected target: {}",
            e.dst_qname
        );
    }
}
