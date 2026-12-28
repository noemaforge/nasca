use super::*;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::core::citation::{CitationFacts, DropReason, SourceKind, VerifyResult, verify_element};
use crate::core::dependency::Dependency;
use crate::core::param_source;

/// Errors returned while constructing a [`CitationReader`].
#[derive(Debug)]
pub enum CitationError {
    /// `repo_root` could not be canonicalized (missing or unreadable).
    RepoRootInvalid {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The canonicalized `repo_root` is not a directory.
    RepoRootNotDirectory { path: PathBuf },
}

impl fmt::Display for CitationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepoRootInvalid { path, .. } => {
                write!(f, "repo root is missing or unreadable: {}", path.display())
            }
            Self::RepoRootNotDirectory { path } => {
                write!(f, "repo root is not a directory: {}", path.display())
            }
        }
    }
}

impl std::error::Error for CitationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RepoRootInvalid { source, .. } => Some(source),
            Self::RepoRootNotDirectory { .. } => None,
        }
    }
}

/// Concrete failure detail for one citation-gate rule, so the caller can log
/// the exact [`DropReason`] context required by blueprint §5.
///
/// The variants are ordered like the checks in
/// `core::citation::verify_element`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CitationFailure {
    /// The cited path is absolute (rule 1).
    AbsolutePath { cited: String },
    /// The cited path contains a `..` component (rule 1).
    ParentTraversal { cited: String },
    /// The cited path resolves through a symlink outside the repo root
    /// (rule 1).
    EscapingSymlink { cited: String, resolved: PathBuf },
    /// The cited path exists but is not a regular file (rule 1).
    NotARegularFile { resolved: PathBuf },
    /// The cited file does not exist, or a path component is missing or a
    /// symlink dangles (rule 1).
    FileMissing { cited: String },
    /// The cited file is repo-confined but could not be read (permissions).
    /// Fails closed at the `file_exists` stage so `drop_reason()` and the
    /// core gate agree on [`DropReason::FileMissing`].
    UnreadableFile { resolved: PathBuf, kind: ErrorKind },
    /// `1 <= start_line <= end_line <= total_lines` does not hold (rule 2).
    RangeInvalid {
        start_line: u32,
        end_line: u32,
        total_lines: usize,
    },
    /// `end_line - start_line` exceeds [`MAX_SPAN_LINE_DIFF`] (rule 2).
    SpanTooWide {
        start_line: u32,
        end_line: u32,
        diff: u32,
    },
    /// The snippet does not match the normalized span text (rule 3).
    SnippetMismatch { start_line: u32, end_line: u32 },
    /// The comment-stripped span does not contain the expected anchor
    /// (rule 5). The concrete expected-anchor detail is owned by the
    /// element-aware anchor layer.
    AnchorMismatch,
}

impl CitationFailure {
    /// The core [`DropReason`] this failure maps to.
    #[must_use]
    pub const fn drop_reason(&self) -> DropReason {
        match self {
            Self::AbsolutePath { .. }
            | Self::ParentTraversal { .. }
            | Self::EscapingSymlink { .. }
            | Self::NotARegularFile { .. }
            | Self::FileMissing { .. }
            | Self::UnreadableFile { .. } => DropReason::FileMissing,
            Self::RangeInvalid { .. } => DropReason::RangeInvalid,
            Self::SpanTooWide { .. } => DropReason::SpanTooWide,
            Self::SnippetMismatch { .. } => DropReason::SnippetMismatch,
            Self::AnchorMismatch => DropReason::AnchorMismatch,
        }
    }
}

