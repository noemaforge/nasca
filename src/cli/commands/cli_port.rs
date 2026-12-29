//! Handlers for `nasca port brief --profile cli` and `nasca changes --profile cli-port`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::args::{ChangesArgs, PortBriefArgs, PortCompareCliArgs};
use super::error::CliError;
use super::handlers::write_stdout;
use crate::cli_adapters::{CliEvidenceKind, CliEvidenceRecord};
use crate::cli_brief::{CliBriefManifest, CliBriefOptions};
use crate::cli_probe::{
    CliCompareReport, CliProbeMismatch, compare_cli_binaries, evidence_label, load_cli_probe_plan,
    parse_evidence_label, reconcile_cli_evidence,
};
use crate::core::cli_contract::{
    CliContractDoc, CliDocPortEvidence, CliFingerprintDelta, PortFailureClass, PortFlags,
    cli_contract_fingerprint, cli_doc_port_gate_from_docs, cli_doc_uncovered,
    cli_fingerprint_sha256, diff_cli_contract_fingerprints, scope_cli_contract_fingerprint,
};
use crate::core::evidence::Evidence;

/// Default output directory for `nasca port brief --profile cli`.
pub(super) const DEFAULT_CLI_BRIEFS_OUT: &str = "cli-port-briefs";

/// Serializable report emitted by `nasca changes --profile cli-port`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CliPortGateReport {
    pub profile: String,
    pub passed: bool,
    pub exit_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<PortFailureClass>,
    pub from_contract: String,
    pub to_contract: String,
    pub from_fingerprint_version: u64,
    pub to_fingerprint_version: u64,
    pub from_fingerprint_sha256: String,
    pub to_fingerprint_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scoped_command_count: Option<usize>,
    pub deltas: Vec<CliFingerprintDelta>,
    pub evidence_present: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncovered_evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_evidence: Vec<String>,
}

impl CliPortGateReport {
    pub(super) fn render_human(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let mut out = format!(
            "CLI port gate: {status} (exit {})\n\
             from: {} (v{}, sha256:{})\n\
             to:   {} (v{}, sha256:{})\n",
            self.exit_code,
            self.from_contract,
            self.from_fingerprint_version,
            self.from_fingerprint_sha256,
            self.to_contract,
            self.to_fingerprint_version,
            self.to_fingerprint_sha256,
        );
        if let Some(failure) = self.failure_class {
            out.push_str(&format!("failure_class: {failure:?}\n"));
        }
        if let Some(count) = self.scoped_command_count {
            out.push_str(&format!("scope: {count} command(s) from brief manifest\n"));
        }
        out.push_str(&format!("deltas: {}\n", self.deltas.len()));
        for delta in &self.deltas {
            out.push_str(&format!("  - {:?}: {:?}\n", delta.class, delta.target));
        }
        if !self.evidence_present {
            out.push_str("evidence: missing\n");
        } else {
            out.push_str(&format!(
                "evidence: present (uncovered: {}, stale: {})\n",
                self.uncovered_evidence.len(),
                self.stale_evidence.len()
            ));
            for item in &self.uncovered_evidence {
                out.push_str(&format!("  - uncovered: {item}\n"));
            }
            for item in &self.stale_evidence {
                out.push_str(&format!("  - stale: {item}\n"));
            }
        }
        out
    }
}

/// Discovery sidecar shape accepted alongside [`CliDocPortEvidence`].
#[derive(Debug, Deserialize)]
struct DiscoverCliEvidenceSidecar {
    #[serde(default)]
    cli_fingerprint_sha256: Option<String>,
    evidence: Vec<CliEvidenceRecord>,
}

/// Execute `nasca port brief --profile cli`.
pub(super) fn run_port_brief_cli(
    repo: &Path,
    args: &PortBriefArgs,
) -> Result<crate::cli_brief::CliBriefResult, CliError> {
    if !args.operations.is_empty() || args.probe_steps || args.sign_key.is_some() {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--operation, --probe-steps, and --sign-key are only supported with --profile http",
            2,
        ));
    }
    let Some(contract_arg) = &args.contract else {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--contract <PATH> is required with --profile cli",
            2,
        ));
    };
    let contract = resolve_path(repo, contract_arg);
    let source = args.source.as_deref().map(|p| resolve_path(repo, p));
    let out = match &args.out {
        Some(path) => resolve_path(repo, path),
        None => resolve_path(repo, Path::new(DEFAULT_CLI_BRIEFS_OUT)),
    };
    let options = CliBriefOptions {
        contract,
        source,
        commands: args.commands.clone(),
        out,
    };
    crate::cli_brief::run(&options)
        .map_err(|err| CliError::with_exit_code(err.code(), err.to_string(), 2))
}

