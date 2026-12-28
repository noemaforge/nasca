use super::assemble_io::{check_probe_plan_output_path, write_probe_plan_atomic};
use super::assemble_plan::{EffectiveFragments, collect_effective_fragments};
use super::error::AppError;
use super::probe_evidence::{
    ProbeFixture, apply_probe_updates_tx, build_probe_fixture, enqueue_probe_requeues_tx,
    probe_failure_summary_json,
};
use super::refresh::{REASON_REMOVED_SINCE, task_excluded_reason};
use super::reverify::reverify_stored_rows;
use super::types::is_zero;
use super::workspace::App;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::fragment::SchemaFragment;
use crate::core::probe::NegativeVerdict;
use crate::io::probe_plan::{
    DEFAULT_PROBE_BASE_URL, DEFAULT_PROBE_PLAN_FILENAME, KnownRoute, NegativePlan,
    generate_probe_plan_with_negatives,
};
use crate::io::probe_runner::{
    BaseUrlPolicy, ProbeError, ProbePlan, ProbeRunner, ProbeTarget, RunOptions, StepRoute,
    StepSummary, capturable, reconcile_run, step_route, validate_base_url,
};
use crate::io::store::{
    CapturedExample, ProbeRun, StoreError, TaskKind, format_timestamp, unix_now,
};

/// Options controlling an [`App::probe`] run.
///
/// `run` carries the runner bounds (`timeout`, `max_response_size`, and the
/// opt-in `check_unauthenticated` flag); `policy` carries the remote-host
/// safety lock (`allow_remote` + `confirm_remote`). Loading a plan under this
/// policy refuses a non-localhost `base_url` unless both remote flags are set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbeOptions {
    /// HTTP runner bounds and optional unauthenticated check.
    pub run: RunOptions,
    /// Remote-host safety policy (localhost-only by default).
    pub policy: BaseUrlPolicy,
    /// Keep the bodies of successful JSON responses in the workspace, as they are.
    pub capture_examples: bool,
}

impl ProbeOptions {
    /// Options with default runner bounds and the given remote policy.
    #[must_use]
    pub fn new(policy: BaseUrlPolicy) -> Self {
        Self {
            run: RunOptions::default(),
            policy,
            capture_examples: false,
        }
    }

    /// Override the per-exchange timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.run.timeout = timeout;
        self
    }

    /// Override the response-body byte cap.
    #[must_use]
    pub fn with_max_response_size(mut self, max_response_size: usize) -> Self {
        self.run.max_response_size = max_response_size;
        self
    }

    /// Enable or disable the optional unauthenticated pre-step check.
    #[must_use]
    pub fn with_check_unauthenticated(mut self, check_unauthenticated: bool) -> Self {
        self.run.check_unauthenticated = check_unauthenticated;
        self
    }
}

/// A source accepted by [`App::probe`]: a plan file path (absolute, or
/// relative to the repository root) or an already-loaded [`ProbePlan`].
pub trait ProbePlanSource {
    /// Load or clone the plan, enforcing `policy` on its `base_url`.
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError>;
}

impl ProbePlanSource for &Path {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        let path = if self.is_absolute() {
            self.to_path_buf()
        } else {
            repo_root.join(self)
        };
        ProbePlan::from_path_with_policy(path, policy)
    }
}

