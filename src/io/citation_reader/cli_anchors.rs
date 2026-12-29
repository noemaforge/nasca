//! Repo-confined, symlink-safe CLI citation verification (issue #218).
//!
//! Reuses [`CitationReader`] for confinement, symlink-escape rejection,
//! normalization, and the [`MAX_SPAN_LINE_DIFF`] (16-line) anti-gaming cap,
//! then evaluates [`CliAnchorTarget`] against the comment-stripped span using
//! same-file constant/binding resolution from [`crate::core::cli_anchor`].

use std::fmt;
use std::path::Path;

use crate::core::citation::{CitationFacts, DropReason};
use crate::core::cli_anchor::{
    CliAnchorTarget, cli_anchor_matches_with_context, extract_int_bindings,
    extract_string_bindings, is_in_rust_subcommand_enum, strip_cli_comments,
};
use crate::core::fragment::Citation;

use super::verify_content::check_range_and_snippet;
use super::{AnchorLanguage, CitationError, CitationFailure, CitationReader, anchor_language};

/// Error constructing a reader or validating a [`CliAnchorTarget`].
#[derive(Debug)]
pub enum CliAnchorError {
    /// Invalid or non-directory repository root.
    Citation(CitationError),
    /// Malformed or empty anchor target.
    InvalidTarget { reason: &'static str },
}

impl fmt::Display for CliAnchorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Citation(err) => write!(f, "{err}"),
            Self::InvalidTarget { reason } => write!(f, "invalid CLI anchor target: {reason}"),
        }
    }
}

impl std::error::Error for CliAnchorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Citation(err) => Some(err),
            Self::InvalidTarget { .. } => None,
        }
    }
}

impl From<CitationError> for CliAnchorError {
    fn from(err: CitationError) -> Self {
        Self::Citation(err)
    }
}

/// Outcome of verifying one CLI element citation against a repository file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliCitationCheck {
    /// Boolean facts matching the core citation gate.
    pub facts: CitationFacts,
    /// Concrete failure detail for the first failing rule, if any.
    pub failure: Option<CitationFailure>,
    /// Detected source language used for comment stripping and anchor matching.
    pub language: AnchorLanguage,
}

impl CliCitationCheck {
    /// Whether all rules (confinement, range, span cap, snippet, anchor) passed.
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.facts.all()
    }

    /// Core [`DropReason`] for the failing rule, or `None` when passed.
    #[must_use]
    pub fn drop_reason(&self) -> Option<DropReason> {
        self.failure.as_ref().map(CitationFailure::drop_reason)
    }

    fn failed(language: AnchorLanguage, facts: CitationFacts, failure: CitationFailure) -> Self {
        Self {
            facts,
            failure: Some(failure),
            language,
        }
    }
}

/// Verify a CLI citation against `repo_root` using a fresh confined
/// [`CitationReader`].
///
/// Enforces:
/// 1. Repo confinement (rejects absolute paths, `..`, escaping symlinks,
///    missing or non-regular files) by reusing [`CitationReader`].
/// 2. Line-range validity and the 16-line anti-gaming cap
///    (`end_line - start_line <= MAX_SPAN_LINE_DIFF`).
/// 3. Normalized verbatim snippet match.
/// 4. Whole-file comment stripping (preserving Rust CLI attributes such as
///    `#[command(...)]`, `#[arg(...)]`, `#[clap(...)]` while stripping `//`,
///    `///`, `//!`, `/* */`, `#[doc = ...]`, Python docstrings, etc.).
/// 5. Rule-5 [`CliAnchorTarget`] matching with same-file constant/binding
///    resolution extracted from the comment-stripped full file.
///
/// # Errors
///
/// Returns [`CliAnchorError::Citation`] when `repo_root` is invalid, or
/// [`CliAnchorError::InvalidTarget`] when `target` is malformed.
pub fn verify_cli_citation(
    repo_root: &Path,
    citation: &Citation,
    target: &CliAnchorTarget,
) -> Result<CliCitationCheck, CliAnchorError> {
    target
        .validate()
        .map_err(|reason| CliAnchorError::InvalidTarget { reason })?;
    let reader = CitationReader::new(repo_root)?;
    Ok(verify_cli_citation_with_reader(&reader, citation, target))
}

/// Verify a CLI citation using an existing [`CitationReader`], reusing its
/// confinement logic and per-file cache.
///
/// Invalid targets fail closed with [`CitationFailure::AnchorMismatch`].
#[must_use]
pub fn verify_cli_citation_with_reader(
    reader: &CitationReader,
    citation: &Citation,
    target: &CliAnchorTarget,
) -> CliCitationCheck {
    let fallback_lang = anchor_language(Path::new(&citation.file));
    if target.validate().is_err() {
        return CliCitationCheck::failed(
            fallback_lang,
            CitationFacts {
                file_exists: false,
                range_valid: false,
                span_within_cap: false,
                snippet_matches: false,
                anchor_matches: false,
            },
            CitationFailure::AnchorMismatch,
        );
    }

    // Rule 1: repo confinement + symlink safety + regular-file check.
    let cached = match reader.load_source(&citation.file) {
        Ok(cached) => cached,
        Err(failure) => {
            return CliCitationCheck::failed(
                fallback_lang,
                CitationFacts {
                    file_exists: false,
                    range_valid: false,
                    span_within_cap: false,
                    snippet_matches: false,
                    anchor_matches: false,
                },
                failure,
            );
        }
    };

    let language = anchor_language(&cached.resolved);

    // Rules 2 and 3: range validity, 16-line cap, normalized snippet match.
    let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
    if let Err(check) = check_range_and_snippet(citation, &file_lines, true) {
        return CliCitationCheck {
            facts: check.facts,
            failure: check.failure,
            language,
        };
    }

    // Rule 4: mask comments across the whole file so block comments or raw
    // strings opened above the span stay masked, and commented-out constants
    // never resolve bindings.
    let full_text = String::from_utf8_lossy(&cached.content);
    let masked_full = strip_cli_comments(&full_text, language);
    let masked_lines: Vec<&str> = masked_full.split('\n').collect();
    let start_idx = (citation.start_line as usize).saturating_sub(1);
    let end_idx = (citation.end_line as usize).min(masked_lines.len());
    let span_masked = if start_idx < end_idx {
        masked_lines[start_idx..end_idx]
            .iter()
            .map(|line| line.trim_end_matches('\r'))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };

    // Extract same-file constant bindings from comment-stripped file text.
    let str_bindings = extract_string_bindings(&masked_full, language);
    let int_bindings = extract_int_bindings(&masked_full, language);

    let in_rust_subcommand_enum = language == AnchorLanguage::Rust
        && matches!(target, CliAnchorTarget::Command { .. })
        && is_in_rust_subcommand_enum(&masked_full, citation.start_line, citation.end_line);

    // Rule 5: CLI anchor match against masked span + same-file bindings.
    let anchor_matches = cli_anchor_matches_with_context(
        &span_masked,
        target,
        language,
        &str_bindings,
        &int_bindings,
        in_rust_subcommand_enum,
    );

    CliCitationCheck {
        facts: CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches,
        },
        failure: if anchor_matches {
            None
        } else {
            Some(CitationFailure::AnchorMismatch)
        },
        language,
    }
}
