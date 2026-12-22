//! `nasca doctor`: repository and integration readiness checks.
//!
//! See issue #113.
//!
//! Unlike the other CLI commands, `doctor` never opens the workspace through
//! [`crate::app::App`]: that would create `.nasca/state.db` and migrate it to
//! [`crate::io::store::SCHEMA_VERSION`], hiding exactly the conditions doctor
//! is meant to report. It inspects a private, read-only copy of an existing
//! SQLite file instead, so a pending migration is a warning rather than
//! something doctor performs and the real workspace is never written to.
//!
//! Every check carries a stable dotted `id`, a status (`ok`, `warn`, `fail`),
//! a one-line message, and (for anything not `ok`) a fix hint. `warn` means
//! "works, but something is degraded or pending"; `fail` means the workspace
//! or configuration cannot be used until it is fixed, and makes the command
//! exit `1`. Warnings never change the exit code.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::adapters::AdapterRegistry;
use crate::io::probe_runner::{
    BaseUrlPolicy, DEFAULT_PROBE_PLAN_FILE, ProbePlan, is_localhost_url,
};
use crate::io::store::SCHEMA_VERSION;
use crate::io::vimanam::{VIMANAM_BIN_ENV, VimanamOptions, VimanamStatus, detect};

/// Status of one doctor check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// Healthy.
    Ok,
    /// Usable, but degraded or something is pending.
    Warn,
    /// Unusable until fixed; makes `nasca doctor` exit `1`.
    Fail,
}

impl CheckStatus {
    /// Lowercase spelling used in JSON and human output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

/// One diagnosed item with an optional fix hint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    /// Stable dotted identifier (for example `workspace.schema`).
    pub id: String,
    /// Severity of this item.
    pub status: CheckStatus,
    /// One-line description of what was found.
    pub message: String,
    /// How to fix or improve it; omitted when there is nothing to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl DoctorCheck {
    /// A passing check.
    #[must_use]
    pub fn ok(id: &str, message: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Ok, message)
    }

    /// A degraded-but-usable check.
    #[must_use]
    pub fn warn(id: &str, message: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Warn, message)
    }

    /// A hard-failure check.
    #[must_use]
    pub fn fail(id: &str, message: impl Into<String>) -> Self {
        Self::new(id, CheckStatus::Fail, message)
    }

    fn new(id: &str, status: CheckStatus, message: impl Into<String>) -> Self {
        Self {
            id: id.to_owned(),
            status,
            message: message.into(),
            hint: None,
        }
    }

    /// Attach a fix hint.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Counts of check statuses in a [`DoctorReport`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorSummary {
    /// Checks with [`CheckStatus::Ok`].
    pub ok: usize,
    /// Checks with [`CheckStatus::Warn`].
    pub warn: usize,
    /// Checks with [`CheckStatus::Fail`].
    pub fail: usize,
}

impl DoctorSummary {
    fn of(checks: &[DoctorCheck]) -> Self {
        let mut summary = Self::default();
        for check in checks {
            match check.status {
                CheckStatus::Ok => summary.ok += 1,
                CheckStatus::Warn => summary.warn += 1,
                CheckStatus::Fail => summary.fail += 1,
            }
        }
        summary
    }
}

/// Read-only snapshot of the workspace database, when one exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    /// Path of `.nasca/state.db`.
    pub path: PathBuf,
    /// Whether the database file exists.
    pub exists: bool,
    /// `PRAGMA user_version` read without migrating, when readable.
    pub schema_version: Option<i32>,
    /// Schema version this Nasca build supports.
    pub supported_schema_version: i32,
    /// Whether a `meta` row is present.
    pub meta_present: bool,
    /// Repository root recorded in workspace metadata.
    pub repo_path: Option<String>,
    /// Git commit pinned in workspace metadata.
    pub pinned_commit: Option<String>,
    /// Current `HEAD`, when the repository is a git work tree with commits.
    pub head_commit: Option<String>,
    /// Total task rows, when the `tasks` table is readable.
    pub tasks_total: Option<usize>,
}

/// Structured result of `nasca doctor --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    /// Every check, in a stable order.
    pub checks: Vec<DoctorCheck>,
    /// Status totals over [`Self::checks`].
    pub summary: DoctorSummary,
    /// Workspace database snapshot, or `null` when the repository path
    /// cannot be inspected.
    #[serde(default)]
    pub workspace: Option<WorkspaceSnapshot>,
}

impl DoctorReport {
    /// Whether any check is a hard failure (the command then exits `1`).
    #[must_use]
    pub fn has_failures(&self) -> bool {
        self.summary.fail > 0
    }
}

/// Options accepted by `nasca doctor`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoctorOptions {
    /// `--vimanam PATH`: explicit binary selection, overriding
    /// `NASCA_VIMANAM_BIN` and `PATH`.
    pub vimanam: Option<PathBuf>,
}

