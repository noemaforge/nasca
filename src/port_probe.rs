//! Probe replay for ports (issue #142): `nasca port check-plan` and
//! `nasca port compare-probes`.
//!
//! Both are read-only and send no request. The comparison is advisory: probes
//! cover part of a contract, and the port gate stays the conformance check.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::fingerprint::check_path_items;
use crate::core::probe_replay::{
    Agreement, Operation, Problem, Segment, Step, compare, plan_problems, select_operation,
};
use crate::fingerprint::{FingerprintDocument, fingerprint};
use crate::io::probe_runner::{
    BaseUrlPolicy, ElementObservation, ProbeError, ProbePlan, ProbeRunSummary, StepSummary,
    canonical_step_path, canonical_stored_path,
};
use crate::io::store::{Store, StoreError, backup_workspace_read_only, unix_now};

/// Request headers that a contract does not list as parameters.
const TRANSPORT_HEADERS: [&str; 14] = [
    "accept",
    "accept-encoding",
    "accept-language",
    "authorization",
    "cache-control",
    "connection",
    "content-length",
    "content-type",
    "cookie",
    "host",
    "origin",
    "referer",
    "te",
    "user-agent",
];

/// Failure to check a plan or compare runs.
#[derive(Debug)]
pub enum PortProbeError {
    /// The probe plan cannot be loaded.
    Plan(ProbeError),
    /// The contract cannot be read or is not an OpenAPI document.
    Contract {
        /// Contract path.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },
    /// A side has no Nasca workspace.
    WorkspaceMissing(PathBuf),
    /// Both sides name the same workspace.
    SameWorkspace(PathBuf),
    /// A side has no usable probe run.
    NoRun {
        /// Repository root.
        repo: PathBuf,
        /// What is missing.
        message: String,
    },
    /// A workspace cannot be read.
    Store {
        /// Repository root.
        repo: PathBuf,
        /// Underlying failure.
        source: StoreError,
    },
}

impl PortProbeError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Plan(_) => "probe_error",
            Self::Contract { .. } => "invalid_contract",
            Self::WorkspaceMissing(_) => "workspace_not_initialized",
            Self::SameWorkspace(_) => "invalid_arguments",
            Self::NoRun { .. } => "no_probe_run",
            Self::Store { .. } => "store_error",
        }
    }
}

impl fmt::Display for PortProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan(err) => write!(f, "{err}"),
            Self::Contract { path, message } => {
                write!(f, "cannot read contract {}: {message}", path.display())
            }
            Self::WorkspaceMissing(repo) => {
                write!(f, "no Nasca workspace at {}", repo.display())
            }
            Self::SameWorkspace(repo) => write!(
                f,
                "--original and --port are the same workspace: {}",
                repo.display()
            ),
            Self::NoRun { repo, message } => write!(f, "{}: {message}", repo.display()),
            Self::Store { repo, source } => {
                write!(
                    f,
                    "cannot read the workspace at {}: {source}",
                    repo.display()
                )
            }
        }
    }
}

