//! Handlers for lifecycle, task, `nasca_check`, and `nasca_probe` tools.

use super::*;

/// `nasca_init`: initialize (or refresh) the workspace metadata.
pub fn run_init(configured_root: &Path, args: &InitArgs) -> Result<InitResult, ToolError> {
    let target = resolve_init_root(configured_root, args.repo.as_deref())?;
    let outcome = App::init_with_options(&target, args.repin).map_err(ToolError::from)?;
    init_result_from_app(outcome)
}

/// `nasca_discover`: run adapters and enqueue tasks.
pub fn run_discover(
    configured_root: &Path,
    args: &DiscoverArgs,
) -> Result<DiscoverSummary, ToolError> {
    let mut app = open_existing_workspace(configured_root)?;
    app.discover_with_options(
        &args.include,
        crate::app::DiscoverOptions::new()
            .with_include_tests(args.include_tests)
            .with_schemas(args.schemas.into()),
    )
    .map_err(ToolError::from)
}

/// `nasca_refresh`: reconcile the workspace with source changes since a ref.
pub fn run_refresh(
    configured_root: &Path,
    args: &RefreshArgs,
) -> Result<crate::app::RefreshSummary, ToolError> {
    let app = open_existing_workspace(configured_root)?;
    app.refresh(&crate::app::RefreshOptions {
        since: args.since.clone(),
        includes: args.include.clone(),
        include_tests: args.include_tests,
        schemas: args.schemas.into(),
        dry_run: args.dry_run,
        repin: args.repin,
    })
    .map_err(ToolError::from)
}

/// Validate a lease TTL supplied as an MCP tool argument.
pub(super) fn validate_lease_secs(lease_secs: i64) -> Result<(), ToolError> {
    if !(MIN_LEASE_TTL_SECS..=MAX_LEASE_TTL_SECS).contains(&lease_secs) {
        return Err(ToolError::new(
            "invalid_arguments",
            format!(
                "lease_secs must be between {MIN_LEASE_TTL_SECS} and \
                 {MAX_LEASE_TTL_SECS}, got {lease_secs}"
            ),
        ));
    }
    Ok(())
}

/// `nasca_next`: lease the next batch of tasks.
pub fn run_next(configured_root: &Path, args: &NextArgs) -> Result<NextBatch, ToolError> {
    let batch = args.batch;
    if batch == 0 {
        return Err(ToolError::new(
            "invalid_arguments",
            "batch must be at least 1",
        ));
    }
    validate_lease_secs(args.lease_secs)?;
    let mut app = open_existing_workspace(configured_root)?;
    app.next_with_lease(args.kind.map(TaskKind::from), batch, args.lease_secs)
        .map_err(ToolError::from)
}

/// `nasca_register_route`: citation-gated fallback route registration.
pub fn run_register_route(
    configured_root: &Path,
    args: &RegisterRouteArgs,
) -> Result<RegisterRouteResult, ToolError> {
    if args.start_line == 0 || args.end_line == 0 {
        return Err(ToolError::new(
            "invalid_arguments",
            "start_line and end_line must be at least 1",
        ));
    }
    if args.handler_start_line == Some(0) || args.handler_end_line == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "handler_start_line and handler_end_line must be at least 1",
        ));
    }
    let operation_citation = Citation {
        file: args.file.clone(),
        start_line: args.start_line,
        end_line: args.end_line,
        snippet: args.snippet.clone(),
    };
    let handler_citation = match (
        args.handler_file.as_ref(),
        args.handler_start_line,
        args.handler_end_line,
        args.handler_snippet.as_ref(),
    ) {
        (None, None, None, None) => None,
        (Some(file), Some(start_line), Some(end_line), Some(snippet)) => Some(Citation {
            file: file.clone(),
            start_line,
            end_line,
            snippet: snippet.clone(),
        }),
        _ => {
            return Err(ToolError::new(
                "invalid_arguments",
                "handler citation requires handler_file, handler_start_line, \
                 handler_end_line, and handler_snippet together",
            ));
        }
    };
    let input = RegisterRouteInput {
        method: args.method.clone(),
        path: args.path.clone(),
        transport: Some(args.transport.unwrap_or(TransportArg::Http).into()),
        operation_citation,
        handler_citation,
    };
    let mut app = open_existing_workspace(configured_root)?;
    app.register_route(&input).map_err(ToolError::from)
}

