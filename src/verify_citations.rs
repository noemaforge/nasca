//! Read-only verification of a list of citations against git commits
//! (issues #165, #167–#169, #172–#174).
//!
//! `nasca verify-citations claims.json [--rev REF] [--max-span N]
//! [--ignore-indent] [--per-claim-errors] [--relocate-across-files]
//! [--from REV] [--relocation-limit N] [--max-file-bytes N]` checks repository confinement, line
//! range, and span cap for every claim, plus normalized snippet equality
//! and/or in-span identifier presence as requested. It reads file content from
//! the git object database at the requested commit, never from the working
//! tree, and never opens or creates `.nasca/` or any workspace database. An
//! empty claims array is rejected as bad input, and an explicitly supplied
//! `--rev` is validated up front even when every claim overrides it.
//! `--per-claim-errors` turns malformed claims into per-claim `invalidClaim`
//! results with zero-based `index` values; `--relocate-across-files` adds
//! cross-file snippet relocation candidates (rename hints from `--from`, then
//! one batch tree scan shared with unresolved symbols).
//!
//! # Input
//!
//! The claims file is a JSON array of objects:
//!
//! ```json
//! [
//!   {
//!     "id": "claim-1",
//!     "file": "src/users.rs",
//!     "start_line": 42,
//!     "end_line": 44,
//!     "snippet": "...",
//!     "symbols": ["optional_identifier"],
//!     "rev": "optional commit/ref overriding --rev"
//!   }
//! ]
//! ```
//!
//! At least one of `snippet` and `symbols` is required. When both are present,
//! both are validated. `symbols` must be a non-empty array of non-empty plain
//! identifiers (alphanumeric characters or `_`, with at least one letter or
//! `_`); every one must occur in the cited span outside comments and strings.
//! Per-symbol results distinguish in-span, nearest same-file, deterministic
//! other-file, and absent outcomes. The other-file fallback collects all
//! unresolved symbols for each resolved commit into one path-sorted scan of
//! regular blobs up to a per-blob size cap (`--max-file-bytes`), skips binary
//! blobs, reads through a persistent `git cat-file --batch` child, and keeps
//! only a bounded cache of lexed file text. A search that skipped files says so
//! (issue #177): `searches` lists them per commit, and an `absent` symbol or a
//! snippet whose own search skipped files carries `search_skipped`.
//!
//! `--rev` is an optional default revision. Each claim must have an effective
//! revision: its own `rev` when present, otherwise `--rev`. `rev` must be a
//! string when present (explicit JSON `null` is bad input). A claim with
//! neither is bad input, and an explicitly supplied `--rev` is validated even
//! if every claim overrides it. `id` must be a non-empty string unique within
//! the file; it is opaque and echoed byte-for-byte unchanged in JSON results
//! (human output escapes control characters so ids cannot spoof lines). Input
//! order is preserved.
//!
//! # Git confinement
//!
//! Before reading git, each cited path is checked as a repo-relative git tree
//! path: absolute paths, backslashes, empty/`.`/`..` components, control
//! characters, and drive-prefixed paths are rejected as bad input. At the
//! resolved commit, `git --literal-pathspecs ls-tree -z --full-tree` resolves
//! the cited path relative to the workspace root and must find exactly that
//! path as a regular blob (`100644`/`100755`). The root is resolved once with
//! [`GitRepo::for_root`] (issue #153): when it is a tracked subdirectory of a
//! larger repository, cited paths are read under its prefix
//! (`commit:prefix/path`), repo-wide scans and rename maps are restricted to
//! that subtree, and reported paths are relative to the root again; a root
//! that the enclosing repository does not track is refused with
//! `repo_root_untracked` instead of reading that repository. Directories, symlinks
//! (`120000`), submodules/gitlinks (`160000`), and missing paths fail that
//! citation with `fileMissing`. Cited blob content is read by object id with
//! `git cat-file blob`; repo-wide scans use object ids through `git cat-file
//! --batch`. No user-supplied path is ever interpreted as a git option or
//! revision expression.
//!
//! # Rules and relocation
//!
//! There is no element kind or rule-5 anchor to check. Location/snippet
//! failures use the existing [`DropReason`] spellings: `fileMissing`,
//! `rangeInvalid`, `spanTooWide`, or `snippetMismatch`, derived through the
//! pure core gate ([`crate::core::citation::verify_element`]). A symbol claim
//! whose identifiers are not all in span fails with `symbolMismatch`.
//! `--max-span` defaults to the gate's 15-line difference and `0` disables the
//! cap; `--ignore-indent` opts into per-line leading-whitespace normalization.
//! Snippet normalization and relocation reuse
//! [`crate::io::citation_reader::verify_citation_content`] and
//! [`crate::io::citation_reader::relocate_citation_content`]. When a snippet
//! does not match at the cited lines (or the cited range is invalid) but
//! occurs at another matching range in the same file at that commit (including
//! the same `start_line` with a corrected `end_line` when only the cited end
//! was wrong), `relocation.candidates` lists the matching ranges nearest-first;
//! `ambiguous` is true when more than one candidate exists, and `suggested` is
//! present only for a unique candidate.
//!
//! A valid snippet citation proves only that the quoted code exists at the
//! commit. A symbol citation proves only that the named identifiers occur in
//! the span, not what the code does; an unrelated local with the same name can
//! pass. Neither proves that a claim made about the code is correct.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::core::citation::{DropReason, SourceKind, VerifyResult, verify_element};
use crate::core::claim_scan::{
    CitedFile, SearchAnswer, SkipCounts, SkipReason, may_hit, normalized_extension,
    over_size_limit, scan_skip, search_answer,
};
use crate::core::fragment::Citation;
use crate::io::citation_reader::{
    CitationFailure, MAX_SPAN_LINE_DIFF, anchor_language, anchor_text_for_span,
    citation_spans_in_normalized_lines, identifier_occurs_in_code, normalized_content_lines,
    normalized_snippet_lines, relocate_citation_content_with_options, snippet_exceeds_span_cap,
    verify_citation_content_with_options, verify_citation_location_with_options,
};
use crate::io::git_repo::{GitRepo, RootRefused};

/// Report mode tag emitted in JSON.
pub const MODE: &str = "verify_citations";

/// Default size limit of the repo-wide symbol and snippet searches
/// (`--max-file-bytes`). Larger blobs are skipped before `git cat-file` runs
/// when `ls-tree -l` supplied a size, and drained without allocation if a
/// batch response reports one.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Maximum skipped files listed per searched commit. The counts are complete.
pub const MAX_SKIPPED_FILES: usize = 50;

/// Maximum response header accepted from `git cat-file --batch`.
const MAX_BATCH_HEADER_BYTES: usize = 256;

/// Memory budget for the per-file lexed-text cache used by symbol checks.
const MAX_CODE_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Entry cap for the per-file lexed-text cache, in addition to the byte budget.
const MAX_CODE_CACHE_ENTRIES: usize = 4096;

/// Default maximum number of cross-file relocation candidates returned for one
/// claim. The total match count is still reported separately.
pub const DEFAULT_RELOCATION_CANDIDATE_LIMIT: usize = 20;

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

struct ValidatedClaim {
    index: usize,
    claim: CitationClaim,
    rev: String,
    commit: String,
}

enum ClaimEntry {
    Valid(ValidatedClaim),
    Invalid(CitationResult),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelocationFound {
    Rename,
    Search,
}

impl RelocationFound {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Search => "search",
        }
    }
}

struct PendingRelocation {
    result_index: usize,
    citation: Citation,
    snippet_lines: Vec<Vec<u8>>,
    max_span: u32,
    ignore_indent: bool,
    limit: usize,
    cross_candidates: Vec<RelocatedSpan>,
    cross_total: usize,
    found: Option<RelocationFound>,
    rename_target: Option<String>,
    /// Files the full search did not read for this snippet.
    skipped: SkipCounts,
}

impl PendingRelocation {
    fn new(
        result_index: usize,
        citation: Citation,
        max_span: u32,
        ignore_indent: bool,
        limit: usize,
    ) -> Self {
        let snippet_lines = normalized_snippet_lines(&citation.snippet);
        Self {
            result_index,
            citation,
            snippet_lines,
            max_span,
            ignore_indent,
            limit: limit.max(1),
            cross_candidates: Vec::new(),
            cross_total: 0,
            found: None,
            rename_target: None,
            skipped: SkipCounts::default(),
        }
    }

    fn find_spans(&self, file_lines: &[&[u8]]) -> Vec<(u32, u32)> {
        citation_spans_in_normalized_lines(
            file_lines,
            &self.snippet_lines,
            self.max_span,
            self.ignore_indent,
        )
    }

    fn push_matches(&mut self, file: &str, found: RelocationFound, spans: Vec<(u32, u32)>) {
        if spans.is_empty() {
            return;
        }
        if self.found.is_none() {
            self.found = Some(found);
        }
        self.cross_total = self.cross_total.saturating_add(spans.len());
        let found_by = found.as_str().to_owned();
        for (start_line, end_line) in spans {
            if self.cross_candidates.len() >= self.limit {
                break;
            }
            self.cross_candidates.push(RelocatedSpan {
                file: Some(file.to_owned()),
                start_line,
                end_line,
                found_by: Some(found_by.clone()),
            });
        }
    }
}

