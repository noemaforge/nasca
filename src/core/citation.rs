//! Citation verification rules mirroring `formal/NascaProofs/Citation.lean`.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! The filesystem, repo-confinement, line-range, snippet and anchor checks are
//! computed by `src/io/citation_reader.rs` and reduced to [`CitationFacts`].
//! Every decision function mirrors the Lean model rule-for-rule so that the
//! differential oracle can replay `formal/oracle/Citation.json` and compare
//! exact values.

use crate::core::evidence::Evidence;

/// Where a draft element came from.
///
/// Mirrors `SourceKind` in `formal/NascaProofs/Citation.lean`:
/// `llmDraft | deterministicStatic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    /// Drafted by an LLM agent and subject to the full citation gate.
    LlmDraft,
    /// Derived deterministically by an adapter from static source.
    DeterministicStatic,
}

/// The boolean citation checks for one element.
///
/// Mirrors `CitationFacts` in `formal/NascaProofs/Citation.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CitationFacts {
    /// The cited file exists and is a repo-confined regular file.
    pub file_exists: bool,
    /// The cited line range is valid within the file.
    pub range_valid: bool,
    /// The cited span is within the anti-gaming line cap.
    pub span_within_cap: bool,
    /// The cited snippet matches the file text.
    pub snippet_matches: bool,
    /// The cited span contains the expected element anchor.
    pub anchor_matches: bool,
}

impl CitationFacts {
    /// Every citation check holds.
    ///
    /// Mirrors `CitationFacts.all` in `formal/NascaProofs/Citation.lean`.
    #[must_use]
    pub const fn all(self) -> bool {
        self.file_exists
            && self.range_valid
            && self.span_within_cap
            && self.snippet_matches
            && self.anchor_matches
    }
}

/// Why a proposed element was dropped.
///
/// Mirrors `DropReason` in `formal/NascaProofs/Citation.lean`, in the same
/// order as the checks in [`verify_element`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// `file_exists` was false.
    FileMissing,
    /// `range_valid` was false.
    RangeInvalid,
    /// `span_within_cap` was false.
    SpanTooWide,
    /// `snippet_matches` was false.
    SnippetMismatch,
    /// `anchor_matches` was false.
    AnchorMismatch,
}

impl DropReason {
    /// Stable model spelling for the `drops.drop_reason` column, matching
    /// `formal/oracle/Citation.json` (`fileMissing`, `anchorMismatch`, ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileMissing => "fileMissing",
            Self::RangeInvalid => "rangeInvalid",
            Self::SpanTooWide => "spanTooWide",
            Self::SnippetMismatch => "snippetMismatch",
            Self::AnchorMismatch => "anchorMismatch",
        }
    }

    /// Parse a drop-reason spelling (inverse of [`Self::as_str`]).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fileMissing" => Some(Self::FileMissing),
            "rangeInvalid" => Some(Self::RangeInvalid),
            "spanTooWide" => Some(Self::SpanTooWide),
            "snippetMismatch" => Some(Self::SnippetMismatch),
            "anchorMismatch" => Some(Self::AnchorMismatch),
            _ => None,
        }
    }
}

/// The outcome of verifying one proposed element.
///
/// Mirrors `VerifyResult` in `formal/NascaProofs/Citation.lean`:
/// `kept (evidence : Evidence) | dropped (reason : DropReason)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerifyResult {
    /// The element passed the gate and receives the given evidence grade.
    Kept(Evidence),
    /// The element failed the gate and was dropped for the given reason.
    Dropped(DropReason),
}

/// One element proposed to the citation gate: where it came from and the
/// boolean citation checks computed for it.
///
/// Mirrors `ProposedElement` in `formal/NascaProofs/Citation.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProposedElement {
    /// Where the draft element came from.
    pub source_kind: SourceKind,
    /// The boolean citation checks computed for the element.
    pub facts: CitationFacts,
}

/// Verify one proposed element.
///
/// A `DeterministicStatic` draft is trusted and kept with `Static` evidence;
/// an `LlmDraft` is kept with `Cited` evidence only when every citation check
/// holds, and is otherwise dropped with the first failing check in Lean's
/// match order: `FileMissing`, `RangeInvalid`, `SpanTooWide`,
/// `SnippetMismatch`, `AnchorMismatch`.
///
/// Mirrors `verifyElement` in `formal/NascaProofs/Citation.lean`.
#[must_use]
pub const fn verify_element(source_kind: SourceKind, facts: CitationFacts) -> VerifyResult {
    match source_kind {
        SourceKind::DeterministicStatic => VerifyResult::Kept(Evidence::Static),
        SourceKind::LlmDraft => {
            if !facts.file_exists {
                VerifyResult::Dropped(DropReason::FileMissing)
            } else if !facts.range_valid {
                VerifyResult::Dropped(DropReason::RangeInvalid)
            } else if !facts.span_within_cap {
                VerifyResult::Dropped(DropReason::SpanTooWide)
            } else if !facts.snippet_matches {
                VerifyResult::Dropped(DropReason::SnippetMismatch)
            } else if !facts.anchor_matches {
                VerifyResult::Dropped(DropReason::AnchorMismatch)
            } else {
                VerifyResult::Kept(Evidence::Cited)
            }
        }
    }
}

/// Verify every proposed element in order, partitioning the batch into kept
/// evidence and dropped elements with their explicit [`DropReason`].
///
/// Mirrors `filterBatch` in `formal/NascaProofs/Citation.lean`.
#[must_use]
pub fn filter_batch(batch: &[ProposedElement]) -> (Vec<Evidence>, Vec<DropReason>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for element in batch {
        match verify_element(element.source_kind, element.facts) {
            VerifyResult::Kept(evidence) => kept.push(evidence),
            VerifyResult::Dropped(reason) => dropped.push(reason),
        }
    }
    (kept, dropped)
}

/// The kept and dropped counts of a batch.
///
/// Mirrors `batchCounts` in `formal/NascaProofs/Citation.lean`.
#[must_use]
pub fn batch_counts(batch: &[ProposedElement]) -> (usize, usize) {
    let (kept, dropped) = filter_batch(batch);
    (kept.len(), dropped.len())
}

#[cfg(test)]
mod tests;