impl std::error::Error for PortProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Plan(err) => Some(err),
            Self::Store { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Path segments after the canonicalization that `nasca probe` uses.
fn segments(canonical: &str) -> Vec<Segment<String>> {
    canonical
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| match segment {
            "{}" => Segment::Hole,
            text => Segment::Literal(text.to_owned()),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Plan check
// ---------------------------------------------------------------------------

/// One thing a plan uses that the contract does not have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanProblem {
    /// Zero-based index of the step among the active steps.
    pub step_index: usize,
    /// Step name.
    pub step: String,
    /// HTTP method.
    pub method: String,
    /// Path as the plan spells it.
    pub path: String,
    /// `undeclared_operation`, `undeclared_parameter`, `undeclared_status` or
    /// `undeclared_body`.
    pub problem: &'static str,
    /// Explanation.
    pub message: String,
}

/// Result of `nasca port check-plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanCheck {
    /// Whether the contract covers every active step.
    pub compatible: bool,
    /// Number of active steps checked.
    pub steps: usize,
    /// Problems in step order.
    pub problems: Vec<PlanProblem>,
}

/// Check that a contract covers a probe plan. No request is sent.
///
/// # Errors
///
/// An unreadable plan or contract. An incompatible plan is a result, not an
/// error.
pub fn check_plan(plan: &Path, spec: &Path) -> Result<PlanCheck, PortProbeError> {
    // Loading only parses, so a plan for a remote server can be checked too.
    let plan = ProbePlan::from_path_with_policy(plan, BaseUrlPolicy::new(true, true))
        .map_err(PortProbeError::Plan)?;
    let invalid = |message: String| PortProbeError::Contract {
        path: spec.to_path_buf(),
        message,
    };
    let text = fs::read_to_string(spec).map_err(|err| invalid(err.to_string()))?;
    let contract: Value = serde_yaml_ng::from_str(&text).map_err(|err| invalid(err.to_string()))?;
    if !contract.get("paths").is_some_and(Value::is_object) {
        return Err(invalid("the document has no paths object".to_owned()));
    }
    check_path_items(&contract).map_err(invalid)?;
    Ok(check_plan_against(&plan, &contract))
}

/// Check a loaded plan against an OpenAPI document.
#[must_use]
pub fn check_plan_against(plan: &ProbePlan, contract: &Value) -> PlanCheck {
    let operations = declared_operations(&fingerprint(contract), &api_key_params(contract));
    let steps: Vec<Step<String>> = plan
        .steps()
        .iter()
        .map(|step| Step {
            method: step.method.as_str().to_owned(),
            path: segments(&canonical_step_path(step.operation_path())),
            params: step_params(&step.path, step.headers.keys()),
            statuses: step.expect_status.clone(),
            has_body: step.body.is_some() || step.json.is_some(),
        })
        .collect();
    let problems: Vec<PlanProblem> = plan_problems(&operations, &steps)
        .into_iter()
        .map(|(index, problem)| {
            let step = &plan.steps()[index];
            let (problem, detail) = match problem {
                Problem::NoOperation => (
                    "undeclared_operation",
                    "the contract has no such operation".to_owned(),
                ),
                Problem::UndeclaredParam(name) => (
                    "undeclared_parameter",
                    format!("the operation declares no {name}"),
                ),
                Problem::UndeclaredStatus(status) => (
                    "undeclared_status",
                    format!("the operation declares no {status} response"),
                ),
                Problem::UndeclaredBody => (
                    "undeclared_body",
                    "the operation declares no request body".to_owned(),
                ),
            };
            PlanProblem {
                step_index: index,
                step: step.name.clone(),
                method: step.method.as_str().to_owned(),
                path: step.path.clone(),
                problem,
                message: format!(
                    "step {:?} ({} {}): {detail}",
                    step.name,
                    step.method.as_str(),
                    step.path
                ),
            }
        })
        .collect();
    PlanCheck {
        compatible: problems.is_empty(),
        steps: steps.len(),
        problems,
    }
}

fn query_param(name: &str) -> String {
    format!("query parameter {name:?}")
}

fn header_param(name: &str) -> String {
    format!("header parameter {:?}", name.to_ascii_lowercase())
}

fn step_params<'a>(path: &str, headers: impl Iterator<Item = &'a String>) -> Vec<String> {
    let query = path.split_once('?').map_or("", |(_, query)| query);
    url::form_urlencoded::parse(query.as_bytes())
        .map(|(name, _)| query_param(&name))
        .chain(
            headers
                .filter(|name| !TRANSPORT_HEADERS.contains(&name.to_ascii_lowercase().as_str()))
                .map(|name| header_param(name)),
        )
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

/// API keys are declared as security schemes, which the fingerprint names but
/// does not describe.
fn api_key_params(contract: &Value) -> Vec<String> {
    contract
        .pointer("/components/securitySchemes")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|schemes| schemes.values())
        .filter(|scheme| scheme.get("type").and_then(Value::as_str) == Some("apiKey"))
        .filter_map(|scheme| {
            let name = scheme.get("name")?.as_str()?;
            match scheme.get("in")?.as_str()? {
                "query" => Some(query_param(name)),
                "header" => Some(header_param(name)),
                _ => None,
            }
        })
        .collect()
}