#[derive(Clone)]
enum BlobLookup {
    Blob(Arc<[u8]>),
    Missing(String),
}

struct TreeEntry {
    mode: String,
    kind: String,
    object: String,
    /// Blob size when `ls-tree -l` supplied it.
    size: Option<u64>,
    path: String,
}

#[derive(Default)]
struct GitCache {
    /// Full bytes for explicitly cited files only (bounded by the claims
    /// input). Repo-wide scans never insert their blobs here.
    blobs: BTreeMap<(String, String), BlobLookup>,
    trees: BTreeMap<String, Vec<TreeEntry>>,
    /// Comment-stripped, multiline-string-masked file text keyed by
    /// `(commit, path)`, bounded by entry count and bytes.
    code: BTreeMap<(String, String), Arc<str>>,
    code_bytes: usize,
    /// Cited files with a NUL byte. Their text may be in `code`, but a
    /// repo-wide search must skip them as it would without the claim that
    /// cites them.
    cited_binary: BTreeSet<(String, String)>,
}

impl GitCache {
    fn cache_code_text(&mut self, key: (String, String), text: Arc<str>) {
        if self.code.contains_key(&key)
            || self.code.len() >= MAX_CODE_CACHE_ENTRIES
            || self.code_bytes.saturating_add(text.len()) > MAX_CODE_CACHE_BYTES
        {
            return;
        }
        self.code_bytes += text.len();
        self.code.insert(key, text);
    }

    fn cited_code_text(&mut self, commit: &str, path: &str, content: &[u8]) -> Arc<str> {
        let key = (commit.to_owned(), path.to_owned());
        if let Some(text) = self.code.get(&key) {
            return Arc::clone(text);
        }
        if content.contains(&0) {
            self.cited_binary.insert(key.clone());
        }
        let text = Arc::<str>::from(lexed_code_text(Path::new(path), content));
        self.cache_code_text(key, Arc::clone(&text));
        text
    }
}

struct ClaimVerification {
    result: CitationResult,
    pending_symbols: Vec<usize>,
}

#[derive(Default)]
struct PendingRepoSymbol {
    /// Files already searched by the claims that requested this symbol.
    cited_files: BTreeSet<String>,
    /// `(result index, symbol index)` positions awaiting this repo scan.
    positions: Vec<(usize, usize)>,
}

impl PendingRepoSymbol {
    /// Whether the repository-wide scan may report this symbol in `entry`:
    /// a regular file other than the cited ones, eligible for the cited
    /// files' extensions ([`may_hit`], `ClaimScan.lean`).
    fn may_hit(&self, entry: &TreeEntry) -> bool {
        if !is_scannable_entry(entry) {
            return false;
        }
        let cited: Vec<CitedFile<&str>> = self
            .cited_files
            .iter()
            .map(|file| CitedFile {
                path: file.as_str(),
                extension: normalized_extension(file),
            })
            .collect();
        may_hit(
            &cited,
            &entry.path.as_str(),
            normalized_extension(&entry.path).as_deref(),
        )
    }
}

/// One persistent `git cat-file --batch` connection for all repo-wide scans.
/// Blob bytes are bounded by the response size and the scan limit; the child is
/// killed and reaped on every return path.
struct BatchBlobReader {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl BatchBlobReader {
    fn spawn(repo: &GitRepo) -> Result<Self, VerifyCitationsError> {
        let mut child = repo
            .command()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // A long-running child cannot have its stderr drained only after a
            // failed response without risking a full-pipe deadlock. Protocol
            // errors below carry the deterministic failure detail instead.
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| VerifyCitationsError::Git {
                operation: "cat-file",
                message: bound_git_message(format!("could not run git cat-file --batch: {err}")),
            })?;
        let stdin = child.stdin.take().expect("batch stdin was piped");
        let stdout = child.stdout.take().expect("batch stdout was piped");
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
        })
    }

    fn read_blob(
        &mut self,
        object: &str,
        max_bytes: u64,
    ) -> Result<Option<Vec<u8>>, VerifyCitationsError> {
        let stdin = self.stdin.as_mut().expect("batch stdin remains open");
        stdin
            .write_all(object.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .map_err(|err| batch_git_error(format!("could not request object {object}: {err}")))?;
        read_batch_blob(&mut self.stdout, object, max_bytes)
    }
}