/// `nasca_submit`: validate a DraftFragment, verify citations, and store it.
pub fn run_submit(configured_root: &Path, args: &SubmitArgs) -> Result<SubmitResult, ToolError> {
    let payload = match &args.fragment {
        Value::String(text) => text.clone(),
        Value::Object(_) => serde_json::to_string(&args.fragment)
            .map_err(|err| ToolError::new("json_error", err.to_string()))?,
        _ => {
            return Err(ToolError::new(
                "invalid_arguments",
                "fragment must be a JSON object or a string containing a DraftFragment object",
            ));
        }
    };
    let mut app = open_existing_workspace(configured_root)?;
    app.submit(&args.claim_id, &payload)
        .map_err(ToolError::from)
}

/// `nasca_renew`: refresh the lease for tasks still claimed under a claim id.
pub fn run_renew(configured_root: &Path, args: &RenewArgs) -> Result<RenewResult, ToolError> {
    if let Some(lease_secs) = args.lease_secs {
        validate_lease_secs(lease_secs)?;
    }
    let mut app = open_existing_workspace(configured_root)?;
    app.renew(&args.claim_id, args.lease_secs)
        .map_err(ToolError::from)
}

/// `nasca_assemble`: emit `openapi.yaml` and `evidence.json`.
pub fn run_assemble(
    configured_root: &Path,
    args: &AssembleArgs,
) -> Result<AssembleResult, ToolError> {
    let out_dir = match args.out.as_deref() {
        Some(out) => {
            // Validate confinement against the configured root, then pass the
            // relative path through: `App::assemble_with_options` resolves it
            // against the canonical repository root.
            let _ = confine_relative_path(configured_root, out, "out")?;
            Some(PathBuf::from(out))
        }
        None => None,
    };
    let app = open_existing_workspace(configured_root)?;
    app.assemble_with_options(&crate::app::AssembleOptions {
        inline_evidence: args.inline_evidence,
        strict: args.strict,
        out_dir,
        title: args.title.clone(),
        api_version: args.api_version.clone(),
        servers: args.server.clone(),
        force: args.force,
        examples: args.examples,
    })
    .map_err(ToolError::from)
}

/// `nasca_check`: run `vimanam surface` hygiene checks and enqueue requeues.
///
/// The `vimanam` argument is restricted by `select_mcp_vimanam`; the
/// default binary is `policy.vimanam_bin`, then `NASCA_VIMANAM_BIN`, then
/// `vimanam`. A bare program name is resolved to an absolute path through
/// `crate::io::program_path::resolve_program_on_path`, skipping empty and
/// relative `PATH` entries.
pub fn run_check(
    configured_root: &Path,
    policy: &ServerPolicy,
    args: &CheckArgs,
) -> Result<CheckResult, ToolError> {
    if args.timeout_secs == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "timeout_secs must be at least 1",
        ));
    }
    let mut options = VimanamOptions::default();
    if let Some(spec) = args.spec.as_deref() {
        options = options.with_spec(confine_relative_path(configured_root, spec, "spec")?);
    }
    let mut configured: Vec<PathBuf> = policy.vimanam_bin.iter().cloned().collect();
    if let Some(env) = std::env::var_os(crate::io::vimanam::VIMANAM_BIN_ENV)
        && !env.to_string_lossy().trim().is_empty()
    {
        configured.push(PathBuf::from(env));
    }
    let program = select_mcp_vimanam(args.vimanam.as_deref(), &configured)?;
    let path_var = std::env::var_os("PATH");
    options = options.with_binary(crate::io::program_path::resolve_program_on_path(
        &program,
        path_var.as_deref(),
    ));
    if let Some(timeout_secs) = args.timeout_secs {
        options = options.with_timeout(std::time::Duration::from_secs(timeout_secs));
    }
    let app = open_existing_workspace(configured_root)?;
    app.check(&options).map_err(ToolError::from)
}

