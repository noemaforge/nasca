//! Claim-list citation queries for `nasca citations --claims` (issue #144).
//!
//! This is the no-workspace companion to the workspace contract query
//! `nasca_citations` / `nasca citations --file ...` (without `--claims`). It
//! reads the same claims JSON array that `nasca verify-citations` reads and
//! validates every claim with the shared claim validator (shape, snippet or
//! symbols, symbols, safe path, duplicate ids, `1 <= start_line <= end_line`,
//! and present-`rev` syntax/resolution) before answering two questions without
//! opening a spec, `.nasca/`, or a workspace:
//!
//! - `--file PATH [--lines START-END]`: which claims cite this file (and
//!   overlap this line range)?
//! - `--changed A..B [--context N]`: which claims cite lines that changed,
//!   were removed, or moved to a renamed file between commits `A` and `B`?
//!
//! For `--changed`, claim line numbers are interpreted as lines at `A`. A
//! claim with an explicit `rev` that resolves to a different commit is
//! reported as `not_comparable` rather than silently skipped; a claim without
//! `rev` is compared as if it were cited at `A` (documented behavior). A claim
//! whose file or lines do not exist at `A` is reported as `not_found` with the
//! reason `fileMissing` or `rangeInvalid`, never counted as unchanged (issue
//! #176). Claims about the newer commit are asked with the range reversed,
//! `NEW..OLD` (issue #178).
//! Resolved revisions are cached by spelling so many claims sharing one `rev`
//! run one `git rev-parse`. The diff is a single `git diff --find-renames
//! --raw -z --patch --unified=0` process for the whole commit range (no
//! per-file git process): raw NUL metadata supplies exact paths/statuses for
//! spaces, quotes, renames, and binary files, and hunk bodies are consumed by
//! their line counts so content lines looking like `--- `/`+++ ` headers are
//! never misparsed. Binary modifications with no hunks are file-level direct
//! hits (`kind: "binary"`). Output reports overlap only: a hit does not assert
//! that the claim is wrong. Nested result lists are capped (changed ranges at
//! [`MAX_CHANGED_RANGES`], expanded changed lines at [`MAX_CHANGED_LINES`])
//! with total/truncation metadata.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::citation::DropReason;
use crate::core::claim_scan::{
    BaseLocation, ClaimFacts, ClaimStatus, QueryMode, claim_status, locate_at_base, summarize,
};
use crate::io::git_repo::GitRepo;
use crate::query::{MAX_NESTED_ITEMS, MAX_QUERY_LIMIT};
use crate::verify_citations::{
    CitationClaim, VerifyCitationsError, line_counts_at, resolve_commit_id, short_commit,
    validate_claim, validate_git_ref_syntax,
};

/// Report mode tag emitted in JSON.
pub const MODE: &str = "citations";

/// Maximum changed ranges retained per claim result before setting
/// `changed_ranges_truncated`.
pub const MAX_CHANGED_RANGES: usize = MAX_NESTED_ITEMS;

/// Maximum expanded old-file line numbers retained per claim result before
/// setting `changed_lines_truncated`.
pub const MAX_CHANGED_LINES: usize = 10_000;

/// Options for [`run_claims`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimsCitationsOptions {
    /// Path to the claims JSON file.
    pub claims: PathBuf,
    /// Optional file filter (claims citing this path/directory).
    pub file: Option<String>,
    /// Optional inclusive line range filter for `--file`.
    pub lines: Option<(u32, u32)>,
    /// Optional `A..B` git range for changed-line queries.
    pub changed: Option<String>,
    /// Number of surrounding lines considered a nearby hit. `None` means the
    /// flag was not supplied; `Some(0)` is an explicit context of zero.
    pub context: Option<u32>,
    /// Maximum results returned.
    pub limit: usize,
    /// Results skipped before the returned page.
    pub offset: usize,
}

impl ClaimsCitationsOptions {
    /// Options for one claims file.
    #[must_use]
    pub fn new(claims: impl Into<PathBuf>) -> Self {
        Self {
            claims: claims.into(),
            file: None,
            lines: None,
            changed: None,
            context: None,
            limit: 20,
            offset: 0,
        }
    }
}

/// Query metadata recorded in a claims citation report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimsCitationsQuery {
    /// Query kind: `file` or `changed`.
    pub kind: String,
    /// File filter, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Inclusive line filter start, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    /// Inclusive line filter end, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    /// Changed range spelling (`A..B`), when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<String>,
    /// Context distance used for nearby hits.
    pub context: u32,
    /// Resolved base commit `A`, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    /// Resolved head commit `B`, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
}

/// One changed/removed/added/renamed line range in the diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedRange {
    /// File path at base revision `A`.
    pub file: String,
    /// File path at head revision `B`, when the path changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_file: Option<String>,
    /// First old-file line (for insertions, the insertion point).
    pub start_line: u32,
    /// Last old-file line (inclusive; equals `start_line` for insertions).
    pub end_line: u32,
    /// First new-file line, when the hunk adds lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_start_line: Option<u32>,
    /// Last new-file line, when the hunk adds lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_end_line: Option<u32>,
    /// Range kind: `changed`, `removed`, `added`, `renamed`, or `binary`.
    /// `binary` is a file-level hit for a binary modification where no
    /// line-level hunks exist; it spans the claim's cited lines.
    pub kind: String,
}