/// Diagnose `repo` without creating or migrating anything.
///
/// Runs the git, workspace, adapter, Vimanam, probe-plan, assembled-spec, and
/// MCP-configuration checks and returns them with a status summary.
#[must_use]
pub fn diagnose(repo: &Path, options: &DoctorOptions) -> DoctorReport {
    let canonical = fs::canonicalize(repo).ok();
    let repo_root = canonical.as_deref().unwrap_or(repo);
    if !repo_root.is_dir() {
        let checks = vec![
            DoctorCheck::fail(
                "repository.path",
                format!(
                    "repository path does not exist or is not a directory: {}",
                    repo.display()
                ),
            )
            .with_hint("pass `--repo PATH` pointing at an existing repository"),
        ];
        return finish(checks, None);
    }

    let git = git_facts(repo_root);
    let mut checks = git_checks(&git);
    let workspace = inspect_workspace(repo_root, git.head.as_deref());
    checks.extend(workspace.checks.iter().cloned());
    checks.extend(adapter_checks(repo_root));
    checks.push(vimanam_check(options));
    checks.extend(probe_checks(repo_root));
    checks.extend(spec_checks(repo_root, workspace.emitted_outputs.as_deref()));
    checks.push(mcp_config_check(repo_root, options));

    finish(checks, Some(workspace.snapshot))
}

fn finish(checks: Vec<DoctorCheck>, workspace: Option<WorkspaceSnapshot>) -> DoctorReport {
    let summary = DoctorSummary::of(&checks);
    DoctorReport {
        checks,
        summary,
        workspace,
    }
}

// ---------------------------------------------------------------------------
// Git state
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct GitFacts {
    /// Whether a `git` binary could be spawned at all.
    available: bool,
    /// Whether the path is inside a git work tree.
    inside_work_tree: bool,
    /// Work-tree root reported by git.
    top_level: Option<PathBuf>,
    /// How the workspace root relates to that work tree (issue #153).
    location: Option<crate::io::git_repo::GitLocation>,
    /// Why Nasca will not read this root's working tree, if it will not.
    refusal: Option<crate::io::git_repo::RootRefused>,
    /// Current `HEAD`, when the repository has a commit.
    head: Option<String>,
    /// Porcelain status lines with `.nasca/` entries filtered out, or
    /// `None` when `git status` could not be determined.
    dirty: Option<Vec<String>>,
    /// Whether `.nasca/` is ignored (`.gitignore`, `info/exclude`, or global).
    nasca_ignored: bool,
}

fn git_checks(git: &GitFacts) -> Vec<DoctorCheck> {
    let mut checks = Vec::new();
    if !git.available {
        checks.push(
            DoctorCheck::warn("git.repository", "git was not found on PATH")
                .with_hint("install git; Nasca still works, but commits cannot be pinned"),
        );
        return checks;
    }
    if !git.inside_work_tree {
        checks.push(
            DoctorCheck::warn("git.repository", "not a git repository")
                .with_hint("run `git init`; Nasca works without git, but provenance is weaker"),
        );
        return checks;
    }
    let root = git.top_level.as_deref().map_or_else(
        || "(unknown root)".to_owned(),
        |path| path.display().to_string(),
    );
    if let Some(refusal) = &git.refusal {
        let hint = match refusal.reason {
            crate::core::repo_scope::Refusal::UninitializedSubmodule => {
                "run `git submodule update --init` for this path in the superproject"
            }
            crate::core::repo_scope::Refusal::TrackingUnknown => {
                "run `git status` in the enclosing repository and repair its index"
            }
            _ => "run `git init` in the workspace root, or add it to the enclosing repository",
        };
        checks.push(DoctorCheck::warn("git.repository", refusal.to_string()).with_hint(hint));
        return checks;
    }
    let commit = match &git.head {
        Some(head) => format!("HEAD {}", short_commit(head)),
        None => "no commits yet".to_owned(),
    };
    let scope = match &git.location {
        Some(crate::io::git_repo::GitLocation::Subdirectory { prefix, .. }) => {
            format!("; workspace is the tracked subdirectory {prefix}")
        }
        _ => String::new(),
    };
    checks.push(DoctorCheck::ok(
        "git.repository",
        format!("git repository at {root} ({commit}){scope}"),
    ));
    match &git.dirty {
        Some(dirty) if dirty.is_empty() => {
            checks.push(DoctorCheck::ok("git.worktree", "working tree is clean"));
        }
        None => {
            checks.push(
                DoctorCheck::warn(
                    "git.worktree",
                    "cannot determine working tree state (git status failed)",
                )
                .with_hint("check the git repository and .git/index permissions, then retry"),
            );
        }
        Some(dirty) => {
            checks.push(
                DoctorCheck::warn(
                    "git.worktree",
                    format!(
                        "working tree has {} changed path(s) (`.nasca/` excluded)",
                        dirty.len()
                    ),
                )
                .with_hint("commit or stash changes for reproducible citations and pins"),
            );
        }
    }
    if git.nasca_ignored {
        checks.push(DoctorCheck::ok(
            "git.exclude",
            "`.nasca/` is excluded from git",
        ));
    } else {
        checks.push(
            DoctorCheck::warn("git.exclude", "`.nasca/` is not excluded from git").with_hint(
                "run `nasca init` (adds it to info/exclude) or add `.nasca/` to .gitignore",
            ),
        );
    }
    checks
}

