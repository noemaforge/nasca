//! Handlers for `nasca discover --profile cli` and `nasca register-command`.

use super::args_tools::RegisterCommandArgs;
use super::error::CliError;
use super::handlers::write_stdout;
use crate::app::cli_register::{RegisterCommandError, RegisterCommandInput, register_command};
use crate::cli_adapters::{
    CliDiscoverOptions, CliDiscoveryExclusion, CliEvidenceRecord, discover_cli,
};
use crate::core::cli_contract::{
    CliCommandDoc, CliContractDoc, cli_contract_fingerprint, cli_fingerprint_sha256,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Default filename for the discovered CLI contract document.
pub(super) const CLI_CONTRACT_FILENAME: &str = "cli-contract.json";
/// Default filename for the CLI discovery evidence sidecar.
pub(super) const CLI_EVIDENCE_FILENAME: &str = "cli-evidence.json";
/// Schema version written to `cli-evidence.json`.
pub(super) const CLI_EVIDENCE_SCHEMA_VERSION: &str = "1.0";

/// Serialized provenance sidecar written by `nasca discover --profile cli`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CliEvidenceDoc {
    pub schema_version: String,
    pub adapters_used: Vec<String>,
    pub cli_fingerprint_sha256: String,
    pub exclusions: Vec<CliDiscoveryExclusion>,
    pub evidence: Vec<CliEvidenceRecord>,
}

/// Summary returned by `nasca discover --profile cli`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct CliDiscoverOutput {
    pub profile: &'static str,
    pub repo_root: PathBuf,
    pub out_dir: PathBuf,
    pub contract_path: PathBuf,
    pub evidence_path: PathBuf,
    pub adapters_used: Vec<String>,
    pub commands: usize,
    pub flags: usize,
    pub evidence_records: usize,
    pub exclusions: usize,
    pub cli_fingerprint_sha256: String,
}

/// JSON-serializable output returned by `nasca register-command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct RegisteredCommandOutput {
    pub command: CliCommandDoc,
    pub discovery_source: &'static str,
    pub verified_citations: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract_path: Option<PathBuf>,
}

/// Run deterministic CLI discovery and atomically write `cli-contract.json`
/// and `cli-evidence.json`.
pub(super) fn run_discover_cli(
    repo: &Path,
    out: Option<&Path>,
    include_tests: bool,
) -> Result<CliDiscoverOutput, CliError> {
    let opts = CliDiscoverOptions { include_tests };
    let result = discover_cli(repo, &opts)
        .map_err(|err| CliError::new("cli_discover_error", err.to_string()))?;

    let fingerprint = cli_contract_fingerprint(&result.contract);
    let cli_fingerprint_sha256 = cli_fingerprint_sha256(&fingerprint);
    let adapters_used: Vec<String> = result
        .adapters_used
        .iter()
        .map(|id| (*id).to_owned())
        .collect();

    let commands = result.contract.commands.len();
    let flags: usize = result
        .contract
        .commands
        .iter()
        .map(|cmd| cmd.flags.len())
        .sum();
    let evidence_records = result.evidence.len();
    let exclusions = result.exclusions.len();

    let evidence_doc = CliEvidenceDoc {
        schema_version: CLI_EVIDENCE_SCHEMA_VERSION.to_owned(),
        adapters_used: adapters_used.clone(),
        cli_fingerprint_sha256: cli_fingerprint_sha256.clone(),
        exclusions: result.exclusions,
        evidence: result.evidence,
    };

    let out_dir = match out {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        Some(path) => repo.join(path),
        None => repo.join(".nasca"),
    };
    let contract_path = out_dir.join(CLI_CONTRACT_FILENAME);
    let evidence_path = out_dir.join(CLI_EVIDENCE_FILENAME);

    atomic_write_json(&contract_path, &result.contract)?;
    atomic_write_json(&evidence_path, &evidence_doc)?;

    Ok(CliDiscoverOutput {
        profile: "cli",
        repo_root: repo.to_path_buf(),
        out_dir,
        contract_path,
        evidence_path,
        adapters_used,
        commands,
        flags,
        evidence_records,
        exclusions,
        cli_fingerprint_sha256,
    })
}

/// Print a concise human summary of `nasca discover --profile cli`.
pub(super) fn print_discover_cli_human(output: &CliDiscoverOutput) -> Result<(), CliError> {
    let adapters = if output.adapters_used.is_empty() {
        "none".to_owned()
    } else {
        output.adapters_used.join(", ")
    };
    write_stdout(&format!(
        "discovered CLI contract (adapters: {adapters}): {} command(s), {} flag(s), {} evidence record(s), {} exclusion(s)\n\
         fingerprint: {}\n\
         contract: {}\n\
         evidence: {}\n",
        output.commands,
        output.flags,
        output.evidence_records,
        output.exclusions,
        output.cli_fingerprint_sha256,
        output.contract_path.display(),
        output.evidence_path.display(),
    ))
}

