//! Handlers for `nasca port brief --profile cli` and `nasca changes --profile cli-port`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::args::{ChangesArgs, PortBriefArgs};
use super::error::CliError;
use super::handlers::write_stdout;
use crate::cli_adapters::{CliEvidenceKind, CliEvidenceRecord};
use crate::cli_brief::{CliBriefManifest, CliBriefOptions};
use crate::core::cli_contract::{
    CliContractDoc, CliDocPortEvidence, CliFingerprintDelta, PortFailureClass, PortFlags,
    cli_contract_fingerprint, cli_doc_port_gate_from_docs, cli_doc_uncovered,
    cli_fingerprint_sha256, diff_cli_contract_fingerprints, scope_cli_contract_fingerprint,
};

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

    if value
        .get("evidence")
        .is_some_and(serde_json::Value::is_array)
    {
        let sidecar: DiscoverCliEvidenceSidecar = serde_json::from_value(value).map_err(|err| {
            CliError::with_exit_code(
                "invalid_evidence",
                format!("invalid CLI evidence sidecar {}: {err}", path.display()),
                2,
            )
        })?;
        Ok(EvidenceLoad::Present(sidecar_to_port_evidence(
            &sidecar, doc, scope,
        )))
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
