//! Error type for `greda-core`.

use thiserror::Error;

/// Result alias used throughout the core.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors surfaced by the core engine.
#[derive(Debug, Error)]
pub enum Error {
    /// A SQLite / storage-layer failure.
    #[error("storage: {0}")]
    Storage(#[from] rusqlite::Error),

    /// The on-disk schema version is newer than this binary understands.
    #[error("schema version {found} is newer than supported {supported}")]
    SchemaTooNew {
        /// Version found in the database.
        found: i64,
        /// Highest version this binary can apply.
        supported: i64,
    },

    /// A (de)serialisation failure at a boundary (query pattern, config, …).
    #[error("serde: {0}")]
    Serde(#[from] serde_json::Error),

    /// A filesystem / artefact I/O failure (export, import, incremental reparse).
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    /// A `gix` (pure-Rust git) failure — repo discovery, status, or blob access.
    /// Stringified at the boundary: gix's per-operation error types are numerous
    /// and don't share a common trait object shape worth threading through here.
    #[error("git: {0}")]
    Git(String),

    /// A caller-supplied name, path or option that cannot be accepted.
    #[error("{0}")]
    InvalidInput(String),

    /// A feature reached that is defined but not yet implemented in this stage.
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
}
