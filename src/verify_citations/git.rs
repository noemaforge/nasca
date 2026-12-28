use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use crate::io::git_repo::GitRepo;

use super::batch::BatchBlobReader;
use super::scan::{lexed_code_text, source_line_count};
use super::types::VerifyCitationsError;
use super::{MAX_CODE_CACHE_BYTES, MAX_CODE_CACHE_ENTRIES};

#[derive(Clone)]
pub(super) enum BlobLookup {
    Blob(Arc<[u8]>),
    Missing(String),
}

pub(super) struct TreeEntry {
    pub(super) mode: String,
    pub(super) kind: String,
    pub(super) object: String,
    /// Blob size when `ls-tree -l` supplied it.
    pub(super) size: Option<u64>,
    pub(super) path: String,
}

#[derive(Default)]
pub(super) struct GitCache {
    /// Full bytes for explicitly cited files only (bounded by the claims
    /// input). Repo-wide scans never insert their blobs here.
    pub(super) blobs: BTreeMap<(String, String), BlobLookup>,
    pub(super) trees: BTreeMap<String, Vec<TreeEntry>>,
    /// Comment-stripped, multiline-string-masked file text keyed by
    /// `(commit, path)`, bounded by entry count and bytes.
    pub(super) code: BTreeMap<(String, String), Arc<str>>,
    pub(super) code_bytes: usize,
    /// Cited files with a NUL byte. Their text may be in `code`, but a
    /// repo-wide search must skip them as it would without the claim that
    /// cites them.
    pub(super) cited_binary: BTreeSet<(String, String)>,
}

impl GitCache {
    pub(super) fn cache_code_text(&mut self, key: (String, String), text: Arc<str>) {
        if self.code.contains_key(&key)
            || self.code.len() >= MAX_CODE_CACHE_ENTRIES
            || self.code_bytes.saturating_add(text.len()) > MAX_CODE_CACHE_BYTES
        {
            return;
        }
        self.code_bytes += text.len();
        self.code.insert(key, text);
    }

    pub(super) fn cited_code_text(&mut self, commit: &str, path: &str, content: &[u8]) -> Arc<str> {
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

pub(super) fn lookup_blob(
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
pub(super) fn not_regular_detail(entry: &TreeEntry, commit: &str) -> Option<String> {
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

pub(super) fn missing_file_detail(commit: &str) -> String {
    format!(
        "cited file does not exist at commit {}",
        short_commit(commit)
    )
}

/// Every entry of `commit`'s tree under the workspace root, with paths
/// relative to the root (issue #153: a tracked-subdirectory root never
/// scans, or reports, paths outside its prefix).
pub(super) fn list_tree(
    repo: &GitRepo,
    commit: &str,
) -> Result<Vec<TreeEntry>, VerifyCitationsError> {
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

pub(super) fn read_blob_object(
    repo: &GitRepo,
    object: &str,
) -> Result<Vec<u8>, VerifyCitationsError> {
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

pub(super) fn parse_ls_tree(stdout: &[u8]) -> Vec<TreeEntry> {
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
pub(crate) fn short_commit(commit: &str) -> &str {
    commit.get(..commit.len().min(7)).unwrap_or(commit)
}

/// Cap git stderr/messages embedded in runtime errors (512 characters plus an
/// ellipsis when truncated).
pub(super) fn bound_git_message(message: String) -> String {
    const MAX_CHARS: usize = 512;
    if message.chars().count() <= MAX_CHARS {
        return message;
    }
    let mut bounded: String = message.chars().take(MAX_CHARS).collect();
    bounded.push('…');
    bounded
}
