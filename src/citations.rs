//! Claim-list citation queries for `nasca citations --claims` (issue #144).
//!
//! This is the no-workspace companion to the workspace contract query
//! `nasca_citations` / `nasca citations --file ...` (without `--claims`). It
//! reads the same claims JSON array that `nasca verify-citations` reads and
//! answers two questions without opening a spec, `.nasca/`, or a workspace:
//!
//! - `--file PATH [--lines START-END]`: which claims cite this file (and
//!   overlap this line range)?
//! - `--changed A..B [--context N]`: which claims cite lines that changed,
//!   were removed, or moved to a renamed file between commits `A` and `B`?
//!
//! For `--changed`, claim line numbers are interpreted as lines at `A`. A
//! claim with an explicit `rev` that resolves to a different commit is
//! reported as `not_comparable` rather than silently skipped; a claim without
//! `rev` is compared as if it were cited at `A` (documented behavior). The
//! diff is a single `git diff --find-renames --unified=0` process for the
//! whole commit range (no per-file git process). Output reports overlap only:
//! a hit does not assert that the claim is wrong.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app::git_command;
use crate::query::MAX_QUERY_LIMIT;
use crate::verify_citations::{
    CitationClaim, VerifyCitationsError, resolve_commit, validate_claim_path,
};

/// Report mode tag emitted in JSON.
pub const MODE: &str = "citations";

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
    /// Number of surrounding lines considered a nearby hit.
    pub context: u32,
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
            context: 0,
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
    /// Range kind: `changed`, `removed`, `added`, or `renamed`.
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
    /// `direct`, `nearby`, `not_comparable`, or `matched` (file filter).
    pub status: String,
    /// Whether a changed/removed/renamed line directly overlaps the claim.
    pub direct: bool,
    /// Whether a change only lands within the requested context distance.
    pub nearby: bool,
    /// Machine-readable outcome reason (`changed`, `removed`, `renamed`,
    /// `nearby`, `revMismatch`, `revUnresolved`, `file`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Human-readable detail for not-comparable entries.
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
    /// Changed/removed/added/renamed ranges relevant to this claim.
    #[serde(default)]
    pub changed_ranges: Vec<ChangedRange>,
    /// Old-file line numbers changed/removed for this claim (bounded).
    #[serde(default)]
    pub changed_lines: Vec<u32>,
}

/// Counts for a claims citation report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClaimsCitationsSummary {
    /// Total claims read from the claims file.
    pub checked: usize,
    /// Claims matching the file filter or changed-range direct/nearby hits.
    pub matched: usize,
    /// Claims with a direct changed/removed/renamed hit.
    pub direct: usize,
    /// Claims returned only because a change is within the context distance.
    pub nearby: usize,
    /// Claims whose explicit `rev` could not be compared with `A`.
    pub not_comparable: usize,
    /// Claims with no reported overlap/change.
    pub unchanged: usize,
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
}

#[derive(Debug, Default)]
struct PendingDiff {
    old_path: Option<String>,
    new_path: Option<String>,
    rename_from: Option<String>,
    rename_to: Option<String>,
    deleted_hint: bool,
    added_hint: bool,
    hunks: Vec<DiffHunk>,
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

fn parse_diff_path(raw: &str) -> String {
    let raw = raw.trim_end_matches('\r');
    let raw = raw.split('\t').next().unwrap_or(raw);
    if let Some(stripped) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(stripped.len());
        let mut chars = stripped.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
        out
    } else {
        raw.to_owned()
    }
}