impl fmt::Display for CitationFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AbsolutePath { cited } => write!(f, "cited path is absolute: {cited}"),
            Self::ParentTraversal { cited } => {
                write!(f, "cited path escapes the repo root via '..': {cited}")
            }
            Self::EscapingSymlink { cited, resolved } => write!(
                f,
                "cited path '{cited}' resolves outside the repo root: {}",
                resolved.display()
            ),
            Self::NotARegularFile { resolved } => {
                write!(
                    f,
                    "cited path is not a regular file: {}",
                    resolved.display()
                )
            }
            Self::FileMissing { cited } => write!(f, "cited file does not exist: {cited}"),
            Self::UnreadableFile { resolved, kind } => write!(
                f,
                "cited file could not be read ({kind}): {}",
                resolved.display()
            ),
            Self::RangeInvalid {
                start_line,
                end_line,
                total_lines,
            } => write!(
                f,
                "invalid line range {start_line}..={end_line} for a file with {total_lines} lines"
            ),
            Self::SpanTooWide {
                start_line,
                end_line,
                diff,
            } => write!(
                f,
                "cited span {start_line}..={end_line} exceeds the anti-gaming cap \
                 (end_line - start_line = {diff} > {MAX_SPAN_LINE_DIFF})"
            ),
            Self::SnippetMismatch {
                start_line,
                end_line,
            } => write!(
                f,
                "snippet does not match lines {start_line}..={end_line} after normalization"
            ),
            Self::AnchorMismatch => write!(
                f,
                "cited span does not contain the expected element anchor after comment stripping"
            ),
        }
    }
}

/// The outcome of checking one citation: the pure [`CitationFacts`] for the
/// core gate plus the concrete [`CitationFailure`] detail for logging.
///
/// Invariant: `failure` is `None` if and only if every fact holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationCheck {
    /// Boolean facts consumed by `core::citation::verify_element`.
    pub facts: CitationFacts,
    /// Concrete detail for the first failing rule, if any.
    pub failure: Option<CitationFailure>,
}

impl CitationCheck {
    /// Whether every checked fact holds (including the anchor when
    /// [`CitationReader::verify_citation`] was used).
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.facts.all()
    }

    /// The core [`DropReason`] for this check, or `None` when it passed.
    ///
    /// Derived from the core gate (`core::citation::verify_element`) so the
    /// boolean facts remain the single source of truth. Debug builds also
    /// assert that the [`CitationFailure`] detail maps to the same reason, so
    /// the detail and the core gate cannot drift apart.
    #[must_use]
    pub fn drop_reason(&self) -> Option<DropReason> {
        let derived = match verify_element(SourceKind::LlmDraft, self.facts) {
            VerifyResult::Kept(_) => None,
            VerifyResult::Dropped(reason) => Some(reason),
        };
        debug_assert_eq!(
            derived,
            self.failure.as_ref().map(CitationFailure::drop_reason),
            "failure detail and core gate disagree for {self:?}"
        );
        derived
    }
}

/// Why a declared dependency no longer verifies (issue #103).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DependencyStaleReason {
    /// The dependency file is missing, unreadable, or escapes the repository.
    FileMissing,
    /// The recorded range is malformed or outside the file.
    RangeInvalid,
    /// The recorded declaration text changed or disappeared.
    ContentMismatch,
}

impl DependencyStaleReason {
    /// Stable spelling used in stale/requeue reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileMissing => "fileMissing",
            Self::RangeInvalid => "rangeInvalid",
            Self::ContentMismatch => "contentMismatch",
        }
    }
}

/// Outcome of re-verifying one declared dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyOutcome {
    /// The recorded file/span still holds the recorded content.
    Unchanged,
    /// The exact recorded content moved within the same file: the dependency
    /// with its updated span.
    Relocated(Dependency),
    /// The dependency changed, disappeared, moved ambiguously, or its file is
    /// gone. `current` is the source text at the recorded range when readable.
    Stale {
        /// Why the dependency is stale.
        reason: DependencyStaleReason,
        /// Current text at the recorded range, when available.
        current: Option<String>,
    },
}

/// One cited file loaded once per reader and reused across citation checks.
#[derive(Debug)]
pub(super) struct CachedSource {
    pub(super) resolved: PathBuf,
    pub(super) content: Vec<u8>,
    pub(super) normalized: Vec<Vec<u8>>,
    /// The normalized lines under the rules of [`AnchorLanguage::Other`],
    /// scanned once for all citations of the file.
    pub(super) scanned: OnceLock<Vec<String>>,
    /// [`constraint_source`] of a Rust or Python file.
    pub(super) constraints: OnceLock<String>,
}