/// Run citation-gated `nasca register-command`.
pub(super) fn run_register_command(
    repo: &Path,
    args: &RegisterCommandArgs,
) -> Result<RegisteredCommandOutput, CliError> {
    let raw = read_input_payload(&args.input)?;
    let input: RegisterCommandInput = serde_json::from_str(&raw).map_err(|err| {
        CliError::with_exit_code(
            "invalid_input",
            format!("invalid register-command JSON input: {err}"),
            2,
        )
    })?;

    let loaded_contract = match &args.contract {
        Some(path) => {
            let resolved = resolve_against_repo(repo, path);
            let text = fs::read_to_string(&resolved).map_err(|err| {
                CliError::new(
                    "io_error",
                    format!("failed to read contract {}: {err}", resolved.display()),
                )
            })?;
            let doc: CliContractDoc = serde_json::from_str(&text).map_err(|err| {
                CliError::with_exit_code(
                    "invalid_contract",
                    format!("invalid CLI contract {}: {err}", resolved.display()),
                    2,
                )
            })?;
            doc.validate().map_err(|reason| {
                CliError::with_exit_code(
                    "invalid_contract",
                    format!("invalid CLI contract {}: {reason}", resolved.display()),
                    2,
                )
            })?;
            Some(doc)
        }
        None => None,
    };

    let static_command_paths: BTreeSet<Vec<String>> = loaded_contract
        .as_ref()
        .map(|doc| doc.commands.iter().map(|cmd| cmd.path.clone()).collect())
        .unwrap_or_default();

    let registered = register_command(repo, &input, &static_command_paths)
        .map_err(register_command_cli_error)?;

    let contract_path = if let Some(out) = &args.out {
        let resolved_out = resolve_against_repo(repo, out);
        let mut doc = loaded_contract.unwrap_or_else(|| {
            let fallback_name = repo
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("cli");
            CliContractDoc::new(fallback_name)
        });
        let mut seen_flags = BTreeSet::new();
        for flag in &registered.command.flags {
            let id = flag.canonical_id();
            if !seen_flags.insert(id.clone()) {
                return Err(CliError::with_exit_code(
                    "invalid_contract",
                    format!(
                        "invalid merged CLI contract: duplicate flag '{id}' on command '{}'",
                        registered.command.path.join(" ")
                    ),
                    2,
                ));
            }
        }
        doc.commands.push(registered.command.clone());
        doc.commands.sort_by(|a, b| a.path.cmp(&b.path));
        doc.validate().map_err(|reason| {
            CliError::with_exit_code(
                "invalid_contract",
                format!("invalid merged CLI contract: {reason}"),
                2,
            )
        })?;
        atomic_write_json(&resolved_out, &doc)?;
        Some(resolved_out)
    } else {
        None
    };

    Ok(RegisteredCommandOutput {
        command: registered.command,
        discovery_source: "agent_registered",
        verified_citations: registered.verified_citations,
        contract_path,
    })
}

/// Print a concise human summary of `nasca register-command`.
pub(super) fn print_register_command_human(
    output: &RegisteredCommandOutput,
) -> Result<(), CliError> {
    let mut text = format!(
        "registered command '{}' (source: {}, verified_citations: {})\n",
        output.command.path.join(" "),
        output.discovery_source,
        output.verified_citations,
    );
    if let Some(path) = &output.contract_path {
        text.push_str(&format!("contract: {}\n", path.display()));
    }
    write_stdout(&text)
}

fn register_command_cli_error(err: RegisterCommandError) -> CliError {
    let code = match &err {
        RegisterCommandError::InvalidRepoRoot(_) => "invalid_repo_root",
        RegisterCommandError::InvalidCommandPath { .. } => "invalid_command_path",
        RegisterCommandError::OverridesDeterministicCommand { .. } => {
            "overrides_deterministic_command"
        }
        RegisterCommandError::MissingCitation { .. } => "missing_citation",
        RegisterCommandError::MissingOutputSchemaId { .. } => "missing_output_schema_id",
        RegisterCommandError::MalformedCitation { .. } => "malformed_citation",
        RegisterCommandError::CitationRejected { .. } => "citation_rejected",
    };
    CliError::new(code, err.to_string())
}

fn resolve_against_repo(repo: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    }
}

fn read_input_payload(path: &Path) -> Result<String, CliError> {
    let mut payload = String::new();
    if path == Path::new("-") {
        std::io::stdin().read_to_string(&mut payload)?;
    } else {
        payload = fs::read_to_string(path).map_err(|err| {
            CliError::new(
                "io_error",
                format!("failed to read {}: {err}", path.display()),
            )
        })?;
    }
    Ok(payload)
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