/// One claim-list citation query result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCitationResult {
    /// Opaque claim id, unchanged from the claims file.
    pub id: String,
    /// Zero-based input index in the claims file.
    pub index: usize,
    /// Cited file path.
    pub file: String,
    /// First cited line.
    pub start_line: u32,
    /// Last cited line (inclusive).
    pub end_line: u32,
    /// Claim's explicit `rev`, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// Original claim object, unchanged.
    pub claim: CitationClaim,
    /// Whether the claim's revision could be compared with the base commit.
    pub comparable: bool,
    /// True when the claim's explicit `rev` could not be compared with `A`.
    pub not_comparable: bool,
    /// `direct`, `nearby`, `not_comparable`, `not_found` (the cited file or
    /// lines do not exist at `A`), or `matched` (file filter).
    pub status: String,
    /// Whether a changed/removed/renamed line directly overlaps the claim.
    pub direct: bool,
    /// Whether a change only lands within the requested context distance.
    pub nearby: bool,
    /// Machine-readable outcome reason (`changed`, `removed`, `renamed`,
    /// `binary`, `nearby`, `revMismatch`, `fileMissing`, `rangeInvalid`,
    /// `file`). `removed` and the other change reasons describe going from
    /// `A` to `B`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Human-readable detail for not-comparable and not-found entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// New path when the cited file was renamed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_to: Option<String>,
    /// Base commit `A` used for comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    /// Commit resolved from the claim's explicit `rev`, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_commit: Option<String>,
    /// Changed/removed/added/renamed/binary ranges relevant to this claim,
    /// capped at [`MAX_CHANGED_RANGES`].
    #[serde(default)]
    pub changed_ranges: Vec<ChangedRange>,
    /// Total relevant changed ranges before the nested cap.
    pub changed_ranges_total: usize,
    /// Whether `changed_ranges_total > changed_ranges.len()`.
    pub changed_ranges_truncated: bool,
    /// Old-file line numbers changed/removed for this claim, capped at
    /// [`MAX_CHANGED_LINES`].
    #[serde(default)]
    pub changed_lines: Vec<u32>,
    /// Total old-file changed/removed lines represented by the relevant
    /// ranges before the expansion cap.
    pub changed_lines_total: usize,
    /// Whether the expanded line list was truncated by the nested range cap
    /// or the [`MAX_CHANGED_LINES`] expansion cap.
    pub changed_lines_truncated: bool,
}

/// Counts for a claims citation report.
///
/// Every claim is counted once:
/// `checked = matched + not_comparable + not_found + unchanged + filtered`
/// (`ClaimScan.lean`, `summary_conservation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClaimsCitationsSummary {
    /// Total claims read from the claims file.
    pub checked: usize,
    /// Claims reported as hits: file-query matches, or changed-range direct
    /// and nearby hits.
    pub matched: usize,
    /// Claims with a direct changed/removed/renamed hit.
    pub direct: usize,
    /// Claims returned only because a change is within the context distance.
    pub nearby: usize,
    /// Claims whose explicit `rev` could not be compared with `A`.
    pub not_comparable: usize,
    /// `--changed` only: claims whose file or lines do not exist at `A`.
    pub not_found: usize,
    /// `--changed` only: claims that passed the filters, were comparable,
    /// whose lines exist at `A`, and that overlap no change. Always `0` for a `--file` query.
    pub unchanged: usize,
    /// Claims excluded by `--file`/`--lines` (never counted as unchanged,
    /// whatever the diff says about their lines).
    pub filtered: usize,
}

/// Full claims citation query report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimsCitationsReport {
    /// Always [`MODE`].
    pub mode: String,
    /// Query metadata.
    pub query: ClaimsCitationsQuery,
    /// Aggregate counts before paging.
    pub summary: ClaimsCitationsSummary,
    /// Total results before paging.
    pub total: usize,
    /// Results returned on this page.
    pub returned: usize,
    /// Results skipped before this page.
    pub offset: usize,
    /// Whether more results follow this page.
    pub truncated: bool,
    /// Results in fixed deterministic order.
    pub results: Vec<ClaimCitationResult>,
    /// Notes about comparison semantics.
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileDiffStatus {
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone)]
struct DiffHunk {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
}

impl DiffHunk {
    fn old_range(&self) -> Option<(u32, u32)> {
        (self.old_count > 0).then(|| {
            (
                self.old_start,
                self.old_start.saturating_add(self.old_count - 1),
            )
        })
    }

    fn new_range(&self) -> Option<(u32, u32)> {
        (self.new_count > 0).then(|| {
            (
                self.new_start,
                self.new_start.saturating_add(self.new_count - 1),
            )
        })
    }

