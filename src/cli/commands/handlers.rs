use super::args::{Cli, RefreshArgs, SchemasArg};
use super::args_tools::{AssembleArgs, CheckArgs, RegisterRouteArgs, ServeArgs, VerifyArgs};
use super::error::{CliError, InitResult};
use super::render_reports::{print_check_human, print_policy_human, print_verify_human};
use super::render_workflow::print_standalone_human;
use crate::app::{
    App, AppError, AssembleOptions, ProbeAppResult, ProbeOptions, ProbePlanOptions,
    ProbePlanResult, RegisterRouteInput, RegisterRouteResult, VerifyResult,
};
use crate::core::fragment::Citation;
use crate::explain::{ExplainQuery, Explanation};
use crate::io::store::{TaskKind, format_timestamp, unix_now};
use crate::io::vimanam::VimanamOptions;
use crate::policy::{
    Baseline, BaselineState, PolicyConfig, PolicyError, PolicyMetrics, PolicyReport, git_head,
};
use crate::sarif::{SarifFinding, SarifLog};
use clap::CommandFactory;
use clap_complete::Shell;
use serde::Serialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(super) fn register_route_input(
    args: RegisterRouteArgs,
) -> Result<RegisterRouteInput, CliError> {
    let operation_citation = Citation {
        file: args.file,
        start_line: args.start_line,
        end_line: args.end_line,
        snippet: args.snippet,
    };
    let handler_citation = match (
        args.handler_file,
        args.handler_start_line,
        args.handler_end_line,
        args.handler_snippet,
    ) {
        (Some(file), Some(start_line), Some(end_line), Some(snippet)) => Some(Citation {
            file,
            start_line,
            end_line,
            snippet,
        }),
        (None, None, None, None) => None,
        _ => {
            return Err(CliError::new(
                "missing_handler_citation",
                "handler citation requires --handler-file, --handler-start-line, \
                 --handler-end-line, and --handler-snippet together",
            ));
        }
    };
    Ok(RegisterRouteInput {
        method: args.method,
        path: args.path,
        transport: Some(args.transport.into()),
        operation_citation,
        handler_citation,
    })
}

pub(super) fn run_init(repo: &Path, repin: bool) -> Result<InitResult, CliError> {
    let outcome = App::init_with_options(repo, repin)?;
    let previous_commit = outcome.previous_commit;
    let current_commit = outcome.current_commit;
    let drifted = outcome.drifted;
    let repinned = outcome.repinned;
    let git_location = outcome.git_location;
    let app = outcome.app;
    let repo_root = app
        .repo_root()
        .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?
        .to_path_buf();
    let store = app.store().ok_or_else(|| AppError::WorkspaceNotOpen {
        repo_root: Some(repo_root.clone()),
    })?;
    let workspace_path = store.path().to_path_buf();
    let meta = store
        .get_meta()?
        .ok_or_else(|| CliError::new("missing_meta", "workspace metadata row was not written"))?;
    let adapters: Vec<String> = serde_json::from_str(&meta.adapters_json)?;
    let git_exclude = crate::app::exclude_workspace_from_git(&repo_root);
    Ok(InitResult {
        repo_root,
        workspace_path,
        git_commit: meta.git_commit,
        previous_commit,
        current_commit,
        drifted,
        repinned,
        adapters,
        created_at: meta.created_at,
        git_exclude,
        git_location,
    })
}

pub(super) fn run_discover(
    repo: &Path,
    includes: &[String],
    include_tests: bool,
    schemas: SchemasArg,
) -> Result<crate::app::DiscoverSummary, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.discover_with_options(
        includes,
        crate::app::DiscoverOptions::new()
            .with_include_tests(include_tests)
            .with_schemas(schemas.into()),
    )?)
}

pub(super) fn run_refresh(
    repo: &Path,
    args: &RefreshArgs,
) -> Result<crate::app::RefreshSummary, CliError> {
    let app = App::open(repo)?;
    Ok(app.refresh(&crate::app::RefreshOptions {
        since: args.since.clone(),
        includes: args.include.clone(),
        include_tests: args.include_tests,
        schemas: args.schemas.into(),
        dry_run: args.dry_run,
        repin: args.repin,
    })?)
}

