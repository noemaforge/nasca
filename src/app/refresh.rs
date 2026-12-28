use super::assemble::{FragmentEvidence, KeptElementRecord, StaleCitation};
use super::assemble_plan::ApplyAssemblyOutcome;
use super::discover::{
    build_exclusion_task, parse_include_patterns, route_inputs_from_discovery,
    schema_inputs_from_discovery, schema_reachability,
};
use super::error::AppError;
use super::payload_types::{
    PayloadError, RequeuePayload, SchemaIndexEntry, SchemaTaskInput, SourceSpan,
};
use super::refresh_plan::{apply_refresh_plan_tx, plan_refresh};
use super::reverify::ReverifyReport;
use super::task_builders::{
    TaskPayload, build_route_tasks, build_schema_task_with_exclusion,
    schema_index_from_verified_fragments,
};
#[cfg(test)]
use super::workspace::run_after_refresh_plan_hook;
use super::workspace::{App, git_command, root_paths};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::adapters::{AdapterRegistry, REASON_UNREACHABLE_SCHEMA};
use crate::adapters::{DiscoverOptions, SchemaSelection};
use crate::core::evidence::ElementKind;
use crate::core::fragment::Citation;
use crate::io::git_repo::GitRepo;
use crate::io::store::{
    DropRecord, Meta, Store, Task, TaskKind, TaskStatus, VerifiedFragment, format_timestamp,
    parse_timestamp, unix_now,
};

// ---------------------------------------------------------------------------
// Incremental contract maintenance: `nasca refresh` (issue #105)
// ---------------------------------------------------------------------------

/// Stable exclusion reason recorded when `nasca refresh` retires a route or
/// schema that no longer appears in the discovered source.
pub const REASON_REMOVED_SINCE: &str = "removed_since";

/// Requeue reason recorded when a task's discovered source shape changed
/// (a declaration was renamed, a field added, a handler signature changed).
pub const REASON_SOURCE_CHANGED: &str = "source_changed";

/// Requeue reason recorded when a route depends on a schema that changed or
/// disappeared (shared DTO fan-out).
pub const REASON_DEPENDENCY_CHANGED: &str = "dependency_changed";

/// Options for [`App::refresh`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RefreshOptions {
    /// Git reference to diff against. Defaults to the workspace pin
    /// (`meta.git_commit`); refresh fails when neither is available.
    pub since: Option<String>,
    /// Raw `--include` glob patterns, matching `nasca discover`.
    pub includes: Vec<String>,
    /// Scan test code as API surface, matching `nasca discover`.
    pub include_tests: bool,
    /// Schema reachability selection, matching `nasca discover`.
    pub schemas: SchemaSelection,
    /// Compute the full summary without mutating the store or the pin.
    pub dry_run: bool,
    /// Move the workspace pin (`meta.git_commit`) to `HEAD` after a
    /// successful refresh.
    pub repin: bool,
}

impl RefreshOptions {
    /// Default refresh: diff against the workspace pin, production code only,
    /// reachable schemas, mutating, keeping the pin.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Diff against an explicit git reference instead of the workspace pin.
    #[must_use]
    pub fn with_since(mut self, since: impl Into<String>) -> Self {
        self.since = Some(since.into());
        self
    }

    /// Restrict adapter scanning with raw `--include` glob patterns.
    #[must_use]
    pub fn with_includes(mut self, includes: Vec<String>) -> Self {
        self.includes = includes;
        self
    }

    /// Scan test code as API surface.
    #[must_use]
    pub fn with_include_tests(mut self, include_tests: bool) -> Self {
        self.include_tests = include_tests;
        self
    }

    /// Schema reachability selection.
    #[must_use]
    pub fn with_schemas(mut self, schemas: SchemaSelection) -> Self {
        self.schemas = schemas;
        self
    }

