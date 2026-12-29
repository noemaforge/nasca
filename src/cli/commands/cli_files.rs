//! CLI handlers for file-format contract commands (issue #223):
//! - `nasca register-file --contract FILE [--repo PATH] [--out PATH]`
//! - `nasca port verify-files --contract FILE --dir DIR [--golden-root DIR] [--port-source REPO]`
//! - `nasca port compare-files --contract FILE (--original DIR --ported DIR | --plan PLAN)`
//! - `nasca port brief --profile file --contract FILE [--source REPO] [--out DIR]`
//! - `nasca changes --profile file-port --contract-a A --contract-b B [--port-source REPO]`

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::args::{
    ChangesArgs, PortBriefArgs, PortCompareFilesArgs, PortVerifyFilesArgs, RegisterFileArgs,
};
use super::error::CliError;
use super::handlers::write_stdout;
use crate::core::file_contract::{
    FileBriefBundle, FileContractDoc, FileDelta, FileDocPortEvidence, PORT_EXIT_EVIDENCE_MISSING,
    PortFailureClass, PortFlags, build_file_brief_bundle, diff_file_fingerprints,
    file_contract_fingerprint, file_doc_uncovered, file_fingerprint_sha256, file_port_gate,
    render_file_brief_markdown,
};
use crate::io::citation_reader::{
    CitationReader, FileAnchorTarget, verify_file_citation_with_reader,
};
use crate::io::file_probe::{
    CitationVerifyResult, FileCompareReport, FileProbeError, FileVerifyReport, compare_file_dirs,
    execute_file_probe_plan, load_file_contract, load_file_probe_plan, resolve_confined_file,
    verify_files_dir,
};

/// Result emitted by `nasca register-file`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RegisterFileOutput {
    pub contract_name: String,
    pub fingerprint_sha256: String,
    pub passed: bool,
    pub exit_code: i32,
    pub total_artifacts: usize,
    pub verified_citations: usize,
    pub failed_citations: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncovered_artifacts: Vec<String>,
    pub results: Vec<RegisterFileArtifactResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_path: Option<String>,
}

/// Per-artifact citation check outcome for `nasca register-file`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RegisterFileArtifactResult {
    pub id: String,
    pub path_pattern: String,
    pub passed: bool,
    pub citations: Vec<CitationVerifyResult>,
}

/// Result emitted by `nasca port brief --profile file`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileBriefOutput {
    pub bundle: FileBriefBundle,
    pub markdown: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub written_files: Vec<String>,
}

/// Report emitted by `nasca changes --profile file-port`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FilePortGateReport {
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
    pub deltas: Vec<FileDelta>,
    pub evidence_present: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncovered_evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_evidence: Vec<String>,
}

