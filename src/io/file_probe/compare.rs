//! Differential directory & TOML probe-plan comparison for file-format
//! contracts (issue #223).
//!
//! Probe plan commands are executed strictly via direct argv (`Command::new`)
//! — NEVER via `sh -c` — with `{out_dir}` substituted to isolated temporary
//! directories under `std::env::temp_dir()` (respecting `TMPDIR`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::{FileProbeError, resolve_confined_file};
use crate::core::file_contract::{
    ContentDiff, FileArtifactDoc, FileContractDoc, FileDocPortEvidence, FileViolationKind,
    ModelArtifactStatus, ModelFileViolationKind, PortFailureClass, PortFlags,
    diff_normalized_artifacts, file_contract_fingerprint, file_fingerprint_sha256, file_port_gate,
    model_compare_artifact_status, normalize_artifact, validate_json_schema,
};
use crate::io::sha256::sha256_bytes;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// TOML probe plan running original and ported commands directly into isolated
/// temp directories and comparing their emitted artifacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileComparePlan {
    /// Human-readable plan name.
    pub name: String,
    /// Ordered probe steps.
    pub steps: Vec<FileProbeStep>,
}

/// One differential command step inside a [`FileComparePlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileProbeStep {
    /// Stable step identifier.
    pub id: String,
    /// Direct argv for the original binary (`{out_dir}` is replaced with temp output dir).
    pub original_argv: Vec<String>,
    /// Direct argv for the ported binary (`{out_dir}` is replaced with temp output dir).
    pub ported_argv: Vec<String>,
    /// Optional subset of contract artifact IDs checked for this step (empty = all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<String>,
}

/// Per-artifact differential comparison result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCompareArtifactReport {
    pub id: String,
    pub path_pattern: String,
    pub orig_present: bool,
    pub port_present: bool,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<FileViolationKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content_diffs: Vec<ContentDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// Per-step result when running in `--plan` mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileProbeStepReport {
    pub step_id: String,
    pub passed: bool,
    pub artifacts: Vec<FileCompareArtifactReport>,
}

/// Overall differential comparison report emitted by `compare-files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCompareReport {
    pub contract_name: String,
    pub fingerprint_sha256: String,
    pub mode: String,
    pub passed: bool,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<PortFailureClass>,
    pub total_artifacts: usize,
    pub passed_artifacts: usize,
    pub failed_artifacts: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<FileCompareArtifactReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<FileProbeStepReport>,
}

impl FileCompareReport {
    /// Render a concise human-readable differential report.
    #[must_use]
    pub fn render_human(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let mut out = format!(
            "File differential compare ({}): {status} ({}/{}, exit {})\ncontract: {} (sha256:{})\n",
            self.mode,
            self.passed_artifacts,
            self.total_artifacts,
            self.exit_code,
            self.contract_name,
            self.fingerprint_sha256
        );
        for art in &self.artifacts {
            render_artifact_line(&mut out, art);
        }
        for step in &self.steps {
            let tag = if step.passed { "PASS" } else { "FAIL" };
            out.push_str(&format!("  step [{tag}] {}\n", step.step_id));
            for art in &step.artifacts {
                render_artifact_line(&mut out, art);
            }
        }
        out
    }
}

fn render_artifact_line(out: &mut String, art: &FileCompareArtifactReport) {
    let tag = if art.passed { "PASS" } else { "FAIL" };
    out.push_str(&format!("  [{tag}] {} ({})\n", art.id, art.path_pattern));
    for err in &art.errors {
        out.push_str(&format!("    - error: {err}\n"));
    }
    for diff in &art.content_diffs {
        out.push_str(&format!(
            "    - {:?} {}: {}\n",
            diff.kind, diff.location, diff.detail
        ));
    }
}