fn strip_prefix_path(path: &str, prefix: &str) -> String {
    path.strip_prefix(prefix).unwrap_or(path).to_owned()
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

fn finish_pending_diff(pending: PendingDiff, diffs: &mut BTreeMap<String, FileDiff>) {
    let old_path = pending.old_path.or(pending.rename_from);
    let new_path = pending.new_path.or(pending.rename_to);
    let Some(old_path) = old_path else {
        // Added files have no base-side lines for claims at A to cite.
        return;
    };
    let (status, new_path) = match new_path {
        None => (FileDiffStatus::Deleted, None),
        Some(new_path) if new_path != old_path => (FileDiffStatus::Renamed, Some(new_path)),
        Some(_) if pending.deleted_hint => (FileDiffStatus::Deleted, None),
        Some(new_path) => (FileDiffStatus::Modified, Some(new_path)),
    };
    if pending.added_hint && status == FileDiffStatus::Modified {
        return;
    }
    diffs.insert(
        old_path.clone(),
        FileDiff {
            old_path,
            new_path,
            status,
            hunks: pending.hunks,
        },
    );
}

fn parse_diff(stdout: &[u8]) -> BTreeMap<String, FileDiff> {
    let text = String::from_utf8_lossy(stdout);
    let mut diffs = BTreeMap::new();
    let mut current: Option<PendingDiff> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(pending) = current.take() {
                finish_pending_diff(pending, &mut diffs);
            }
            let mut pending = PendingDiff::default();
            // Fallback paths for binary/mode-only diffs that carry no
            // `---`/`+++` headers. Quoted paths with spaces are handled by
            // the explicit headers/rename lines when present.
            if !rest.contains('"') && !rest.contains('\t') {
                let mut parts = rest.split(' ');
                if let (Some(old), Some(new), None) = (parts.next(), parts.next(), parts.next()) {
                    if let Some(old) = old.strip_prefix("a/") {
                        pending.old_path = Some(old.to_owned());
                    }
                    if let Some(new) = new.strip_prefix("b/") {
                        pending.new_path = Some(new.to_owned());
                    }
                }
            }
            current = Some(pending);
            continue;
        }
        let Some(pending) = current.as_mut() else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("rename from ") {
            pending.rename_from = Some(parse_diff_path(rest));
        } else if let Some(rest) = line.strip_prefix("rename to ") {
            pending.rename_to = Some(parse_diff_path(rest));
        } else if let Some(rest) = line.strip_prefix("--- ") {
            let path = parse_diff_path(rest);
            pending.old_path = (path != "/dev/null").then(|| strip_prefix_path(&path, "a/"));
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            let path = parse_diff_path(rest);
            pending.new_path = (path != "/dev/null").then(|| strip_prefix_path(&path, "b/"));
        } else if line.starts_with("new file mode ") {
            pending.added_hint = true;
        } else if line.starts_with("deleted file mode ") {
            pending.deleted_hint = true;
        } else if let Some(hunk) = parse_hunk_header(line) {
            pending.hunks.push(hunk);
        }
    }
    if let Some(pending) = current.take() {
        finish_pending_diff(pending, &mut diffs);
    }
    diffs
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
        if claim.id.is_empty() {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: None,
                detail: "id must not be empty".to_owned(),
            });
        }
        if !seen.insert(claim.id.clone()) {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: Some(claim.id.clone()),
                detail: "duplicate claim id".to_owned(),
            });
        }
        validate_claim_path(&claim.file).map_err(|detail| VerifyCitationsError::InvalidPath {
            index,
            id: claim.id.clone(),
            file: claim.file.clone(),
            detail,
        })?;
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