impl Drop for BatchBlobReader {
    fn drop(&mut self) {
        // Closing stdin lets real git exit normally; kill also handles a broken
        // or malicious replacement. Always wait so no zombie survives a scan.
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn batch_git_error(message: String) -> VerifyCitationsError {
    VerifyCitationsError::Git {
        operation: "cat-file",
        message: bound_git_message(format!("git cat-file --batch: {message}")),
    }
}

/// Read one `--batch` response. Oversize payloads are drained into a sink so
/// the next response stays aligned without ever allocating the blob.
fn read_batch_blob(
    reader: &mut impl BufRead,
    object: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, VerifyCitationsError> {
    let header = read_batch_header(reader)?;
    let header = std::str::from_utf8(&header)
        .map_err(|_| batch_git_error("response header is not UTF-8".to_owned()))?;
    let mut fields = header.split_ascii_whitespace();
    let response_object = fields.next().unwrap_or_default();
    if response_object != object {
        return Err(batch_git_error(format!(
            "response object {response_object:?} does not match requested object {object:?}"
        )));
    }
    let kind = fields
        .next()
        .ok_or_else(|| batch_git_error("response header has no object type".to_owned()))?;
    if kind == "missing" {
        return Err(batch_git_error(format!("object {object} is missing")));
    }
    if kind != "blob" {
        return Err(batch_git_error(format!(
            "object {object} has unexpected type {kind:?}"
        )));
    }
    let size = fields
        .next()
        .ok_or_else(|| batch_git_error("response header has no blob size".to_owned()))?
        .parse::<u64>()
        .map_err(|_| batch_git_error("response header has an invalid blob size".to_owned()))?;
    if fields.next().is_some() {
        return Err(batch_git_error(
            "response header has unexpected fields".to_owned(),
        ));
    }

    if size > max_bytes {
        let copied = io::copy(&mut reader.by_ref().take(size), &mut io::sink())
            .map_err(|err| batch_git_error(format!("could not skip oversize blob: {err}")))?;
        if copied != size {
            return Err(batch_git_error(format!(
                "truncated oversize blob: expected {size} bytes, read {copied}"
            )));
        }
        read_batch_content_newline(reader)?;
        return Ok(None);
    }

    let size = usize::try_from(size)
        .map_err(|_| batch_git_error("blob size does not fit in memory".to_owned()))?;
    let mut content = vec![0; size];
    reader
        .read_exact(&mut content)
        .map_err(|err| batch_git_error(format!("truncated blob content: {err}")))?;
    read_batch_content_newline(reader)?;
    Ok(Some(content))
}

fn read_batch_content_newline(reader: &mut impl BufRead) -> Result<(), VerifyCitationsError> {
    let mut newline = [0];
    reader
        .read_exact(&mut newline)
        .map_err(|err| batch_git_error(format!("missing blob terminator: {err}")))?;
    if newline != *b"\n" {
        return Err(batch_git_error(format!(
            "invalid blob terminator byte {:?}",
            newline[0]
        )));
    }
    Ok(())
}

fn read_batch_header(reader: &mut impl BufRead) -> Result<Vec<u8>, VerifyCitationsError> {
    let mut header = Vec::new();
    loop {
        let (consumed, complete) = {
            let available = reader
                .fill_buf()
                .map_err(|err| batch_git_error(format!("could not read response: {err}")))?;
            if available.is_empty() {
                return Err(batch_git_error(
                    "unexpected end of output while reading response header".to_owned(),
                ));
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let consumed = newline.map_or(available.len(), |index| index + 1);
            if header.len().saturating_add(consumed) > MAX_BATCH_HEADER_BYTES {
                return Err(batch_git_error("response header is too long".to_owned()));
            }
            header.extend_from_slice(&available[..consumed]);
            (consumed, newline.is_some())
        };
        reader.consume(consumed);
        if complete {
            header.pop();
            return Ok(header);
        }
    }
}

/// Verify a JSON list of citations against commits in `repo_root`.
///
/// `Err` is returned for bad input (unreadable/malformed claims, invalid
/// claim shape, unsafe path, invalid/unresolvable revision) or git runtime
/// failures. Citation failures are returned in the report with exit code `1`.
pub fn run(
    repo_root: &Path,
    options: &VerifyCitationsOptions,
) -> Result<VerifyCitationsReport, VerifyCitationsError> {
    let repo = &GitRepo::for_root(repo_root).map_err(VerifyCitationsError::RepoRootUntracked)?;
    let bytes = fs::read(&options.claims).map_err(|source| VerifyCitationsError::ReadClaims {
        path: options.claims.clone(),
        source,
    })?;
    let mut resolved: BTreeMap<String, String> = BTreeMap::new();
    let (entries, from_commit) = if options.per_claim_errors {
        let raw_claims = parse_raw_claim_array(&bytes, &options.claims)?;
        if let Some(rev) = options.rev.as_deref() {
            let commit = resolve_commit(repo, rev)?;
            resolved.insert(rev.to_owned(), commit);
        }
        let from_commit = resolve_from(repo, options)?;
        let entries = build_per_claim_entries(repo, options, raw_claims, &mut resolved)?;
        (entries, from_commit)
    } else {
        let claims: Vec<CitationClaim> =
            serde_json::from_slice(&bytes).map_err(|err| VerifyCitationsError::ParseClaims {
                path: options.claims.clone(),
                message: err.to_string(),
            })?;
        if claims.is_empty() {
            return Err(VerifyCitationsError::ParseClaims {
                path: options.claims.clone(),
                message: "claims array must not be empty".to_owned(),
            });
        }
        if let Some(rev) = options.rev.as_deref() {
            let commit = resolve_commit(repo, rev)?;
            resolved.insert(rev.to_owned(), commit);
        }
        let from_commit = resolve_from(repo, options)?;
        let entries = build_strict_entries(repo, options, claims, &mut resolved)?;
        (entries, from_commit)
    };

    let mut results = Vec::with_capacity(entries.len());
    let mut cache = GitCache::default();
    let mut pending_symbols: BTreeMap<String, BTreeMap<String, PendingRepoSymbol>> =
        BTreeMap::new();
    let mut pending_relocations: BTreeMap<String, Vec<PendingRelocation>> = BTreeMap::new();

    // Check every cited file locally before starting any repo-wide scan. This
    // collects all unresolved symbols and cross-file relocations for a resolved
    // commit even when claims use different revisions that name the same commit.
    for entry in entries {
        let ValidatedClaim {
            index,
            claim,
            rev,
            commit,
        } = match entry {
            ClaimEntry::Invalid(result) => {
                results.push(result);
                continue;
            }
            ClaimEntry::Valid(validated) => validated,
        };
        let key = (commit.clone(), claim.file.clone());
        if !cache.blobs.contains_key(&key) {
            let lookup = lookup_blob(repo, &commit, &claim.file)?;
            cache.blobs.insert(key.clone(), lookup);
        }
        let lookup = cache
            .blobs
            .get(&key)
            .expect("blob lookup inserted above")
            .clone();
        let verification = match lookup {
            BlobLookup::Missing(detail) => {
                let reason = DropReason::FileMissing;
                ClaimVerification {
                    result: CitationResult {
                        id: Some(claim.id.clone()),
                        index: options.per_claim_errors.then_some(index),
                        rev: Some(rev.clone()),
                        commit: Some(commit.clone()),
                        file: Some(claim.file.clone()),
                        start_line: Some(claim.start_line),
                        end_line: Some(claim.end_line),
                        span_lines: span_lines(claim.start_line, claim.end_line),
                        valid: false,
                        reason: Some(reason.as_str().to_owned()),
                        detail: Some(detail),
                        relocation: None,
                        symbols: None,
                        matched_with: None,
                        search_skipped: None,
                        snippet_over_max_span: false,
                    },
                    pending_symbols: Vec::new(),
                }
            }
            BlobLookup::Blob(content) => verify_blob_claim(
                &claim,
                &rev,
                &commit,
                content.as_ref(),
                options,
                &mut cache,
                index,
            )?,
        };
        let result_index = results.len();
        for symbol_index in verification.pending_symbols {
            let symbol =
                claim.symbols.as_ref().expect("pending symbols exist")[symbol_index].clone();
            let pending = pending_symbols
                .entry(commit.clone())
                .or_default()
                .entry(symbol)
                .or_default();
            pending.cited_files.insert(claim.file.clone());
            pending.positions.push((result_index, symbol_index));
        }
        // The same file is searched for a moved snippet in any case, other
        // files only with `--relocate-across-files`.
        let wants_search = match verification.result.reason.as_deref() {
            Some("rangeInvalid" | "snippetMismatch") => true,
            Some("fileMissing") => options.relocate_across_files,
            _ => false,
        };
        let snippet = claim.snippet.as_deref().unwrap_or_default();
        let over_max_span = wants_search
            && snippet_exceeds_span_cap(&normalized_snippet_lines(snippet), options.max_span);
        let should_relocate =
            options.relocate_across_files && wants_search && !over_max_span && !snippet.is_empty();
        let mut result = verification.result;
        result.snippet_over_max_span = over_max_span;
        results.push(result);
        if should_relocate {
            let citation = Citation {
                file: claim.file.clone(),
                start_line: claim.start_line,
                end_line: claim.end_line,
                snippet: claim.snippet.clone().unwrap_or_default(),
            };
            pending_relocations
                .entry(commit.clone())
                .or_default()
                .push(PendingRelocation::new(
                    result_index,
                    citation,
                    options.max_span,
                    options.ignore_indent,
                    options.relocation_limit,
                ));
        }
    }

    let searches = resolve_pending_work(
        repo,
        options.max_file_bytes,
        from_commit.as_deref(),
        pending_symbols,
        pending_relocations,
        &mut results,
        &mut cache,
    )?;

    let mut summary = VerifyCitationsSummary::default();
    if options.per_claim_errors {
        summary.by_reason.invalid_claim = Some(0);
    }
    for result in &mut results {
        if result.valid
            && result.symbols.as_ref().is_some_and(|symbols| {
                symbols
                    .iter()
                    .any(|symbol| symbol.outcome != SymbolOutcome::InSpan)
            })
        {
            result.valid = false;
            result.reason = Some("symbolMismatch".to_owned());
            result.detail = result.symbols.as_ref().and_then(|symbols| {
                symbols
                    .iter()
                    .find(|symbol| symbol.outcome != SymbolOutcome::InSpan)
                    .map(|symbol| {
                        let location = match (&symbol.file, symbol.line) {
                            (Some(file), Some(line)) => format!(" at {file}:{line}"),
                            (None, Some(line)) => format!(" at line {line}"),
                            _ => String::new(),
                        };
                        let skipped = symbol
                            .search_skipped
                            .map(|skipped| format!(" ({})", describe_skipped(skipped)))
                            .unwrap_or_default();
                        format!(
                            "symbol {:?} is {}{location}{skipped}",
                            symbol.symbol, symbol.outcome
                        )
                    })
            });
        }
        summary.checked += 1;
        if result.valid {
            summary.valid += 1;
        } else {
            summary.failed += 1;
            match result.reason.as_deref() {
                Some("fileMissing") => summary.by_reason.file_missing += 1,
                Some("rangeInvalid") => summary.by_reason.range_invalid += 1,
                Some("spanTooWide") => summary.by_reason.span_too_wide += 1,
                Some("snippetMismatch") => summary.by_reason.snippet_mismatch += 1,
                Some("symbolMismatch") => summary.by_reason.symbol_mismatch += 1,
                Some("invalidClaim") => {
                    let count = summary.by_reason.invalid_claim.get_or_insert(0);
                    *count += 1;
                }
                _ => {}
            }
        }
        if let Some(relocation) = &result.relocation {
            summary.relocated += 1;
            if relocation.ambiguous {
                summary.ambiguous_relocations += 1;
            }
        }
    }

    let exit_code = i32::from(summary.failed > 0);
    Ok(VerifyCitationsReport {
        mode: MODE.to_owned(),
        summary,
        results,
        searches,
        exit_code,
    })
}

struct RawClaimElement {
    value: serde_json::Value,
    duplicate_field: Option<String>,
}

impl<'de> Deserialize<'de> for RawClaimElement {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct RawClaimVisitor;

        impl<'de> serde::de::Visitor<'de> for RawClaimVisitor {
            type Value = RawClaimElement;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON claim value")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Bool(value),
                    duplicate_field: None,
                })
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Number(value.into()),
                    duplicate_field: None,
                })
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Number(value.into()),
                    duplicate_field: None,
                })
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                let number = serde_json::Number::from_f64(value)
                    .ok_or_else(|| E::custom("invalid JSON number"))?;
                Ok(RawClaimElement {
                    value: serde_json::Value::Number(number),
                    duplicate_field: None,
                })
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::String(value.to_owned()),
                    duplicate_field: None,
                })
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::String(value),
                    duplicate_field: None,
                })
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Null,
                    duplicate_field: None,
                })
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Null,
                    duplicate_field: None,
                })
            }

            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                RawClaimElement::deserialize(deserializer)
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<serde_json::Value>()? {
                    values.push(value);
                }
                Ok(RawClaimElement {
                    value: serde_json::Value::Array(values),
                    duplicate_field: None,
                })
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut object = serde_json::Map::new();
                let mut duplicate_field = None;
                while let Some(key) = map.next_key::<String>()? {
                    let value = map.next_value::<serde_json::Value>()?;
                    if object.contains_key(&key) && duplicate_field.is_none() {
                        duplicate_field = Some(key.clone());
                    }
                    object.insert(key, value);
                }
                Ok(RawClaimElement {
                    value: serde_json::Value::Object(object),
                    duplicate_field,
                })
            }
        }

        deserializer.deserialize_any(RawClaimVisitor)
    }
}

fn parse_raw_claim_array(
    bytes: &[u8],
    path: &Path,
) -> Result<Vec<RawClaimElement>, VerifyCitationsError> {
    let claims: Vec<RawClaimElement> = match serde_json::from_slice(bytes) {
        Ok(claims) => claims,
        Err(err) => {
            let message = match serde_json::from_slice::<serde_json::Value>(bytes) {
                Ok(value) if !value.is_array() => format!(
                    "claims JSON must be an array, found {}",
                    json_value_type(&value)
                ),
                _ => err.to_string(),
            };
            return Err(VerifyCitationsError::ParseClaims {
                path: path.to_path_buf(),
                message,
            });
        }
    };
    if claims.is_empty() {
        return Err(VerifyCitationsError::ParseClaims {
            path: path.to_path_buf(),
            message: "claims array must not be empty".to_owned(),
        });
    }
    Ok(claims)
}

