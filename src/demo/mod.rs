//! `nasca demo`: a bundled, reproducible end-to-end example.
//!
//! Issue #112. The demo writes a small axum users API into a temporary
//! workspace and drives the **real** machinery over it - [`App::init`],
//! [`App::discover`], [`App::next`], [`App::submit`], [`App::probe_plan`],
//! [`App::assemble`], [`App::verify`], [`App::report`], and [`App::explain`] -
//! with prerecorded typed drafts instead of a model. Two of those drafts are
//! deliberately invalid and are rejected by the citation gate with their exact
//! [`crate::core::citation::DropReason`] before a corrected draft is accepted
//! under the same claim.
//!
//! Everything is local and offline: the only socket is a loopback fixture
//! server started by the demo for one live probe. The narration is
//! deterministic (no timestamps, claim ids, or absolute temporary paths), so
//! it can be snapshot-tested; the workspace is removed on exit unless
//! `--keep` is passed.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use serde::Serialize;

use crate::app::{
    App, AppError, AssembleOptions, ClaimPayload, ProbeOptions, Report, SubmitResult,
};
use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{
    Citation, DraftFragment, EnumValue, ParameterDraft, ParameterLocation, PropertyDraft,
    RequestBodyDraft, ResponseDraft, RouteFragment, SchemaFragment, SchemaType,
};
use crate::explain::ExplainQuery;
use crate::io::probe_runner::{BaseUrlPolicy, Method as ProbeMethod, ProbePlan, RunOptions, Step};
use crate::io::store::TaskKind;

mod fixture;

/// Files `nasca demo` writes into the demo workspace.
pub const OUTPUT_FILES: [&str; 2] = ["openapi.yaml", "evidence.json"];

/// Options for [`run`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DemoOptions {
    /// Keep the temporary workspace instead of deleting it on exit.
    pub keep: bool,
    /// Emit JSON only (suppresses the human-only kept-workspace notice).
    pub json: bool,
}

/// Failure running the demo.
#[derive(Debug)]
pub enum DemoError {
    /// Reading or writing the demo workspace failed.
    Io(io::Error),
    /// A real pipeline operation failed.
    App(AppError),
    /// Serializing a prerecorded draft or reading an emitted sidecar failed.
    Json(serde_json::Error),
    /// The loopback probe plan could not be built or run.
    Probe(String),
    /// The demo's own expectations no longer hold (for example a
    /// deliberately invalid draft was accepted); a bug or fixture drift.
    Invariant(String),
}

impl fmt::Display for DemoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "demo workspace I/O error: {err}"),
            Self::App(err) => write!(f, "demo pipeline error: {err}"),
            Self::Json(err) => write!(f, "demo JSON error: {err}"),
            Self::Probe(err) => write!(f, "demo probe error: {err}"),
            Self::Invariant(err) => write!(f, "demo invariant failed: {err}"),
        }
    }
}

impl std::error::Error for DemoError {}

impl From<io::Error> for DemoError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<AppError> for DemoError {
    fn from(err: AppError) -> Self {
        Self::App(err)
    }
}

impl From<serde_json::Error> for DemoError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// One narrated section of the demo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DemoStage {
    /// Stage heading.
    pub heading: String,
    /// Human-readable lines (no absolute paths or timestamps by default).
    pub lines: Vec<String>,
}

/// Counts collected while running the demo.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct DemoSummary {
    /// Component schemas drafted through the gate.
    pub schemas_drafted: usize,
    /// Routes drafted through the gate.
    pub routes_drafted: usize,
    /// Deliberately invalid drafts the gate rejected.
    pub rejected_drafts: usize,
    /// Elements kept in the final stored fragments.
    pub kept: usize,
    /// Elements dropped by the gate (kept in the append-only drop log).
    pub dropped: usize,
    /// Distinct OpenAPI path keys emitted.
    pub paths: usize,
    /// Operations emitted.
    pub operations: usize,
    /// Component schemas emitted.
    pub component_schemas: usize,
    /// Evidence sidecar elements emitted.
    pub evidence_elements: usize,
    /// Elements upgraded to `observed:N` by the loopback probe.
    pub observed: usize,
    /// Stale citations found by `verify` after the source edit.
    pub stale_citations: usize,
    /// Canonical tasks `assemble` would requeue for those stale citations
    /// (`verify` is read-only and requeues nothing itself).
    pub would_requeue_tasks: Vec<String>,
}

