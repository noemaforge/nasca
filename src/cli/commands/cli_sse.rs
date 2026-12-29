//! CLI handler for `nasca port compare-sse` (issue #222).

use super::args::PortCompareSseArgs;
use super::error::CliError;
use super::handlers::write_stdout;
use crate::core::evidence::Evidence;
use crate::io::probe_runner::{BaseUrlPolicy, ProbeError, validate_base_url};
use crate::io::sse_probe::{
    SseClientOptions, SseCompareReport, SseProbeError, SseReconcileOutcome, compare_sse_reports,
    execute_sse_plan, load_sse_probe_plan, reconcile_sse_report,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// JSON envelope returned by `nasca port compare-sse --json`.
#[derive(Debug, Clone, Serialize)]
pub struct CompareSseOutput {
    /// Original server base URL.
    pub original: String,
    /// Ported server base URL.
    pub ported: String,
    /// Combined differential comparison report.
    pub report: SseCompareReport,
    /// Per-step evidence reconciliation outcomes (present when `--evidence` is supplied).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reconciled: Vec<CompareSseReconciledEntry>,
    /// Output file path written atomically (present when `--out` is supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_path: Option<String>,
}

/// Serializable reconciliation result for one SSE probe step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareSseReconciledEntry {
    /// Step ID.
    pub step_id: String,
    /// Whether the step passed all validations and diffs.
    pub confirmed: bool,
    /// Previous evidence grade label.
    pub previous: String,
    /// New evidence grade label after monotone `apply_probe`.
    pub next: String,
    /// Whether this step should be requeued for investigation.
    pub requeue: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SseEvidenceFile {
    schema_version: String,
    evidence: Vec<SseEvidenceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SseEvidenceEntry {
    step_id: String,
    grade: String,
}

pub(super) fn run_compare_sse(
    repo: &Path,
    args: &PortCompareSseArgs,
) -> Result<CompareSseOutput, CliError> {
    let resolve = |p: &Path| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            repo.join(p)
        }
    };
    let plan_path = resolve(&args.plan);
    let plan = load_sse_probe_plan(&plan_path).map_err(sse_cli_error)?;
    let options = SseClientOptions {
        policy: BaseUrlPolicy {
            allow_remote: args.allow_remote,
            confirm_remote: args.confirm_remote,
        },
        ..SseClientOptions::default()
    };

    // Fail closed on both base URLs (and validate --evidence) before sending
    // any live request to either server.
    validate_sse_base_url(&args.original, options.policy)?;
    validate_sse_base_url(&args.ported, options.policy)?;
    let loaded_grades = match &args.evidence {
        Some(ev_arg) => Some(load_sse_evidence_grades(&resolve(ev_arg))?),
        None => None,
    };

    let orig_streams = execute_sse_plan(&args.original, &plan, &options).map_err(sse_cli_error)?;
    let port_streams = execute_sse_plan(&args.ported, &plan, &options).map_err(sse_cli_error)?;
    let report = compare_sse_reports(&plan, &orig_streams, &port_streams);

    let mut reconciled = Vec::new();
    let mut updated_evidence: Option<SseEvidenceFile> = None;
    if let Some(grades) = loaded_grades {
        let outcomes: Vec<SseReconcileOutcome> = reconcile_sse_report(&grades, &report);
        let mut next_entries = Vec::with_capacity(outcomes.len());
        for outcome in outcomes {
            next_entries.push(SseEvidenceEntry {
                step_id: outcome.step_id.clone(),
                grade: outcome.next_label.clone(),
            });
            reconciled.push(CompareSseReconciledEntry {
                step_id: outcome.step_id,
                confirmed: outcome.confirmed,
                previous: outcome.previous_label,
                next: outcome.next_label,
                requeue: outcome.requeue,
            });
        }
        updated_evidence = Some(SseEvidenceFile {
            schema_version: "1.0".to_owned(),
            evidence: next_entries,
        });
    }

    let mut out_path = None;
    if let Some(out_arg) = &args.out {
        let target = resolve(out_arg);
        if let Some(ev_file) = &updated_evidence {
            atomic_write_json(&target, ev_file)?;
        } else {
            atomic_write_json(&target, &report)?;
        }
        out_path = Some(target.to_string_lossy().into_owned());
    }

    Ok(CompareSseOutput {
        original: args.original.clone(),
        ported: args.ported.clone(),
        report,
        reconciled,
        out_path,
    })
}

