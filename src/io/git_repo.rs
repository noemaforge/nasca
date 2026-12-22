//! Which git repository, and which part of it, a workspace root belongs to
//! (issue #153).
//!
//! Git discovers a repository by walking up from the directory it runs in, so
//! `git -C <root>` reads the *nearest enclosing* repository. That is right for
//! a service directory inside a monorepo and wrong for a copy of a project
//! that sits, untracked or ignored, inside some other repository (a
//! `.scratch/` copy, a vendored checkout without its `.git`). Every Nasca
//! command that reads commits resolves the root here once and then runs git
//! through [`GitRepo`], so all of them classify the root the same way:
//!
//! - [`GitLocation::TopLevel`]: the root is its repository's work-tree top
//!   level. Paths are used as given.
//! - [`GitLocation::Subdirectory`]: the enclosing repository's index tracks a
//!   path under the root. Its commits are that repository's commits; citation
//!   paths stay relative to the root in input and output and are prefixed
//!   with [`GitRepo::prefix`] when read from git (`commit:prefix/path`,
//!   `ls-tree`, `diff`, rename maps). Tree and diff reads are restricted to
//!   the prefix with a pathspec, and paths outside it never appear.
//! - [`GitLocation::Unindexed`]: the index tracks nothing under the root and
//!   the root is not ignored (a service directory that was moved or removed
//!   since, or a never-added directory). Nasca reads it as a subdirectory at
//!   a revision whose tree contains the prefix (historical queries such as
//!   `verify-citations --rev <old>`), and refuses any other revision and
//!   every work-tree read ([`GitRepo::admit_revision`],
//!   [`GitRepo::admit_work_tree`]). `init` pins no commit.
//! - [`GitLocation::Ignored`]: the root is ignored by the enclosing
//!   repository (a `.scratch/` copy). Nasca never pins or reads that
//!   repository for it.
//! - [`GitLocation::UninitializedSubmodule`]: the superproject's index has a
//!   gitlink exactly at the root. Refused, with a `git submodule update
//!   --init` hint, instead of reading the superproject.
//! - [`GitLocation::TrackingUnknown`]: a work tree encloses the root but git
//!   could not read its index (corrupt, unreadable, newer format) or its
//!   prefix. Refused (`repo_root_unknown`): falling back to running git in
//!   the root would let git rediscover the enclosing repository and read
//!   claim paths unprefixed, the #153 bug.
//! - [`GitLocation::NotARepository`] / [`GitLocation::Unavailable`]: no work
//!   tree encloses the root, or git could not be run. Git then runs in the
//!   root and fails as it reports (`RepoScope.lean`,
//!   `no_repository_only_outside_work_tree`).
//!
//! Refusals are [`RootRefused`] (`repo_root_untracked`, or
//! `repo_root_unknown` for an unreadable index).
//!
//! **The tracking probe.** Git prints the first index entry under the root
//! (`git ls-files --stage -z --full-name -- .`); only that record is read.
//! An entry means tracked, unless it is a gitlink exactly at the root; no
//! entry means untracked, and then `git check-ignore -q -- .` decides
//! ignored (a failed answer counts as ignored). The index rather than `HEAD`
//! is used so a newly added, not yet committed service directory counts as
//! tracked. A root with its own `.git` (a nested repository, a submodule
//! checkout, a linked worktree) is always its own top level.
//!
//! Repository discovery honours an inherited `GIT_CEILING_DIRECTORIES` (and
//! `GIT_DISCOVERY_ACROSS_FILESYSTEM`): a ceiling at or below the enclosing
//! repository makes the root [`GitLocation::NotARepository`]. Variables that
//! name a repository directly (`GIT_DIR`, `GIT_WORK_TREE`, ...) are removed
//! from every git call by [`crate::app::git_command`].

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::app::git_command;
use crate::core::repo_scope::{
    self, Location, ReadScope, ReadTarget, Refusal, RootFacts, TrackProbe, classify, pinned_commit,
    read_scope,
};

/// How a workspace root relates to the git work tree around it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitLocation {
    /// The root is the top level of its own work tree.
    TopLevel {
        /// Canonical work-tree top level (the root itself).
        top_level: PathBuf,
    },
    /// The enclosing work tree's index tracks a path under the root.
    Subdirectory {
        /// Canonical top level of the enclosing work tree.
        top_level: PathBuf,
        /// The root relative to `top_level`, `/`-separated, with a trailing
        /// `/` (for example `services/api/`).
        prefix: String,
    },
    /// The index tracks nothing under the root and the root is not ignored:
    /// readable at revisions that contain it, never in the work tree.
    Unindexed {
        /// Canonical top level of the enclosing work tree.
        top_level: PathBuf,
        /// The root relative to `top_level`, with a trailing `/`.
        prefix: String,
    },
    /// The index tracks nothing under the root and the root is ignored.
    Ignored {
        /// Canonical top level of the enclosing work tree.
        top_level: PathBuf,
        /// The root relative to `top_level`, with a trailing `/`.
        prefix: String,
    },
    /// The superproject's index has a gitlink at the root: an uninitialised
    /// submodule directory.
    UninitializedSubmodule {
        /// Canonical top level of the superproject's work tree.
        top_level: PathBuf,
        /// The root relative to `top_level`, with a trailing `/`.
        prefix: String,
    },
    /// A work tree encloses the root, but git could not read its index (or
    /// the root's prefix).
    TrackingUnknown {
        /// Canonical top level of the enclosing work tree, when git reported
        /// one.
        top_level: Option<PathBuf>,
        /// The root relative to `top_level` (empty when unknown).
        prefix: String,
    },
    /// No git work tree encloses the root.
    NotARepository,
    /// Git could not be run.
    Unavailable {
        /// What went wrong.
        detail: String,
    },
}