fn git_facts(repo: &Path) -> GitFacts {
    let mut facts = GitFacts::default();
    let Some((_, inside)) = git_capture(repo, &["rev-parse", "--is-inside-work-tree"]) else {
        return facts;
    };
    facts.available = true;
    if inside.trim() != "true" {
        return facts;
    }
    facts.inside_work_tree = true;
    let location = crate::io::git_repo::GitLocation::of(repo);
    facts.refusal = location.work_tree_refusal(repo);
    facts.location = Some(location);
    facts.top_level = git_capture(repo, &["rev-parse", "--show-toplevel"])
        .filter(|(success, _)| *success)
        .map(|(_, text)| PathBuf::from(text.trim()));
    facts.head = git_capture(repo, &["rev-parse", "--verify", "HEAD"])
        .filter(|(success, _)| *success)
        .map(|(_, text)| text.trim().to_owned())
        .filter(|head| !head.is_empty());
    facts.dirty = git_status(repo)
        .filter(|(success, _)| *success)
        .map(|(_, text)| {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .filter(|line| !status_line_touches_nasca(line))
                .map(str::to_owned)
                .collect::<Vec<String>>()
        });
    facts.nasca_ignored = git_capture(
        repo,
        &["check-ignore", "--no-index", "-q", "--", ".nasca/state.db"],
    )
    .is_some_and(|(success, _)| success);
    facts
}

