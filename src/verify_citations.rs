//! Read-only verification of a list of citations against git commits
//! (issues #165 and #167–#169).
//!
//! `nasca verify-citations claims.json [--rev REF] [--max-span N]
//! [--ignore-indent]` checks repository confinement, line range, and span cap
//! for every claim, plus normalized snippet equality and/or in-span identifier
//! presence as requested. It reads file content from the git object database
//! at the requested commit, never from the working tree, and never opens or
//! creates `.nasca/` or any workspace database. An empty claims array is
//! rejected as bad input, and an explicitly supplied `--rev` is validated up
//! front even when every claim overrides it.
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
//! identifiers; every one must occur in the cited span outside comments and
//! strings. Per-symbol results distinguish in-span, nearest same-file,
//! deterministic other-file, and absent outcomes.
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
//! the cited path from the repository root (even when `repo_root` is a
//! subdirectory of the work tree) and must find exactly that path as a regular
//! blob (`100644`/`100755`). Directories, symlinks
//! (`120000`), submodules/gitlinks (`160000`), and missing paths fail that
//! citation with `fileMissing`. Blob content is read by object id with
//! `git cat-file blob`, so no user-supplied path is ever interpreted as a git
//! option or revision expression.
//!
//! # Rules and relocation
//!
//! There is no element kind or rule-5 anchor to check. Location/snippet
//! failures use the existing [`DropReason`] spellings: `fileMissing`,
//! `rangeInvalid`, `spanTooWide`, or `snippetMismatch`, derived through the
//! pure core gate ([`crate::core::citation::verify_element`]). A symbol claim
//! whose identifiers are not all in span fails with `symbolMismatch`.
//! `--max-span` defaults to the gate's 15-line difference and `0` disables the
//! cap; `--ignore-indent` opts into leading-whitespace normalization. Snippet
//! normalization and relocation reuse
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
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app::git_command;
use crate::core::citation::{CitationFacts, DropReason, SourceKind, VerifyResult, verify_element};
use crate::core::fragment::Citation;
use crate::io::citation_reader::{
    CitationFailure, MAX_SPAN_LINE_DIFF, anchor_language, anchor_text_for_span,
    identifier_occurs_in_code, relocate_citation_content_with_options,
    verify_citation_content_with_options, verify_citation_location_with_options,
};

/// Report mode tag emitted in JSON.
pub const MODE: &str = "verify_citations";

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
        }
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
            | Self::InvalidPath { .. } => "invalid_input",
            Self::InvalidGitRef { .. } => "invalid_git_ref",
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
            | Self::InvalidGitRef { .. } => 2,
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
            | Self::Git { .. } => None,
        }
    }
}

/// One relocated span candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelocatedSpan {
    /// First matching line (1-based).
    pub start_line: u32,
    /// Last matching line (1-based, inclusive).
    pub end_line: u32,
}

/// Relocation information for a `snippetMismatch` or `rangeInvalid` failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationRelocation {
    /// Other matching spans in the same file, nearest-first relative to the
    /// cited start line.
    pub candidates: Vec<RelocatedSpan>,
    /// True when more than one candidate exists (the target is ambiguous).
    pub ambiguous: bool,
    /// The only candidate when unambiguous; omitted when ambiguous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<RelocatedSpan>,
}

/// Verification outcome for one requested symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolResult {
    /// Symbol spelling from the input claim.
    pub symbol: String,
    /// `in_span`, `elsewhere_in_file`, `elsewhere_in_repo`, or `absent`.
    pub outcome: String,
    /// Other file for `elsewhere_in_repo`; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Nearest same-file line, or first path/line match for another file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// Verification result for one input claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationResult {
    /// Original opaque id from the input claim.
    pub id: String,
    /// Effective requested revision (claim `rev`, otherwise `--rev`).
    pub rev: String,
    /// Resolved commit SHA for `rev`.
    pub commit: String,
    /// Cited file path as supplied.
    pub file: String,
    /// First cited line (1-based).
    pub start_line: u32,
    /// Last cited line (1-based, inclusive).
    pub end_line: u32,
    /// Inclusive span width; zero for a reversed range.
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
    claim: CitationClaim,
    rev: String,
    commit: String,
}

