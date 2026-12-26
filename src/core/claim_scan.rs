//! Pure claims-query accounting and repository-wide symbol-scan eligibility.
//!
//! Mirrors `formal/NascaProofs/ClaimScan.lean` rule for rule:
//!
//! - [`claim_status`] / [`summarize`]: the one status each claim gets in
//!   `nasca citations --claims`, and summary counts that add up
//!   (`checked = matched + not_comparable + not_found + unchanged +
//!   filtered`). Claims excluded by `--file`/`--lines` are `filtered`, never
//!   `unchanged`.
//! - [`locate_at_base`]: whether a claim's lines exist at base `A`. A claim
//!   that is not there is `not_found`, never `unchanged` (issue #176).
//! - [`symbol_scan_eligible`] / [`first_symbol_hit`]: which files may report
//!   a symbol `elsewhere_in_repo` in `nasca verify-citations`. A file is
//!   eligible unless it has no extension or a prose, markup, data or
//!   configuration extension ([`PROSE_OR_DATA_EXTENSIONS`]); the cited
//!   file's own extension is always eligible. Extensions are compared
//!   ASCII-lowercased ([`normalized_extension`]).
//! - [`scan_skip`] / [`search_answer`] / [`symbol_answer`] /
//!   [`snippet_search`]: which files a repository-wide search does not read,
//!   and what it may say after skipping some (issue #177).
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

/// Where a claim's lines are at base `A`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BaseLocation {
    /// The file exists at `A` and has every cited line.
    #[default]
    Found,
    /// `A` has no regular file at the cited path.
    FileMissing,
    /// The file exists at `A` but does not have the cited lines.
    RangeInvalid,
}

/// Locate lines `start..=stop` at base `A`. `lines` is the line count of the
/// cited path at `A`, or `None` when `A` has no regular file there.
#[must_use]
pub fn locate_at_base(lines: Option<u32>, start: u32, stop: u32) -> BaseLocation {
    match lines {
        None => BaseLocation::FileMissing,
        Some(count) if 1 <= start && start <= stop && stop <= count => BaseLocation::Found,
        Some(_) => BaseLocation::RangeInvalid,
    }
}

/// What Rust computes for one claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClaimFacts {
    /// The claim passes `--file` and `--lines`.
    pub passes_filter: bool,
    /// The claim has no `rev`, or its `rev` resolves to base `A`.
    pub rev_comparable: bool,
    /// Where the claim's lines are at `A`. It matters only for a claim that
    /// passes the filter and is comparable.
    pub at_base: BaseLocation,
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
    /// The cited file or lines do not exist at `A`.
    NotFound,
    /// A change overlaps the claim.
    Direct,
    /// A change is within the context distance.
    Nearby,
    /// Considered in `--changed` mode, comparable, its lines exist
    /// at `A`, no overlap.
    Unchanged,
}

/// A claim's status: filters first, then revision comparability, then whether
/// its lines exist at `A`, then direct before nearby overlap.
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
            } else if claim.at_base != BaseLocation::Found {
                ClaimStatus::NotFound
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
    /// Claims whose file or lines do not exist at `A`.
    pub not_found: usize,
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
            ClaimStatus::NotFound => self.not_found += 1,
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

/// Extensions of prose, markup, data and configuration formats
/// (lower-case, sorted). A symbol mentioned in one of these is not defined
/// there (`proseOrDataExtensions` in the model).
pub const PROSE_OR_DATA_EXTENSIONS: &[&str] = &[
    "adoc",
    "asciidoc",
    "cfg",
    "conf",
    "csv",
    "diff",
    "htm",
    "html",
    "ini",
    "ipynb",
    "json",
    "json5",
    "jsonc",
    "jsonl",
    "lock",
    "log",
    "markdown",
    "md",
    "mdown",
    "mdx",
    "mkd",
    "ndjson",
    "org",
    "patch",
    "pdf",
    "properties",
    "rst",
    "rtf",
    "sum",
    "svg",
    "tex",
    "text",
    "toml",
    "tsv",
    "txt",
    "xml",
    "yaml",
    "yml",
];

/// A path's extension as the model sees it: `Path::extension`,
/// ASCII-lowercased; `None` for no extension, a dotfile, or a non-UTF-8
/// extension. (Lower-casing is the Rust side of the model's boundary.)
#[must_use]
pub fn normalized_extension(path: &str) -> Option<String> {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
}

/// Whether a file may produce a repository-wide symbol hit for a symbol
/// cited from files with extensions `cited` (both already normalized).
#[must_use]
pub fn symbol_scan_eligible(extension: Option<&str>, cited: &[Option<&str>]) -> bool {
    match extension {
        None => false,
        Some(extension) => {
            cited.contains(&Some(extension)) || !PROSE_OR_DATA_EXTENSIONS.contains(&extension)
        }
    }
}

/// Why a repository-wide search does not read a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// The file is larger than the size limit.
    TooLarge,
    /// The file has a NUL byte.
    Binary,
}

impl SkipReason {
    /// Stable snake_case spelling used in JSON and human output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Binary => "binary",
        }
    }
}

/// Whether a file of `size` bytes is above the limit; a limit of `0` is no
/// limit.
#[must_use]
pub const fn over_size_limit(limit: u64, size: u64) -> bool {
    limit != 0 && size > limit
}

/// Whether a search skips a file, and why. Size is decided first: a file
/// above the limit is never opened.
#[must_use]
pub const fn scan_skip(limit: u64, size: u64, has_nul: bool) -> Option<SkipReason> {
    if over_size_limit(limit, size) {
        Some(SkipReason::TooLarge)
    } else if has_nul {
        Some(SkipReason::Binary)
    } else {
        None
    }
}

