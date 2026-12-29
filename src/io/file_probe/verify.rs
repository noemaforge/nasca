//! Verify emitted files in a target directory against a `FileContractDoc`'s
//! canonical golden fixtures, schemas, normalization rules, and optional
//! source citations (issue #223).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{FileProbeError, resolve_confined_file};
use crate::core::file_contract::{
    ContentDiff, FileArtifactDoc, FileContractDoc, FileViolationKind, SchemaViolation,
    diff_normalized_artifacts, file_contract_fingerprint, file_fingerprint_sha256,
    normalize_artifact, validate_json_schema,
};
use crate::core::port_gate::{
    PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PortFailureClass, decide_gate,
};
use crate::io::citation_reader::{
    CitationReader, FileAnchorTarget, verify_file_citation_with_reader,
};
use crate::io::pointer::unescape_token;

/// Load and validate a concrete [`FileContractDoc`] from disk.
pub fn load_file_contract(path: &Path) -> Result<FileContractDoc, FileProbeError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        FileProbeError::InvalidContract(format!("failed to read {}: {err}", path.display()))
    })?;
    let doc: FileContractDoc = serde_json::from_str(&raw).map_err(|err| {
        FileProbeError::InvalidContract(format!("failed to parse {}: {err}", path.display()))
    })?;
    doc.validate().map_err(FileProbeError::InvalidContract)?;
    Ok(doc)
}

/// Citation verification outcome for one citation attached to an artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationVerifyResult {
    /// Cited file path.
    pub file: String,
    /// Start line (1-based).
    pub start_line: u32,
    /// End line (1-based, inclusive).
    pub end_line: u32,
    /// Whether the citation passed all rules (1–5).
    pub passed: bool,
    /// Failure explanation when `passed` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Verification report for one declared artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVerifyArtifactReport {
    /// Artifact ID.
    pub id: String,
    /// Declared path pattern.
    pub path_pattern: String,
    /// Whether the target file existed.
    pub present: bool,
    /// Whether parsing & normalization succeeded.
    pub parse_ok: bool,
    /// Whether schema & required-field validation succeeded.
    pub schema_ok: bool,
    /// Whether golden comparison succeeded (true when no golden declared).
    pub golden_ok: bool,
    /// Whether citation checks succeeded (true when no `--port-source` given).
    pub citations_ok: bool,
    /// Overall pass flag for this artifact.
    pub passed: bool,
    /// Normalized content SHA-256 digest (when parsed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Structural/content/cue violations detected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<FileViolationKind>,
    /// Detailed golden/content diffs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content_diffs: Vec<ContentDiff>,
    /// Detailed JSON Schema violations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_violations: Vec<SchemaViolation>,
    /// Per-citation check outcomes (populated when `port_source` is supplied).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citation_results: Vec<CitationVerifyResult>,
    /// Error detail for missing/unparseable files or missing goldens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// Overall report returned by [`verify_files_dir`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVerifyReport {
    /// Contract name.
    pub contract_name: String,
    /// Contract fingerprint SHA-256 hex digest.
    pub fingerprint_sha256: String,
    /// Whether every artifact passed.
    pub passed: bool,
    /// Process exit code (`0` pass, `3` drift/schema/parse, `4` missing file/stale citation).
    pub exit_code: i32,
    /// Winning failure class, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<PortFailureClass>,
    /// Number of verified artifacts.
    pub total_artifacts: usize,
    /// Number of passing artifacts.
    pub passed_artifacts: usize,
    /// Number of failing artifacts.
    pub failed_artifacts: usize,
    /// Per-artifact verification reports.
    pub artifacts: Vec<FileVerifyArtifactReport>,
}

impl FileVerifyReport {
    /// Render a concise human-readable report.
    #[must_use]
    pub fn render_human(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let mut out = format!(
            "File contract verify: {status} ({}/{}, exit {})\ncontract: {} (sha256:{})\n",
            self.passed_artifacts,
            self.total_artifacts,
            self.exit_code,
            self.contract_name,
            self.fingerprint_sha256
        );
        for art in &self.artifacts {
            let tag = if art.passed { "PASS" } else { "FAIL" };
            out.push_str(&format!("  [{tag}] {} ({})\n", art.id, art.path_pattern));
            for err in &art.errors {
                out.push_str(&format!("    - error: {err}\n"));
            }
            for sv in &art.schema_violations {
                out.push_str(&format!(
                    "    - schema {} [{}]: {}\n",
                    sv.pointer, sv.keyword, sv.message
                ));
            }
            for diff in &art.content_diffs {
                out.push_str(&format!(
                    "    - {:?} {}: {}\n",
                    diff.kind, diff.location, diff.detail
                ));
            }
            for cit in &art.citation_results {
                if !cit.passed {
                    out.push_str(&format!(
                        "    - stale citation {}:{}-{}: {}\n",
                        cit.file,
                        cit.start_line,
                        cit.end_line,
                        cit.reason.as_deref().unwrap_or("failed")
                    ));
                }
            }
        }
        out
    }
}