/// Load and validate a TOML [`FileComparePlan`].
pub fn load_file_probe_plan(path: &Path) -> Result<FileComparePlan, FileProbeError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        FileProbeError::InvalidPlan(format!("failed to read {}: {err}", path.display()))
    })?;
    let plan: FileComparePlan = toml::from_str(&raw).map_err(|err| {
        FileProbeError::InvalidPlan(format!("failed to parse TOML {}: {err}", path.display()))
    })?;
    if plan.name.trim().is_empty() {
        return Err(FileProbeError::InvalidPlan(
            "plan name must not be empty".to_owned(),
        ));
    }
    if plan.steps.is_empty() {
        return Err(FileProbeError::InvalidPlan(
            "plan must declare at least one [[steps]] entry".to_owned(),
        ));
    }
    for (idx, step) in plan.steps.iter().enumerate() {
        if step.id.trim().is_empty() {
            return Err(FileProbeError::InvalidPlan(format!(
                "steps[{idx}].id must not be empty"
            )));
        }
        if step.original_argv.is_empty() || step.original_argv[0].trim().is_empty() {
            return Err(FileProbeError::InvalidPlan(format!(
                "steps[{idx}].original_argv must be non-empty"
            )));
        }
        if step.ported_argv.is_empty() || step.ported_argv[0].trim().is_empty() {
            return Err(FileProbeError::InvalidPlan(format!(
                "steps[{idx}].ported_argv must be non-empty"
            )));
        }
    }
    Ok(plan)
}

/// Differentially compare artifacts emitted into `orig_dir` and `port_dir`.
pub fn compare_file_dirs(
    contract: &FileContractDoc,
    orig_dir: &Path,
    port_dir: &Path,
    flags: PortFlags,
) -> Result<FileCompareReport, FileProbeError> {
    contract
        .validate()
        .map_err(FileProbeError::InvalidContract)?;
    let mut reports = Vec::with_capacity(contract.artifacts.len());
    let mut all_violations = Vec::new();
    for art in &contract.artifacts {
        let rep = compare_single_artifact(art, orig_dir, port_dir)?;
        all_violations.extend(rep.violations.iter().copied());
        reports.push(rep);
    }

    let fp = file_contract_fingerprint(contract);
    let ev = FileDocPortEvidence {
        required: contract.artifacts.iter().map(|a| a.id.clone()).collect(),
        covered: contract.artifacts.iter().map(|a| a.id.clone()).collect(),
        stale: Vec::new(),
    };
    let decision = file_port_gate(
        PortFlags {
            skip_evidence: true,
            ..flags
        },
        &fp,
        &fp,
        Some(&ev),
        &all_violations,
    );

    let total_artifacts = reports.len();
    let passed_artifacts = reports.iter().filter(|a| a.passed).count();
    Ok(FileCompareReport {
        contract_name: contract.name.clone(),
        fingerprint_sha256: file_fingerprint_sha256(&fp),
        mode: "dir".to_owned(),
        passed: decision.passed,
        exit_code: decision.exit_code,
        failure_class: decision.failure_class,
        total_artifacts,
        passed_artifacts,
        failed_artifacts: total_artifacts - passed_artifacts,
        artifacts: reports,
        steps: Vec::new(),
    })
}