/// Print human summary for `nasca port brief --profile cli`.
pub(super) fn print_port_brief_cli_human(
    result: &crate::cli_brief::CliBriefResult,
) -> Result<(), CliError> {
    write_stdout(&format!(
        "wrote {} files for {} command(s) to {}\nfingerprint: {}\nexcerpts: {} loaded, {} unavailable\n",
        result.files,
        result.manifest.command_paths.len(),
        result.out_dir.display(),
        result.manifest.fingerprint_sha256,
        result.excerpts_loaded,
        result.excerpts_degraded,
    ))
}

/// Execute `nasca changes --profile cli-port`.
pub(super) fn run_changes_cli_port(
    repo: &Path,
    args: &ChangesArgs,
) -> Result<CliPortGateReport, CliError> {
    if args.from.is_some()
        || args.to.is_some()
        || args.spec.is_some()
        || args.spec_a.is_some()
        || args.spec_b.is_some()
        || args.evidence_a.is_some()
        || args.evidence_b.is_some()
        || args.vimanam.is_some()
        || args.port_source.is_some()
        || args.sarif.is_some()
    {
        return Err(CliError::with_exit_code(
            "usage_error",
            "HTTP flags (--from, --to, --spec, --spec-a, --spec-b, --evidence-a, --evidence-b, --vimanam, --port-source, --sarif) cannot be used with --profile cli-port",
            2,
        ));
    }
    let (Some(from_arg), Some(to_arg)) = (&args.from_contract, &args.to_contract) else {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--from-contract <PATH> and --to-contract <PATH> are required with --profile cli-port",
            2,
        ));
    };

    let from_path = resolve_path(repo, from_arg);
    let to_path = resolve_path(repo, to_arg);
    let from_doc = load_contract(&from_path)?;
    let to_doc = load_contract(&to_path)?;

    let scope: Option<Vec<Vec<String>>> = match &args.briefs {
        Some(dir) => {
            let resolved = resolve_path(repo, dir);
            let manifest = CliBriefManifest::read(&resolved)
                .map_err(|err| CliError::with_exit_code(err.code(), err.to_string(), 2))?;
            Some(manifest.command_paths)
        }
        None => None,
    };
    let scope_slice = scope.as_deref();

    let from_evidence_status = match &args.from_evidence {
        Some(path) => {
            let resolved = resolve_path(repo, path);
            load_evidence_status(&resolved, &from_doc, scope_slice)?
        }
        None => EvidenceLoad::NotProvided,
    };
    let to_evidence_status = match &args.to_evidence {
        Some(path) => {
            let resolved = resolve_path(repo, path);
            load_evidence_status(&resolved, &to_doc, scope_slice)?
        }
        None => EvidenceLoad::NotProvided,
    };

    let combined_evidence: Option<CliDocPortEvidence> =
        match (from_evidence_status, to_evidence_status) {
            (EvidenceLoad::Missing, _)
            | (_, EvidenceLoad::Missing)
            | (_, EvidenceLoad::NotProvided) => None,
            (EvidenceLoad::Present(from_ev), EvidenceLoad::Present(mut to_ev)) => {
                for item in &from_ev.stale {
                    let tagged = format!("from:{item}");
                    if !to_ev.stale.contains(&tagged) {
                        to_ev.stale.push(tagged);
                    }
                }
                for item in cli_doc_uncovered(&from_ev) {
                    let tagged = format!("from:{item}");
                    if !to_ev.required.contains(&tagged) {
                        to_ev.required.push(tagged);
                    }
                }
                Some(to_ev)
            }
            (EvidenceLoad::NotProvided, EvidenceLoad::Present(to_ev)) => Some(to_ev),
        };

    let flags = PortFlags {
        allow_added: args.allow_added,
        allow_missing: args.allow_missing,
        skip_evidence: args.skip_evidence,
        accept_skew: args.accept_fingerprint_skew,
    };

    let from_fp_full = cli_contract_fingerprint(&from_doc);
    let to_fp_full = cli_contract_fingerprint(&to_doc);
    let from_fp = scope_cli_contract_fingerprint(scope_slice, &from_fp_full);
    let to_fp = scope_cli_contract_fingerprint(scope_slice, &to_fp_full);
    let deltas = diff_cli_contract_fingerprints(&from_fp, &to_fp);

    let decision = cli_doc_port_gate_from_docs(
        flags,
        scope_slice,
        &from_doc,
        &to_doc,
        combined_evidence.as_ref(),
    );
    let uncovered_evidence = combined_evidence
        .as_ref()
        .map_or_else(Vec::new, cli_doc_uncovered);
    let stale_evidence = combined_evidence
        .as_ref()
        .map_or_else(Vec::new, |ev| ev.stale.clone());

    Ok(CliPortGateReport {
        profile: "cli-port".to_owned(),
        passed: decision.passed,
        exit_code: decision.exit_code,
        failure_class: decision.failure_class,
        from_contract: from_doc.name,
        to_contract: to_doc.name,
        from_fingerprint_version: from_fp.version,
        to_fingerprint_version: to_fp.version,
        from_fingerprint_sha256: cli_fingerprint_sha256(&from_fp),
        to_fingerprint_sha256: cli_fingerprint_sha256(&to_fp),
        scoped_command_count: scope.as_ref().map(Vec::len),
        deltas,
        evidence_present: combined_evidence.is_some(),
        uncovered_evidence,
        stale_evidence,
    })
}