/// Result of `nasca_probe`: either a live probe run or a generated plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ProbeToolResult {
    /// Live probe execution result.
    Run(ProbeAppResult),
    /// Plan-from-spec generation result.
    Plan(ProbePlanResult),
}

/// `nasca_probe`: execute a probe plan, reconcile verdicts, and persist the
/// run, or generate a probe plan skeleton with `plan_from_spec: true`.
///
/// Remote probing over MCP needs the server-start flag
/// `nasca mcp --allow-remote-probes`; without it a call setting
/// `allow_remote` or `confirm_remote` is refused with `remote_not_permitted`
/// before the plan is read or any request is sent.
pub fn run_probe(
    configured_root: &Path,
    policy: &ServerPolicy,
    args: &ProbeArgs,
) -> Result<ProbeToolResult, ToolError> {
    if args.timeout_secs == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "timeout_secs must be at least 1",
        ));
    }
    if (args.negative && !args.plan_from_spec) || (args.seed.is_some() && !args.negative) {
        return Err(ToolError::new(
            "invalid_arguments",
            "negative needs plan_from_spec, and seed needs negative",
        ));
    }
    if args.plan_from_spec {
        if args.allow_remote
            || args.confirm_remote
            || args.check_unauthenticated
            || args.capture_examples
            || args.timeout_secs.is_some()
        {
            return Err(ToolError::new(
                "invalid_arguments",
                "plan_from_spec cannot be combined with allow_remote, confirm_remote, \
                 check_unauthenticated, capture_examples, or timeout_secs",
            ));
        }
        if let Some(config) = args.config.as_deref()
            && config != crate::cli::commands::DEFAULT_PROBE_CONFIG
        {
            return Err(ToolError::new(
                "invalid_arguments",
                "config cannot be combined with plan_from_spec; use out to choose the output path",
            ));
        }
        let out = match args.out.as_deref() {
            Some(out) => {
                let _ = confine_relative_path(configured_root, out, "out")?;
                Some(PathBuf::from(out))
            }
            None => None,
        };
        let app = open_existing_workspace(configured_root)?;
        let result = app
            .probe_plan_from_spec(&ProbePlanOptions {
                out,
                force: args.force,
                base_url: None,
                negative_seed: args.negative.then(|| args.seed.unwrap_or(0)),
            })
            .map_err(ToolError::from)?;
        return Ok(ProbeToolResult::Plan(result));
    }
    if (args.allow_remote || args.confirm_remote) && !policy.allow_remote_probes {
        return Err(ToolError::new(
            "remote_not_permitted",
            "remote probing over MCP is disabled: restart the server with \
             `nasca mcp --allow-remote-probes` to let allow_remote/confirm_remote take effect \
             (localhost probing needs neither)",
        ));
    }
    if args.out.is_some() || args.force {
        return Err(ToolError::new(
            "invalid_arguments",
            "out and force are only valid with plan_from_spec",
        ));
    }
    // Accept both advertised default (`Some("nasca.probe.toml")`) and an
    // explicit null/None for compatibility with callers that omit the field.
    let config = match args.config.as_deref().map(str::trim) {
        Some("") => {
            return Err(ToolError::new(
                "invalid_arguments",
                "config must not be empty",
            ));
        }
        Some(config) => config,
        None => crate::cli::commands::DEFAULT_PROBE_CONFIG,
    };
    let mut run = RunOptions::default();
    if let Some(secs) = args.timeout_secs {
        run.timeout = std::time::Duration::from_secs(secs);
    }
    run.check_unauthenticated = args.check_unauthenticated;
    let options = ProbeOptions {
        run,
        policy: BaseUrlPolicy::new(args.allow_remote, args.confirm_remote),
        capture_examples: args.capture_examples,
    };
    let mut app = open_existing_workspace(configured_root)?;
    app.probe(config, &options)
        .map(ProbeToolResult::Run)
        .map_err(ToolError::from)
}