impl FilePortGateReport {
    pub(super) fn render_human(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let mut out = format!(
            "File port gate: {status} (exit {})\n\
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

pub(super) fn run_register_file(
    repo: &Path,
    args: &RegisterFileArgs,
) -> Result<RegisterFileOutput, CliError> {
    let contract_path = resolve_path(repo, &args.contract);
    let doc = load_file_contract(&contract_path).map_err(probe_cli_error)?;
    let reader = CitationReader::new(repo).map_err(|err| {
        CliError::with_exit_code(
            "io_error",
            format!("failed to open repo {}: {err}", repo.display()),
            1,
        )
    })?;

    let mut results = Vec::with_capacity(doc.artifacts.len());
    let mut uncovered = Vec::new();
    let mut verified_citations = 0usize;
    let mut failed_citations = 0usize;

    for art in &doc.artifacts {
        if art.citations.is_empty() {
            uncovered.push(art.id.clone());
            results.push(RegisterFileArtifactResult {
                id: art.id.clone(),
                path_pattern: art.path_pattern.clone(),
                passed: false,
                citations: Vec::new(),
            });
            continue;
        }
        let target = FileAnchorTarget::Artifact {
            path_pattern: art.path_pattern.clone(),
            format: art.format,
            golden_path: art.golden_path.clone(),
            required_fields: art.required_fields.clone(),
        };
        let mut cit_results = Vec::with_capacity(art.citations.len());
        let mut art_ok = true;
        for cit in &art.citations {
            let check = verify_file_citation_with_reader(&reader, cit, &target);
            let ok = check.passed();
            if ok {
                verified_citations += 1;
            } else {
                failed_citations += 1;
                art_ok = false;
            }
            cit_results.push(CitationVerifyResult {
                file: cit.file.clone(),
                start_line: cit.start_line,
                end_line: cit.end_line,
                passed: ok,
                reason: check.failure.map(|f| f.to_string()),
            });
        }
        if !art_ok {
            uncovered.push(art.id.clone());
        }
        results.push(RegisterFileArtifactResult {
            id: art.id.clone(),
            path_pattern: art.path_pattern.clone(),
            passed: art_ok,
            citations: cit_results,
        });
    }

    let passed = uncovered.is_empty() && failed_citations == 0;
    let mut out_path = None;
    if passed && let Some(out_arg) = &args.out {
        let target = resolve_path(repo, out_arg);
        let rendered = serde_json::to_string_pretty(&doc)?;
        atomic_write_text(&target, &(rendered + "\n"))?;
        out_path = Some(target.to_string_lossy().into_owned());
    }
    let fp = file_contract_fingerprint(&doc);
    Ok(RegisterFileOutput {
        contract_name: doc.name,
        fingerprint_sha256: file_fingerprint_sha256(&fp),
        passed,
        exit_code: if passed {
            0
        } else {
            PORT_EXIT_EVIDENCE_MISSING
        },
        total_artifacts: results.len(),
        verified_citations,
        failed_citations,
        uncovered_artifacts: uncovered,
        results,
        out_path,
    })
}

pub(super) fn print_register_file_human(output: &RegisterFileOutput) -> Result<(), CliError> {
    let status = if output.passed { "PASS" } else { "FAIL" };
    let mut text = format!(
        "register-file: {status} ({} artifact(s), {} verified, {} failed, exit {})\n\
         contract: {} (sha256:{})\n",
        output.total_artifacts,
        output.verified_citations,
        output.failed_citations,
        output.exit_code,
        output.contract_name,
        output.fingerprint_sha256
    );
    for art in &output.results {
        let tag = if art.passed { "PASS" } else { "FAIL" };
        text.push_str(&format!("  [{tag}] {} ({})\n", art.id, art.path_pattern));
        for c in &art.citations {
            if !c.passed {
                text.push_str(&format!(
                    "    - {}:{}-{}: {}\n",
                    c.file,
                    c.start_line,
                    c.end_line,
                    c.reason.as_deref().unwrap_or("failed")
                ));
            }
        }
    }
    if let Some(path) = &output.out_path {
        text.push_str(&format!("wrote {path}\n"));
    }
    write_stdout(&text)
}

pub(super) fn run_verify_files(
    repo: &Path,
    args: &PortVerifyFilesArgs,
) -> Result<FileVerifyReport, CliError> {
    let contract_path = resolve_path(repo, &args.contract);
    let contract = load_file_contract(&contract_path).map_err(probe_cli_error)?;
    let target_dir = resolve_path(repo, &args.dir);
    let port_source = args.port_source.as_deref().map(|p| resolve_path(repo, p));
    let golden_root = args
        .golden_root
        .as_deref()
        .map(|p| resolve_path(repo, p))
        .or_else(|| port_source.clone())
        .or_else(|| contract_path.parent().map(Path::to_path_buf));

    verify_files_dir(
        &contract,
        &target_dir,
        golden_root.as_deref(),
        port_source.as_deref(),
    )
    .map_err(probe_cli_error)
}

pub(super) fn run_compare_files(
    repo: &Path,
    args: &PortCompareFilesArgs,
) -> Result<FileCompareReport, CliError> {
    let contract_path = resolve_path(repo, &args.contract);
    let contract = load_file_contract(&contract_path).map_err(probe_cli_error)?;
    let flags = PortFlags {
        allow_added: args.allow_added,
        allow_missing: args.allow_missing,
        skip_evidence: true,
        accept_skew: None,
    };

    if let Some(plan_arg) = &args.plan {
        let plan_path = resolve_path(repo, plan_arg);
        let plan = load_file_probe_plan(&plan_path).map_err(probe_cli_error)?;
        let plan_dir = plan_path.parent().unwrap_or(repo);
        execute_file_probe_plan(&contract, &plan, plan_dir, flags).map_err(probe_cli_error)
    } else if let (Some(orig_arg), Some(port_arg)) = (&args.original, &args.ported) {
        let orig_dir = resolve_path(repo, orig_arg);
        let port_dir = resolve_path(repo, port_arg);
        compare_file_dirs(&contract, &orig_dir, &port_dir, flags).map_err(probe_cli_error)
    } else {
        Err(CliError::with_exit_code(
            "usage_error",
            "provide either --plan <PATH> or both --original <DIR> and --ported <DIR>",
            2,
        ))
    }
}

pub(super) fn run_port_brief_file(
    repo: &Path,
    args: &PortBriefArgs,
) -> Result<FileBriefOutput, CliError> {
    if !args.operations.is_empty()
        || args.probe_steps
        || args.sign_key.is_some()
        || !args.commands.is_empty()
    {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--operation, --probe-steps, --sign-key, and --commands are not supported with --profile file",
            2,
        ));
    }
    let Some(contract_arg) = &args.contract else {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--contract <PATH> is required with --profile file",
            2,
        ));
    };
    let contract_path = resolve_path(repo, contract_arg);
    let doc = load_file_contract(&contract_path).map_err(probe_cli_error)?;
    let sample_root = args
        .source
        .as_deref()
        .map(|p| resolve_path(repo, p))
        .or_else(|| contract_path.parent().map(Path::to_path_buf));

    let mut golden_samples = std::collections::BTreeMap::new();
    if let Some(root) = sample_root.as_deref() {
        for art in &doc.artifacts {
            let Some(golden) = art.golden_path.as_deref() else {
                continue;
            };
            let Some(full) = resolve_confined_file(root, golden).map_err(probe_cli_error)? else {
                continue;
            };
            if let Ok(raw) = fs::read_to_string(full) {
                let max = 600usize;
                let sample = if raw.chars().count() <= max {
                    raw
                } else {
                    let mut s: String = raw.chars().take(max).collect();
                    s.push_str("...");
                    s
                };
                golden_samples.insert(art.id.clone(), sample);
            }
        }
    }

    let bundle = build_file_brief_bundle(&doc, |art| golden_samples.get(&art.id).cloned());
    let markdown = render_file_brief_markdown(&bundle);

    let mut written_files = Vec::new();
    if let Some(out_arg) = &args.out {
        let out_dir = resolve_path(repo, out_arg);
        let json_path = out_dir.join("file-port-brief.json");
        let md_path = out_dir.join("file-port-brief.md");
        let json_text = serde_json::to_string_pretty(&bundle)? + "\n";
        atomic_write_text(&json_path, &json_text)?;
        atomic_write_text(&md_path, &markdown)?;
        written_files.push(json_path.to_string_lossy().into_owned());
        written_files.push(md_path.to_string_lossy().into_owned());
    }

    Ok(FileBriefOutput {
        bundle,
        markdown,
        written_files,
    })
}