#[derive(Clone)]
enum BlobLookup {
    Blob(Vec<u8>),
    Missing(String),
}

struct TreeEntry {
    mode: String,
    kind: String,
    object: String,
    path: String,
}

#[derive(Default)]
struct GitCache {
    blobs: BTreeMap<(String, String), BlobLookup>,
    trees: BTreeMap<String, Vec<TreeEntry>>,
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
    let bytes = fs::read(&options.claims).map_err(|source| VerifyCitationsError::ReadClaims {
        path: options.claims.clone(),
        source,
    })?;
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

    let mut resolved: BTreeMap<String, String> = BTreeMap::new();
    if let Some(rev) = options.rev.as_deref() {
        let commit = resolve_commit(repo_root, rev)?;
        resolved.insert(rev.to_owned(), commit);
    }

    let mut validated = Vec::with_capacity(claims.len());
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
                let commit = resolve_commit(repo_root, &rev)?;
                resolved.insert(rev.clone(), commit.clone());
                commit
            }
        };
        validated.push(ValidatedClaim { claim, rev, commit });
    }

    let mut summary = VerifyCitationsSummary::default();
    let mut results = Vec::with_capacity(validated.len());
    let mut cache = GitCache::default();

    for validated in validated {
        let ValidatedClaim { claim, rev, commit } = validated;
        let key = (commit.clone(), claim.file.clone());
        if !cache.blobs.contains_key(&key) {
            let lookup = lookup_blob(repo_root, &commit, &claim.file)?;
            cache.blobs.insert(key.clone(), lookup);
        }
        let lookup = cache
            .blobs
            .get(&key)
            .expect("blob lookup inserted above")
            .clone();
        let mut result = match lookup {
            BlobLookup::Missing(detail) => {
                let facts = CitationFacts::default();
                let reason = drop_reason(facts).unwrap_or(DropReason::FileMissing);
                CitationResult {
                    id: claim.id.clone(),
                    rev: rev.clone(),
                    commit: commit.clone(),
                    file: claim.file.clone(),
                    start_line: claim.start_line,
                    end_line: claim.end_line,
                    span_lines: span_lines(claim.start_line, claim.end_line),
                    valid: false,
                    reason: Some(reason.as_str().to_owned()),
                    detail: Some(detail),
                    relocation: None,
                    symbols: None,
                    matched_with: None,
                }
            }
            BlobLookup::Blob(content) => verify_blob_claim(
                repo_root, &claim, &rev, &commit, &content, options, &mut cache,
            )?,
        };
        if result.valid
            && result
                .symbols
                .as_ref()
                .is_some_and(|symbols| symbols.iter().any(|symbol| symbol.outcome != "in_span"))
        {
            result.valid = false;
            result.reason = Some("symbolMismatch".to_owned());
            result.detail = result.symbols.as_ref().and_then(|symbols| {
                symbols
                    .iter()
                    .find(|symbol| symbol.outcome != "in_span")
                    .map(|symbol| {
                        let location = match (&symbol.file, symbol.line) {
                            (Some(file), Some(line)) => format!(" at {file}:{line}"),
                            (None, Some(line)) => format!(" at line {line}"),
                            _ => String::new(),
                        };
                        format!("symbol {:?} is {}{location}", symbol.symbol, symbol.outcome)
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
                _ => {}
            }
        }
        if let Some(relocation) = &result.relocation {
            summary.relocated += 1;
            if relocation.ambiguous {
                summary.ambiguous_relocations += 1;
            }
        }
        results.push(result);
    }

    let exit_code = i32::from(summary.failed > 0);
    Ok(VerifyCitationsReport {
        mode: MODE.to_owned(),
        summary,
        results,
        exit_code,
    })
}

fn verify_blob_claim(
    repo_root: &Path,
    claim: &CitationClaim,
    rev: &str,
    commit: &str,
    content: &[u8],
    options: &VerifyCitationsOptions,
    cache: &mut GitCache,
) -> Result<CitationResult, VerifyCitationsError> {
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
    let symbols = if location_valid {
        claim
            .symbols
            .as_ref()
            .map(|symbols| {
                verify_symbols(
                    repo_root,
                    claim,
                    commit,
                    content,
                    symbols,
                    &mut cache.blobs,
                    &mut cache.trees,
                )
            })
            .transpose()?
    } else {
        None
    };

    let mut result = CitationResult {
        id: claim.id.clone(),
        rev: rev.to_owned(),
        commit: commit.to_owned(),
        file: claim.file.clone(),
        start_line: claim.start_line,
        end_line: claim.end_line,
        span_lines: span_lines(claim.start_line, claim.end_line),
        valid: true,
        reason: None,
        detail: None,
        relocation: None,
        symbols,
        matched_with,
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
    Ok(result)
}

fn verify_symbols(
    repo_root: &Path,
    claim: &CitationClaim,
    commit: &str,
    content: &[u8],
    symbols: &[String],
    blobs: &mut BTreeMap<(String, String), BlobLookup>,
    trees: &mut BTreeMap<String, Vec<TreeEntry>>,
) -> Result<Vec<SymbolResult>, VerifyCitationsError> {
    let path = Path::new(&claim.file);
    let language = anchor_language(path);
    let full_text = String::from_utf8_lossy(content);
    let total_lines = source_line_count(content);
    let code_text = anchor_text_for_span(path, &full_text, 1, total_lines);
    let code_lines: Vec<&str> = code_text.split('\n').collect();
    let mut results = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        let matching_lines: Vec<u32> = code_lines
            .iter()
            .enumerate()
            .filter(|(_, line)| identifier_occurs_in_code(line, symbol, language))
            .map(|(index, _)| u32::try_from(index + 1).unwrap_or(u32::MAX))
            .collect();
        if matching_lines
            .iter()
            .any(|line| *line >= claim.start_line && *line <= claim.end_line)
        {
            results.push(SymbolResult {
                symbol: symbol.clone(),
                outcome: "in_span".to_owned(),
                file: None,
                line: None,
            });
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
            results.push(SymbolResult {
                symbol: symbol.clone(),
                outcome: "elsewhere_in_file".to_owned(),
                file: None,
                line: Some(line),
            });
            continue;
        }
        if let Some((file, line)) =
            find_symbol_elsewhere_in_repo(repo_root, commit, &claim.file, symbol, blobs, trees)?
        {
            results.push(SymbolResult {
                symbol: symbol.clone(),
                outcome: "elsewhere_in_repo".to_owned(),
                file: Some(file),
                line: Some(line),
            });
        } else {
            results.push(SymbolResult {
                symbol: symbol.clone(),
                outcome: "absent".to_owned(),
                file: None,
                line: None,
            });
        }
    }
    Ok(results)
}

fn find_symbol_elsewhere_in_repo(
    repo_root: &Path,
    commit: &str,
    cited_file: &str,
    symbol: &str,
    blobs: &mut BTreeMap<(String, String), BlobLookup>,
    trees: &mut BTreeMap<String, Vec<TreeEntry>>,
) -> Result<Option<(String, u32)>, VerifyCitationsError> {
    if !trees.contains_key(commit) {
        trees.insert(commit.to_owned(), list_tree(repo_root, commit)?);
    }
    let tree = trees.get(commit).expect("tree inserted above");
    for entry in tree.iter().filter(|entry| {
        entry.path != cited_file
            && entry.kind == "blob"
            && matches!(entry.mode.as_str(), "100644" | "100755")
    }) {
        let key = (commit.to_owned(), entry.path.clone());
        if !blobs.contains_key(&key) {
            let content = read_blob_object(repo_root, &entry.object)?;
            blobs.insert(key.clone(), BlobLookup::Blob(content));
        }
        let Some(BlobLookup::Blob(content)) = blobs.get(&key) else {
            continue;
        };
        if let Some(line) = first_identifier_line(Path::new(&entry.path), content, symbol) {
            return Ok(Some((entry.path.clone(), line)));
        }
    }
    Ok(None)
}

fn first_identifier_line(path: &Path, content: &[u8], symbol: &str) -> Option<u32> {
    let language = anchor_language(path);
    let full_text = String::from_utf8_lossy(content);
    let total_lines = source_line_count(content);
    let code_text = anchor_text_for_span(path, &full_text, 1, total_lines);
    code_text
        .split('\n')
        .enumerate()
        .find(|(_, line)| identifier_occurs_in_code(line, symbol, language))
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

fn validate_claim(claim: &CitationClaim, index: usize) -> Result<(), VerifyCitationsError> {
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
                        "symbol {symbol:?} must be a non-empty identifier containing only alphanumeric characters or '_'"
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
        && symbol.chars().any(char::is_alphanumeric)
}

/// Validate a citation path against git tree semantics.
fn validate_claim_path(file: &str) -> Result<(), String> {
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

fn resolve_commit(repo_root: &Path, reference: &str) -> Result<String, VerifyCitationsError> {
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
    let output = git_command(repo_root)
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
    repo_root: &Path,
    commit: &str,
    path: &str,
) -> Result<BlobLookup, VerifyCitationsError> {
    let output = git_command(repo_root)
        .args([
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            "--full-tree",
            commit,
            "--",
            path,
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
    let Some(entry) = entries.iter().find(|entry| entry.path == path) else {
        return Ok(BlobLookup::Missing(format!(
            "cited file does not exist at commit {}",
            short_commit(commit)
        )));
    };
    match (entry.mode.as_str(), entry.kind.as_str()) {
        ("100644" | "100755", "blob") => {
            read_blob_object(repo_root, &entry.object).map(BlobLookup::Blob)
        }
        ("120000", _) => Ok(BlobLookup::Missing(format!(
            "cited path is a symbolic link at commit {}",
            short_commit(commit)
        ))),
        (_, "commit") => Ok(BlobLookup::Missing(format!(
            "cited path is a submodule at commit {}",
            short_commit(commit)
        ))),
        (_, "tree") => Ok(BlobLookup::Missing(format!(
            "cited path is a directory at commit {}",
            short_commit(commit)
        ))),
        _ => Ok(BlobLookup::Missing(format!(
            "cited path is not a regular file blob at commit {}",
            short_commit(commit)
        ))),
    }
}

fn list_tree(repo_root: &Path, commit: &str) -> Result<Vec<TreeEntry>, VerifyCitationsError> {
    let output = git_command(repo_root)
        .args(["ls-tree", "-r", "-z", "--full-tree", commit])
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
    let mut entries = parse_ls_tree(&output.stdout);
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

fn read_blob_object(repo_root: &Path, object: &str) -> Result<Vec<u8>, VerifyCitationsError> {
    let blob = git_command(repo_root)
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
            let mut parts = header.split(' ');
            let mode = parts.next()?.to_owned();
            let kind = parts.next()?.to_owned();
            let object = parts.next()?.to_owned();
            if parts.next().is_some() {
                return None;
            }
            Some(TreeEntry {
                mode,
                kind,
                object,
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
                start_line: candidate.start_line,
                end_line: candidate.end_line,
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
    })
}

fn drop_reason(facts: CitationFacts) -> Option<DropReason> {
    match verify_element(SourceKind::LlmDraft, facts) {
        VerifyResult::Kept(_) => None,
        VerifyResult::Dropped(reason) => Some(reason),
    }
}

fn short_commit(commit: &str) -> &str {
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
}