impl ProbePlanSource for PathBuf {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        self.as_path().load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &PathBuf {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        self.as_path().load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &str {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        Path::new(self).load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for String {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        Path::new(&self).load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &String {
    fn load_probe_plan(
        self,
        repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        Path::new(self).load_probe_plan(repo_root, policy)
    }
}

impl ProbePlanSource for &ProbePlan {
    fn load_probe_plan(
        self,
        _repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        validate_base_url(self.base_url(), policy)?;
        Ok(self.clone())
    }
}

impl ProbePlanSource for ProbePlan {
    fn load_probe_plan(
        self,
        _repo_root: &Path,
        policy: BaseUrlPolicy,
    ) -> Result<ProbePlan, ProbeError> {
        validate_base_url(self.base_url(), policy)?;
        Ok(self)
    }
}

/// Structured result of [`App::probe`] / `nasca probe` / `nasca_probe`.
///
/// Contains only sanitized step summaries (never auth values, response
/// bodies, saved values, or resolved paths) plus persistence counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeAppResult {
    /// Row id of the persisted `probe_runs` entry.
    pub probe_run_id: i64,
    /// Sanitized per-step summaries in execution order.
    pub steps: Vec<StepSummary>,
    /// Confirmed observations reported by reconciliation.
    pub confirmed: usize,
    /// Mismatch observations reported by reconciliation.
    pub mismatched: usize,
    /// Steps that produced no reconciliation (errors, no target, no response).
    pub skipped: usize,
    /// Kept evidence records upgraded in `verified_fragments.evidence_json`.
    pub updates_applied: usize,
    /// Evidence updates skipped because the fragment row or kept pointer was
    /// absent (new pointers are never appended).
    pub updates_skipped: usize,
    /// Requeue task rows written (one per unique `requeue:<target_key>`,
    /// including terminal rows reopened to `pending`).
    pub requeues_enqueued: usize,
    /// Validated probe plan `base_url`.
    pub base_url: String,
    /// Negative steps by what their answers show; absent without such steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative: Option<NegativeCounts>,
    /// Response bodies kept in the workspace; absent when none were asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_examples: Option<usize>,
    /// Names of the steps whose path is that of several stored routes, such as
    /// `/x/{slug}` and `/x/{id:[0-9]+}`. They confirm neither and are part of
    /// `skipped`; absent without such steps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ambiguous_steps: Vec<String>,
}

/// Negative steps of a probe run (issue #149).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegativeCounts {
    /// The server refused the invalid input.
    pub passed: usize,
    /// The server accepted it, failed on it, or did neither.
    pub failed: usize,
    /// Refused before the input was judged, such as a 401. Shows nothing.
    pub blocked: usize,
    /// No answer.
    pub unanswered: usize,
}

impl NegativeCounts {
    fn of(steps: &[StepSummary]) -> Option<Self> {
        let mut counts = Self::default();
        let mut any = false;
        for negative in steps.iter().filter_map(|step| step.negative.as_ref()) {
            any = true;
            *match negative.verdict {
                None => &mut counts.unanswered,
                Some(NegativeVerdict::Rejected) => &mut counts.passed,
                Some(NegativeVerdict::Blocked) => &mut counts.blocked,
                Some(
                    NegativeVerdict::Accepted
                    | NegativeVerdict::ServerError
                    | NegativeVerdict::Unexpected,
                ) => &mut counts.failed,
            } += 1;
        }
        any.then_some(counts)
    }
}

/// Options for [`App::probe_plan_from_spec`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbePlanOptions {
    /// Output file path. Relative paths resolve against the repository root
    /// (default: `nasca.probe.toml`); absolute paths are accepted by the CLI.
    pub out: Option<PathBuf>,
    /// Overwrite an existing output file.
    pub force: bool,
    /// Optional base_url override (defaults to `http://127.0.0.1:8080`);
    /// validated against the localhost-only safety lock.
    pub base_url: Option<String>,
    /// Add negative steps, with invalid values generated from this seed.
    pub negative_seed: Option<u64>,
}

impl ProbePlanOptions {
    /// Override the generated plan's `base_url` (must still be localhost).
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = Some(base_url.into());
        self
    }
}

/// Structured result of [`App::probe_plan_from_spec`] /
/// `nasca probe --plan-from-spec` / `nasca_probe { plan_from_spec: true }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbePlanResult {
    /// Path of the written probe plan TOML.
    pub path: PathBuf,
    /// Generated TOML document.
    pub toml: String,
    /// Base URL written into the plan.
    pub base_url: String,
    /// Total emitted steps (ready + commented).
    pub steps: usize,
    /// Steps emitted uncommented.
    pub ready_steps: usize,
    /// Steps emitted commented out.
    pub commented_steps: usize,
    /// Whether an `[auth]` block was emitted.
    pub auth_configured: bool,
    /// Whether an existing output file was overwritten.
    pub overwritten: bool,
    /// Negative steps among [`Self::steps`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub negative_steps: usize,
}

