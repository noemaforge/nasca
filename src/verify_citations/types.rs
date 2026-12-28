use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::claim_scan::{SkipCounts, SkipReason};
use crate::io::citation_reader::MAX_SPAN_LINE_DIFF;
use crate::io::git_repo::RootRefused;

use super::{DEFAULT_MAX_FILE_BYTES, DEFAULT_RELOCATION_CANDIDATE_LIMIT};

/// One input citation claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CitationClaim {
    /// Opaque caller id, echoed unchanged in the result.
    pub id: String,
    /// Repository-relative cited file path.
    pub file: String,
    /// First cited line (1-based).
    pub start_line: u32,
    /// Last cited line (1-based, inclusive).
    pub end_line: u32,
    /// Quoted source snippet. At least one of `snippet` and `symbols` is
    /// required; when both are present both are validated.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub snippet: Option<String>,
    /// Plain identifiers expected in the cited span.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_symbols",
        skip_serializing_if = "Option::is_none"
    )]
    pub symbols: Option<Vec<String>>,
    /// Optional revision override for this claim. An absent field inherits
    /// `--rev`; an explicit JSON `null` is rejected as bad input.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub rev: Option<String>,
}

fn deserialize_optional_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

fn deserialize_optional_symbols<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Vec::<String>::deserialize(deserializer).map(Some)
}

/// Options for [`run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyCitationsOptions {
    /// Path to the JSON claims file.
    pub claims: PathBuf,
    /// Default git revision for claims without their own `rev`.
    pub rev: Option<String>,
    /// Maximum `end_line - start_line`; zero disables the cap.
    pub max_span: u32,
    /// Ignore leading ASCII whitespace during snippet matching and relocation.
    pub ignore_indent: bool,
    /// Report malformed claims individually instead of rejecting the list.
    pub per_claim_errors: bool,
    /// Suggest relocation candidates from other files for failed snippet claims.
    pub relocate_across_files: bool,
    /// Optional base revision where a cited file was last valid, used for
    /// rename hints with `relocate_across_files`.
    pub from: Option<String>,
    /// Maximum cross-file relocation candidates returned per claim.
    pub relocation_limit: usize,
    /// Largest file, in bytes, that the repo-wide symbol and snippet searches
    /// read; zero disables the limit.
    pub max_file_bytes: u64,
}

impl VerifyCitationsOptions {
    /// Options for one claims file with an optional default revision.
    #[must_use]
    pub fn new(claims: impl Into<PathBuf>, rev: Option<String>) -> Self {
        Self {
            claims: claims.into(),
            rev,
            max_span: MAX_SPAN_LINE_DIFF,
            ignore_indent: false,
            per_claim_errors: false,
            relocate_across_files: false,
            from: None,
            relocation_limit: DEFAULT_RELOCATION_CANDIDATE_LIMIT,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        }
    }

    /// Set the largest file the repo-wide searches read; zero disables the
    /// limit.
    #[must_use]
    pub const fn with_max_file_bytes(mut self, max_file_bytes: u64) -> Self {
        self.max_file_bytes = max_file_bytes;
        self
    }

    /// Set the maximum line difference; zero disables the cap.
    #[must_use]
    pub const fn with_max_span(mut self, max_span: u32) -> Self {
        self.max_span = max_span;
        self
    }

    /// Enable leading-indentation-insensitive snippet matching and relocation.
    #[must_use]
    pub const fn with_ignore_indent(mut self, ignore_indent: bool) -> Self {
        self.ignore_indent = ignore_indent;
        self
    }

    /// Report malformed claims individually instead of rejecting the list.
    #[must_use]
    pub const fn with_per_claim_errors(mut self, per_claim_errors: bool) -> Self {
        self.per_claim_errors = per_claim_errors;
        self
    }

    /// Enable cross-file relocation candidates for failed snippet claims.
    #[must_use]
    pub const fn with_relocate_across_files(mut self, relocate_across_files: bool) -> Self {
        self.relocate_across_files = relocate_across_files;
        self
    }