pub(super) fn print_compare_sse_human(output: &CompareSseOutput) -> Result<(), CliError> {
    let mut text = String::new();
    text.push_str(&format!(
        "SSE differential probe: {}/{} step(s) passed ({} failed)\n",
        output.report.passed_steps, output.report.total_steps, output.report.failed_steps
    ));
    for step in &output.report.steps {
        let status = if step.passed { "PASS" } else { "FAIL" };
        text.push_str(&format!("  [{status}] {}\n", step.step_id));
        for v in step
            .orig_violations
            .iter()
            .chain(&step.port_violations)
            .chain(&step.diff_violations)
        {
            text.push_str(&format!("    - {:?} ({}): {}\n", v.kind, v.phase, v.detail));
        }
    }
    if !output.reconciled.is_empty() {
        text.push_str("Evidence reconciliation:\n");
        for item in &output.reconciled {
            let flag = if item.requeue { " [requeue]" } else { "" };
            text.push_str(&format!(
                "  {} : {} -> {}{flag}\n",
                item.step_id, item.previous, item.next
            ));
        }
    }
    if let Some(path) = &output.out_path {
        text.push_str(&format!("wrote {path}\n"));
    }
    write_stdout(&text)
}

fn validate_sse_base_url(raw: &str, policy: BaseUrlPolicy) -> Result<(), CliError> {
    validate_base_url(raw, policy)
        .map(|_| ())
        .map_err(|err| match err {
            ProbeError::RemoteNotAllowed { .. } | ProbeError::RemoteConfirmationRequired { .. } => {
                CliError::with_exit_code("fence_refused", err.to_string(), 1)
            }
            other => CliError::with_exit_code("invalid_url", other.to_string(), 2),
        })
}

fn sse_cli_error(err: SseProbeError) -> CliError {
    match err {
        SseProbeError::InvalidPlan(_) | SseProbeError::ParsePlan(_) => {
            CliError::with_exit_code("invalid_sse_plan", err.to_string(), 2)
        }
        SseProbeError::InvalidUrl(_) => CliError::with_exit_code("invalid_url", err.to_string(), 2),
        SseProbeError::FenceRefused { .. } => {
            CliError::with_exit_code("fence_refused", err.to_string(), 1)
        }
        SseProbeError::Io { .. } => CliError::with_exit_code("io_error", err.to_string(), 1),
        SseProbeError::Http { .. }
        | SseProbeError::Timeout { .. }
        | SseProbeError::ParseFrame { .. } => {
            CliError::with_exit_code("sse_probe_error", err.to_string(), 1)
        }
    }
}

fn load_sse_evidence_grades(path: &Path) -> Result<BTreeMap<String, Evidence>, CliError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        CliError::with_exit_code(
            "io_error",
            format!("failed to read SSE evidence {}: {err}", path.display()),
            1,
        )
    })?;
    let file: SseEvidenceFile = serde_json::from_str(&raw).map_err(|err| {
        CliError::with_exit_code(
            "invalid_evidence",
            format!("invalid SSE evidence file {}: {err}", path.display()),
            2,
        )
    })?;
    let mut map = BTreeMap::new();
    for entry in file.evidence {
        let grade = parse_evidence_label(&entry.grade).ok_or_else(|| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!(
                    "invalid evidence grade {:?} for step {:?} in {}",
                    entry.grade,
                    entry.step_id,
                    path.display()
                ),
                2,
            )
        })?;
        map.insert(entry.step_id, grade);
    }
    Ok(map)
}

fn parse_evidence_label(raw: &str) -> Option<Evidence> {
    let label = raw.trim();
    if label.eq_ignore_ascii_case("inferred") {
        Some(Evidence::Inferred)
    } else if label.eq_ignore_ascii_case("cited") {
        Some(Evidence::Cited)
    } else if label.eq_ignore_ascii_case("static") {
        Some(Evidence::Static)
    } else if let Some(rest) = label.strip_prefix("observed:") {
        rest.parse::<u32>().ok().map(Evidence::Observed)
    } else {
        None
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CliError> {
    let mut rendered = serde_json::to_string_pretty(value)?;
    rendered.push('\n');
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir).map_err(|err| {
            CliError::new(
                "io_error",
                format!("failed to create directory {}: {err}", dir.display()),
            )
        })?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("output.json");
    let tmp_name = format!(".tmp-{}-{file_name}", std::process::id());
    let tmp_path = match parent {
        Some(dir) => dir.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(rendered.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::new(
            "io_error",
            format!("failed to write {}: {err}", path.display()),
        ));
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::new(
            "io_error",
            format!("failed to move {} into place: {err}", path.display()),
        ));
    }
    Ok(())
}