/// Execute a TOML [`FileComparePlan`] using direct argv (never `sh -c`) into
/// isolated temporary directories and compare all emitted artifacts.
pub fn execute_file_probe_plan(
    contract: &FileContractDoc,
    plan: &FileComparePlan,
    plan_dir: &Path,
    flags: PortFlags,
) -> Result<FileCompareReport, FileProbeError> {
    contract
        .validate()
        .map_err(FileProbeError::InvalidContract)?;
    let mut step_reports = Vec::with_capacity(plan.steps.len());
    let mut all_violations = Vec::new();
    let mut total_artifacts = 0usize;
    let mut passed_artifacts = 0usize;

    for step in &plan.steps {
        let orig_tmp = IsolatedDir::new("orig")?;
        let port_tmp = IsolatedDir::new("port")?;
        run_direct_argv(
            &step.original_argv,
            orig_tmp.path(),
            plan_dir,
            &step.id,
            "original",
        )?;
        run_direct_argv(
            &step.ported_argv,
            port_tmp.path(),
            plan_dir,
            &step.id,
            "ported",
        )?;

        let selected: Vec<&FileArtifactDoc> = if step.artifacts.is_empty() {
            contract.artifacts.iter().collect()
        } else {
            let mut list = Vec::new();
            for id in &step.artifacts {
                let art = contract.find_artifact(id).ok_or_else(|| {
                    FileProbeError::InvalidPlan(format!(
                        "step {:?} references unknown artifact id {:?}",
                        step.id, id
                    ))
                })?;
                list.push(art);
            }
            list
        };

        let mut art_reports = Vec::with_capacity(selected.len());
        for art in selected {
            let rep = compare_single_artifact(art, orig_tmp.path(), port_tmp.path())?;
            all_violations.extend(rep.violations.iter().copied());
            total_artifacts += 1;
            if rep.passed {
                passed_artifacts += 1;
            }
            art_reports.push(rep);
        }
        let step_passed = art_reports.iter().all(|a| a.passed);
        step_reports.push(FileProbeStepReport {
            step_id: step.id.clone(),
            passed: step_passed,
            artifacts: art_reports,
        });
    }

    let fp = file_contract_fingerprint(contract);
    let ev = FileDocPortEvidence {
        required: contract.artifacts.iter().map(|a| a.id.clone()).collect(),
        covered: contract.artifacts.iter().map(|a| a.id.clone()).collect(),
        stale: Vec::new(),
    };
    let decision = file_port_gate(
        PortFlags {
            skip_evidence: true,
            ..flags
        },
        &fp,
        &fp,
        Some(&ev),
        &all_violations,
    );

    Ok(FileCompareReport {
        contract_name: contract.name.clone(),
        fingerprint_sha256: file_fingerprint_sha256(&fp),
        mode: "plan".to_owned(),
        passed: decision.passed,
        exit_code: decision.exit_code,
        failure_class: decision.failure_class,
        total_artifacts,
        passed_artifacts,
        failed_artifacts: total_artifacts - passed_artifacts,
        artifacts: Vec::new(),
        steps: step_reports,
    })
}

fn run_direct_argv(
    argv: &[String],
    out_dir: &Path,
    cwd: &Path,
    step_id: &str,
    side: &str,
) -> Result<(), FileProbeError> {
    let out_str = out_dir.to_string_lossy();
    let substituted: Vec<String> = argv
        .iter()
        .map(|tok| tok.replace("{out_dir}", &out_str))
        .collect();
    let status = Command::new(&substituted[0])
        .args(&substituted[1..])
        .current_dir(cwd)
        .status()
        .map_err(|err| {
            FileProbeError::CommandFailed(format!(
                "step {step_id:?} ({side}) failed to spawn {:?}: {err}",
                substituted[0]
            ))
        })?;
    if !status.success() {
        return Err(FileProbeError::CommandFailed(format!(
            "step {step_id:?} ({side}) exited with status {status}"
        )));
    }
    Ok(())
}

fn compare_single_artifact(
    art: &FileArtifactDoc,
    orig_dir: &Path,
    port_dir: &Path,
) -> Result<FileCompareArtifactReport, FileProbeError> {
    let orig_resolved = resolve_confined_file(orig_dir, &art.path_pattern)?;
    let port_resolved = resolve_confined_file(port_dir, &art.path_pattern)?;

    let mut errors = Vec::new();
    let mut violations = Vec::new();
    let mut content_diffs = Vec::new();

    let (orig_norm, orig_schema_ok) =
        load_and_check(art, orig_resolved.as_deref(), "original", &mut errors)?;
    let (port_norm, port_schema_ok) =
        load_and_check(art, port_resolved.as_deref(), "ported", &mut errors)?;

    let orig_status =
        build_model_status(orig_resolved.is_some(), orig_norm.as_ref(), orig_schema_ok);
    let port_status =
        build_model_status(port_resolved.is_some(), port_norm.as_ref(), port_schema_ok);
    let model_policy = art
        .normalize
        .to_model(crate::core::file_contract::stable_str_id);
    let model_violations = model_compare_artifact_status(&model_policy, &orig_status, &port_status);

    for mv in model_violations {
        let cv = from_model_violation(mv);
        if !violations.contains(&cv) {
            violations.push(cv);
        }
    }

    if let (Some(on), Some(pn)) = (&orig_norm, &port_norm) {
        content_diffs = diff_normalized_artifacts(on, pn, &art.normalize);
        for d in &content_diffs {
            if !violations.contains(&d.kind) {
                violations.push(d.kind);
            }
        }
    }

    let passed = violations.is_empty();
    Ok(FileCompareArtifactReport {
        id: art.id.clone(),
        path_pattern: art.path_pattern.clone(),
        orig_present: orig_resolved.is_some(),
        port_present: port_resolved.is_some(),
        passed,
        orig_sha256: orig_norm.as_ref().map(|n| n.sha256().to_owned()),
        port_sha256: port_norm.as_ref().map(|n| n.sha256().to_owned()),
        violations,
        content_diffs,
        errors,
    })
}