fn json_value_type(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

fn resolve_from(
    repo: &GitRepo,
    options: &VerifyCitationsOptions,
) -> Result<Option<String>, VerifyCitationsError> {
    if !options.relocate_across_files {
        return Ok(None);
    }
    match options.from.as_deref() {
        Some(rev) => resolve_commit(repo, rev).map(Some),
        None => Ok(None),
    }
}

fn build_strict_entries(
    repo: &GitRepo,
    options: &VerifyCitationsOptions,
    claims: Vec<CitationClaim>,
    resolved: &mut BTreeMap<String, String>,
) -> Result<Vec<ClaimEntry>, VerifyCitationsError> {
    let mut entries = Vec::with_capacity(claims.len());
    let mut seen_ids = BTreeSet::new();
    for (index, claim) in claims.into_iter().enumerate() {
        validate_claim(&claim, index)?;
        if !seen_ids.insert(claim.id.clone()) {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: Some(claim.id.clone()),
                detail: "duplicate claim id".to_owned(),
            });
        }
        let rev = match claim.rev.as_deref().or(options.rev.as_deref()) {
            Some(rev) => rev.to_owned(),
            None => {
                return Err(VerifyCitationsError::InvalidClaim {
                    index,
                    id: Some(claim.id.clone()),
                    detail: "no revision: set the claim's `rev` or pass --rev".to_owned(),
                });
            }
        };
        let commit = match resolved.get(&rev) {
            Some(commit) => commit.clone(),
            None => {
                let commit = resolve_commit(repo, &rev)?;
                resolved.insert(rev.clone(), commit.clone());
                commit
            }
        };
        entries.push(ClaimEntry::Valid(ValidatedClaim {
            index,
            claim,
            rev,
            commit,
        }));
    }
    Ok(entries)
}

fn build_per_claim_entries(
    repo: &GitRepo,
    options: &VerifyCitationsOptions,
    raw_claims: Vec<RawClaimElement>,
    resolved: &mut BTreeMap<String, String>,
) -> Result<Vec<ClaimEntry>, VerifyCitationsError> {
    let mut id_counts: BTreeMap<String, usize> = BTreeMap::new();
    for raw in &raw_claims {
        if let Some(id) = raw.value.get("id").and_then(serde_json::Value::as_str)
            && !id.is_empty()
        {
            *id_counts.entry(id.to_owned()).or_default() += 1;
        }
    }
    let mut entries = Vec::with_capacity(raw_claims.len());
    for (index, raw) in raw_claims.into_iter().enumerate() {
        if let Some(field) = raw.duplicate_field {
            let detail = format!("duplicate field `{field}`");
            entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                index, &raw.value, None, &detail, options,
            )));
            continue;
        }
        if let Some(id) = raw
            .value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            && id_counts.get(id).copied().unwrap_or(0) > 1
        {
            let detail = VerifyCitationsError::InvalidClaim {
                index,
                id: Some(id.to_owned()),
                detail: "duplicate claim id".to_owned(),
            }
            .to_string();
            entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                index, &raw.value, None, &detail, options,
            )));
            continue;
        }
        let claim = match serde_json::from_value::<CitationClaim>(raw.value.clone()) {
            Ok(claim) => claim,
            Err(err) => {
                let detail = err.to_string();
                entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                    index, &raw.value, None, &detail, options,
                )));
                continue;
            }
        };
        if let Err(err) = validate_claim(&claim, index) {
            let detail = err.to_string();
            entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                index,
                &raw.value,
                Some(&claim),
                &detail,
                options,
            )));
            continue;
        }
        let rev = match claim.rev.as_deref().or(options.rev.as_deref()) {
            Some(rev) => rev.to_owned(),
            None => {
                let detail = VerifyCitationsError::InvalidClaim {
                    index,
                    id: Some(claim.id.clone()),
                    detail: "no revision: set the claim's `rev` or pass --rev".to_owned(),
                }
                .to_string();
                entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                    index,
                    &raw.value,
                    Some(&claim),
                    &detail,
                    options,
                )));
                continue;
            }
        };
        let commit = match resolved.get(&rev) {
            Some(commit) => commit.clone(),
            None => match resolve_commit(repo, &rev) {
                Ok(commit) => {
                    resolved.insert(rev.clone(), commit.clone());
                    commit
                }
                Err(err @ VerifyCitationsError::InvalidGitRef { .. }) => {
                    let detail = err.to_string();
                    entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                        index,
                        &raw.value,
                        Some(&claim),
                        &detail,
                        options,
                    )));
                    continue;
                }
                Err(err) => return Err(err),
            },
        };
        entries.push(ClaimEntry::Valid(ValidatedClaim {
            index,
            claim,
            rev,
            commit,
        }));
    }
    Ok(entries)
}

