//! Pure workspace-root repository scope decisions (issue #153).
//!
//! Mirrors `formal/NascaProofs/RepoScope.lean` rule for rule: how a workspace
//! root is classified against the enclosing git work tree ([`classify`]),
//! which commit may be pinned for it ([`pinned_commit`]), whether commands
//! may read the work tree or a revision for it ([`read_scope`]), and how root-relative paths are
//! translated to and from repository paths ([`to_git`], [`from_git`],
//! [`scope_paths`], [`read_path`]). Paths are component lists; running git,
//! canonicalising paths and splitting `/`-separated strings stay in
//! `src/io/git_repo.rs`.

/// A repository or root-relative path, as components.
pub type RepoPath = Vec<String>;

/// What the index says about the root: the first record of
/// `git ls-files --stage -z --full-name -- .` run in the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackProbe {
    /// Some entry under the root (not a gitlink at the root itself).
    Tracked,
    /// The entry at the root itself is a gitlink (mode `160000`): an
    /// uninitialised submodule directory.
    Gitlink,
    /// No entry under the root.
    Untracked,
    /// Git failed (a corrupt, unreadable or newer index, a signal).
    Failed,
}

/// What Rust learns from git about a workspace root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootFacts {
    /// Git could be run.
    pub git_runs: bool,
    /// `git rev-parse --show-toplevel --show-prefix` succeeded.
    pub inside_work_tree: bool,
    /// `--show-prefix` as components (`Some([])` at the top level), or
    /// `None` when git's output could not be read.
    pub path_prefix: Option<RepoPath>,
    /// What the index says about the root.
    pub track: TrackProbe,
    /// The root is ignored (asked only for an untracked root; a failed
    /// answer counts as ignored).
    pub ignored: bool,
}

/// How a workspace root relates to the enclosing work tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// The root is the top level of its own work tree.
    OwnRepo,
    /// The index lists a path under the root (non-empty prefix).
    TrackedSubdir(RepoPath),
    /// Nothing under the root is in the index and the root is not ignored.
    UnindexedSubdir(RepoPath),
    /// Nothing under the root is in the index and the root is ignored.
    IgnoredInsideRepo(RepoPath),
    /// The index entry at the root is a gitlink (uninitialised submodule).
    UninitializedSubmodule(RepoPath),
    /// A work tree encloses the root but its index (or the prefix) could not
    /// be read.
    TrackingUnknown(RepoPath),
    /// No work tree encloses the root.
    NoRepo,
    /// Git could not be run.
    GitUnavailable,
}

/// What a command reads for the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadTarget {
    /// The work tree and index.
    WorkTree,
    /// One revision; `has_root`: its tree has a directory at the prefix.
    Revision {
        /// The revision's tree has a directory at the prefix.
        has_root: bool,
    },
    /// A diff between two revisions; whether each side's tree has a
    /// directory at the prefix.
    Diff {
        /// The `from` side has the root.
        from_has_root: bool,
        /// The `to` side has the root.
        to_has_root: bool,
    },
}

/// Why a read is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The root is ignored by the enclosing repository.
    Ignored,
    /// The root is not in the index (work-tree reads).
    NotInIndex,
    /// The revision's tree has no directory at the prefix.
    AbsentFromRevision,
    /// The root is an uninitialised submodule.
    UninitializedSubmodule,
    /// The index could not be read.
    TrackingUnknown,
}

/// How a command that reads commits may proceed for a root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadScope {
    /// Read the repository, translating paths with this prefix.
    Scoped(RepoPath),
    /// Refuse, for this reason.
    Refuse(Refusal),
    /// No work tree encloses the root: git runs in the root and fails as it
    /// reports.
    NoRepository,
}

/// Classify a root. The prefix alone decides "own repository".
#[must_use]
pub fn classify(facts: &RootFacts) -> Location {
    if !facts.git_runs {
        return Location::GitUnavailable;
    }
    if !facts.inside_work_tree {
        return Location::NoRepo;
    }
    match &facts.path_prefix {
        None => Location::TrackingUnknown(Vec::new()),
        Some(prefix) if prefix.is_empty() => Location::OwnRepo,
        Some(prefix) => match facts.track {
            TrackProbe::Tracked => Location::TrackedSubdir(prefix.clone()),
            TrackProbe::Gitlink => Location::UninitializedSubmodule(prefix.clone()),
            TrackProbe::Untracked => {
                if facts.ignored {
                    Location::IgnoredInsideRepo(prefix.clone())
                } else {
                    Location::UnindexedSubdir(prefix.clone())
                }
            }
            TrackProbe::Failed => Location::TrackingUnknown(prefix.clone()),
        },
    }
}

