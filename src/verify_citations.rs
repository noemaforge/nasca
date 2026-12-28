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

use std::collections::BTreeSet;

use crate::core::claim_scan::{CitedFile, may_hit, normalized_extension};

mod batch;
mod claims;
mod git;
mod scan;
mod types;
mod verify;

use git::TreeEntry;
use scan::is_scannable_entry;

pub use types::{
    CitationClaim, CitationRelocation, CitationResult, ReasonCounts, RelocatedSpan, RepoSearch,
    SkippedFile, SymbolOutcome, SymbolResult, VerifyCitationsError, VerifyCitationsOptions,
    VerifyCitationsReport, VerifyCitationsSummary,
};
pub use verify::run;

pub(crate) use claims::validate_claim;
pub(crate) use git::{line_counts_at, resolve_commit_id, short_commit, validate_git_ref_syntax};
pub(crate) use scan::describe_skipped;

#[cfg(test)]
use batch::{parse_rename_status, read_batch_blob};
#[cfg(test)]
use claims::is_valid_symbol;
#[cfg(test)]
use git::{BlobLookup, bound_git_message, parse_ls_tree};
#[cfg(test)]
use std::io;
#[cfg(test)]
use std::sync::Arc;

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

#[cfg(test)]
mod tests;