pub(super) fn run_next(
    repo: &Path,
    kind: Option<TaskKind>,
    batch: usize,
    lease_secs: i64,
) -> Result<crate::app::NextBatch, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.next_with_lease(kind, batch, lease_secs)?)
}

pub(super) fn run_submit(
    repo: &Path,
    file: &Path,
    claim_id: &str,
) -> Result<crate::app::SubmitResult, CliError> {
    let payload = read_fragment_input(file)?;
    let mut app = App::open(repo)?;
    Ok(app.submit(claim_id, &payload)?)
}

pub(super) fn run_renew(
    repo: &Path,
    claim_id: &str,
    lease_secs: Option<i64>,
) -> Result<crate::app::RenewResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.renew(claim_id, lease_secs)?)
}

fn run_verify(repo: &Path) -> Result<VerifyResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.verify()?)
}

pub(super) fn run_assemble(
    repo: &Path,
    args: &AssembleArgs,
) -> Result<crate::app::AssembleResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.assemble_with_options(&AssembleOptions {
        inline_evidence: args.inline_evidence,
        strict: args.strict,
        out_dir: args.out.clone(),
        title: args.title.clone(),
        api_version: args.api_version.clone(),
        servers: args.server.clone(),
        force: args.force,
        examples: args.examples,
    })?)
}

pub(super) fn run_register_route(
    repo: &Path,
    input: &RegisterRouteInput,
) -> Result<RegisterRouteResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.register_route(input)?)
}

pub(super) fn run_explain(repo: &Path, query: &ExplainQuery) -> Result<Explanation, CliError> {
    let app = App::open(repo)?;
    Ok(app.explain(query)?)
}

pub(super) fn policy_cli_error(err: PolicyError) -> CliError {
    CliError::new(err.code(), err.to_string())
}

/// Evaluate a policy against `metrics`, reading the baseline when one exists.
pub(super) fn evaluate_policy(
    repo: &Path,
    policy: &PolicyConfig,
    baseline_override: Option<&Path>,
    metrics: PolicyMetrics,
) -> Result<PolicyReport, CliError> {
    let location = policy.baseline_location(repo, baseline_override);
    let baseline = match Baseline::read(&location.path) {
        Ok(baseline) => Some(baseline),
        Err(PolicyError::NotFound { .. }) => None,
        Err(err) => return Err(policy_cli_error(err)),
    };
    let state = match &baseline {
        Some(baseline) => BaselineState::Loaded(baseline),
        None if location.required => BaselineState::Missing {
            path: &location.path,
        },
        None => BaselineState::NotConfigured,
    };
    Ok(policy.evaluate(&metrics, state))
}

pub(super) fn run_policy_check(
    repo: &Path,
    policy_path: Option<&Path>,
    baseline: Option<&Path>,
) -> Result<(PolicyReport, PathBuf), CliError> {
    let (policy, path) = PolicyConfig::load(repo, policy_path).map_err(policy_cli_error)?;
    let app = App::open(repo)?;
    let report = app.report()?;
    let verify = app.verify()?;
    let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
    let policy_report = evaluate_policy(repo, &policy, baseline, metrics)?;
    Ok((policy_report, path))
}

pub(super) fn run_policy_baseline(
    repo: &Path,
    policy_path: Option<&Path>,
    baseline: Option<&Path>,
) -> Result<(Baseline, PathBuf), CliError> {
    let (policy, _) = PolicyConfig::load_optional(repo, policy_path).map_err(policy_cli_error)?;
    let app = App::open(repo)?;
    let report = app.report()?;
    let verify = app.verify()?;
    let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
    let location = policy.baseline_location(repo, baseline);
    let baseline = Baseline::new(
        git_head(app.repo_root().unwrap_or(repo)),
        format_timestamp(unix_now()),
        env!("CARGO_PKG_VERSION"),
        metrics,
    );
    baseline.write(&location.path).map_err(policy_cli_error)?;
    Ok((baseline, location.path))
}

pub(super) fn run_probe(
    repo: &Path,
    config: &Path,
    options: &ProbeOptions,
) -> Result<ProbeAppResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.probe(config, options)?)
}