fn declared_operations(
    document: &FingerprintDocument,
    api_keys: &[String],
) -> Vec<Operation<String>> {
    document
        .operations
        .iter()
        .map(|operation| {
            let mut declared = Operation {
                method: operation.method.clone(),
                path: segments(&canonical_stored_path(&operation.path)),
                params: api_keys.to_vec(),
                statuses: Vec::new(),
                classes: Vec::new(),
                has_default: false,
                has_body: operation.request_body.is_some(),
            };
            for parameter in &operation.parameters {
                match parameter.location.as_str() {
                    "query" => declared.params.push(query_param(&parameter.name)),
                    "header" => declared.params.push(header_param(&parameter.name)),
                    _ => {}
                }
            }
            for response in &operation.responses {
                let status = response.status.to_ascii_uppercase();
                if let Ok(status) = status.parse() {
                    declared.statuses.push(status);
                } else if let Some(class) = status.strip_suffix("XX") {
                    declared.classes.extend(class.parse::<u16>());
                } else if status == "DEFAULT" {
                    declared.has_default = true;
                }
            }
            declared
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

/// The probe run used for one side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComparedRun {
    /// Repository root.
    pub repo: PathBuf,
    /// Id of the run in that workspace.
    pub run_id: i64,
    /// Server that was probed.
    pub base_url: String,
    /// When the run finished.
    pub finished_at: String,
}

/// One plan step on both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepComparison {
    /// Step name.
    pub step: String,
    /// HTTP method.
    pub method: String,
    /// Path as the plan spells it.
    pub path: String,
    /// How the responses compare.
    pub result: Agreement,
    /// What the original answered. Empty when it did not.
    pub original: Vec<String>,
    /// What the port answered. Empty when it did not.
    pub port: Vec<String>,
}

/// One contract element on both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ElementComparison {
    /// Canonical pointer.
    pub pointer: String,
    /// Element kind.
    pub element_kind: String,
    /// How the observations compare.
    pub result: Agreement,
    /// What was observed on the original.
    pub original: Vec<String>,
    /// What was observed on the port.
    pub port: Vec<String>,
}

/// Whether the runs reached one operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OperationCoverage {
    /// HTTP method.
    pub method: String,
    /// Contract path.
    pub path: String,
    /// Whether the original answered a step for it; null when the operation is
    /// not in the original's workspace.
    pub original: Option<bool>,
    /// The same for the port.
    pub port: Option<bool>,
}

/// Counts of a comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ComparisonSummary {
    /// Steps by result.
    pub steps: ResultCounts,
    /// Elements by result.
    pub elements: ResultCounts,
    /// Operations in either contract.
    pub operations: usize,
    /// Operations that both runs reached.
    pub operations_reached_on_both: usize,
}

/// Number of rows with each result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ResultCounts {
    /// Observed the same on both sides.
    pub agreement: usize,
    /// Observed differently.
    pub mismatch: usize,
    /// Observed on the original only.
    pub original_only: usize,
    /// Observed on the port only.
    pub port_only: usize,
    /// Tried, but observed on neither side.
    pub unobserved: usize,
}

impl ResultCounts {
    fn of(results: impl Iterator<Item = Agreement>) -> Self {
        let mut counts = Self::default();
        for result in results {
            *match result {
                Agreement::Agreement => &mut counts.agreement,
                Agreement::Mismatch => &mut counts.mismatch,
                Agreement::OriginalOnly => &mut counts.original_only,
                Agreement::PortOnly => &mut counts.port_only,
                Agreement::Unobserved => &mut counts.unobserved,
            } += 1;
        }
        counts
    }
}