    /// Set the base revision used for rename hints.
    #[must_use]
    pub fn with_from(mut self, from: Option<String>) -> Self {
        self.from = from;
        self
    }

    /// Set the maximum number of cross-file relocation candidates per claim.
    /// Zero is clamped to one so `relocation.total` and ambiguity remain
    /// meaningful; the CLI rejects zero as a usage error.
    #[must_use]
    pub const fn with_relocation_limit(mut self, relocation_limit: usize) -> Self {
        self.relocation_limit = if relocation_limit == 0 {
            1
        } else {
            relocation_limit
        };
        self
    }
}

/// Failure reading or validating the input of `verify-citations`.
#[derive(Debug)]
pub enum VerifyCitationsError {
    /// The claims file could not be read.
    ReadClaims {
        /// Path as supplied.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The claims file is not a valid JSON array of claim objects.
    ParseClaims {
        /// Path as supplied.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
    /// A claim failed shape validation (missing id/snippet/symbols, unknown
    /// field, missing effective revision, ...).
    InvalidClaim {
        /// Zero-based input index.
        index: usize,
        /// Claim id when available.
        id: Option<String>,
        /// Why the claim is invalid.
        detail: String,
    },
    /// A claim's cited path is not a safe repo-relative git tree path.
    InvalidPath {
        /// Zero-based input index.
        index: usize,
        /// Claim id.
        id: String,
        /// Rejected path.
        file: String,
        /// Why the path is rejected.
        detail: String,
    },
    /// A revision is empty, option-looking, or does not name a commit.
    InvalidGitRef {
        /// Rejected reference.
        reference: String,
        /// Why it was rejected.
        detail: String,
    },
    /// A query option for `nasca citations` is malformed.
    InvalidQuery {
        /// Human-readable detail.
        detail: String,
    },
    /// The root is inside a git work tree that tracks nothing under it
    /// (issue #153); its commits are never read for this root.
    RepoRootUntracked(RootRefused),
    /// A git subprocess failed after input validation.
    Git {
        /// What was being run.
        operation: &'static str,
        /// Bounded stderr/message.
        message: String,
    },
}

impl VerifyCitationsError {
    /// Stable snake_case error code for `--json` stderr payloads.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::ReadClaims { .. }
            | Self::ParseClaims { .. }
            | Self::InvalidClaim { .. }
            | Self::InvalidPath { .. }
            | Self::InvalidQuery { .. } => "invalid_input",
            Self::InvalidGitRef { .. } => "invalid_git_ref",
            Self::RepoRootUntracked(err) => err.code(),
            Self::Git { .. } => "git_error",
        }
    }

    /// Process exit code: bad input is `2` (matching clap usage errors);
    /// runtime git failures are `1`.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::ReadClaims { .. }
            | Self::ParseClaims { .. }
            | Self::InvalidClaim { .. }
            | Self::InvalidPath { .. }
            | Self::InvalidQuery { .. }
            | Self::InvalidGitRef { .. }
            | Self::RepoRootUntracked(_) => 2,
            Self::Git { .. } => 1,
        }
    }
}

impl fmt::Display for VerifyCitationsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadClaims { path, source } => {
                write!(f, "failed to read claims file {}: {source}", path.display())
            }
            Self::ParseClaims { path, message } => {
                write!(f, "invalid claims JSON at {}: {message}", path.display())
            }
            Self::InvalidClaim { index, id, detail } => match id {
                Some(id) => write!(f, "invalid claim at index {index} ({id:?}): {detail}"),
                None => write!(f, "invalid claim at index {index}: {detail}"),
            },
            Self::InvalidPath {
                index,
                id,
                file,
                detail,
            } => write!(
                f,
                "invalid citation path for claim {id:?} at index {index} ({file:?}): {detail}"
            ),
            Self::InvalidGitRef { reference, detail } => {
                write!(f, "invalid git reference {reference:?}: {detail}")
            }
            Self::InvalidQuery { detail } => f.write_str(detail),
            Self::RepoRootUntracked(err) => write!(f, "{err}"),
            Self::Git { operation, message } => {
                write!(f, "git {operation} failed: {message}")
            }
        }
    }
}