/// Verify emitted files in `target_dir` against `contract`.
///
/// - `golden_root`: base directory used to resolve `artifact.golden_path`
///   (defaults to `target_dir` when `None`).
/// - `port_source`: optional repository checkout used to verify every
///   `artifact.citations` entry.
pub fn verify_files_dir(
    contract: &FileContractDoc,
    target_dir: &Path,
    golden_root: Option<&Path>,
    port_source: Option<&Path>,
) -> Result<FileVerifyReport, FileProbeError> {
    contract
        .validate()
        .map_err(FileProbeError::InvalidContract)?;
    let reader = match port_source {
        Some(src) => Some(CitationReader::new(src).map_err(|err| {
            FileProbeError::Io(format!(
                "failed to open port source {}: {err}",
                src.display()
            ))
        })?),
        None => None,
    };
    let effective_golden_root = golden_root.unwrap_or(target_dir);

    let mut artifact_reports = Vec::with_capacity(contract.artifacts.len());
    let mut evidence_failed = false;
    let mut drift_failed = false;

    for art in &contract.artifacts {
        let rep = verify_single_artifact(art, target_dir, effective_golden_root, reader.as_ref())?;
        if !rep.present || !rep.citations_ok {
            evidence_failed = true;
        }
        if !rep.parse_ok || !rep.schema_ok || !rep.golden_ok {
            drift_failed = true;
        }
        artifact_reports.push(rep);
    }

    let decision = decide_gate(false, evidence_failed, drift_failed);
    debug_assert_eq!(
        decision.exit_code,
        if evidence_failed {
            PORT_EXIT_EVIDENCE_MISSING
        } else if drift_failed {
            PORT_EXIT_DRIFT
        } else {
            0
        }
    );

    let total_artifacts = artifact_reports.len();
    let passed_artifacts = artifact_reports.iter().filter(|a| a.passed).count();
    let failed_artifacts = total_artifacts - passed_artifacts;
    let fp = file_contract_fingerprint(contract);

    Ok(FileVerifyReport {
        contract_name: contract.name.clone(),
        fingerprint_sha256: file_fingerprint_sha256(&fp),
        passed: decision.passed,
        exit_code: decision.exit_code,
        failure_class: decision.failure_class,
        total_artifacts,
        passed_artifacts,
        failed_artifacts,
        artifacts: artifact_reports,
    })
}

