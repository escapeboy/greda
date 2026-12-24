//! Domain model — the node/edge vocabulary and the provenance tiers.
//!
//! The node labels and edge types are adopted almost verbatim from upstream
//! (`DeusData/codebase-memory-mcp`); their schema is the most valuable artefact
//! in that repo and is not copyrightable subject matter. Greda's additions are
//! [`Provenance`] and `confidence` on every edge — see ADR-0004.

use serde::{Deserialize, Serialize};

/// Resolution tier of an edge. Materialised as a column on **every** edge so an
/// agent can filter guesses out of an impact analysis (`min_provenance: "lsp"`).
///
/// The variant declaration order is **intentional and load-bearing**: it is the
/// ascending trust order, so the derived [`Ord`] implements `min_provenance`
/// filtering directly (`edge.provenance >= floor`). `Heuristic` (a textual
/// guess) is least trustworthy; `Runtime` (an observed OTel trace) is most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Provenance {
    /// Textual name matching. The long-tail fallback; explicitly untrustworthy.
    Heuristic,
    /// tree-sitter. Always eager: definitions, imports, unresolved call sites.
    Syntactic,
    /// Framework-aware static rewrite (Laravel facade/container/Eloquent maps) —
    /// more trustworthy than a bare-name guess, less than a real language server.
    Facade,
    /// The receiver's type is declared in the source: a typed property or parameter,
    /// `new X`, a return type, an Eloquent relation.
    Typed,
    /// A real language server, resolved lazily and cached by content hash.
    Lsp,
    /// OTel trace ingestion. Optional, highest confidence.
    Runtime,
}

impl Provenance {
    /// The lowercase canonical string stored in SQLite and emitted over MCP.
    pub fn as_str(self) -> &'static str {
        match self {
            Provenance::Heuristic => "heuristic",
            Provenance::Syntactic => "syntactic",
            Provenance::Facade => "facade",
            Provenance::Typed => "typed",
            Provenance::Lsp => "lsp",
            Provenance::Runtime => "runtime",
        }
    }

    /// Inverse of [`Provenance::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "heuristic" => Provenance::Heuristic,
            "syntactic" => Provenance::Syntactic,
            "facade" => Provenance::Facade,
            "typed" => Provenance::Typed,
            "lsp" => Provenance::Lsp,
            "runtime" => Provenance::Runtime,
            _ => return None,
        })
    }

    /// Whether a stored provenance string is at least as trustworthy as `self`.
    pub fn admits(self, stored: &str) -> bool {
        Self::parse(stored).is_some_and(|p| p >= self)
    }
}

/// Node labels — the kinds of thing that live in the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub enum NodeLabel {
    Project,
    Package,
    Folder,
    File,
    Module,
    Class,
    Function,
    Method,
    Interface,
    Enum,
    Type,
    Route,
    Resource,
}

impl NodeLabel {
    /// Canonical PascalCase string stored in SQLite.
    pub fn as_str(self) -> &'static str {
        match self {
            NodeLabel::Project => "Project",
            NodeLabel::Package => "Package",
            NodeLabel::Folder => "Folder",
            NodeLabel::File => "File",
            NodeLabel::Module => "Module",
            NodeLabel::Class => "Class",
            NodeLabel::Function => "Function",
            NodeLabel::Method => "Method",
            NodeLabel::Interface => "Interface",
            NodeLabel::Enum => "Enum",
            NodeLabel::Type => "Type",
            NodeLabel::Route => "Route",
            NodeLabel::Resource => "Resource",
        }
    }
}

/// Edge types — the relationships between nodes. Adopted from upstream, plus the
/// cross-repo `CROSS_*` family which lives in a separate `fleet.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EdgeType {
    ContainsPackage,
    ContainsFolder,
    ContainsFile,
    Defines,
    DefinesMethod,
    Imports,
    Calls,
    HttpCalls,
    AsyncCalls,
    Implements,
    Inherits,
    Handles,
    Usage,
    Configures,
    Writes,
    MemberOf,
    Tests,
    UsesType,
    FileChangesWith,
    Emits,
    ListensOn,
    DataFlows,
    SimilarTo,
    SemanticallyRelated,
}

impl EdgeType {
    /// Canonical `SCREAMING_SNAKE_CASE` string stored in SQLite.
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeType::ContainsPackage => "CONTAINS_PACKAGE",
            EdgeType::ContainsFolder => "CONTAINS_FOLDER",
            EdgeType::ContainsFile => "CONTAINS_FILE",
            EdgeType::Defines => "DEFINES",
            EdgeType::DefinesMethod => "DEFINES_METHOD",
            EdgeType::Imports => "IMPORTS",
            EdgeType::Calls => "CALLS",
            EdgeType::HttpCalls => "HTTP_CALLS",
            EdgeType::AsyncCalls => "ASYNC_CALLS",
            EdgeType::Implements => "IMPLEMENTS",
            EdgeType::Inherits => "INHERITS",
            EdgeType::Handles => "HANDLES",
            EdgeType::Usage => "USAGE",
            EdgeType::Configures => "CONFIGURES",
            EdgeType::Writes => "WRITES",
            EdgeType::MemberOf => "MEMBER_OF",
            EdgeType::Tests => "TESTS",
            EdgeType::UsesType => "USES_TYPE",
            EdgeType::FileChangesWith => "FILE_CHANGES_WITH",
            EdgeType::Emits => "EMITS",
            EdgeType::ListensOn => "LISTENS_ON",
            EdgeType::DataFlows => "DATA_FLOWS",
            EdgeType::SimilarTo => "SIMILAR_TO",
            EdgeType::SemanticallyRelated => "SEMANTICALLY_RELATED",
        }
    }
}

/// A node record as emitted by an [`crate::parse::Extractor`], keyed by
/// qualified name. Row identity in SQLite is assigned by the streaming writer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeRecord {
    /// Fully-qualified name, e.g. `FireflyIII\\Services\\OrderService::recalculate`.
    pub qname: String,
    pub label: NodeLabel,
    /// Repo-relative file path.
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
    /// Content hash — the cache key for LSP resolution and embeddings. Survives
    /// file moves and branch switches. `None` until computed.
    pub content_hash: Option<String>,
}

/// An edge record as emitted by an extractor or resolver. Endpoints are named
/// by qualified name; the writer maps them to node row ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeRecord {
    pub src_qname: String,
    pub dst_qname: String,
    pub edge_type: EdgeType,
    pub provenance: Provenance,
    /// Match confidence in `[0.0, 1.0]`. A call outside PHP that is written `other.name()`
    /// has [`QUALIFIED_CALL`], one written `name()` has 1, and a caller that writes both
    /// has [`BOTH_WAYS`]. Cross-service `HTTP_CALLS` is
    /// probabilistic; the number is exposed, not hidden.
    pub confidence: f32,
}

/// See [`EdgeRecord::confidence`].
pub const QUALIFIED_CALL: f32 = 0.5;
/// See [`EdgeRecord::confidence`].
pub const BOTH_WAYS: f32 = 0.75;

/// The unit written to the streaming graph writer over the bounded channel.
/// Never accumulate these in memory — batch-insert and drop. (Architecture:
/// flat, bounded RSS by construction.)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GraphOp {
    Node(NodeRecord),
    Edge(EdgeRecord),
}