impl std::error::Error for VerifyCitationsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReadClaims { source, .. } => Some(source),
            Self::ParseClaims { .. }
            | Self::InvalidClaim { .. }
            | Self::InvalidPath { .. }
            | Self::InvalidGitRef { .. }
            | Self::InvalidQuery { .. }
            | Self::Git { .. } => None,
            Self::RepoRootUntracked(err) => Some(err),
        }
    }
}

/// One relocated span candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelocatedSpan {
    /// Matching file for a cross-file candidate; omitted for same-file
    /// relocation candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// First matching line (1-based).
    pub start_line: u32,
    /// Last matching line (1-based, inclusive).
    pub end_line: u32,
    /// How a cross-file candidate was found (`rename` or `search`); omitted
    /// for same-file relocation candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found_by: Option<String>,
}

/// Relocation information for a failed snippet claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationRelocation {
    /// Other matching spans. Same-file candidates are nearest-first relative
    /// to the cited start line; cross-file candidates follow in path and line
    /// order when `--relocate-across-files` is enabled.
    pub candidates: Vec<RelocatedSpan>,
    /// True when more than one candidate exists (the target is ambiguous).
    pub ambiguous: bool,
    /// The only candidate when unambiguous and eligible to be suggested
    /// (same-file or a unique rename match); omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<RelocatedSpan>,
    /// Total candidate count before applying the cross-file candidate cap.
    /// Present whenever `--relocate-across-files` is enabled and relocation
    /// candidates exist (including same-file-only candidates); omitted without
    /// that flag or when there are no candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
}

/// Verification outcome for one requested symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolOutcome {
    /// The identifier occurs in the cited span.
    InSpan,
    /// The identifier occurs elsewhere in the cited file.
    ElsewhereInFile,
    /// The identifier occurs in another regular file at the commit.
    ElsewhereInRepo,
    /// The identifier does not occur in code in any searched blob. When
    /// [`SymbolResult::search_skipped`] is present, some files were not
    /// searched and it may be in one of them.
    Absent,
}

impl SymbolOutcome {
    /// Stable snake_case spelling used in JSON and human output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InSpan => "in_span",
            Self::ElsewhereInFile => "elsewhere_in_file",
            Self::ElsewhereInRepo => "elsewhere_in_repo",
            Self::Absent => "absent",
        }
    }
}

impl fmt::Display for SymbolOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Verification outcome for one requested symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolResult {
    /// Symbol spelling from the input claim.
    pub symbol: String,
    /// Where the identifier was found (or not found).
    pub outcome: SymbolOutcome,
    /// Other file for `elsewhere_in_repo`; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Nearest same-file line, or first path/line match for another file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Files the search for this symbol skipped. Present only for an `absent`
    /// symbol whose search was incomplete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_skipped: Option<SkipCounts>,
}

/// Verification result for one input claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationResult {
    /// Original opaque id from the input claim. Omitted for an invalid claim
    /// whose `id` is missing, non-string, or empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Zero-based input index; present for every result when
    /// `--per-claim-errors` is enabled and omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    /// Effective requested revision (claim `rev`, otherwise `--rev`); omitted
    /// for an invalid claim without a usable revision string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// Resolved commit SHA for `rev`; omitted when no revision could be
    /// resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Cited file path as supplied; omitted for an invalid claim without a
    /// usable file string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// First cited line (1-based); omitted when unavailable on an invalid
    /// claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// Last cited line (1-based, inclusive); omitted when unavailable on an
    /// invalid claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// Inclusive span width; zero for a reversed range or invalid claim
    /// without usable line numbers.
    pub span_lines: u64,
    /// Whether the citation passed all requested checks.
    pub valid: bool,
    /// Drop reason spelling when `valid` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Human-readable detail for the failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Relocation candidates when the snippet moved within the same file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relocation: Option<CitationRelocation>,
    /// Per-symbol outcomes for claims carrying `symbols` once file/range/span
    /// checks have passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbols: Option<Vec<SymbolResult>>,
    /// `ignore_indent` when a snippet passed only with leading whitespace
    /// ignored; omitted for exact matches and symbol-only claims.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_with: Option<String>,
    /// Files that the `--relocate-across-files` search for this snippet
    /// skipped. Present only when it skipped some: the snippet may be in one
    /// of them, and the candidate list may not be complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_skipped: Option<SkipCounts>,
    /// The citation failed and its snippet was not looked for anywhere else,
    /// because it is longer than `--max-span` allows. A missing `relocation`
    /// then says nothing about whether the code still exists. Omitted when
    /// false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snippet_over_max_span: bool,
}