impl GitLocation {
    /// Classify `root` (canonicalized here) against the enclosing work tree.
    ///
    /// Git supplies the facts ([`RootFacts`]); the decision is
    /// [`repo_scope::classify`], the mirror of `RepoScope.lean`.
    #[must_use]
    pub fn of(root: &Path) -> Self {
        let root = canonical(root);
        let (facts, top_level) = root_facts(&root);
        let top = || top_level.clone().unwrap_or_else(|| root.clone());
        match classify(&facts) {
            Location::OwnRepo => Self::TopLevel { top_level: top() },
            Location::TrackedSubdir(prefix) => Self::Subdirectory {
                top_level: top(),
                prefix: prefix_string(&prefix),
            },
            Location::UnindexedSubdir(prefix) => Self::Unindexed {
                top_level: top(),
                prefix: prefix_string(&prefix),
            },
            Location::IgnoredInsideRepo(prefix) => Self::Ignored {
                top_level: top(),
                prefix: prefix_string(&prefix),
            },
            Location::UninitializedSubmodule(prefix) => Self::UninitializedSubmodule {
                top_level: top(),
                prefix: prefix_string(&prefix),
            },
            Location::TrackingUnknown(prefix) => Self::TrackingUnknown {
                top_level: top_level.clone(),
                prefix: prefix_string(&prefix),
            },
            Location::NoRepo => Self::NotARepository,
            Location::GitUnavailable => Self::Unavailable {
                detail: "git could not be run".to_owned(),
            },
        }
    }

    /// The modelled location (`RepoScope.lean`'s `Location`).
    fn location(&self) -> Location {
        match self {
            Self::TopLevel { .. } => Location::OwnRepo,
            Self::Subdirectory { prefix, .. } => Location::TrackedSubdir(components(prefix)),
            Self::Unindexed { prefix, .. } => Location::UnindexedSubdir(components(prefix)),
            Self::Ignored { prefix, .. } => Location::IgnoredInsideRepo(components(prefix)),
            Self::UninitializedSubmodule { prefix, .. } => {
                Location::UninitializedSubmodule(components(prefix))
            }
            Self::TrackingUnknown { prefix, .. } => Location::TrackingUnknown(components(prefix)),
            Self::NotARepository => Location::NoRepo,
            Self::Unavailable { .. } => Location::GitUnavailable,
        }
    }

    /// Top level of the enclosing work tree, when there is one.
    fn top_level(&self) -> Option<&Path> {
        match self {
            Self::TopLevel { top_level }
            | Self::Subdirectory { top_level, .. }
            | Self::Unindexed { top_level, .. }
            | Self::Ignored { top_level, .. }
            | Self::UninitializedSubmodule { top_level, .. } => Some(top_level),
            Self::TrackingUnknown { top_level, .. } => top_level.as_deref(),
            Self::NotARepository | Self::Unavailable { .. } => None,
        }
    }

    /// The repository whose work tree may be read for the root: `Some` for a
    /// top-level or tracked-subdirectory root, `None` otherwise
    /// ([`repo_scope::read_scope`] with [`ReadTarget::WorkTree`]).
    #[must_use]
    pub fn repo(&self) -> Option<GitRepo> {
        let top_level = self.top_level()?.to_path_buf();
        let location = self.location();
        match read_scope(&location, ReadTarget::WorkTree) {
            ReadScope::Scoped(prefix) => Some(GitRepo {
                top_level,
                prefix,
                location,
            }),
            ReadScope::Refuse(_) | ReadScope::NoRepository => None,
        }
    }

    /// The commit `init` pins for the root: the `HEAD` of the repository
    /// whose index tracks it, or an empty string when there is none
    /// (unindexed, ignored or submodule root, unreadable index, no work
    /// tree, no commit, or git unavailable). Never the `HEAD` of an
    /// enclosing repository that does not track the root
    /// ([`repo_scope::pinned_commit`]).
    #[must_use]
    pub fn head(&self) -> String {
        let head = self.repo().and_then(|repo| repo.head());
        pinned_commit(&self.location(), head).unwrap_or_default()
    }

    /// Why Nasca will not read this root's working tree, as a refusal, or
    /// `None` when it may (or there is no work tree at all).
    #[must_use]
    pub fn work_tree_refusal(&self, root: &Path) -> Option<RootRefused> {
        match read_scope(&self.location(), ReadTarget::WorkTree) {
            ReadScope::Refuse(reason) => Some(RootRefused::new(root, self, reason, None)),
            ReadScope::Scoped(_) | ReadScope::NoRepository => None,
        }
    }

    /// A one-line warning for roots whose working tree Nasca will not read
    /// and whose commit it will not pin.
    #[must_use]
    pub fn untracked_warning(&self, root: &Path) -> Option<String> {
        self.work_tree_refusal(root)
            .map(|refusal| refusal.to_string())
    }
}