/// Result of `nasca port compare-probes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProbeComparison {
    /// Always true: this report is not a conformance verdict.
    pub advisory: bool,
    /// The original's run.
    pub original: ComparedRun,
    /// The port's run.
    pub port: ComparedRun,
    /// Counts.
    pub summary: ComparisonSummary,
    /// Steps by name.
    pub steps: Vec<StepComparison>,
    /// Elements by pointer.
    pub elements: Vec<ElementComparison>,
    /// Operations of both contracts.
    pub operations: Vec<OperationCoverage>,
    /// Reasons to distrust the comparison.
    pub warnings: Vec<String>,
}

/// The parts of a stored run summary that the comparison reads.
#[derive(Deserialize)]
struct StoredSummary {
    #[serde(flatten)]
    run: ProbeRunSummary,
    /// Absent in runs recorded before issue #142.
    observations: Option<Vec<ElementObservation>>,
    /// Steps that fitted several stored routes.
    #[serde(default)]
    ambiguous_steps: Vec<String>,
}

struct Side {
    info: ComparedRun,
    steps: Vec<StepSummary>,
    observations: Vec<ElementObservation>,
    ambiguous_steps: Vec<String>,
    /// `(method, path)` of every verified route.
    operations: Vec<(String, String)>,
}

/// A scratch directory that is removed on drop.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Compare the latest finished probe runs of two workspaces.
///
/// The workspaces are read from copies and not changed.
///
/// # Errors
///
/// A missing or shared workspace, or one without a usable run. A difference
/// between the runs is a result, not an error.
pub fn compare_probes(original: &Path, port: &Path) -> Result<ProbeComparison, PortProbeError> {
    let locate = |repo: &Path| {
        let missing = || PortProbeError::WorkspaceMissing(repo.to_path_buf());
        let root = fs::canonicalize(repo).map_err(|_| missing())?;
        if root.join(".nasca").join("state.db").is_file() {
            Ok(root)
        } else {
            Err(missing())
        }
    };
    let (original_root, port_root) = (locate(original)?, locate(port)?);
    if original_root == port_root {
        return Err(PortProbeError::SameWorkspace(original_root));
    }
    Ok(join(
        load_side(&original_root, "original")?,
        load_side(&port_root, "port")?,
    ))
}

fn load_side(repo: &Path, label: &str) -> Result<Side, PortProbeError> {
    let store_error = |source: StoreError| PortProbeError::Store {
        repo: repo.to_path_buf(),
        source,
    };
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "nasca-compare-{}-{label}-{}",
        std::process::id(),
        unix_now()
    )));
    fs::create_dir_all(&scratch.0).map_err(|err| store_error(err.into()))?;
    let copy = scratch.0.join("state.db");
    backup_workspace_read_only(repo, &copy).map_err(store_error)?;
    let store = Store::open(&copy).map_err(store_error)?;

    let no_run = |message: &str| PortProbeError::NoRun {
        repo: repo.to_path_buf(),
        message: message.to_owned(),
    };
    let latest = store
        .list_probe_runs()
        .map_err(store_error)?
        .into_iter()
        .filter_map(|run| Some((run.id?, run.base_url, run.finished_at?, run.summary_json?)))
        .next_back()
        .ok_or_else(|| no_run("no finished probe run; run `nasca probe` there first"))?;
    let (run_id, base_url, finished_at, summary) = latest;
    let summary: StoredSummary = serde_json::from_str(&summary)
        .map_err(|err| no_run(&format!("probe run {run_id} is unreadable: {err}")))?;
    if summary.run.steps.is_empty() {
        return Err(no_run(&format!(
            "the latest probe run ({run_id}) failed before its first step"
        )));
    }
    let observations = summary.observations.ok_or_else(|| {
        no_run(&format!(
            "probe run {run_id} was recorded by an older Nasca, without per-element \
             observations; run `nasca probe` again"
        ))
    })?;
    let operations = store
        .list_verified_fragments()
        .map_err(store_error)?
        .iter()
        .filter_map(|fragment| {
            let (method, path) = fragment.task_id.strip_prefix("route:")?.split_once(' ')?;
            Some((method.to_owned(), path.to_owned()))
        })
        .collect();
    Ok(Side {
        info: ComparedRun {
            repo: repo.to_path_buf(),
            run_id,
            base_url,
            finished_at,
        },
        steps: summary.run.steps,
        observations,
        ambiguous_steps: summary.ambiguous_steps,
        operations,
    })
}