fn invalid_result_from_raw(
    index: usize,
    raw: &serde_json::Value,
    claim: Option<&CitationClaim>,
    detail: &str,
    options: &VerifyCitationsOptions,
) -> CitationResult {
    let id = claim
        .map(|claim| claim.id.clone())
        .or_else(|| {
            raw.get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .filter(|id| !id.is_empty());
    let file = claim
        .map(|claim| claim.file.clone())
        .or_else(|| {
            raw.get("file")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .filter(|file| !file.is_empty());
    let rev_present = raw.get("rev").is_some();
    let raw_rev = claim.and_then(|claim| claim.rev.clone()).or_else(|| {
        raw.get("rev")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    });
    let rev = if rev_present || raw_rev.is_some() {
        raw_rev.filter(|rev| !rev.is_empty())
    } else {
        options.rev.clone().filter(|rev| !rev.is_empty())
    };
    let start_line = claim.map(|claim| claim.start_line).or_else(|| {
        raw.get("start_line")
            .and_then(serde_json::Value::as_u64)
            .and_then(|line| u32::try_from(line).ok())
    });
    let end_line = claim.map(|claim| claim.end_line).or_else(|| {
        raw.get("end_line")
            .and_then(serde_json::Value::as_u64)
            .and_then(|line| u32::try_from(line).ok())
    });
    let span_lines = match (start_line, end_line) {
        (Some(start), Some(end)) => span_lines(start, end),
        _ => 0,
    };
    CitationResult {
        id,
        index: Some(index),
        rev,
        commit: None,
        file,
        start_line,
        end_line,
        span_lines,
        valid: false,
        reason: Some("invalidClaim".to_owned()),
        detail: Some(detail.to_owned()),
        relocation: None,
        symbols: None,
        matched_with: None,
        search_skipped: None,
        snippet_over_max_span: false,
    }
}

fn verify_blob_claim(
    claim: &CitationClaim,
    rev: &str,
    commit: &str,
    content: &[u8],
    options: &VerifyCitationsOptions,
    cache: &mut GitCache,
    index: usize,
) -> Result<ClaimVerification, VerifyCitationsError> {
    let citation = Citation {
        file: claim.file.clone(),
        start_line: claim.start_line,
        end_line: claim.end_line,
        snippet: claim.snippet.clone().unwrap_or_default(),
    };
    let exact_check = if claim.snippet.is_some() {
        verify_citation_content_with_options(&citation, content, options.max_span, false)
    } else {
        verify_citation_location_with_options(&citation, content, options.max_span)
    };
    let check = if options.ignore_indent
        && matches!(
            exact_check.failure,
            Some(CitationFailure::SnippetMismatch { .. })
        ) {
        verify_citation_content_with_options(&citation, content, options.max_span, true)
    } else {
        exact_check.clone()
    };
    let matched_with = (options.ignore_indent
        && matches!(
            exact_check.failure,
            Some(CitationFailure::SnippetMismatch { .. })
        )
        && check.failure.is_none())
    .then(|| "ignore_indent".to_owned());
    let location_valid = check.facts.range_valid && check.facts.span_within_cap;
    let symbol_check = if location_valid {
        claim
            .symbols
            .as_ref()
            .map(|symbols| verify_symbols(claim, commit, content, symbols, cache))
    } else {
        None
    };
    let (symbols, pending_symbols) = symbol_check
        .map(|check| (Some(check.results), check.pending))
        .unwrap_or((None, Vec::new()));

    let mut result = CitationResult {
        id: Some(claim.id.clone()),
        index: options.per_claim_errors.then_some(index),
        rev: Some(rev.to_owned()),
        commit: Some(commit.to_owned()),
        file: Some(claim.file.clone()),
        start_line: Some(claim.start_line),
        end_line: Some(claim.end_line),
        span_lines: span_lines(claim.start_line, claim.end_line),
        valid: true,
        reason: None,
        detail: None,
        relocation: None,
        symbols,
        matched_with,
        search_skipped: None,
        snippet_over_max_span: false,
    };
    if let VerifyResult::Dropped(reason) = verify_element(SourceKind::LlmDraft, check.facts) {
        result.valid = false;
        result.reason = Some(reason.as_str().to_owned());
        result.detail = Some(if reason == DropReason::SpanTooWide {
            format!(
                "cited span {}..={} exceeds the configured cap (end_line - start_line = {} > {})",
                claim.start_line,
                claim.end_line,
                claim.end_line.saturating_sub(claim.start_line),
                options.max_span
            )
        } else {
            check
                .failure
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("citation failed: {}", reason.as_str()))
        });
        if claim.snippet.is_some()
            && matches!(
                reason,
                DropReason::RangeInvalid | DropReason::SnippetMismatch
            )
        {
            result.relocation =
                relocation_for(&citation, content, options.max_span, options.ignore_indent);
        }
    }
    Ok(ClaimVerification {
        result,
        pending_symbols,
    })
}

struct SymbolCheck {
    results: Vec<SymbolResult>,
    /// Indices into the claim's symbols that need the per-commit repo scan.
    pending: Vec<usize>,
}

fn verify_symbols(
    claim: &CitationClaim,
    commit: &str,
    content: &[u8],
    symbols: &[String],
    cache: &mut GitCache,
) -> SymbolCheck {
    let path = Path::new(&claim.file);
    let language = anchor_language(path);
    let code_text = cache.cited_code_text(commit, &claim.file, content);
    let code_lines: Vec<&str> = code_text.split('\n').collect();
    let mut results: Vec<Option<SymbolResult>> = Vec::with_capacity(symbols.len());
    let mut pending: Vec<usize> = Vec::new();
    for (index, symbol) in symbols.iter().enumerate() {
        let matching_lines: Vec<u32> = code_lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.contains(symbol.as_str()) && identifier_occurs_in_code(line, symbol, language)
            })
            .map(|(line_index, _)| u32::try_from(line_index + 1).unwrap_or(u32::MAX))
            .collect();
        if matching_lines
            .iter()
            .any(|line| *line >= claim.start_line && *line <= claim.end_line)
        {
            results.push(Some(SymbolResult {
                symbol: symbol.clone(),
                outcome: SymbolOutcome::InSpan,
                file: None,
                line: None,
                search_skipped: None,
            }));
            continue;
        }
        if let Some(line) = matching_lines.into_iter().min_by_key(|line| {
            (
                if *line < claim.start_line {
                    claim.start_line - *line
                } else {
                    line.saturating_sub(claim.end_line)
                },
                *line,
            )
        }) {
            results.push(Some(SymbolResult {
                symbol: symbol.clone(),
                outcome: SymbolOutcome::ElsewhereInFile,
                file: None,
                line: Some(line),
                search_skipped: None,
            }));
            continue;
        }
        results.push(Some(absent_symbol(symbol, None)));
        pending.push(index);
    }

    SymbolCheck {
        results: results
            .into_iter()
            .map(|result| result.expect("every symbol result is filled"))
            .collect(),
        pending,
    }
}

/// Search each commit once for every pending symbol and snippet, and report
/// what each search left out.
fn resolve_pending_work(
    repo: &GitRepo,
    max_file_bytes: u64,
    from_commit: Option<&str>,
    mut pending_symbols: BTreeMap<String, BTreeMap<String, PendingRepoSymbol>>,
    mut pending_relocations: BTreeMap<String, Vec<PendingRelocation>>,
    results: &mut [CitationResult],
    cache: &mut GitCache,
) -> Result<Vec<RepoSearch>, VerifyCitationsError> {
    let mut searches = Vec::new();
    if pending_symbols.is_empty() && pending_relocations.is_empty() {
        return Ok(searches);
    }
    let mut commits: BTreeSet<String> = BTreeSet::new();
    commits.extend(pending_symbols.keys().cloned());
    commits.extend(pending_relocations.keys().cloned());
    let expected_updates: usize = pending_symbols
        .values()
        .flat_map(|symbols| symbols.values())
        .map(|pending| pending.positions.len())
        .sum();
    let mut overwritten_positions = 0usize;
    let mut batch = BatchBlobReader::spawn(repo)?;
    for commit in commits {
        let symbols = pending_symbols.remove(&commit).unwrap_or_default();
        let mut relocations = pending_relocations.remove(&commit).unwrap_or_default();
        if symbols.is_empty() && relocations.is_empty() {
            continue;
        }
        if !cache.trees.contains_key(&commit) {
            cache
                .trees
                .insert(commit.clone(), list_tree(repo, &commit)?);
        }
        let rename_map = if relocations.is_empty() {
            BTreeMap::new()
        } else if let Some(from) = from_commit {
            rename_map_between(repo, from, &commit)?
        } else {
            BTreeMap::new()
        };
        if !rename_map.is_empty() {
            for relocation in &mut relocations {
                relocation.rename_target = rename_map.get(&relocation.citation.file).cloned();
            }
        }

        let GitCache {
            trees,
            code,
            code_bytes,
            cited_binary,
            ..
        } = cache;
        let tree = trees.get(&commit).expect("tree inserted above");
        let entries_by_path: BTreeMap<&str, &TreeEntry> = tree
            .iter()
            .filter(|entry| is_scannable_entry(entry))
            .map(|entry| (entry.path.as_str(), entry))
            .collect();
        // Renames first: search the file git says each cited path became.
        // Group by target so only one target's normalized content is live at a
        // time instead of retaining an unbounded per-commit content cache.
        let mut rename_groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (index, relocation) in relocations.iter().enumerate() {
            if let Some(target) = &relocation.rename_target
                && target != &relocation.citation.file
            {
                rename_groups.entry(target.clone()).or_default().push(index);
            }
        }
        for (target, indices) in rename_groups {
            let Some(entry) = entries_by_path.get(target.as_str()).copied() else {
                continue;
            };
            // A skipped target is not a match, so the full search below runs
            // and counts it.
            let ScanContent::Read(content) = read_scan_content(&mut batch, entry, max_file_bytes)?
            else {
                continue;
            };
            let file_lines = normalized_content_lines(&content);
            for index in indices {
                let relocation = &mut relocations[index];
                let spans = relocation.find_spans(&file_lines);
                relocation.push_matches(&target, RelocationFound::Rename, spans);
            }
        }

        let mut found_symbols: BTreeMap<String, (String, u32)> = BTreeMap::new();
        let mut remaining_symbols: BTreeSet<String> = symbols.keys().cloned().collect();
        let mut symbol_skips: BTreeMap<String, SkipCounts> = BTreeMap::new();
        let mut skipped_files: Vec<SkippedFile> = Vec::new();
        let needs_scan = relocations
            .iter()
            .any(|relocation| relocation.found != Some(RelocationFound::Rename))
            || !remaining_symbols.is_empty();
        if needs_scan {
            for entry in tree.iter().filter(|entry| is_scannable_entry(entry)) {
                let needs_snippet = relocations.iter().any(|relocation| {
                    relocation.found != Some(RelocationFound::Rename)
                        && relocation.citation.file != entry.path
                });
                let symbol_candidates: Vec<&str> = symbols
                    .iter()
                    .filter_map(|(symbol, pending)| {
                        (remaining_symbols.contains(symbol) && pending.may_hit(entry))
                            .then_some(symbol.as_str())
                    })
                    .collect();
                let needs_symbol = !symbol_candidates.is_empty();
                if !needs_snippet && !needs_symbol {
                    continue;
                }
                // Skipping is decided before the cache is used: a file that
                // another claim cites was read in full, and must not make
                // this search depend on that claim.
                let key = (commit.clone(), entry.path.clone());
                let mut skip = entry
                    .size
                    .and_then(|size| scan_skip(max_file_bytes, size, cited_binary.contains(&key)));
                let cached_code = (needs_symbol && skip.is_none() && entry.size.is_some())
                    .then(|| code.get(&key).cloned())
                    .flatten();
                let mut content_arc: Option<Arc<[u8]>> = None;
                if skip.is_none() && (needs_snippet || cached_code.is_none()) {
                    match read_scan_content(&mut batch, entry, max_file_bytes)? {
                        ScanContent::Read(content) => content_arc = Some(content),
                        ScanContent::Skipped(reason) => skip = Some(reason),
                    }
                }
                if let Some(reason) = skip {
                    for symbol in symbol_candidates {
                        symbol_skips
                            .entry(symbol.to_owned())
                            .or_default()
                            .add(reason);
                    }
                    for relocation in &mut relocations {
                        if relocation.found != Some(RelocationFound::Rename)
                            && relocation.citation.file != entry.path
                        {
                            relocation.skipped.add(reason);
                        }
                    }
                    skipped_files.push(SkippedFile {
                        file: entry.path.clone(),
                        reason,
                        bytes: entry.size,
                    });
                    continue;
                }
                if needs_snippet && let Some(content) = content_arc.as_ref() {
                    let file_lines = normalized_content_lines(content);
                    for relocation in &mut relocations {
                        if relocation.found == Some(RelocationFound::Rename)
                            || relocation.citation.file == entry.path
                        {
                            continue;
                        }
                        let spans = relocation.find_spans(&file_lines);
                        relocation.push_matches(&entry.path, RelocationFound::Search, spans);
                    }
                }
                if needs_symbol {
                    let text: Option<Arc<str>> = if let Some(cached) = cached_code {
                        Some(cached)
                    } else if let Some(content) = content_arc.as_ref() {
                        let text =
                            Arc::<str>::from(lexed_code_text(Path::new(&entry.path), content));
                        if code.len() < MAX_CODE_CACHE_ENTRIES
                            && code_bytes.saturating_add(text.len()) <= MAX_CODE_CACHE_BYTES
                        {
                            *code_bytes += text.len();
                            code.insert(key, Arc::clone(&text));
                        }
                        Some(text)
                    } else {
                        None
                    };
                    if let Some(text) = text {
                        let language = anchor_language(Path::new(&entry.path));
                        for symbol in symbol_candidates {
                            if let Some(line) =
                                first_identifier_line_in_code(&text, language, symbol)
                                && remaining_symbols.remove(symbol)
                            {
                                found_symbols.insert(symbol.to_owned(), (entry.path.clone(), line));
                            }
                        }
                    }
                }
            }
        }

        if needs_scan {
            let skipped = skipped_files.iter().map(|file| file.reason).collect();
            let skipped_files_truncated = skipped_files.len() > MAX_SKIPPED_FILES;
            skipped_files.truncate(MAX_SKIPPED_FILES);
            searches.push(RepoSearch {
                commit: commit.clone(),
                max_file_bytes,
                skipped,
                skipped_files,
                skipped_files_truncated,
            });
        }

        for (symbol, pending) in &symbols {
            let answer = search_answer(
                found_symbols.get(symbol),
                symbol_skips.get(symbol).copied().unwrap_or_default(),
            );
            for (result_index, symbol_index) in &pending.positions {
                let result = results[*result_index]
                    .symbols
                    .as_mut()
                    .expect("pending result has symbols")
                    .get_mut(*symbol_index)
                    .expect("pending symbol index is valid");
                *result = match &answer {
                    SearchAnswer::Found((file, line)) => SymbolResult {
                        symbol: symbol.clone(),
                        outcome: SymbolOutcome::ElsewhereInRepo,
                        file: Some(file.clone()),
                        line: Some(*line),
                        search_skipped: None,
                    },
                    SearchAnswer::Absent => absent_symbol(symbol, None),
                    SearchAnswer::Incomplete(skipped) => absent_symbol(symbol, Some(*skipped)),
                };
                overwritten_positions += 1;
            }
        }
        for relocation in relocations {
            apply_pending_relocation(results, relocation);
        }
    }
    debug_assert_eq!(
        overwritten_positions, expected_updates,
        "every pending symbol placeholder must be resolved"
    );
    Ok(searches)
}

/// One sentence part saying that a search was incomplete, and why.
pub(crate) fn describe_skipped(skipped: SkipCounts) -> String {
    format!(
        "search incomplete: skipped {} too large and {} binary",
        skipped.too_large, skipped.binary
    )
}

fn is_scannable_entry(entry: &TreeEntry) -> bool {
    entry.kind == "blob" && matches!(entry.mode.as_str(), "100644" | "100755")
}

fn absent_symbol(symbol: &str, search_skipped: Option<SkipCounts>) -> SymbolResult {
    SymbolResult {
        symbol: symbol.to_owned(),
        outcome: SymbolOutcome::Absent,
        file: None,
        line: None,
        search_skipped,
    }
}

/// A file as the repo-wide search sees it.
enum ScanContent {
    Read(Arc<[u8]>),
    Skipped(SkipReason),
}

/// Read one file for a repo-wide search, or say why it is skipped
/// ([`scan_skip`]).
fn read_scan_content(
    batch: &mut BatchBlobReader,
    entry: &TreeEntry,
    limit: u64,
) -> Result<ScanContent, VerifyCitationsError> {
    if entry.size.is_some_and(|size| over_size_limit(limit, size)) {
        return Ok(ScanContent::Skipped(SkipReason::TooLarge));
    }
    let max_bytes = if limit == 0 { u64::MAX } else { limit };
    let Some(content) = batch.read_blob(&entry.object, max_bytes)? else {
        return Ok(ScanContent::Skipped(SkipReason::TooLarge));
    };
    let size = u64::try_from(content.len()).unwrap_or(u64::MAX);
    Ok(match scan_skip(limit, size, content.contains(&0)) {
        Some(reason) => ScanContent::Skipped(reason),
        None => ScanContent::Read(Arc::from(content)),
    })
}

fn apply_pending_relocation(results: &mut [CitationResult], relocation: PendingRelocation) {
    if relocation.skipped.total() > 0 {
        results[relocation.result_index].search_skipped = Some(relocation.skipped);
    }
    if relocation.cross_candidates.is_empty() {
        if let Some(existing) = results[relocation.result_index].relocation.as_mut() {
            existing.total = Some(existing.candidates.len());
        }
        return;
    }
    let result = &mut results[relocation.result_index];
    let mut candidates = result
        .relocation
        .take()
        .map(|existing| existing.candidates)
        .unwrap_or_default();
    let same_file_count = candidates.len();
    let total = same_file_count.saturating_add(relocation.cross_total);
    candidates.extend(relocation.cross_candidates);
    let ambiguous = total > 1;
    let suggested = if total == 1 {
        candidates.first().cloned().filter(|candidate| {
            candidate.found_by.as_deref() == Some(RelocationFound::Rename.as_str())
                || candidate.file.is_none()
        })
    } else {
        None
    };
    result.relocation = Some(CitationRelocation {
        candidates,
        ambiguous,
        suggested,
        total: Some(total),
    });
}

fn rename_map_between(
    repo: &GitRepo,
    from: &str,
    target: &str,
) -> Result<BTreeMap<String, String>, VerifyCitationsError> {
    if from == target {
        return Ok(BTreeMap::new());
    }
    let ancestry = repo
        .command()
        .args(["merge-base", "--is-ancestor", from, target])
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "merge-base",
            message: bound_git_message(format!("could not run git: {err}")),
        })?;
    if !ancestry.status.success() {
        return match ancestry.status.code() {
            Some(1) => Ok(BTreeMap::new()),
            _ => Err(VerifyCitationsError::Git {
                operation: "merge-base",
                message: bound_git_message(format!(
                    "git exited with {}: {}",
                    ancestry.status,
                    String::from_utf8_lossy(&ancestry.stderr).trim()
                )),
            }),
        };
    }
    let output = repo
        .command()
        .args([
            "--literal-pathspecs",
            "diff",
            "--find-renames",
            "--name-status",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            from,
            target,
        ])
        .args(repo.pathspec())
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "diff",
            message: bound_git_message(format!("could not run git: {err}")),
        })?;
    if !output.status.success() {
        return Err(VerifyCitationsError::Git {
            operation: "diff",
            message: bound_git_message(format!(
                "git exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        });
    }
    // Both sides lie under the prefix (the pathspec restricts the diff);
    // translate them to root-relative paths.
    Ok(parse_rename_status(&output.stdout)?
        .into_iter()
        .filter_map(|(old, new)| Some((repo.to_root_path(&old)?, repo.to_root_path(&new)?)))
        .collect())
}

fn malformed_rename_status(detail: impl Into<String>) -> VerifyCitationsError {
    VerifyCitationsError::Git {
        operation: "diff",
        message: bound_git_message(format!("malformed rename status output: {}", detail.into())),
    }
}

fn parse_rename_status(stdout: &[u8]) -> Result<BTreeMap<String, String>, VerifyCitationsError> {
    let mut renames = BTreeMap::new();
    if stdout.is_empty() {
        return Ok(renames);
    }
    let mut fields: Vec<&[u8]> = stdout.split(|byte| *byte == 0).collect();
    if !fields.last().is_some_and(|last| last.is_empty()) {
        return Err(malformed_rename_status("missing NUL terminator"));
    }
    fields.pop();
    let mut fields = fields.into_iter();
    while let Some(status_bytes) = fields.next() {
        if status_bytes.is_empty() {
            return Err(malformed_rename_status("empty status record"));
        }
        let status = std::str::from_utf8(status_bytes)
            .map_err(|_| malformed_rename_status("status is not UTF-8"))?;
        let kind = status
            .chars()
            .next()
            .ok_or_else(|| malformed_rename_status("empty status"))?;
        match kind {
            'A' | 'D' | 'M' | 'T' => {
                if status.len() != 1 {
                    return Err(malformed_rename_status(format!(
                        "unexpected status {status:?}"
                    )));
                }
                let path = fields
                    .next()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| malformed_rename_status(format!("truncated {status} record")))?;
                let _ = path;
            }
            'R' | 'C' => {
                if !status[1..].chars().all(|ch| ch.is_ascii_digit()) {
                    return Err(malformed_rename_status(format!(
                        "unexpected status {status:?}"
                    )));
                }
                let old = fields
                    .next()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| malformed_rename_status(format!("truncated {status} record")))?;
                let new = fields
                    .next()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| malformed_rename_status(format!("truncated {status} record")))?;
                if kind == 'R' {
                    renames.insert(
                        String::from_utf8_lossy(old).into_owned(),
                        String::from_utf8_lossy(new).into_owned(),
                    );
                }
            }
            _ => {
                return Err(malformed_rename_status(format!(
                    "unknown status {status:?}"
                )));
            }
        }
    }
    Ok(renames)
}