pub(super) fn run_probe_plan_from_spec(
    repo: &Path,
    options: &ProbePlanOptions,
) -> Result<ProbePlanResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.probe_plan_from_spec(options)?)
}

pub(super) fn run_mcp(
    repo: &Path,
    policy: crate::mcp::tools::ServerPolicy,
) -> Result<(), CliError> {
    crate::mcp::server::run_stdio(repo, policy)
        .map_err(|err| CliError::new("mcp_error", err.to_string()))
}

pub(super) fn run_serve(repo: &Path, args: ServeArgs) -> Result<(), CliError> {
    use crate::serve::{Api, ServeOptions, ServeSource, TOKEN_VARIABLE};
    let source = match args.bundle {
        Some(dir) => ServeSource::Bundle {
            dir,
            trusted_keys: args.trusted_keys.or_else(|| {
                let keys = repo.join(crate::signing::TRUSTED_KEYS_FILENAME);
                // Also a link that leads nowhere: then reading it fails.
                keys.symlink_metadata().is_ok().then_some(keys)
            }),
        },
        None => ServeSource::Workspace(repo.to_path_buf()),
    };
    let mut options = ServeOptions {
        base_url: args.base_url,
        grant: crate::core::fence::Grant {
            allow_remote: args.allow_remote,
            confirm_remote: args.confirm_remote,
            mutations: args.allow_mutations,
        },
        threshold: args.tool_threshold,
        ..ServeOptions::default()
    };
    if let Some(seconds) = args.timeout_secs {
        options.timeout = std::time::Duration::from_secs(seconds);
    }
    let token = match std::env::var(TOKEN_VARIABLE) {
        Ok(token) => Some(token),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            let err = crate::serve::ServeError::Token;
            return Err(CliError::new(err.code(), err.to_string()));
        }
    };
    let api = Api::open(&source, &options, token).map_err(|err| match err {
        crate::serve::ServeError::Contract(crate::export::ExportError::App(err)) => {
            CliError::from(err)
        }
        err => CliError::new(err.code(), err.to_string()),
    })?;
    eprintln!("nasca serve: {}", api.summary());
    crate::mcp::serve::run_stdio(api).map_err(|err| CliError::new("mcp_error", err.to_string()))
}

/// Print the completion script for `shell`, generated from the live clap
/// command definition so it always covers every subcommand and flag.
pub(super) fn run_completions(shell: Shell) -> Result<(), CliError> {
    let mut command = Cli::command();
    // Generate fully in memory first: clap_complete writes through `unwrap`
    // internally, so handing it a real stdout pipe would panic when the
    // reader has gone away (for example `nasca completions bash | head`).
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command, "nasca", &mut script);
    let mut out = std::io::stdout().lock();
    match out.write_all(&script).and_then(|()| out.flush()) {
        // A closed consumer is normal for a filtered pipeline, not an error.
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        other => other.map_err(CliError::from),
    }
}

/// The contract that `--spec` and `--evidence` name, or that of the workspace.
pub(super) fn export_source(
    spec: Option<PathBuf>,
    evidence: Option<PathBuf>,
    repo: &Path,
) -> crate::export::ExportSource {
    match spec {
        Some(spec) => {
            let evidence =
                evidence.unwrap_or_else(|| spec.with_file_name(crate::app::EVIDENCE_FILENAME));
            crate::export::ExportSource::Files { spec, evidence }
        }
        None => crate::export::ExportSource::Workspace(repo.to_path_buf()),
    }
}

/// Whether `--sarif` writes to stdout (`--sarif` or `--sarif -`).
pub(super) fn sarif_writes_stdout(path: Option<&Path>) -> bool {
    path == Some(Path::new("-"))
}

pub(super) fn html_writes_stdout(path: Option<&Path>) -> bool {
    path == Some(Path::new("-"))
}

/// Reject `--html -` combined with another stdout owner.
pub(super) fn validate_html_stdout(
    html: Option<&Path>,
    sarif: Option<&Path>,
    json: bool,
) -> Result<(), CliError> {
    if !html_writes_stdout(html) {
        return Ok(());
    }
    if json {
        return Err(CliError::new(
            "invalid_arguments",
            "--json and --html - both write to stdout; pass an HTML file path instead",
        ));
    }
    if sarif_writes_stdout(sarif) {
        return Err(CliError::new(
            "invalid_arguments",
            "--sarif - and --html - both write to stdout; pass one of them a file path",
        ));
    }
    Ok(())
}