enum EvidenceLoad {
    NotProvided,
    Missing,
    Present(CliDocPortEvidence),
}

fn load_contract(path: &Path) -> Result<CliContractDoc, CliError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        CliError::with_exit_code(
            "invalid_contract",
            format!("failed to read CLI contract {}: {err}", path.display()),
            2,
        )
    })?;
    let doc: CliContractDoc = serde_json::from_str(&raw).map_err(|err| {
        CliError::with_exit_code(
            "invalid_contract",
            format!("invalid CLI contract {}: {err}", path.display()),
            2,
        )
    })?;
    doc.validate().map_err(|reason| {
        CliError::with_exit_code(
            "invalid_contract",
            format!("invalid CLI contract {}: {reason}", path.display()),
            2,
        )
    })?;
    Ok(doc)
}

fn load_evidence_status(
    path: &Path,
    doc: &CliContractDoc,
    scope: Option<&[Vec<String>]>,
) -> Result<EvidenceLoad, CliError> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(EvidenceLoad::Missing),
        Err(err) => {
            return Err(CliError::with_exit_code(
                "io_error",
                format!("failed to read evidence {}: {err}", path.display()),
                2,
            ));
        }
    };
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
        CliError::with_exit_code(
            "invalid_evidence",
            format!("invalid evidence JSON {}: {err}", path.display()),
            2,
        )
    })?;

    if value.is_array() {
        let entries: Vec<CliEvidenceFileEntry> = serde_json::from_value(value).map_err(|err| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!("invalid CLI evidence array {}: {err}", path.display()),
                2,
            )
        })?;
        return Ok(EvidenceLoad::Present(grade_entries_to_port_evidence(
            &entries, doc, scope, path,
        )?));
    }

    if let Some(items) = value.get("evidence").and_then(serde_json::Value::as_array) {
        if is_grade_evidence_object(&value, items) {
            let file: CliEvidenceFile = serde_json::from_value(value).map_err(|err| {
                CliError::with_exit_code(
                    "invalid_evidence",
                    format!("invalid CLI evidence file {}: {err}", path.display()),
                    2,
                )
            })?;
            Ok(EvidenceLoad::Present(grade_entries_to_port_evidence(
                &file.evidence,
                doc,
                scope,
                path,
            )?))
        } else {
            let sidecar: DiscoverCliEvidenceSidecar =
                serde_json::from_value(value).map_err(|err| {
                    CliError::with_exit_code(
                        "invalid_evidence",
                        format!("invalid CLI evidence sidecar {}: {err}", path.display()),
                        2,
                    )
                })?;
            Ok(EvidenceLoad::Present(sidecar_to_port_evidence(
                &sidecar, doc, scope,
            )))
        }
    } else {
        let ev: CliDocPortEvidence = serde_json::from_value(value).map_err(|err| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!("invalid CLI port evidence {}: {err}", path.display()),
                2,
            )
        })?;
        Ok(EvidenceLoad::Present(ev))
    }
}