/// A root Nasca refuses to read git for, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootRefused {
    /// The workspace root, canonicalized.
    pub root: PathBuf,
    /// Top level of the enclosing work tree, when known.
    pub top_level: Option<PathBuf>,
    /// The root relative to `top_level`, with a trailing `/` (empty when
    /// unknown).
    pub prefix: String,
    /// Why ([`repo_scope::read_scope`]).
    pub reason: Refusal,
    /// The revision that was refused, for [`Refusal::AbsentFromRevision`].
    pub revision: Option<String>,
}

impl RootRefused {
    fn new(root: &Path, location: &GitLocation, reason: Refusal, revision: Option<&str>) -> Self {
        let prefix = match location {
            GitLocation::Subdirectory { prefix, .. }
            | GitLocation::Unindexed { prefix, .. }
            | GitLocation::Ignored { prefix, .. }
            | GitLocation::UninitializedSubmodule { prefix, .. }
            | GitLocation::TrackingUnknown { prefix, .. } => prefix.clone(),
            GitLocation::TopLevel { .. }
            | GitLocation::NotARepository
            | GitLocation::Unavailable { .. } => String::new(),
        };
        Self {
            root: canonical(root),
            top_level: location.top_level().map(Path::to_path_buf),
            prefix,
            reason,
            revision: revision.map(str::to_owned),
        }
    }

    /// Stable error code: `repo_root_unknown` when the enclosing index could
    /// not be read, `repo_root_untracked` otherwise.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self.reason {
            Refusal::TrackingUnknown => "repo_root_unknown",
            Refusal::Ignored
            | Refusal::NotInIndex
            | Refusal::AbsentFromRevision
            | Refusal::UninitializedSubmodule => "repo_root_untracked",
        }
    }
}

impl fmt::Display for RootRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let root = self.root.display();
        let top = self
            .top_level
            .as_deref()
            .map_or_else(|| "(unknown)".to_owned(), |path| path.display().to_string());
        let prefix = self.prefix.trim_end_matches('/');
        match self.reason {
            Refusal::Ignored => write!(
                f,
                "{root} is inside the git repository at {top} but that repository tracks \
                 nothing under {prefix} and ignores it; Nasca does not read or pin its commits \
                 for this root (run `git init` in the root, add the directory to the enclosing \
                 repository, or pass a tracked --repo)"
            ),
            Refusal::NotInIndex => write!(
                f,
                "{root} is inside the git repository at {top} but that repository tracks \
                 nothing under {prefix} in its index; Nasca reads this root only at revisions \
                 whose tree contains {prefix}, never its working tree, and pins no commit for \
                 it (add the directory to the repository, run `git init` in the root, or pass \
                 a tracked --repo)"
            ),
            Refusal::AbsentFromRevision => {
                let revision = self.revision.as_deref().unwrap_or("(unknown)");
                let missing = if revision.contains("..") {
                    format!("neither side of {revision} has a {prefix} directory")
                } else {
                    format!("revision {revision} has no {prefix} directory")
                };
                write!(
                    f,
                    "{root} is inside the git repository at {top} but that repository tracks \
                     nothing under {prefix} in its index, and {missing}; Nasca does not read \
                     another part of the repository in its place (name a revision that \
                     contains {prefix}, add the directory to the repository, or pass a tracked \
                     --repo)"
                )
            }
            Refusal::UninitializedSubmodule => write!(
                f,
                "{root} is an uninitialized submodule of the git repository at {top} (gitlink \
                 {prefix}); Nasca does not read the superproject in its place (run `git \
                 submodule update --init -- {prefix}` in {top}, then retry)"
            ),
            Refusal::TrackingUnknown => write!(
                f,
                "{root} is inside the git repository at {top} but git could not read which \
                 paths that repository's index tracks under {}; Nasca refuses rather than \
                 read the enclosing repository at the wrong place (run `git status` there: \
                 the index may be corrupt, unreadable, or from a newer git)",
                if prefix.is_empty() {
                    "the root"
                } else {
                    prefix
                }
            ),
        }
    }
}

impl std::error::Error for RootRefused {}

/// The git repository that tracks a workspace root, and the root's place in
/// it. Every git command runs at the work-tree top level, so every path git
/// prints is repository-relative; [`GitRepo::to_git_path`] and
/// [`GitRepo::to_root_path`] translate between those and root-relative paths.
///
/// A `GitRepo` for an [`GitLocation::Unindexed`] root may read only the
/// revisions [`GitRepo::admit_revision`] accepts; every command admits the
/// revisions it resolves and the work tree before reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepo {
    top_level: PathBuf,
    /// The root's components below the top level (`[]` at the top level).
    prefix: Vec<String>,
    /// The modelled location the read decisions are taken on.
    location: Location,
}

impl GitRepo {
    /// Resolve the repository for commands that read commits on behalf of
    /// `root`.
    ///
    /// A root that every read refuses (ignored, uninitialized submodule,
    /// unreadable index) is an error here: `RepoScope.lean`'s
    /// `revision_with_root_most_permissive` makes a revision that contains
    /// the root the most permissive target, so it is the one checked. An
    /// unindexed root is accepted and its reads are admitted one by one.
    /// When no work tree encloses `root` (or git cannot run) the result runs
    /// git in `root` itself, so the command fails exactly as git reports it;
    /// `no_repository_only_outside_work_tree` guarantees that is never inside
    /// a work tree.
    pub fn for_root(root: &Path) -> Result<Self, RootRefused> {
        let location = GitLocation::of(root);
        let modelled = location.location();
        match read_scope(&modelled, ReadTarget::Revision { has_root: true }) {
            ReadScope::Scoped(prefix) => Ok(Self {
                top_level: location
                    .top_level()
                    .expect("a scoped location has a work tree")
                    .to_path_buf(),
                prefix,
                location: modelled,
            }),
            ReadScope::Refuse(reason) => Err(RootRefused::new(root, &location, reason, None)),
            ReadScope::NoRepository => Ok(Self {
                top_level: canonical(root),
                prefix: Vec::new(),
                location: modelled,
            }),
        }
    }

