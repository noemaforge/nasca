use super::args::{
    Cli, Command, DiscoverProfileArg, ExportFormat, PortBriefProfileArg, PortCommand, ProfileArg,
};
use super::args_tools::PolicyCommand;
use super::cli_discovery::{
    print_discover_cli_human, print_register_command_human, run_discover_cli, run_register_command,
};
use super::cli_files::{
    print_register_file_human, run_changes_file_port, run_compare_files, run_port_brief_file,
    run_register_file, run_verify_files,
};
use super::cli_port::{
    print_compare_cli_human, print_port_brief_cli_human, run_changes_cli_port, run_compare_cli,
    run_port_brief_cli,
};
use super::cli_sqlite::{
    print_port_brief_sqlite_human, run_changes_sqlite_port, run_compare_sqlite,
    run_port_brief_sqlite, run_register_sqlite,
};
use super::cli_sse::{print_compare_sse_human, run_compare_sse};
use super::error::{CliError, resolve_repo};
use super::handlers::{
    evaluate_policy, export_source, html_writes_stdout, policy_cli_error, print_json,
    register_route_input, run_assemble, run_check_command, run_completions, run_discover,
    run_explain, run_init, run_mcp, run_next, run_policy_baseline, run_policy_check, run_probe,
    run_probe_plan_from_spec, run_refresh, run_register_route, run_renew, run_serve, run_submit,
    run_verify_command, sarif_writes_stdout, signing_cli_error, validate_html_stdout,
    validate_sarif_stdout, with_lock, write_output, write_sarif, write_stdout,
};
use super::render_reports::{
    print_claims_citations_human, print_doctor_human, print_policy_baseline_human,
    print_policy_human, print_policy_show_human, print_probe_human, print_probe_plan_human,
    print_register_route_human, print_report_human, print_verify_citations_human,
};
use super::render_workflow::{
    print_assemble_human, print_citations_human, print_discover_human, print_find_schema_human,
    print_init_human, print_next_human, print_refresh_human, print_renew_human, print_submit_human,
    print_usages_human,
};
use crate::app::{App, ProbeOptions, ProbePlanOptions};
use crate::doctor::DoctorOptions;
use crate::explain::ExplainQuery;
use crate::io::probe_runner::{BaseUrlPolicy, RunOptions};
use crate::io::store::{TaskKind, format_timestamp, unix_now};
use crate::policy::{Baseline, PolicyConfig, PolicyMetrics, git_head};
use crate::sarif::SarifFinding;
use std::path::Path;
use std::time::Duration;