fn is_grade_evidence_object(value: &serde_json::Value, items: &[serde_json::Value]) -> bool {
    match items.first() {
        Some(first) => first.get("grade").is_some() && first.get("kind").is_none(),
        None => value.get("cli_fingerprint_sha256").is_none(),
    }
}

fn grade_entries_to_port_evidence(
    entries: &[CliEvidenceFileEntry],
    doc: &CliContractDoc,
    scope: Option<&[Vec<String>]>,
    path: &Path,
) -> Result<CliDocPortEvidence, CliError> {
    let mut required = BTreeSet::new();
    for cmd in &doc.commands {
        if let Some(paths) = scope
            && !paths.contains(&cmd.path)
        {
            continue;
        }
        required.insert(format!("command:{}", cmd.path.join(" ")));
    }

    let mut covered = BTreeSet::new();
    for entry in entries {
        let grade = parse_evidence_label(&entry.grade).ok_or_else(|| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!(
                    "invalid evidence grade {:?} for command {:?} in {}",
                    entry.grade,
                    entry.command_path,
                    path.display()
                ),
                2,
            )
        })?;
        if let Some(paths) = scope
            && !paths.contains(&entry.command_path)
        {
            continue;
        }
        if !matches!(grade, Evidence::Inferred) {
            covered.insert(format!("command:{}", entry.command_path.join(" ")));
        }
    }

    Ok(CliDocPortEvidence {
        required: required.into_iter().collect(),
        covered: covered.into_iter().collect(),
        stale: Vec::new(),
    })
}

fn sidecar_to_port_evidence(
    sidecar: &DiscoverCliEvidenceSidecar,
    doc: &CliContractDoc,
    scope: Option<&[Vec<String>]>,
) -> CliDocPortEvidence {
    let mut required = BTreeSet::new();
    for cmd in &doc.commands {
        if let Some(paths) = scope
            && !paths.contains(&cmd.path)
        {
            continue;
        }
        let cmd_label = cmd.path.join(" ");
        required.insert(format!("command:{cmd_label}"));
        for flag in &cmd.flags {
            required.insert(format!("flag:{cmd_label}:{}", flag.canonical_id()));
        }
        for pos in &cmd.positionals {
            required.insert(format!("positional:{cmd_label}:{}", pos.name));
        }
        for ec in &cmd.exit_codes {
            required.insert(format!("exit_code:{cmd_label}:{}", ec.code));
        }
    }

    let mut covered = BTreeSet::new();
    let mut stale = Vec::new();
    for record in &sidecar.evidence {
        if let Some(paths) = scope
            && !paths.contains(&record.command_path)
        {
            continue;
        }
        let cmd_label = record.command_path.join(" ");
        let key = match record.kind {
            CliEvidenceKind::Command => format!("command:{cmd_label}"),
            CliEvidenceKind::Flag => format!("flag:{cmd_label}:{}", record.subject),
            CliEvidenceKind::Positional => format!("positional:{cmd_label}:{}", record.subject),
            CliEvidenceKind::ExitCode => format!("exit_code:{cmd_label}:{}", record.subject),
            CliEvidenceKind::EnvVar => format!("env_var:{cmd_label}:{}", record.subject),
        };
        if record.citation.snippet.trim().is_empty() || record.citation.start_line == 0 {
            stale.push(key);
        } else {
            covered.insert(key);
        }
    }

    if let Some(expected_sha) = &sidecar.cli_fingerprint_sha256 {
        let actual_sha = cli_fingerprint_sha256(&cli_contract_fingerprint(doc));
        if expected_sha != &actual_sha {
            stale.push(format!(
                "cli_fingerprint_sha256_mismatch:{expected_sha}:{actual_sha}"
            ));
        }
    }

    CliDocPortEvidence {
        required: required.into_iter().collect(),
        covered: covered.into_iter().collect(),
        stale,
    }
}

fn resolve_path(repo: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    }
}

/// Schema version for persisted CLI probe evidence grade files.
const CLI_PROBE_EVIDENCE_SCHEMA_VERSION: &str = "1.0";