    /// Report the summary without mutating the workspace.
    #[must_use]
    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Move the workspace pin to `HEAD` after a successful refresh.
    #[must_use]
    pub fn with_repin(mut self, repin: bool) -> Self {
        self.repin = repin;
        self
    }
}

/// Structured result of [`App::refresh`] / `nasca refresh` / `nasca_refresh`.
///
/// Every field is computed for dry runs too, except that `repinned` is only
/// true when the pin actually moved (never in a dry run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshSummary {
    /// Git reference the diff was taken against (as supplied, or the pin).
    pub since: String,
    /// Resolved commit of [`Self::since`].
    pub since_commit: String,
    /// Current git `HEAD`.
    pub head: String,
    /// Workspace pin before the refresh (`meta.git_commit`, empty when none).
    pub pinned_commit: String,
    /// Whether the workspace pin was moved to `head` by this run. Never true
    /// in a dry run, and false when `tasks_skipped_claimed` is non-empty so a
    /// leased task's change is never made permanent by re-pinning past it.
    pub repinned: bool,
    /// Whether the run was a dry run (no store or pin mutation).
    pub dry_run: bool,
    /// Changed repository-relative paths between `since_commit` and the
    /// working tree (renames list both paths), plus untracked files.
    pub changed_files: Vec<String>,
    /// Newly discovered route target keys (`METHOD /path`).
    pub new_routes: Vec<String>,
    /// Route target keys retired because discovery no longer finds them.
    pub removed_routes: Vec<String>,
    /// Newly discovered schema names.
    pub new_schemas: Vec<String>,
    /// Schema names retired because discovery no longer finds them.
    pub removed_schemas: Vec<String>,
    /// Existing schema names whose source files changed.
    pub changed_schemas: Vec<String>,
    /// Stored kept elements whose citations no longer verify.
    pub invalidated_citations: usize,
    /// Stored kept elements relocated to a new line range (not requeued).
    pub relocated_citations: usize,
    /// Verified operations (fragment rows) not affected by the change set.
    pub unaffected_operations: usize,
    /// Requeue task ids created or refreshed for agent review.
    pub tasks_requeued: Vec<String>,
    /// Canonical task ids newly enqueued (new sources or resurrected rows).
    pub tasks_enqueued: Vec<String>,
    /// Canonical task ids retired from the spec with reason `removed_since`.
    pub tasks_removed: Vec<String>,
    /// Task ids left untouched because an active lease holds them.
    pub tasks_skipped_claimed: Vec<String>,
    /// Exact stale-citation details behind [`Self::invalidated_citations`].
    pub stale_elements: Vec<StaleCitation>,
}

/// Immutable inputs of one refresh run (git state plus a full re-discovery),
/// shared by every transactional apply attempt.
pub(super) struct RefreshInputs {
    pub(super) repo_root: PathBuf,
    pub(super) since: String,
    pub(super) since_commit: String,
    pub(super) head: String,
    pub(super) pinned_commit: String,
    pub(super) changed_files: BTreeSet<String>,
    pub(super) schema_tasks: Vec<Task>,
    pub(super) route_tasks: Vec<Task>,
    pub(super) exclusion_tasks: Vec<Task>,
    pub(super) cleared_parked_payloads: BTreeMap<String, Task>,
    pub(super) discovered_payloads: BTreeMap<String, TaskPayload>,
}

/// One route/schema retired because discovery no longer finds it.
pub(super) struct RetiredTask {
    pub(super) task: Task,
    /// Kept elements of the verified fragment, appended to `drops` with
    /// reason `removed_since` before the row is deleted.
    pub(super) retired_elements: Vec<KeptElementRecord>,
    /// Existing `requeue:<target_key>` row to mark excluded.
    pub(super) requeue_task_id: Option<String>,
}