/// The commit `init` pins, given the `HEAD` git reports from the root.
#[must_use]
pub fn pinned_commit<C>(location: &Location, head: Option<C>) -> Option<C> {
    match location {
        Location::OwnRepo | Location::TrackedSubdir(_) => head,
        Location::UnindexedSubdir(_)
        | Location::IgnoredInsideRepo(_)
        | Location::UninitializedSubmodule(_)
        | Location::TrackingUnknown(_)
        | Location::NoRepo
        | Location::GitUnavailable => None,
    }
}

/// The read scope for a root's location and what is read.
#[must_use]
pub fn read_scope(location: &Location, target: ReadTarget) -> ReadScope {
    match (location, target) {
        (Location::OwnRepo, _) => ReadScope::Scoped(Vec::new()),
        (Location::TrackedSubdir(prefix), _)
        | (Location::UnindexedSubdir(prefix), ReadTarget::Revision { has_root: true }) => {
            ReadScope::Scoped(prefix.clone())
        }
        (Location::UnindexedSubdir(_), ReadTarget::Revision { has_root: false }) => {
            ReadScope::Refuse(Refusal::AbsentFromRevision)
        }
        (
            Location::UnindexedSubdir(prefix),
            ReadTarget::Diff {
                from_has_root,
                to_has_root,
            },
        ) => {
            if from_has_root || to_has_root {
                ReadScope::Scoped(prefix.clone())
            } else {
                ReadScope::Refuse(Refusal::AbsentFromRevision)
            }
        }
        (Location::UnindexedSubdir(_), ReadTarget::WorkTree) => {
            ReadScope::Refuse(Refusal::NotInIndex)
        }
        (Location::IgnoredInsideRepo(_), _) => ReadScope::Refuse(Refusal::Ignored),
        (Location::UninitializedSubmodule(_), _) => {
            ReadScope::Refuse(Refusal::UninitializedSubmodule)
        }
        (Location::TrackingUnknown(_), _) => ReadScope::Refuse(Refusal::TrackingUnknown),
        (Location::NoRepo | Location::GitUnavailable, _) => ReadScope::NoRepository,
    }
}

/// Root-relative path to repository path.
#[must_use]
pub fn to_git<S: AsRef<str>>(prefix: &[S], path: &[S]) -> RepoPath {
    prefix
        .iter()
        .chain(path)
        .map(|part| part.as_ref().to_owned())
        .collect()
}

/// Repository path to root-relative path; `None` outside the prefix.
#[must_use]
pub fn from_git<S: AsRef<str>>(prefix: &[S], path: &[S]) -> Option<RepoPath> {
    match (prefix.split_first(), path.split_first()) {
        (None, _) => Some(path.iter().map(|part| part.as_ref().to_owned()).collect()),
        (Some(_), None) => None,
        (Some((a, prefix)), Some((b, path))) => {
            if a.as_ref() == b.as_ref() {
                from_git(prefix, path)
            } else {
                None
            }
        }
    }
}

/// Restrict repository paths to the root and translate them; the root
/// directory itself is dropped.
#[must_use]
pub fn scope_paths<S: AsRef<str>>(prefix: &[S], paths: &[Vec<S>]) -> Vec<RepoPath> {
    paths
        .iter()
        .filter_map(|path| from_git(prefix, path))
        .filter(|path| !path.is_empty())
        .collect()
}

/// The repository path a command reads for a root-relative path, or `None`
/// when it must not read the repository. Production performs this in two
/// steps, as the model's comment says: `GitRepo::for_root`/`admit_*` decide
/// [`read_scope`], then `GitRepo::to_git_path` applies [`to_git`] with the
/// scoped prefix.
#[must_use]
pub fn read_path<S: AsRef<str>>(
    location: &Location,
    target: ReadTarget,
    path: &[S],
) -> Option<RepoPath> {
    match read_scope(location, target) {
        ReadScope::Scoped(prefix) => {
            let path: Vec<&str> = path.iter().map(AsRef::as_ref).collect();
            let prefix: Vec<&str> = prefix.iter().map(String::as_str).collect();
            Some(to_git(&prefix, &path))
        }
        ReadScope::Refuse(_) | ReadScope::NoRepository => None,
    }
}