/// One entry in a persisted CLI probe evidence grade file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CliEvidenceFileEntry {
    pub command_path: Vec<String>,
    pub grade: String,
}

/// Persisted JSON file mapping CLI command paths to monotone evidence grades.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CliEvidenceFile {
    pub schema_version: String,
    pub evidence: Vec<CliEvidenceFileEntry>,
}

/// Serializable summary of one command's evidence reconciliation update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CliEvidenceUpdateOutput {
    pub command_path: Vec<String>,
    pub confirmed: bool,
    pub steps_total: usize,
    pub steps_passed: usize,
    pub steps_failed: usize,
    pub previous: String,
    pub next: String,
}

/// Reconciliation section emitted when `nasca port compare-cli --evidence` is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CliReconciliationOutput {
    pub confirmed_commands: usize,
    pub mismatched_commands: usize,
    pub updates: Vec<CliEvidenceUpdateOutput>,
    pub mismatches: Vec<CliProbeMismatch>,
    pub evidence: Vec<CliEvidenceFileEntry>,
}

/// Combined output emitted by `nasca port compare-cli`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CliCompareCliOutput {
    pub report: CliCompareReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation: Option<CliReconciliationOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_path: Option<PathBuf>,
}

/// Execute `nasca port compare-cli`.
pub(super) fn run_compare_cli(
    repo: &Path,
    args: &PortCompareCliArgs,
) -> Result<CliCompareCliOutput, CliError> {
    let plan_path = resolve_path(repo, &args.plan);
    let orig_bin = resolve_executable_arg(repo, &args.original);
    let port_bin = resolve_executable_arg(repo, &args.ported);
    let work_dir = args.work_dir.as_deref().map(|p| resolve_path(repo, p));

    let plan = load_cli_probe_plan(&plan_path)
        .map_err(|err| CliError::with_exit_code(err.code(), err.to_string(), 2))?;
    let existing_evidence = match &args.evidence {
        Some(path) => Some(load_evidence_grades(&resolve_path(repo, path))?),
        None => None,
    };

    let report = compare_cli_binaries(&orig_bin, &port_bin, &plan, work_dir.as_deref())
        .map_err(|err| CliError::new(err.code(), err.to_string()))?;

    let (reconciliation, updated_file) = match existing_evidence {
        Some(existing) => {
            let rec = reconcile_cli_evidence(&existing, &report);
            let entries: Vec<CliEvidenceFileEntry> = rec
                .evidence
                .iter()
                .map(|(command_path, grade)| CliEvidenceFileEntry {
                    command_path: command_path.clone(),
                    grade: evidence_label(*grade),
                })
                .collect();
            let updates = rec
                .updates
                .into_iter()
                .map(|u| CliEvidenceUpdateOutput {
                    command_path: u.command_path,
                    confirmed: u.confirmed,
                    steps_total: u.steps_total,
                    steps_passed: u.steps_passed,
                    steps_failed: u.steps_failed,
                    previous: evidence_label(u.previous),
                    next: evidence_label(u.next),
                })
                .collect();
            let file = CliEvidenceFile {
                schema_version: CLI_PROBE_EVIDENCE_SCHEMA_VERSION.to_owned(),
                evidence: entries.clone(),
            };
            (
                Some(CliReconciliationOutput {
                    confirmed_commands: rec.confirmed_commands,
                    mismatched_commands: rec.mismatched_commands,
                    updates,
                    mismatches: rec.mismatches,
                    evidence: entries,
                }),
                Some(file),
            )
        }
        None => (None, None),
    };

    let out_path = match &args.out {
        Some(path) => {
            let resolved = resolve_path(repo, path);
            if let Some(evidence_file) = &updated_file {
                atomic_write_json(&resolved, evidence_file)?;
            } else {
                atomic_write_json(&resolved, &report)?;
            }
            Some(resolved)
        }
        None => None,
    };

    Ok(CliCompareCliOutput {
        report,
        reconciliation,
        out_path,
    })
}