impl App {
    /// Execute a probe plan, reconcile verdicts against stored fragments,
    /// persist the run, and apply evidence updates and requeues atomically.
    ///
    /// `plan` may be a path to a `nasca.probe.toml` (absolute or relative to
    /// the repository root) or an already-loaded [`ProbePlan`]. The plan is
    /// validated under `options.policy`: a non-localhost `base_url` is refused
    /// unless both `allow_remote` and `confirm_remote` are set. Plan load or
    /// validation failures (including remote refusal) return
    /// [`AppError::Probe`] and persist **no** `probe_runs` row because no
    /// validated plan/base URL exists yet.
    ///
    /// Stored verified fragments are validated and pruned before the HTTP
    /// runner starts, so a malformed stored row fails fast with
    /// [`AppError::InvalidStoredFragment`], sends no requests, and persists no
    /// probe run.
    ///
    /// On success the following commit in one SQLite transaction, with the
    /// fixture rebuilt and reconciliation run inside that `IMMEDIATE`
    /// transaction (after HTTP execution) so evidence derives from the latest
    /// committed rows even under concurrent probe runs:
    ///
    /// 1. a `probe_runs` row (inserted, then finished with the sanitized
    ///    [`ProbeRunResult::summary_json`] and timestamps from
    ///    [`format_timestamp`]/[`unix_now`]);
    /// 2. evidence upgrades applied to existing kept records only: each
    ///    update finds its `(task_id, pointer)` record in that fragment's
    ///    `evidence_json` and rewrites only the evidence grade, preserving
    ///    citation, element kind, and ordering. Targets are pruned to kept
    ///    evidence before reconciliation, so dropped elements never receive
    ///    updates; route parameters use the same compaction remap for the
    ///    fixture and its inverse when writing back. Updates whose fragment
    ///    row or pointer is absent are skipped and counted in
    ///    [`ProbeAppResult::updates_skipped`]; no new pointer is ever
    ///    appended;
    /// 3. requeue tasks, one row per unique `requeue:<target_key>`. When two
    ///    mismatches share a target, the first witness's payload is kept
    ///    deterministically (reconciliation order) and later ones are folded
    ///    into that single task. Terminal (`done`/`excluded`) rows are
    ///    reopened to `pending` with their lease cleared; existing pending or
    ///    claimed rows preserve their status and lease.
    ///
    /// A runtime preflight failure after the plan is accepted (for example a
    /// missing `[auth]` environment variable) also persists a finished
    /// `probe_runs` row whose sanitized summary carries the structured error,
    /// then returns [`AppError::ProbeRun`].
    ///
    /// Uses `std::env::var` for `[auth]` expansion; use
    /// [`App::probe_with_env`] or [`App::probe_plan_with_env`] to inject a
    /// deterministic environment lookup.
    pub fn probe<P: ProbePlanSource>(
        &mut self,
        plan: P,
        options: &ProbeOptions,
    ) -> Result<ProbeAppResult, AppError> {
        self.probe_with_env(plan, options, &|name| std::env::var(name).ok())
    }

    /// Like [`App::probe`] but with an injected environment lookup for
    /// `[auth]` `${ENV_VAR}` expansion.
    pub fn probe_with_env<P: ProbePlanSource>(
        &mut self,
        plan: P,
        options: &ProbeOptions,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ProbeAppResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or(AppError::WorkspaceNotOpen { repo_root: None })?;
        self.require_store_mut()?;
        let plan = plan
            .load_probe_plan(&repo_root, options.policy)
            .map_err(AppError::Probe)?;
        self.probe_plan_with_env(&plan, options, env)
    }

    /// Execute an already-loaded [`ProbePlan`] using `std::env::var` for
    /// `[auth]` expansion.
    pub fn probe_plan(
        &mut self,
        plan: &ProbePlan,
        options: &ProbeOptions,
    ) -> Result<ProbeAppResult, AppError> {
        self.probe_with_env(plan, options, &|name| std::env::var(name).ok())
    }