type Details<K> = BTreeMap<K, BTreeSet<String>>;

impl Side {
    /// The answers of each step; none when the server did not respond.
    /// `one_sided` are the steps whose answer without credentials the other
    /// run does not have.
    fn step_details(&self, one_sided: &BTreeSet<&str>) -> Details<(String, String, String)> {
        let mut details = Details::new();
        for step in &self.steps {
            let key = (
                step.name.clone(),
                step.method.clone(),
                step.path_template.clone(),
            );
            let seen: &mut BTreeSet<String> = details.entry(key).or_default();
            let Some(status) = step.status else {
                continue;
            };
            seen.insert(status.to_string());
            if let Some(status) = step.unauthenticated_status
                && !one_sided.contains(step.name.as_str())
            {
                seen.insert(format!("{status} without credentials"));
            }
        }
        details
    }

    fn unanswered(&self) -> Vec<&str> {
        self.steps
            .iter()
            .filter(|step| step.status.is_none())
            .map(|step| step.name.as_str())
            .collect()
    }

    /// Steps that got a response, and whether a request without credentials
    /// did too.
    fn answered(&self) -> BTreeMap<&str, bool> {
        self.steps
            .iter()
            .filter(|step| step.status.is_some())
            .map(|step| (step.name.as_str(), step.unauthenticated_status.is_some()))
            .collect()
    }

    fn element_details(&self) -> Details<(String, String)> {
        let mut details = Details::new();
        for seen in &self.observations {
            let observed = seen.observed.as_deref().unwrap_or("absent");
            details
                .entry((seen.pointer.clone(), seen.element_kind.clone()))
                .or_default()
                .insert(format!("{} ({observed})", seen.verdict));
        }
        details
    }

    /// Every operation, and whether a step for it got a response.
    fn coverage(&self) -> BTreeMap<(String, String), bool> {
        let table: Vec<Operation<String>> = self
            .operations
            .iter()
            .map(|(method, path)| Operation {
                method: method.clone(),
                path: segments(&canonical_stored_path(path)),
                params: Vec::new(),
                statuses: Vec::new(),
                classes: Vec::new(),
                has_default: false,
                has_body: false,
            })
            .collect();
        let reached: BTreeSet<usize> = self
            .steps
            .iter()
            // A refusal of invalid input does not reach the operation's work.
            .filter(|step| step.status.is_some() && step.negative.is_none())
            // Which operation answered is not known.
            .filter(|step| !self.ambiguous_steps.contains(&step.name))
            .filter_map(|step| {
                select_operation(
                    &table,
                    &step.method,
                    &segments(&canonical_step_path(&step.path_template)),
                )
            })
            .collect();
        self.operations
            .iter()
            .enumerate()
            .map(|(index, operation)| (operation.clone(), reached.contains(&index)))
            .collect()
    }

    /// The plan as the run recorded it.
    fn plan(&self) -> Vec<(&str, &str, &str, &[u16])> {
        self.steps
            .iter()
            .map(|step| {
                (
                    step.name.as_str(),
                    step.method.as_str(),
                    step.path_template.as_str(),
                    step.expected_status.as_slice(),
                )
            })
            .collect()
    }
}