/// Structured result of `nasca demo` (`--json`) and the source of its human
/// narration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DemoReport {
    /// Narrated stages, in order.
    pub stages: Vec<DemoStage>,
    /// Counts from the run.
    pub summary: DemoSummary,
    /// Output file names inside the demo workspace.
    pub output_files: Vec<String>,
    /// Absolute workspace path, only when kept with `--keep`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<PathBuf>,
}

impl DemoReport {
    /// Render the staged narration shown by `nasca demo`.
    pub fn render_human(&self) -> String {
        let mut out = String::from(
            "nasca demo - a bundled axum fixture through the real pipeline\n\
             prerecorded typed drafts, a loopback probe, no model calls\n\n",
        );
        let total = self.stages.len();
        for (index, stage) in self.stages.iter().enumerate() {
            out.push_str(&format!("[{}/{}] {}\n", index + 1, total, stage.heading));
            for line in &stage.lines {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            out.push('\n');
        }
        out
    }
}

/// Temporary workspace that removes itself on drop unless kept.
struct Workspace {
    path: PathBuf,
    keep: bool,
}

impl Workspace {
    fn create(keep: bool) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        for _ in 0..100 {
            let suffix = format!(
                "nasca-demo-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let path = base.join(suffix);
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path, keep }),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique nasca-demo directory",
        ))
    }

    fn repo(&self) -> PathBuf {
        self.path.join("repo")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Err(err) = fs::remove_dir_all(&self.path) {
            eprintln!(
                "nasca: warning: could not remove demo workspace {}: {err}",
                self.path.display()
            );
        }
    }
}

/// Restores a file's original contents on drop, including error paths.
struct RestoreFile {
    path: PathBuf,
    contents: String,
    restored: bool,
}

impl RestoreFile {
    /// Restore now and report the outcome; `Drop` retries only on failure.
    fn restore(&mut self) -> io::Result<()> {
        fs::write(&self.path, &self.contents)?;
        self.restored = true;
        Ok(())
    }
}

impl Drop for RestoreFile {
    fn drop(&mut self) {
        if self.restored {
            return;
        }
        if let Err(err) = fs::write(&self.path, &self.contents) {
            eprintln!(
                "nasca: warning: could not restore {}: {err}",
                self.path.display()
            );
        }
    }
}

/// Run the bundled demo and return its narrated report.
///
/// # Errors
///
/// Fails on workspace I/O, any real pipeline error, a broken probe plan, or a
/// demo invariant (a deliberately invalid draft that the gate accepted).
pub fn run(options: DemoOptions) -> Result<DemoReport, DemoError> {
    let workspace = Workspace::create(options.keep)?;
    let result = run_in_workspace(options, &workspace);
    if result.is_err() && workspace.keep && !options.json {
        // The workspace survives an error only because --keep was passed; say
        // where it is even though no report will render it. In --json mode
        // stderr must stay one JSON error object, so the path is omitted.
        eprintln!("nasca demo: workspace kept at {}", workspace.path.display());
    }
    result
}