/// Print human summary for `nasca port compare-cli`.
pub(super) fn print_compare_cli_human(output: &CliCompareCliOutput) -> Result<(), CliError> {
    let status = if output.report.all_passed {
        "PASS"
    } else {
        "FAIL"
    };
    let mut text = format!(
        "CLI differential probe: {status} ({}/{} steps passed, {} failed)\n\
         original: {}\n\
         ported:   {}\n",
        output.report.passed_steps,
        output.report.total_steps,
        output.report.failed_steps,
        output.report.orig_bin.display(),
        output.report.port_bin.display(),
    );
    for step in &output.report.steps {
        let label = if step.passed { "PASS" } else { "FAIL" };
        let cmd = if step.command_path.is_empty() {
            "<root>".to_owned()
        } else {
            step.command_path.join(" ")
        };
        text.push_str(&format!("  [{label}] {} ({cmd})\n", step.id));
        for reason in &step.failure_reasons {
            text.push_str(&format!("    - {reason}\n"));
        }
    }
    if let Some(rec) = &output.reconciliation {
        text.push_str(&format!(
            "evidence: {} confirmed, {} mismatched\n",
            rec.confirmed_commands, rec.mismatched_commands
        ));
        for u in &rec.updates {
            let cmd = if u.command_path.is_empty() {
                "<root>".to_owned()
            } else {
                u.command_path.join(" ")
            };
            text.push_str(&format!("  - {cmd}: {} -> {}\n", u.previous, u.next));
        }
        for m in &rec.mismatches {
            text.push_str(&format!("  - requeue {}: {:?}\n", m.step_id, m.kinds));
        }
    }
    if let Some(path) = &output.out_path {
        text.push_str(&format!("wrote: {}\n", path.display()));
    }
    write_stdout(&text)
}

fn resolve_executable_arg(repo: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let candidate = repo.join(path);
    if path.components().count() > 1 || candidate.exists() {
        candidate
    } else {
        path.to_path_buf()
    }
}

fn load_evidence_grades(path: &Path) -> Result<BTreeMap<Vec<String>, Evidence>, CliError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        CliError::with_exit_code(
            "invalid_evidence",
            format!("failed to read CLI evidence file {}: {err}", path.display()),
            2,
        )
    })?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
        CliError::with_exit_code(
            "invalid_evidence",
            format!("invalid CLI evidence JSON {}: {err}", path.display()),
            2,
        )
    })?;

    if !value.is_array()
        && let Some(items) = value.get("evidence").and_then(serde_json::Value::as_array)
        && !is_grade_evidence_object(&value, items)
    {
        let sidecar: DiscoverCliEvidenceSidecar = serde_json::from_value(value).map_err(|err| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!("invalid CLI evidence sidecar {}: {err}", path.display()),
                2,
            )
        })?;
        return Ok(sidecar_to_evidence_grades(&sidecar));
    }

    let entries: Vec<CliEvidenceFileEntry> = if value.is_array() {
        serde_json::from_value(value).map_err(|err| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!("invalid CLI evidence array {}: {err}", path.display()),
                2,
            )
        })?
    } else {
        let file: CliEvidenceFile = serde_json::from_value(value).map_err(|err| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!("invalid CLI evidence file {}: {err}", path.display()),
                2,
            )
        })?;
        file.evidence
    };

    let mut map = BTreeMap::new();
    for entry in entries {
        let grade = parse_evidence_label(&entry.grade).ok_or_else(|| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!(
                    "invalid evidence grade {:?} for command {:?} in {}",
                    entry.grade,
                    entry.command_path,
                    path.display()
                ),
                2,
            )
        })?;
        map.insert(entry.command_path, grade);
    }
    Ok(map)
}

fn sidecar_to_evidence_grades(
    sidecar: &DiscoverCliEvidenceSidecar,
) -> BTreeMap<Vec<String>, Evidence> {
    let mut has_valid: BTreeSet<Vec<String>> = BTreeSet::new();
    let mut has_invalid: BTreeSet<Vec<String>> = BTreeSet::new();
    let mut all_commands: BTreeSet<Vec<String>> = BTreeSet::new();
    for record in &sidecar.evidence {
        all_commands.insert(record.command_path.clone());
        if record.citation.snippet.trim().is_empty() || record.citation.start_line == 0 {
            has_invalid.insert(record.command_path.clone());
        } else {
            has_valid.insert(record.command_path.clone());
        }
    }
    let mut grades = BTreeMap::new();
    for cmd_path in all_commands {
        let grade = if has_invalid.contains(&cmd_path) || !has_valid.contains(&cmd_path) {
            Evidence::Inferred
        } else {
            Evidence::Cited
        };
        grades.insert(cmd_path, grade);
    }
    grades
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
