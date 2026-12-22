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
//! - [`GitLocation::Subdirectory`]: the root is a *tracked* subdirectory of a
//!   larger repository. Its commits are that repository's commits; citation
//!   paths stay relative to the root in input and output and are prefixed
//!   with [`GitRepo::prefix`] when read from git (`commit:prefix/path`,
//!   `ls-tree`, `diff`, rename maps). Tree and diff reads are restricted to
//!   the prefix with a pathspec, and paths outside it never appear.
//! - [`GitLocation::Untracked`]: the root lies inside a work tree that tracks
//!   nothing under it. Nasca never pins or reads that enclosing repository
//!   for it: `init` records no commit, and commands that must read commits
//!   fail with [`UntrackedRoot`] (`repo_root_untracked`).
//! - [`GitLocation::NotARepository`] / [`GitLocation::Unavailable`]: no work
//!   tree encloses the root, or git could not be run.
//!
//! **The tracking rule.** A subdirectory root is tracked when the enclosing
//! repository's index lists at least one path under it
//! (`git ls-files --error-unmatch -- .` succeeds). The index rather than
//! `HEAD` is used so a newly added, not yet committed service directory counts
//! as tracked, and an ignored or never-added copy never does, whatever it
//! contains. A root with its own `.git` (a nested repository, a submodule
//! checkout, a linked worktree) is always its own top level.
//!
//! Repository discovery honours an inherited `GIT_CEILING_DIRECTORIES` (and
//! `GIT_DISCOVERY_ACROSS_FILESYSTEM`): a ceiling at or below the enclosing
//! repository makes the root [`GitLocation::NotARepository`]. Variables that
//! name a repository directly (`GIT_DIR`, `GIT_WORK_TREE`, ...) are removed
//! from every git call by [`crate::app::git_command`].

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::app::git_command;
use crate::core::repo_scope::{
    self, Location, ReadScope, RootFacts, TrackProbe, classify, pinned_commit, read_scope,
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
    /// The root is a tracked subdirectory of a larger work tree.
    Subdirectory {
        /// Canonical top level of the enclosing work tree.
        top_level: PathBuf,
        /// The root relative to `top_level`, `/`-separated, with a trailing
        /// `/` (for example `services/api/`).
        prefix: String,
    },
    /// The root is inside a work tree that tracks nothing under it.
    Untracked {
        /// Canonical top level of the enclosing work tree.
        top_level: PathBuf,
        /// The root relative to `top_level`, with a trailing `/`.
        prefix: String,
    },
    /// No git work tree encloses the root.
    NotARepository,
    /// Git could not be run, or failed while classifying the root.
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
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let (facts, top_level) = root_facts(&root);
        match classify(&facts) {
            Location::OwnRepo => Self::TopLevel {
                top_level: top_level.unwrap_or(root),
            },
            Location::TrackedSubdir(prefix) => Self::Subdirectory {
                top_level: top_level.unwrap_or(root),
                prefix: prefix_string(&prefix),
            },
            Location::UntrackedInsideRepo(prefix) => Self::Untracked {
                top_level: top_level.unwrap_or(root),
                prefix: prefix_string(&prefix),
            },
            Location::NoRepo => Self::NotARepository,
            Location::Unavailable => Self::Unavailable {
                detail: facts_detail(&facts, &root),
            },
        }
    }

    /// The modelled location (`RepoScope.lean`'s `Location`).
    fn location(&self) -> Location {
        match self {
            Self::TopLevel { .. } => Location::OwnRepo,
            Self::Subdirectory { prefix, .. } => Location::TrackedSubdir(components(prefix)),
            Self::Untracked { prefix, .. } => Location::UntrackedInsideRepo(components(prefix)),
            Self::NotARepository => Location::NoRepo,
            Self::Unavailable { .. } => Location::Unavailable,
        }
    }

    /// The repository to read commits from: `Some` for a top-level or
    /// tracked-subdirectory root, `None` otherwise ([`repo_scope::read_scope`]).
    #[must_use]
    pub fn repo(&self) -> Option<GitRepo> {
        let top_level = match self {
            Self::TopLevel { top_level }
            | Self::Subdirectory { top_level, .. }
            | Self::Untracked { top_level, .. } => top_level.clone(),
            Self::NotARepository | Self::Unavailable { .. } => return None,
        };
        match read_scope(&self.location()) {
            ReadScope::Scoped(prefix) => Some(GitRepo { top_level, prefix }),
            ReadScope::RefuseUntracked | ReadScope::NoRepository => None,
        }
    }

    /// The commit `init` pins for the root: the `HEAD` of the repository
    /// that tracks it, or an empty string when there is none (untracked root,
    /// no work tree, no commit, or git unavailable). Never the `HEAD` of an
    /// enclosing repository that does not track the root
    /// ([`repo_scope::pinned_commit`]).
    #[must_use]
    pub fn head(&self) -> String {
        let head = self.repo().and_then(|repo| repo.head());
        pinned_commit(&self.location(), head).unwrap_or_default()
    }

    /// A one-line warning for roots whose commits Nasca will not read.
    #[must_use]
    pub fn untracked_warning(&self, root: &Path) -> Option<String> {
        match self {
            Self::Untracked { top_level, prefix } => Some(
                UntrackedRoot {
                    root: root.to_path_buf(),
                    top_level: top_level.clone(),
                    prefix: prefix.clone(),
                }
                .to_string(),
            ),
            _ => None,
        }
    }
}