fn join(original: Side, port: Side) -> ProbeComparison {
    let list = |details: Option<&BTreeSet<String>>| -> Vec<String> {
        details.into_iter().flatten().cloned().collect()
    };
    let (a, b) = (original.answered(), port.answered());
    let one_sided: BTreeSet<&str> = a
        .iter()
        .filter(|(name, without)| b.get(*name).is_some_and(|other| other != *without))
        .map(|(name, _)| *name)
        .collect();
    let mut warnings = Vec::new();
    if original.plan() != port.plan() {
        warnings.push(
            "the two runs did not use the same plan steps; compare runs of one plan".to_owned(),
        );
    }
    if original.info.base_url == port.info.base_url {
        warnings.push(format!(
            "both runs probed {}; check that each run reached its own server",
            original.info.base_url
        ));
    }
    for (label, side) in [("original", &original), ("port", &port)] {
        let unanswered = side.unanswered();
        if !unanswered.is_empty() {
            warnings.push(format!(
                "the {label}'s run against {} got no response for {} of {} step(s): {}; nothing \
                 was observed there",
                side.info.base_url,
                unanswered.len(),
                side.steps.len(),
                unanswered.join(", ")
            ));
        }
    }
    if !one_sided.is_empty() {
        warnings.push(format!(
            "only one run has an answer without credentials for {}; that answer is not compared",
            one_sided.iter().copied().collect::<Vec<_>>().join(", ")
        ));
    }
    let (a, b) = (
        original.step_details(&one_sided),
        port.step_details(&one_sided),
    );
    let steps: Vec<StepComparison> = compare(&a, &b)
        .into_iter()
        .map(|(key, result)| StepComparison {
            original: list(a.get(&key)),
            port: list(b.get(&key)),
            result,
            step: key.0,
            method: key.1,
            path: key.2,
        })
        .collect();
    let (a, b) = (original.element_details(), port.element_details());
    let elements: Vec<ElementComparison> = compare(&a, &b)
        .into_iter()
        .map(|(key, result)| ElementComparison {
            original: list(a.get(&key)),
            port: list(b.get(&key)),
            result,
            pointer: key.0,
            element_kind: key.1,
        })
        .collect();
    let (a, b) = (original.coverage(), port.coverage());
    let operations: Vec<OperationCoverage> = a
        .keys()
        .chain(b.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|key| OperationCoverage {
            method: key.0.clone(),
            path: key.1.clone(),
            original: a.get(key).copied(),
            port: b.get(key).copied(),
        })
        .collect();

    ProbeComparison {
        advisory: true,
        summary: ComparisonSummary {
            steps: ResultCounts::of(steps.iter().map(|row| row.result)),
            elements: ResultCounts::of(elements.iter().map(|row| row.result)),
            operations: operations.len(),
            operations_reached_on_both: operations
                .iter()
                .filter(|row| row.original == Some(true) && row.port == Some(true))
                .count(),
        },
        original: original.info,
        port: port.info,
        steps,
        elements,
        operations,
        warnings,
    }
}

impl PlanCheck {
    /// Human-readable report.
    #[must_use]
    pub fn render(&self) -> String {
        if self.compatible {
            return format!(
                "compatible: the contract covers all {} step(s)\n",
                self.steps
            );
        }
        let mut out = format!(
            "incompatible: {} problem(s) in {} step(s)\n",
            self.problems.len(),
            self.steps
        );
        for problem in &self.problems {
            out.push_str(&format!("  {}\n", problem.message));
        }
        out
    }
}