    /// A repository rooted at `top_level` with no prefix (tests).
    #[cfg(test)]
    pub(crate) fn at_top_level(top_level: &Path) -> Self {
        Self {
            top_level: top_level.to_path_buf(),
            prefix: Vec::new(),
            location: Location::OwnRepo,
        }
    }

    /// The location as reported to users.
    fn git_location(&self) -> GitLocation {
        let top_level = self.top_level.clone();
        let prefix = self.prefix();
        match &self.location {
            Location::OwnRepo => GitLocation::TopLevel { top_level },
            Location::TrackedSubdir(_) => GitLocation::Subdirectory { top_level, prefix },
            Location::UnindexedSubdir(_) => GitLocation::Unindexed { top_level, prefix },
            Location::IgnoredInsideRepo(_) => GitLocation::Ignored { top_level, prefix },
            Location::UninitializedSubmodule(_) => {
                GitLocation::UninitializedSubmodule { top_level, prefix }
            }
            Location::TrackingUnknown(_) => GitLocation::TrackingUnknown {
                top_level: Some(top_level),
                prefix,
            },
            Location::NoRepo => GitLocation::NotARepository,
            Location::GitUnavailable => GitLocation::Unavailable {
                detail: "git could not be run".to_owned(),
            },
        }
    }

    fn root_path(&self) -> PathBuf {
        let mut root = self.top_level.clone();
        root.extend(&self.prefix);
        root
    }

    fn admit(&self, target: ReadTarget, revision: Option<&str>) -> Result<(), RootRefused> {
        match read_scope(&self.location, target) {
            ReadScope::Scoped(prefix) => {
                debug_assert_eq!(prefix, self.prefix, "the scoped prefix never changes");
                Ok(())
            }
            ReadScope::NoRepository => Ok(()),
            ReadScope::Refuse(reason) => Err(RootRefused::new(
                &self.root_path(),
                &self.git_location(),
                reason,
                revision,
            )),
        }
    }

    /// Admit a read of `commit` (a resolved commit id) for the root.
    ///
    /// Only an unindexed root depends on the revision
    /// (`target_matters_only_for_unindexed`): it is read at a commit whose
    /// tree has a directory at the prefix and refused at any other, so a
    /// never-added copy is never read against an unrelated tree.
    pub fn admit_revision(&self, commit: &str) -> Result<(), RootRefused> {
        let has_root = match self.location {
            Location::UnindexedSubdir(_) => self.revision_has_root(commit),
            _ => true,
        };
        self.admit(ReadTarget::Revision { has_root }, Some(commit))
    }

    /// Admit a diff between two resolved commits for the root: an unindexed
    /// root is diffed when either side contains it (the subtree was added or
    /// removed between them), and refused when neither does.
    pub fn admit_diff(&self, from: &str, to: &str) -> Result<(), RootRefused> {
        let (from_has_root, to_has_root) = match self.location {
            Location::UnindexedSubdir(_) => {
                (self.revision_has_root(from), self.revision_has_root(to))
            }
            _ => (true, true),
        };
        self.admit(
            ReadTarget::Diff {
                from_has_root,
                to_has_root,
            },
            Some(&format!("{from}..{to}")),
        )
    }

    /// Admit a read of the work tree (or index) for the root.
    pub fn admit_work_tree(&self) -> Result<(), RootRefused> {
        self.admit(ReadTarget::WorkTree, None)
    }