/// A root that lies inside a work tree which does not track it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrackedRoot {
    /// The workspace root as given.
    pub root: PathBuf,
    /// Top level of the enclosing work tree.
    pub top_level: PathBuf,
    /// The root relative to `top_level`.
    pub prefix: String,
}

impl fmt::Display for UntrackedRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is inside the git repository at {} but that repository tracks nothing under {}; \
             Nasca does not read or pin its commits for this root (run `git init` in the root, \
             add the directory to the enclosing repository, or pass a tracked --repo)",
            self.root.display(),
            self.top_level.display(),
            self.prefix.trim_end_matches('/')
        )
    }
}

impl std::error::Error for UntrackedRoot {}

/// The git repository that tracks a workspace root, and the root's place in
/// it. Every git command runs at the work-tree top level, so every path git
/// prints is repository-relative; [`GitRepo::to_git_path`] and
/// [`GitRepo::to_root_path`] translate between those and root-relative paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepo {
    top_level: PathBuf,
    /// The root's components below the top level (`[]` at the top level).
    prefix: Vec<String>,
}

impl GitRepo {
    /// Resolve the repository for commands that read commits on behalf of
    /// `root`.
    ///
    /// An untracked root is an error. When no work tree encloses `root` (or
    /// git is unavailable) the result runs git in `root` itself, so the
    /// command fails exactly as git reports it (an unresolvable revision or
    /// a git runtime error).
    pub fn for_root(root: &Path) -> Result<Self, UntrackedRoot> {
        let location = GitLocation::of(root);
        match read_scope(&location.location()) {
            ReadScope::Scoped(_) => Ok(location.repo().expect("scoped location has a repository")),
            ReadScope::RefuseUntracked => {
                let GitLocation::Untracked { top_level, prefix } = location else {
                    unreachable!("only an untracked root is refused");
                };
                Err(UntrackedRoot {
                    root: root.to_path_buf(),
                    top_level,
                    prefix,
                })
            }
            ReadScope::NoRepository => Ok(Self {
                top_level: fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
                prefix: Vec::new(),
            }),
        }
    }

