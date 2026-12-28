use super::error::AppError;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::adapters::AdapterRegistry;
use crate::io::git_repo::{GitLocation, GitRepo};
use crate::io::store::{Meta, Store, format_timestamp, unix_now};

/// Shared application service over `.nasca/state.db`.
///
/// The CLI and MCP server both delegate to this type so they emit identical
/// payloads.
///
/// # Workspace lifecycle
///
/// - [`App::init`] canonicalizes the repository root, opens/initializes
///   `.nasca/state.db`, and pins `repo_path`, the current git commit (empty
///   string when the repo is not a git repository or `git` fails), detected
///   built-in adapter ids, and `created_at` in the `meta` table. Re-running
///   `init` is idempotent: it updates the pinned metadata in place, preserves
///   the original `created_at`, and never touches `tasks`,
///   `verified_fragments`, or other workspace tables.
/// - [`App::open`] opens an existing workspace (creating the SQLite schema if
///   missing) without rewriting `meta`.
///
/// # Discovery and exclusions
///
/// [`App::discover`] parses `--include` strings into [`GlobPattern`]s
/// (empty/control-character patterns and patterns whose brace expansion
/// exceeds [`MAX_BRACE_EXPANSIONS`] return
/// [`AppError::InvalidGlobPattern`]), runs the built-in adapter registry, and
/// upserts schema tasks before route tasks in one transaction. Task ids are
/// deterministic (`schema:<name>`, `route:<METHOD> <path>`), and
/// `Store::enqueue_task` preserves an existing task's status and lease on
/// re-discovery.
///
/// Excluded routes are recorded as task rows with id
/// `exclude:<METHOD> <path>`, `kind = requeue`, `status = excluded`, and a
/// [`TaskPayload::Requeue`] payload whose `reason` is the adapter's exclusion
/// reason. They are never returned by [`App::next`] (which only claims
/// pending or stale-claimed rows) and can be counted with
/// `Store::list_tasks(None, Some(TaskStatus::Excluded))`.
///
/// # Claim priority and payload errors
///
/// [`App::next`] with an explicit kind filters to that kind. With `kind =
/// None` it claims in strict priority waves: schema tasks first, then routes,
/// then requeues, returning the first non-empty wave. Each claimed task is
/// assembled into a [`ClaimPayload`] with a fresh schema index built from
/// `verified_fragments` (falling back to the payload's stored index when no
/// verified schema fragments exist yet), lease metadata, source spans,
/// `source_kind`, and route `security`/`view_name` (plus requeue evidence for
/// requeue tasks). A malformed stored payload returns [`AppError::Payload`]
/// after releasing the whole claim batch back to `pending` via
/// [`Store::release_claim`], so valid co-claimed tasks are immediately
/// recoverable.
#[derive(Debug, Default)]
pub struct App {
    pub(super) repo_root: Option<PathBuf>,
    pub(super) store: Option<Store>,
}

/// Structured outcome of [`App::init_with_options`].
///
/// `drifted` is true when an existing workspace was pinned at a different git
/// commit than the current `HEAD`. Without `repin`, the stored pinned commit
/// is preserved (`pinned_commit == previous_commit`) and `repinned` is false.
#[derive(Debug)]
pub struct InitOutcome {
    /// Live application handle for the initialized workspace.
    pub app: App,
    /// Previously pinned commit, when the workspace already had metadata.
    pub previous_commit: Option<String>,
    /// Current git `HEAD` (empty when unavailable, not a git repository, or
    /// the root is inside a repository that does not track it).
    pub current_commit: String,
    /// Commit now stored in `meta.git_commit` (the old pin on un-repinned
    /// drift, otherwise `current_commit`).
    pub pinned_commit: String,
    /// Whether an existing workspace's stored commit differed from `HEAD`.
    pub drifted: bool,
    /// Whether this call accepted the new `HEAD` via `repin`.
    pub repinned: bool,
    /// How the root relates to the enclosing git work tree (issue #153).
    pub git_location: GitLocation,
}

