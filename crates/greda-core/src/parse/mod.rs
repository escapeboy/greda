//! `parse` — tree-sitter extraction (lane A).
//!
//! Extraction is driven by own-authored tree-sitter queries (`.scm`, embedded
//! via `include_str!`), **not** hand-written per-language AST walkers. The one
//! interpreter in this module knows only capture *roles* (`class`, `call`,
//! `extends`, …); every language-specific fact — which grammar node is a class,
//! a call, an `extends` clause — lives in the `.scm` files under `queries/`.
//! Adding a language is a query file plus one match arm, not a new walker.
//!
//! Work is on `&[u8]` (the mmap'd file). Token text is borrowed from the source
//! bytes; a `String` is allocated only for an *emitted* symbol name, never per
//! identifier occurrence in the tree.

use streaming_iterator::StreamingIterator;
use tree_sitter::{Query, QueryCursor};

use crate::model::{
    EdgeRecord, EdgeType, GraphOp, NodeLabel, NodeRecord, Provenance, QUALIFIED_CALL,
};

/// Turns a parsed tree + source bytes into graph operations.
pub trait Extractor {
    /// Extract nodes and (syntactic) edges from a parsed tree.
    ///
    /// `src` is the mmap'd file contents the `tree` was parsed from; `file` is
    /// the repo-relative path used as the `File` node's qualified name and as the
    /// source of file-level edges (`DEFINES`, `IMPORTS`).
    fn extract(&self, tree: &tree_sitter::Tree, src: &[u8], file: &str) -> Vec<GraphOp>;
}

/// Placeholder extractor retained for the S0 object-safety gate.
#[derive(Debug, Default)]
pub struct UnimplementedExtractor;

impl Extractor for UnimplementedExtractor {
    fn extract(&self, _tree: &tree_sitter::Tree, _src: &[u8], _file: &str) -> Vec<GraphOp> {
        todo!("lane A ships QueryExtractor; this placeholder only satisfies the S0 gate")
    }
}

/// A source language Greda extracts. Blade reuses the PHP grammar (see
/// `queries/php.scm` for the `{{ }}`/`@directive` best-effort note).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Php,
    Blade,
    Typescript,
    Tsx,
    Python,
    Go,
}

impl Language {
    /// The languages a full index currently extracts.
    pub const ALL: [Language; 6] = [
        Language::Php,
        Language::Blade,
        Language::Typescript,
        Language::Tsx,
        Language::Python,
        Language::Go,
    ];

    /// Detect the language of a path by extension. `None` = not extracted.
    pub fn from_path(path: &str) -> Option<Language> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        if name.ends_with(".blade.php") {
            return Some(Language::Blade);
        }
        let ext = name.rsplit('.').next()?;
        Some(match ext {
            "php" | "phtml" => Language::Php,
            "ts" | "mts" | "cts" => Language::Typescript,
            "tsx" => Language::Tsx,
            "py" | "pyi" => Language::Python,
            "go" => Language::Go,
            _ => return None,
        })
    }

    /// The tree-sitter grammar for this language.
    pub fn grammar(self) -> tree_sitter::Language {
        match self {
            Language::Php | Language::Blade => tree_sitter_php::LANGUAGE_PHP.into(),
            Language::Typescript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Language::Python => tree_sitter_python::LANGUAGE.into(),
            Language::Go => tree_sitter_go::LANGUAGE.into(),
        }
    }

    /// The embedded extraction query source.
    fn query_src(self) -> &'static str {
        match self {
            Language::Php | Language::Blade => include_str!("../../queries/php.scm"),
            Language::Typescript | Language::Tsx => {
                include_str!("../../queries/typescript.scm")
            }
            Language::Python => include_str!("../../queries/python.scm"),
            Language::Go => include_str!("../../queries/go.scm"),
        }
    }

    fn spec(self) -> LangSpec {
        match self {
            // PHP: `Ns\Sub\Class::method`.
            Language::Php | Language::Blade => LangSpec {
                ns_sep: "\\",
                member_sep: "::",
            },
            // Everything else: dotted.
            _ => LangSpec {
                ns_sep: ".",
                member_sep: ".",
            },
        }
    }
}

/// Per-language separators used to build qualified names. This is *data*, not a
/// walker — it does not know any grammar node kind.
struct LangSpec {
    ns_sep: &'static str,
    member_sep: &'static str,
}

/// Semantic role of a query capture, derived from the capture name's base
/// segment (`class.name` → `Class`). The interpreter dispatches on this and
/// never on a grammar node kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Def(DefRole),
    Namespace,
    Extends,
    Implements,
    Import,
    Call,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DefRole {
    Class,
    Interface,
    Enum,
    Trait,
    Type,
    Callable,
    /// A callable that exists only inside a type. When that type has no name it is
    /// told apart by its file, or every `up` of every migration would be one symbol.
    Member,
}