fn verify_single_artifact(
    art: &FileArtifactDoc,
    target_dir: &Path,
    golden_root: &Path,
    reader: Option<&CitationReader>,
) -> Result<FileVerifyArtifactReport, FileProbeError> {
    let mut violations = Vec::new();
    let mut content_diffs = Vec::new();
    let mut schema_violations = Vec::new();
    let mut citation_results = Vec::new();
    let mut errors = Vec::new();

    // Citation check (when --port-source is supplied).
    let mut citations_ok = true;
    if let Some(reader) = reader {
        if art.citations.is_empty() {
            citations_ok = false;
            errors.push("no source citations declared for artifact".to_owned());
        } else {
            let target = FileAnchorTarget::Artifact {
                path_pattern: art.path_pattern.clone(),
                format: art.format,
                golden_path: art.golden_path.clone(),
                required_fields: art.required_fields.clone(),
            };
            for cit in &art.citations {
                let check = verify_file_citation_with_reader(reader, cit, &target);
                let ok = check.passed();
                if !ok {
                    citations_ok = false;
                }
                citation_results.push(CitationVerifyResult {
                    file: cit.file.clone(),
                    start_line: cit.start_line,
                    end_line: cit.end_line,
                    passed: ok,
                    reason: check.failure.map(|f| f.to_string()),
                });
            }
        }
    }

    let resolved = resolve_confined_file(target_dir, &art.path_pattern)?;
    let Some(file_path) = resolved else {
        violations.push(FileViolationKind::MissingFile);
        errors.push(format!("missing file {:?}", art.path_pattern));
        return Ok(FileVerifyArtifactReport {
            id: art.id.clone(),
            path_pattern: art.path_pattern.clone(),
            present: false,
            parse_ok: false,
            schema_ok: false,
            golden_ok: false,
            citations_ok,
            passed: false,
            sha256: None,
            violations,
            content_diffs,
            schema_violations,
            citation_results,
            errors,
        });
    };

    let raw = fs::read(&file_path).map_err(|err| {
        FileProbeError::Io(format!("failed to read {}: {err}", file_path.display()))
    })?;
    let actual_norm = match normalize_artifact(art.format, &raw, &art.normalize) {
        Ok(norm) => norm,
        Err(err) => {
            violations.push(FileViolationKind::ParseError);
            errors.push(err.to_string());
            return Ok(FileVerifyArtifactReport {
                id: art.id.clone(),
                path_pattern: art.path_pattern.clone(),
                present: true,
                parse_ok: false,
                schema_ok: true,
                golden_ok: true,
                citations_ok,
                passed: false,
                sha256: None,
                violations,
                content_diffs,
                schema_violations,
                citation_results,
                errors,
            });
        }
    };

    let sha256 = Some(actual_norm.sha256().to_owned());
    let mut schema_ok = true;
    if let Some(json_val) = actual_norm.as_json() {
        if let Some(schema) = &art.schema {
            let mut s_errs = validate_json_schema(schema, json_val);
            if !s_errs.is_empty() {
                schema_ok = false;
                schema_violations.append(&mut s_errs);
            }
        }
        for field in &art.required_fields {
            if !has_required_field(json_val, field) {
                schema_ok = false;
                schema_violations.push(SchemaViolation {
                    pointer: if field.starts_with('/') {
                        field.clone()
                    } else {
                        format!("/{field}")
                    },
                    keyword: "required".to_owned(),
                    message: format!("missing required field {field:?}"),
                });
            }
        }
        if !schema_ok {
            violations.push(FileViolationKind::SchemaViolation);
        }
    }

    let mut golden_ok = true;
    if let Some(golden_rel) = &art.golden_path {
        let resolved_golden = resolve_confined_file(golden_root, golden_rel)?;
        match resolved_golden {
            None => {
                golden_ok = false;
                violations.push(FileViolationKind::MissingFile);
                errors.push(format!("missing golden fixture {golden_rel:?}"));
            }
            Some(golden_file) => {
                let golden_raw = fs::read(&golden_file).map_err(|err| {
                    FileProbeError::Io(format!(
                        "failed to read golden {}: {err}",
                        golden_file.display()
                    ))
                })?;
                match normalize_artifact(art.format, &golden_raw, &art.normalize) {
                    Ok(golden_norm) => {
                        let diffs =
                            diff_normalized_artifacts(&golden_norm, &actual_norm, &art.normalize);
                        if !diffs.is_empty() {
                            golden_ok = false;
                            for d in &diffs {
                                if !violations.contains(&d.kind) {
                                    violations.push(d.kind);
                                }
                            }
                            content_diffs = diffs;
                        }
                    }
                    Err(err) => {
                        golden_ok = false;
                        violations.push(FileViolationKind::ParseError);
                        errors.push(format!("failed to parse golden {golden_rel:?}: {err}"));
                    }
                }
            }
        }
    }

    let passed = schema_ok && golden_ok && citations_ok;
    Ok(FileVerifyArtifactReport {
        id: art.id.clone(),
        path_pattern: art.path_pattern.clone(),
        present: true,
        parse_ok: true,
        schema_ok,
        golden_ok,
        citations_ok,
        passed,
        sha256,
        violations,
        content_diffs,
        schema_violations,
        citation_results,
        errors,
    })
}

pub(super) fn has_required_field(value: &Value, field: &str) -> bool {
    if let Some(rest) = field.strip_prefix('/') {
        let mut current = value;
        for token in rest.split('/') {
            let Ok(unescaped) = unescape_token(token) else {
                return false;
            };
            current = match current {
                Value::Object(map) => match map.get(&unescaped) {
                    Some(v) => v,
                    None => return false,
                },
                Value::Array(arr) => match unescaped.parse::<usize>().ok().and_then(|i| arr.get(i))
                {
                    Some(v) => v,
                    None => return false,
                },
                _ => return false,
            };
        }
        true
    } else {
        value.as_object().is_some_and(|map| map.contains_key(field))
    }
}