    /// A repository rooted at `top_level` with no prefix (tests).
    #[cfg(test)]
    pub(crate) fn at_top_level(top_level: &Path) -> Self {
        Self {
            top_level: top_level.to_path_buf(),
            prefix: Vec::new(),
        }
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

    /// A hardened git command for operations that read or write the working
    /// tree (`diff` against the work tree, `status`, `worktree add`):
    /// repository-configured content filters are neutralized
    /// ([`neutralize_content_filters`]).
    #[must_use]
    pub fn worktree_command(&self) -> Command {
        let mut command = self.command();
        neutralize_content_filters(&mut command, &self.top_level);
        command
    }

    /// Repository-relative spelling of a root-relative path
    /// ([`repo_scope::to_git`]).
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
}

/// Ask git for the facts [`classify`] decides on, plus the top level.
fn root_facts(root: &Path) -> (RootFacts, Option<PathBuf>) {
    let mut facts = RootFacts {
        git_runs: false,
        inside_work_tree: false,
        path_prefix: Vec::new(),
        track: TrackProbe::Failed,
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
    let text = String::from_utf8_lossy(&output.stdout);
    // Two lines: the top level, then the prefix (empty at the top level).
    // Split on the last newline so only the prefix must be newline-free.
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let Some((top_text, prefix)) = text.rsplit_once('\n') else {
        // Unexpected output: a work tree with an unknowable prefix, which
        // classifies as unavailable.
        facts.inside_work_tree = true;
        facts.path_prefix = vec![String::new()];
        return (facts, None);
    };
    facts.inside_work_tree = true;
    facts.path_prefix = components(prefix);
    let top_level = fs::canonicalize(top_text).unwrap_or_else(|_| PathBuf::from(top_text));
    if !facts.path_prefix.is_empty() {
        facts.track = match git_command(root)
            .args(["ls-files", "--error-unmatch", "--", "."])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.code())
        {
            Ok(Some(0)) => TrackProbe::Tracked,
            Ok(Some(1)) => TrackProbe::Untracked,
            _ => TrackProbe::Failed,
        };
    }
    (facts, Some(top_level))
}

fn facts_detail(facts: &RootFacts, root: &Path) -> String {
    if facts.git_runs {
        format!(
            "git could not determine whether {} is tracked by its repository",
            root.display()
        )
    } else {
        "git could not be run".to_owned()
    }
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
/// config are untrusted input: `git diff <rev>` and `git status` run the clean
/// filter on stat-dirty files, and `git worktree add` runs the smudge filter
/// on checkout, each an arbitrary command. The configured driver names are
/// read first (from `repo`), then each is overridden (`clean`/`smudge` to
/// `cat`, `process` to the empty value), global attribute files are disabled,
/// and `--no-optional-locks` keeps reads from rewriting the index.
pub fn neutralize_content_filters(command: &mut Command, repo: &Path) {
    command.env("GIT_ATTR_NOSYSTEM", "1");
    for (key, value) in filter_overrides(repo) {
        command.args(["-c", &format!("{key}={value}")]);
    }
    command.args(["-c", "core.attributesFile=/dev/null", "--no-optional-locks"]);
}

/// Repository-configured content-filter keys with a value that disables them.
fn filter_overrides(repo: &Path) -> Vec<(String, String)> {
    let Ok(output) = git_command(repo)
        .args([
            "config",
            "--get-regexp",
            r"^filter\..*\.(clean|smudge|process)$",
        ])
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let config = String::from_utf8_lossy(&output.stdout);
    let mut overrides = Vec::new();
    for line in config.lines() {
        let key = line.split_once(' ').map_or(line, |(key, _)| key);
        if key.ends_with(".clean") || key.ends_with(".smudge") {
            overrides.push((key.to_owned(), "cat".to_owned()));
        } else if key.ends_with(".process") {
            overrides.push((key.to_owned(), String::new()));
        }
    }
    overrides
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_translation_round_trips_under_prefix() {
        let repo = GitRepo {
            top_level: PathBuf::from("/repo"),
            prefix: vec!["services".to_owned(), "api".to_owned()],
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
        let message = UntrackedRoot {
            root: PathBuf::from("/outer/copy"),
            top_level: PathBuf::from("/outer"),
            prefix: "copy/".to_owned(),
        }
        .to_string();
        assert!(message.contains("/outer/copy"), "{message}");
        assert!(message.contains("repository at /outer"), "{message}");
        assert!(message.contains("tracks nothing under copy"), "{message}");
    }
}
