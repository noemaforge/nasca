//! Public probe-plan generation entry points.

use super::*;

/// Generate a probe plan using [`DEFAULT_PROBE_BASE_URL`].
pub fn generate_probe_plan(
    routes: &[RouteFragment],
    schemas: &BTreeMap<String, SchemaFragment>,
) -> Result<GeneratedProbePlan, ProbeError> {
    generate_probe_plan_with_base_url(routes, schemas, DEFAULT_PROBE_BASE_URL)
}

/// Generate a probe plan with an explicit `base_url`.
///
/// The base URL is validated against the localhost-only safety lock, so
/// generated plans never silently target a remote host.
pub fn generate_probe_plan_with_base_url(
    routes: &[RouteFragment],
    schemas: &BTreeMap<String, SchemaFragment>,
    base_url: &str,
) -> Result<GeneratedProbePlan, ProbeError> {
    generate_probe_plan_with_negatives(routes, schemas, base_url, None)
}

/// Generate a probe plan, with negative steps when a seed for their invalid
/// values is given. The same routes and options give the same document.
pub fn generate_probe_plan_with_negatives(
    routes: &[RouteFragment],
    schemas: &BTreeMap<String, SchemaFragment>,
    base_url: &str,
    negative: Option<&NegativePlan>,
) -> Result<GeneratedProbePlan, ProbeError> {
    let negative_seed = negative.map(|options| options.seed);
    validate_base_url(base_url, BaseUrlPolicy::LOCAL_ONLY)?;

    let auth = verified_auth_block(routes)?;

    let mut sorted_routes: Vec<&RouteFragment> = routes
        .iter()
        .filter(|route| !is_static_fallback_route(route))
        .collect();
    sorted_routes.sort_by(|a, b| {
        (a.path.as_str(), method_rank(a.method), a.method.as_str()).cmp(&(
            b.path.as_str(),
            method_rank(b.method),
            b.method.as_str(),
        ))
    });
    let mut seen_operations = BTreeSet::new();
    sorted_routes.retain(|route| {
        seen_operations.insert((route.method.as_str().to_owned(), route.path.clone()))
    });

    if sorted_routes.is_empty() {
        return Err(invalid_plan(
            "cannot generate probe plan: the assembled spec has no route operations",
        ));
    }

    let mut ops: Vec<PendingOp<'_>> = Vec::with_capacity(sorted_routes.len());
    for route in sorted_routes {
        ops.push(build_pending_op(route, schemas)?);
    }

    // Fixed-point chain resolution: a GET becomes ready once every path
    // placeholder is satisfied by an already-ready provider.
    let mut ready: BTreeSet<usize> = BTreeSet::new();
    loop {
        let mut changed = false;
        for idx in 0..ops.len() {
            if ready.contains(&idx) {
                continue;
            }
            let op = &ops[idx];
            if op.route.method != Method::Get || op.route.transport != Transport::Http {
                continue;
            }
            if !op.required_non_path.is_empty() || !op.unmatched_declared_path.is_empty() {
                continue;
            }
            if op
                .placeholders
                .iter()
                .any(|placeholder| placeholder.unsupported.is_some())
            {
                continue;
            }
            let all_resolved = op
                .placeholders
                .iter()
                .all(|placeholder| find_provider(idx, placeholder, &ops, &ready).is_some());
            if all_resolved {
                ready.insert(idx);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Resolve provider edges for every operation (active and commented) so
    // commented state-changing steps can reuse an active chain variable.
    let mut provider_edges: Vec<Vec<usize>> = vec![Vec::new(); ops.len()];
    let mut resolved_providers: Vec<Vec<Option<usize>>> = vec![Vec::new(); ops.len()];
    for (idx, op) in ops.iter().enumerate() {
        for placeholder in &op.placeholders {
            let provider = find_provider(idx, placeholder, &ops, &ready);
            resolved_providers[idx].push(provider);
            if let Some(provider_idx) = provider
                && provider_idx != idx
            {
                provider_edges[idx].push(provider_idx);
            }
        }
    }

    // Assign deterministic unique variable names for colliding placeholder
    // identities before computing saves/rendered paths/comments. Placeholders
    // that represent the same parameter identity against the same provider and
    // candidate keep sharing one variable; distinct raw identities sharing a
    // base name get stable `_2`, `_3`, ... suffixes.
    assign_unique_placeholder_vars(&mut ops, &resolved_providers);

    // Compute save maps for provider steps from every resolved placeholder.
    let mut provider_saves: BTreeMap<usize, BTreeMap<String, String>> = BTreeMap::new();
    for (idx, op) in ops.iter().enumerate() {
        for (placeholder_idx, placeholder) in op.placeholders.iter().enumerate() {
            let Some(provider_idx) = resolved_providers[idx][placeholder_idx] else {
                continue;
            };
            let provider = &ops[provider_idx];
            if let Some(candidate) = chosen_id_candidate(provider, &placeholder.param_name) {
                provider_saves
                    .entry(provider_idx)
                    .or_default()
                    .entry(placeholder.var_name.clone())
                    .or_insert_with(|| candidate.path.clone());
            }
        }
    }

    let mut names = StepNames::default();
    let mut rendered_steps: Vec<RenderedStep> = Vec::with_capacity(ops.len());
    for (idx, op) in ops.iter().enumerate() {
        let active = ready.contains(&idx);
        let name = names.next_name(&step_slug(op.route.method, &op.route.path));
        let path = render_step_path(&op.route.path, &op.placeholders);

        let mut comments = Vec::new();
        let mut unresolved_placeholders = Vec::new();
        for (placeholder_idx, placeholder) in op.placeholders.iter().enumerate() {
            if resolved_providers[idx][placeholder_idx].is_none() {
                unresolved_placeholders.push(placeholder.var_name.clone());
            }
        }
        if !active {
            if op.route.method != Method::Get {
                comments.push(format!(
                    "Inactive by default: {} changes server state. Review before uncommenting.",
                    op.route.method.as_str()
                ));
            }
            if op.route.transport != Transport::Http {
                comments.push(format!(
                    "TODO: transport `{}` is not supported by the HTTP probe runner.",
                    op.route.transport.as_str()
                ));
            }
            for placeholder in &op.placeholders {
                if let Some(segment) = &placeholder.unsupported {
                    comments.push(format!(
                        "TODO: unsupported path placeholder `{segment}`; replace it with a \
                         concrete value or a supported placeholder form before uncommenting."
                    ));
                }
            }
            if !op.required_non_path.is_empty() || !op.unmatched_declared_path.is_empty() {
                let mut required = op.required_non_path.clone();
                required.extend(
                    op.unmatched_declared_path
                        .iter()
                        .map(|name| format!("{name} (path)")),
                );
                comments.push(format!(
                    "TODO: supply required parameters before uncommenting: {}.",
                    required.join(", ")
                ));
            }
            if !unresolved_placeholders.is_empty() {
                let placeholders = unresolved_placeholders
                    .iter()
                    .map(|var| format!("{{{{{var}}}}}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                comments.push(format!(
                    "TODO: provide values for unresolved path parameter placeholder(s) {placeholders}; \
                     save them in an earlier step or replace them with concrete values."
                ));
            }
            if comments.is_empty() {
                comments.push(
                    "TODO: this step was not ready to run unedited; review before uncommenting."
                        .to_owned(),
                );
            }
        }

        let json = if op.route.method != Method::Get {
            op.route
                .request_body
                .as_ref()
                .map(|body| request_body_example(body, schemas))
                .transpose()?
        } else {
            None
        };

        let mut save = provider_saves.get(&idx).cloned().unwrap_or_default();
        if let Some(candidate) = op.response_ids.first() {
            let self_var = self_save_var(op.resource.as_deref(), &candidate.field);
            if is_valid_identifier(&self_var)
                && !op
                    .placeholders
                    .iter()
                    .any(|placeholder| placeholder.var_name == self_var)
            {
                save.entry(self_var)
                    .or_insert_with(|| candidate.path.clone());
            }
        }

        rendered_steps.push(RenderedStep {
            active,
            name,
            method: op.route.method.as_str().to_owned(),
            path,
            json,
            expect_status: op.expect_status.clone(),
            save,
            comments,
            operation_path: op.route.path.clone(),
            headers: BTreeMap::new(),
            negative: None,
        });
    }

    let mut uncovered = Vec::new();
    if let Some(options) = negative {
        let mut known: BTreeSet<KnownRoute> = options.known_routes.iter().cloned().collect();
        for route in routes {
            // The contract spells a route without its constraints. Add it only
            // when the source spelling is not known.
            let method = route.method.as_str();
            let is_known = known.iter().any(|known| {
                known.method == method && normalize_path_template(&known.path).path == route.path
            });
            if !is_known {
                known.insert(KnownRoute {
                    method: method.to_owned(),
                    path: route.path.clone(),
                    excluded: false,
                });
            }
        }
        for (idx, op) in ops.iter().enumerate() {
            let (path, json) = (
                rendered_steps[idx].path.clone(),
                rendered_steps[idx].json.clone(),
            );
            let base = BaseRequest {
                route: op.route,
                path: &path,
                segments: op
                    .placeholders
                    .iter()
                    .map(|placeholder| (placeholder.param_name.as_str(), placeholder.segment_index))
                    .collect(),
                json: json.as_ref(),
                auth_header: auth.as_ref().map(|auth| auth.header.as_str()),
            };
            let made = invalid_requests(options.seed, &base, schemas);
            let operation = format!("{} {}", op.route.method.as_str(), op.route.path);
            uncovered.extend(
                made.uncovered
                    .iter()
                    .map(|what| format!("{operation}: {what}")),
            );
            for request in made.requests {
                let negative = request.negative;
                let replaced = |placeholder: &Placeholder| {
                    negative.place == Place::Path && placeholder.param_name == negative.field
                };
                let mut edges = Vec::new();
                let mut unresolved = Vec::new();
                for (placeholder, provider) in op.placeholders.iter().zip(&resolved_providers[idx])
                {
                    match provider {
                        _ if replaced(placeholder) => {}
                        Some(provider) => edges.push(*provider),
                        None => unresolved.push(placeholder.param_name.as_str()),
                    }
                }
                let mut comments = negative_comments(op, &negative, &unresolved);
                if negative.place == Place::Path
                    && let Some(other) = overlapping_route(op, &request.path, &known)
                {
                    comments.push(format!(
                        "TODO: `{other}` can answer this path instead. Check that the server \
                         refuses it before uncommenting."
                    ));
                }
                let name = names.next_name(&format!(
                    "{}-invalid-{}-{}",
                    step_slug(op.route.method, &op.route.path),
                    slug(&negative.field),
                    negative.rule.as_str().to_ascii_lowercase(),
                ));
                provider_edges.push(edges);
                rendered_steps.push(RenderedStep {
                    active: comments.is_empty(),
                    name,
                    method: op.route.method.as_str().to_owned(),
                    path: request.path,
                    json: request.json,
                    expect_status: Vec::new(),
                    save: BTreeMap::new(),
                    comments,
                    operation_path: op.route.path.clone(),
                    headers: request.headers,
                    negative: Some(negative),
                });
            }
        }
    }

    let order = topological_order(&provider_edges, &rendered_steps);
    let probe_steps = order
        .iter()
        .map(|idx| {
            let step = &rendered_steps[*idx];
            GeneratedProbeStep {
                name: step.name.clone(),
                method: step.method.clone(),
                operation_path: step.operation_path.clone(),
                path: step.path.clone(),
                json: step.json.clone(),
                expect_status: step.expect_status.clone(),
                save: step.save.clone(),
                active: step.active,
                comments: step.comments.clone(),
                toml: render_step(step),
                negative: step.negative.clone(),
            }
        })
        .collect();

    let mut document = String::new();
    document.push_str(
        "# Generated by `nasca probe --plan-from-spec` from the assembled spec.\n\
         # Review before running. Only localhost (127.0.0.1, localhost, [::1]) is\n\
         # allowed by default; remote hosts require --allow-remote and --confirm-remote.\n",
    );
    if let Some(seed) = negative_seed {
        // TOML integers are signed.
        let seed = i64::try_from(seed)
            .map_err(|_| invalid_plan(format!("the seed must be at most {}", i64::MAX)))?;
        document.push_str(&format!(
            "version = {PROBE_PLAN_VERSION}\n\
             # Negative steps send invalid input and expect a refusal. Their values were\n\
             # generated from this seed.\n\
             seed = {seed}\n\
             # Negative steps other than GET can change data when the server accepts them.\n\
             allow_negative_mutations = false\n"
        ));
    }
    document.push_str(&format!("base_url = {}\n", toml_quote(base_url)));
    if let Some(auth) = &auth {
        document.push_str("\n[auth]\n");
        document.push_str(&format!("header = {}\n", toml_quote(&auth.header)));
        document.push_str(&format!("value = {}\n", toml_quote(&auth.value)));
    }
    for idx in order {
        document.push('\n');
        document.push_str(&render_step(&rendered_steps[idx]));
        document.push('\n');
    }

    if !uncovered.is_empty() {
        document.push_str("\n# No negative step was generated for:\n");
        for what in &uncovered {
            document.push_str(&format!("# - {}\n", what.escape_debug()));
        }
    }

    let ready_steps = rendered_steps.iter().filter(|step| step.active).count();
    let commented_steps = rendered_steps.len() - ready_steps;
    // Parse before writing even when every step is commented out, so an
    // invalid generated [auth] header name or malformed plan fragment is
    // rejected rather than written to disk.
    ProbePlan::validate_document(&document)
        .map_err(|err| invalid_plan(format!("generated probe plan failed validation: {err}")))?;

    Ok(GeneratedProbePlan {
        toml: document,
        base_url: base_url.to_owned(),
        steps: rendered_steps.len(),
        probe_steps,
        ready_steps,
        commented_steps,
        auth_configured: auth.is_some(),
        negative_steps: rendered_steps
            .iter()
            .filter(|step| step.negative.is_some())
            .count(),
    })
}

/// Why a negative step is not ready to run; empty when it is.
pub(super) fn negative_comments(
    op: &PendingOp<'_>,
    negative: &NegativeSpec,
    unresolved: &[&str],
) -> Vec<String> {
    let mut comments = Vec::new();
    if op.route.method != Method::Get {
        comments.push(format!(
            "Inactive by default: {} can change server state when the server accepts the input. \
             Make the rest of the request valid, set `allow_negative_mutations = true`, and \
             review before uncommenting.",
            op.route.method.as_str()
        ));
    }
    if op.route.transport != Transport::Http {
        comments.push(format!(
            "TODO: transport `{}` is not supported by the HTTP probe runner.",
            op.route.transport.as_str()
        ));
    }
    for placeholder in &op.placeholders {
        if let Some(segment) = &placeholder.unsupported {
            comments.push(format!("TODO: unsupported path placeholder `{segment}`."));
        }
    }
    // Another missing parameter would explain the refusal.
    let this = format!("{} ({})", negative.field, negative.place.as_str());
    let mut others: Vec<String> = op
        .required_non_path
        .iter()
        .filter(|name| **name != this)
        .cloned()
        .collect();
    others.extend(
        op.unmatched_declared_path
            .iter()
            .map(|name| format!("{name} (path)")),
    );
    others.extend(unresolved.iter().map(|name| format!("{name} (path)")));
    if !others.is_empty() {
        comments.push(format!(
            "TODO: supply the other parameters before uncommenting: {}.",
            others.join(", ")
        ));
    }
    comments
}