/// Store-derived plan for one refresh apply attempt.
pub(super) struct RefreshPlan {
    pub(super) snapshot_rows: Vec<VerifiedFragment>,
    pub(super) snapshot_meta: Option<Meta>,
    pub(super) snapshot_tasks: BTreeMap<String, Task>,
    pub(super) touched_task_ids: BTreeSet<String>,
    pub(super) report: ReverifyReport,
    pub(super) extra_requeues: Vec<Task>,
    pub(super) retired: Vec<RetiredTask>,
    pub(super) requeue_cleanup: BTreeSet<String>,
    pub(super) meta_after: Option<Meta>,
    pub(super) summary: RefreshSummary,
}

impl App {
    /// Incrementally reconcile the workspace with source changes since a git
    /// reference (issue #105).
    ///
    /// The run combines:
    ///
    /// 1. **Git diff** of `since` (default: the workspace pin
    ///    `meta.git_commit`) against the working tree, including untracked
    ///    files and listing renames as both paths.
    /// 2. **Full re-discovery**, exactly like `nasca discover` (same include
    ///    globs, test-code switch, and schema reachability). Routes and
    ///    schemas that no longer exist are retired: their canonical task
    ///    becomes `excluded` with the recorded reason `removed_since`, their
    ///    kept elements are appended to the append-only `drops` audit trail
    ///    with the same reason, and the verified fragment row is deleted so
    ///    the retired operation cannot reach the assembled spec. Newly
    ///    discovered routes/schemas are enqueued as pending (unreachable
    ///    schemas stay parked as `excluded` / `unreachable_schema`).
    /// 3. **Citation re-verification** of only the affected stored fragments
    ///    (citations from kept elements, earlier drops, and task payload
    ///    source spans intersecting the changed files). Relocated citations
    ///    are updated in place and are *not* requeued; stale elements are
    ///    dropped and their tasks requeued exactly like `nasca assemble`.
    /// 4. **Dependency fan-out**: a removed or shape-changed schema (and any
    ///    schema whose citations went stale) requeues every route that
    ///    references it through `schema_index`, nearby schema spans, or
    ///    handler schema seeds (a shared DTO change reaches every dependent
    ///    operation). Tasks whose discovered shape changed are requeued with
    ///    `source_changed`; dependency requeues use `dependency_changed`.
    ///
    /// **Leases are respected:** a canonical or requeue task currently
    /// claimed under an unexpired lease is left untouched (status, lease, and
    /// payload) and reported in [`RefreshSummary::tasks_skipped_claimed`].
    /// A leased canonical route still gets its separate
    /// `requeue:<target>` row when that row is unleased, so the fan-out
    /// signal is not lost. Expired claims are treated as reclaimable.
    ///
    /// Mutations run in one short `IMMEDIATE` transaction that revalidates
    /// the fragment-row, touched-task, and `meta` snapshots (retrying from a
    /// fresh snapshot, bounded, like [`App::assemble_into_with_options`]);
    /// git, adapter discovery, source reads, and re-verification run outside
    /// the write lock. With `options.dry_run` nothing is written. With
    /// `options.repin` the workspace pin moves to `HEAD` in the same
    /// transaction, but only when nothing was skipped under an active lease;
    /// without it the pin is left alone (matching `nasca init`'s drift
    /// behavior).
    pub fn refresh(&self, options: &RefreshOptions) -> Result<RefreshSummary, AppError> {
        const MAX_ATTEMPTS: usize = 3;
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let store = self.require_store()?;
        // Resolve the repository first (issue #153): a root git will not be
        // read for is refused as such, not reported as a missing base.
        // Refresh diffs against the working tree, so it needs work-tree
        // access, which an unindexed root never has.
        let repo = GitRepo::for_root(&repo_root).map_err(AppError::RepoRootUntracked)?;
        repo.admit_work_tree()
            .map_err(AppError::RepoRootUntracked)?;
        let initial_meta = store.get_meta()?;
        let pinned_commit = initial_meta
            .as_ref()
            .map(|meta| meta.git_commit.clone())
            .unwrap_or_default();
        let since = match options.since.as_deref() {
            Some(raw) if raw.trim().is_empty() => {
                return Err(AppError::InvalidGitRef {
                    reference: raw.to_owned(),
                    detail: "empty git reference".to_owned(),
                });
            }
            Some(raw) => raw.to_owned(),
            None => (!pinned_commit.is_empty())
                .then(|| pinned_commit.clone())
                .ok_or_else(|| AppError::RefreshBaseMissing {
                    repo_root: repo_root.clone(),
                })?,
        };
        let head = repo.head().unwrap_or_default();
        if head.is_empty() {
            return Err(AppError::InvalidGitRef {
                reference: since,
                detail: format!(
                    "{} has no git HEAD (not a work tree, or no commits yet)",
                    repo_root.display()
                ),
            });
        }
        let since_commit = resolve_git_commit(repo.top_level(), &since)?;
        let changed_files = changed_files_for_refresh(&repo, &since_commit)?;

        let patterns = parse_include_patterns(&options.includes)?;
        let registry = AdapterRegistry::with_builtin_adapters();
        let discovery = registry.discover_with_options(
            &repo_root,
            &patterns,
            DiscoverOptions::new()
                .with_include_tests(options.include_tests)
                .with_schemas(options.schemas),
        )?;
        let schema_index = schema_index_from_verified_fragments(&store.list_verified_fragments()?);
        let schema_inputs = schema_inputs_from_discovery(&discovery);
        let route_inputs = route_inputs_from_discovery(&discovery);
        let route_tasks = build_route_tasks(&route_inputs, &schema_index)?;
        let (reachable_names, _, _) = schema_reachability(&discovery, options.schemas);
        let (schema_tasks, cleared_parked_payloads) =
            build_refresh_schema_tasks(&schema_inputs, &schema_index, &reachable_names)?;
        let exclusion_tasks = discovery
            .exclusions
            .iter()
            .filter(|exclusion| !exclusion.is_test_code())
            .map(build_exclusion_task)
            .collect::<Result<Vec<_>, PayloadError>>()?;
        let mut discovered_payloads = BTreeMap::new();
        for task in schema_tasks.iter().chain(route_tasks.iter()) {
            if let Some(raw) = task.payload_json.as_deref()
                && let Ok(payload) = TaskPayload::from_json(raw)
            {
                discovered_payloads.insert(task.id.clone(), payload);
            }
        }
        let inputs = RefreshInputs {
            repo_root,
            since,
            since_commit,
            head,
            pinned_commit,
            changed_files,
            schema_tasks,
            route_tasks,
            exclusion_tasks,
            cleared_parked_payloads,
            discovered_payloads,
        };

        let mut attempts = 0usize;
        loop {
            attempts += 1;
            let plan = plan_refresh(store, &inputs, options)?;
            #[cfg(test)]
            run_after_refresh_plan_hook();
            if options.dry_run {
                return Ok(plan.summary);
            }
            let store_path = store.path().to_path_buf();
            let mut writer = Store::open(&store_path)?;
            let now = format_timestamp(unix_now());
            match writer.with_transaction(|tx| apply_refresh_plan_tx(tx, &inputs, &plan, &now)) {
                Ok(ApplyAssemblyOutcome::Applied) => return Ok(plan.summary),
                Ok(ApplyAssemblyOutcome::Conflict) if attempts < MAX_ATTEMPTS => continue,
                Ok(ApplyAssemblyOutcome::Conflict) => {
                    return Err(AppError::ConcurrentModification {
                        attempts,
                        detail: format!(
                            "stored fragment rows, tasks, or workspace metadata changed \
                             concurrently during all {attempts} refresh attempt(s); no \
                             updates were applied - retry refresh"
                        ),
                    });
                }
                Err(err) => return Err(AppError::from(err)),
            }
        }
    }
}