    /// Whether `commit`'s tree has a directory at the prefix.
    fn revision_has_root(&self, commit: &str) -> bool {
        if self.prefix.is_empty() {
            return true;
        }
        let object = format!("{commit}:{}", self.prefix.join("/"));
        self.command()
            .args(["cat-file", "-t", &object])
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success() && output.stdout.trim_ascii() == b"tree")
    }

    /// Canonical work-tree top level; every command runs here.
    #[must_use]
    pub fn top_level(&self) -> &Path {
        &self.top_level
    }

    /// The root relative to the top level, `/`-separated with a trailing
    /// `/`, or empty when the root is the top level.
    #[must_use]
    pub fn prefix(&self) -> String {
        prefix_string(&self.prefix)
    }

    /// A hardened git command running at the top level
    /// ([`crate::app::git_command`]).
    #[must_use]
    pub fn command(&self) -> Command {
        git_command(&self.top_level)
    }

    /// A hardened git command for operations that read the working tree
    /// (`diff` against the work tree, `status`): the work-tree read is
    /// admitted first ([`GitRepo::admit_work_tree`]), and
    /// repository-configured content filters are neutralized
    /// ([`neutralize_content_filters`]). Callers also pass
    /// `--ignore-submodules=all`, so git never runs a submodule's own
    /// `status` (and its filters).
    pub fn worktree_command(&self) -> Result<Command, RootRefused> {
        self.admit_work_tree()?;
        let mut command = self.command();
        neutralize_content_filters(&mut command, &self.top_level);
        Ok(command)
    }

    /// Repository-relative spelling of a root-relative path
    /// ([`repo_scope::to_git`] with the scoped prefix).
    #[must_use]
    pub fn to_git_path(&self, path: &str) -> String {
        if self.prefix.is_empty() {
            return path.to_owned();
        }
        repo_scope::to_git(&self.prefix, &components(path)).join("/")
    }

    /// Root-relative spelling of a repository-relative path, or `None` when
    /// it lies outside the root ([`repo_scope::from_git`]).
    #[must_use]
    pub fn to_root_path(&self, git_path: &str) -> Option<String> {
        if self.prefix.is_empty() {
            return Some(git_path.to_owned());
        }
        repo_scope::from_git(&self.prefix, &components(git_path)).map(|path| path.join("/"))
    }

    /// Repository paths restricted to the root and translated to
    /// root-relative paths; paths outside the root, and the root itself, are
    /// dropped ([`repo_scope::scope_paths`]).
    #[must_use]
    pub fn scope_paths<'a>(&self, git_paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let paths: Vec<Vec<String>> = git_paths
            .into_iter()
            .filter(|path| !path.is_empty())
            .map(components)
            .collect();
        repo_scope::scope_paths(&self.prefix, &paths)
            .into_iter()
            .map(|path| path.join("/"))
            .collect()
    }

    /// Pathspec arguments (`-- <prefix>/`) restricting a tree/diff/ls-files
    /// read to the root, for use with git's global `--literal-pathspecs`.
    /// Empty at the top level.
    #[must_use]
    pub fn pathspec(&self) -> Vec<String> {
        if self.prefix.is_empty() {
            Vec::new()
        } else {
            vec!["--".to_owned(), self.prefix()]
        }
    }

    /// Current `HEAD`, or `None` without a commit.
    #[must_use]
    pub fn head(&self) -> Option<String> {
        let output = self
            .command()
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .output()
            .ok()?;
        let head = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (output.status.success() && !head.is_empty()).then_some(head)
    }

    /// Write the root's subtree of `commit` into `dest` (which must exist),
    /// as a plain directory without `.git`: regular files (with the
    /// executable bit), symbolic links, and empty directories for gitlinks.
    ///
    /// Blobs are copied byte for byte from the object database (`ls-tree` +
    /// `cat-file --batch`): no checkout runs, so no `.gitattributes`, filter
    /// driver, `includeIf` configuration or hook is consulted, and only the
    /// prefix subtree is materialized. Paths are validated before anything
    /// is written: no absolute paths, and no `.`, `..` or empty components.
    pub fn export_tree(&self, commit: &str, dest: &Path) -> Result<(), String> {
        let mut args = vec![
            "--literal-pathspecs".to_owned(),
            "ls-tree".to_owned(),
            "-r".to_owned(),
            "-z".to_owned(),
            "--full-tree".to_owned(),
            commit.to_owned(),
        ];
        args.extend(self.pathspec());
        let listing = self
            .command()
            .args(&args)
            .output()
            .map_err(|err| format!("could not run git ls-tree: {err}"))?;
        if !listing.status.success() {
            return Err(format!(
                "git ls-tree {commit} failed: {}",
                String::from_utf8_lossy(&listing.stderr).trim()
            ));
        }
        let mut entries = Vec::new();
        for record in listing.stdout.split(|byte| *byte == 0) {
            if record.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(record)
                .map_err(|_| "git ls-tree printed a non-UTF-8 path".to_owned())?;
            let (meta, path) = text
                .split_once('\t')
                .ok_or_else(|| format!("unexpected git ls-tree record {text:?}"))?;
            let mut fields = meta.split(' ');
            let (Some(mode), Some(_kind), Some(object)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(format!("unexpected git ls-tree record {text:?}"));
            };
            let Some(relative) = self.to_root_path(path) else {
                continue;
            };
            if relative.is_empty()
                || relative.starts_with('/')
                || relative
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
            {
                return Err(format!("refusing unsafe tree path {path:?}"));
            }
            entries.push((mode.to_owned(), object.to_owned(), relative));
        }
        let blobs: Vec<&str> = entries
            .iter()
            .filter(|(mode, _, _)| mode != "160000")
            .map(|(_, object, _)| object.as_str())
            .collect();
        let mut files = entries
            .iter()
            .filter(|(mode, _, _)| mode != "160000")
            .map(|(mode, _, relative)| (mode.as_str(), dest.join(relative)));
        for (mode, _, relative) in &entries {
            if mode == "160000" {
                let path = dest.join(relative);
                fs::create_dir_all(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            }
        }
        // Each blob is written as it is read, so memory stays bounded by the
        // largest file, not the subtree.
        // Symbolic links are created last, so no file is ever written through
        // one (a case-folding filesystem could otherwise alias `Link/x` to a
        // link `link`), and each link's directory must resolve inside `dest`.
        let mut links: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        self.stream_blobs(&blobs, |content| {
            let (mode, path) = files
                .next()
                .ok_or_else(|| "git cat-file returned too many objects".to_owned())?;
            if mode == "120000" {
                links.push((path, content.to_vec()));
                return Ok(());
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
            }
            write_tree_entry(&path, mode, content)
        })?;
        let dest = fs::canonicalize(dest).map_err(|err| format!("{}: {err}", dest.display()))?;
        for (path, target) in links {
            let parent = path.parent().unwrap_or(&dest);
            fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
            let resolved =
                fs::canonicalize(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
            if !resolved.starts_with(&dest) {
                return Err(format!(
                    "refusing to write {} outside the export",
                    path.display()
                ));
            }
            write_tree_entry(&path, "120000", &target)?;
        }
        Ok(())
    }

    /// Pass the raw contents of `objects`, in order, to `sink`
    /// (`git cat-file --batch`, which applies no filters or textconv).
    fn stream_blobs(
        &self,
        objects: &[&str],
        mut sink: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        if objects.is_empty() {
            return Ok(());
        }
        let mut child = self
            .command()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("could not run git cat-file: {err}"))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let request: String = objects.iter().map(|object| format!("{object}\n")).collect();
        let writer = std::thread::spawn(move || {
            use std::io::Write;
            stdin.write_all(request.as_bytes())
        });
        let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut read_all = || -> Result<(), String> {
            let mut header = String::new();
            let mut content = Vec::new();
            for object in objects {
                header.clear();
                reader
                    .read_line(&mut header)
                    .map_err(|err| format!("git cat-file: {err}"))?;
                let fields: Vec<&str> = header.trim_end().split(' ').collect();
                let size = match fields.as_slice() {
                    [_, "blob", size] => size
                        .parse::<usize>()
                        .map_err(|_| format!("git cat-file: bad header {header:?}"))?,
                    _ => return Err(format!("git cat-file could not read {object}: {header:?}")),
                };
                content.clear();
                content.resize(size, 0);
                reader
                    .read_exact(&mut content)
                    .map_err(|err| format!("git cat-file: {err}"))?;
                let mut newline = [0u8; 1];
                reader
                    .read_exact(&mut newline)
                    .map_err(|err| format!("git cat-file: {err}"))?;
                sink(&content)?;
            }
            Ok(())
        };
        let result = read_all();
        drop(reader);
        if result.is_err() {
            let _ = child.kill();
        }
        let _ = writer.join();
        let _ = child.wait();
        result
    }
}