impl CachedSource {
    /// The text that shows an allowed value, a bound or a pattern.
    pub(super) fn constraint_text(&self, start: u32, end: u32) -> String {
        let language = anchor_language(&self.resolved);
        if !matches!(language, AnchorLanguage::Rust | AnchorLanguage::Python) {
            return self.anchor_text(start, end);
        }
        let source = self
            .constraints
            .get_or_init(|| constraint_source(&String::from_utf8_lossy(&self.content), language));
        source
            .split('\n')
            .skip((start as usize).saturating_sub(1))
            .take((end as usize + 1).saturating_sub(start as usize))
            .map(|line| line.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// [`anchor_text_for_span`] for a span that was checked to be in range.
    pub(super) fn anchor_text(&self, start: u32, end: u32) -> String {
        if let AnchorLanguage::Other(family) = anchor_language(&self.resolved) {
            let scanned = self
                .scanned
                .get_or_init(|| scan_file(family, &self.normalized));
            return join_trimmed(&scanned[(start - 1) as usize..end as usize]);
        }
        let full_text = String::from_utf8_lossy(&self.content);
        anchor_text_for_span(&self.resolved, &full_text, start, end)
    }

    /// Comment-stripped text of the entire file, reusing `scanned` for
    /// [`AnchorLanguage::Other`] files (issue #211).
    pub(super) fn full_anchor_text(&self) -> String {
        let language = anchor_language(&self.resolved);
        if let AnchorLanguage::Other(family) = language {
            let scanned = self
                .scanned
                .get_or_init(|| scan_file(family, &self.normalized));
            return join_trimmed(scanned);
        }
        let full_text = String::from_utf8_lossy(&self.content);
        strip_comments_in(&full_text, language)
    }
}

/// Reads cited spans from a repository, enforcing citation-gate rules 1–4
/// (repo confinement, line range, span cap, snippet match) and hosting the
/// rule-5 anchor extension point.
///
/// Successful file reads (raw bytes plus normalized lines) are cached per
/// cited path for the lifetime of the reader, so re-verification of many
/// elements in the same file avoids repeated filesystem reads and line
/// normalization.
///
/// # Cache snapshot semantics
///
/// The cache is a per-reader snapshot: after the first successful read of a
/// cited path, later checks through the same reader keep observing those
/// bytes even if the working-tree file changes. Missing or unreadable files
/// are never cached. Cloning a reader copies the current cache entries into an
/// independent cache (later invalidation of one clone does not affect the
/// other). Call [`CitationReader::invalidate`] for one cited path or
/// [`CitationReader::clear_cache`] for all paths when reusing a reader across
/// filesystem changes; a freshly constructed reader starts empty. All cache
/// access is synchronized by a mutex, so a reader can be shared across threads.
#[derive(Debug)]
pub struct CitationReader {
    /// Canonicalized repo root; every cited path must resolve inside it.
    pub(super) repo_root: PathBuf,
    /// Successful reads keyed by cited path.
    pub(super) cache: Mutex<BTreeMap<String, Arc<CachedSource>>>,
    /// Resolved Python module constants keyed by cited path. Follows the same
    /// per-reader snapshot semantics as `cache` (cleared by `invalidate` for
    /// the path and by `clear_cache` for all paths).
    pub(super) python_consts: Mutex<BTreeMap<String, Arc<PythonConstMap>>>,
    /// Cached repo-confined constant/default header bindings keyed by cited
    /// path (issue #211). Cleared on `invalidate` / `clear_cache`.
    pub(super) header_bindings: Mutex<BTreeMap<String, Arc<param_source::ExtractedBindings>>>,
    /// Number of actual (non-cached) Python const-map resolutions, for tests.
    #[cfg(test)]
    pub(super) python_const_resolutions: std::sync::atomic::AtomicUsize,
}

impl Clone for CitationReader {
    fn clone(&self) -> Self {
        let cache = self
            .cache
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default();
        let python_consts = self
            .python_consts
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default();
        let header_bindings = self
            .header_bindings
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default();
        Self {
            repo_root: self.repo_root.clone(),
            cache: Mutex::new(cache),
            python_consts: Mutex::new(python_consts),
            header_bindings: Mutex::new(header_bindings),
            #[cfg(test)]
            python_const_resolutions: std::sync::atomic::AtomicUsize::new(
                self.python_const_resolutions
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
        }
    }
}

impl CitationReader {
    /// Create a reader confined to `repo_root`.
    ///
    /// The root is canonicalized once so symlink-escaping checks compare
    /// canonical paths, even when the root itself sits behind symlinks (as
    /// temp directories often do).
    pub fn new(repo_root: impl AsRef<Path>) -> Result<Self, CitationError> {
        let raw = repo_root.as_ref();
        let canonical = fs::canonicalize(raw).map_err(|source| CitationError::RepoRootInvalid {
            path: raw.to_path_buf(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(CitationError::RepoRootNotDirectory { path: canonical });
        }
        Ok(Self {
            repo_root: canonical,
            cache: Mutex::new(BTreeMap::new()),
            python_consts: Mutex::new(BTreeMap::new()),
            header_bindings: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            python_const_resolutions: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// The canonicalized repo root every citation is confined to.
    #[must_use]
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Drop the cached read for one cited repo-relative path, if present.
    ///
    /// The next lookup of `cited` re-confines and re-reads the file from the
    /// working tree. Other cached paths are unaffected. This is a no-op when
    /// the path is not cached or is already missing.
    pub fn invalidate(&self, cited: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.remove(cited);
        }
        if let Ok(mut consts) = self.python_consts.lock() {
            consts.remove(cited);
        }
        // A changed file may supply constants to siblings or child packages.
        if let Ok(mut bindings) = self.header_bindings.lock() {
            bindings.clear();
        }
    }

    /// Drop every cached source read, so subsequent lookups re-read from the
    /// working tree. Thread-safe: concurrent readers synchronize on the cache
    /// mutex. If the mutex was poisoned, this is a no-op and future lookups
    /// fail closed to fresh reads rather than reusing stale cached data.
    pub fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
        if let Ok(mut consts) = self.python_consts.lock() {
            consts.clear();
        }
        if let Ok(mut bindings) = self.header_bindings.lock() {
            bindings.clear();
        }
    }

    /// Verify citation-gate rules 1–4 only (crate-internal test helper).
    ///
    /// `facts.anchor_matches` is reported as `true` when rules 1–4 pass
    /// because rule 5 is pending and owned by the element-aware anchor
    /// layer. To prevent callers from feeding these facts straight into
    /// `core::citation::verify_element` and silently keeping an `LlmDraft`
    /// without an anchor check, this method is test-only; real callers must
    /// go through [`Self::verify_citation`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn verify_facts(&self, citation: &Citation) -> CitationCheck {
        self.check(citation, None, true)
    }

    /// Verify the full citation gate: rules 1–4 plus the rule-5 anchor
    /// predicate over the comment-stripped span text.
    ///
    /// The predicate is only evaluated when rules 1–4 pass; a citation that
    /// already fails confinement, range, span cap or snippet comparison never
    /// reaches the anchor check.
    #[must_use]
    pub fn verify_citation(
        &self,
        citation: &Citation,
        anchor: AnchorPredicate<'_>,
    ) -> CitationCheck {
        let language_anchor = |text: &str, _language: AnchorLanguage| anchor(text);
        self.check(citation, Some(&language_anchor), true)
    }

    /// Verify the citation gate without a source snippet: repository
    /// confinement, line range, span cap, and (when an anchor predicate is
    /// supplied) rule 5 over the comment-stripped span text.
    ///
    /// `evidence.json` intentionally omits citation snippets (the sidecar
    /// contract keeps only `file`/`start_line`/`end_line`), so portable
    /// verification cannot compare source text. The returned
    /// [`CitationCheck::facts`] reports `snippet_matches: true` vacuously:
    /// no snippet was available to contradict. This proves the cited range
    /// exists and the anchor matches, not that the span text is unchanged
    /// since the citation was recorded.
    #[must_use]
    pub fn verify_citation_without_snippet(
        &self,
        citation: &Citation,
        anchor: Option<LanguageAnchorPredicate<'_>>,
    ) -> CitationCheck {
        self.check(citation, anchor, false)
    }
}

impl CitationReader {
    /// Find matching spans in the same confined file where this citation's
    /// exact normalized snippet text still appears.
    ///
    /// Used by assembly re-verification to detect a citation whose code merely
    /// moved (for example lines were inserted above it). The exact cited range
    /// is excluded, but a same-start span with a corrected `end_line` is
    /// reported when only the cited end was wrong. Candidates are returned
    /// nearest-first relative to the original `start_line`, then by ascending
    /// line. A snippet wider than the citation gate's span cap or a
    /// missing/unreadable/escaping file yields no candidates.
    #[must_use]
    pub fn relocate_citation(&self, citation: &Citation) -> Vec<Citation> {
        let Ok(cached) = self.load_source(&citation.file) else {
            return Vec::new();
        };
        let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
        relocate_in_lines(citation, &file_lines, MAX_SPAN_LINE_DIFF, false)
    }

    /// Re-verify one declared dependency span against the working tree
    /// (issue #103).
    ///
    /// The dependency is the source outside an element's own citation that its
    /// claim relies on (a type definition, helper, serialized-field `impl`,
    /// `$ref` target, or module declaration). Rules:
    ///
    /// - the file must be confined to the repository and readable
    ///   ([`DependencyOutcome::Stale`] with
    ///   [`DependencyStaleReason::FileMissing`] otherwise);
    /// - a recorded range must be positive and ordered
    ///   ([`DependencyStaleReason::RangeInvalid`]);
    /// - when a snippet was recorded, the source at the range must still equal
    ///   it. If it no longer does but the exact snippet occurs exactly once
    ///   elsewhere in the same file, the dependency is
    ///   [`DependencyOutcome::Relocated`] to the new range (mirroring citation
    ///   relocation); zero or several occurrences are stale
    ///   ([`DependencyStaleReason::ContentMismatch`]) rather than guessed;
    /// - a file-only dependency is unchanged as long as the file exists.
    ///
    /// Unlike a model citation, a dependency has no span cap: adapter-recorded
    /// declarations (a whole struct, a module block) may legitimately be
    /// longer than the anti-gaming citation cap.
    #[must_use]
    pub fn verify_dependency(&self, dependency: &Dependency) -> DependencyOutcome {
        if !dependency.is_valid() {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                current: None,
            };
        }
        let Ok(cached) = self.load_source(&dependency.file) else {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::FileMissing,
                current: None,
            };
        };
        let total = cached.normalized.len();
        let Some((start, end)) = dependency.span() else {
            // File-only dependency: existence is all that can be checked.
            return DependencyOutcome::Unchanged;
        };
        let start_index = start as usize - 1;
        let current = if start_index < total {
            let bounded_end = (end as usize).min(total).max(start as usize);
            Some(
                cached.normalized[start_index..bounded_end]
                    .iter()
                    .map(|line| String::from_utf8_lossy(line))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        } else {
            None
        };
        // A recorded range that extends past the end of the file is invalid,
        // whether or not a snippet was stored (review L3).
        if end as usize > total {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                current,
            };
        }
        let Some(snippet) = dependency.snippet.as_deref() else {
            return if current.is_some() {
                DependencyOutcome::Unchanged
            } else {
                DependencyOutcome::Stale {
                    reason: DependencyStaleReason::RangeInvalid,
                    current: None,
                }
            };
        };
        let snippet_lines = normalized_lines(snippet.as_bytes());
        if snippet_lines.is_empty() {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::RangeInvalid,
                current,
            };
        }
        if current.as_deref().is_some_and(|text| {
            normalized_lines(text.as_bytes())
                .iter()
                .eq(snippet_lines.iter())
        }) {
            return DependencyOutcome::Unchanged;
        }
        let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
        let span_lines = snippet_lines.len();
        if span_lines > file_lines.len() {
            return DependencyOutcome::Stale {
                reason: DependencyStaleReason::ContentMismatch,
                current,
            };
        }
        let mut starts: Vec<u32> = (0..=file_lines.len() - span_lines)
            .filter(|at| file_lines[*at..*at + span_lines] == snippet_lines[..])
            .map(|at| u32::try_from(at + 1).unwrap_or(u32::MAX))
            .collect();
        match starts.len() {
            1 => {
                let new_start = starts.pop().unwrap_or(start);
                let mut relocated = dependency.clone();
                relocated.start_line = Some(new_start);
                relocated.end_line =
                    Some(new_start.saturating_add(u32::try_from(span_lines - 1).unwrap_or(0)));
                DependencyOutcome::Relocated(relocated)
            }
            // Zero occurrences: the declaration changed or disappeared. Several:
            // ambiguous, so fail closed instead of guessing which one is ours.
            _ => DependencyOutcome::Stale {
                reason: DependencyStaleReason::ContentMismatch,
                current,
            },
        }
    }

    /// Current normalized source text occupying the citation's original line
    /// range, bounded by the file length. Returns `None` when the file is
    /// missing/unreadable/escaping or the range starts outside the file.
    #[must_use]
    pub fn source_span_text(&self, citation: &Citation) -> Option<String> {
        let cached = self.load_source(&citation.file).ok()?;
        let total = cached.normalized.len();
        let start = citation.start_line as usize;
        if start == 0 || start > total {
            return None;
        }
        let end = (citation.end_line as usize).min(total).max(start);
        let text = cached.normalized[start - 1..end]
            .iter()
            .map(|line| String::from_utf8_lossy(line))
            .collect::<Vec<_>>()
            .join("\n");
        Some(text)
    }

    /// Load (or reuse the cached) resolved file, raw content, and normalized
    /// lines for one cited path.
    pub(super) fn load_source(&self, cited: &str) -> Result<Arc<CachedSource>, CitationFailure> {
        if let Some(cached) = self
            .cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(cited).cloned())
        {
            return Ok(cached);
        }
        let resolved = self.confine(cited)?;
        let content = fs::read(&resolved).map_err(|error| CitationFailure::UnreadableFile {
            resolved: resolved.clone(),
            kind: error.kind(),
        })?;
        let normalized = normalized_lines(&content)
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect();
        let cached = Arc::new(CachedSource {
            resolved,
            content,
            normalized,
            scanned: OnceLock::new(),
            constraints: OnceLock::new(),
        });
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(cited.to_owned(), Arc::clone(&cached));
        }
        Ok(cached)
    }