fn run_in_workspace(options: DemoOptions, workspace: &Workspace) -> Result<DemoReport, DemoError> {
    let repo = workspace.repo();
    fs::create_dir_all(&repo)?;
    fixture::materialize(&repo)?;

    let mut stages = Vec::new();
    let mut summary = DemoSummary::default();

    // 1. init ------------------------------------------------------------
    let mut app = App::init(&repo)?;
    let adapters = app
        .store()
        .and_then(|store| store.get_meta().ok().flatten())
        .map(|meta| meta.adapters_json)
        .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
        .unwrap_or_default();
    stages.push(stage(
        "init",
        vec![
            "fixture: demo-users-api - a small axum router over two serde wire types".to_owned(),
            format!(
                "adapters detected: {}",
                if adapters.is_empty() {
                    "(none)".to_owned()
                } else {
                    adapters.join(", ")
                }
            ),
            "workspace: .nasca/state.db in a temporary fixture copy".to_owned(),
        ],
    ));

    // 2. discover --------------------------------------------------------
    let discovery = app.discover(&[])?;
    stages.push(stage(
        "discover",
        vec![
            format!("adapters used: {}", discovery.adapters_used.join(", ")),
            format!(
                "schemas enqueued: {} (discovered {}, parked {})",
                discovery.schemas_enqueued, discovery.schemas_discovered, discovery.schemas_parked
            ),
            format!("routes enqueued: {}", discovery.routes_enqueued),
            format!("tasks total: {}", discovery.tasks_total),
        ],
    ));

    // 3. schemas ---------------------------------------------------------
    let schema_batch = app.next(Some(TaskKind::Schema), 10)?;
    if schema_batch.tasks.is_empty() {
        return Err(DemoError::Invariant(
            "discovery enqueued no schema tasks".to_owned(),
        ));
    }
    let mut schema_lines = Vec::new();
    for task in &schema_batch.tasks {
        let draft = schema_draft(task)?;
        let result = submit(&mut app, &schema_batch.claim_id, &draft)?;
        expect_clean(&result, &task.target_key)?;
        summary.schemas_drafted += 1;
        schema_lines.push(format!(
            "prerecorded draft: schema {} -> kept {} dropped {} (task {})",
            task.target_key, result.kept, result.dropped, result.task_status
        ));
    }
    stages.push(stage("schemas (shared components)", schema_lines));

    // 4. routes ----------------------------------------------------------
    let route_batch = app.next(Some(TaskKind::Route), 10)?;
    if route_batch.tasks.is_empty() {
        return Err(DemoError::Invariant(
            "discovery enqueued no route tasks".to_owned(),
        ));
    }
    let mut route_lines = Vec::new();
    for task in &route_batch.tasks {
        let invalid = match task.target_key.as_str() {
            "GET /users/{id}" => Some((
                route_draft(&repo, task, RouteFlavor::WrongOperationSnippet)?,
                "snippetMismatch",
            )),
            "POST /users" => Some((
                route_draft(&repo, task, RouteFlavor::WrongResponseAnchor)?,
                "anchorMismatch",
            )),
            _ => None,
        };
        if let Some((draft, expected_reason)) = invalid {
            let result = submit(&mut app, &route_batch.claim_id, &draft)?;
            let reasons: Vec<&str> = result
                .drops
                .iter()
                .map(|drop| drop.drop_reason.as_str())
                .collect();
            if reasons != [expected_reason] {
                let details: Vec<String> = result
                    .drops
                    .iter()
                    .map(|drop| {
                        format!(
                            "{} {} -> {}",
                            drop.element_kind, drop.pointer, drop.drop_reason
                        )
                    })
                    .collect();
                return Err(DemoError::Invariant(format!(
                    "{}: expected one {} drop, got {:?}",
                    task.target_key, expected_reason, details
                )));
            }
            if result.task_status != "claimed" {
                return Err(DemoError::Invariant(format!(
                    "{}: a rejected draft must leave the task claimed, got {}",
                    task.target_key, result.task_status
                )));
            }
            summary.rejected_drafts += 1;
            route_lines.push(format!(
                "prerecorded draft (deliberately invalid): route {}",
                task.target_key
            ));
            for drop in &result.drops {
                route_lines.push(format!(
                    "  gate rejected: {} {} -> {}",
                    drop.element_kind, drop.pointer, drop.drop_reason
                ));
            }
            route_lines.push(
                "  the task stays claimed under the same claim id; resubmitting the \
                 corrected draft"
                    .to_owned(),
            );
        }
        let draft = route_draft(&repo, task, RouteFlavor::Valid)?;
        let result = submit(&mut app, &route_batch.claim_id, &draft)?;
        expect_clean(&result, &task.target_key)?;
        summary.routes_drafted += 1;
        route_lines.push(format!(
            "prerecorded draft: route {} -> kept {} dropped {} (task {})",
            task.target_key, result.kept, result.dropped, result.task_status
        ));
    }
    stages.push(stage("routes (operations)", route_lines));

    // 5. live probe against a loopback fixture server --------------------
    let server = FixtureServer::start()?;
    let step = Step {
        name: "get-user".to_owned(),
        method: ProbeMethod::Get,
        path: "/users/{id}".to_owned(),
        headers: BTreeMap::new(),
        body: None,
        json: None,
        expect_status: vec![200],
        save: BTreeMap::new(),
        negative: None,
    };
    let plan = ProbePlan::new(
        server.base_url(),
        None,
        vec![step],
        BaseUrlPolicy::LOCAL_ONLY,
    )
    .map_err(|err| DemoError::Probe(err.to_string()))?;
    let probe = app.probe_plan(
        &plan,
        &ProbeOptions {
            run: RunOptions::default(),
            policy: BaseUrlPolicy::LOCAL_ONLY,
            capture_examples: false,
        },
    )?;
    let requests = server.requests();
    let rejected = server.rejected();
    drop(server);
    let observed = app.report()?.evidence_mix.observed;
    if requests == 0 || rejected > 0 || observed == 0 {
        return Err(DemoError::Invariant(format!(
            "loopback probe did not confirm any evidence (requests={requests}, \
             rejected={rejected}, observed={observed})"
        )));
    }
    summary.observed = observed;
    stages.push(stage(
        "probe (loopback fixture server)",
        vec![
            "a local fixture server answers GET /users/{id} with a live User body".to_owned(),
            format!(
                "probe steps: {} confirmed: {} mismatched: {} skipped: {}",
                probe.steps.len(),
                probe.confirmed,
                probe.mismatched,
                probe.skipped
            ),
            format!(
                "evidence updates applied: {} skipped: {} requeues: {}",
                probe.updates_applied, probe.updates_skipped, probe.requeues_enqueued
            ),
            format!("elements now at observed:N: {observed}"),
        ],
    ));

    // 6. assemble --------------------------------------------------------
    let assembled = app.assemble_with_options(&AssembleOptions {
        inline_evidence: false,
        strict: false,
        out_dir: None,
        title: Some("Demo Users API".to_owned()),
        api_version: Some("0.1.0".to_owned()),
        servers: Vec::new(),
        force: false,
        examples: None,
    })?;
    summary.paths = assembled.paths;
    summary.operations = assembled.routes;
    summary.component_schemas = assembled.schemas;
    summary.evidence_elements = assembled.counts.evidence_elements;
    let mut assemble_lines = vec![
        format!(
            "wrote openapi.yaml: {} paths, {} operations, {} component schemas",
            assembled.paths, assembled.routes, assembled.schemas
        ),
        format!(
            "wrote evidence.json: {} elements",
            assembled.counts.evidence_elements
        ),
        String::new(),
        "--- openapi.yaml ---".to_owned(),
    ];
    assemble_lines.extend(assembled.yaml.lines().map(str::to_owned));
    assemble_lines.push(String::new());
    assemble_lines.push("--- evidence.json (elements) ---".to_owned());
    let evidence: serde_json::Value = serde_json::from_str(&assembled.evidence_json)?;
    if let Some(elements) = evidence.get("elements").and_then(|value| value.as_object()) {
        for (pointer, value) in elements {
            let grade = value
                .get("evidence")
                .and_then(|grade| grade.as_str())
                .unwrap_or("?");
            let location = value
                .get("citation")
                .and_then(|citation| citation.as_object())
                .and_then(|citation| {
                    let file = citation.get("file")?.as_str()?;
                    let line = citation.get("start_line")?.as_u64()?;
                    Some(format!("{file}:{line}"))
                });
            match location {
                Some(location) => assemble_lines.push(format!("{pointer} [{grade}] {location}")),
                None => assemble_lines.push(format!("{pointer} [{grade}]")),
            }
        }
    }
    stages.push(stage("assemble", assemble_lines));

    // 7. report ----------------------------------------------------------
    let report = app.report()?;
    summary.kept = report.drop_rate.kept;
    summary.dropped = report.drop_rate.dropped;
    stages.push(stage("report", report_lines(&report)));

    // 8. source drift ----------------------------------------------------
    stages.push(stage("source drift (re-verification)", {
        let model_path = repo.join("src/models.rs");
        let original = fs::read_to_string(&model_path)?;
        let edited = original.replace("pub email: String,", "pub email: u32,");
        if edited == original {
            return Err(DemoError::Invariant(
                "fixture no longer declares `pub email: String,`".to_owned(),
            ));
        }
        // Restore on every path, including a failing verify: the workspace is
        // what a --keep run leaves behind for `nasca explain`. The guard is
        // created before the destructive write so a partial write also restores.
        let mut restore = RestoreFile {
            path: model_path.clone(),
            contents: original,
            restored: false,
        };
        fs::write(&model_path, &edited)?;
        let verify = app.verify();
        let restored = restore.restore();
        let verify = verify?;
        restored?;
        summary.stale_citations = verify.stale.len();
        summary.would_requeue_tasks = verify.requeued_tasks.clone();
        let mut lines = vec![
            "edited the fixture copy: src/models.rs `pub email: String,` -> `pub email: u32,`"
                .to_owned(),
            format!(
                "verify: checked {} elements, {} still valid, {} stale, {} observed resets",
                verify.checked_elements,
                verify.valid_elements,
                verify.stale.len(),
                verify.observed_resets.len()
            ),
        ];
        for stale in &verify.stale {
            lines.push(format!(
                "  stale: {} {} {}: {}",
                stale.task_id, stale.element_kind, stale.pointer, stale.drop_reason
            ));
        }
        lines.push(format!(
            "  would requeue: {} ({})",
            verify.requeued_tasks.join(", "),
            verify.requeue_task_ids.join(", ")
        ));
        lines.push(
            "source restored: the assembled openapi.yaml/evidence.json still match \
             the working tree"
                .to_owned(),
        );
        lines
    }));

    // 9. explain ---------------------------------------------------------
    let explanation = app.explain(&ExplainQuery::new("GET /users/{id}"))?;
    let mut explain_lines = vec![format!(
        "target: {} (resolved: {})",
        explanation.target,
        if explanation.resolved { "yes" } else { "no" }
    )];
    if let Some(task) = &explanation.task {
        explain_lines.push(format!(
            "task: {} ({}) {} - status {}",
            task.task_id, task.kind, task.target_key, task.status
        ));
    }
    explain_lines.push(format!("evidence: {} elements", explanation.evidence.len()));
    for element in &explanation.evidence {
        let citation = element
            .citation
            .as_ref()
            .map(|citation| format!(" {}:{}", citation.file, citation.start_line))
            .unwrap_or_default();
        explain_lines.push(format!(
            "  {} [{}] {} ({}){citation}",
            element.pointer,
            element.element_kind.as_deref().unwrap_or("-"),
            element.grade,
            element.source_stage,
        ));
    }
    if !explanation.drops.is_empty() {
        explain_lines.push(format!("drops: {}", explanation.drops.len()));
        for drop in &explanation.drops {
            explain_lines.push(format!(
                "  {} {} {}",
                drop.pointer, drop.element_kind, drop.drop_reason
            ));
        }
    }
    stages.push(stage("explain GET /users/{id}", explain_lines));

    // 10. next steps -----------------------------------------------------
    let mut next_lines = vec![
        "nasca demo --keep              keep the workspace and print its path".to_owned(),
        "nasca explain GET /users/{id}  stored provenance for the demo route".to_owned(),
        "                               (run it inside the kept workspace)".to_owned(),
        format!(
            "output files (inside the demo workspace): {}",
            OUTPUT_FILES.join(", ")
        ),
    ];
    if options.keep {
        next_lines.push(format!("workspace kept at: {}", workspace.path.display()));
        next_lines.push(format!(
            "  cd {} && nasca explain GET /users/{{id}}",
            repo.display()
        ));
    } else {
        next_lines.push("workspace removed (pass --keep to inspect it)".to_owned());
    }
    stages.push(stage("next steps", next_lines));

    Ok(DemoReport {
        stages,
        summary,
        output_files: OUTPUT_FILES.iter().map(|name| (*name).to_owned()).collect(),
        workspace: options.keep.then(|| workspace.path.clone()),
    })
}