impl ProbeComparison {
    /// Human-readable report: every difference, and counts of what agreed.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::from(
            "Probe comparison (advisory; `nasca changes --profile port` is the gate)\n",
        );
        for (label, run) in [("original", &self.original), ("port", &self.port)] {
            out.push_str(&format!(
                "  {label}: {} run {} against {}, {}\n",
                run.repo.display(),
                run.run_id,
                run.base_url,
                run.finished_at
            ));
        }
        for warning in &self.warnings {
            out.push_str(&format!("warning: {warning}\n"));
        }
        let mut section = |title: &str, counts: &ResultCounts, rows: Vec<String>| {
            out.push_str(&format!(
                "{title}: {} agree, {} differ, {} on the original only, {} on the port only{}\n",
                counts.agreement,
                counts.mismatch,
                counts.original_only,
                counts.port_only,
                match counts.unobserved {
                    0 => String::new(),
                    unobserved => format!(", {unobserved} on neither"),
                }
            ));
            for row in rows {
                out.push_str(&row);
            }
        };
        section(
            "steps",
            &self.summary.steps,
            self.steps
                .iter()
                .filter_map(|row| {
                    let name = format!("{} ({} {})", row.step, row.method, row.path);
                    render_difference(&name, row.result, &row.original, &row.port)
                })
                .collect(),
        );
        section(
            "elements",
            &self.summary.elements,
            self.elements
                .iter()
                .filter_map(|row| {
                    render_difference(&row.pointer, row.result, &row.original, &row.port)
                })
                .collect(),
        );
        out.push_str(&format!(
            "operations: {} of {} reached on both sides\n",
            self.summary.operations_reached_on_both, self.summary.operations
        ));
        let state = |reached: Option<bool>| match reached {
            Some(true) => "reached",
            Some(false) => "not reached",
            None => "not in the contract",
        };
        for row in &self.operations {
            if row.original != Some(true) || row.port != Some(true) {
                out.push_str(&format!(
                    "  {} {}: original {}, port {}\n",
                    row.method,
                    row.path,
                    state(row.original),
                    state(row.port)
                ));
            }
        }
        out
    }
}

fn render_difference(
    name: &str,
    result: Agreement,
    original: &[String],
    port: &[String],
) -> Option<String> {
    let label = match result {
        Agreement::Agreement => return None,
        Agreement::Mismatch => "MISMATCH",
        Agreement::OriginalOnly => "ORIGINAL-ONLY",
        Agreement::PortOnly => "PORT-ONLY",
        Agreement::Unobserved => "UNOBSERVED",
    };
    let side = |seen: &[String]| {
        if seen.is_empty() {
            "not observed".to_owned()
        } else {
            seen.join(", ")
        }
    };
    Some(format!(
        "  {label} {name}: original {}; port {}\n",
        side(original),
        side(port)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_ambiguous_step_reaches_no_operation() {
        let reached = |ambiguous: Value| {
            let step = json!({
                "name": "one", "method": "GET", "path_template": "/c/{{v}}", "status": 200,
                "status_matched": true, "expected_status": [200], "unauthenticated_status": null,
                "saved_variables": [], "response_json_present": true,
                "response_content_type": null, "error": null,
            });
            let summary: StoredSummary = serde_json::from_value(json!({
                "base_url": "http://127.0.0.1", "auth_configured": false, "steps": [step],
                "all_statuses_matched": true, "has_errors": false, "ambiguous_steps": ambiguous,
            }))
            .expect("summary");
            let route = |path: &str| ("GET".to_owned(), path.to_owned());
            let side = Side {
                info: ComparedRun {
                    repo: PathBuf::new(),
                    run_id: 1,
                    base_url: String::new(),
                    finished_at: String::new(),
                },
                steps: summary.run.steps,
                observations: Vec::new(),
                ambiguous_steps: summary.ambiguous_steps,
                operations: vec![route("/c/<int:id>"), route("/c/<uuid:u>")],
            };
            side.coverage()
                .into_values()
                .filter(|reached| *reached)
                .count()
        };
        assert_eq!(reached(json!([])), 1);
        assert_eq!(reached(json!(["one"])), 0);
    }
}
