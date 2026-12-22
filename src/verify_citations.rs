//! Read-only verification of a list of citations against git commits
//! (issue #165).
//!
//! `nasca verify-citations claims.json [--rev REF]` checks citation-gate rules
//! 1–4 (repository confinement, line range, span cap, and normalized snippet
//! match) for every claim in a JSON array. It reads file content from the git
//! object database at the requested commit, never from the working tree, and
//! never opens or creates `.nasca/` or any workspace database. An empty claims
//! array is rejected as bad input, and an explicitly supplied `--rev` is
//! validated up front even when every claim overrides it.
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
//!     "rev": "optional commit/ref overriding --rev"
//!   }
//! ]
//! ```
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
//! There is no element kind or rule-5 anchor to check, so a citation is valid
//! when rules 1–4 pass. Failures use the existing [`DropReason`] spellings:
//! `fileMissing`, `rangeInvalid`, `spanTooWide`, or `snippetMismatch`, derived
//! through the pure core gate ([`crate::core::citation::verify_element`]).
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
//! A valid citation proves only that the quoted code exists at the commit; it
//! does not prove that a claim made about that code is correct.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app::git_command;
use crate::core::citation::{CitationFacts, DropReason, SourceKind, VerifyResult, verify_element};
use crate::core::fragment::Citation;
use crate::io::citation_reader::{relocate_citation_content, verify_citation_content};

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
    /// Quoted source snippet.
    pub snippet: String,
    /// Optional revision override for this claim. An absent field inherits
    /// `--rev`; an explicit JSON `null` is rejected as bad input.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_rev",
        skip_serializing_if = "Option::is_none"
    )]
    pub rev: Option<String>,
}

fn deserialize_optional_rev<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

/// Options for [`run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyCitationsOptions {
    /// Path to the JSON claims file.
    pub claims: PathBuf,
    /// Default git revision for claims without their own `rev`.
    pub rev: Option<String>,
}

impl VerifyCitationsOptions {
    /// Options for one claims file with an optional default revision.
    #[must_use]
    pub fn new(claims: impl Into<PathBuf>, rev: Option<String>) -> Self {
        Self {
            claims: claims.into(),
            rev,
        }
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
    /// A claim failed shape validation (missing id/snippet, unknown field,
    /// missing effective revision, ...).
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
    /// Whether the citation passed rules 1–4.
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
}

/// Aggregated counts for a verification report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VerifyCitationsSummary {
    /// Total claims checked.
    pub checked: usize,
    /// Claims that passed rules 1–4.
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
    let mut blobs: BTreeMap<(String, String), BlobLookup> = BTreeMap::new();

    for validated in validated {
        let ValidatedClaim { claim, rev, commit } = validated;
        let key = (commit.clone(), claim.file.clone());
        if !blobs.contains_key(&key) {
            let lookup = lookup_blob(repo_root, &commit, &claim.file)?;
            blobs.insert(key.clone(), lookup);
        }
        let lookup = blobs.get(&key).expect("blob lookup inserted above");
        let result = match lookup {
            BlobLookup::Missing(detail) => {
                let facts = CitationFacts::default();
                let reason = drop_reason(facts).unwrap_or(DropReason::FileMissing);
                CitationResult {
                    id: claim.id.clone(),
                    rev,
                    commit,
                    file: claim.file.clone(),
                    start_line: claim.start_line,
                    end_line: claim.end_line,
                    valid: false,
                    reason: Some(reason.as_str().to_owned()),
                    detail: Some(detail.clone()),
                    relocation: None,
                }
            }
            BlobLookup::Blob(content) => {
                let citation = Citation {
                    file: claim.file.clone(),
                    start_line: claim.start_line,
                    end_line: claim.end_line,
                    snippet: claim.snippet.clone(),
                };
                let check = verify_citation_content(&citation, content);
                match verify_element(SourceKind::LlmDraft, check.facts) {
                    VerifyResult::Kept(_) => CitationResult {
                        id: claim.id.clone(),
                        rev,
                        commit,
                        file: claim.file.clone(),
                        start_line: claim.start_line,
                        end_line: claim.end_line,
                        valid: true,
                        reason: None,
                        detail: None,
                        relocation: None,
                    },
                    VerifyResult::Dropped(reason) => {
                        let detail = check
                            .failure
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("citation failed: {}", reason.as_str()));
                        let relocation = if matches!(
                            reason,
                            DropReason::RangeInvalid | DropReason::SnippetMismatch
                        ) {
                            relocation_for(&citation, content)
                        } else {
                            None
                        };
                        CitationResult {
                            id: claim.id.clone(),
                            rev,
                            commit,
                            file: claim.file.clone(),
                            start_line: claim.start_line,
                            end_line: claim.end_line,
                            valid: false,
                            reason: Some(reason.as_str().to_owned()),
                            detail: Some(detail),
                            relocation,
                        }
                    }
                }
            }
        };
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
    if claim.snippet.is_empty() {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: Some(claim.id.clone()),
            detail: "snippet must not be empty".to_owned(),
        });
    }
    validate_claim_path(&claim.file).map_err(|detail| VerifyCitationsError::InvalidPath {
        index,
        id: claim.id.clone(),
        file: claim.file.clone(),
        detail,
    })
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
            let blob = git_command(repo_root)
                .args(["cat-file", "blob", &entry.object])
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
            Ok(BlobLookup::Blob(blob.stdout))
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

fn relocation_for(citation: &Citation, content: &[u8]) -> Option<CitationRelocation> {
    let candidates: Vec<RelocatedSpan> = relocate_citation_content(citation, content)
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