/// Write one exported tree entry.
fn write_tree_entry(path: &Path, mode: &str, content: &[u8]) -> Result<(), String> {
    let error = |err: std::io::Error| format!("{}: {err}", path.display());
    if mode == "120000" {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let target = std::ffi::OsStr::from_bytes(content);
            return std::os::unix::fs::symlink(target, path).map_err(error);
        }
        #[cfg(not(unix))]
        {
            // Without symlinks, git itself checks a link out as a file
            // holding its target.
            return fs::write(path, content).map_err(error);
        }
    }
    fs::write(path, content).map_err(error)?;
    #[cfg(unix)]
    if mode == "100755" {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(error)?;
    }
    Ok(())
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Ask git for the facts [`classify`] decides on, plus the top level.
fn root_facts(root: &Path) -> (RootFacts, Option<PathBuf>) {
    let mut facts = RootFacts {
        git_runs: false,
        inside_work_tree: false,
        path_prefix: Some(Vec::new()),
        track: TrackProbe::Failed,
        ignored: true,
    };
    let Ok(output) = git_command(root)
        .args(["rev-parse", "--show-toplevel", "--show-prefix"])
        .stderr(Stdio::null())
        .output()
    else {
        return (facts, None);
    };
    facts.git_runs = true;
    if !output.status.success() {
        return (facts, None);
    }
    facts.inside_work_tree = true;
    let text = String::from_utf8_lossy(&output.stdout);
    // Two lines: the top level, then the prefix (empty at the top level).
    // Split on the last newline so only the prefix must be newline-free.
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let Some((top_text, prefix)) = text.rsplit_once('\n') else {
        // A work tree whose prefix git did not print readably: tracking
        // unknown, which refuses.
        facts.path_prefix = None;
        return (facts, None);
    };
    let prefix = components(prefix);
    let top_level = canonical(Path::new(top_text));
    if !prefix.is_empty() {
        facts.track = track_probe(root, &prefix);
        if facts.track == TrackProbe::Untracked {
            facts.ignored = !git_command(root)
                .args(["check-ignore", "-q", "--", "."])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.code() == Some(1));
        }
    }
    facts.path_prefix = Some(prefix);
    (facts, Some(top_level))
}

/// Read the first index record under the root
/// (`git ls-files --stage -z --full-name -- .`) and stop.
fn track_probe(root: &Path, prefix: &[String]) -> TrackProbe {
    let Ok(mut child) = git_command(root)
        .args(["ls-files", "--stage", "-z", "--full-name", "--", "."])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return TrackProbe::Failed;
    };
    let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut record = Vec::new();
    let read = reader.read_until(0, &mut record);
    drop(reader);
    let probe = match read {
        Ok(0) => None,
        Ok(_) => {
            // `<mode> <object> <stage>\t<path>`
            let record = record.strip_suffix(&[0]).unwrap_or(&record);
            let text = String::from_utf8_lossy(record);
            let gitlink_at_root = text.split_once('\t').is_some_and(|(meta, path)| {
                meta.starts_with("160000 ") && components(path) == prefix
            });
            Some(if gitlink_at_root {
                TrackProbe::Gitlink
            } else {
                TrackProbe::Tracked
            })
        }
        Err(_) => Some(TrackProbe::Failed),
    };
    if probe.is_some() {
        let _ = child.kill();
    }
    let status = child.wait();
    probe.unwrap_or_else(|| match status {
        Ok(status) if status.success() => TrackProbe::Untracked,
        _ => TrackProbe::Failed,
    })
}