fn load_and_check(
    art: &FileArtifactDoc,
    path: Option<&Path>,
    side: &str,
    errors: &mut Vec<String>,
) -> Result<(Option<crate::core::file_contract::NormalizedArtifact>, bool), FileProbeError> {
    let Some(p) = path else {
        errors.push(format!("{side} missing {:?}", art.path_pattern));
        return Ok((None, true));
    };
    let raw = fs::read(p).map_err(|err| {
        FileProbeError::Io(format!("failed to read {side} {}: {err}", p.display()))
    })?;
    let norm = match normalize_artifact(art.format, &raw, &art.normalize) {
        Ok(n) => n,
        Err(err) => {
            errors.push(format!("{side} parse error: {err}"));
            return Ok((None, true));
        }
    };
    let mut schema_ok = true;
    if let (Some(schema), Some(val)) = (&art.schema, norm.as_json()) {
        let errs = validate_json_schema(schema, val);
        if !errs.is_empty() {
            schema_ok = false;
            for e in errs {
                errors.push(format!(
                    "{side} schema {} [{}]: {}",
                    e.pointer, e.keyword, e.message
                ));
            }
        }
    }
    Ok((Some(norm), schema_ok))
}

fn build_model_status(
    present: bool,
    norm: Option<&crate::core::file_contract::NormalizedArtifact>,
    schema_ok: bool,
) -> ModelArtifactStatus {
    match norm {
        None => ModelArtifactStatus {
            present,
            parse_ok: false,
            schema_ok,
            content_hash: 0,
            cues: None,
        },
        Some(n) => {
            let digest = sha256_bytes(n.sha256().as_bytes());
            let content_hash = u64::from_be_bytes([
                digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6],
                digest[7],
            ]);
            let cues = match n {
                crate::core::file_contract::NormalizedArtifact::Captions { cues, .. } => {
                    Some(cues.iter().map(|c| c.to_model()).collect())
                }
                _ => None,
            };
            ModelArtifactStatus {
                present,
                parse_ok: true,
                schema_ok,
                content_hash,
                cues,
            }
        }
    }
}

const fn from_model_violation(mv: ModelFileViolationKind) -> FileViolationKind {
    match mv {
        ModelFileViolationKind::MissingFile => FileViolationKind::MissingFile,
        ModelFileViolationKind::ExtraFile => FileViolationKind::ExtraFile,
        ModelFileViolationKind::ParseError => FileViolationKind::ParseError,
        ModelFileViolationKind::SchemaViolation => FileViolationKind::SchemaViolation,
        ModelFileViolationKind::ContentDrift => FileViolationKind::ContentDrift,
        ModelFileViolationKind::CueCountMismatch => FileViolationKind::CueCountMismatch,
        ModelFileViolationKind::CueTimestampDrift => FileViolationKind::CueTimestampDrift,
        ModelFileViolationKind::CueTextDrift => FileViolationKind::CueTextDrift,
    }
}

/// RAII temporary directory allocated under `std::env::temp_dir()` (inherits `TMPDIR`).
struct IsolatedDir {
    path: PathBuf,
}

impl IsolatedDir {
    fn new(label: &str) -> Result<Self, FileProbeError> {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nasca-file-probe-{}-{}-{seq}",
            std::process::id(),
            label
        ));
        fs::create_dir_all(&path).map_err(|err| {
            FileProbeError::Io(format!(
                "failed to create isolated temp dir {}: {err}",
                path.display()
            ))
        })?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for IsolatedDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