fn lexed_code_text(path: &Path, content: &[u8]) -> String {
    let full_text = String::from_utf8_lossy(content);
    let total_lines = source_line_count(content);
    anchor_text_for_span(path, &full_text, 1, total_lines)
}

fn first_identifier_line_in_code(
    code_text: &str,
    language: crate::io::citation_reader::AnchorLanguage,
    symbol: &str,
) -> Option<u32> {
    code_text
        .split('\n')
        .enumerate()
        .find(|(_, line)| {
            line.contains(symbol) && identifier_occurs_in_code(line, symbol, language)
        })
        .map(|(index, _)| u32::try_from(index + 1).unwrap_or(u32::MAX))
}

fn source_line_count(content: &[u8]) -> u32 {
    if content.is_empty() {
        return 0;
    }
    let count =
        content.split(|byte| *byte == b'\n').count() - usize::from(content.ends_with(b"\n"));
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn span_lines(start: u32, end: u32) -> u64 {
    if end >= start {
        u64::from(end) - u64::from(start) + 1
    } else {
        0
    }
}

pub(crate) fn validate_claim(
    claim: &CitationClaim,
    index: usize,
) -> Result<(), VerifyCitationsError> {
    if claim.id.is_empty() {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: None,
            detail: "id must not be empty".to_owned(),
        });
    }
    if claim.file.trim().is_empty() {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: Some(claim.id.clone()),
            detail: "file must not be empty".to_owned(),
        });
    }
    if claim.snippet.is_none() && claim.symbols.is_none() {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: Some(claim.id.clone()),
            detail: "claim must contain at least one of `snippet` or `symbols`".to_owned(),
        });
    }
    if claim.snippet.as_ref().is_some_and(String::is_empty) {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: Some(claim.id.clone()),
            detail: "snippet must not be empty".to_owned(),
        });
    }
    if let Some(symbols) = &claim.symbols {
        if symbols.is_empty() {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: Some(claim.id.clone()),
                detail: "symbols must not be empty".to_owned(),
            });
        }
        for symbol in symbols {
            if !is_valid_symbol(symbol) {
                return Err(VerifyCitationsError::InvalidClaim {
                    index,
                    id: Some(claim.id.clone()),
                    detail: format!(
                        "symbol {symbol:?} must be a non-empty identifier containing only alphanumeric characters or '_', with at least one letter or '_'"
                    ),
                });
            }
        }
    }
    validate_claim_path(&claim.file).map_err(|detail| VerifyCitationsError::InvalidPath {
        index,
        id: claim.id.clone(),
        file: claim.file.clone(),
        detail,
    })
}