impl DefRole {
    fn is_class_like(self) -> bool {
        matches!(
            self,
            DefRole::Class | DefRole::Interface | DefRole::Enum | DefRole::Trait
        )
    }
}

fn role_of(capture_name: &str) -> Option<Role> {
    let base = capture_name.split('.').next().unwrap_or(capture_name);
    Some(match base {
        "class" => Role::Def(DefRole::Class),
        "interface" => Role::Def(DefRole::Interface),
        "enum" => Role::Def(DefRole::Enum),
        "trait" => Role::Def(DefRole::Trait),
        "member" => Role::Def(DefRole::Member),
        "type" => Role::Def(DefRole::Type),
        "function" | "method" => Role::Def(DefRole::Callable),
        "namespace" => Role::Namespace,
        "extends" => Role::Extends,
        "implements" => Role::Implements,
        "import" => Role::Import,
        "call" => Role::Call,
        _ => return None,
    })
}

/// A query-driven extractor: a compiled `.scm` query plus a per-capture role
/// table. Immutable and `Sync`, so one instance is shared across rayon workers.
pub struct QueryExtractor {
    lang: Language,
    query: Query,
    roles: Vec<Option<Role>>,
}

impl QueryExtractor {
    /// Compile the embedded query for `lang`.
    ///
    /// The query source is a static asset authored in this crate; a compile
    /// failure is a build-time bug in our own `.scm`, caught by
    /// `all_embedded_queries_compile`, not a runtime condition — hence `expect`.
    pub fn new(lang: Language) -> Self {
        let query = Query::new(&lang.grammar(), lang.query_src())
            .expect("embedded extraction query must compile");
        let roles = query.capture_names().iter().map(|n| role_of(n)).collect();
        Self { lang, query, roles }
    }

    /// The language this extractor handles.
    pub fn language(&self) -> Language {
        self.lang
    }

    /// Parse `src` and return its call sites — the self-contained entry point for
    /// callers that don't hold a `tree_sitter::Tree` (e.g. the `--resolve` pass).
    pub fn call_sites_in(&self, src: &[u8], file: &str) -> Vec<CallSite> {
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&self.lang.grammar()).is_err() {
            return Vec::new();
        }
        match parser.parse(src, None) {
            Some(tree) => self.call_sites(&tree, src, file),
            None => Vec::new(),
        }
    }

    /// Call sites in `src`, each with its invoked-method name, the qualified name
    /// of the enclosing symbol (the `CALLS` edge source), and the 1-based line /
    /// 0-based column of the method token — the exact cursor an LSP resolves at.
    /// Used by the opt-in `greda index --resolve` pass to promote the syntactic
    /// `CALLS` edges the bare-name extractor emits to class-resolved `lsp` edges.
    pub fn call_sites(&self, tree: &tree_sitter::Tree, src: &[u8], file: &str) -> Vec<CallSite> {
        let spec = self.lang.spec();
        let mut defs: Vec<RawDef> = Vec::new();
        let mut namespaces: Vec<(usize, String)> = Vec::new();
        let mut calls: Vec<(usize, String, u32, u32, Option<String>)> = Vec::new();

        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&self.query, tree.root_node(), src);
        while let Some(m) = matches.next() {
            for cap in m.captures {
                let Some(role) = self.roles[cap.index as usize] else {
                    continue;
                };
                let node = cap.node;
                let Ok(text) = node.utf8_text(src) else {
                    continue;
                };
                match role {
                    Role::Def(role) => {
                        let decl = node.parent().unwrap_or(node);
                        defs.push(RawDef {
                            role,
                            name: text.to_owned(),
                            decl_start: decl.start_byte(),
                            decl_end: decl.end_byte(),
                            start_line: decl.start_position().row as u32 + 1,
                            end_line: decl.end_position().row as u32 + 1,
                        });
                    }
                    Role::Namespace => namespaces.push((node.start_byte(), text.to_owned())),
                    Role::Call => {
                        let p = node.start_position();
                        // Recover the static-call receiver generically from the
                        // method-name node's parent scope field (`View::make` →
                        // `View`); `$obj->m()` / `foo()` grammars have no `scope`
                        // field on that parent, so this is `None` for them.
                        let receiver = node
                            .parent()
                            .and_then(|p| p.child_by_field_name("scope"))
                            .and_then(|s| s.utf8_text(src).ok())
                            .map(str::to_owned);
                        calls.push((
                            node.start_byte(),
                            text.to_owned(),
                            p.row as u32 + 1,
                            p.column as u32,
                            receiver,
                        ));
                    }
                    _ => {}
                }
            }
        }

        defs.sort_by_key(|d| d.decl_start);
        namespaces.sort_by_key(|&(start, _)| start);
        let qnames = self.resolve_qnames(&defs, &namespaces, &spec, file);

        calls
            .into_iter()
            .map(|(pos, name, line, col, receiver)| {
                let enclosing_qname = enclosing(&defs, pos, |_| true)
                    .map(|j| qnames[j].clone())
                    .unwrap_or_else(|| file.to_owned());
                CallSite {
                    name,
                    enclosing_qname,
                    line,
                    col,
                    receiver,
                }
            })
            .collect()
    }
}

