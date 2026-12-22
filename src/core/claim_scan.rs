//! Pure claims-query accounting and repository-wide symbol-scan eligibility.
//!
//! Mirrors `formal/NascaProofs/ClaimScan.lean` rule for rule:
//!
//! - [`claim_status`] / [`summarize`]: the one status each claim gets in
//!   `nasca citations --claims`, and summary counts that add up
//!   (`checked = matched + not_comparable + unchanged + filtered`). Claims
//!   excluded by `--file`/`--lines` are `filtered`, never `unchanged`.
//! - [`source_language`] / [`symbol_scan_eligible`] / [`first_symbol_hit`]:
//!   only files in a language the anchor lexer understands may report a
//!   symbol `elsewhere_in_repo` in `nasca verify-citations`; markdown, text,
//!   data and unknown extensions never do.
//!
//! Diff parsing, revision resolution, lexing and blob reads stay in
//! `src/citations.rs` and `src/verify_citations.rs`.

use serde::{Deserialize, Serialize};

/// Which query `citations --claims` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryMode {
    /// `--file PATH [--lines A-B]` only.
    File,
    /// `--changed A..B`.
    Changed,
}

/// What Rust computes for one claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClaimFacts {
    /// The claim passes `--file` and `--lines`.
    pub passes_filter: bool,
    /// The claim has no `rev`, or its `rev` resolves to base `A`.
    pub rev_comparable: bool,
    /// A change overlaps the claim's lines (or removes/renames its file).
    pub direct: bool,
    /// A change lands within `--context` lines only.
    pub nearby: bool,
}

/// The one status a claim receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimStatus {
    /// Excluded by `--file`/`--lines`.
    Filtered,
    /// Matches the file query.
    Matched,
    /// Explicit `rev` not comparable with `A`.
    NotComparable,
    /// A change overlaps the claim.
    Direct,
    /// A change is within the context distance.
    Nearby,
    /// Considered in `--changed` mode, comparable, no overlap.
    Unchanged,
}

/// A claim's status: filters first, then revision comparability, then
/// direct before nearby overlap.
#[must_use]
pub fn claim_status(mode: QueryMode, claim: ClaimFacts) -> ClaimStatus {
    if !claim.passes_filter {
        return ClaimStatus::Filtered;
    }
    match mode {
        QueryMode::File => ClaimStatus::Matched,
        QueryMode::Changed => {
            if !claim.rev_comparable {
                ClaimStatus::NotComparable
            } else if claim.direct {
                ClaimStatus::Direct
            } else if claim.nearby {
                ClaimStatus::Nearby
            } else {
                ClaimStatus::Unchanged
            }
        }
    }
}

/// Summary counts of a claims query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClaimSummary {
    /// Every claim in the claims file.
    pub checked: usize,
    /// Claims reported as hits: file matches, or direct/nearby changes.
    pub matched: usize,
    /// Claims with a direct change.
    pub direct: usize,
    /// Claims with only a nearby change.
    pub nearby: usize,
    /// Claims whose explicit `rev` is not comparable with `A`.
    pub not_comparable: usize,
    /// Claims considered in `--changed` mode with no overlap.
    pub unchanged: usize,
    /// Claims excluded by `--file`/`--lines`.
    pub filtered: usize,
}

impl ClaimSummary {
    /// Count one status (`Summary.add` in the model).
    #[must_use]
    pub fn count(mut self, status: ClaimStatus) -> Self {
        self.checked += 1;
        match status {
            ClaimStatus::Filtered => self.filtered += 1,
            ClaimStatus::Matched => self.matched += 1,
            ClaimStatus::NotComparable => self.not_comparable += 1,
            ClaimStatus::Direct => {
                self.matched += 1;
                self.direct += 1;
            }
            ClaimStatus::Nearby => {
                self.matched += 1;
                self.nearby += 1;
            }
            ClaimStatus::Unchanged => self.unchanged += 1,
        }
        self
    }
}

/// Summarise a claims file.
#[must_use]
pub fn summarize(mode: QueryMode, claims: &[ClaimFacts]) -> ClaimSummary {
    claims
        .iter()
        .fold(ClaimSummary::default(), |summary, claim| {
            summary.count(claim_status(mode, *claim))
        })
}

/// Languages the anchor lexer has a dedicated mode for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceLanguage {
    /// `.rs`
    Rust,
    /// `.js`, `.jsx`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts`
    JavaScript,
    /// `.go`
    Go,
    /// `.py`, `.pyi`
    Python,
}

/// The source language of a file extension (exact, case-sensitive), if any.
#[must_use]
pub fn source_language(extension: Option<&str>) -> Option<SourceLanguage> {
    match extension {
        Some("rs") => Some(SourceLanguage::Rust),
        Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts") => {
            Some(SourceLanguage::JavaScript)
        }
        Some("go") => Some(SourceLanguage::Go),
        Some("py" | "pyi") => Some(SourceLanguage::Python),
        _ => None,
    }
}

/// Whether a file may produce a repository-wide symbol hit.
#[must_use]
pub fn symbol_scan_eligible(extension: Option<&str>) -> bool {
    source_language(extension).is_some()
}

/// One file visited by the repository-wide scan, in tree order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry<P> {
    /// Path (or an opaque path id).
    pub path: P,
    /// Extension as `Path::extension` gives it.
    pub extension: Option<String>,
    /// Whether the symbol occurs in the file's code text.
    pub symbol_in_code: bool,
}

/// The first eligible file whose code contains the symbol.
#[must_use]
pub fn first_symbol_hit<P: Clone>(entries: &[ScanEntry<P>]) -> Option<P> {
    entries
        .iter()
        .find(|entry| symbol_scan_eligible(entry.extension.as_deref()) && entry.symbol_in_code)
        .map(|entry| entry.path.clone())
}