fn is_valid_symbol(symbol: &str) -> bool {
    !symbol.is_empty()
        && symbol.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
        && symbol.chars().any(|ch| ch.is_alphabetic() || ch == '_')
}

/// Validate a citation path against git tree semantics.
pub(crate) fn validate_claim_path(file: &str) -> Result<(), String> {
    if file.trim().is_empty() {
        return Err("path is empty".to_owned());
    }
    if file.starts_with('/') || Path::new(file).is_absolute() {
        return Err("path must be relative to the repository root".to_owned());
    }
    let bytes = file.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("path must be relative to the repository root".to_owned());
    }
    if file.contains('\\') {
        return Err("path must use '/' separators".to_owned());
    }
    if file.chars().any(char::is_control) {
        return Err("path must not contain control characters".to_owned());
    }
    for component in file.split('/') {
        match component {
            "" => return Err("path must not contain empty components".to_owned()),
            "." => return Err("path must not contain `.` components".to_owned()),
            ".." => return Err("path must not contain `..`".to_owned()),
            _ => {}
        }
    }
    Ok(())
}

/// Validate a git reference spelling without invoking git.
pub(crate) fn validate_git_ref_syntax(reference: &str) -> Result<(), VerifyCitationsError> {
    if reference.trim().is_empty() {
        return Err(VerifyCitationsError::InvalidGitRef {
            reference: reference.to_owned(),
            detail: "empty git reference".to_owned(),
        });
    }
    if reference.starts_with('-')
        || reference
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(VerifyCitationsError::InvalidGitRef {
            reference: reference.to_owned(),
            detail:
                "git reference must not start with '-' or contain whitespace/control characters"
                    .to_owned(),
        });
    }
    Ok(())
}

/// Resolve `reference` to a commit the root may be read at
/// ([`GitRepo::admit_revision`]).
pub(crate) fn resolve_commit(
    repo: &GitRepo,
    reference: &str,
) -> Result<String, VerifyCitationsError> {
    let commit = resolve_commit_id(repo, reference)?;
    // An unindexed root is read only at revisions that contain it
    // (`RepoScope.lean`, `unindexed_reads_only_revisions_with_root`).
    repo.admit_revision(&commit)
        .map_err(VerifyCitationsError::RepoRootUntracked)?;
    Ok(commit)
}