/// A call site with the coordinates and context an LSP resolver needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    /// The invoked method / function name as written (bare).
    pub name: String,
    /// Qualified name of the enclosing symbol — the `CALLS` edge source.
    pub enclosing_qname: String,
    /// 1-based line of the method token.
    pub line: u32,
    /// 0-based column (byte offset within the line) of the method token.
    pub col: u32,
    /// The static-call receiver as written (`View` in `View::make(...)`), when
    /// the call node's grammar exposes a `scope` field. `None` for `$obj->m()`
    /// or a bare `foo()` — no receiver to key a framework rewrite on.
    pub receiver: Option<String>,
}

/// A definition captured from the tree, before qualified-name resolution.
struct RawDef {
    role: DefRole,
    name: String,
    decl_start: usize,
    decl_end: usize,
    start_line: u32,
    end_line: u32,
}

impl RawDef {
    fn contains(&self, pos: usize) -> bool {
        self.decl_start <= pos && pos < self.decl_end
    }

    fn width(&self) -> usize {
        self.decl_end.saturating_sub(self.decl_start)
    }
}

impl Extractor for QueryExtractor {
    fn extract(&self, tree: &tree_sitter::Tree, src: &[u8], file: &str) -> Vec<GraphOp> {
        let spec = self.lang.spec();

        let mut defs: Vec<RawDef> = Vec::new();
        let mut namespaces: Vec<(usize, String)> = Vec::new();
        let mut extends: Vec<(usize, String)> = Vec::new();
        let mut implements: Vec<(usize, String)> = Vec::new();
        let mut imports: Vec<String> = Vec::new();
        let mut calls: Vec<(usize, String, bool)> = Vec::new();

        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&self.query, tree.root_node(), src);
        while let Some(m) = matches.next() {
            for cap in m.captures {
                let Some(role) = self.roles[cap.index as usize] else {
                    continue;
                };
                let node = cap.node;
                let Ok(text) = node.utf8_text(src) else {
                    continue;
                };
                match role {
                    Role::Def(role) => {
                        // The declaration span is the captured identifier's
                        // parent — a generic `.parent()`, not a grammar-specific
                        // node kind.
                        let decl = node.parent().unwrap_or(node);
                        defs.push(RawDef {
                            role,
                            name: text.to_owned(),
                            decl_start: decl.start_byte(),
                            decl_end: decl.end_byte(),
                            start_line: decl.start_position().row as u32 + 1,
                            end_line: decl.end_position().row as u32 + 1,
                        });
                    }
                    Role::Namespace => namespaces.push((node.start_byte(), text.to_owned())),
                    Role::Extends => extends.push((node.start_byte(), text.to_owned())),
                    Role::Implements => implements.push((node.start_byte(), text.to_owned())),
                    Role::Import => imports.push(strip_quotes(text).to_owned()),
                    Role::Call => {
                        let qualified = node.parent().is_some_and(|p| {
                            matches!(
                                p.kind(),
                                "attribute" | "selector_expression" | "member_expression"
                            )
                        });
                        calls.push((node.start_byte(), text.to_owned(), qualified));
                    }
                }
            }
        }

        // Outer declarations before inner, so a parent's qualified name is ready
        // when a nested definition needs it.
        defs.sort_by_key(|d| d.decl_start);
        namespaces.sort_by_key(|&(start, _)| start);

        let end_line = tree.root_node().end_position().row as u32 + 1;
        let mut ops: Vec<GraphOp> = Vec::new();
        ops.push(GraphOp::Node(NodeRecord {
            qname: file.to_owned(),
            label: NodeLabel::File,
            file: file.to_owned(),
            start_line: 1,
            end_line,
            content_hash: None,
        }));

        let qnames = self.resolve_qnames(&defs, &namespaces, &spec, file);