/// Build schema tasks exactly like `discover`, including reachability
/// parking, and return the payload variants used when a completed/claimed
/// parked schema must not receive an `unreachable_schema` reason.
fn build_refresh_schema_tasks(
    schema_inputs: &[SchemaTaskInput],
    schema_index: &[SchemaIndexEntry],
    reachable_names: &BTreeSet<String>,
) -> Result<(Vec<Task>, BTreeMap<String, Task>), PayloadError> {
    let mut schema_tasks = Vec::with_capacity(schema_inputs.len());
    let mut cleared_parked_payloads = BTreeMap::new();
    for input in schema_inputs {
        let parked = !reachable_names.contains(&input.name);
        let task = build_schema_task_with_exclusion(
            input,
            schema_index,
            parked.then_some(REASON_UNREACHABLE_SCHEMA),
        )?;
        if task.status == TaskStatus::Excluded
            && let Some(raw) = task.payload_json.as_deref()
            && let TaskPayload::Schema(mut payload) = TaskPayload::from_json(raw)?
        {
            payload.excluded_reason = None;
            let mut cleared = task.clone();
            cleared.payload_json = Some(TaskPayload::Schema(payload).to_json()?);
            cleared_parked_payloads.insert(task.id.clone(), cleared);
        }
        schema_tasks.push(task);
    }
    Ok((schema_tasks, cleared_parked_payloads))
}

