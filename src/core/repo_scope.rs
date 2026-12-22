//! Pure workspace-root repository scope decisions (issue #153).
//!
//! Mirrors `formal/NascaProofs/RepoScope.lean` rule for rule: how a workspace
//! root is classified against the enclosing git work tree ([`classify`]),
//! which commit may be pinned for it ([`pinned_commit`]), whether commands
//! may read commits for it ([`read_scope`]), and how root-relative paths are
//! translated to and from repository paths ([`to_git`], [`from_git`],
//! [`scope_paths`], [`read_path`]). Paths are component lists; running git,
//! canonicalising paths and splitting `/`-separated strings stay in
//! `src/io/git_repo.rs`.

/// A repository or root-relative path, as components.
pub type RepoPath = Vec<String>;

/// Outcome of `git ls-files --error-unmatch -- .` in the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackProbe {
    /// Exit 0: the enclosing index tracks a path under the root.
    Tracked,
    /// Exit 1: nothing under the root is tracked.
    Untracked,
    /// Any other outcome.
    Failed,
}

/// What Rust learns from git about a workspace root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootFacts {
    /// Git could be run.
    pub git_runs: bool,
    /// `git rev-parse --show-toplevel` succeeded.
    pub inside_work_tree: bool,
    /// `--show-prefix` as components (`[]` at the top level).
    pub path_prefix: RepoPath,
    /// Whether the enclosing index tracks anything under the prefix.
    pub track: TrackProbe,
}

/// How a workspace root relates to the enclosing work tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// The root is the top level of its own work tree.
    OwnRepo,
    /// The root is a tracked subdirectory with this (non-empty) prefix.
    TrackedSubdir(RepoPath),
    /// The root is inside a work tree that tracks nothing under it.
    UntrackedInsideRepo(RepoPath),
    /// No work tree encloses the root.
    NoRepo,
    /// Git could not be run or failed while classifying.
    Unavailable,
}

/// How a command that reads commits may proceed for a root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadScope {
    /// Read the repository, translating paths with this prefix.
    Scoped(RepoPath),
    /// Refuse: the enclosing repository does not track the root.
    RefuseUntracked,
    /// No repository to read: git runs in the root and fails as it reports.
    NoRepository,
}

/// Classify a root. The prefix alone decides "own repository".
#[must_use]
pub fn classify(facts: &RootFacts) -> Location {
    if !facts.git_runs {
        Location::Unavailable
    } else if !facts.inside_work_tree {
        Location::NoRepo
    } else if facts.path_prefix.is_empty() {
        Location::OwnRepo
    } else {
        match facts.track {
            TrackProbe::Tracked => Location::TrackedSubdir(facts.path_prefix.clone()),
            TrackProbe::Untracked => Location::UntrackedInsideRepo(facts.path_prefix.clone()),
            TrackProbe::Failed => Location::Unavailable,
        }
    }
}

/// The commit `init` pins, given the `HEAD` git reports from the root.
#[must_use]
pub fn pinned_commit<C>(location: &Location, head: Option<C>) -> Option<C> {
    match location {
        Location::OwnRepo | Location::TrackedSubdir(_) => head,
        Location::UntrackedInsideRepo(_) | Location::NoRepo | Location::Unavailable => None,
    }
}

/// The read scope for a root's location.
#[must_use]
pub fn read_scope(location: &Location) -> ReadScope {
    match location {
        Location::OwnRepo => ReadScope::Scoped(Vec::new()),
        Location::TrackedSubdir(prefix) => ReadScope::Scoped(prefix.clone()),
        Location::UntrackedInsideRepo(_) => ReadScope::RefuseUntracked,
        Location::NoRepo | Location::Unavailable => ReadScope::NoRepository,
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
/// when it must not read the repository.
#[must_use]
pub fn read_path<S: AsRef<str>>(location: &Location, path: &[S]) -> Option<RepoPath> {
    match read_scope(location) {
        ReadScope::Scoped(prefix) => {
            let path: Vec<&str> = path.iter().map(AsRef::as_ref).collect();
            let prefix: Vec<&str> = prefix.iter().map(String::as_str).collect();
            Some(to_git(&prefix, &path))
        }
        ReadScope::RefuseUntracked | ReadScope::NoRepository => None,
    }
}