        // Definition nodes + their DEFINES / DEFINES_METHOD edges.
        for (i, d) in defs.iter().enumerate() {
            let parent = innermost_class_like(&defs, i);
            let is_method =
                d.role == DefRole::Member || d.role == DefRole::Callable && parent.is_some();
            let label = match d.role {
                DefRole::Class | DefRole::Trait => NodeLabel::Class,
                DefRole::Interface => NodeLabel::Interface,
                DefRole::Enum => NodeLabel::Enum,
                DefRole::Type => NodeLabel::Type,
                DefRole::Callable | DefRole::Member if is_method => NodeLabel::Method,
                DefRole::Callable | DefRole::Member => NodeLabel::Function,
            };
            ops.push(GraphOp::Node(NodeRecord {
                qname: qnames[i].clone(),
                label,
                file: file.to_owned(),
                start_line: d.start_line,
                end_line: d.end_line,
                content_hash: None,
            }));
            let (src_qname, edge_type) = match parent {
                Some(j) if is_method => (qnames[j].clone(), EdgeType::DefinesMethod),
                Some(j) => (qnames[j].clone(), EdgeType::Defines),
                None => (file.to_owned(), EdgeType::Defines),
            };
            ops.push(syntactic_edge(src_qname, qnames[i].clone(), edge_type));
        }

        // Inheritance edges, owned by the enclosing class-like definition.
        for (pos, name) in extends {
            if let Some(j) = enclosing(&defs, pos, DefRole::is_class_like) {
                ops.push(syntactic_edge(qnames[j].clone(), name, EdgeType::Inherits));
            }
        }
        for (pos, name) in implements {
            if let Some(j) = enclosing(&defs, pos, DefRole::is_class_like) {
                ops.push(syntactic_edge(
                    qnames[j].clone(),
                    name,
                    EdgeType::Implements,
                ));
            }
        }

        // Call edges, sourced from the innermost enclosing definition (or the
        // file for top-level script calls). The callee is a bare, unresolved
        // name at the syntactic tier; the LSP lane resolves it later.
        for (pos, name, qualified) in calls {
            let src_qname = enclosing(&defs, pos, |_| true)
                .map(|j| qnames[j].clone())
                .unwrap_or_else(|| file.to_owned());
            let mut call = syntactic_edge(src_qname, name, EdgeType::Calls);
            if let (true, GraphOp::Edge(edge)) = (qualified, &mut call) {
                edge.confidence = QUALIFIED_CALL;
            }
            ops.push(call);
        }

        // Import edges from the file.
        for name in imports {
            ops.push(syntactic_edge(file.to_owned(), name, EdgeType::Imports));
        }

        ops
    }
}

impl QueryExtractor {
    fn resolve_qnames(
        &self,
        defs: &[RawDef],
        namespaces: &[(usize, String)],
        spec: &LangSpec,
        file: &str,
    ) -> Vec<String> {
        let mut qnames = vec![String::new(); defs.len()];
        for i in 0..defs.len() {
            let d = &defs[i];
            qnames[i] = match innermost_class_like(defs, i) {
                Some(j) => format!("{}{}{}", qnames[j], spec.member_sep, d.name),
                None if d.role == DefRole::Member => {
                    format!("{file}{}{}", spec.member_sep, d.name)
                }
                None => {
                    let ns = namespace_for(namespaces, d.decl_start);
                    if ns.is_empty() {
                        d.name.clone()
                    } else {
                        format!("{ns}{}{}", spec.ns_sep, d.name)
                    }
                }
            };
        }
        qnames
    }
}

/// The innermost class-like definition strictly enclosing `defs[i]` (its parent
/// for qualified-name and method purposes), searched over already-sorted
/// earlier entries.
fn innermost_class_like(defs: &[RawDef], i: usize) -> Option<usize> {
    let d = &defs[i];
    (0..i)
        .filter(|&j| {
            defs[j].role.is_class_like()
                && defs[j].decl_start <= d.decl_start
                && defs[j].decl_end >= d.decl_end
        })
        .max_by_key(|&j| defs[j].decl_start)
}

/// The smallest definition (passing `filter`) whose span contains `pos`.
fn enclosing(defs: &[RawDef], pos: usize, filter: impl Fn(DefRole) -> bool) -> Option<usize> {
    (0..defs.len())
        .filter(|&j| filter(defs[j].role) && defs[j].contains(pos))
        .min_by_key(|&j| defs[j].width())
}

/// The namespace in effect at `pos`: the last namespace declared at or before it.
fn namespace_for(namespaces: &[(usize, String)], pos: usize) -> &str {
    namespaces
        .iter()
        .rev()
        .find(|&&(start, _)| start <= pos)
        .map(|(_, ns)| ns.as_str())
        .unwrap_or("")
}

fn strip_quotes(s: &str) -> &str {
    s.trim_matches(['"', '\'', '`'])
}

fn syntactic_edge(src_qname: String, dst_qname: String, edge_type: EdgeType) -> GraphOp {
    GraphOp::Edge(EdgeRecord {
        src_qname,
        dst_qname,
        edge_type,
        provenance: Provenance::Syntactic,
        confidence: 1.0,
    })
}

#[cfg(test)]
mod tests;