fn stage(heading: &str, lines: Vec<String>) -> DemoStage {
    DemoStage {
        heading: heading.to_owned(),
        lines,
    }
}

fn submit(app: &mut App, claim_id: &str, draft: &DraftFragment) -> Result<SubmitResult, DemoError> {
    let payload = serde_json::to_string(draft)?;
    Ok(app.submit(claim_id, &payload)?)
}

fn expect_clean(result: &SubmitResult, target: &str) -> Result<(), DemoError> {
    if result.dropped == 0 {
        return Ok(());
    }
    Err(DemoError::Invariant(format!(
        "{target}: a valid prerecorded draft was rejected: {:?}",
        result.drops
    )))
}

fn report_lines(report: &Report) -> Vec<String> {
    let routes = &report.route_coverage;
    let schemas = &report.schema_coverage;
    let drops = &report.drop_rate;
    let evidence = &report.evidence_mix;
    let hygiene = &report.hygiene;
    let completeness = &report.completeness.totals;
    vec![
        format!(
            "route coverage: total={} done={} pending={} claimed={} excluded={} unaccounted={}",
            routes.total,
            routes.done,
            routes.pending,
            routes.claimed,
            routes.excluded,
            routes.unaccounted
        ),
        format!(
            "schema coverage: total={} done={} pending={} claimed={} excluded={} parked={}",
            schemas.total,
            schemas.done,
            schemas.pending,
            schemas.claimed,
            schemas.excluded,
            schemas.parked
        ),
        format!(
            "drop rate: dropped={} kept={} proposed={} ({} bp)",
            drops.dropped, drops.kept, drops.proposed, drops.rate.basis_points
        ),
        format!("  by drop reason: {}", breakdown(&drops.by_drop_reason)),
        format!(
            "evidence mix: total={} static={} cited={} inferred={} observed={}",
            evidence.total,
            evidence.static_count,
            evidence.cited,
            evidence.inferred,
            evidence.observed
        ),
        format!(
            "hygiene: requeue tasks={} pending={} findings={}",
            hygiene.requeue_tasks, hygiene.pending, hygiene.hygiene_findings
        ),
        format!(
            "completeness: known={} absent={} unknown={} n/a={} documented={}/{} ({} bp)",
            completeness.known,
            completeness.absent,
            completeness.unknown,
            completeness.not_applicable,
            completeness.known,
            completeness.denominator,
            completeness.documented_basis_points
        ),
        format!(
            "probes: runs={} finished={}",
            report.probes.runs, report.probes.finished
        ),
    ]
}