/// Resolve a git reference to a commit, rejecting empty or option-looking
/// references and reporting git's own failure detail.
///
/// Shared by `refresh` and `changes`; both compare committed revisions only.
pub(crate) fn resolve_git_commit(repo_root: &Path, reference: &str) -> Result<String, AppError> {
    let invalid = |detail: String| AppError::InvalidGitRef {
        reference: reference.to_owned(),
        detail,
    };
    if reference.trim().is_empty() {
        return Err(invalid("empty git reference".to_owned()));
    }
    if reference.starts_with('-')
        || reference
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(invalid(
            "git reference must not start with '-' or contain whitespace/control characters"
                .to_owned(),
        ));
    }
    let output = git_command(repo_root)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{reference}^{{commit}}"),
        ])
        .output()
        .map_err(|err| invalid(format!("could not run git: {err}")))?;
    if !output.status.success() {
        return Err(invalid(format!("{reference} does not name a commit")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Changed paths between `base` and the working tree plus untracked files.
///
/// Paths are relative to the workspace root so they match the spellings
/// stored in tasks and fragments: for a root that is a tracked subdirectory
/// of a larger repository, the reads are restricted to that subdirectory and
/// its prefix is stripped (issue #153). `--no-renames` lists both sides of a
/// rename, so a citation to either path is detected. The working-tree diff
/// runs with content filters neutralized.
fn changed_files_for_refresh(repo: &GitRepo, base: &str) -> Result<BTreeSet<String>, AppError> {
    let pathspec = repo.pathspec();
    let mut diff_args: Vec<&str> = vec![
        "--literal-pathspecs",
        "diff",
        "--no-renames",
        "--name-only",
        "-z",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        base,
    ];
    diff_args.extend(pathspec.iter().map(String::as_str));
    let diff = git_stdout(
        repo.worktree_command()
            .map_err(AppError::RepoRootUntracked)?,
        &diff_args,
        "diff",
    )?;
    let mut changed: BTreeSet<String> = root_paths(repo, &diff).into_iter().collect();
    let mut untracked_args: Vec<&str> = vec![
        "--literal-pathspecs",
        "ls-files",
        "--full-name",
        "--others",
        "--exclude-standard",
        "-z",
    ];
    untracked_args.extend(pathspec.iter().map(String::as_str));
    let untracked = git_stdout(repo.command(), &untracked_args, "ls-files")?;
    changed.extend(root_paths(repo, &untracked));
    Ok(changed)
}

/// Run git and return its stdout, or [`AppError::Git`] with git's own
/// message: a failing `diff` (for example a filter that cannot run) is not an
/// invalid reference.
fn git_stdout(mut command: Command, args: &[&str], operation: &str) -> Result<String, AppError> {
    let output = command
        .args(args)
        .env("GIT_PAGER", "cat")
        .output()
        .map_err(|err| AppError::Git {
            operation: operation.to_owned(),
            message: format!("could not run git: {err}"),
        })?;
    if !output.status.success() {
        return Err(AppError::Git {
            operation: operation.to_owned(),
            message: format!(
                "git {operation} exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether a task (canonical or requeue) is claimed under an unexpired lease.
pub(super) fn task_claim_active(task: Option<&Task>, now_secs: i64) -> bool {
    task.is_some_and(|task| {
        task.status == TaskStatus::Claimed
            && task
                .claimed_at
                .as_deref()
                .and_then(parse_timestamp)
                .is_some_and(|at| at.saturating_add(task.lease_secs) > now_secs)
    })
}

/// Stable exclusion reason of a canonical schema/route task payload.
pub(super) fn task_excluded_reason(task: &Task) -> Option<String> {
    let raw = task.payload_json.as_deref()?;
    match TaskPayload::from_json(raw).ok()? {
        TaskPayload::Schema(payload) => payload.excluded_reason,
        TaskPayload::Route(payload) => payload.excluded_reason,
        TaskPayload::Requeue(_) => None,
    }
}

/// Every source file a task payload cites or describes.
pub(super) fn payload_source_files(payload: &TaskPayload) -> BTreeSet<String> {
    let spans = payload.source_spans();
    let mut files = BTreeSet::new();
    for span in [
        spans.route_span.as_ref(),
        spans.handler_span.as_ref(),
        spans.declaration_span.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        files.insert(span.file.clone());
    }
    for span in spans.property_spans.values() {
        files.insert(span.file.clone());
    }
    for value in &spans.enum_values {
        files.insert(value.citation.file.clone());
    }
    for span in spans.nearby_schema_spans.values() {
        files.insert(span.file.clone());
    }
    files
}

/// Citation files of one stored fragment plus its earlier drops.
pub(super) fn row_citation_files(
    row: &VerifiedFragment,
    drops: &[DropRecord],
) -> Result<BTreeSet<String>, AppError> {
    let mut files = BTreeSet::new();
    let evidence: FragmentEvidence = serde_json::from_str(&row.evidence_json).map_err(|err| {
        AppError::InvalidStoredFragment {
            task_id: row.task_id.clone(),
            reason: format!("evidence_json: {err}"),
        }
    })?;
    for kept in &evidence.kept {
        if let Some(citation) = &kept.citation {
            files.insert(citation.file.clone());
        }
        // A changed dependency file must put the owning fragment in the
        // refresh affected set even when its cited spans are untouched
        // (issue #103).
        for dependency in &kept.depends_on {
            files.insert(dependency.file.clone());
        }
    }
    for drop in drops.iter().filter(|drop| drop.task_id == row.task_id) {
        if let Ok(Some(citation)) = serde_json::from_str::<Option<Citation>>(&drop.citation_json) {
            files.insert(citation.file);
        }
    }
    Ok(files)
}

/// The enum members of a schema task, by name and value.
pub(super) fn enum_members(task: &Task) -> Vec<(String, String)> {
    let payload = task.payload_json.as_deref().map(TaskPayload::from_json);
    let Some(Ok(TaskPayload::Schema(schema))) = payload else {
        return Vec::new();
    };
    let members = schema.source_spans.enum_values.into_iter();
    members
        .map(|member| (member.name, member.value.to_string()))
        .collect()
}

/// Shape-relevant description of a task payload.
///
/// Line numbers are deliberately excluded: a declaration that only moved is
/// relocated by re-verification instead of being requeued. Snippets, names,
/// property sets, and discovery metadata are included, so semantic changes
/// (renamed field, added property, changed handler signature, changed mount
/// prefix) produce a different shape.
pub(super) fn payload_shape(payload: &TaskPayload) -> Vec<String> {
    fn span_shape(span: &SourceSpan) -> String {
        format!("{}::{}", span.file, span.snippet)
    }
    match payload {
        TaskPayload::Schema(schema) => {
            let mut shape = vec![
                format!("schema:{}", schema.schema_name),
                format!("source:{}", schema.source_kind.as_str()),
                format!("discovery:{}", schema.discovery_source.as_str()),
            ];
            if let Some(span) = &schema.source_spans.declaration_span {
                shape.push(format!("declaration:{}", span_shape(span)));
            }
            for (name, span) in &schema.source_spans.property_spans {
                shape.push(format!("property:{name}:{}", span_shape(span)));
            }
            for (name, meta) in &schema.source_spans.property_metadata {
                shape.push(format!(
                    "metadata:{name}:{}",
                    serde_json::to_string(meta).unwrap_or_default()
                ));
            }
            for value in &schema.source_spans.enum_values {
                shape.push(format!(
                    "enum:{}:{}:{}",
                    value.name,
                    value.value,
                    span_shape(&value.citation)
                ));
            }
            shape
        }
        TaskPayload::Route(route) => {
            let mut shape = vec![
                format!("route:{} {}", route.method.as_str(), route.path),
                format!("transport:{}", route.transport.as_str()),
                format!("discovery:{}", route.discovery_source.as_str()),
                format!("view:{}", route.view_name.as_deref().unwrap_or("")),
                format!("seeds:{}", route.schema_seeds.join(",")),
                format!("seed-unknown:{:?}", route.schema_seed_unknown),
            ];
            for (name, constraint) in &route.path_constraints {
                shape.push(format!("constraint:{name}:{constraint}"));
            }
            if let Some(span) = &route.source_spans.route_span {
                shape.push(format!("operation:{}", span_shape(span)));
            }
            if let Some(span) = &route.source_spans.handler_span {
                shape.push(format!("handler:{}", span_shape(span)));
            }
            for (name, span) in &route.source_spans.nearby_schema_spans {
                shape.push(format!("nearby:{name}:{}", span_shape(span)));
            }
            shape
        }
        TaskPayload::Requeue(_) => Vec::new(),
    }
}

/// Build a `requeue:<target_key>` task for a canonical task, carrying the
/// canonical source spans/schema index and (for dependency fan-out) the
/// schema task id that triggered it.
pub(super) fn build_refresh_requeue_task(
    canonical: &Task,
    reason: &str,
    dependency: Option<&str>,
) -> Result<Task, AppError> {
    let requeue_task_id = format!("requeue:{}", canonical.target_key);
    let mut payload = RequeuePayload::new(
        requeue_task_id.clone(),
        canonical.target_key.clone(),
        reason.to_owned(),
    );
    payload.canonical_task_id = Some(canonical.id.clone());
    payload.canonical_kind = Some(canonical.kind.as_str().to_owned());
    if let Some(raw) = canonical.payload_json.as_deref()
        && let Ok(parsed) = TaskPayload::from_json(raw)
    {
        if let TaskPayload::Schema(schema) = &parsed {
            payload = payload.with_source_kind(schema.source_kind);
        }
        payload.source_spans = parsed.source_spans().clone();
        payload.schema_index = parsed.schema_index().to_vec();
    }
    if let Some(dependency) = dependency {
        payload.pointer = Some(format!(
            "/components/schemas/{}",
            dependency.strip_prefix("schema:").unwrap_or(dependency)
        ));
        payload.element_kind = Some(ElementKind::RequestField.as_str().to_owned());
        payload.expected = Some(dependency.to_owned());
    }
    let mut task = Task::pending(
        requeue_task_id,
        TaskKind::Requeue,
        canonical.target_key.clone(),
    );
    task.transport = canonical.transport.clone();
    task.discovery_source = canonical.discovery_source.clone();
    task.payload_json = Some(
        TaskPayload::Requeue(payload)
            .to_json()
            .map_err(AppError::from)?,
    );
    Ok(task)
}