/// Dispatch an already-parsed [`Cli`], returning the process exit code.
///
/// Most commands return `0` on success; `doctor` returns `1` when a check is a
/// hard failure and `verify-citations` returns `1` when any citation fails
/// (both print their full report without an error envelope). `verify-citations`
/// bad input returns `Err` with exit code `2`.
pub fn dispatch(cli: Cli) -> Result<i32, CliError> {
    let json = cli.json;
    let global_repo = cli.repo;
    match cli.command {
        Command::Init(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            let result = run_init(&repo, args.repin)?;
            if json {
                print_json(&result)?;
            } else {
                print_init_human(&result)?;
            }
        }
        Command::Discover(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            match args.profile {
                DiscoverProfileArg::Http => {
                    if args.out.is_some() {
                        return Err(CliError::with_exit_code(
                            "usage_error",
                            "--out requires --profile cli",
                            2,
                        ));
                    }
                    let summary =
                        run_discover(&repo, &args.include, args.include_tests, args.schemas)?;
                    if json {
                        print_json(&summary)?;
                    } else {
                        print_discover_human(&summary)?;
                    }
                }
                DiscoverProfileArg::Cli => {
                    if !args.include.is_empty() {
                        return Err(CliError::with_exit_code(
                            "usage_error",
                            "--include is only supported with --profile http",
                            2,
                        ));
                    }
                    let output = run_discover_cli(&repo, args.out.as_deref(), args.include_tests)?;
                    if json {
                        print_json(&output)?;
                    } else {
                        print_discover_cli_human(&output)?;
                    }
                }
            }
        }
        Command::Refresh(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let summary = run_refresh(&repo, &args)?;
            if json {
                print_json(&summary)?;
            } else {
                print_refresh_human(&summary)?;
            }
        }
        Command::Changes(args) => {
            let args = *args;
            let repo = resolve_repo(global_repo.as_deref(), None);
            let Some(profile) = args.profile.to_http_profile() else {
                return match args.profile {
                    ProfileArg::FilePort => {
                        let report = run_changes_file_port(&repo, &args)?;
                        if json {
                            print_json(&report)?;
                        } else {
                            write_stdout(&report.render_human())?;
                        }
                        Ok(report.exit_code)
                    }
                    ProfileArg::SqlitePort => {
                        let report = run_changes_sqlite_port(&repo, &args)?;
                        if json {
                            print_json(&report)?;
                        } else {
                            write_stdout(&report.render_human())?;
                        }
                        Ok(report.exit_code)
                    }
                    ProfileArg::CliPort => {
                        let report = run_changes_cli_port(&repo, &args)?;
                        if json {
                            print_json(&report)?;
                        } else {
                            write_stdout(&report.render_human())?;
                        }
                        Ok(report.exit_code)
                    }
                    _ => unreachable!("to_http_profile returned None only for non-HTTP profiles"),
                };
            };
            if args.contract_a.is_some() || args.contract_b.is_some() {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--contract-a and --contract-b require --profile file-port or --profile sqlite-port",
                    2,
                ));
            }
            if args.ledger_mode.is_some() {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--ledger-mode requires --profile sqlite-port",
                    2,
                ));
            }
            if args.port_source.is_some() && args.spec_b.is_none() {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--port-source requires --spec-b with --profile port",
                    2,
                ));
            }
            if args.from_contract.is_some()
                || args.to_contract.is_some()
                || args.from_evidence.is_some()
                || args.to_evidence.is_some()
            {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--from-contract, --to-contract, --from-evidence, and --to-evidence require --profile cli-port",
                    2,
                ));
            }
            if profile == crate::changes::ChangeProfile::Standard
                && (args.allow_added
                    || args.allow_missing
                    || args.skip_evidence
                    || args.accept_fingerprint_skew.is_some()
                    || args.briefs.is_some()
                    || args.port_source.is_some())
            {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--allow-added, --allow-missing, --skip-evidence, --accept-fingerprint-skew, --briefs, and --port-source require --profile port",
                    2,
                ));
            }
            if profile == crate::changes::ChangeProfile::Standard && args.sarif.is_some() {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "changes --sarif requires --profile port; standard-profile findings have no SARIF mapping",
                    2,
                ));
            }
            validate_sarif_stdout(args.sarif.as_deref(), json)?;
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            let from = args.from.unwrap_or_default();
            let to = args
                .to
                .unwrap_or_else(|| crate::changes::DEFAULT_TO_REF.to_owned());
            let mut options = crate::changes::ChangesOptions::new(from, to).with_profile(profile);
            if let Some(spec) = args.spec {
                options = options.with_spec(spec);
            }
            if let (Some(spec_a), Some(spec_b)) = (args.spec_a, args.spec_b) {
                options = options.with_plain_specs(spec_a, spec_b);
            }
            if let Some(evidence_a) = args.evidence_a {
                options = options.with_evidence_a(evidence_a);
            }
            if let Some(evidence_b) = args.evidence_b {
                options = options.with_evidence_b(evidence_b);
            }
            if let Some(vimanam) = args.vimanam {
                options = options.with_vimanam(vimanam);
            }
            options = options
                .with_allow_added(args.allow_added)
                .with_allow_missing(args.allow_missing)
                .with_skip_evidence(args.skip_evidence);
            if let Some(skew) = args.accept_fingerprint_skew {
                options = options.with_accept_fingerprint_skew(skew);
            }
            if let Some(briefs) = args.briefs {
                options = options.with_briefs(briefs);
            }
            if let Some(port_source) = args.port_source {
                options = options.with_port_source(port_source);
            }
            let report = crate::changes::run(&repo, &options)
                .map_err(|err| CliError::new(err.code(), err.to_string()))?;
            if let Some(path) = &args.sarif {
                write_sarif(
                    &SarifFinding::all_from_port_at(&report, &repo),
                    &repo,
                    path,
                    json,
                )?;
            }
            if !sarif_stdout {
                if json {
                    print_json(&report)?;
                } else {
                    write_stdout(&report.render_markdown())?;
                }
            }
            return Ok(report.exit_code());
        }
        Command::Next(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let kind = args.kind.map(TaskKind::from);
            let batch = run_next(&repo, kind, args.batch, args.lease_secs)?;
            if json {
                print_json(&batch)?;
            } else {
                print_next_human(&batch, kind)?;
            }
        }
        Command::Submit(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_submit(&repo, &args.file, &args.claim_id)?;
            if json {
                print_json(&result)?;
            } else {
                print_submit_human(&result)?;
            }
        }
        Command::Renew(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_renew(&repo, &args.claim_id, args.lease_secs)?;
            if json {
                print_json(&result)?;
            } else {
                print_renew_human(&result)?;
            }
        }
        Command::Verify(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            if let Some(bundle) = &args.bundle {
                let keys = args
                    .trusted_keys
                    .unwrap_or_else(|| repo.join(crate::signing::TRUSTED_KEYS_FILENAME));
                let report =
                    crate::signing::verify_bundle(bundle, &keys).map_err(signing_cli_error)?;
                if json {
                    print_json(&report)?;
                } else {
                    write_stdout(&report.render())?;
                }
                return Ok(report.exit_code);
            }
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            return with_lock(&repo, args.locked, json, sarif_stdout, |lock| {
                run_verify_command(&repo, &args, json, lock)
            });
        }
        Command::Lock(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let lock = crate::lock::write(&repo, args.spec.as_deref(), args.evidence.as_deref())
                .map_err(|err| CliError::new(err.code(), err.to_string()))?;
            if json {
                print_json(&lock)?;
            } else {
                write_stdout(&format!(
                    "wrote {}: {} and {}\n",
                    repo.join(crate::lock::LOCK_FILENAME).display(),
                    lock.spec.path,
                    lock.evidence.path
                ))?;
            }
        }
        Command::Keygen(args) => {
            let key = crate::signing::SecretKey::generate(&args.out).map_err(signing_cli_error)?;
            if json {
                print_json(&serde_json::json!({
                    "secret_key_file": args.out,
                    "key_id": key.id(),
                    "public_key": key.public_key(),
                }))?;
            } else {
                write_stdout(&format!(
                    "wrote the secret key {} to {}; keep it out of version control\n\n\
                     To trust it, add this to {} in the consuming repository:\n\n\
                     [[key]]\npublic_key = \"{}\"\n",
                    key.id(),
                    args.out.display(),
                    crate::signing::TRUSTED_KEYS_FILENAME,
                    key.public_key()
                ))?;
            }
        }
        Command::VerifyCitations(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let options =
                crate::verify_citations::VerifyCitationsOptions::new(args.claims, args.rev)
                    .with_max_span(args.max_span)
                    .with_ignore_indent(args.ignore_indent)
                    .with_per_claim_errors(args.per_claim_errors)
                    .with_relocate_across_files(args.relocate_across_files)
                    .with_from(args.from)
                    .with_relocation_limit(args.relocation_limit as usize)
                    .with_max_file_bytes(args.max_file_bytes);
            let report = crate::verify_citations::run(&repo, &options).map_err(|err| {
                CliError::with_exit_code(err.code(), err.to_string(), err.exit_code())
            })?;
            if json {
                print_json(&report)?;
            } else {
                print_verify_citations_human(&report)?;
            }
            return Ok(report.exit_code);
        }
        Command::FindSchema(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let query = crate::query::FindSchemaQuery {
                schema: args
                    .schema
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                property: args
                    .property
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                schema_type: args
                    .schema_type
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                format: args
                    .format
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                grade: args
                    .grade
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                observed: args.observed.then_some(true),
                limit: args.limit.min(crate::query::MAX_QUERY_LIMIT),
                offset: args.offset,
            };
            let app = App::open(&repo)?;
            let result = crate::query::find_schemas(&app, &query)?;
            if json {
                print_json(&result)?;
            } else {
                print_find_schema_human(&result)?;
            }
        }
        Command::Usages(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let mut targets = Vec::new();
            for value in [args.schema, args.pointer, args.target] {
                if let Some(value) = value
                    && !value.trim().is_empty()
                {
                    targets.push(value.trim().to_owned());
                }
            }
            targets.sort();
            targets.dedup();
            let target = match targets.len() {
                0 => {
                    return Err(CliError::with_exit_code(
                        "usage_error",
                        "one of --schema, --pointer, or --target is required",
                        2,
                    ));
                }
                1 => targets.remove(0),
                _ => {
                    return Err(CliError::with_exit_code(
                        "usage_error",
                        "pass only one of --schema, --pointer, or --target",
                        2,
                    ));
                }
            };
            let query = crate::query::UsagesQuery {
                target,
                limit: args.limit.min(crate::query::MAX_QUERY_LIMIT),
                offset: args.offset,
            };
            let app = App::open(&repo)?;
            let result = crate::query::usages(&app, &query)?;
            if json {
                print_json(&result)?;
            } else {
                print_usages_human(&result)?;
            }
        }
        Command::Citations(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let lines = match args.lines.as_deref() {
                Some(raw) => Some(
                    crate::query::parse_line_range(raw)
                        .map_err(|message| CliError::with_exit_code("usage_error", message, 2))?,
                ),
                None => None,
            };
            if let Some(claims) = args.claims {
                let mut options = crate::citations::ClaimsCitationsOptions::new(claims);
                options.file = args
                    .file
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty());
                options.lines = lines;
                options.changed = args
                    .changed
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty());
                options.context = args.context;
                options.limit = args.limit;
                options.offset = args.offset;
                let report = crate::citations::run_claims(&repo, &options).map_err(|err| {
                    CliError::with_exit_code(err.code(), err.to_string(), err.exit_code())
                })?;
                if json {
                    print_json(&report)?;
                } else {
                    print_claims_citations_human(&report)?;
                }
                return Ok(0);
            }
            if args.changed.is_some() || args.context.is_some() {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--changed and --context require --claims",
                    2,
                ));
            }
            let Some(file) = args
                .file
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
            else {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--file is required for workspace citations (or pass --claims PATH)",
                    2,
                ));
            };
            let query = crate::query::CitationsQuery {
                file,
                line_start: lines.map(|(start, _)| start),
                line_end: lines.map(|(_, end)| end),
                limit: args.limit.min(crate::query::MAX_QUERY_LIMIT),
                offset: args.offset,
            };
            let app = App::open(&repo)?;
            let result = crate::query::citations(&app, &query)?;
            if json {
                print_json(&result)?;
            } else {
                print_citations_human(&result)?;
            }
        }
        Command::Assemble(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_assemble(&repo, &args)?;
            if json {
                print_json(&result)?;
            } else {
                print_assemble_human(&result)?;
            }
        }
        Command::Check(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            return with_lock(&repo, args.locked, json, sarif_stdout, |lock| {
                run_check_command(&repo, &args, json, lock)
            });
        }
        Command::RegisterRoute(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let input = register_route_input(args)?;
            let result = run_register_route(&repo, &input)?;
            if json {
                print_json(&result)?;
            } else {
                print_register_route_human(&result)?;
            }
        }
        Command::RegisterCommand(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_register_command(&repo, &args)?;
            if json {
                print_json(&result)?;
            } else {
                print_register_command_human(&result)?;
            }
        }
        Command::RegisterFile(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_register_file(&repo, &args)?;
            let exit_code = result.exit_code;
            if json {
                print_json(&result)?;
            } else {
                print_register_file_human(&result)?;
            }
            return Ok(exit_code);
        }
        Command::RegisterSqlite(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_register_sqlite(&repo, &args)?;
            if json {
                print_json(&result)?;
            } else {
                write_stdout(&result.render_human())?;
            }
            return Ok(result.exit_code);
        }
        Command::Report(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            validate_sarif_stdout(args.sarif.as_deref(), json)?;
            validate_html_stdout(args.html.as_deref(), args.sarif.as_deref(), json)?;
            let app = App::open(&repo)?;
            let report = app.report()?;
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            let html_stdout = html_writes_stdout(args.html.as_deref());
            if !sarif_stdout && !html_stdout {
                if json {
                    print_json(&report)?;
                } else {
                    print_report_human(&report)?;
                }
            }
            let verify = if args.sarif.is_some() || args.write_baseline {
                Some(app.verify()?)
            } else {
                None
            };
            if let Some(sarif) = &args.sarif {
                let verify = verify
                    .as_ref()
                    .ok_or_else(|| CliError::new("internal_error", "verify result missing"))?;
                let mut findings = app.sarif_findings()?;
                findings.extend(
                    verify
                        .stale
                        .iter()
                        .map(|stale| SarifFinding::from_stale(stale, false)),
                );
                findings.extend(
                    verify
                        .observed_resets
                        .iter()
                        .map(SarifFinding::from_observed_reset),
                );
                // The default policy is empty when nasca.toml is absent, so
                // this is read-only in every workspace and adds violations
                // only when a policy is configured (issue #111).
                let (policy, _) = PolicyConfig::load_optional(&repo, args.policy.as_deref())
                    .map_err(policy_cli_error)?;
                let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
                let policy_report =
                    evaluate_policy(&repo, &policy, args.baseline.as_deref(), metrics)?;
                findings.extend(
                    policy_report
                        .violations
                        .iter()
                        .map(SarifFinding::from_policy_violation),
                );
                write_sarif(&findings, &repo, sarif, json)?;
            }
            if let Some(html) = &args.html {
                let explorer = app.evidence_explorer(&report)?;
                let rendered = crate::explorer::render_html(&explorer, &report).map_err(|err| {
                    CliError::new(
                        "internal_error",
                        format!("failed to render HTML report: {err}"),
                    )
                })?;
                write_output(&rendered, &repo, html)?;
            }
            if args.write_baseline {
                let (policy, _) = PolicyConfig::load_optional(&repo, args.policy.as_deref())
                    .map_err(policy_cli_error)?;
                let metrics = PolicyMetrics::from_report(
                    &report,
                    verify.as_ref().map_or(0, |verify| verify.stale.len()),
                );
                let location = policy.baseline_location(&repo, args.baseline.as_deref());
                let baseline = Baseline::new(
                    git_head(app.repo_root().unwrap_or(&repo)),
                    format_timestamp(unix_now()),
                    env!("CARGO_PKG_VERSION"),
                    metrics,
                );
                baseline.write(&location.path).map_err(policy_cli_error)?;
                if !json && !sarif_stdout && !html_stdout {
                    write_stdout(&format!("baseline written: {}\n", location.path.display()))?;
                }
            }
        }
        Command::Policy(args) => match args.command {
            PolicyCommand::Check(args) => {
                let repo = resolve_repo(global_repo.as_deref(), None);
                validate_sarif_stdout(args.sarif.as_deref(), json)?;
                let (report, path) =
                    run_policy_check(&repo, args.policy.as_deref(), args.baseline.as_deref())?;
                let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
                if !sarif_stdout {
                    if json {
                        print_json(&report)?;
                    } else {
                        print_policy_human(&report, &path)?;
                    }
                }
                if let Some(sarif) = &args.sarif {
                    let findings: Vec<SarifFinding> = report
                        .violations
                        .iter()
                        .map(SarifFinding::from_policy_violation)
                        .collect();
                    write_sarif(&findings, &repo, sarif, json)?;
                }
                if !report.passed {
                    return Ok(1);
                }
            }
            PolicyCommand::Show(args) => {
                let repo = resolve_repo(global_repo.as_deref(), None);
                let (policy, path) =
                    PolicyConfig::load(&repo, args.policy.as_deref()).map_err(policy_cli_error)?;
                if json {
                    print_json(&policy)?;
                } else {
                    print_policy_show_human(&policy, &path)?;
                }
            }
            PolicyCommand::Baseline(args) => {
                let repo = resolve_repo(global_repo.as_deref(), None);
                let (baseline, path) =
                    run_policy_baseline(&repo, args.policy.as_deref(), args.baseline.as_deref())?;
                if json {
                    print_json(&baseline)?;
                } else {
                    print_policy_baseline_human(&baseline, &path)?;
                }
            }
        },
        Command::Explain(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let mut query = ExplainQuery::new(args.target.join(" "));
            if let Some(kind) = args.kind {
                query = query.with_element_kind(kind);
            }
            let explanation = run_explain(&repo, &query)?;
            if json {
                print_json(&explanation)?;
            } else {
                write_stdout(&crate::explain::render_human(&explanation))?;
            }
        }
        Command::Demo(args) => {
            let report = crate::demo::run(crate::demo::DemoOptions {
                keep: args.keep,
                json,
            })
            .map_err(|err| CliError::new("demo_error", err.to_string()))?;
            if json {
                print_json(&report)?;
            } else {
                write_stdout(&report.render_human())?;
            }
        }
        Command::Doctor(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let options = DoctorOptions {
                vimanam: args.vimanam,
            };
            let report = crate::doctor::diagnose(&repo, &options);
            if json {
                print_json(&report)?;
            } else {
                print_doctor_human(&report)?;
            }
            if report.has_failures() {
                return Ok(1);
            }
        }
        Command::ReviewSecurity(args) => {
            use crate::security_review::{Rules, SecurityReviewError};
            validate_sarif_stdout(args.sarif.as_deref(), json)?;
            if args.out.as_deref() == Some(Path::new("-")) {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--out takes a file; --json prints the report",
                    2,
                ));
            }
            let repo = resolve_repo(global_repo.as_deref(), None);
            let failed = |err: SecurityReviewError| match err {
                SecurityReviewError::Export(crate::export::ExportError::App(err)) => {
                    CliError::from(err)
                }
                other => CliError::new(other.code(), other.to_string()),
            };
            let rules = Rules::load(&repo, args.overrides.as_deref()).map_err(failed)?;
            let source = export_source(args.spec, args.evidence, &repo);
            let report = crate::security_review::run(&source, &rules).map_err(failed)?;
            if let Some(out) = &args.out {
                let rendered = serde_json::to_string_pretty(&report)? + "\n";
                write_output(&rendered, &repo, out)?;
            }
            if let Some(path) = &args.sarif {
                write_sarif(&report.sarif(), &repo, path, json)?;
            }
            if json {
                print_json(&report)?;
            } else if !sarif_writes_stdout(args.sarif.as_deref()) {
                write_stdout(&report.human())?;
            }
        }
        Command::Export(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let out = args.out.map(|out| match args.spec {
                Some(_) => out,
                None => repo.join(out),
            });
            let source = export_source(args.spec, args.evidence, &repo);
            let usage = |message: &str| CliError::with_exit_code("usage_error", message, 2);
            if args.format == ExportFormat::Agent {
                if out.is_some() || args.sign_key.is_some() {
                    return Err(usage(
                        "--format agent writes to stdout; --out and --sign-key are for a bundle",
                    ));
                }
                let view = crate::context::run(&source, args.budget).map_err(|err| match err {
                    crate::context::ContextError::Export(crate::export::ExportError::App(err)) => {
                        CliError::from(err)
                    }
                    other => CliError::new(other.code(), other.to_string()),
                })?;
                if json {
                    print_json(&view)?;
                } else {
                    write_stdout(&view.markdown)?;
                }
                return Ok(0);
            }
            if args.budget.is_some() {
                return Err(usage("--budget is for --format agent"));
            }
            let out = out.ok_or_else(|| {
                usage("the following required argument was not provided: --out <DIR>")
            })?;
            let key = args
                .sign_key
                .as_deref()
                .map(crate::signing::SecretKey::read)
                .transpose()
                .map_err(signing_cli_error)?;
            let result =
                crate::export::run(&source, &out, key.as_ref()).map_err(|err| match err {
                    crate::export::ExportError::App(err) => CliError::from(err),
                    other => CliError::new(other.code(), other.to_string()),
                })?;
            if json {
                print_json(&result)?;
            } else {
                write_stdout(&format!(
                    "wrote {} files for {} operation(s) and {} element(s) to {}\n",
                    result.files.len(),
                    result.operations,
                    result.elements,
                    result.out_dir.display()
                ))?;
            }
        }
        Command::Port(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let probe_error =
                |err: crate::port_probe::PortProbeError| CliError::new(err.code(), err.to_string());
            match args.command {
                PortCommand::CheckPlan(args) => {
                    let check = crate::port_probe::check_plan(&args.config, &args.spec)
                        .map_err(probe_error)?;
                    if json {
                        print_json(&check)?;
                    } else {
                        write_stdout(&check.render())?;
                    }
                    return Ok(i32::from(!check.compatible));
                }
                PortCommand::CompareProbes(args) => {
                    let comparison = crate::port_probe::compare_probes(&args.original, &args.port)
                        .map_err(probe_error)?;
                    if json {
                        print_json(&comparison)?;
                    } else {
                        write_stdout(&comparison.render())?;
                    }
                }
                PortCommand::CompareCli(args) => {
                    let output = run_compare_cli(&repo, &args)?;
                    let exit_code = i32::from(!output.report.all_passed);
                    if json {
                        print_json(&output)?;
                    } else {
                        print_compare_cli_human(&output)?;
                    }
                    return Ok(exit_code);
                }
                PortCommand::CompareSse(args) => {
                    let output = run_compare_sse(&repo, &args)?;
                    let exit_code = i32::from(!output.report.all_passed);
                    if json {
                        print_json(&output)?;
                    } else {
                        print_compare_sse_human(&output)?;
                    }
                    return Ok(exit_code);
                }
                PortCommand::VerifyFiles(args) => {
                    let report = run_verify_files(&repo, &args)?;
                    let exit_code = report.exit_code;
                    if json {
                        print_json(&report)?;
                    } else {
                        write_stdout(&report.render_human())?;
                    }
                    return Ok(exit_code);
                }
                PortCommand::CompareFiles(args) => {
                    let report = run_compare_files(&repo, &args)?;
                    let exit_code = report.exit_code;
                    if json {
                        print_json(&report)?;
                    } else {
                        write_stdout(&report.render_human())?;
                    }
                    return Ok(exit_code);
                }
                PortCommand::CompareSqlite(args) => {
                    let report = run_compare_sqlite(&repo, &args)?;
                    if json {
                        print_json(&report)?;
                    } else {
                        write_stdout(&report.render_human())?;
                    }
                    return Ok(report.exit_code);
                }
                PortCommand::Brief(args) => match args.profile {
                    PortBriefProfileArg::Http => {
                        if args.contract.is_some()
                            || args.source.is_some()
                            || !args.commands.is_empty()
                        {
                            return Err(CliError::with_exit_code(
                                "usage_error",
                                "--contract, --source, and --commands require --profile cli",
                                2,
                            ));
                        }
                        let out_arg = args.out.ok_or_else(|| {
                            CliError::with_exit_code(
                                "usage_error",
                                "the following required argument was not provided: --out <DIR>",
                                2,
                            )
                        })?;
                        let out = if out_arg.is_absolute() {
                            out_arg
                        } else {
                            repo.join(out_arg)
                        };
                        let options = crate::brief::BriefOptions {
                            out,
                            operations: args.operations,
                            probe_steps: args.probe_steps,
                            sign_key: args.sign_key,
                        };
                        let result =
                            crate::brief::run(&repo, &options).map_err(|err| match err {
                                crate::brief::BriefError::App(err) => CliError::from(err),
                                other => CliError::new(other.code(), other.to_string()),
                            })?;
                        if json {
                            print_json(&result)?;
                        } else {
                            write_stdout(&format!(
                                "wrote {} files for {} operation(s) to {}\nshared schemas: {}\n",
                                result.files,
                                result.manifest.operations.len(),
                                result.out_dir.display(),
                                result.shared_schemas
                            ))?;
                        }
                    }
                    PortBriefProfileArg::Cli => {
                        let result = run_port_brief_cli(&repo, &args)?;
                        if json {
                            print_json(&result)?;
                        } else {
                            print_port_brief_cli_human(&result)?;
                        }
                    }
                    PortBriefProfileArg::File => {
                        let result = run_port_brief_file(&repo, &args)?;
                        if json {
                            print_json(&result)?;
                        } else {
                            write_stdout(&result.markdown)?;
                        }
                    }
                    PortBriefProfileArg::Sqlite => {
                        let result = run_port_brief_sqlite(&repo, &args)?;
                        if json {
                            print_json(&result)?;
                        } else {
                            print_port_brief_sqlite_human(&result)?;
                        }
                    }
                },
            }
        }
        Command::Probe(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            if args.plan_from_spec {
                let options = ProbePlanOptions {
                    out: args.out,
                    force: args.force,
                    base_url: None,
                    negative_seed: args.negative.then(|| args.seed.unwrap_or(0)),
                };
                let result = run_probe_plan_from_spec(&repo, &options)?;
                if json {
                    print_json(&result)?;
                } else {
                    print_probe_plan_human(&result)?;
                }
            } else {
                let mut run = RunOptions::default();
                if let Some(secs) = args.timeout_secs {
                    run.timeout = Duration::from_secs(secs);
                }
                run.check_unauthenticated = args.check_unauthenticated;
                let options = ProbeOptions {
                    run,
                    policy: BaseUrlPolicy::new(args.allow_remote, args.confirm_remote),
                    capture_examples: args.capture_examples,
                };
                let result = run_probe(&repo, &args.config, &options)?;
                if json {
                    print_json(&result)?;
                } else {
                    print_probe_human(&result)?;
                }
            }
        }
        Command::Mcp(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let policy = crate::mcp::tools::ServerPolicy {
                allow_remote_probes: args.allow_remote_probes,
                vimanam_bin: args.vimanam_bin,
            };
            run_mcp(&repo, policy)?;
        }
        Command::Serve(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            run_serve(&repo, args)?;
        }
        Command::Completions(args) => {
            run_completions(args.shell)?;
        }
    }
    Ok(0)
}