/// Reject `--sarif -` combined with `--json`: both would own stdout.
pub(super) fn validate_sarif_stdout(path: Option<&Path>, json: bool) -> Result<(), CliError> {
    if sarif_writes_stdout(path) && json {
        return Err(CliError::new(
            "invalid_arguments",
            "--json and --sarif - both write to stdout; pass a SARIF file path instead",
        ));
    }
    Ok(())
}

/// Serialize findings as SARIF 2.1.0 and write them to `path` (`-` = stdout).
///
/// Relative paths resolve against the repository root.
pub(super) fn write_sarif(
    findings: &[SarifFinding],
    repo: &Path,
    path: &Path,
    json: bool,
) -> Result<(), CliError> {
    validate_sarif_stdout(Some(path), json)?;
    let log = SarifLog::from_findings(findings, env!("CARGO_PKG_VERSION"));
    let rendered = log.to_json_pretty()?;
    if path == Path::new("-") {
        return write_stdout(&rendered);
    }
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    };
    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&resolved, rendered).map_err(|err| {
        CliError::new(
            "io_error",
            format!("failed to write {}: {err}", resolved.display()),
        )
    })
}

/// Write rendered text to `path` (`-` = stdout).
///
/// Relative paths resolve against the repository root, matching `--sarif`.
pub(super) fn write_output(rendered: &str, repo: &Path, path: &Path) -> Result<(), CliError> {
    if html_writes_stdout(Some(path)) {
        return write_stdout(rendered);
    }
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    };
    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&resolved, rendered).map_err(|err| {
        CliError::new(
            "io_error",
            format!("failed to write {}: {err}", resolved.display()),
        )
    })
}

/// Read the submitted fragment JSON from `file`, or stdin when `file` is `-`.
fn read_fragment_input(file: &Path) -> Result<String, CliError> {
    let mut payload = String::new();
    if file == Path::new("-") {
        std::io::stdin().read_to_string(&mut payload)?;
    } else {
        payload = std::fs::read_to_string(file).map_err(|err| {
            CliError::new(
                "io_error",
                format!("failed to read {}: {err}", file.display()),
            )
        })?;
    }
    Ok(payload)
}

pub(super) fn signing_cli_error(err: crate::signing::SigningError) -> CliError {
    CliError::new(err.code(), err.to_string())
}

/// Compare `nasca.lock` before running a command, since `check` can assemble a
/// missing contract, and combine the two results. JSON reports carry the lock
/// report as `lock`.
pub(super) fn with_lock(
    repo: &Path,
    required: bool,
    json: bool,
    sarif_stdout: bool,
    command: impl FnOnce(Option<&crate::lock::LockReport>) -> Result<i32, CliError>,
) -> Result<i32, CliError> {
    let Some(lock) = crate::lock::check(repo, required) else {
        return command(None);
    };
    match command(Some(&lock)) {
        Ok(own) => {
            if sarif_stdout {
                if lock.exit_code != 0 {
                    eprint!("{}", lock.render());
                }
            } else if !json {
                write_stdout(&lock.render())?;
            }
            Ok(lock.combined_exit(own))
        }
        Err(mut err) => {
            if lock.exit_code != 0 {
                err.message = format!("{}\n{}", err.message, lock.render().trim_end());
                err.exit_code = lock.combined_exit(err.exit_code);
            }
            Err(err)
        }
    }
}

/// A report, with the lock report beside it when there is one.
fn print_json_with_lock<T: Serialize>(
    value: &T,
    lock: Option<&crate::lock::LockReport>,
) -> Result<(), CliError> {
    #[derive(Serialize)]
    struct Locked<'a, T> {
        #[serde(flatten)]
        report: &'a T,
        lock: &'a crate::lock::LockReport,
    }
    match lock {
        Some(lock) => print_json(&Locked {
            report: value,
            lock,
        }),
        None => print_json(value),
    }
}