pub(super) fn run_changes_file_port(
    repo: &Path,
    args: &ChangesArgs,
) -> Result<FilePortGateReport, CliError> {
    let (Some(from_arg), Some(to_arg)) = (&args.contract_a, &args.contract_b) else {
        return Err(CliError::with_exit_code(
            "usage_error",
            "--contract-a <PATH> and --contract-b <PATH> are required with --profile file-port",
            2,
        ));
    };
    let from_path = resolve_path(repo, from_arg);
    let to_path = resolve_path(repo, to_arg);
    let from_doc = load_file_contract(&from_path).map_err(probe_cli_error)?;
    let to_doc = load_file_contract(&to_path).map_err(probe_cli_error)?;

    let evidence: Option<FileDocPortEvidence> = match &args.port_source {
        Some(src_arg) => Some(verify_doc_evidence(&to_doc, &resolve_path(repo, src_arg))?),
        None => None,
    };

    let flags = PortFlags {
        allow_added: args.allow_added,
        allow_missing: args.allow_missing,
        skip_evidence: args.skip_evidence,
        accept_skew: args.accept_fingerprint_skew,
    };
    let from_fp = file_contract_fingerprint(&from_doc);
    let to_fp = file_contract_fingerprint(&to_doc);
    let deltas = diff_file_fingerprints(&from_fp, &to_fp);
    let decision = file_port_gate(flags, &from_fp, &to_fp, evidence.as_ref(), &[]);

    let uncovered_evidence = evidence.as_ref().map_or_else(Vec::new, file_doc_uncovered);
    let stale_evidence = evidence
        .as_ref()
        .map_or_else(Vec::new, |ev| ev.stale.clone());

    Ok(FilePortGateReport {
        profile: "file-port".to_owned(),
        passed: decision.passed,
        exit_code: decision.exit_code,
        failure_class: decision.failure_class,
        from_contract: from_doc.name,
        to_contract: to_doc.name,
        from_fingerprint_version: from_fp.version,
        to_fingerprint_version: to_fp.version,
        from_fingerprint_sha256: file_fingerprint_sha256(&from_fp),
        to_fingerprint_sha256: file_fingerprint_sha256(&to_fp),
        deltas,
        evidence_present: evidence.is_some(),
        uncovered_evidence,
        stale_evidence,
    })
}

