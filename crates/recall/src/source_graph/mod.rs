//! Atlas: the engine-owned source index and project-memory foundation.
//!
//! Atlas answers structural questions about an authorized project without a
//! model and without writing anything: what symbols a file declares, where a
//! name is defined, what a symbol depends on, who references it, which
//! functions look like duplicated implementations. It is deterministic, it is
//! bounded, and every answer carries source provenance (workspace-relative
//! path, exact span, file digest) so a later decision can be revalidated
//! against the bytes it was derived from.
//!
//! ```text
//! AuthorizedScope (capability-scoped, exclusion policy)
//!        │
//!        ▼
//! SourceIndex ── incremental file records (path, digest, parse status)
//!        │            unchanged digest ⇒ no reparse
//!        ├─ parse (tree-sitter Rust) ── symbols, references, fingerprints
//!        ├─ SourceGraph ── typed nodes and edges with confidence
//!        └─ duplicate candidates ── exact / structural / unresolved
//!        ▼
//! IndexReport (counts, renames, stale removals, bounds, stop reason)
//! ```
//!
//! What this is not: a compiler, a language server, a persistent database or
//! an autonomous scanner. Relationships are syntactic evidence -
//! name-and-path matching with an explicit confidence - never compiler-level
//! proof. There is no background indexing, no upload and no write to the
//! inspected project. The index lives in memory; its persistence boundary is
//! documented in ADR 0019.

pub mod duplicates;
pub mod graph;
pub mod index;
pub mod parse;
pub mod query;
pub mod session;

pub use duplicates::{DuplicateCandidate, DuplicateKind};
pub use graph::{
    is_declaration, Confidence, EdgeKind, Neighbor, SourceGraph, SymbolEdge, SymbolNode,
};
pub use index::{
    AtlasStats, FileRecord, FileRename, IndexReport, IndexStop, ParseStatus, SkippedFile,
    SourceIndex, SourceIndexLimits, Staleness,
};
pub use query::{AtlasQuery, AtlasQueryLimits, AtlasResult, Resolution};
pub use session::AtlasSession;

/// Byte/line span of one piece of source evidence.
///
/// Bytes are offsets into the exact file bytes; lines are 1-based and
/// inclusive. Both are recorded because a model cites lines while a digest
/// binds bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceSpan {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
}

impl SourceSpan {
    pub fn new(start_byte: usize, end_byte: usize, start_line: usize, end_line: usize) -> Self {
        Self {
            start_byte,
            end_byte,
            start_line,
            end_line,
        }
    }

    pub fn len(&self) -> usize {
        self.end_byte.saturating_sub(self.start_byte)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether a 1-based line is inside the span.
    pub fn contains_line(&self, line: usize) -> bool {
        line >= self.start_line && line <= self.end_line
    }
}

/// What a node represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SymbolKind {
    /// The root of one indexed file.
    File,
    /// A `mod` declaration with a body.
    Module,
    Function,
    /// A function inside an implementation or a trait.
    Method,
    Struct,
    Enum,
    Trait,
    /// One `impl` block.
    Impl,
    TypeAlias,
    Const,
    Static,
    Union,
    Macro,
    /// An imported or named target that has no definition in this
    /// workspace. It records a dependency, not a symbol.
    External,
}

impl SymbolKind {
    pub fn label(self) -> &'static str {
        match self {
            SymbolKind::File => "file",
            SymbolKind::Module => "module",
            SymbolKind::Function => "function",
            SymbolKind::Method => "method",
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Trait => "trait",
            SymbolKind::Impl => "impl",
            SymbolKind::TypeAlias => "type",
            SymbolKind::Const => "const",
            SymbolKind::Static => "static",
            SymbolKind::Union => "union",
            SymbolKind::Macro => "macro",
            SymbolKind::External => "external",
        }
    }

    /// Fixed display order.
    pub const ALL: [SymbolKind; 14] = [
        SymbolKind::File,
        SymbolKind::Module,
        SymbolKind::Function,
        SymbolKind::Method,
        SymbolKind::Struct,
        SymbolKind::Enum,
        SymbolKind::Trait,
        SymbolKind::Impl,
        SymbolKind::TypeAlias,
        SymbolKind::Const,
        SymbolKind::Static,
        SymbolKind::Union,
        SymbolKind::Macro,
        SymbolKind::External,
    ];
}

/// A failure that aborts indexing entirely (per-file problems are recorded in
/// the report instead).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceGraphError {
    /// The limits are impossible (zero files, zero bytes, ...).
    InvalidLimits { message: String },
    /// The workspace root or one file could not be read at all.
    Io {
        path: Option<String>,
        message: String,
    },
}

impl std::fmt::Display for SourceGraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceGraphError::InvalidLimits { message } => {
                write!(f, "invalid index limits: {message}")
            }
            SourceGraphError::Io { path, message } => match path {
                Some(path) => write!(f, "{path:?}: {message}"),
                None => write!(f, "{message}"),
            },
        }
    }
}

impl std::error::Error for SourceGraphError {}

/// A short, content-free reason an entry was not indexed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The extension is not a supported language.
    UnsupportedLanguage,
    /// Larger than the per-file limit.
    TooLarge,
    /// A NUL byte or other binary marker.
    Binary,
    /// Not valid UTF-8.
    NotUtf8,
    /// Unreadable (permissions, vanished, ...).
    Unreadable,
    /// The symbol or edge budget was reached.
    LimitReached,
    /// The path is excluded by the workspace policy.
    Excluded,
}

impl SkipReason {
    pub fn label(self) -> &'static str {
        match self {
            SkipReason::UnsupportedLanguage => "unsupported language",
            SkipReason::TooLarge => "too large",
            SkipReason::Binary => "binary",
            SkipReason::NotUtf8 => "not UTF-8",
            SkipReason::Unreadable => "unreadable",
            SkipReason::LimitReached => "limit reached",
            SkipReason::Excluded => "excluded",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_are_line_inclusive() {
        let span = SourceSpan::new(10, 20, 2, 4);
        assert_eq!(span.len(), 10);
        assert!(!span.is_empty());
        assert!(span.contains_line(2));
        assert!(span.contains_line(4));
        assert!(!span.contains_line(1));
        assert!(!span.contains_line(5));
        assert_eq!(SourceSpan::new(5, 5, 1, 1).len(), 0);
    }

    #[test]
    fn every_kind_has_a_label_and_the_order_is_fixed() {
        for kind in SymbolKind::ALL {
            assert!(!kind.label().is_empty());
        }
        assert_eq!(SymbolKind::ALL.first(), Some(&SymbolKind::File));
    }
}