fn breakdown(counts: &BTreeMap<String, usize>) -> String {
    if counts.is_empty() {
        return "(none)".to_owned();
    }
    counts
        .iter()
        .map(|(key, count)| format!("{key}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Prerecorded schema draft derived from the claim's self-contained spans.
fn schema_draft(claim: &ClaimPayload) -> Result<DraftFragment, DemoError> {
    let spans = &claim.source_spans;
    let declaration = spans.declaration_span.clone().ok_or_else(|| {
        DemoError::Invariant(format!(
            "schema claim {} carries no declaration span",
            claim.task_id
        ))
    })?;
    let source_kind = claim.source_kind.ok_or_else(|| {
        DemoError::Invariant(format!(
            "schema claim {} carries no draft source kind",
            claim.task_id
        ))
    })?;
    let mut properties = BTreeMap::new();
    for (wire_name, span) in &spans.property_spans {
        let metadata = spans.property_metadata.get(wire_name);
        let schema_type = metadata.map_or(SchemaType::String, |meta| meta.schema_type);
        let items = metadata
            .filter(|meta| meta.schema_type == SchemaType::Array)
            .and_then(|meta| meta.item_type)
            .map(|item_type| {
                Box::new(PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    schema_type: item_type,
                    format: None,
                    schema_ref: None,
                    required: true,
                    nullable: false,
                    citation: span.clone(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })
            });
        properties.insert(
            wire_name.clone(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                schema_type,
                format: None,
                schema_ref: None,
                required: metadata.is_some_and(|meta| meta.required),
                nullable: metadata.and_then(|meta| meta.nullable).unwrap_or(false),
                citation: span.clone(),
                description: None,
                properties: BTreeMap::new(),
                items,
            },
        );
    }
    let values = spans
        .enum_values
        .iter()
        .map(|member| crate::core::fragment::Cited {
            value: member.value.clone(),
            citation: member.citation.clone(),
        })
        .collect();
    let constraints = crate::core::fragment::Constraints {
        values,
        ..Default::default()
    };
    let schema_type = match spans.enum_values.first().map(|member| &member.value) {
        None => SchemaType::Object,
        Some(EnumValue::Text(_)) => SchemaType::String,
        Some(EnumValue::Number(_)) => SchemaType::Number,
    };
    Ok(DraftFragment::Schema(SchemaFragment {
        constraints,
        schema_type,
        task_id: claim.task_id.clone(),
        name: claim.target_key.clone(),
        source_kind,
        citation: declaration,
        description: None,
        properties,
    }))
}

/// Which prerecorded route draft to build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteFlavor {
    /// A draft whose citations all verify.
    Valid,
    /// The operation citation's snippet no longer matches the source.
    WrongOperationSnippet,
    /// The `201` status code cites a span with no `201` anchor.
    WrongResponseAnchor,
}

/// Prerecorded route draft for one claimed route task.
fn route_draft(
    repo: &Path,
    claim: &ClaimPayload,
    flavor: RouteFlavor,
) -> Result<DraftFragment, DemoError> {
    let (method, path) = claim
        .target_key
        .split_once(' ')
        .ok_or_else(|| DemoError::Invariant(format!("bad route key {}", claim.target_key)))?;
    let method = match method {
        "GET" => Method::Get,
        "POST" => Method::Post,
        other => {
            return Err(DemoError::Invariant(format!(
                "fixture gained an unexpected route method {other}"
            )));
        }
    };
    let route_span = claim
        .source_spans
        .route_span
        .clone()
        .ok_or_else(|| DemoError::Invariant("route claim without a route span".to_owned()))?;
    let handler_span = claim
        .source_spans
        .handler_span
        .clone()
        .unwrap_or_else(|| route_span.clone());
    let file = route_span.file.clone();

    let mut parameters = Vec::new();
    for name in path_parameter_names(path) {
        parameters.push(ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name,
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: handler_span.clone(),
            description: None,
        });
    }

    let (request_body, responses) = match (method, path) {
        (Method::Post, "/users") => {
            let created = line_citation(repo, &file, "StatusCode::CREATED")?;
            (
                Some(RequestBodyDraft {
                    content_type: "application/json".to_owned(),
                    required: false,
                    schema_ref: Some("CreateUser".to_owned()),
                    properties: BTreeMap::new(),
                    citation: handler_span.clone(),
                    description: None,
                }),
                BTreeMap::from([(
                    "201".to_owned(),
                    response(
                        Some("User".to_owned()),
                        if flavor == RouteFlavor::WrongResponseAnchor {
                            handler_span.clone()
                        } else {
                            created
                        },
                        None,
                    ),
                )]),
            )
        }
        (Method::Get, "/users/{id}") => (
            None,
            BTreeMap::from([
                (
                    "200".to_owned(),
                    response(
                        Some("User".to_owned()),
                        line_citation(repo, &file, "Ok(Json(User {")?,
                        None,
                    ),
                ),
                (
                    "404".to_owned(),
                    response(
                        None,
                        line_citation(repo, &file, "StatusCode::NOT_FOUND")?,
                        None,
                    ),
                ),
            ]),
        ),
        (method, path) => {
            return Err(DemoError::Invariant(format!(
                "fixture gained an unexpected route {} {path}",
                method.as_str()
            )));
        }
    };

    let operation_citation = if flavor == RouteFlavor::WrongOperationSnippet {
        let mut citation = route_span.clone();
        citation.snippet = citation.snippet.replace("get(get_user)", "get(get_users)");
        if citation.snippet == route_span.snippet {
            return Err(DemoError::Invariant(
                "fixture route line no longer contains `get(get_user)`".to_owned(),
            ));
        }
        citation
    } else {
        route_span
    };

    Ok(DraftFragment::Route(Box::new(RouteFragment {
        task_id: claim.task_id.clone(),
        method,
        operation_id: None,
        path: path.to_owned(),
        transport: claim.transport.unwrap_or(Transport::Http),
        operation_citation,
        handler_citation: handler_span,
        summary: None,
        description: None,
        security: None,
        parameters,
        request_body,
        responses,
    })))
}

fn response(
    schema_ref: Option<String>,
    citation: Citation,
    description: Option<String>,
) -> ResponseDraft {
    ResponseDraft {
        items: None,
        content_type: schema_ref.as_ref().map(|_| "application/json".to_owned()),
        schema_ref,
        properties: BTreeMap::new(),
        headers: BTreeMap::new(),
        citation,
        description,
    }
}

/// Template variable names in a route path (`{id}`, `:id`, `<id>`).
fn path_parameter_names(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    for segment in path.split('/') {
        let name = if let Some(inner) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
        {
            Some(inner.split(':').next().unwrap_or(inner).to_owned())
        } else if let Some(rest) = segment.strip_prefix(':') {
            Some(rest.split('(').next().unwrap_or(rest).to_owned())
        } else {
            segment
                .strip_prefix('<')
                .and_then(|s| s.strip_suffix('>'))
                .and_then(|inner| inner.split_once(':'))
                .map(|(_, name)| name.to_owned())
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            names.push(name);
        }
    }
    names
}

/// Citation to the exactly one line of `file` containing `needle`.
fn line_citation(repo: &Path, file: &str, needle: &str) -> Result<Citation, DemoError> {
    let source = fs::read_to_string(repo.join(file))?;
    let matches: Vec<(u32, &str)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line))
        .collect();
    if matches.len() != 1 {
        return Err(DemoError::Invariant(format!(
            "expected exactly one line containing {needle:?} in {file}, found {}",
            matches.len()
        )));
    }
    let (line, text) = matches[0];
    Ok(Citation {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet: text.trim_end().to_owned(),
    })
}