    fn kind(&self) -> &'static str {
        if self.old_count == 0 {
            "added"
        } else if self.new_count == 0 {
            "removed"
        } else {
            "changed"
        }
    }
}

#[derive(Debug, Clone)]
struct FileDiff {
    old_path: String,
    new_path: Option<String>,
    status: FileDiffStatus,
    hunks: Vec<DiffHunk>,
    binary: bool,
}

#[derive(Debug, Clone)]
struct RawEntry {
    old_path: Option<String>,
    new_path: Option<String>,
    status: char,
}

#[derive(Debug, Default)]
struct PatchSection {
    hunks: Vec<DiffHunk>,
    binary: bool,
}

fn bound_git_message(message: String) -> String {
    const MAX: usize = 4096;
    if message.len() <= MAX {
        return message;
    }
    let mut end = MAX;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...(truncated)", &message[..end])
}

fn malformed_diff(detail: impl Into<String>) -> VerifyCitationsError {
    VerifyCitationsError::Git {
        operation: "diff",
        message: bound_git_message(format!("malformed diff output: {}", detail.into())),
    }
}

fn parse_hunk_header(line: &str) -> Option<DiffHunk> {
    let mut parts = line.split_ascii_whitespace();
    let marker = parts.next()?;
    if marker != "@@" {
        return None;
    }
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let parse_range = |raw: &str| -> Option<(u32, u32)> {
        if let Some((start, count)) = raw.split_once(',') {
            Some((start.parse().ok()?, count.parse().ok()?))
        } else {
            Some((raw.parse().ok()?, 1))
        }
    };
    let (old_start, old_count) = parse_range(old)?;
    let (new_start, new_count) = parse_range(new)?;
    Some(DiffHunk {
        old_start,
        old_count,
        new_start,
        new_count,
    })
}

fn next_raw_path<'a>(
    tokens: &mut impl Iterator<Item = &'a [u8]>,
    context: &str,
) -> Result<String, VerifyCitationsError> {
    let token = tokens
        .next()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| malformed_diff(format!("missing path for {context}")))?;
    Ok(String::from_utf8_lossy(token).into_owned())
}

fn parse_raw_metadata(raw: &[u8]) -> Result<Vec<RawEntry>, VerifyCitationsError> {
    let mut tokens = raw
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty());
    let mut entries = Vec::new();
    while let Some(header) = tokens.next() {
        let header = std::str::from_utf8(header)
            .map_err(|_| malformed_diff("raw metadata header is not UTF-8"))?;
        if !header.starts_with(':') {
            return Err(malformed_diff(format!(
                "unexpected raw metadata header {header:?}"
            )));
        }
        let mut parts = header.split_ascii_whitespace();
        for _ in 0..4 {
            parts
                .next()
                .ok_or_else(|| malformed_diff("truncated raw metadata header"))?;
        }
        let status_field = parts
            .next()
            .ok_or_else(|| malformed_diff("missing raw status"))?;
        if parts.next().is_some() {
            return Err(malformed_diff("raw metadata header has extra fields"));
        }
        let status = status_field
            .chars()
            .next()
            .ok_or_else(|| malformed_diff("empty raw status"))?;
        match status {
            'R' => {
                let old = next_raw_path(&mut tokens, "rename source")?;
                let new = next_raw_path(&mut tokens, "rename target")?;
                entries.push(RawEntry {
                    old_path: Some(old),
                    new_path: Some(new),
                    status: 'R',
                });
            }
            'C' => {
                let _old = next_raw_path(&mut tokens, "copy source")?;
                let new = next_raw_path(&mut tokens, "copy target")?;
                entries.push(RawEntry {
                    old_path: None,
                    new_path: Some(new),
                    status: 'A',
                });
            }
            'A' => {
                let path = next_raw_path(&mut tokens, "added file")?;
                entries.push(RawEntry {
                    old_path: None,
                    new_path: Some(path),
                    status: 'A',
                });
            }
            'D' => {
                let path = next_raw_path(&mut tokens, "deleted file")?;
                entries.push(RawEntry {
                    old_path: Some(path),
                    new_path: None,
                    status: 'D',
                });
            }
            'T' => {
                // A type change (file <-> symlink or gitlink) is one raw
                // record but two patch sections: a deletion of the old
                // object, then a creation of the new one.
                let path = next_raw_path(&mut tokens, "type-changed file")?;
                entries.push(RawEntry {
                    old_path: Some(path.clone()),
                    new_path: Some(path),
                    status: 'T',
                });
            }
            _ => {
                let path = next_raw_path(&mut tokens, "modified file")?;
                entries.push(RawEntry {
                    old_path: Some(path.clone()),
                    new_path: Some(path),
                    status,
                });
            }
        }
    }
    Ok(entries)
}