/// `/`-separated path components, empty components dropped.
fn components(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A prefix spelled with a trailing `/`, or empty.
fn prefix_string(prefix: &[String]) -> String {
    if prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", prefix.join("/"))
    }
}

/// Make `command` unable to run repository-configured content filters.
///
/// A repository's `.gitattributes` and `filter.<driver>.clean|smudge|process`
/// config are untrusted input: `git diff <rev>` and `git status` run the
/// clean filter on stat-dirty files, each an arbitrary command. The
/// configured driver names are read first (from `repo`, with
/// `git config -z`, so a name may contain `=`, `.`, spaces or quotes), then
/// every driver is overridden through `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/
/// `GIT_CONFIG_VALUE_n`, which, unlike `-c key=value`, never split a key on
/// `=`: `clean`/`smudge` become `cat`, `process` the empty value, and
/// `required` false, so a driver that cannot run (`git lfs`'s
/// `process`+`required` setup) passes content through instead of failing
/// the command (a file under such a driver may then show as modified,
/// which only over-invalidates). Global and system attribute files are
/// disabled, and `--no-optional-locks` keeps reads from rewriting the index.
///
/// Callers that read the working tree of a superproject also pass
/// `--ignore-submodules=all`: a submodule has its own config, whose drivers
/// are not enumerated here, and git runs `status` inside a dirty submodule.
pub fn neutralize_content_filters(command: &mut Command, repo: &Path) {
    command.env("GIT_ATTR_NOSYSTEM", "1");
    let overrides = filter_overrides(repo);
    command.env("GIT_CONFIG_COUNT", overrides.len().to_string());
    for (index, (key, value)) in overrides.iter().enumerate() {
        command
            .env(format!("GIT_CONFIG_KEY_{index}"), key)
            .env(format!("GIT_CONFIG_VALUE_{index}"), value);
    }
    command.args(["-c", "core.attributesFile=/dev/null", "--no-optional-locks"]);
}

/// Repository-configured content-filter driver names (raw bytes), read
/// NUL-separated.
fn filter_drivers(repo: &Path) -> BTreeSet<Vec<u8>> {
    let Ok(output) = git_command(repo)
        .args([
            "config",
            "-z",
            "--get-regexp",
            r"^filter\..*\.(clean|smudge|process|required)$",
        ])
        .stderr(Stdio::null())
        .output()
    else {
        return BTreeSet::new();
    };
    parse_filter_drivers(&output.stdout)
}

/// Driver names from `git config -z --get-regexp` output: records are
/// `<key>\n<value>\0` (a key never contains a newline; a value may), and a
/// key is `filter.<name>.<variable>` with a name that may contain dots, `=`,
/// spaces, quotes or non-UTF-8 bytes.
fn parse_filter_drivers(stdout: &[u8]) -> BTreeSet<Vec<u8>> {
    let mut drivers = BTreeSet::new();
    for record in stdout.split(|byte| *byte == 0) {
        let key = record
            .split(|byte| *byte == b'\n')
            .next()
            .unwrap_or_default();
        let Some(rest) = key.strip_prefix(b"filter.") else {
            continue;
        };
        if let Some(dot) = rest.iter().rposition(|byte| *byte == b'.') {
            drivers.insert(rest[..dot].to_vec());
        }
    }
    drivers
}

/// A config key `filter.<name>.<variable>` for a raw driver name.
fn filter_key(name: &[u8], variable: &str) -> std::ffi::OsString {
    let mut key = b"filter.".to_vec();
    key.extend_from_slice(name);
    key.push(b'.');
    key.extend_from_slice(variable.as_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(key)
    }
    #[cfg(not(unix))]
    {
        std::ffi::OsString::from(String::from_utf8_lossy(&key).into_owned())
    }
}