/// A loopback HTTP fixture server answering a canned JSON body for
/// `GET /users/<id>` (and `404` for every other method or path).
///
/// Bound to an ephemeral port on `127.0.0.1`; the port never reaches the demo
/// narration, so output stays deterministic.
struct FixtureServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    requests: Arc<AtomicU64>,
    rejected: Arc<AtomicU64>,
}

impl FixtureServer {
    fn start() -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicU64::new(0));
        let rejected = Arc::new(AtomicU64::new(0));
        let handle = thread::spawn({
            let stop = Arc::clone(&stop);
            let requests = Arc::clone(&requests);
            let rejected = Arc::clone(&rejected);
            move || serve(listener, &stop, &requests, &rejected)
        });
        Ok(Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
            requests,
            rejected,
        })
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(listener: TcpListener, stop: &AtomicBool, requests: &AtomicU64, rejected: &AtomicU64) {
    const USER_BODY: &str = r#"{"id":7,"name":"ada","email":"ada@example.com"}"#;
    const NOT_FOUND_BODY: &str = r#"{"error":"not found"}"#;
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                // An accepted socket inherits the listener's mode on macOS.
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                let mut request = [0u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                requests.fetch_add(1, Ordering::Relaxed);
                // Only `GET /users/<id>` is the fixture API: anything else is
                // a 404, so a probe that never reaches the intended route
                // cannot look confirmed.
                let head = String::from_utf8_lossy(&request[..read]);
                let request_line = head.lines().next().unwrap_or("");
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("").split('?').next().unwrap_or("");
                let accepted = method == "GET"
                    && path
                        .strip_prefix("/users/")
                        .is_some_and(|id| !id.is_empty() && !id.contains('/'));
                let (status, body) = if accepted {
                    ("200 OK", USER_BODY)
                } else {
                    rejected.fetch_add(1, Ordering::Relaxed);
                    ("404 Not Found", NOT_FOUND_BODY)
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_parameter_names_reads_every_template_spelling() {
        assert_eq!(path_parameter_names("/users/{id}"), ["id"]);
        assert_eq!(path_parameter_names("/users/:id"), ["id"]);
        assert_eq!(path_parameter_names("/a/{x}/b/<int:y>"), ["x", "y"]);
        assert!(path_parameter_names("/users").is_empty());
    }

    #[test]
    fn restore_file_guard_puts_the_original_contents_back() {
        let dir = std::env::temp_dir().join(format!(
            "nasca-restore-guard-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        let path = dir.join("models.rs");
        fs::write(&path, "pub email: String,\n").expect("write original");
        {
            let _guard = RestoreFile {
                path: path.clone(),
                contents: "pub email: String,\n".to_owned(),
                restored: false,
            };
            fs::write(&path, "pub email: u32,\n").expect("edit source");
        }
        assert_eq!(
            fs::read_to_string(&path).expect("read restored"),
            "pub email: String,\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_is_deterministic_and_leaves_no_workspace_behind() {
        let first = run(DemoOptions::default()).expect("demo run");
        let second = run(DemoOptions::default()).expect("demo run");
        assert_eq!(first, second);
        assert_eq!(first.render_human(), second.render_human());
        assert!(first.workspace.is_none());
    }
}