fn parse_patch_sections(patch: &[u8]) -> Vec<PatchSection> {
    let text = String::from_utf8_lossy(patch);
    let mut sections = Vec::new();
    let mut current: Option<PatchSection> = None;
    let mut in_hunk = false;
    let mut old_remaining = 0u32;
    let mut new_remaining = 0u32;
    for line in text.lines() {
        if in_hunk {
            // Hunk bodies can contain lines starting `--- ` (a removed `-- `
            // line) or `+++ ` (an added `++ ` line). Consume by hunk counts so
            // they can never be mistaken for file headers.
            if line.starts_with('\\') {
                continue;
            }
            if line.starts_with('-') {
                old_remaining = old_remaining.saturating_sub(1);
            } else if line.starts_with('+') {
                new_remaining = new_remaining.saturating_sub(1);
            } else if line.starts_with(' ') || line.is_empty() {
                old_remaining = old_remaining.saturating_sub(1);
                new_remaining = new_remaining.saturating_sub(1);
            }
            if old_remaining == 0 && new_remaining == 0 {
                in_hunk = false;
            }
            continue;
        }
        if line.starts_with("diff --git ") {
            if let Some(section) = current.take() {
                sections.push(section);
            }
            current = Some(PatchSection::default());
            continue;
        }
        let Some(section) = current.as_mut() else {
            continue;
        };
        if let Some(hunk) = parse_hunk_header(line) {
            old_remaining = hunk.old_count;
            new_remaining = hunk.new_count;
            section.hunks.push(hunk);
            in_hunk = old_remaining > 0 || new_remaining > 0;
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            section.binary = true;
        }
    }
    if let Some(section) = current.take() {
        sections.push(section);
    }
    sections
}

fn parse_diff(stdout: &[u8]) -> Result<BTreeMap<String, FileDiff>, VerifyCitationsError> {
    let (raw, patch) = match stdout.windows(2).position(|window| window == b"\0\0") {
        Some(index) => (&stdout[..index], &stdout[index + 2..]),
        None => (stdout, &[][..]),
    };
    let entries = parse_raw_metadata(raw)?;
    let sections = parse_patch_sections(patch);
    let expected_sections =
        entries.len() + entries.iter().filter(|entry| entry.status == 'T').count();
    if expected_sections != sections.len() {
        return Err(malformed_diff(format!(
            "raw metadata has {} entries (expecting {} patch sections) but patch has {} sections",
            entries.len(),
            expected_sections,
            sections.len()
        )));
    }
    let mut sections = sections.into_iter();
    let mut diffs = BTreeMap::new();
    for entry in entries {
        let section = sections
            .next()
            .ok_or_else(|| malformed_diff("patch ended before raw metadata"))?;
        if entry.status == 'T' {
            // Keep the deletion half: its hunks remove every old line, which
            // is what a claim cited at A sees. Drop the creation half.
            sections
                .next()
                .ok_or_else(|| malformed_diff("type change is missing its second patch section"))?;
        }
        let Some(old_path) = entry.old_path else {
            // Added/copied files have no base-side lines for claims at A.
            continue;
        };
        let (status, new_path) = match entry.status {
            'D' => (FileDiffStatus::Deleted, None),
            'R' => (
                FileDiffStatus::Renamed,
                entry.new_path.or_else(|| Some(old_path.clone())),
            ),
            _ => (
                FileDiffStatus::Modified,
                entry.new_path.or_else(|| Some(old_path.clone())),
            ),
        };
        diffs.insert(
            old_path.clone(),
            FileDiff {
                old_path,
                new_path,
                status,
                hunks: section.hunks,
                binary: section.binary,
            },
        );
    }
    Ok(diffs)
}

/// Re-key a repository diff by root-relative paths (issue #153). The diff
/// ran with the root's pathspec, so every path is under the prefix; any that
/// is not is dropped rather than reported.
fn root_relative_diffs(
    repo: &GitRepo,
    diffs: BTreeMap<String, FileDiff>,
) -> BTreeMap<String, FileDiff> {
    if repo.prefix().is_empty() {
        return diffs;
    }
    diffs
        .into_values()
        .filter_map(|mut diff| {
            diff.old_path = repo.to_root_path(&diff.old_path)?;
            diff.new_path = match diff.new_path.take() {
                Some(new_path) => Some(repo.to_root_path(&new_path)?),
                None => None,
            };
            Some((diff.old_path.clone(), diff))
        })
        .collect()
}

fn read_claims(path: &Path) -> Result<Vec<CitationClaim>, VerifyCitationsError> {
    let bytes = fs::read(path).map_err(|source| VerifyCitationsError::ReadClaims {
        path: path.to_path_buf(),
        source,
    })?;
    let claims: Vec<CitationClaim> =
        serde_json::from_slice(&bytes).map_err(|err| VerifyCitationsError::ParseClaims {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
    if claims.is_empty() {
        return Err(VerifyCitationsError::ParseClaims {
            path: path.to_path_buf(),
            message: "claims array must not be empty".to_owned(),
        });
    }
    let mut seen = std::collections::BTreeSet::new();
    for (index, claim) in claims.iter().enumerate() {
        validate_claim(claim, index)?;
        if !seen.insert(claim.id.clone()) {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: Some(claim.id.clone()),
                detail: "duplicate claim id".to_owned(),
            });
        }
        if claim.start_line == 0 || claim.end_line < claim.start_line {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: Some(claim.id.clone()),
                detail: "line range must satisfy 1 <= start_line <= end_line".to_owned(),
            });
        }
        if let Some(rev) = claim.rev.as_deref() {
            validate_git_ref_syntax(rev)?;
        }
    }
    Ok(claims)
}