/// One file that a repo-wide search did not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedFile {
    /// Path of the file, relative to the root.
    pub file: String,
    /// Why it was not read.
    pub reason: SkipReason,
    /// Size in bytes, when git reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// What the repo-wide search at one commit left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSearch {
    /// Searched commit.
    pub commit: String,
    /// Size limit in bytes (zero: no limit).
    pub max_file_bytes: u64,
    /// Files skipped by reason. A file is counted once, however many claims
    /// needed it.
    pub skipped: SkipCounts,
    /// The skipped files in path order, at most [`MAX_SKIPPED_FILES`].
    pub skipped_files: Vec<SkippedFile>,
    /// Whether `skipped_files` is shorter than the counts.
    pub skipped_files_truncated: bool,
}

/// Failure counts keyed by the existing [`DropReason`] spellings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReasonCounts {
    /// `fileMissing` count.
    #[serde(rename = "fileMissing")]
    pub file_missing: usize,
    /// `rangeInvalid` count.
    #[serde(rename = "rangeInvalid")]
    pub range_invalid: usize,
    /// `spanTooWide` count.
    #[serde(rename = "spanTooWide")]
    pub span_too_wide: usize,
    /// `snippetMismatch` count.
    #[serde(rename = "snippetMismatch")]
    pub snippet_mismatch: usize,
    /// `symbolMismatch` count.
    #[serde(rename = "symbolMismatch")]
    pub symbol_mismatch: usize,
    /// `invalidClaim` count; present only when `--per-claim-errors` is enabled.
    #[serde(
        rename = "invalidClaim",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid_claim: Option<usize>,
}

/// Aggregated counts for a verification report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VerifyCitationsSummary {
    /// Total claims checked.
    pub checked: usize,
    /// Claims that passed all requested location, snippet, and symbol checks.
    pub valid: usize,
    /// Claims that failed.
    pub failed: usize,
    /// Failure counts by drop-reason spelling.
    pub by_reason: ReasonCounts,
    /// Failed claims with at least one relocation candidate (`snippetMismatch`
    /// or `rangeInvalid`).
    pub relocated: usize,
    /// Relocated claims with more than one candidate.
    pub ambiguous_relocations: usize,
}

/// Full `verify-citations` report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyCitationsReport {
    /// Always [`MODE`].
    pub mode: String,
    /// Aggregated counts.
    pub summary: VerifyCitationsSummary,
    /// Per-claim results in input order.
    pub results: Vec<CitationResult>,
    /// One entry per commit that was searched for symbols or snippets outside
    /// the cited files, ordered by commit id; omitted when no search ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub searches: Vec<RepoSearch>,
    /// Process exit code implied by this report (`0` all valid, `1` some
    /// failed).
    pub exit_code: i32,
}

impl VerifyCitationsReport {
    /// Whether every citation was valid.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.exit_code == 0
    }
}

pub(super) struct ValidatedClaim {
    pub(super) index: usize,
    pub(super) claim: CitationClaim,
    pub(super) rev: String,
    pub(super) commit: String,
}

pub(super) enum ClaimEntry {
    Valid(ValidatedClaim),
    Invalid(CitationResult),
}
pub(super) struct ClaimVerification {
    pub(super) result: CitationResult,
    pub(super) pending_symbols: Vec<usize>,
}