/// How many files a search skipped, by reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkipCounts {
    /// Files larger than the size limit.
    pub too_large: usize,
    /// Files with a NUL byte.
    pub binary: usize,
}

impl SkipCounts {
    /// Count one skipped file.
    pub fn add(&mut self, reason: SkipReason) {
        match reason {
            SkipReason::TooLarge => self.too_large += 1,
            SkipReason::Binary => self.binary += 1,
        }
    }

    /// All skipped files.
    #[must_use]
    pub const fn total(self) -> usize {
        self.too_large + self.binary
    }
}

impl FromIterator<SkipReason> for SkipCounts {
    fn from_iter<I: IntoIterator<Item = SkipReason>>(reasons: I) -> Self {
        let mut counts = Self::default();
        for reason in reasons {
            counts.add(reason);
        }
        counts
    }
}

/// What a repository-wide search says about one symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchAnswer<T> {
    /// The symbol is here.
    Found(T),
    /// Every file it could be reported in was read, and none has it.
    Absent,
    /// It was not found, but the search skipped these files.
    Incomplete(SkipCounts),
}

/// The answer from a search's first hit and the files it skipped.
#[must_use]
pub fn search_answer<T>(hit: Option<T>, skipped: SkipCounts) -> SearchAnswer<T> {
    match hit {
        Some(hit) => SearchAnswer::Found(hit),
        None if skipped.total() == 0 => SearchAnswer::Absent,
        None => SearchAnswer::Incomplete(skipped),
    }
}

/// A file that a claim about the symbol cites. It was read in full before the
/// search, whatever its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedFile<P> {
    /// Path (or an opaque path id).
    pub path: P,
    /// Normalized extension ([`normalized_extension`]).
    pub extension: Option<String>,
}

/// One file visited by the repository-wide scan, in tree order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry<P> {
    /// Path (or an opaque path id).
    pub path: P,
    /// Normalized extension ([`normalized_extension`]).
    pub extension: Option<String>,
    /// Size in bytes.
    pub size: u64,
    /// Whether the file has a NUL byte.
    pub has_nul: bool,
    /// Whether the symbol occurs in the file's code text.
    pub symbol_in_code: bool,
}

/// Whether the scan looks for a symbol in a file: no claim about the symbol
/// cites it, and its extension is eligible.
#[must_use]
pub fn may_hit<P: PartialEq>(cited: &[CitedFile<P>], path: &P, extension: Option<&str>) -> bool {
    let extensions: Vec<Option<&str>> =
        cited.iter().map(|file| file.extension.as_deref()).collect();
    !cited.iter().any(|file| file.path == *path) && symbol_scan_eligible(extension, &extensions)
}

/// The first eligible file that is read and whose code contains the symbol.
///
/// This and [`symbol_answer`] are the per-symbol specification.
/// `verify-citations` resolves many symbols in one streaming pass over the
/// tree, reading and lexing each blob at most once, so it does not
/// materialize `ScanEntry` lists; for each symbol it stops at the first file,
/// in the same tree order, for which [`may_hit`] holds, [`scan_skip`] is
/// `None` and the symbol is in the code, which is what this function returns.
#[must_use]
pub fn first_symbol_hit<P: Clone + PartialEq>(
    limit: u64,
    cited: &[CitedFile<P>],
    entries: &[ScanEntry<P>],
) -> Option<P> {
    entries
        .iter()
        .find(|entry| {
            may_hit(cited, &entry.path, entry.extension.as_deref())
                && scan_skip(limit, entry.size, entry.has_nul).is_none()
                && entry.symbol_in_code
        })
        .map(|entry| entry.path.clone())
}

/// The answer for one symbol, with the files skipped among those the scan
/// would have looked in.
#[must_use]
pub fn symbol_answer<P: Clone + PartialEq>(
    limit: u64,
    cited: &[CitedFile<P>],
    entries: &[ScanEntry<P>],
) -> SearchAnswer<P> {
    let skipped = entries
        .iter()
        .filter(|entry| may_hit(cited, &entry.path, entry.extension.as_deref()))
        .filter_map(|entry| scan_skip(limit, entry.size, entry.has_nul))
        .collect();
    search_answer(first_symbol_hit(limit, cited, entries), skipped)
}

/// One regular file of the commit, for a snippet search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetEntry<P> {
    /// Path (or an opaque path id).
    pub path: P,
    /// Size in bytes.
    pub size: u64,
    /// Whether the file has a NUL byte.
    pub has_nul: bool,
    /// Whether the file has the snippet.
    pub has_snippet: bool,
}

/// The files a snippet was found in and the files that were skipped. When any
/// was skipped there may be more matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetSearch<P> {
    /// Files with the snippet, in tree order.
    pub hits: Vec<P>,
    /// Files the search did not read.
    pub skipped: SkipCounts,
}

/// Search every file but the cited one for a snippet. Like
/// [`symbol_answer`], the specification of the streaming pass.
#[must_use]
pub fn snippet_search<P: Clone + PartialEq>(
    limit: u64,
    cited: &P,
    entries: &[SnippetEntry<P>],
) -> SnippetSearch<P> {
    let others = || entries.iter().filter(|entry| entry.path != *cited);
    let skip = |entry: &SnippetEntry<P>| scan_skip(limit, entry.size, entry.has_nul);
    SnippetSearch {
        hits: others()
            .filter(|entry| skip(entry).is_none() && entry.has_snippet)
            .map(|entry| entry.path.clone())
            .collect(),
        skipped: others().filter_map(skip).collect(),
    }
}