fn parse_changed_range(value: &str) -> Result<(String, String), VerifyCitationsError> {
    let trimmed = value.trim();
    let Some((from, to)) = trimmed.split_once("..") else {
        return Err(VerifyCitationsError::InvalidQuery {
            detail: format!("invalid changed range {value:?}: expected two git revisions as A..B"),
        });
    };
    let from = from.trim();
    let to = to.trim();
    if from.is_empty() || to.is_empty() || to.starts_with('.') {
        return Err(VerifyCitationsError::InvalidQuery {
            detail: format!("invalid changed range {value:?}: expected two git revisions as A..B"),
        });
    }
    Ok((from.to_owned(), to.to_owned()))
}

fn normalize_query_file(file: &str) -> String {
    let trimmed = file.trim().replace('\\', "/");
    trimmed
        .strip_prefix("./")
        .map_or(trimmed.clone(), str::to_owned)
}

fn file_matches(file: &str, target: &str) -> bool {
    let file = file.replace('\\', "/");
    let target = normalize_query_file(target);
    if target.is_empty() {
        return false;
    }
    if file == target {
        return true;
    }
    let prefix = target.trim_end_matches('/');
    file.starts_with(&format!("{prefix}/"))
}

fn ranges_overlap(left_start: u32, left_end: u32, right_start: u32, right_end: u32) -> bool {
    left_start <= right_end && right_start <= left_end
}

fn range_from_hunk(file: &str, new_file: Option<&str>, hunk: &DiffHunk) -> ChangedRange {
    let (start_line, end_line) = hunk.old_range().unwrap_or((hunk.old_start, hunk.old_start));
    let (new_start_line, new_end_line) = match hunk.new_range() {
        Some((start, end)) => (Some(start), Some(end)),
        None => (None, None),
    };
    ChangedRange {
        file: file.to_owned(),
        new_file: new_file.map(str::to_owned),
        start_line,
        end_line,
        new_start_line,
        new_end_line,
        kind: hunk.kind().to_owned(),
    }
}

fn hunk_is_direct(start: u32, end: u32, hunk: &DiffHunk) -> bool {
    match hunk.old_range() {
        Some((hunk_start, hunk_end)) => ranges_overlap(start, end, hunk_start, hunk_end),
        None => hunk.old_start >= start && hunk.old_start < end,
    }
}

fn hunk_distance(start: u32, end: u32, hunk: &DiffHunk) -> u32 {
    match hunk.old_range() {
        Some((hunk_start, hunk_end)) => {
            if hunk_end < start {
                start - hunk_end
            } else {
                hunk_start.saturating_sub(end)
            }
        }
        None => {
            if hunk.old_start < start {
                start - hunk.old_start
            } else {
                hunk.old_start.saturating_sub(end)
            }
        }
    }
}

fn count_changed_lines(ranges: &[ChangedRange]) -> usize {
    ranges
        .iter()
        .filter(|range| range.kind != "added" && range.kind != "binary")
        .map(|range| {
            usize::try_from(
                u64::from(range.end_line)
                    .saturating_sub(u64::from(range.start_line))
                    .saturating_add(1),
            )
            .unwrap_or(usize::MAX)
        })
        .fold(0usize, usize::saturating_add)
}

fn expand_changed_lines(ranges: &[ChangedRange]) -> (Vec<u32>, bool) {
    let mut lines = Vec::new();
    let mut truncated = false;
    for range in ranges {
        if range.kind == "added" || range.kind == "binary" {
            continue;
        }
        for line in range.start_line..=range.end_line {
            if lines.len() >= MAX_CHANGED_LINES {
                truncated = true;
                break;
            }
            lines.push(line);
        }
        if truncated {
            break;
        }
    }
    lines.sort_unstable();
    lines.dedup();
    (lines, truncated)
}

fn apply_changed_ranges(result: &mut ClaimCitationResult, mut ranges: Vec<ChangedRange>) {
    let total_ranges = ranges.len();
    let total_lines = count_changed_lines(&ranges);
    let ranges_truncated = total_ranges > MAX_CHANGED_RANGES;
    ranges.truncate(MAX_CHANGED_RANGES);
    let (lines, stopped) = expand_changed_lines(&ranges);
    let lines_truncated = ranges_truncated || stopped || total_lines > lines.len();
    result.changed_ranges = ranges;
    result.changed_ranges_total = total_ranges;
    result.changed_ranges_truncated = ranges_truncated;
    result.changed_lines = lines;
    result.changed_lines_total = total_lines;
    result.changed_lines_truncated = lines_truncated;
}