    pub(super) fn check(
        &self,
        citation: &Citation,
        anchor: Option<LanguageAnchorPredicate<'_>>,
        verify_snippet: bool,
    ) -> CitationCheck {
        // Rule 1: repo confinement (absolute paths, `..` traversal,
        // escaping symlinks, existence and regular-file check), cached per
        // cited path by `load_source`.
        let cached = match self.load_source(&citation.file) {
            Ok(cached) => cached,
            Err(failure) => {
                return CitationCheck {
                    facts: CitationFacts {
                        file_exists: false,
                        range_valid: false,
                        span_within_cap: false,
                        snippet_matches: false,
                        anchor_matches: false,
                    },
                    failure: Some(failure),
                };
            }
        };
        let resolved = &cached.resolved;

        // Rules 2 and 3: range validity, anti-gaming span cap, and snippet
        // normalization/verbatim comparison.
        let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
        if let Err(check) = check_range_and_snippet(citation, &file_lines, verify_snippet) {
            return check;
        }
        let start = citation.start_line;
        let end = citation.end_line;
        // Rule 5 extension point (owned by the anchor layer): evaluate the
        // anchor predicate over the comment-stripped span text. With no
        // predicate (rules 1–4 only) the fact is reported as `true`,
        // pending the caller-owned anchor check.
        let anchor_matches = match anchor {
            None => true,
            Some(predicate) => {
                predicate(&cached.anchor_text(start, end), anchor_language(resolved))
            }
        };
        CitationCheck {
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
        }
    }

    /// Resolve a cited path to a canonical, repo-confined regular file
    /// (rule 1).
    ///
    /// Rejection order: absolute path, `..` component, missing path (or
    /// dangling symlink), symlink resolving outside the repo root
    /// (intermediate symlinked components included, because `canonicalize`
    /// resolves the whole chain), non-regular file.
    pub(super) fn confine(&self, cited: &str) -> Result<PathBuf, CitationFailure> {
        let relative = Path::new(cited);
        if relative.is_absolute() {
            return Err(CitationFailure::AbsolutePath {
                cited: cited.to_owned(),
            });
        }
        if relative
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(CitationFailure::ParentTraversal {
                cited: cited.to_owned(),
            });
        }
        let joined = self.repo_root.join(relative);
        let resolved = fs::canonicalize(&joined).map_err(|_| CitationFailure::FileMissing {
            cited: cited.to_owned(),
        })?;
        if !resolved.starts_with(&self.repo_root) {
            return Err(CitationFailure::EscapingSymlink {
                cited: cited.to_owned(),
                resolved,
            });
        }
        // `resolved` is canonical, so this cannot be a symlink itself.
        if !resolved.is_file() {
            return Err(CitationFailure::NotARegularFile { resolved });
        }
        Ok(resolved)
    }
}