fn changed_lines_from_ranges(ranges: &[ChangedRange]) -> Vec<u32> {
    const MAX_EXPANDED: usize = 10_000;
    let mut lines = Vec::new();
    for range in ranges {
        if range.kind == "added" {
            continue;
        }
        for line in range.start_line..=range.end_line {
            if lines.len() >= MAX_EXPANDED {
                break;
            }
            lines.push(line);
        }
    }
    lines.sort_unstable();
    lines.dedup();
    lines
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
        changed_lines: Vec::new(),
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
            result.changed_ranges = direct_ranges;
            result.changed_lines = changed_lines_from_ranges(&result.changed_ranges);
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
            result.changed_ranges = direct_ranges;
            result.changed_lines = changed_lines_from_ranges(&result.changed_ranges);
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
                result.changed_ranges = direct_ranges;
                result.changed_lines = changed_lines_from_ranges(&result.changed_ranges);
                Some(result)
            } else if !nearby_ranges.is_empty() {
                result.comparable = true;
                result.status = "nearby".to_owned();
                result.nearby = true;
                result.reason = Some("nearby".to_owned());
                result.changed_ranges = nearby_ranges;
                result.changed_lines = changed_lines_from_ranges(&result.changed_ranges);
                Some(result)
            } else {
                None
            }
        }
    }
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
    if options.context > 0 && options.changed.is_none() {
        return Err(VerifyCitationsError::InvalidQuery {
            detail: "--context requires --changed".to_owned(),
        });
    }

    let claims = read_claims(&options.claims)?;
    let mut results = Vec::new();
    let mut query = ClaimsCitationsQuery {
        kind: if options.changed.is_some() {
            "changed".to_owned()
        } else {
            "file".to_owned()
        },
        file: file_filter.clone(),
        line_start: options.lines.map(|(start, _)| start),
        line_end: options.lines.map(|(_, end)| end),
        changed: options.changed.clone(),
        context: options.context,
        base_commit: None,
        head_commit: None,
    };
    let mut notes = Vec::new();

    if let Some(changed) = options.changed.as_deref() {
        let (from_ref, to_ref) = parse_changed_range(changed)?;
        let base_commit = resolve_commit(repo_root, &from_ref)?;
        let head_commit = resolve_commit(repo_root, &to_ref)?;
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

        let output = git_command(repo_root)
            .args([
                "-c",
                "core.quotePath=false",
                "diff",
                "--find-renames",
                "--unified=0",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                &base_commit,
                &head_commit,
            ])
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
        let diffs = parse_diff(&output.stdout);

        for (index, claim) in claims.iter().enumerate() {
            if let Some(filter) = file_filter.as_deref()
                && !file_matches(&claim.file, filter)
            {
                continue;
            }
            if let Some((line_start, line_end)) = options.lines
                && !ranges_overlap(claim.start_line, claim.end_line, line_start, line_end)
            {
                continue;
            }
            if let Some(rev) = claim.rev.as_deref() {
                match resolve_commit(repo_root, rev) {
                    Ok(commit) if commit != base_commit => {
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
                        continue;
                    }
                    Ok(commit) => {
                        if let Some(result) = evaluate_changed_claim(
                            index,
                            claim,
                            &base_commit,
                            &diffs,
                            options.context,
                        ) {
                            let mut result = result;
                            result.claim_commit = Some(commit);
                            results.push(result);
                        }
                    }
                    Err(err @ VerifyCitationsError::InvalidGitRef { .. }) => {
                        let mut result = base_result(index, claim, Some(&base_commit));
                        result.comparable = false;
                        result.not_comparable = true;
                        result.status = "not_comparable".to_owned();
                        result.reason = Some("revUnresolved".to_owned());
                        result.detail = Some(err.to_string());
                        results.push(result);
                    }
                    Err(err) => return Err(err),
                }
            } else if let Some(result) =
                evaluate_changed_claim(index, claim, &base_commit, &diffs, options.context)
            {
                results.push(result);
            }
        }
    } else {
        notes.push("results match claims by cited file and optional line-range overlap".to_owned());
        for (index, claim) in claims.iter().enumerate() {
            if let Some(filter) = file_filter.as_deref()
                && !file_matches(&claim.file, filter)
            {
                continue;
            }
            if let Some((line_start, line_end)) = options.lines
                && !ranges_overlap(claim.start_line, claim.end_line, line_start, line_end)
            {
                continue;
            }
            let mut result = base_result(index, claim, None);
            result.comparable = true;
            result.status = "matched".to_owned();
            result.reason = Some("file".to_owned());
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
    let summary = ClaimsCitationsSummary {
        checked: claims.len(),
        matched: results
            .iter()
            .filter(|result| result.direct || result.nearby || result.status == "matched")
            .count(),
        direct: results.iter().filter(|result| result.direct).count(),
        nearby: results.iter().filter(|result| result.nearby).count(),
        not_comparable: results.iter().filter(|result| !result.comparable).count(),
        unchanged: 0,
    };
    let mut summary = summary;
    summary.unchanged = summary
        .checked
        .saturating_sub(summary.matched.saturating_add(summary.not_comparable));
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