fn base_result(
    index: usize,
    claim: &CitationClaim,
    base_commit: Option<&str>,
) -> ClaimCitationResult {
    ClaimCitationResult {
        id: claim.id.clone(),
        index,
        file: claim.file.clone(),
        start_line: claim.start_line,
        end_line: claim.end_line,
        rev: claim.rev.clone(),
        claim: claim.clone(),
        comparable: true,
        not_comparable: false,
        status: String::new(),
        direct: false,
        nearby: false,
        reason: None,
        detail: None,
        renamed_to: None,
        base_commit: base_commit.map(str::to_owned),
        claim_commit: None,
        changed_ranges: Vec::new(),
        changed_ranges_total: 0,
        changed_ranges_truncated: false,
        changed_lines: Vec::new(),
        changed_lines_total: 0,
        changed_lines_truncated: false,
    }
}

fn evaluate_changed_claim(
    index: usize,
    claim: &CitationClaim,
    base_commit: &str,
    diffs: &BTreeMap<String, FileDiff>,
    context: u32,
) -> Option<ClaimCitationResult> {
    let diff = diffs.get(&claim.file)?;
    let mut direct_ranges = Vec::new();
    let mut nearby_ranges = Vec::new();
    for hunk in &diff.hunks {
        if hunk_is_direct(claim.start_line, claim.end_line, hunk) {
            direct_ranges.push(range_from_hunk(
                &diff.old_path,
                diff.new_path.as_deref(),
                hunk,
            ));
        } else if context > 0 && hunk_distance(claim.start_line, claim.end_line, hunk) <= context {
            nearby_ranges.push(range_from_hunk(
                &diff.old_path,
                diff.new_path.as_deref(),
                hunk,
            ));
        }
    }
    let mut result = base_result(index, claim, Some(base_commit));
    match diff.status {
        FileDiffStatus::Deleted => {
            result.comparable = true;
            result.status = "direct".to_owned();
            result.direct = true;
            result.reason = Some("removed".to_owned());
            if direct_ranges.is_empty() {
                direct_ranges.push(ChangedRange {
                    file: diff.old_path.clone(),
                    new_file: None,
                    start_line: claim.start_line,
                    end_line: claim.end_line,
                    new_start_line: None,
                    new_end_line: None,
                    kind: "removed".to_owned(),
                });
            }
            apply_changed_ranges(&mut result, direct_ranges);
            Some(result)
        }
        FileDiffStatus::Renamed => {
            result.comparable = true;
            result.direct = true;
            result.renamed_to = diff.new_path.clone();
            if direct_ranges.is_empty() {
                direct_ranges.push(ChangedRange {
                    file: diff.old_path.clone(),
                    new_file: diff.new_path.clone(),
                    start_line: claim.start_line,
                    end_line: claim.end_line,
                    new_start_line: None,
                    new_end_line: None,
                    kind: "renamed".to_owned(),
                });
                result.reason = Some("renamed".to_owned());
            } else {
                result.reason = Some(
                    if direct_ranges.iter().all(|range| range.kind == "removed") {
                        "removed"
                    } else {
                        "changed"
                    }
                    .to_owned(),
                );
            }
            result.status = "direct".to_owned();
            apply_changed_ranges(&mut result, direct_ranges);
            Some(result)
        }
        FileDiffStatus::Modified => {
            if !direct_ranges.is_empty() {
                result.comparable = true;
                result.status = "direct".to_owned();
                result.direct = true;
                result.reason = Some(
                    if direct_ranges.iter().all(|range| range.kind == "removed") {
                        "removed"
                    } else {
                        "changed"
                    }
                    .to_owned(),
                );
                apply_changed_ranges(&mut result, direct_ranges);
                Some(result)
            } else if !nearby_ranges.is_empty() {
                result.comparable = true;
                result.status = "nearby".to_owned();
                result.nearby = true;
                result.reason = Some("nearby".to_owned());
                apply_changed_ranges(&mut result, nearby_ranges);
                Some(result)
            } else if diff.binary {
                result.comparable = true;
                result.status = "direct".to_owned();
                result.direct = true;
                result.reason = Some("binary".to_owned());
                apply_changed_ranges(
                    &mut result,
                    vec![ChangedRange {
                        file: diff.old_path.clone(),
                        new_file: diff.new_path.clone(),
                        start_line: claim.start_line,
                        end_line: claim.end_line,
                        new_start_line: None,
                        new_end_line: None,
                        kind: "binary".to_owned(),
                    }],
                );
                Some(result)
            } else {
                None
            }
        }
    }
}

fn resolve_cached_rev(
    repo: &GitRepo,
    reference: &str,
    cache: &mut BTreeMap<String, String>,
) -> Result<String, VerifyCitationsError> {
    if let Some(commit) = cache.get(reference) {
        return Ok(commit.clone());
    }
    let commit = resolve_commit_id(repo, reference)?;
    cache.insert(reference.to_owned(), commit.clone());
    Ok(commit)
}

