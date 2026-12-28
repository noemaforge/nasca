//! Declared dependency evidence beyond an element's cited span (issue #103).
//!
//! A citation proves a snippet at `file:line`, but a claim can depend on source
//! outside that span: a field's type alias or newtype defined in another file,
//! a shared DTO reused by many responses, a handler helper, a serialized
//! field's `impl`, or a module/mount declaration. [`Dependency`] records those
//! extra spans (with their content) so re-verification can notice a change the
//! element's own citation would not.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access. The
//! source check itself lives in [`crate::io::citation_reader`], and derivation
//! from task-payload metadata lives in [`crate::app`].

use serde::{Deserialize, Serialize};

use crate::core::fragment::Citation;

/// What a dependency span represents.
///
/// The vocabulary is intentionally small and stable: adapters may know more
/// about a span than Nasca can prove, so an unknown kind is never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    /// A named type's declaration (struct, class, enum, type alias, newtype).
    TypeDefinition,
    /// A helper function or handler the element's claim relies on.
    Helper,
    /// An implementation a serialized field depends on (for example a
    /// `Serialize` impl or a shared DTO's conversion).
    Impl,
    /// A shared schema referenced by `$ref` (request body, response, or a
    /// schema index entry).
    SchemaRef,
    /// A module or mount/nest declaration that contributes a route prefix.
    Module,
}

impl DependencyKind {
    /// Every kind, in stable vocabulary order.
    pub const ALL: [Self; 5] = [
        Self::TypeDefinition,
        Self::Helper,
        Self::Impl,
        Self::SchemaRef,
        Self::Module,
    ];

    /// Stable JSON spelling (`type_definition`, `helper`, ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TypeDefinition => "type_definition",
            Self::Helper => "helper",
            Self::Impl => "impl",
            Self::SchemaRef => "schema_ref",
            Self::Module => "module",
        }
    }

    /// Parse a stable spelling (inverse of [`Self::as_str`]).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.as_str() == value)
    }
}

/// One source dependency of an evidence element: a span (or just a file)
/// outside the element's own citation that the claim relies on.
///
/// `start_line`/`end_line` are optional so a file-only dependency (for example
/// a module declaration whose span is not available) is still representable.
/// `snippet` is the exact source text at the recorded range when known; it lets
/// re-verification detect a moved declaration and distinguish it from a
/// changed one. Older or file-only records omit it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Dependency {
    /// Repository-relative file path.
    pub file: String,
    /// First dependency line, 1-based, when the span is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// Last dependency line, 1-based inclusive, when the span is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// What the span represents.
    pub kind: DependencyKind,
    /// Declared name of the dependency (schema/type/helper/module), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Exact source text at `[start_line..=end_line]`, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

impl Dependency {
    /// Record a dependency from a verified adapter source span.
    #[must_use]
    pub fn from_citation(kind: DependencyKind, name: Option<String>, citation: &Citation) -> Self {
        Self {
            file: citation.file.clone(),
            start_line: Some(citation.start_line),
            end_line: Some(citation.end_line),
            kind,
            name,
            snippet: Some(citation.snippet.clone()),
        }
    }

    /// A file-only dependency (no span recorded).
    #[must_use]
    pub fn file_only(file: impl Into<String>, kind: DependencyKind, name: Option<String>) -> Self {
        Self {
            file: file.into(),
            start_line: None,
            end_line: None,
            kind,
            name,
            snippet: None,
        }
    }

    /// The recorded span, when both bounds are present.
    #[must_use]
    pub const fn span(&self) -> Option<(u32, u32)> {
        match (self.start_line, self.end_line) {
            (Some(start), Some(end)) => Some((start, end)),
            _ => None,
        }
    }

    /// Reconstruct the citation this dependency was recorded from, when it
    /// carries a snippet.
    #[must_use]
    pub fn citation(&self) -> Option<Citation> {
        let (start_line, end_line) = self.span()?;
        let snippet = self.snippet.clone()?;
        Some(Citation {
            file: self.file.clone(),
            start_line,
            end_line,
            snippet,
        })
    }

    /// Whether the recorded fields are structurally sane: a non-empty file,
    /// a positive ordered range when one is present, and a snippet only with
    /// a complete range.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        if self.file.trim().is_empty() {
            return false;
        }
        match (self.start_line, self.end_line) {
            (None, None) => self.snippet.is_none(),
            (Some(start), Some(end)) => start >= 1 && end >= start,
            _ => false,
        }
    }
}

/// Derivation status of one element's dependency set.
///
/// `Known` means the claimed task metadata was complete enough to decide:
/// the element either has dependencies or provably none. `Unknown` means the
/// metadata was missing or incomplete, so an empty set is *not* proof of no
/// dependencies (the same unknown-vs-none distinction as issue #102).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyStatus {
    /// Dependencies were derived from complete metadata.
    Known,
    /// Metadata was missing or incomplete; the set may be partial.
    #[default]
    Unknown,
}

impl DependencyStatus {
    /// Stable JSON spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Known => "known",
            Self::Unknown => "unknown",
        }
    }
}

#[cfg(test)]
mod tests;