/// `git status` limited to the repository root, with every content filter
/// neutralized, index refresh disabled
/// ([`crate::io::git_repo::neutralize_content_filters`]), and submodules
/// ignored (git would otherwise run `status` inside each one, under the
/// submodule's own, un-neutralized filter config).
fn git_status(repo: &Path) -> Option<(bool, String)> {
    let mut command = crate::app::git_command(repo);
    crate::io::git_repo::neutralize_content_filters(&mut command, repo);
    command.args([
        "status",
        "--porcelain=v1",
        "--untracked-files=normal",
        "--ignore-submodules=all",
        "--",
        ".",
    ]);
    let output = command.stdin(Stdio::null()).output().ok()?;
    Some((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

/// Run git with Nasca's hardened repository-location handling.
///
/// Returns `None` when git could not be spawned; otherwise the exit status
/// and stdout.
fn git_capture(repo: &Path, args: &[&str]) -> Option<(bool, String)> {
    let output = crate::app::git_command(repo)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    Some((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

/// Whether a porcelain status line refers to the `.nasca/` workspace.
fn status_line_touches_nasca(line: &str) -> bool {
    let path = line.get(3..).unwrap_or(line);
    path.split(" -> ")
        .any(|part| part.trim_matches('"').starts_with(".nasca/"))
}

fn short_commit(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

// ---------------------------------------------------------------------------
// Workspace database (read-only; never migrates)
// ---------------------------------------------------------------------------

struct WorkspaceInspection {
    snapshot: WorkspaceSnapshot,
    checks: Vec<DoctorCheck>,
    emitted_outputs: Option<String>,
}

fn inspect_workspace(repo_root: &Path, head: Option<&str>) -> WorkspaceInspection {
    let path = repo_root.join(".nasca").join("state.db");
    let mut snapshot = WorkspaceSnapshot {
        path: path.clone(),
        exists: path.is_file(),
        schema_version: None,
        supported_schema_version: SCHEMA_VERSION,
        meta_present: false,
        repo_path: None,
        pinned_commit: None,
        head_commit: head.map(str::to_owned),
        tasks_total: None,
    };
    let mut checks = Vec::new();
    let mut emitted_outputs = None;

    if !snapshot.exists {
        checks.push(
            DoctorCheck::warn(
                "workspace.database",
                format!("workspace not initialized: {} is missing", path.display()),
            )
            .with_hint("run `nasca init`"),
        );
        return WorkspaceInspection {
            snapshot,
            checks,
            emitted_outputs,
        };
    }

    // Inspect a private copy: a WAL workspace may need a `-shm` file even for
    // a read-only handle, and a read-write fallback could checkpoint or write.
    // Copying (database plus any `-wal`/`-shm`) guarantees the real workspace
    // is never opened, written, or left with new side files.
    let copy = match InspectionCopy::new(&path) {
        Ok(copy) => copy,
        Err(err) => {
            checks.push(
                DoctorCheck::fail(
                    "workspace.database",
                    format!("cannot read {}: {err}", path.display()),
                )
                .with_hint(
                    "check file permissions and that the temporary directory is writable \
                     (`TMPDIR`); if another Nasca process is writing, retry",
                ),
            );
            return WorkspaceInspection {
                snapshot,
                checks,
                emitted_outputs,
            };
        }
    };
    let conn = match open_inspection_copy(&copy.database()) {
        Ok(conn) => conn,
        Err(err) => {
            checks.push(
                DoctorCheck::fail(
                    "workspace.database",
                    format!("cannot open a read-only copy of {}: {err}", path.display()),
                )
                .with_hint("check file permissions; if another Nasca process is writing, retry"),
            );
            return WorkspaceInspection {
                snapshot,
                checks,
                emitted_outputs,
            };
        }
    };

    let version = match conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0)) {
        Ok(version) => version,
        Err(err) => {
            checks.push(
                DoctorCheck::fail(
                    "workspace.database",
                    format!("{} is not a readable Nasca database: {err}", path.display()),
                )
                .with_hint(
                    "back up the file first; if it is corrupt, re-run `nasca init` \
                     to rebuild the workspace",
                ),
            );
            return WorkspaceInspection {
                snapshot,
                checks,
                emitted_outputs,
            };
        }
    };
    snapshot.schema_version = Some(version);
    checks.push(DoctorCheck::ok(
        "workspace.database",
        format!("workspace database: {}", path.display()),
    ));
    if version == SCHEMA_VERSION {
        checks.push(DoctorCheck::ok(
            "workspace.schema",
            format!("schema v{version} (current)"),
        ));
    } else if version < SCHEMA_VERSION {
        checks.push(
            DoctorCheck::warn(
                "workspace.schema",
                format!("schema v{version}; migration to v{SCHEMA_VERSION} is pending"),
            )
            .with_hint("run any nasca command (for example `nasca init`) to migrate automatically"),
        );
    } else {
        checks.push(
            DoctorCheck::fail(
                "workspace.schema",
                format!("schema v{version} is newer than the supported v{SCHEMA_VERSION}"),
            )
            .with_hint("upgrade nasca to a version that supports this workspace"),
        );
    }

    if table_exists(&conn, "meta") {
        match conn
            .query_row(
                "SELECT repo_path, git_commit, emitted_outputs_json FROM meta LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
        {
            Ok(Some((repo_path, git_commit, emitted))) => {
                snapshot.meta_present = true;
                snapshot.repo_path = Some(repo_path.clone());
                snapshot.pinned_commit = Some(git_commit.clone());
                emitted_outputs = emitted;
                let stored = Path::new(&repo_path);
                if stored == repo_root {
                    checks.push(DoctorCheck::ok(
                        "workspace.meta",
                        format!("workspace metadata: {}", stored.display()),
                    ));
                } else {
                    checks.push(
                        DoctorCheck::warn(
                            "workspace.meta",
                            format!(
                                "workspace metadata points at {} but this repository is {}",
                                stored.display(),
                                repo_root.display()
                            ),
                        )
                        .with_hint("run `nasca init` here, or remove the stale `.nasca/state.db`"),
                    );
                }
                if let Some(head) = head {
                    if git_commit.is_empty() {
                        checks.push(
                            DoctorCheck::warn(
                                "workspace.pin",
                                "workspace has no pinned git commit",
                            )
                            .with_hint("run `nasca init`"),
                        );
                    } else if git_commit == head {
                        checks.push(DoctorCheck::ok(
                            "workspace.pin",
                            format!("pinned at {} (matches HEAD)", short_commit(&git_commit)),
                        ));
                    } else {
                        checks.push(
                            DoctorCheck::warn(
                                "workspace.pin",
                                format!(
                                    "workspace pinned at {} but HEAD is {}",
                                    short_commit(&git_commit),
                                    short_commit(head)
                                ),
                            )
                            .with_hint("run `nasca init --repin` to accept the new commit"),
                        );
                    }
                }
            }
            Ok(None) => checks.push(
                DoctorCheck::warn("workspace.meta", "workspace has no metadata row")
                    .with_hint("run `nasca init`"),
            ),
            Err(err) => checks.push(
                DoctorCheck::warn(
                    "workspace.meta",
                    format!("cannot read workspace metadata: {err}"),
                )
                .with_hint("run `nasca init`"),
            ),
        }
    } else {
        checks.push(
            DoctorCheck::warn(
                "workspace.meta",
                format!("meta table is missing (schema v{version})"),
            )
            .with_hint("run any nasca command to migrate, then `nasca init`"),
        );
    }

    if table_exists(&conn, "tasks") {
        match task_status_counts(&conn) {
            Ok(counts) => {
                let total: usize = counts.values().sum();
                snapshot.tasks_total = Some(total);
                let summary = format_task_counts(&counts);
                if total == 0 {
                    checks.push(
                        DoctorCheck::warn("workspace.tasks", format!("no tasks yet ({summary})"))
                            .with_hint("run `nasca discover`"),
                    );
                } else {
                    match claimed_without_metadata(&conn) {
                        Ok(0) => checks.push(DoctorCheck::ok("workspace.tasks", summary)),
                        Ok(inconsistent) => checks.push(
                            DoctorCheck::warn(
                                "workspace.tasks",
                                format!(
                                    "{summary}; {inconsistent} claimed row(s) missing claim metadata"
                                ),
                            )
                            .with_hint("`nasca next` reclaims them once their lease is stale"),
                        ),
                        Err(err) => checks.push(
                            DoctorCheck::warn(
                                "workspace.tasks",
                                format!("{summary}; cannot inspect claim metadata: {err}"),
                            )
                            .with_hint("run any nasca command to migrate the schema"),
                        ),
                    }
                }
            }
            Err(err) => checks.push(
                DoctorCheck::warn("workspace.tasks", format!("cannot read tasks: {err}"))
                    .with_hint("run any nasca command to migrate the schema"),
            ),
        }
    } else {
        checks.push(
            DoctorCheck::warn(
                "workspace.tasks",
                format!("tasks table is missing (schema v{version})"),
            )
            .with_hint("run any nasca command to migrate the schema"),
        );
    }

    WorkspaceInspection {
        snapshot,
        checks,
        emitted_outputs,
    }
}

/// Private copy of the workspace database used for read-only inspection.
///
/// The copy lives in a fresh directory under the system temp directory (the
/// database plus any `-wal`/`-shm` side files) and is removed on drop. Any
/// journal files SQLite creates while reading land in that directory, never
/// beside the real workspace.
struct InspectionCopy {
    dir: PathBuf,
}

impl InspectionCopy {
    fn new(path: &Path) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!(
            "nasca-doctor-{}-{}",
            std::process::id(),
            unique_suffix()
        ));
        // `create_dir` fails when the path already exists, so a pre-created
        // path or symlink cannot be followed.
        fs::create_dir(&dir)?;
        let copy = Self { dir };
        restrict_permissions(&copy.dir, 0o700)?;
        fs::copy(path, copy.database())?;
        restrict_permissions(&copy.database(), 0o600)?;
        for suffix in ["-wal", "-shm"] {
            let source = sqlite_sidecar(path, suffix);
            if source.is_file() {
                let destination = sqlite_sidecar(&copy.database(), suffix);
                fs::copy(&source, &destination)?;
                restrict_permissions(&destination, 0o600)?;
            }
        }
        Ok(copy)
    }

    fn database(&self) -> PathBuf {
        self.dir.join("state.db")
    }
}

impl Drop for InspectionCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Restrict `path` to owner-only permissions on Unix.
#[cfg(unix)]
fn restrict_permissions(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// No-op on non-Unix platforms (no POSIX permission bits).
#[cfg(not(unix))]
fn restrict_permissions(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// `state.db` -> `state.db-wal` / `state.db-shm`.
fn sqlite_sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

fn unique_suffix() -> u128 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let count = u128::from(COUNTER.fetch_add(1, Ordering::Relaxed));
    nanos ^ (count << 64)
}

/// Open the copied database read-only; it is a scratch file, so SQLite may
/// create its own `-shm`/`-journal` files inside the copy directory.
fn open_inspection_copy(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let _ = conn.busy_timeout(Duration::from_secs(2));
    Ok(conn)
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn task_status_counts(conn: &Connection) -> rusqlite::Result<BTreeMap<String, usize>> {
    let mut stmt = conn.prepare("SELECT status, COUNT(*) FROM tasks GROUP BY status")?;
    let rows = stmt.query_map([], |row| {
        let status: String = row.get(0)?;
        let count: i64 = row.get(1)?;
        Ok((status, usize::try_from(count).unwrap_or(0)))
    })?;
    rows.collect()
}

fn claimed_without_metadata(conn: &Connection) -> rusqlite::Result<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM tasks
         WHERE status = 'claimed' AND (claim_id IS NULL OR claimed_at IS NULL)",
        [],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(count).unwrap_or(0))
}

fn format_task_counts(counts: &BTreeMap<String, usize>) -> String {
    let total: usize = counts.values().sum();
    let ordered = ["pending", "claimed", "done", "excluded"];
    let mut parts = vec![format!("total={total}")];
    for status in ordered {
        if let Some(count) = counts.get(status) {
            parts.push(format!("{status}={count}"));
        }
    }
    for (status, count) in counts {
        if !ordered.contains(&status.as_str()) {
            parts.push(format!("{status}={count}"));
        }
    }
    format!("tasks: {}", parts.join(" "))
}

// ---------------------------------------------------------------------------
// Adapters
// ---------------------------------------------------------------------------

/// Framework markers with no built-in adapter: `(manifest, lowercase needle,
/// label)`.
const UNSUPPORTED_FRAMEWORK_MARKERS: &[(&str, &str, &str)] = &[
    ("requirements.txt", "django", "Django (Python)"),
    ("requirements.txt", "flask", "Flask (Python)"),
    ("pyproject.toml", "django", "Django (Python)"),
    ("pyproject.toml", "flask", "Flask (Python)"),
    ("Pipfile", "django", "Django (Python)"),
    ("Pipfile", "flask", "Flask (Python)"),
    ("setup.py", "django", "Django (Python)"),
    ("setup.py", "flask", "Flask (Python)"),
    ("package.json", "\"fastify\"", "Fastify (Node.js)"),
    ("package.json", "\"koa\"", "Koa (Node.js)"),
    ("package.json", "\"@hapi/hapi\"", "hapi (Node.js)"),
    ("package.json", "\"@nestjs/core\"", "NestJS (Node.js)"),
    ("package.json", "\"hono\"", "Hono (Node.js)"),
    ("package.json", "\"next\"", "Next.js (Node.js)"),
    ("Gemfile", "rails", "Rails (Ruby)"),
    ("Gemfile", "sinatra", "Sinatra (Ruby)"),
    ("go.mod", "github.com/gin-gonic/gin", "Gin (Go)"),
    ("go.mod", "github.com/labstack/echo", "Echo (Go)"),
    ("go.mod", "github.com/gofiber/fiber", "Fiber (Go)"),
    ("pom.xml", "spring-boot", "Spring Boot (Java)"),
    ("build.gradle", "spring-boot", "Spring Boot (Java)"),
    ("composer.json", "laravel/framework", "Laravel (PHP)"),
    ("Cargo.toml", "actix-web", "Actix Web (Rust)"),
    ("Cargo.toml", "rocket", "Rocket (Rust)"),
    ("Cargo.toml", "warp", "Warp (Rust)"),
];

fn adapter_checks(repo_root: &Path) -> Vec<DoctorCheck> {
    let registry = AdapterRegistry::with_builtin_adapters();
    let detected = registry.detect_all(repo_root);
    let mut checks = Vec::new();
    if detected.is_empty() {
        checks.push(
            DoctorCheck::warn("adapters.detected", "no built-in adapter matched").with_hint(
                "Nasca can still register routes with `nasca register-route`; \
                 see docs/framework-support.mdx",
            ),
        );
    } else {
        checks.push(DoctorCheck::ok(
            "adapters.detected",
            format!("matched adapters: {}", detected.join(", ")),
        ));
    }
    let unsupported = unsupported_frameworks(repo_root);
    if unsupported.is_empty() {
        checks.push(DoctorCheck::ok(
            "adapters.unsupported",
            "no unsupported framework markers detected",
        ));
    } else {
        checks.push(
            DoctorCheck::warn(
                "adapters.unsupported",
                format!(
                    "framework markers without a built-in adapter: {}",
                    unsupported.join(", ")
                ),
            )
            .with_hint(
                "register their routes with `nasca register-route`, \
                 or request an adapter",
            ),
        );
    }
    checks
}

fn unsupported_frameworks(repo: &Path) -> Vec<String> {
    let mut file_contents: BTreeMap<&str, Option<String>> = BTreeMap::new();
    let mut labels = BTreeSet::new();
    for &(file, needle, label) in UNSUPPORTED_FRAMEWORK_MARKERS {
        let content = file_contents.entry(file).or_insert_with(|| {
            fs::read_to_string(repo.join(file))
                .ok()
                .map(|text| text.to_lowercase())
        });
        if content.as_deref().is_some_and(|text| text.contains(needle)) {
            labels.insert(label.to_owned());
        }
    }
    labels.into_iter().collect()
}

// ---------------------------------------------------------------------------
// Vimanam
// ---------------------------------------------------------------------------

fn vimanam_check(options: &DoctorOptions) -> DoctorCheck {
    let mut vimanam = VimanamOptions::default();
    if let Some(binary) = &options.vimanam {
        vimanam = vimanam.with_binary(binary.clone());
    }
    let binary = vimanam.binary.display().to_string();
    match detect(&vimanam) {
        VimanamStatus::Ready { version } => DoctorCheck::ok(
            "vimanam.binary",
            format!("vimanam {version} at {binary} (surface available)"),
        ),
        VimanamStatus::Missing => DoctorCheck::warn(
            "vimanam.binary",
            format!("vimanam was not found ({binary})"),
        )
        .with_hint(
            "install vimanam, pass `--vimanam PATH`, or set NASCA_VIMANAM_BIN; \
             `nasca check` degrades cleanly without it",
        ),
        VimanamStatus::TooOld { version } => DoctorCheck::warn(
            "vimanam.binary",
            format!("vimanam {version} at {binary} has no functional `surface` subcommand"),
        )
        .with_hint("upgrade vimanam to a version that provides `vimanam surface`"),
        VimanamStatus::SurfaceUnavailable { version, reason } => DoctorCheck::warn(
            "vimanam.binary",
            format!("vimanam {version} at {binary} cannot run `surface`: {reason}"),
        )
        .with_hint("check the binary path/permissions, or upgrade vimanam"),
    }
}

// ---------------------------------------------------------------------------
// Probe plan
// ---------------------------------------------------------------------------

fn probe_checks(repo_root: &Path) -> Vec<DoctorCheck> {
    let path = repo_root.join(DEFAULT_PROBE_PLAN_FILE);
    if !path.is_file() {
        return vec![
            DoctorCheck::ok(
                "probe.plan",
                format!("no probe plan ({DEFAULT_PROBE_PLAN_FILE}); live probing is optional"),
            )
            .with_hint("generate one with `nasca probe --plan-from-spec`"),
        ];
    }
    // Accept a remote base URL here so doctor can report it rather than
    // refusing the plan outright; running it still needs both probe flags.
    let plan = match ProbePlan::from_path_with_policy(&path, BaseUrlPolicy::new(true, true)) {
        Ok(plan) => plan,
        Err(err) => {
            return vec![
                DoctorCheck::fail("probe.plan", format!("probe plan is invalid: {err}")).with_hint(
                    "fix nasca.probe.toml, or regenerate it with \
                         `nasca probe --plan-from-spec --force`",
                ),
            ];
        }
    };
    let mut checks = Vec::new();
    let localhost = plan
        .base_url_url()
        .map(|url| is_localhost_url(&url))
        .unwrap_or(false);
    if localhost {
        checks.push(DoctorCheck::ok(
            "probe.plan",
            format!(
                "probe plan: {} step(s), base_url {} (localhost)",
                plan.steps().len(),
                plan.base_url()
            ),
        ));
    } else {
        checks.push(
            DoctorCheck::warn(
                "probe.plan",
                format!(
                    "probe plan: {} step(s), base_url {} is not localhost",
                    plan.steps().len(),
                    plan.base_url()
                ),
            )
            .with_hint("running it requires both `--allow-remote` and `--confirm-remote`"),
        );
    }
    if let Some(auth) = plan.auth() {
        match auth.env_var_names() {
            Ok(names) => {
                let missing: Vec<&str> = names
                    .iter()
                    .filter(|name| std::env::var_os(name.as_str()).is_none())
                    .map(String::as_str)
                    .collect();
                if missing.is_empty() {
                    checks.push(DoctorCheck::ok(
                        "probe.auth_env",
                        format!("auth environment variables are set: {}", names.join(", ")),
                    ));
                } else {
                    checks.push(
                        DoctorCheck::warn(
                            "probe.auth_env",
                            format!(
                                "missing auth environment variable(s): {}",
                                missing.join(", ")
                            ),
                        )
                        .with_hint("export them before `nasca probe` (doctor never prints values)"),
                    );
                }
            }
            Err(err) => checks.push(
                DoctorCheck::fail(
                    "probe.auth_env",
                    format!("probe [auth] template is invalid: {err}"),
                )
                .with_hint(
                    "fix the [auth] value template in nasca.probe.toml; \
                     only ${ENV_VAR} references are allowed",
                ),
            ),
        }
    }
    checks
}

// ---------------------------------------------------------------------------
// Assembled spec
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct EmittedOutputRecord {
    #[serde(default)]
    openapi_sha256: String,
    #[serde(default)]
    evidence_sha256: String,
}

fn spec_checks(repo_root: &Path, emitted_outputs: Option<&str>) -> Vec<DoctorCheck> {
    let recorded: BTreeMap<String, EmittedOutputRecord> = emitted_outputs
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    let record = recorded.get(repo_root.to_string_lossy().as_ref());
    vec![
        output_check(
            repo_root,
            "openapi.yaml",
            "spec.openapi",
            record.map(|r| r.openapi_sha256.as_str()),
        ),
        output_check(
            repo_root,
            "evidence.json",
            "spec.evidence",
            record.map(|r| r.evidence_sha256.as_str()),
        ),
    ]
}

fn output_check(
    repo_root: &Path,
    file_name: &str,
    id: &str,
    recorded_sha256: Option<&str>,
) -> DoctorCheck {
    let path = repo_root.join(file_name);
    if !path.is_file() {
        return DoctorCheck::warn(id, format!("{file_name} is missing"))
            .with_hint("run `nasca assemble`");
    }
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => {
            return DoctorCheck::warn(id, format!("cannot read {file_name}: {err}"))
                .with_hint("check file permissions, or re-run `nasca assemble`");
        }
    };
    let actual = crate::io::sha256::sha256_hex(&bytes);
    match recorded_sha256.filter(|sha| !sha.is_empty()) {
        Some(expected) if expected == actual => DoctorCheck::ok(
            id,
            format!("{file_name} matches the last Nasca-written output"),
        ),
        Some(_) => DoctorCheck::warn(
            id,
            format!("{file_name} differs from the last Nasca-written output (foreign or edited)"),
        )
        .with_hint("re-run `nasca assemble --force` if the change is intentional"),
        None => DoctorCheck::warn(
            id,
            format!("{file_name} has no recorded Nasca output hash (foreign or copied)"),
        )
        .with_hint("`nasca assemble --force` overwrites it"),
    }
}

// ---------------------------------------------------------------------------
// MCP client configuration
// ---------------------------------------------------------------------------

fn mcp_config_check(repo_root: &Path, options: &DoctorOptions) -> DoctorCheck {
    let executable = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "nasca".to_owned());
    let mut args = vec![
        "mcp".to_owned(),
        "--repo".to_owned(),
        repo_root.display().to_string(),
    ];
    if let Some(vimanam) = resolved_vimanam_bin(options) {
        args.push("--vimanam-bin".to_owned());
        args.push(vimanam.display().to_string());
    }
    let snippet = serde_json::json!({
        "mcpServers": {
            "nasca": {
                "command": executable,
                "args": args,
            }
        }
    });
    DoctorCheck::ok(
        "mcp.config",
        serde_json::to_string(&snippet)
            .unwrap_or_else(|_| "{\"mcpServers\":{\"nasca\":{}}}".to_owned()),
    )
    .with_hint("merge this entry into your MCP client configuration; see docs/setup-guides.mdx")
}

/// The `vimanam` binary the MCP snippet should pin: the explicit
/// `--vimanam` value, else a non-blank `NASCA_VIMANAM_BIN`, else `None` (the
/// server falls back to `vimanam` on `PATH`).
fn resolved_vimanam_bin(options: &DoctorOptions) -> Option<PathBuf> {
    if let Some(binary) = &options.vimanam {
        return Some(binary.clone());
    }
    std::env::var_os(VIMANAM_BIN_ENV)
        .filter(|value| !value.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_each_status() {
        let checks = vec![
            DoctorCheck::ok("a", "ok"),
            DoctorCheck::warn("b", "warn"),
            DoctorCheck::warn("c", "warn"),
            DoctorCheck::fail("d", "fail"),
        ];
        let report = finish(checks, None);
        assert_eq!(
            report.summary,
            DoctorSummary {
                ok: 1,
                warn: 2,
                fail: 1
            }
        );
        assert!(report.has_failures());
    }

    #[test]
    fn status_serializes_as_lowercase() {
        assert_eq!(CheckStatus::Ok.as_str(), "ok");
        assert_eq!(CheckStatus::Warn.as_str(), "warn");
        assert_eq!(CheckStatus::Fail.as_str(), "fail");
        let json = serde_json::to_value(DoctorCheck::warn("x", "m")).expect("serialize");
        assert_eq!(json["status"], "warn");
        assert_eq!(json["id"], "x");
        assert_eq!(json["message"], "m");
        assert!(json.get("hint").is_none());
    }

    #[test]
    fn nasca_paths_are_filtered_from_git_status() {
        assert!(status_line_touches_nasca("?? .nasca/state.db"));
        assert!(status_line_touches_nasca("?? .nasca/"));
        assert!(status_line_touches_nasca(" M .nasca/state.db"));
        assert!(!status_line_touches_nasca(" M src/lib.rs"));
        assert!(!status_line_touches_nasca("?? notes/.nasca.md"));
    }

    #[test]
    fn short_commit_is_bounded() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(short_commit(sha), "0123456789ab");
        assert_eq!(short_commit("abc"), "abc");
    }

    #[test]
    fn unsupported_framework_markers_are_named() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("requirements.txt"), "flask==3.0\n").expect("write");
        fs::write(
            dir.path().join("go.mod"),
            "require github.com/gin-gonic/gin v1\n",
        )
        .expect("write");
        assert_eq!(
            unsupported_frameworks(dir.path()),
            vec!["Flask (Python)".to_owned(), "Gin (Go)".to_owned()]
        );
    }

    #[test]
    fn supported_framework_manifests_are_not_flagged() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(
            dir.path().join("Cargo.toml"),
            "[dependencies]\naxum = \"0.8\"\n",
        )
        .expect("write");
        fs::write(
            dir.path().join("package.json"),
            "{\"dependencies\":{\"express\":\"4\"}}",
        )
        .expect("write");
        assert!(unsupported_frameworks(dir.path()).is_empty());
    }

    #[test]
    fn task_counts_are_ordered_and_totaled() {
        let mut counts = BTreeMap::new();
        counts.insert("excluded".to_owned(), 1);
        counts.insert("pending".to_owned(), 3);
        counts.insert("claimed".to_owned(), 2);
        assert_eq!(
            format_task_counts(&counts),
            "tasks: total=6 pending=3 claimed=2 excluded=1"
        );
    }

    #[test]
    fn output_check_compares_the_recorded_hash() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("openapi.yaml"), "spec").expect("write");
        let sha = crate::io::sha256::sha256_hex(b"spec");
        assert_eq!(
            output_check(dir.path(), "openapi.yaml", "spec.openapi", Some(&sha)).status,
            CheckStatus::Ok
        );
        assert_eq!(
            output_check(dir.path(), "openapi.yaml", "spec.openapi", Some("deadbeef")).status,
            CheckStatus::Warn
        );
        assert_eq!(
            output_check(dir.path(), "openapi.yaml", "spec.openapi", None).status,
            CheckStatus::Warn
        );
        assert_eq!(
            output_check(dir.path(), "missing.json", "spec.evidence", None).status,
            CheckStatus::Warn
        );
    }
}