fn verify_doc_evidence(
    doc: &FileContractDoc,
    port_source: &Path,
) -> Result<FileDocPortEvidence, CliError> {
    let reader = CitationReader::new(port_source).map_err(|err| {
        CliError::with_exit_code(
            "io_error",
            format!(
                "failed to open port source {}: {err}",
                port_source.display()
            ),
            1,
        )
    })?;
    let mut required = Vec::new();
    let mut covered = Vec::new();
    let mut stale = Vec::new();

    for art in &doc.artifacts {
        required.push(art.id.clone());
        if art.citations.is_empty() {
            continue;
        }
        let target = FileAnchorTarget::Artifact {
            path_pattern: art.path_pattern.clone(),
            format: art.format,
            golden_path: art.golden_path.clone(),
            required_fields: art.required_fields.clone(),
        };
        let mut all_ok = true;
        for cit in &art.citations {
            let check = verify_file_citation_with_reader(&reader, cit, &target);
            if !check.passed() {
                all_ok = false;
                stale.push(format!(
                    "{}:{}:{}-{}",
                    art.id, cit.file, cit.start_line, cit.end_line
                ));
            }
        }
        if all_ok {
            covered.push(art.id.clone());
        }
    }

    Ok(FileDocPortEvidence {
        required,
        covered,
        stale,
    })
}

fn resolve_path(repo: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    }
}

fn probe_cli_error(err: FileProbeError) -> CliError {
    CliError::with_exit_code(err.code(), err.to_string(), err.exit_code())
}

fn atomic_write_text(path: &Path, content: &str) -> Result<(), CliError> {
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
        .unwrap_or("output.txt");
    let tmp_name = format!(".tmp-{}-{file_name}", std::process::id());
    let tmp_path = match parent {
        Some(dir) => dir.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };
    let res = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = res {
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