/// Run a claims-file citation query.
pub fn run_claims(
    repo_root: &Path,
    options: &ClaimsCitationsOptions,
) -> Result<ClaimsCitationsReport, VerifyCitationsError> {
    let file_filter = options
        .file
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if file_filter.is_none() && options.changed.is_none() {
        return Err(VerifyCitationsError::InvalidQuery {
            detail: "citations with --claims requires --file PATH or --changed A..B".to_owned(),
        });
    }
    if options.lines.is_some() && file_filter.is_none() {
        return Err(VerifyCitationsError::InvalidQuery {
            detail: "--lines requires --file".to_owned(),
        });
    }
    if options.context.is_some() && options.changed.is_none() {
        return Err(VerifyCitationsError::InvalidQuery {
            detail: "--context requires --changed".to_owned(),
        });
    }
    let effective_context = options.context.unwrap_or(0);

    let claims = read_claims(&options.claims)?;
    let mode = if options.changed.is_some() {
        QueryMode::Changed
    } else {
        QueryMode::File
    };
    let mut results = Vec::new();
    let mut query = ClaimsCitationsQuery {
        kind: match mode {
            QueryMode::Changed => "changed",
            QueryMode::File => "file",
        }
        .to_owned(),
        file: file_filter.clone(),
        line_start: options.lines.map(|(start, _)| start),
        line_end: options.lines.map(|(_, end)| end),
        changed: options.changed.clone(),
        context: effective_context,
        base_commit: None,
        head_commit: None,
    };
    let mut notes = Vec::new();
    let mut rev_cache: BTreeMap<String, String> = BTreeMap::new();
    let passes_filter = |claim: &CitationClaim| {
        file_filter
            .as_deref()
            .is_none_or(|filter| file_matches(&claim.file, filter))
            && options.lines.is_none_or(|(line_start, line_end)| {
                ranges_overlap(claim.start_line, claim.end_line, line_start, line_end)
            })
    };
    // One status per claim (`ClaimScan.lean`): the facts are computed here,
    // the status and the summary by `core::claim_scan`.
    let mut facts: Vec<ClaimFacts> = Vec::with_capacity(claims.len());

    if let Some(changed) = options.changed.as_deref() {
        let (from_ref, to_ref) = parse_changed_range(changed)?;
        // Resolve the repository once (issue #153): a tracked subdirectory
        // diffs only its own subtree with root-relative paths; an untracked
        // root is refused rather than diffing the enclosing repository.
        let repo = GitRepo::for_root(repo_root).map_err(VerifyCitationsError::RepoRootUntracked)?;
        let base_commit = resolve_commit_id(&repo, &from_ref)?;
        let head_commit = resolve_commit_id(&repo, &to_ref)?;
        // An unindexed root (moved or removed since) is diffed when either
        // side contains it (`RepoScope.lean`).
        repo.admit_diff(&base_commit, &head_commit)
            .map_err(VerifyCitationsError::RepoRootUntracked)?;
        rev_cache.insert(from_ref, base_commit.clone());
        rev_cache.insert(to_ref, head_commit.clone());
        rev_cache.insert(base_commit.clone(), base_commit.clone());
        rev_cache.insert(head_commit.clone(), head_commit.clone());
        // Only claims that pass `--file`/`--lines` have their `rev` resolved
        // (`ClaimScan.lean`, `filtered_ignores_rev`): a bad `rev` on a
        // filtered claim cannot abort the query.
        for claim in claims.iter().filter(|claim| passes_filter(claim)) {
            if let Some(rev) = claim.rev.as_deref() {
                resolve_cached_rev(&repo, rev, &mut rev_cache)?;
            }
        }
        query.base_commit = Some(base_commit.clone());
        query.head_commit = Some(head_commit.clone());
        notes.push(
            "claims without a rev are compared as if their line numbers were cited at base revision A"
                .to_owned(),
        );
        notes.push(
            "results report changed-line overlap only; they do not assert that a claim is wrong"
                .to_owned(),
        );
        notes.push(
            "binary modifications are reported as file-level direct hits with changed_ranges kind \"binary\""
                .to_owned(),
        );

        let output = repo
            .command()
            .args([
                "--literal-pathspecs",
                "-c",
                "core.quotePath=false",
                "diff",
                "--find-renames",
                "--raw",
                "-z",
                "--patch",
                "--unified=0",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                &base_commit,
                &head_commit,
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
        let diffs = root_relative_diffs(&repo, parse_diff(&output.stdout)?);
        // A diff never mentions lines that do not exist, so each compared
        // claim is looked up at `A` first. Other claims need no lookup
        // (`location_matters_only_when_compared`).
        let compared: BTreeSet<&str> = claims
            .iter()
            .filter(|claim| {
                passes_filter(claim)
                    && claim
                        .rev
                        .as_deref()
                        .is_none_or(|rev| rev_cache.get(rev) == Some(&base_commit))
            })
            .map(|claim| claim.file.as_str())
            .collect();
        let line_counts = line_counts_at(&repo, &base_commit, &compared)?;

        for (index, claim) in claims.iter().enumerate() {
            let mut claim_facts = ClaimFacts {
                passes_filter: passes_filter(claim),
                rev_comparable: true,
                ..ClaimFacts::default()
            };
            let claim_commit = match claim.rev.as_deref() {
                Some(rev) if claim_facts.passes_filter => {
                    Some(resolve_cached_rev(&repo, rev, &mut rev_cache)?)
                }
                _ => None,
            };
            if let Some(commit) = &claim_commit {
                claim_facts.rev_comparable = *commit == base_commit;
            }
            let is_compared = claim_facts.passes_filter && claim_facts.rev_comparable;
            if is_compared {
                let lines = line_counts[&claim.file].as_ref().ok().copied();
                claim_facts.at_base = locate_at_base(lines, claim.start_line, claim.end_line);
            }
            let evaluated = if is_compared && claim_facts.at_base == BaseLocation::Found {
                evaluate_changed_claim(index, claim, &base_commit, &diffs, effective_context)
            } else {
                None
            };
            if let Some(result) = &evaluated {
                claim_facts.direct = result.direct;
                claim_facts.nearby = result.nearby;
            }
            facts.push(claim_facts);
            match claim_status(mode, claim_facts) {
                ClaimStatus::NotComparable => {
                    let commit = claim_commit.expect("only a claim rev can be not comparable");
                    let rev = claim.rev.as_deref().unwrap_or_default();
                    let mut result = base_result(index, claim, Some(&base_commit));
                    result.comparable = false;
                    result.not_comparable = true;
                    result.status = "not_comparable".to_owned();
                    result.claim_commit = Some(commit.clone());
                    result.reason = Some("revMismatch".to_owned());
                    result.detail = Some(format!(
                        "claim rev {rev:?} resolves to {commit}, but base A resolves to {base_commit}"
                    ));
                    results.push(result);
                }
                ClaimStatus::NotFound => {
                    let mut result = base_result(index, claim, Some(&base_commit));
                    result.status = "not_found".to_owned();
                    result.claim_commit = claim_commit;
                    let (reason, detail) = match &line_counts[&claim.file] {
                        Err(detail) => (DropReason::FileMissing, detail.clone()),
                        Ok(lines) => (
                            DropReason::RangeInvalid,
                            format!(
                                "cited lines {}..={} do not exist at commit {}: the file has {lines} line(s)",
                                claim.start_line,
                                claim.end_line,
                                short_commit(&base_commit)
                            ),
                        ),
                    };
                    result.reason = Some(reason.as_str().to_owned());
                    result.detail = Some(detail);
                    results.push(result);
                }
                ClaimStatus::Direct | ClaimStatus::Nearby => {
                    let mut result = evaluated.expect("a hit has an evaluated result");
                    result.claim_commit = claim_commit;
                    results.push(result);
                }
                ClaimStatus::Filtered | ClaimStatus::Unchanged | ClaimStatus::Matched => {}
            }
        }
    } else {
        // Claims excluded by the filters never have their `rev` resolved
        // (`filtered_ignores_rev`).
        if claims
            .iter()
            .any(|claim| claim.rev.is_some() && passes_filter(claim))
        {
            let repo =
                GitRepo::for_root(repo_root).map_err(VerifyCitationsError::RepoRootUntracked)?;
            for claim in claims.iter().filter(|claim| passes_filter(claim)) {
                if let Some(rev) = claim.rev.as_deref() {
                    resolve_cached_rev(&repo, rev, &mut rev_cache)?;
                }
            }
        }
        notes.push("results match claims by cited file and optional line-range overlap".to_owned());
        for (index, claim) in claims.iter().enumerate() {
            let claim_facts = ClaimFacts {
                passes_filter: passes_filter(claim),
                rev_comparable: true,
                ..ClaimFacts::default()
            };
            facts.push(claim_facts);
            if claim_status(mode, claim_facts) != ClaimStatus::Matched {
                continue;
            }
            let mut result = base_result(index, claim, None);
            result.comparable = true;
            result.status = "matched".to_owned();
            result.reason = Some("file".to_owned());
            if let Some(rev) = claim.rev.as_deref() {
                result.claim_commit = rev_cache.get(rev).cloned();
            }
            results.push(result);
        }
    }

    results.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then_with(|| left.start_line.cmp(&right.start_line))
            .then_with(|| left.end_line.cmp(&right.end_line))
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left.index.cmp(&right.index))
    });
    let counts = summarize(mode, &facts);
    let summary = ClaimsCitationsSummary {
        checked: counts.checked,
        matched: counts.matched,
        direct: counts.direct,
        nearby: counts.nearby,
        not_comparable: counts.not_comparable,
        not_found: counts.not_found,
        unchanged: counts.unchanged,
        filtered: counts.filtered,
    };
    debug_assert_eq!(
        summary.matched + summary.not_comparable + summary.not_found,
        results.len()
    );
    let total = results.len();
    let offset = options.offset.min(total);
    let limit = options.limit.clamp(1, MAX_QUERY_LIMIT);
    let page: Vec<ClaimCitationResult> = results.into_iter().skip(offset).take(limit).collect();
    let returned = page.len();
    Ok(ClaimsCitationsReport {
        mode: MODE.to_owned(),
        query,
        summary,
        total,
        returned,
        offset,
        truncated: total > offset.saturating_add(returned),
        results: page,
        notes,
    })
}