/// Run `command` with `args` and return its stdout when it succeeds.
fn run_git_command(mut command: Command, args: &[&str]) -> Option<String> {
    let output = command.args(args).env("GIT_PAGER", "cat").output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn string_refs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// NUL-separated repository paths from `stdout`, translated to root-relative
/// paths; paths outside the root are dropped.
pub(super) fn root_paths(repo: &GitRepo, stdout: &str) -> Vec<String> {
    repo.scope_paths(stdout.split('\0'))
}

/// Changed paths plus the tracked paths present in the base commit tree.
pub(super) struct ChangedFiles {
    /// Paths that differ between `base` and the working tree (renames list
    /// both the deleted old path and the added new path) plus untracked
    /// files.
    pub(super) changed: BTreeSet<String>,
    /// Paths tracked as files in `base`'s tree. A cited path absent here
    /// (for example untracked when verified) fails closed to full
    /// re-verification rather than trusting the optimization.
    pub(super) tracked_in_base: BTreeSet<String>,
}

/// Files that differ between `base` and the working tree (plus untracked
/// files), or `None` when the optimization cannot be applied safely.
///
/// Paths are relative to `repo_root`. When the root is a tracked
/// subdirectory of a larger repository, every read is restricted to that
/// subdirectory and the prefix is stripped (issue #153); a root the
/// enclosing repository does not track (or no repository at all) disables
/// the optimization. The working-tree diff runs with content filters
/// neutralized and submodules ignored, so neither a repository-configured
/// clean filter nor a submodule's own filters ever execute.
pub(super) fn changed_files_since(repo_root: &Path, base: &str) -> Option<ChangedFiles> {
    let repo = GitLocation::of(repo_root).repo()?;
    let pathspec = repo.pathspec();
    let with_pathspec = |args: &[&str]| -> Vec<String> {
        args.iter()
            .map(|arg| (*arg).to_owned())
            .chain(pathspec.iter().cloned())
            .collect()
    };
    run_git_command(
        repo.command(),
        &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
    )?;
    let ancestor = repo
        .command()
        .args(["merge-base", "--is-ancestor", base, "HEAD"])
        .output()
        .ok()?;
    if !ancestor.status.success() {
        return None;
    }
    let tree_args = with_pathspec(&[
        "--literal-pathspecs",
        "ls-tree",
        "-r",
        "--name-only",
        "-z",
        "--full-tree",
        base,
    ]);
    let tree = run_git_command(repo.command(), &string_refs(&tree_args))?;
    let tracked_in_base: BTreeSet<String> = root_paths(&repo, &tree).into_iter().collect();
    // `--no-renames` forces a rename to appear as a delete of the old path
    // plus an add of the new path, so a citation to the old path is never
    // skipped by rename detection.
    let diff_args = with_pathspec(&[
        "--literal-pathspecs",
        "diff",
        "--no-renames",
        "--name-only",
        "-z",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        base,
    ]);
    let diff = run_git_command(repo.worktree_command().ok()?, &string_refs(&diff_args))?;
    let mut changed: BTreeSet<String> = root_paths(&repo, &diff).into_iter().collect();
    let untracked_args = with_pathspec(&[
        "--literal-pathspecs",
        "ls-files",
        "--full-name",
        "--others",
        "--exclude-standard",
        "-z",
    ]);
    let untracked = run_git_command(repo.command(), &string_refs(&untracked_args))?;
    changed.extend(root_paths(&repo, &untracked));
    Some(ChangedFiles {
        changed,
        tracked_in_base,
    })
}

#[cfg(test)]
thread_local! {
    /// Test-only seam invoked once immediately after the assembly plan is
    /// computed (outside the write transaction) so tests can commit a
    /// concurrent submit or probe through another connection and verify the
    /// optimistic apply detects it and retries without losing the update.
    static AFTER_ASSEMBLY_PLAN_HOOK:
        std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    /// Test-only seam invoked by `init_with_options` after adapter discovery
    /// and before its metadata read-modify-write transaction, so tests can
    /// commit a concurrent assemble metadata update deterministically.
    static BEFORE_INIT_META_TX_HOOK:
        std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    /// Test-only seam invoked after each refresh plan is computed (outside the
    /// write transaction) so tests can commit a concurrent change and verify
    /// the optimistic apply detects it and retries or gives up. Unlike the
    /// assembly hook it runs on every attempt.
    static AFTER_REFRESH_PLAN_HOOK:
        std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn set_after_assembly_plan_hook(hook: impl FnOnce() + 'static) {
    AFTER_ASSEMBLY_PLAN_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
pub(super) fn run_after_assembly_plan_hook() {
    let hook = AFTER_ASSEMBLY_PLAN_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
pub(super) fn set_before_init_meta_tx_hook(hook: impl FnOnce() + 'static) {
    BEFORE_INIT_META_TX_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
pub(super) fn run_before_init_meta_tx_hook() {
    let hook = BEFORE_INIT_META_TX_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
pub(super) fn set_after_refresh_plan_hook(hook: impl FnMut() + 'static) {
    AFTER_REFRESH_PLAN_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
pub(super) fn run_after_refresh_plan_hook() {
    AFTER_REFRESH_PLAN_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(test)]
pub(super) fn clear_after_refresh_plan_hook() {
    AFTER_REFRESH_PLAN_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

/// Outcome of [`exclude_workspace_from_git`], reported by `nasca init`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GitExcludeStatus {
    /// `.nasca/` was appended to the repository's `info/exclude` file.
    Added {
        /// The `info/exclude` file that was written, as an absolute path: the
        /// git directory is canonicalized (`..` and symlinks above `info/`
        /// resolved), and neither `info/` nor `exclude` is a symbolic link
        /// (a symlinked one is refused, see
        /// [`GitExcludeStatus::Failed`]). It belongs to the enclosing git
        /// repository, so it can be outside the repository root (a root that
        /// is a subdirectory of a work tree, a linked worktree, or a
        /// submodule).
        path: PathBuf,
    },
    /// `.nasca/` is already ignored (by `info/exclude`, `.gitignore`, or a
    /// global excludes file); nothing was written.
    AlreadyIgnored,
    /// The repository root is not inside a git work tree; nothing was
    /// written.
    NotGitRepo,
    /// No `git` executable was found in the absolute directories of `PATH`
    /// (empty and relative entries are never searched), so Nasca could not
    /// tell whether the root is a git work tree; nothing was written.
    GitNotFound,
    /// The exclude file could not be written, or was refused because
    /// `info/` or `info/exclude` is a symbolic link or not a directory /
    /// regular file (nothing is written through a link). `init` still
    /// succeeds; the caller should warn so the state DB is not committed by
    /// accident.
    Failed {
        /// Human-readable reason.
        reason: String,
    },
}

/// Pattern appended to `info/exclude` so the workspace state DB stays out of
/// `git status`. Unanchored, so it also covers a workspace initialized in a
/// subdirectory of the work tree.
const NASCA_GIT_EXCLUDE_PATTERN: &str = ".nasca/";

/// Environment variables that point git at a repository, work tree, or index
/// other than the one under `-C`. Nasca always names the repository root
/// explicitly, so an inherited value (for example when run from another
/// repository's git hook) must not redirect its git calls.
///
/// The discovery controls `GIT_CEILING_DIRECTORIES` and
/// `GIT_DISCOVERY_ACROSS_FILESYSTEM` are deliberately kept. They only decide
/// how far up from the root git searches for an enclosing repository (a
/// ceiling stops the walk; the filesystem flag lets it cross, or stops it at,
/// a mount boundary), so they can never point git at a repository that does
/// not enclose the root. They come from the operator's own environment, and a
/// user who sets them (for example to keep tools out of a home-directory
/// repository) expects Nasca to respect them.
const GIT_LOCATION_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    // Pathspec-interpretation switches: Nasca passes cited paths and the
    // workspace prefix as literal pathspecs, so an inherited glob/icase
    // mode must not reinterpret (or, combined with `--literal-pathspecs`,
    // reject) them.
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// A `git -C repo_root` command that cannot execute repository-configured
/// programs.
///
/// A repository's `.git/config` is untrusted input (an agent or an unpacked
/// archive can write it). So every call also disables `core.fsmonitor` (a
/// command git runs when it reads the index), points `core.hooksPath` at
/// `/dev/null`, never starts a pager, forbids every transport
/// (`protocol.allow=never`) and lazy fetches from a partial clone's promisor
/// remote (`GIT_NO_LAZY_FETCH`), so `core.sshCommand`, credential helpers
/// and remote helpers never run, and keeps `submodule.recurse` off; the
/// repository-location variables in [`GIT_LOCATION_ENV`] are removed.
/// Content filters, which only working-tree reads can run, are neutralized
/// separately ([`crate::io::git_repo::neutralize_content_filters`]); diffs
/// pass `--no-ext-diff --no-textconv`.
///
/// `git` itself is resolved through the absolute directories of `PATH` only
/// ([`crate::io::program_path::resolve_program_on_path`]): an empty or `.`
/// entry would otherwise run a `git` planted in the current directory, which
/// is usually the repository. If no `git` is found, the spawn fails as if git
/// were not installed (no commit recorded, `git_exclude` is `git_not_found`).
pub(crate) fn git_command(repo_root: &Path) -> Command {
    let git = find_git().unwrap_or_else(|| {
        // Never `Command::new("git")`: that would fall back to `execvp`'s
        // own search. A path that does not exist fails like a missing git.
        crate::io::program_path::resolve_program_on_path(Path::new("git"), None)
    });
    let mut command = Command::new(git);
    command
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.allow=never",
            "-c",
            "submodule.recurse=false",
        ])
        .arg("-C")
        .arg(repo_root)
        .stdin(std::process::Stdio::null())
        // A partial clone fetches missing objects from its promisor remote on
        // demand, which runs the transport (`core.sshCommand`, credential
        // helpers, remote helpers) from repository config. Nasca only reads
        // local objects; a missing one is an error, not a fetch.
        .env("GIT_NO_LAZY_FETCH", "1");
    for key in GIT_LOCATION_ENV {
        command.env_remove(key);
    }
    #[cfg(test)]
    super::tests::hermetic_git_env(&mut command);
    command
}

/// The `git` that Nasca runs: the first one this process can execute in an
/// absolute `PATH` directory.
fn find_git() -> Option<PathBuf> {
    crate::io::program_path::find_on_path("git", std::env::var_os("PATH").as_deref())
}

/// The exclude file to write for a `--git-path info/exclude` result
/// (relative to `repo_root`, or absolute): the git directory above `info/`
/// is canonicalized, so the result is absolute and free of `..` and of
/// symlinks above `info/`, then `info/exclude` is appended unresolved.
/// The last two components are deliberately not resolved:
/// [`append_exclude_pattern`] refuses them if they are symbolic links.
pub(super) fn exclude_file_location(repo_root: &Path, git_path: &Path) -> Result<PathBuf, String> {
    let joined = repo_root.join(git_path);
    let parts = joined.file_name().zip(joined.parent().and_then(|info| {
        info.file_name()
            .map(|info_name| (info_name, info.parent().unwrap_or(Path::new(""))))
    }));
    let Some((file_name, (info_name, git_dir))) = parts else {
        return Err(format!(
            "unexpected git rev-parse --git-path info/exclude output: {}",
            git_path.display()
        ));
    };
    let git_dir = if git_dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        git_dir
    };
    let canonical =
        fs::canonicalize(git_dir).map_err(|err| format!("{}: {err}", git_dir.display()))?;
    Ok(canonical.join(info_name).join(file_name))
}

/// Keep `.nasca/` out of `git status` by appending it to the repository's
/// `info/exclude` file, idempotently.
///
/// The exclude file is located with `git rev-parse --git-path info/exclude`,
/// which resolves linked worktrees (where `.git` is a file) and
/// `$GIT_COMMON_DIR` correctly. The file belongs to the repository that
/// encloses `repo_root`, so it can be outside `repo_root`. Which git directory
/// that is comes from the repository's own `.git` (a `.git` file,
/// `.git/commondir`, or a symlinked `.git`), so a crafted repository can name
/// another git directory; only the `.nasca/` line is appended there. The reported path
/// is absolute, with the git directory canonicalized. A symbolic link (or a
/// non-directory / non-regular file) at `info/` or `info/exclude` is refused
/// with [`GitExcludeStatus::Failed`] and nothing is written: a repository's
/// `.git/` is untrusted, and appending through a link would modify a file
/// outside the git directory. If `.nasca/` is already ignored (checked with
/// `git check-ignore --no-index`, which never reads the index) or the pattern
/// is already present, nothing is written. Every git call disables
/// `core.fsmonitor` and hooks, ignores inherited `GIT_DIR`-style variables,
/// and runs the `git` found in an absolute `PATH` directory, so neither
/// repository config nor a `git` planted in the repository can make it run
/// a program.
/// Never fails: problems are reported as [`GitExcludeStatus::Failed`].
#[must_use]
pub fn exclude_workspace_from_git(repo_root: &Path) -> GitExcludeStatus {
    if find_git().is_none() {
        return GitExcludeStatus::GitNotFound;
    }
    let git = |args: &[&str]| git_command(repo_root).args(args).output();
    let inside = git(&["rev-parse", "--is-inside-work-tree"]);
    match inside {
        Ok(output) if output.status.success() && output.stdout.trim_ascii() == b"true" => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return GitExcludeStatus::GitNotFound;
        }
        _ => return GitExcludeStatus::NotGitRepo,
    }
    if git(&[
        "check-ignore",
        "--no-index",
        "-q",
        NASCA_GIT_EXCLUDE_PATTERN,
    ])
    .is_ok_and(|output| output.status.success())
    {
        return GitExcludeStatus::AlreadyIgnored;
    }
    let exclude_path = match git(&["rev-parse", "--git-path", "info/exclude"]) {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let relative = PathBuf::from(text.trim_end_matches(['\n', '\r']));
            if relative.as_os_str().is_empty() {
                return GitExcludeStatus::Failed {
                    reason: "git rev-parse --git-path info/exclude returned nothing".to_owned(),
                };
            }
            // `--git-path` is relative to the directory git ran in (`-C`),
            // e.g. `../.git/info/exclude` from a subdirectory root.
            match exclude_file_location(repo_root, &relative) {
                Ok(path) => path,
                Err(reason) => return GitExcludeStatus::Failed { reason },
            }
        }
        Ok(output) => {
            return GitExcludeStatus::Failed {
                reason: format!(
                    "git rev-parse --git-path info/exclude failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            };
        }
        Err(err) => {
            return GitExcludeStatus::Failed {
                reason: format!("could not run git: {err}"),
            };
        }
    };
    match append_exclude_pattern(&exclude_path) {
        Ok(true) => GitExcludeStatus::Added { path: exclude_path },
        Ok(false) => GitExcludeStatus::AlreadyIgnored,
        Err(err) => GitExcludeStatus::Failed {
            reason: format!("{}: {err}", exclude_path.display()),
        },
    }
}

/// Append [`NASCA_GIT_EXCLUDE_PATTERN`] to `path` (an `info/exclude` file)
/// unless a line already names it. Returns whether the file was written.
///
/// Never follows a symbolic link at `info/` or at `path`:
///
/// - `info/` must be a real directory. A missing one is created with
///   `create_dir`, which fails instead of following a link that appears at
///   that name.
/// - `path` must be absent or a regular file.
/// - On Unix the checks are also enforced at open time, closing the window
///   between check and write: `info/` is opened with
///   `O_DIRECTORY | O_NOFOLLOW` and the file with `openat(..., O_NOFOLLOW)`
///   relative to that directory, and the opened file must be a regular file.
///
/// The file is read and appended through the same open handle.
pub(super) fn append_exclude_pattern(path: &Path) -> std::io::Result<bool> {
    use std::io::{Read, Write};
    let refuse = |message: String| std::io::Error::other(message);
    let (Some(info_dir), Some(file_name)) = (path.parent(), path.file_name()) else {
        return Err(refuse(format!("not a file path: {}", path.display())));
    };
    match fs::symlink_metadata(info_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(refuse(format!(
                "{} is a symbolic link; not following it",
                info_dir.display()
            )));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(refuse(format!("{} is not a directory", info_dir.display())));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => fs::create_dir(info_dir)?,
        Err(err) => return Err(err),
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(refuse("is a symbolic link; not following it".to_owned()));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(refuse("is not a regular file".to_owned()));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut file = open_exclude_file(info_dir, file_name)?;
    if !file.metadata()?.is_file() {
        return Err(refuse("is not a regular file".to_owned()));
    }
    let mut existing = String::new();
    file.read_to_string(&mut existing)?;
    let present = existing.lines().map(str::trim).any(|line| {
        matches!(
            line,
            ".nasca" | ".nasca/" | "/.nasca" | "/.nasca/" | ".nasca/**"
        )
    });
    if present {
        return Ok(false);
    }
    let mut addition = String::new();
    if !existing.is_empty() && !existing.ends_with('\n') {
        addition.push('\n');
    }
    addition.push_str("# Nasca workspace state (added by `nasca init`)\n");
    addition.push_str(NASCA_GIT_EXCLUDE_PATTERN);
    addition.push('\n');
    file.write_all(addition.as_bytes())?;
    Ok(true)
}

/// Open `info_dir/file_name` for reading and appending, creating it if
/// missing, without following a symbolic link at either component: the
/// directory is opened with `O_DIRECTORY | O_NOFOLLOW` and the file is
/// opened relative to it with `openat(O_NOFOLLOW)`. `O_NONBLOCK` keeps a
/// FIFO swapped in after the checks from blocking the open; the caller then
/// rejects it as not a regular file.
#[cfg(unix)]
pub(super) fn open_exclude_file(
    info_dir: &Path,
    file_name: &std::ffi::OsStr,
) -> std::io::Result<fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(info_dir)?;
    let name = std::ffi::CString::new(file_name.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mode: libc::c_uint = 0o666;
    // SAFETY: `dir` is an open directory descriptor and `name` a valid
    // NUL-terminated string, both alive for the call; `openat` only reads
    // them.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDWR
                | libc::O_APPEND
                | libc::O_CREAT
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | libc::O_CLOEXEC,
            mode,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` was just returned by `openat`, is valid, and is owned by
    // nothing else.
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

/// Open `info_dir/file_name` for reading and appending, creating it if
/// missing. Off Unix the symbolic-link refusal relies on the
/// `symlink_metadata` checks in [`append_exclude_pattern`] just before.
#[cfg(not(unix))]
pub(super) fn open_exclude_file(
    info_dir: &Path,
    file_name: &std::ffi::OsStr,
) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(info_dir.join(file_name))
}

/// `HEAD` of the repository that tracks `repo`, or an empty string (no work
/// tree, no commit, git unavailable, or `repo` inside a work tree that does
/// not track it; see [`crate::io::git_repo::GitLocation`]).
pub(super) fn git_head(repo: &Path) -> String {
    GitLocation::of(repo).head()
}

impl App {
    /// Create an `App` rooted at `repo_root` without opening its workspace.
    ///
    /// Use [`App::open`] or [`App::init`] to get an app with a live store.
    pub fn new(repo_root: impl Into<PathBuf>) -> Self {
        Self {
            repo_root: Some(repo_root.into()),
            store: None,
        }
    }

    /// Open an existing workspace rooted at `repo_root`.
    ///
    /// The repository root is canonicalized and `<repo>/.nasca/state.db` is
    /// opened (creating/migrating the schema if necessary). Metadata is not
    /// rewritten; use [`App::init`] to pin or refresh it.
    pub fn open(repo_root: impl AsRef<Path>) -> Result<Self, AppError> {
        let repo_root = fs::canonicalize(repo_root.as_ref())?;
        let store = Store::open_workspace(&repo_root)?;
        Ok(Self {
            repo_root: Some(repo_root),
            store: Some(store),
        })
    }

    /// Initialize (or re-initialize) the workspace rooted at `repo_root`.
    ///
    /// Writes the pinned metadata row (`repo_path`, `git_commit`,
    /// `adapters_json`, `created_at`) via [`Store::set_meta`]. Re-init updates
    /// metadata in place without clobbering tasks or verified fragments. On an
    /// existing workspace whose stored `git_commit` differs from `HEAD`, the
    /// old pin is preserved (not silently re-pinned); use
    /// [`App::init_with_options`] with `repin = true` to accept the new SHA.
    pub fn init(repo_root: impl AsRef<Path>) -> Result<Self, AppError> {
        Ok(Self::init_with_options(repo_root, false)?.app)
    }

    /// Initialize (or re-initialize) the workspace rooted at `repo_root`,
    /// reporting commit drift and optionally accepting a new commit via
    /// `repin`.
    ///
    /// First initialization pins the current `HEAD` (empty outside git or
    /// when `git` is unavailable). Re-initializing an existing workspace
    /// preserves `created_at`, the persisted assembly metadata
    /// (`spec_title`, `spec_version`, `servers_json`, `emitted_outputs_json`),
    /// and never clobbers tasks or verified fragments. The metadata
    /// read-preserve-write runs inside one `IMMEDIATE` transaction after
    /// adapter discovery, so a concurrent `assemble` metadata update cannot be
    /// overwritten by a stale pre-transaction read. When the stored
    /// `meta.git_commit` differs from the current `HEAD`, the old commit stays
    /// pinned unless `repin` is true; [`InitOutcome`] reports `drifted`,
    /// `previous_commit`, and `current_commit`.
    pub fn init_with_options(
        repo_root: impl AsRef<Path>,
        repin: bool,
    ) -> Result<InitOutcome, AppError> {
        let repo_root = fs::canonicalize(repo_root.as_ref())?;
        let mut store = Store::open_workspace(&repo_root)?;
        let git_location = GitLocation::of(&repo_root);
        let current_commit = git_location.head();
        let registry = AdapterRegistry::with_builtin_adapters();
        let detected = registry.detect_all(&repo_root);
        let adapters_json = serde_json::to_string(&detected)?;
        #[cfg(test)]
        run_before_init_meta_tx_hook();
        let now = format_timestamp(unix_now());
        let (previous_commit, drifted, pinned_commit, repinned) = store.with_transaction(|tx| {
            let previous_meta = tx.get_meta()?;
            let previous_commit = previous_meta.as_ref().map(|meta| meta.git_commit.clone());
            let drifted = previous_meta
                .as_ref()
                .is_some_and(|meta| meta.git_commit != current_commit);
            let pinned_commit = if drifted && !repin {
                previous_commit.clone().unwrap_or_default()
            } else {
                current_commit.clone()
            };
            let meta = Meta {
                repo_path: repo_root.to_string_lossy().into_owned(),
                git_commit: pinned_commit.clone(),
                adapters_json: adapters_json.clone(),
                created_at: previous_meta
                    .as_ref()
                    .map(|meta| meta.created_at.clone())
                    .unwrap_or_else(|| now.clone()),
                spec_title: previous_meta
                    .as_ref()
                    .and_then(|meta| meta.spec_title.clone()),
                spec_version: previous_meta
                    .as_ref()
                    .and_then(|meta| meta.spec_version.clone()),
                servers_json: previous_meta
                    .as_ref()
                    .and_then(|meta| meta.servers_json.clone()),
                emitted_outputs_json: previous_meta
                    .as_ref()
                    .and_then(|meta| meta.emitted_outputs_json.clone()),
                examples_mode: previous_meta
                    .as_ref()
                    .and_then(|meta| meta.examples_mode.clone()),
            };
            tx.set_meta(&meta)?;
            Ok((previous_commit, drifted, pinned_commit, drifted && repin))
        })?;
        let app = Self {
            repo_root: Some(repo_root),
            store: Some(store),
        };
        Ok(InitOutcome {
            app,
            previous_commit,
            current_commit,
            pinned_commit,
            drifted,
            repinned,
            git_location,
        })
    }

    /// Return the repository root this app was initialized with, if any.
    pub fn repo_root(&self) -> Option<&Path> {
        self.repo_root.as_deref()
    }

    /// Borrow the open state store, if this app was opened/initialized.
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// Mutably borrow the open state store, if this app was opened/initialized.
    pub fn store_mut(&mut self) -> Option<&mut Store> {
        self.store.as_mut()
    }

    pub(super) fn require_store(&self) -> Result<&Store, AppError> {
        self.store
            .as_ref()
            .ok_or_else(|| AppError::WorkspaceNotOpen {
                repo_root: self.repo_root.clone(),
            })
    }

    pub(super) fn require_store_mut(&mut self) -> Result<&mut Store, AppError> {
        self.store
            .as_mut()
            .ok_or_else(|| AppError::WorkspaceNotOpen {
                repo_root: self.repo_root.clone(),
            })
    }
}