/// Resolve `reference` to a commit id without admitting a read of the root
/// at it: for revisions that are only compared (a claim's `rev` against
/// base `A`) or read as one side of a diff ([`GitRepo::admit_diff`]).
pub(crate) fn resolve_commit_id(
    repo: &GitRepo,
    reference: &str,
) -> Result<String, VerifyCitationsError> {
    validate_git_ref_syntax(reference)?;
    let output = repo
        .command()
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{reference}^{{commit}}"),
        ])
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "rev-parse",
            message: bound_git_message(format!("could not run git: {err}")),
        })?;
    if !output.status.success() {
        return Err(VerifyCitationsError::InvalidGitRef {
            reference: reference.to_owned(),
            detail: format!("{reference} does not name a commit"),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn lookup_blob(
    repo: &GitRepo,
    commit: &str,
    path: &str,
) -> Result<BlobLookup, VerifyCitationsError> {
    let git_path = repo.to_git_path(path);
    let output = repo
        .command()
        .args([
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            "--full-tree",
            commit,
            "--",
            &git_path,
        ])
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "ls-tree",
            message: bound_git_message(err.to_string()),
        })?;
    if !output.status.success() {
        return Err(VerifyCitationsError::Git {
            operation: "ls-tree",
            message: bound_git_message(format!(
                "git exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        });
    }
    let entries = parse_ls_tree(&output.stdout);
    let Some(entry) = entries.iter().find(|entry| entry.path == git_path) else {
        return Ok(BlobLookup::Missing(missing_file_detail(commit)));
    };
    match not_regular_detail(entry, commit) {
        None => {
            read_blob_object(repo, &entry.object).map(|bytes| BlobLookup::Blob(Arc::from(bytes)))
        }
        Some(detail) => Ok(BlobLookup::Missing(detail)),
    }
}

/// Why a tree entry is not a regular file that can be cited, or `None`.
fn not_regular_detail(entry: &TreeEntry, commit: &str) -> Option<String> {
    let what = match (entry.mode.as_str(), entry.kind.as_str()) {
        ("100644" | "100755", "blob") => return None,
        ("120000", _) => "a symbolic link",
        (_, "commit") => "a submodule",
        (_, "tree") => "a directory",
        _ => "not a regular file blob",
    };
    Some(format!(
        "cited path is {what} at commit {}",
        short_commit(commit)
    ))
}

/// The line count of each of `files` at `commit`, or why there is no regular
/// file there. One tree listing and one `git cat-file --batch` process serve
/// all files, and one blob is held at a time.
pub(crate) fn line_counts_at(
    repo: &GitRepo,
    commit: &str,
    files: &BTreeSet<&str>,
) -> Result<BTreeMap<String, Result<u32, String>>, VerifyCitationsError> {
    let mut counts = BTreeMap::new();
    if files.is_empty() {
        return Ok(counts);
    }
    let tree = list_tree(repo, commit)?;
    let mut batch = BatchBlobReader::spawn(repo)?;
    for file in files {
        let entry = tree
            .binary_search_by(|entry| entry.path.as_str().cmp(file))
            .ok()
            .map(|index| &tree[index]);
        let lines = match entry {
            Some(entry) => match not_regular_detail(entry, commit) {
                Some(detail) => Err(detail),
                None => {
                    let content = batch
                        .read_blob(&entry.object, u64::MAX)
                        .map_err(|err| match err {
                            VerifyCitationsError::Git { operation, message } => {
                                VerifyCitationsError::Git {
                                    operation,
                                    message: bound_git_message(format!(
                                        "cited file {file:?} at commit {}: {message}",
                                        short_commit(commit)
                                    )),
                                }
                            }
                            other => other,
                        })?
                        .expect("no blob is above the largest limit");
                    Ok(source_line_count(&content))
                }
            },
            None => {
                let prefix = format!("{file}/");
                let below = tree.partition_point(|entry| entry.path.as_str() < prefix.as_str());
                let is_directory = tree
                    .get(below)
                    .is_some_and(|entry| entry.path.starts_with(&prefix));
                Err(if is_directory {
                    format!(
                        "cited path is a directory at commit {}",
                        short_commit(commit)
                    )
                } else {
                    missing_file_detail(commit)
                })
            }
        };
        counts.insert((*file).to_owned(), lines);
    }
    Ok(counts)
}

fn missing_file_detail(commit: &str) -> String {
    format!(
        "cited file does not exist at commit {}",
        short_commit(commit)
    )
}

/// Every entry of `commit`'s tree under the workspace root, with paths
/// relative to the root (issue #153: a tracked-subdirectory root never
/// scans, or reports, paths outside its prefix).
fn list_tree(repo: &GitRepo, commit: &str) -> Result<Vec<TreeEntry>, VerifyCitationsError> {
    let output = repo
        .command()
        .args([
            "--literal-pathspecs",
            "ls-tree",
            "-r",
            "-l",
            "-z",
            "--full-tree",
            commit,
        ])
        .args(repo.pathspec())
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "ls-tree",
            message: bound_git_message(err.to_string()),
        })?;
    if !output.status.success() {
        return Err(VerifyCitationsError::Git {
            operation: "ls-tree",
            message: bound_git_message(format!(
                "git exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        });
    }
    let mut entries: Vec<TreeEntry> = parse_ls_tree(&output.stdout)
        .into_iter()
        .filter_map(|mut entry| {
            let path = repo.scope_paths([entry.path.as_str()]).pop()?;
            entry.path = path;
            Some(entry)
        })
        .collect();
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

fn read_blob_object(repo: &GitRepo, object: &str) -> Result<Vec<u8>, VerifyCitationsError> {
    let blob = repo
        .command()
        .args(["cat-file", "blob", object])
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "cat-file",
            message: bound_git_message(err.to_string()),
        })?;
    if !blob.status.success() {
        return Err(VerifyCitationsError::Git {
            operation: "cat-file",
            message: bound_git_message(format!(
                "git exited with {}: {}",
                blob.status,
                String::from_utf8_lossy(&blob.stderr).trim()
            )),
        });
    }
    Ok(blob.stdout)
}

fn parse_ls_tree(stdout: &[u8]) -> Vec<TreeEntry> {
    stdout
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .filter_map(|record| {
            let tab = record.iter().position(|byte| *byte == b'\t')?;
            let header = std::str::from_utf8(&record[..tab]).ok()?;
            let path = String::from_utf8_lossy(&record[tab + 1..]).into_owned();
            let mut parts = header.split_whitespace();
            let mode = parts.next()?.to_owned();
            let kind = parts.next()?.to_owned();
            let object = parts.next()?.to_owned();
            let size = match parts.next() {
                Some(raw) => {
                    if parts.next().is_some() {
                        return None;
                    }
                    raw.parse::<u64>().ok()
                }
                None => None,
            };
            Some(TreeEntry {
                mode,
                kind,
                object,
                size,
                path,
            })
        })
        .collect()
}

fn relocation_for(
    citation: &Citation,
    content: &[u8],
    max_span: u32,
    ignore_indent: bool,
) -> Option<CitationRelocation> {
    let candidates: Vec<RelocatedSpan> =
        relocate_citation_content_with_options(citation, content, max_span, ignore_indent)
            .into_iter()
            .map(|candidate| RelocatedSpan {
                file: None,
                start_line: candidate.start_line,
                end_line: candidate.end_line,
                found_by: None,
            })
            .collect();
    if candidates.is_empty() {
        return None;
    }
    let ambiguous = candidates.len() > 1;
    let suggested = if ambiguous {
        None
    } else {
        candidates.first().cloned()
    };
    Some(CitationRelocation {
        candidates,
        ambiguous,
        suggested,
        total: None,
    })
}

pub(crate) fn short_commit(commit: &str) -> &str {
    commit.get(..commit.len().min(7)).unwrap_or(commit)
}

/// Cap git stderr/messages embedded in runtime errors (512 characters plus an
/// ellipsis when truncated).
fn bound_git_message(message: String) -> String {
    const MAX_CHARS: usize = 512;
    if message.chars().count() <= MAX_CHARS {
        return message;
    }
    let mut bounded: String = message.chars().take(MAX_CHARS).collect();
    bounded.push('…');
    bounded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_messages_are_bounded_with_ellipsis() {
        let short = "short".to_owned();
        assert_eq!(bound_git_message(short.clone()), short);
        let long = "x".repeat(2000);
        let bounded = bound_git_message(long);
        assert_eq!(bounded.chars().count(), 513);
        assert!(bounded.ends_with('…'));
    }

    #[test]
    fn blob_lookup_clone_shares_backing_storage() {
        let lookup = BlobLookup::Blob(Arc::from(vec![1u8, 2, 3]));
        let cloned = lookup.clone();
        let (BlobLookup::Blob(left), BlobLookup::Blob(right)) = (lookup, cloned) else {
            panic!("expected blob variants");
        };
        assert!(Arc::ptr_eq(&left, &right));
    }

    #[test]
    fn symbol_validation_requires_a_letter_or_underscore() {
        assert!(is_valid_symbol("foo"));
        assert!(is_valid_symbol("foo_2"));
        assert!(is_valid_symbol("_private"));
        assert!(is_valid_symbol("_"));
        assert!(is_valid_symbol("café2"));
        assert!(!is_valid_symbol("123"));
        assert!(!is_valid_symbol(""));
        assert!(!is_valid_symbol("two words"));
        assert!(!is_valid_symbol("a-b"));
    }

    #[test]
    fn ls_tree_parser_reads_optional_size_column() {
        let plain = parse_ls_tree(b"100644 blob abc123\tpath/a.rs\0");
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].size, None);
        let sized = parse_ls_tree(b"100644 blob abc123     17\tpath/a.rs\0");
        assert_eq!(sized.len(), 1);
        assert_eq!(sized[0].size, Some(17));
        let gitlink = parse_ls_tree(b"160000 commit abc123 -\tsub\0");
        assert_eq!(gitlink.len(), 1);
        assert_eq!(gitlink[0].size, None);
    }

    #[test]
    fn batch_reader_preserves_exact_blob_bytes() {
        let mut response = io::Cursor::new(b"abc blob 5\na\0\xffb\n\nempty blob 0\n\n".to_vec());
        let content = read_batch_blob(&mut response, "abc", 5)
            .expect("valid batch response")
            .expect("blob within limit");
        assert_eq!(content, b"a\0\xffb\n");
        let empty = read_batch_blob(&mut response, "empty", 5)
            .expect("valid empty batch response")
            .expect("empty blob within limit");
        assert!(empty.is_empty());
    }

    #[test]
    fn batch_reader_drains_oversize_blob_without_losing_alignment() {
        let mut response = io::Cursor::new(b"abc blob 5\n12345\ndef blob 1\nx\n".to_vec());
        assert_eq!(
            read_batch_blob(&mut response, "abc", 4).expect("oversize response"),
            None
        );
        assert_eq!(
            read_batch_blob(&mut response, "def", 4).expect("next response"),
            Some(b"x".to_vec())
        );
    }

    #[test]
    fn relocation_limit_zero_is_clamped_for_library_callers() {
        let options = VerifyCitationsOptions::new("claims.json", None).with_relocation_limit(0);
        assert_eq!(options.relocation_limit, 1);
        let explicit = VerifyCitationsOptions::new("claims.json", None).with_relocation_limit(7);
        assert_eq!(explicit.relocation_limit, 7);
    }

    #[test]
    fn rename_status_parser_accepts_git_statuses_and_empty_output() {
        assert!(parse_rename_status(b"").expect("empty output").is_empty());
        let parsed = parse_rename_status(
            b"R100\0old.rs\0new.rs\0C100\0copy_src.rs\0copy_dst.rs\0A\0added.rs\0D\0deleted.rs\0M\0modified.rs\0T\0type.rs\0",
        )
        .expect("valid status records");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed.get("old.rs").map(String::as_str), Some("new.rs"));
        assert!(!parsed.contains_key("copy_src.rs"));
        let bare = parse_rename_status(b"R\0old.rs\0new.rs\0").expect("bare R score");
        assert_eq!(bare.get("old.rs").map(String::as_str), Some("new.rs"));
    }

    #[test]
    fn rename_status_parser_rejects_truncated_and_unknown_records() {
        let cases: &[(&[u8], &str)] = &[
            (b"R100\0old.rs\0", "truncated R"),
            (b"R100\0old.rs\0new.rs\0C100\0a.rs\0", "truncated C"),
            (b"R100\0old.rs", "missing NUL"),
            (b"R100\0old.rs\0new.rs", "missing NUL terminator"),
            (b"X\0path.rs\0", "unknown status"),
            (b"Rbad\0old.rs\0new.rs\0", "unexpected status"),
            (b"M100\0path.rs\0", "unexpected status"),
            (b"M\0\0", "truncated M"),
            (b"R100\0old.rs\0\0new.rs\0", "truncated R"),
            (b"\0", "empty status"),
        ];
        for (input, expected) in cases {
            let error = parse_rename_status(input)
                .expect_err("malformed rename status must fail")
                .to_string();
            assert!(
                error.contains(expected),
                "expected {expected:?} in error {error:?} for input {input:?}"
            );
        }
    }

    #[test]
    fn batch_reader_rejects_missing_truncated_and_malformed_responses() {
        let cases: Vec<(&[u8], &str)> = vec![
            (b"abc missing\n", "missing"),
            (b"abc blob 4\nab", "truncated"),
            (b"abc blob 1\nx!", "terminator"),
            (b"def blob 1\nx\n", "does not match"),
            (b"abc tree 1\nx\n", "unexpected type"),
            (b"abc blob nope\n", "invalid blob size"),
            (b"\xff\n", "not UTF-8"),
        ];
        for (response, expected) in cases {
            let mut response = io::Cursor::new(response);
            let error = read_batch_blob(&mut response, "abc", 16)
                .expect_err("malformed response must fail")
                .to_string();
            assert!(
                error.contains(expected),
                "expected {expected:?} in error {error:?}"
            );
        }

        let mut long_header = io::Cursor::new(vec![b'a'; MAX_BATCH_HEADER_BYTES + 1]);
        let error = read_batch_blob(&mut long_header, "abc", 16)
            .expect_err("unterminated long header must fail")
            .to_string();
        assert!(error.contains("too long"), "{error}");
    }
}