pub(super) fn run_verify_command(
    repo: &Path,
    args: &VerifyArgs,
    json: bool,
    lock: Option<&crate::lock::LockReport>,
) -> Result<i32, CliError> {
    validate_sarif_stdout(args.sarif.as_deref(), json)?;
    let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
    if let Some(spec) = &args.spec {
        let evidence = args
            .evidence
            .clone()
            .unwrap_or_else(|| spec.with_file_name(crate::app::EVIDENCE_FILENAME));
        let report = crate::standalone::run(&crate::standalone::StandaloneOptions {
            spec: spec.clone(),
            evidence,
            repo: repo.to_path_buf(),
            strict: args.strict,
        })
        .map_err(|err| CliError::new("standalone_verify_error", err.to_string()))?;
        if !sarif_stdout {
            if json {
                print_json_with_lock(&report, lock)?;
            } else {
                print_standalone_human(&report)?;
            }
        }
        if let Some(path) = &args.sarif {
            let findings = SarifFinding::all_from_standalone(&report);
            write_sarif(&findings, repo, path, json)?;
        }
        return Ok(report.exit_code);
    }
    match &args.policy {
        Some(policy_path) => {
            let (policy, path) =
                PolicyConfig::load(repo, Some(policy_path)).map_err(policy_cli_error)?;
            let app = App::open(repo)?;
            let verify = app.verify()?;
            let report = app.report()?;
            let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
            let policy_report = evaluate_policy(repo, &policy, args.baseline.as_deref(), metrics)?;
            if !sarif_stdout {
                if json {
                    print_json_with_lock(&policy_report, lock)?;
                } else {
                    print_policy_human(&policy_report, &path)?;
                }
            }
            if let Some(sarif) = &args.sarif {
                let mut findings: Vec<SarifFinding> = verify
                    .stale
                    .iter()
                    .map(|stale| SarifFinding::from_stale(stale, false))
                    .collect();
                findings.extend(
                    verify
                        .observed_resets
                        .iter()
                        .map(SarifFinding::from_observed_reset),
                );
                findings.extend(
                    policy_report
                        .violations
                        .iter()
                        .map(SarifFinding::from_policy_violation),
                );
                write_sarif(&findings, repo, sarif, json)?;
            }
            if !policy_report.passed {
                return Ok(1);
            }
        }
        None => {
            let result = run_verify(repo)?;
            if !sarif_stdout {
                if json {
                    print_json_with_lock(&result, lock)?;
                } else {
                    print_verify_human(&result)?;
                }
            }
            if let Some(sarif) = &args.sarif {
                let mut findings: Vec<SarifFinding> = result
                    .stale
                    .iter()
                    .map(|stale| SarifFinding::from_stale(stale, false))
                    .collect();
                findings.extend(
                    result
                        .observed_resets
                        .iter()
                        .map(SarifFinding::from_observed_reset),
                );
                write_sarif(&findings, repo, sarif, json)?;
            }
        }
    }
    Ok(0)
}

pub(super) fn run_check_command(
    repo: &Path,
    args: &CheckArgs,
    json: bool,
    lock: Option<&crate::lock::LockReport>,
) -> Result<i32, CliError> {
    validate_sarif_stdout(args.sarif.as_deref(), json)?;
    let mut options = VimanamOptions::default();
    if let Some(spec) = args.spec.clone() {
        options = options.with_spec(spec);
    }
    if let Some(vimanam) = args.vimanam.clone() {
        options = options.with_binary(vimanam);
    }
    let app = App::open(repo)?;
    let result = app.check(&options)?;
    let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
    if !sarif_stdout {
        if json {
            print_json_with_lock(&result, lock)?;
        } else {
            print_check_human(&result)?;
        }
    }
    if let Some(sarif) = &args.sarif {
        let findings: Vec<SarifFinding> = result
            .findings
            .iter()
            .map(|finding| SarifFinding::from_hygiene_finding(finding, None))
            .collect();
        write_sarif(&findings, repo, sarif, json)?;
    }
    Ok(0)
}

/// Write pretty JSON plus a newline to stdout.
pub(super) fn print_json<T: Serialize>(value: &T) -> Result<(), CliError> {
    let rendered = serde_json::to_string_pretty(value)?;
    write_stdout(&format!("{rendered}\n"))
}

pub(super) fn write_stdout(text: &str) -> Result<(), CliError> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()?;
    Ok(())
}