/// Config entries that disable every repository-configured content filter.
fn filter_overrides(repo: &Path) -> Vec<(std::ffi::OsString, &'static str)> {
    filter_drivers(repo)
        .into_iter()
        .flat_map(|name| {
            [
                (filter_key(&name, "clean"), "cat"),
                (filter_key(&name, "smudge"), "cat"),
                (filter_key(&name, "process"), ""),
                (filter_key(&name, "required"), "false"),
            ]
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_translation_round_trips_under_prefix() {
        let repo = GitRepo {
            top_level: PathBuf::from("/repo"),
            prefix: vec!["services".to_owned(), "api".to_owned()],
            location: Location::TrackedSubdir(vec!["services".to_owned(), "api".to_owned()]),
        };
        assert_eq!(repo.prefix(), "services/api/");
        assert_eq!(repo.to_git_path("src/lib.rs"), "services/api/src/lib.rs");
        assert_eq!(
            repo.to_root_path("services/api/src/lib.rs").as_deref(),
            Some("src/lib.rs")
        );
        assert_eq!(repo.to_root_path("services/web/src/lib.rs"), None);
        assert_eq!(repo.to_root_path("services/apix/lib.rs"), None);
        assert_eq!(repo.pathspec(), vec!["--", "services/api/"]);
        assert_eq!(
            repo.scope_paths([
                "README.md",
                "services/api",
                "services/api/src/lib.rs",
                "services/apix/lib.rs",
                "",
            ]),
            vec!["src/lib.rs"]
        );
        let top = GitRepo::at_top_level(Path::new("/repo"));
        assert_eq!(top.to_git_path("a.rs"), "a.rs");
        assert_eq!(top.to_root_path("a.rs").as_deref(), Some("a.rs"));
        assert!(top.pathspec().is_empty());
    }

    #[test]
    fn untracked_message_names_root_and_repository() {
        let message = RootRefused {
            root: PathBuf::from("/outer/copy"),
            top_level: Some(PathBuf::from("/outer")),
            prefix: "copy/".to_owned(),
            reason: Refusal::Ignored,
            revision: None,
        }
        .to_string();
        assert!(message.contains("/outer/copy"), "{message}");
        assert!(message.contains("repository at /outer"), "{message}");
        assert!(message.contains("tracks nothing under copy"), "{message}");
    }

    #[test]
    fn filter_driver_names_are_read_whole() {
        let stdout = b"filter.a=b.clean\ntouch x; cat\0filter.with.dots.smudge\ncat\0\
filter.sp ace \"q\".process\nx\0filter.Evil.required\ntrue\0filter.multi.clean\nline1\nline2\0";
        let drivers: Vec<String> = parse_filter_drivers(stdout)
            .into_iter()
            .map(|name| String::from_utf8(name).expect("utf-8"))
            .collect();
        assert_eq!(
            drivers,
            vec!["Evil", "a=b", "multi", "sp ace \"q\"", "with.dots"]
        );
        assert_eq!(
            filter_key(b"a=b", "clean"),
            std::ffi::OsString::from("filter.a=b.clean")
        );
    }

    #[test]
    fn refusal_codes_and_messages() {
        let refusal = |reason| RootRefused {
            root: PathBuf::from("/outer/svc"),
            top_level: Some(PathBuf::from("/outer")),
            prefix: "svc/".to_owned(),
            reason,
            revision: Some("abc".to_owned()),
        };
        assert_eq!(
            refusal(Refusal::TrackingUnknown).code(),
            "repo_root_unknown"
        );
        for reason in [
            Refusal::Ignored,
            Refusal::NotInIndex,
            Refusal::AbsentFromRevision,
            Refusal::UninitializedSubmodule,
        ] {
            assert_eq!(refusal(reason).code(), "repo_root_untracked");
        }
        assert!(
            refusal(Refusal::UninitializedSubmodule)
                .to_string()
                .contains("git submodule update --init -- svc")
        );
        assert!(
            refusal(Refusal::AbsentFromRevision)
                .to_string()
                .contains("revision abc has no svc directory")
        );
    }

    #[cfg(unix)]
    #[test]
    fn export_tree_writes_only_the_prefix_subtree_without_a_checkout() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let top = fs::canonicalize(dir.path()).expect("canonical");
        let git = |args: &[&str]| {
            let output = git_command(&top)
                .args(["-c", "user.name=t", "-c", "user.email=t@e"])
                .args(args)
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        git(&["init", "-q"]);
        fs::create_dir_all(top.join("svc/bin")).expect("mkdir");
        fs::create_dir_all(top.join("other")).expect("mkdir");
        fs::write(top.join("svc/bin/run.sh"), "#!/bin/sh\n").expect("write");
        fs::set_permissions(
            top.join("svc/bin/run.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .expect("chmod");
        std::os::unix::fs::symlink("bin/run.sh", top.join("svc/link")).expect("symlink");
        fs::write(top.join("svc/a b.rs"), "fn a() {}\n").expect("write");
        fs::write(top.join("other/x.rs"), "fn x() {}\n").expect("write");
        // A filter that would have to run on any checkout of `*.rs`.
        fs::write(top.join(".gitattributes"), "*.rs filter=never\n").expect("write");
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "i"]);
        let commit = git(&["rev-parse", "HEAD"]);
        git(&["config", "filter.never.smudge", "false"]);
        git(&["config", "filter.never.clean", "false"]);
        git(&["config", "filter.never.required", "true"]);
        let repo = GitRepo {
            top_level: top.clone(),
            prefix: vec!["svc".to_owned()],
            location: Location::TrackedSubdir(vec!["svc".to_owned()]),
        };
        let out = top.join("export");
        fs::create_dir_all(&out).expect("mkdir");
        repo.export_tree(&commit, &out).expect("export");
        let mut files: Vec<String> = Vec::new();
        for entry in walk(&out) {
            files.push(
                entry
                    .strip_prefix(&out)
                    .expect("inside")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        files.sort();
        assert_eq!(files, vec!["a b.rs", "bin/run.sh", "link"]);
        assert_eq!(
            fs::read_to_string(out.join("a b.rs")).expect("read"),
            "fn a() {}\n"
        );
        let mode = fs::metadata(out.join("bin/run.sh"))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "executable bit kept");
        assert_eq!(
            fs::read_link(out.join("link")).expect("link"),
            PathBuf::from("bin/run.sh")
        );
    }

    #[cfg(unix)]
    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir).expect("read_dir") {
            let path = entry.expect("entry").path();
            if fs::symlink_metadata(&path).expect("meta").is_dir() {
                found.extend(walk(&path));
            } else {
                found.push(path);
            }
        }
        found
    }
}