    /// Execute an already-loaded [`ProbePlan`] with an injected environment
    /// lookup for `[auth]` expansion.
    pub fn probe_plan_with_env(
        &mut self,
        plan: &ProbePlan,
        options: &ProbeOptions,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ProbeAppResult, AppError> {
        self.require_store()?;
        validate_base_url(plan.base_url(), options.policy).map_err(AppError::Probe)?;

        // Validate and prune stored fragments before any HTTP request so a
        // malformed stored row fails fast with InvalidStoredFragment and
        // sends no live traffic (and persists no probe_runs row).
        {
            let fragments = self.require_store()?.list_verified_fragments()?;
            let _ = build_probe_fixture(&fragments)?;
        }

        let started_at = format_timestamp(unix_now());
        let runner = ProbeRunner::new(options.run.clone());
        let run = match runner.run(plan, env) {
            Ok(run) => run,
            Err(err) => {
                let summary_json = probe_failure_summary_json(plan, &err)?;
                let finished_at = format_timestamp(unix_now());
                let base_url = plan.base_url().to_owned();
                let store = self.require_store_mut()?;
                store.with_transaction(|tx| {
                    let probe_run = ProbeRun {
                        id: None,
                        base_url: base_url.clone(),
                        started_at: started_at.clone(),
                        finished_at: None,
                        summary_json: None,
                    };
                    let id = tx.insert_probe_run(&probe_run)?;
                    if !tx.finish_probe_run(id, &finished_at, Some(&summary_json))? {
                        return Err(StoreError::InvalidValue(format!(
                            "probe run {id} disappeared during finish"
                        )));
                    }
                    Ok(())
                })?;
                return Err(AppError::ProbeRun(err));
            }
        };

        let summary = run.summary();
        let mut summary_value = serde_json::to_value(run.summary())?;
        let finished_at = format_timestamp(unix_now());
        let base_url = run.base_url.clone();
        let mut fixture_error: Option<AppError> = None;
        let store = self.require_store_mut()?;
        let outcome = store.with_transaction(|tx| {
            // Rebuild the fixture and reconcile inside the IMMEDIATE
            // transaction so evidence updates derive from the latest committed
            // evidence rather than a pre-HTTP snapshot that a concurrent probe
            // run may have advanced.
            let fragments = tx.list_verified_fragments()?;
            let fixture = match build_probe_fixture(&fragments) {
                Ok(fixture) => fixture,
                Err(err) => {
                    fixture_error = Some(err);
                    return Ok(None);
                }
            };
            let ProbeFixture {
                routes,
                schemas,
                existing,
            } = fixture;
            let schema_map: BTreeMap<String, &SchemaFragment> = schemas
                .iter()
                .map(|(name, schema)| (name.clone(), schema))
                .collect();
            let mut targets: Vec<ProbeTarget<'_>> = Vec::new();
            let mut ambiguous = Vec::new();
            for step in plan.steps() {
                let choice = step_route(&routes, step);
                if choice == StepRoute::Several {
                    ambiguous.push(step.name.clone());
                }
                if let StepRoute::One(index) = choice {
                    let (task_id, route) = &routes[index];
                    targets.push(ProbeTarget {
                        step_name: &step.name,
                        route_task_id: task_id.as_str(),
                        route,
                        schemas: schema_map.clone(),
                    });
                }
            }
            let reconciliation = reconcile_run(&run, &targets, &existing);
            // `nasca port compare-probes` reads these; requeue tasks keep only
            // one mismatch per target.
            summary_value["observations"] = serde_json::json!(reconciliation.observations);
            if !ambiguous.is_empty() {
                // `report`, `explain` and `port compare-probes` must not count these.
                summary_value["ambiguous_steps"] = serde_json::json!(ambiguous);
            }
            let summary_json = summary_value.to_string();
            let probe_run = ProbeRun {
                id: None,
                base_url: base_url.clone(),
                started_at: started_at.clone(),
                finished_at: None,
                summary_json: None,
            };
            let probe_run_id = tx.insert_probe_run(&probe_run)?;
            let (updates_applied, updates_skipped) =
                apply_probe_updates_tx(tx, &reconciliation.updates, &finished_at)?;
            let requeues_enqueued = enqueue_probe_requeues_tx(tx, &reconciliation.requeues)?;
            if !tx.finish_probe_run(probe_run_id, &finished_at, Some(&summary_json))? {
                return Err(StoreError::InvalidValue(format!(
                    "probe run {probe_run_id} disappeared during finish"
                )));
            }
            let mut captured = 0;
            if options.capture_examples {
                for target in &targets {
                    let step = run.steps.iter().find(|step| step.name == target.step_name);
                    let Some((pointer, body)) =
                        step.and_then(|step| capturable(target.route, step))
                    else {
                        continue;
                    };
                    tx.put_captured_example(&CapturedExample {
                        pointer,
                        step: target.step_name.to_owned(),
                        run: probe_run_id,
                        captured_at: finished_at.clone(),
                        body_json: body.to_string(),
                    })?;
                    captured += 1;
                }
            }
            Ok(Some((
                probe_run_id,
                updates_applied,
                updates_skipped,
                requeues_enqueued,
                reconciliation.confirmed,
                reconciliation.mismatched,
                reconciliation.skipped,
                captured,
                ambiguous,
            )))
        })?;
        let Some((
            probe_run_id,
            updates_applied,
            updates_skipped,
            requeues_enqueued,
            confirmed,
            mismatched,
            skipped,
            captured,
            ambiguous,
        )) = outcome
        else {
            return Err(fixture_error.unwrap_or_else(|| {
                AppError::Store(StoreError::InvalidValue(
                    "probe fixture reconciliation aborted without an error".to_owned(),
                ))
            }));
        };

        Ok(ProbeAppResult {
            negative: NegativeCounts::of(&summary.steps),
            probe_run_id,
            steps: summary.steps,
            confirmed,
            mismatched,
            skipped,
            updates_applied,
            updates_skipped,
            requeues_enqueued,
            base_url,
            captured_examples: options.capture_examples.then_some(captured),
            ambiguous_steps: ambiguous,
        })
    }

    /// Generate a `nasca.probe.toml` skeleton from the assembled spec data.
    ///
    /// The source of truth is the same re-verified, kept-pointer-pruned
    /// fragment set that [`App::assemble_into_with_options`] emits to
    /// `openapi.yaml`: stored fragments are validated and re-verified against
    /// the working tree read-only (no store mutation, no assembly output
    /// written) and then fed to the probe-plan generator. A workspace without
    /// verified fragments or without route operations fails with
    /// [`AppError::Probe`] (`probe_error`).
    ///
    /// The output defaults to `<repo>/nasca.probe.toml`. An existing output
    /// file is refused with [`AppError::OutputExists`] unless `options.force`
    /// is set. Writes are atomic: the document is staged to a sibling temp
    /// file and committed into place only after the full document is written;
    /// without `force`, a no-clobber link/rename prevents an existing file
    /// from being replaced.
    pub fn probe_plan_from_spec(
        &self,
        options: &ProbePlanOptions,
    ) -> Result<ProbePlanResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let store = self.require_store()?;
        let out_rel = options
            .out
            .clone()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_PROBE_PLAN_FILENAME));
        let out_path = if out_rel.is_absolute() {
            out_rel
        } else {
            repo_root.join(out_rel)
        };

        check_probe_plan_output_path(&out_path, options.force)?;

        let fragments = store.list_verified_fragments()?;
        if fragments.is_empty() {
            return Err(AppError::Probe(ProbeError::InvalidPlan {
                message: "cannot generate probe plan: workspace has no verified fragments; \
                          run discover, draft, and submit fragments first"
                    .to_owned(),
            }));
        }

        // Re-verify read-only against the working tree, matching what
        // `nasca assemble` would emit, and collect the effective pruned
        // fragments without mutating the store or writing openapi.yaml.
        let report = reverify_stored_rows(store, &repo_root)?;
        let EffectiveFragments {
            schemas, routes, ..
        } = collect_effective_fragments(&report)?;
        let schema_map: BTreeMap<String, SchemaFragment> = schemas
            .into_iter()
            .map(|schema| (schema.name.clone(), schema))
            .collect();
        let base_url = options
            .base_url
            .clone()
            .unwrap_or_else(|| DEFAULT_PROBE_BASE_URL.to_owned());
        // Discovered routes that the contract leaves out, such as catch-alls,
        // still answer requests.
        let negative = match options.negative_seed {
            Some(seed) => Some(NegativePlan {
                seed,
                known_routes: store
                    .list_tasks(None, None)?
                    .into_iter()
                    .filter(|task| {
                        task_excluded_reason(task).as_deref() != Some(REASON_REMOVED_SINCE)
                    })
                    .filter_map(|task| {
                        let excluded = task.id.starts_with("exclude:");
                        let (method, path) = task.target_key.split_once(' ')?;
                        let is_route = task.kind == TaskKind::Route || excluded;
                        (is_route && path.starts_with('/')).then(|| KnownRoute {
                            method: method.to_owned(),
                            path: path.to_owned(),
                            excluded,
                        })
                    })
                    .collect(),
            }),
            None => None,
        };
        let generated =
            generate_probe_plan_with_negatives(&routes, &schema_map, &base_url, negative.as_ref())
                .map_err(AppError::Probe)?;
        let overwritten = write_probe_plan_atomic(&out_path, &generated.toml, options.force)?;

        Ok(ProbePlanResult {
            path: out_path,
            toml: generated.toml,
            base_url: generated.base_url,
            steps: generated.steps,
            ready_steps: generated.ready_steps,
            commented_steps: generated.commented_steps,
            auth_configured: generated.auth_configured,
            overwritten,
            negative_steps: generated.negative_steps,
        })
    }
}
