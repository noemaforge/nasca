//! Generate a `nasca.probe.toml` skeleton from the assembled spec data.
//!
//! # Source of truth
//!
//! Plan generation derives its operations and component schemas from the
//! re-verified, kept-pointer-pruned verified fragments directly (the same data
//! [`crate::app::App::assemble`] emits), not from a re-parse of the assembled
//! `openapi.yaml`: there is no second interpretation of the contract to drift
//! from the emitter. (The crate does carry `serde_yaml_ng` at runtime for
//! `nasca changes --spec`, which parses an externally supplied OpenAPI
//! document; plan generation still uses the effective fragment data.)
//!
//! # Generation heuristics
//!
//! - `base_url` defaults to `http://127.0.0.1:8080` and is validated against
//!   the localhost-only safety lock.
//! - `[auth]` is emitted from the lexicographically first verified security
//!   scheme: `bearer` → `Authorization: Bearer ${NASCA_PROBE_TOKEN}`;
//!   `api_key` → `<header_name or scheme name>: ${NASCA_PROBE_TOKEN}`;
//!   `basic`/`digest`/`oauth2`/`openIdConnect` map to `Authorization`.
//! - A `GET` is a ready step when it has no required non-path parameters,
//!   uses the ordinary HTTP transport, has no unsupported placeholder form
//!   (catch-all/wildcard), and every path placeholder is either absent or
//!   chained from an earlier ready `GET` whose response schema has an id-like
//!   field (`id`, `uuid`, `key`, or `*_id`).
//! - Path placeholders are any non-empty segment shaped `{...}`, `<...>`, or
//!   `:...`. The raw inner name (before a constraint/converter separator) is
//!   used to match declared path parameters; the step variable name is the
//!   sanitized identifier, with deterministic `_2`, `_3`, ... suffixes when
//!   distinct placeholder identities collide (for example `{a-b}` and
//!   `{a_b}`, or resource-derived `user_id` and `{user_id}` sharing a
//!   provider). Constrained forms such as `{id:[0-9]+}` and `<int:id>` extract
//!   the parameter name; catch-all/wildcard forms such as `{*rest}` are
//!   recognized as placeholders and force the step commented with an
//!   `unsupported path placeholder` TODO.
//! - Response identity save hints look only at the primary documented 2xx
//!   response (exact 2xx code or `2XX`), never `4xx`/`5xx`/`default`: a
//!   top-level id-like field saves `$.<field>`; otherwise an object field
//!   named `items`, `data`, `results` (or any array field whose item schema
//!   has an id-like field) saves `$.<array>[0].<field>`. Routes without a
//!   2xx/2XX response get no response-derived save hints.
//! - `expect_status` uses the exact documented 2xx codes (sorted, deduped);
//!   a `2XX` range expands to `[200]`; when no exact 2xx response exists the
//!   fallback is `[200]`. Non-2xx exact codes and `default` are never
//!   included in `expect_status`.
//! - Non-`GET` operations (state-changing), `GET`s with required non-path
//!   parameters, unsupported placeholders, or unchained path parameters, and
//!   non-HTTP transports are emitted commented out with TODO comments. Request
//!   bodies for non-`GET` operations are rendered from the cited request
//!   schema with placeholder values by type (`""`, `0`, `false`, `[]`, nested
//!   objects / `{}`).
//! - Steps are ordered deterministically by path then method rank, with chain
//!   providers always before their dependents; names are stable method+path
//!   slugs and duplicate operations are collapsed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::adapters::canonical_route_path;
use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{
    ParameterLocation, PropertyDraft, RequestBodyDraft, ResponseDraft, RouteFragment,
    SchemaFragment, SchemaType, SecurityDraft,
};
use crate::core::path_template::{ConstraintKind, normalize_path_template};
use crate::core::probe::Place;
use crate::io::pointer::is_static_fallback_route;
use crate::io::probe_negative::{BaseRequest, invalid_requests};
use crate::io::probe_runner::{
    BaseUrlPolicy, NegativeSpec, PROBE_PLAN_VERSION, ProbeError, ProbePlan, validate_base_url,
};

/// Default probe plan `base_url` (localhost safety lock unchanged).
pub const DEFAULT_PROBE_BASE_URL: &str = "http://127.0.0.1:8080";

/// Default probe plan filename, relative to the repository root.
pub const DEFAULT_PROBE_PLAN_FILENAME: &str = "nasca.probe.toml";

/// One structured probe step retained for per-operation port briefs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedProbeStep {
    /// Stable step name.
    pub name: String,
    /// Canonical HTTP method.
    pub method: String,
    /// Original operation path before placeholder substitution.
    pub operation_path: String,
    /// Request path with chained `{{variable}}` placeholders.
    pub path: String,
    /// Placeholder JSON request body, when the operation has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<JsonValue>,
    /// Accepted success statuses.
    pub expect_status: Vec<u16>,
    /// Response JSON-path save hints.
    pub save: BTreeMap<String, String>,
    /// Whether the step is active (uncommented) in the generated plan.
    pub active: bool,
    /// Review/TODO comments attached to the step.
    pub comments: Vec<String>,
    /// Exact TOML fragment for this step, including comments.
    pub toml: String,
    /// The broken rule, on a negative step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative: Option<NegativeSpec>,
}

/// Result of generating a probe plan skeleton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedProbePlan {
    /// Rendered TOML document (trailing newline).
    pub toml: String,
    /// Validated base URL written into the plan.
    pub base_url: String,
    /// Total emitted steps (ready + commented).
    pub steps: usize,
    /// Structured steps in execution order, including commented steps.
    pub probe_steps: Vec<GeneratedProbeStep>,
    /// Steps emitted uncommented.
    pub ready_steps: usize,
    /// Steps emitted commented out.
    pub commented_steps: usize,
    /// Whether an `[auth]` block was emitted.
    pub auth_configured: bool,
    /// Negative steps among [`Self::steps`].
    pub negative_steps: usize,
}

#[derive(Debug, Clone)]
struct Placeholder {
    segment_index: usize,
    param_name: String,
    var_name: String,
    /// Original segment text when this placeholder form is unsupported
    /// (for example catch-all/wildcard `{*rest}`).
    unsupported: Option<String>,
}

#[derive(Debug, Clone)]
struct IdCandidate {
    field: String,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PlaceholderIdentity {
    base_var: String,
    param_name: String,
    provider_idx: Option<usize>,
    candidate_path: Option<String>,
}

struct PendingOp<'a> {
    route: &'a RouteFragment,
    path_canonical: String,
    placeholders: Vec<Placeholder>,
    resource: Option<String>,
    required_non_path: Vec<String>,
    unmatched_declared_path: Vec<String>,
    response_ids: Vec<IdCandidate>,
    expect_status: Vec<u16>,
}

#[derive(Debug, Clone)]
struct AuthBlock {
    header: String,
    value: String,
}

#[derive(Debug, Clone)]
struct RenderedStep {
    active: bool,
    name: String,
    method: String,
    path: String,
    json: Option<JsonValue>,
    expect_status: Vec<u16>,
    save: BTreeMap<String, String>,
    comments: Vec<String>,
    operation_path: String,
    headers: BTreeMap<String, String>,
    negative: Option<NegativeSpec>,
}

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

/// What negative steps are generated from.
#[derive(Debug, Clone, Default)]
pub struct NegativePlan {
    /// Seed of the invalid values.
    pub seed: u64,
    /// Every discovered route as the source spells it, in the contract or not.
    /// A route that takes an invalid path value answers in place of the
    /// operation, so such a step is not ready to run.
    pub known_routes: Vec<KnownRoute>,
}

/// A route that the server has.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct KnownRoute {
    /// Method, or another name for a route that takes several.
    pub method: String,
    /// Path as the source spells it.
    pub path: String,
    /// Discovery could not describe the route, such as a catch-all or a mounted
    /// router. Its path is only known up to the first segment with a parameter.
    pub excluded: bool,
}

/// Converters that take one path segment. Any other can take several.
const SEGMENT_CONVERTERS: [&str; 8] = [
    "decimal", "float", "int", "slug", "str", "string", "uint", "uuid",
];

/// Whether a path parameter with this constraint can take a `/`. When in doubt,
/// it can.
fn can_span_segments(kind: Option<ConstraintKind>, constraint: &str) -> bool {
    if kind != Some(ConstraintKind::Regex) {
        return !SEGMENT_CONVERTERS.contains(&constraint);
    }
    let mut chars = constraint.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if !escape_is_slash_free(chars.next()) => return true,
            '.' | '/' => return true,
            '[' if class_can_have_slash(&mut chars) => return true,
            _ => {}
        }
    }
    false
}

/// Whether the escape `\x` stands for something other than a `/`.
fn escape_is_slash_free(escaped: Option<char>) -> bool {
    escaped.is_some_and(|ch| match ch {
        'd' | 'w' | 's' | 'b' | 'B' | 'n' | 'r' | 't' => true,
        _ => ch.is_ascii_punctuation() && ch != '/',
    })
}

/// Read a character class after its `[`, and tell whether it can have a `/`.
fn class_can_have_slash(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    let negated = chars.next_if_eq(&'^').is_some();
    let mut has_slash = false;
    let mut unclear = false;
    let mut previous = None;
    while let Some(ch) = chars.next() {
        match ch {
            ']' => return unclear || has_slash != negated,
            '\\' => {
                let escaped = chars.next();
                has_slash |= escaped == Some('/');
                unclear |= escaped != Some('/') && !escape_is_slash_free(escaped);
                // `\w-/` is no range: the dash and the slash are literal.
                previous = escaped.filter(|ch| !ch.is_ascii_alphabetic());
            }
            // A range: its ends are the characters around the dash.
            '-' if previous.is_some() && chars.peek().is_some_and(|next| *next != ']') => {
                let end = chars.next();
                unclear |= end == Some('\\');
                has_slash |= previous <= Some('/') && Some('/') <= end;
                previous = None;
            }
            '[' => unclear = true,
            _ => {
                has_slash |= ch == '/';
                previous = Some(ch);
            }
        }
    }
    true
}

/// Whether a route can answer a request for `sent`, in which `{{variable}}`
/// stands for any segment. When in doubt, it can.
fn route_takes(route: &KnownRoute, sent: &str) -> bool {
    let template = normalize_path_template(&route.path);
    // From the first part that can take several segments on, anything fits.
    let open_end = template
        .unsupported
        .iter()
        .filter(|issue| issue.form != "{$}")
        .filter_map(|issue| template.path.find(&issue.form))
        .chain(
            template
                .constraints
                .iter()
                .filter(|(name, constraint)| {
                    can_span_segments(template.constraint_kind(name), constraint)
                })
                .filter_map(|(name, _)| template.path.find(&format!("{{{name}}}"))),
        )
        .chain(template.path.find('{').filter(|_| route.excluded))
        .min();
    let present = |segment: &&str| !segment.is_empty();
    let sent: Vec<&str> = sent.split('/').filter(present).collect();
    let fixed = open_end.map_or(template.path.as_str(), |end| {
        let start = template.path[..end].rfind('/').unwrap_or(0);
        &template.path[..start]
    });
    let fixed: Vec<&str> = fixed.split('/').filter(present).collect();
    let length_fits = if open_end.is_some() {
        sent.len() >= fixed.len()
    } else {
        sent.len() == fixed.len()
    };
    length_fits
        && fixed.iter().zip(&sent).all(|(own, sent)| {
            own == sent || sent.contains("{{") || (own.contains('{') && *own != "{$}")
        })
}

const STANDARD_METHODS: [&str; 9] = [
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT",
];

/// The route that can answer the invalid path in place of the operation.
fn overlapping_route(
    op: &PendingOp<'_>,
    sent: &str,
    known: &BTreeSet<KnownRoute>,
) -> Option<String> {
    let own = normalize_path_template(&op.route.path).path;
    let (same, others): (Vec<&KnownRoute>, Vec<&KnownRoute>) = known
        .iter()
        // An unknown method name can stand for all methods.
        .filter(|route| {
            route.method == op.route.method.as_str()
                || !STANDARD_METHODS.contains(&route.method.as_str())
        })
        .partition(|route| normalize_path_template(&route.path).path == own);
    // A route that was excluded and then registered by hand is in the list twice.
    let same: Vec<&KnownRoute> = same
        .iter()
        .copied()
        .filter(|route| {
            !route.excluded
                || !same
                    .iter()
                    .any(|other| !other.excluded && other.path == route.path)
        })
        .collect();
    // One of the routes with the operation's own path is the operation. Others
    // differ in their constraints, as `/a/{id:[0-9]+}` and `/a/{id:[a-z]+}` do.
    let sibling = if same.len() > 1 { same.last() } else { None };
    sibling
        .or_else(|| others.iter().find(|route| route_takes(route, sent)))
        .map(|route| format!("{} {}", route.method, route.path))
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
fn negative_comments(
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

fn invalid_plan(message: impl Into<String>) -> ProbeError {
    ProbeError::InvalidPlan {
        message: message.into(),
    }
}

fn method_rank(method: Method) -> u8 {
    match method {
        Method::Get => 0,
        Method::Post => 1,
        Method::Put => 2,
        Method::Patch => 3,
        Method::Delete => 4,
        Method::Head => 5,
        Method::Options => 6,
    }
}

fn verified_auth_block(routes: &[RouteFragment]) -> Result<Option<AuthBlock>, ProbeError> {
    let mut schemes: BTreeMap<String, SecurityDraft> = BTreeMap::new();
    for route in routes {
        let Some(security) = &route.security else {
            continue;
        };
        if let Some(existing) = schemes.get(&security.name) {
            if existing.scheme != security.scheme || existing.header_name != security.header_name {
                return Err(invalid_plan(format!(
                    "conflicting security schemes for `{}`",
                    security.name
                )));
            }
        } else {
            schemes.insert(security.name.clone(), security.clone());
        }
    }
    let Some(security) = schemes.values().next() else {
        return Ok(None);
    };
    let (header, value) = match security.scheme.as_str() {
        "bearer" | "oauth2" | "openIdConnect" => (
            "Authorization".to_owned(),
            "Bearer ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        "api_key" => (
            security
                .header_name
                .clone()
                .unwrap_or_else(|| security.name.clone()),
            "${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        "basic" => (
            "Authorization".to_owned(),
            "Basic ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        "digest" => (
            "Authorization".to_owned(),
            "Digest ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        _ => (
            "Authorization".to_owned(),
            "Bearer ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
    };
    Ok(Some(AuthBlock { header, value }))
}

fn build_pending_op<'a>(
    route: &'a RouteFragment,
    schemas: &BTreeMap<String, SchemaFragment>,
) -> Result<PendingOp<'a>, ProbeError> {
    let segments: Vec<&str> = route.path.split('/').collect();
    let mut placeholders = Vec::new();
    for (segment_index, segment) in segments.iter().enumerate() {
        if let Some(parsed) = parse_placeholder_segment(segment) {
            let var_name = placeholder_var(parsed.param_name, &segments, segment_index);
            placeholders.push(Placeholder {
                segment_index,
                param_name: parsed.param_name.to_owned(),
                var_name,
                unsupported: parsed.unsupported.then(|| (*segment).to_owned()),
            });
        }
    }
    let resource = route_resource(&segments, &placeholders);

    let mut required_non_path = Vec::new();
    let mut unmatched_declared_path = Vec::new();
    for parameter in &route.parameters {
        if parameter.location == ParameterLocation::Path {
            if !placeholders
                .iter()
                .any(|placeholder| placeholder.param_name == parameter.name)
            {
                unmatched_declared_path.push(parameter.name.clone());
            }
        } else if parameter.required {
            required_non_path.push(format!(
                "{} ({})",
                parameter.name,
                parameter.location.as_str()
            ));
        }
    }

    for (status, response) in &route.responses {
        if let Some(schema_ref) = response.schema_name()
            && !schemas.contains_key(schema_ref)
        {
            return Err(invalid_plan(format!(
                "route {} {} response {status} references unknown schema `{schema_ref}`",
                route.method.as_str(),
                route.path
            )));
        }
    }
    if let Some(body) = &route.request_body
        && let Some(schema_ref) = &body.schema_ref
        && !schemas.contains_key(schema_ref)
    {
        return Err(invalid_plan(format!(
            "route {} {} request body references unknown schema `{schema_ref}`",
            route.method.as_str(),
            route.path
        )));
    }

    let response_ids = if let Some(response) = success_response(route) {
        let properties = response_properties(route, response, schemas)?;
        find_id_candidates(properties)
    } else {
        Vec::new()
    };

    Ok(PendingOp {
        route,
        path_canonical: canonical_route_path(&route.path),
        placeholders,
        resource,
        required_non_path,
        unmatched_declared_path,
        response_ids,
        expect_status: documented_expect_status(route),
    })
}

#[derive(Debug, Clone, Copy)]
struct ParsedPlaceholder<'a> {
    param_name: &'a str,
    unsupported: bool,
}

/// Recognize any non-empty `{...}`, `<...>`, or `:...` path segment as a
/// placeholder. The returned `param_name` is the raw inner name used for
/// declared-parameter matching; constrained forms extract their name before
/// the constraint/converter separator, while wildcard/catch-all forms are
/// marked `unsupported` so the step is forced commented instead of emitted as
/// a literal static path.
fn parse_placeholder_segment(segment: &str) -> Option<ParsedPlaceholder<'_>> {
    if segment.len() > 2 && segment.starts_with('{') && segment.ends_with('}') {
        let inner = &segment[1..segment.len() - 1];
        if inner.trim().is_empty() {
            return None;
        }
        if let Some(rest) = inner.strip_prefix('*') {
            let name = rest.trim_matches('*').trim();
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { "rest" } else { name },
                unsupported: true,
            });
        }
        if let Some((name, pattern)) = inner.split_once(':') {
            let name = name.trim();
            if !name.is_empty() {
                return Some(ParsedPlaceholder {
                    param_name: name,
                    unsupported: pattern.trim().is_empty(),
                });
            }
            return Some(ParsedPlaceholder {
                param_name: inner,
                unsupported: true,
            });
        }
        return Some(ParsedPlaceholder {
            param_name: inner,
            unsupported: false,
        });
    }
    if segment.len() > 2 && segment.starts_with('<') && segment.ends_with('>') {
        let inner = &segment[1..segment.len() - 1];
        if inner.trim().is_empty() {
            return None;
        }
        if let Some(rest) = inner.strip_prefix('*') {
            let name = rest.trim_matches('*').trim();
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { "rest" } else { name },
                unsupported: true,
            });
        }
        if let Some((converter, name)) = inner.split_once(':') {
            let name = name.trim();
            if !converter.trim().is_empty() && !name.is_empty() {
                return Some(ParsedPlaceholder {
                    param_name: name,
                    unsupported: false,
                });
            }
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { inner } else { name },
                unsupported: true,
            });
        }
        return Some(ParsedPlaceholder {
            param_name: inner,
            unsupported: false,
        });
    }
    if let Some(rest) = segment.strip_prefix(':') {
        if rest.trim().is_empty() {
            return None;
        }
        if let Some(stripped) = rest.strip_prefix('*') {
            let name = stripped.trim_matches('*').trim();
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { "rest" } else { name },
                unsupported: true,
            });
        }
        return Some(ParsedPlaceholder {
            param_name: rest,
            unsupported: false,
        });
    }
    None
}

fn is_placeholder_segment(segment: &str) -> bool {
    parse_placeholder_segment(segment).is_some()
}

fn is_valid_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn sanitize_identifier(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        return out;
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    out
}

fn singularize(segment: &str) -> String {
    let lower = sanitize_identifier(segment);
    if lower.len() > 3 && lower.ends_with("ies") {
        format!("{}y", &lower[..lower.len() - 3])
    } else if lower.ends_with('s') && !lower.ends_with("ss") && lower.len() > 1 {
        lower[..lower.len() - 1].to_owned()
    } else {
        lower
    }
}

fn resource_before_segment(segments: &[&str], segment_index: usize) -> Option<String> {
    for segment in segments[..segment_index].iter().rev() {
        if !segment.is_empty() && !is_placeholder_segment(segment) {
            let singular = singularize(segment);
            if !singular.is_empty() {
                return Some(singular);
            }
        }
    }
    None
}

fn route_resource(segments: &[&str], placeholders: &[Placeholder]) -> Option<String> {
    if let Some(first) = placeholders.first() {
        return resource_before_segment(segments, first.segment_index);
    }
    resource_before_segment(segments, segments.len())
}

fn placeholder_var(param_name: &str, segments: &[&str], segment_index: usize) -> String {
    if param_name.eq_ignore_ascii_case("id") {
        return match resource_before_segment(segments, segment_index) {
            Some(resource) => format!("{resource}_id"),
            None => "id".to_owned(),
        };
    }
    let sanitized = sanitize_identifier(param_name);
    if sanitized.is_empty() {
        "id".to_owned()
    } else {
        sanitized
    }
}

fn documented_expect_status(route: &RouteFragment) -> Vec<u16> {
    let mut exact_success: Vec<u16> = route
        .responses
        .keys()
        .filter_map(|status| parse_status(status))
        .filter(|code| (200..=299).contains(code))
        .collect();
    exact_success.sort_unstable();
    exact_success.dedup();
    if !exact_success.is_empty() {
        return exact_success;
    }
    if route.responses.contains_key("2XX") {
        return vec![200];
    }
    vec![200]
}

fn parse_status(status: &str) -> Option<u16> {
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

/// Primary documented success response for identity save hints.
///
/// Only exact 2xx codes or a `2XX` range are considered; error responses and
/// `default` never contribute save hints.
fn success_response(route: &RouteFragment) -> Option<&ResponseDraft> {
    for (status, response) in &route.responses {
        if parse_status(status).is_some_and(|code| (200..=299).contains(&code)) {
            return Some(response);
        }
    }
    route.responses.get("2XX")
}

fn response_properties<'a>(
    _route: &RouteFragment,
    response: &'a ResponseDraft,
    schemas: &'a BTreeMap<String, SchemaFragment>,
) -> Result<&'a BTreeMap<String, PropertyDraft>, ProbeError> {
    if let Some(schema_ref) = &response.schema_ref {
        let schema = schemas.get(schema_ref).ok_or_else(|| {
            invalid_plan(format!("response references unknown schema `{schema_ref}`"))
        })?;
        Ok(&schema.properties)
    } else {
        Ok(&response.properties)
    }
}

fn request_body_example(
    body: &RequestBodyDraft,
    schemas: &BTreeMap<String, SchemaFragment>,
) -> Result<JsonValue, ProbeError> {
    let properties = if let Some(schema_ref) = &body.schema_ref {
        let schema = schemas.get(schema_ref).ok_or_else(|| {
            invalid_plan(format!(
                "request body references unknown schema `{schema_ref}`"
            ))
        })?;
        &schema.properties
    } else {
        &body.properties
    };
    let mut object = JsonMap::new();
    for (name, property) in properties {
        object.insert(name.clone(), property_example(property));
    }
    Ok(JsonValue::Object(object))
}

fn property_example(property: &PropertyDraft) -> JsonValue {
    match property.schema_type {
        SchemaType::String | SchemaType::Null => JsonValue::String(String::new()),
        SchemaType::Integer | SchemaType::Number => JsonValue::from(0),
        SchemaType::Boolean => JsonValue::Bool(false),
        SchemaType::Array => JsonValue::Array(Vec::new()),
        SchemaType::Object => {
            let mut object = JsonMap::new();
            for (name, nested) in &property.properties {
                object.insert(name.clone(), property_example(nested));
            }
            JsonValue::Object(object)
        }
    }
}

fn id_property_rank(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    if lower == "id" {
        Some(0)
    } else if lower == "uuid" {
        Some(1)
    } else if lower == "key" {
        Some(2)
    } else if lower.ends_with("_id") || (name.ends_with("Id") && name.len() > 2) {
        Some(3)
    } else {
        None
    }
}

fn save_field_ok(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '.' | '[' | ']'))
}

fn scalar_property(property: &PropertyDraft) -> bool {
    matches!(
        property.schema_type,
        SchemaType::String | SchemaType::Integer | SchemaType::Number
    )
}

fn best_id_field(properties: &BTreeMap<String, PropertyDraft>) -> Option<String> {
    let mut candidates: Vec<(u8, String)> = properties
        .iter()
        .filter(|(name, property)| {
            id_property_rank(name).is_some() && scalar_property(property) && save_field_ok(name)
        })
        .filter_map(|(name, _)| id_property_rank(name).map(|rank| (rank, name.clone())))
        .collect();
    candidates.sort();
    candidates.into_iter().next().map(|(_, name)| name)
}

fn find_id_candidates(properties: &BTreeMap<String, PropertyDraft>) -> Vec<IdCandidate> {
    let mut candidates = Vec::new();
    let mut top_level: Vec<(u8, String)> = properties
        .iter()
        .filter(|(name, property)| {
            id_property_rank(name).is_some() && scalar_property(property) && save_field_ok(name)
        })
        .filter_map(|(name, _)| id_property_rank(name).map(|rank| (rank, name.clone())))
        .collect();
    top_level.sort();
    for (_, field) in top_level {
        candidates.push(IdCandidate {
            path: format!("$.{field}"),
            field,
        });
    }

    let mut arrays: Vec<(u8, String)> = Vec::new();
    for (array_name, property) in properties {
        if property.schema_type != SchemaType::Array || !save_field_ok(array_name) {
            continue;
        }
        let Some(items) = &property.items else {
            continue;
        };
        if items.schema_type != SchemaType::Object {
            continue;
        }
        if best_id_field(&items.properties).is_some() {
            let preference = match array_name.as_str() {
                "items" => 0,
                "data" => 1,
                "results" => 2,
                _ => 3,
            };
            arrays.push((preference, array_name.clone()));
        }
    }
    arrays.sort();
    for (_, array_name) in arrays {
        let property = &properties[&array_name];
        if let Some(items) = &property.items
            && let Some(field) = best_id_field(&items.properties)
        {
            candidates.push(IdCandidate {
                path: format!("$.{array_name}[0].{field}"),
                field,
            });
        }
    }
    candidates
}

fn find_provider(
    dep_idx: usize,
    placeholder: &Placeholder,
    ops: &[PendingOp<'_>],
    ready: &BTreeSet<usize>,
) -> Option<usize> {
    let prefix = path_prefix_before_segment(&ops[dep_idx].route.path, placeholder.segment_index)?;
    let prefix_canonical = canonical_route_path(&prefix);
    for &candidate_idx in ready {
        if candidate_idx == dep_idx {
            continue;
        }
        let candidate = &ops[candidate_idx];
        if candidate.route.method != Method::Get || candidate.route.transport != Transport::Http {
            continue;
        }
        if candidate.response_ids.is_empty() {
            continue;
        }
        if candidate.path_canonical == prefix_canonical {
            return Some(candidate_idx);
        }
    }
    None
}

fn path_prefix_before_segment(path: &str, segment_index: usize) -> Option<String> {
    let segments: Vec<&str> = path.split('/').collect();
    if segment_index > segments.len() {
        return None;
    }
    let prefix = segments[..segment_index].join("/");
    if prefix.is_empty() {
        Some("/".to_owned())
    } else {
        Some(prefix)
    }
}

fn assign_unique_placeholder_vars(
    ops: &mut [PendingOp<'_>],
    resolved_providers: &[Vec<Option<usize>>],
) {
    let mut used = BTreeSet::new();
    let mut assigned: BTreeMap<PlaceholderIdentity, String> = BTreeMap::new();
    let mut final_names: Vec<Vec<String>> = Vec::with_capacity(ops.len());
    for (idx, op) in ops.iter().enumerate() {
        let mut op_names = Vec::with_capacity(op.placeholders.len());
        for (placeholder_idx, placeholder) in op.placeholders.iter().enumerate() {
            let base_var = placeholder.var_name.clone();
            let provider_idx = resolved_providers[idx][placeholder_idx];
            let candidate_path = provider_idx
                .and_then(|provider_idx| {
                    chosen_id_candidate(&ops[provider_idx], &placeholder.param_name)
                })
                .map(|candidate| candidate.path.clone());
            let identity = PlaceholderIdentity {
                base_var: base_var.clone(),
                param_name: placeholder.param_name.clone(),
                provider_idx,
                candidate_path,
            };
            let var_name = if let Some(existing) = assigned.get(&identity) {
                existing.clone()
            } else {
                let name = unique_placeholder_var_name(&base_var, &used);
                used.insert(name.clone());
                assigned.insert(identity, name.clone());
                name
            };
            op_names.push(var_name);
        }
        final_names.push(op_names);
    }
    for (idx, op) in ops.iter_mut().enumerate() {
        for (placeholder, var_name) in op.placeholders.iter_mut().zip(final_names[idx].iter()) {
            placeholder.var_name = var_name.clone();
        }
    }
}

fn unique_placeholder_var_name(base: &str, used: &BTreeSet<String>) -> String {
    if !used.contains(base) {
        return base.to_owned();
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !used.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn chosen_id_candidate<'a>(op: &'a PendingOp<'_>, param_name: &str) -> Option<&'a IdCandidate> {
    let sanitized_param = sanitize_identifier(param_name);
    op.response_ids
        .iter()
        .find(|candidate| {
            let raw_field = candidate.field.as_str();
            let sanitized_field = sanitize_identifier(raw_field);
            let needles = [param_name, sanitized_param.as_str()];
            needles.iter().any(|needle| {
                !needle.is_empty()
                    && (raw_field.eq_ignore_ascii_case(needle)
                        || sanitized_field.eq_ignore_ascii_case(needle))
            })
        })
        .or_else(|| op.response_ids.first())
}

fn self_save_var(resource: Option<&str>, field: &str) -> String {
    let field_part = sanitize_identifier(field);
    if field_part.is_empty() {
        return String::new();
    }
    match field_part.as_str() {
        "id" => match resource {
            Some(resource) => format!("{resource}_id"),
            None => "id".to_owned(),
        },
        "uuid" => match resource {
            Some(resource) => format!("{resource}_uuid"),
            None => "uuid".to_owned(),
        },
        "key" => match resource {
            Some(resource) => format!("{resource}_key"),
            None => "key".to_owned(),
        },
        _ => field_part,
    }
}

fn render_step_path(path: &str, placeholders: &[Placeholder]) -> String {
    if placeholders.is_empty() {
        return path.to_owned();
    }
    let mut segments: Vec<String> = path.split('/').map(str::to_owned).collect();
    for placeholder in placeholders {
        if let Some(segment) = segments.get_mut(placeholder.segment_index) {
            *segment = format!("{{{{{}}}}}", placeholder.var_name);
        }
    }
    segments.join("/")
}

#[derive(Default)]
struct StepNames {
    used: BTreeSet<String>,
}

impl StepNames {
    fn next_name(&mut self, base: &str) -> String {
        if self.used.insert(base.to_owned()) {
            return base.to_owned();
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if self.used.insert(candidate.clone()) {
                return candidate;
            }
            suffix += 1;
        }
    }
}

/// Lowercase ASCII letters and digits, with one dash for each other run.
fn slug(text: &str) -> String {
    let mut part = String::new();
    let mut last_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            part.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !part.is_empty() {
            part.push('-');
            last_dash = true;
        }
    }
    while part.ends_with('-') {
        part.pop();
    }
    part
}

fn step_slug(method: Method, path: &str) -> String {
    let mut parts = vec![method.as_str().to_ascii_lowercase()];
    for segment in path.split('/') {
        if segment.is_empty() {
            continue;
        }
        let part = slug(segment);
        if !part.is_empty() {
            parts.push(part);
        }
    }
    if parts.len() == 1 {
        parts.push("root".to_owned());
    }
    parts.join("-")
}

fn topological_order(provider_edges: &[Vec<usize>], steps: &[RenderedStep]) -> Vec<usize> {
    let n = steps.len();
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indegree = vec![0usize; n];
    let mut seen_edges = BTreeSet::new();
    for (dependent_idx, providers) in provider_edges.iter().enumerate() {
        for &provider_idx in providers {
            if provider_idx >= n || provider_idx == dependent_idx {
                continue;
            }
            if seen_edges.insert((provider_idx, dependent_idx)) {
                dependents[provider_idx].push(dependent_idx);
                indegree[dependent_idx] += 1;
            }
        }
    }
    for list in &mut dependents {
        list.sort_unstable();
    }
    let mut available: BTreeSet<usize> = (0..n).filter(|idx| indegree[*idx] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(idx) = available.pop_first() {
        order.push(idx);
        for &dependent in &dependents[idx] {
            indegree[dependent] -= 1;
            if indegree[dependent] == 0 {
                available.insert(dependent);
            }
        }
    }
    if order.len() < n {
        for idx in 0..n {
            if !order.contains(&idx) {
                order.push(idx);
            }
        }
    }
    order
}

fn render_step(step: &RenderedStep) -> String {
    let mut lines = Vec::new();
    for comment in &step.comments {
        // A name from the contract can have a line break.
        let comment = comment.replace(char::is_control, " ");
        lines.push(format!("# {comment}"));
    }
    let mut body = vec![
        "[[steps]]".to_owned(),
        format!("name = {}", toml_quote(&step.name)),
        format!("method = {}", toml_quote(&step.method)),
        format!("path = {}", toml_quote(&step.path)),
    ];
    if let Some(negative) = &step.negative {
        body.push(format!(
            "negative = {{ operation = {}, in = {}, field = {}, rule = {} }}",
            toml_quote(&negative.operation),
            toml_quote(negative.place.as_str()),
            toml_quote(&negative.field),
            toml_quote(negative.rule.as_str()),
        ));
    }
    if !step.headers.is_empty() {
        let entries = step
            .headers
            .iter()
            .map(|(name, value)| format!("{} = {}", render_toml_key(name), toml_quote(value)))
            .collect::<Vec<_>>()
            .join(", ");
        body.push(format!("headers = {{ {entries} }}"));
    }
    if let Some(json) = &step.json {
        body.push(format!("json = {}", render_toml_value(json)));
    }
    if !step.expect_status.is_empty() {
        body.push(format!(
            "expect_status = [{}]",
            step.expect_status
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !step.save.is_empty() {
        let entries = step
            .save
            .iter()
            .map(|(key, value)| format!("{key} = {}", toml_quote(value)))
            .collect::<Vec<_>>()
            .join(", ");
        body.push(format!("save = {{ {entries} }}"));
    }
    if step.active {
        lines.extend(body);
    } else {
        for line in body {
            lines.push(format!("# {line}"));
        }
    }
    lines.join("\n")
}

fn render_toml_value(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => toml_quote(""),
        JsonValue::Bool(boolean) => boolean.to_string(),
        JsonValue::Number(number) => number.to_string(),
        JsonValue::String(text) => toml_quote(text),
        JsonValue::Array(items) => {
            let entries = items
                .iter()
                .map(render_toml_value)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[{entries}]")
        }
        JsonValue::Object(map) => {
            if map.is_empty() {
                return "{}".to_owned();
            }
            let entries = map
                .iter()
                .map(|(key, value)| {
                    format!("{} = {}", render_toml_key(key), render_toml_value(value))
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{ {entries} }}")
        }
    }
}

fn render_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        key.to_owned()
    } else {
        toml_quote(key)
    }
}

fn toml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                if (ch as u32) <= 0xFFFF {
                    out.push_str(&format!("\\u{:04X}", ch as u32));
                } else {
                    out.push_str(&format!("\\U{:08X}", ch as u32));
                }
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fragment::{Citation, ParameterDraft};

    fn citation() -> Citation {
        Citation {
            file: "src/api.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "fn api() {}".to_owned(),
        }
    }

    fn prop(schema_type: SchemaType) -> PropertyDraft {
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation(),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        }
    }

    fn scalar(_name: &str) -> PropertyDraft {
        prop(SchemaType::String)
    }

    fn response_inline(
        properties: BTreeMap<String, PropertyDraft>,
        status: &str,
    ) -> (String, ResponseDraft) {
        (
            status.to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties,
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
            },
        )
    }

    fn response_ref(schema: &str, status: &str) -> (String, ResponseDraft) {
        (
            status.to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: Some(schema.to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
            },
        )
    }

    fn route(
        method: Method,
        path: &str,
        parameters: Vec<ParameterDraft>,
        request_body: Option<RequestBodyDraft>,
        responses: BTreeMap<String, ResponseDraft>,
    ) -> RouteFragment {
        RouteFragment {
            task_id: format!("route:{} {path}", method.as_str()),
            method,
            operation_id: None,
            path: path.to_owned(),
            transport: Transport::Http,
            operation_citation: citation(),
            handler_citation: citation(),
            summary: None,
            description: None,
            security: None,
            parameters,
            request_body,
            responses,
        }
    }

    fn schema(name: &str, properties: BTreeMap<String, PropertyDraft>) -> SchemaFragment {
        SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: format!("schema:{name}"),
            name: name.to_owned(),
            source_kind: crate::core::fragment::SourceKind::DeterministicStatic,
            citation: citation(),
            description: None,
            properties,
        }
    }

    fn schema_map(schemas: &[SchemaFragment]) -> BTreeMap<String, SchemaFragment> {
        schemas
            .iter()
            .map(|schema| (schema.name.clone(), schema.clone()))
            .collect()
    }

    fn plan_from(generated: &GeneratedProbePlan) -> ProbePlan {
        ProbePlan::from_toml_str(&generated.toml).expect("generated plan parses")
    }

    #[test]
    fn a_route_does_not_overlap_with_itself() {
        let id = ParameterDraft {
            schema_type: SchemaType::Integer,
            ..path_parameter("id")
        };
        let item = route(Method::Get, "/items/{id}", vec![id], None, BTreeMap::new());
        let known = |path: &str, excluded| KnownRoute {
            method: "GET".to_owned(),
            path: path.to_owned(),
            excluded,
        };
        let ready = |known_routes: Vec<KnownRoute>| {
            let options = NegativePlan {
                seed: 0,
                known_routes,
            };
            let routes = [item.clone()];
            let base_url = DEFAULT_PROBE_BASE_URL;
            generate_probe_plan_with_negatives(&routes, &BTreeMap::new(), base_url, Some(&options))
                .expect("plan")
                .ready_steps
        };
        let own = r"/items/:id(\d+)";
        assert_eq!(ready(vec![known(own, false)]), 1);
        assert_eq!(ready(vec![known(own, true), known(own, false)]), 1);
        assert_eq!(ready(vec![known(own, false), known("/items/:id", true)]), 0);
    }

    #[test]
    fn headers_that_the_plan_sends_get_no_negative_step() {
        let header = |name: &str| ParameterDraft {
            name: name.to_owned(),
            location: ParameterLocation::Header,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            description: None,
            pattern: None,
            constraints: crate::core::fragment::Constraints::default(),
            citation: citation(),
        };
        let mut secured = route(
            Method::Get,
            "/items",
            vec![header("x-api-key"), header("X-Trace")],
            None,
            BTreeMap::new(),
        );
        secured.security = Some(crate::core::fragment::SecurityDraft {
            scheme: "api_key".to_owned(),
            name: "key".to_owned(),
            header_name: Some("X-API-Key".to_owned()),
            citation: citation(),
        });
        let plan = generate_probe_plan_with_negatives(
            &[secured],
            &BTreeMap::new(),
            DEFAULT_PROBE_BASE_URL,
            Some(&NegativePlan::default()),
        )
        .expect("plan");
        let fields: BTreeSet<&str> = plan
            .probe_steps
            .iter()
            .filter_map(|step| Some(step.negative.as_ref()?.field.as_str()))
            .collect();
        assert_eq!(fields, BTreeSet::from(["X-Trace"]), "{}", plan.toml);
    }

    #[test]
    fn overlapping_routes_are_recognised() {
        let known = |path: &str, excluded| super::KnownRoute {
            method: "GET".to_owned(),
            path: path.to_owned(),
            excluded,
        };
        for (route, takes) in [
            ("/items/{slug}", true),
            ("/items/:slug", true),
            ("/items/xabcd", true),
            ("/items/new", false),
            ("/items", false),
            ("/items/{a}/{b}", false),
            ("/*", true),
            ("/{*rest}", true),
            ("/items/{rest...}", true),
            ("/other/{*rest}", false),
            ("/{file:path}", true),
            ("/{$}", false),
            ("/{rest:.*}", true),
            ("/{rest:[^{}]+}", true),
            ("/{rest:[!-z]+}", true),
            ("/{rest:\\S+}", true),
            ("/{custom:thing}", true),
            ("/{rest:[\\w-/]+}", true),
            ("/{one:[^/]+}", false),
            ("/{one:[a-z0-9_-]+\\.x}", false),
            ("/{one:int}", false),
        ] {
            let route = known(route, false);
            assert_eq!(
                super::route_takes(&route, "/items/xabcd"),
                takes,
                "{route:?}"
            );
        }
        let nested = known("/users/me/{x}", false);
        assert!(super::route_takes(&nested, "/users/{{id}}/xabcd"));
        // A mounted router that could not be resolved.
        for (excluded, takes) in [(true, true), (false, false)] {
            let mount = known("/items/<mounted-router-unresolved>", excluded);
            assert_eq!(super::route_takes(&mount, "/items/a/b"), takes);
        }
    }

    #[test]
    fn no_required_params_get_is_ready_with_save_hint() {
        let summary = schema(
            "RunSummary",
            BTreeMap::from([
                ("id".to_owned(), scalar("id")),
                ("seed".to_owned(), prop(SchemaType::Integer)),
            ]),
        );
        let routes = vec![
            route(
                Method::Get,
                "/api/runs",
                Vec::new(),
                None,
                BTreeMap::from([response_ref("RunSummary", "200")]),
            ),
            route(
                Method::Get,
                "/healthz",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(
                    BTreeMap::from([("status".to_owned(), scalar("status"))]),
                    "200",
                )]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &schema_map(&[summary])).expect("generate");
        assert!(
            generated
                .toml
                .contains("base_url = \"http://127.0.0.1:8080\"")
        );
        assert_eq!(generated.ready_steps, 2);
        assert_eq!(generated.commented_steps, 0);
        assert!(!generated.auth_configured);
        assert!(!generated.toml.contains("[auth]"));

        let plan = plan_from(&generated);
        assert_eq!(plan.steps().len(), 2);
        assert_eq!(plan.steps()[0].name, "get-api-runs");
        assert_eq!(plan.steps()[0].method, crate::io::probe_runner::Method::Get);
        assert_eq!(plan.steps()[0].path, "/api/runs");
        assert_eq!(plan.steps()[0].expect_status, vec![200]);
        assert_eq!(plan.steps()[0].save["run_id"].path, "$.id");
        assert_eq!(plan.steps()[1].name, "get-healthz");
    }

    #[test]
    fn path_param_get_chains_from_list_endpoint_saving_id() {
        let items = PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Array,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation(),
            description: None,
            properties: BTreeMap::new(),
            items: Some(Box::new(PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation(),
                description: None,
                properties: BTreeMap::from([("id".to_owned(), scalar("id"))]),
                items: None,
            })),
        };
        let list = schema("RunList", BTreeMap::from([("items".to_owned(), items)]));
        let routes = vec![
            route(
                Method::Get,
                "/api/runs/{id}/config",
                vec![ParameterDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    name: "id".to_owned(),
                    location: ParameterLocation::Path,
                    required: true,
                    schema_type: SchemaType::String,
                    format: None,
                    pattern: None,
                    citation: citation(),
                    description: None,
                }],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/runs",
                Vec::new(),
                None,
                BTreeMap::from([response_ref("RunList", "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &schema_map(&[list])).expect("generate");
        assert_eq!(generated.ready_steps, 2);
        assert_eq!(generated.commented_steps, 0);
        let plan = plan_from(&generated);
        assert_eq!(plan.steps()[0].path, "/api/runs");
        assert_eq!(plan.steps()[0].save["run_id"].path, "$.items[0].id");
        assert_eq!(plan.steps()[1].path, "/api/runs/{{run_id}}/config");
        assert_eq!(plan.steps()[1].expect_status, vec![200]);
    }

    #[test]
    fn unchained_path_param_get_is_commented_with_todo() {
        let routes = vec![
            route(
                Method::Get,
                "/healthz",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/runs/{id}",
                vec![ParameterDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    name: "id".to_owned(),
                    location: ParameterLocation::Path,
                    required: true,
                    schema_type: SchemaType::String,
                    format: None,
                    pattern: None,
                    citation: citation(),
                    description: None,
                }],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 1);
        assert_eq!(generated.commented_steps, 1);
        assert!(
            generated
                .toml
                .contains("# TODO: provide values for unresolved path parameter")
        );
        assert!(
            generated
                .toml
                .contains("# [[steps]]\n# name = \"get-api-runs-id\"")
        );
        assert!(generated.toml.contains("# path = \"/api/runs/{{run_id}}\""));
        let plan = plan_from(&generated);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(plan.steps()[0].path, "/healthz");
    }

    #[test]
    fn required_query_parameter_keeps_get_commented() {
        let routes = vec![route(
            Method::Get,
            "/api/search",
            vec![ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "q".to_owned(),
                location: ParameterLocation::Query,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation(),
                description: None,
            }],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        )];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 0);
        assert_eq!(generated.commented_steps, 1);
        assert!(generated.toml.contains("required parameters"));
        assert!(generated.toml.contains("q (query)"));
        assert!(generated.toml.contains("# [[steps]]"));
    }

    #[test]
    fn mutating_steps_are_commented_with_body_and_documented_status() {
        let create = schema(
            "CreateRunRequest",
            BTreeMap::from([
                ("seed".to_owned(), prop(SchemaType::Integer)),
                ("dry_run".to_owned(), prop(SchemaType::Boolean)),
                ("name".to_owned(), scalar("name")),
                (
                    "tags".to_owned(),
                    PropertyDraft {
                        constraints: crate::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: SchemaType::Array,
                        format: None,
                        schema_ref: None,
                        required: false,
                        citation: citation(),
                        description: None,
                        properties: BTreeMap::new(),
                        items: Some(Box::new(scalar("tag"))),
                    },
                ),
                (
                    "meta".to_owned(),
                    PropertyDraft {
                        constraints: crate::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: SchemaType::Object,
                        format: None,
                        schema_ref: None,
                        required: false,
                        citation: citation(),
                        description: None,
                        properties: BTreeMap::from([("note".to_owned(), scalar("note"))]),
                        items: None,
                    },
                ),
            ]),
        );
        let routes = vec![
            route(
                Method::Get,
                "/healthz",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Post,
                "/api/runs",
                Vec::new(),
                Some(RequestBodyDraft {
                    content_type: "application/json".to_owned(),
                    required: false,
                    schema_ref: Some("CreateRunRequest".to_owned()),
                    properties: BTreeMap::new(),
                    citation: citation(),
                    description: None,
                }),
                BTreeMap::from([
                    response_inline(BTreeMap::new(), "201"),
                    response_inline(BTreeMap::new(), "400"),
                    response_inline(BTreeMap::new(), "default"),
                ]),
            ),
            route(
                Method::Delete,
                "/api/runs",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "204")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &schema_map(&[create])).expect("generate");
        assert_eq!(generated.ready_steps, 1);
        assert_eq!(generated.commented_steps, 2);
        assert!(
            generated
                .toml
                .contains("# Inactive by default: POST changes server state.")
        );
        assert!(generated.toml.contains(
            "# json = { dry_run = false, meta = { note = \"\" }, name = \"\", seed = 0, tags = [] }"
        ));
        assert!(generated.toml.contains("# expect_status = [201]"));
        assert!(generated.toml.contains("# expect_status = [204]"));
        let plan = plan_from(&generated);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(plan.steps()[0].path, "/healthz");
    }

    #[test]
    fn expect_status_maps_documented_2xx_and_range() {
        let routes = vec![
            route(
                Method::Get,
                "/a",
                Vec::new(),
                None,
                BTreeMap::from([
                    response_inline(BTreeMap::new(), "201"),
                    response_inline(BTreeMap::new(), "200"),
                    response_inline(BTreeMap::new(), "404"),
                    response_inline(BTreeMap::new(), "default"),
                ]),
            ),
            route(
                Method::Get,
                "/b",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "2XX")]),
            ),
            route(
                Method::Get,
                "/c",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "default")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        let plan = plan_from(&generated);
        assert_eq!(plan.steps()[0].expect_status, vec![200, 201]);
        assert_eq!(plan.steps()[1].expect_status, vec![200]);
        assert_eq!(plan.steps()[2].expect_status, vec![200]);
    }

    #[test]
    fn expect_status_falls_back_to_200_for_error_only_routes() {
        let routes = vec![
            route(
                Method::Get,
                "/only-404",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "404")]),
            ),
            route(
                Method::Get,
                "/bad-request-default",
                Vec::new(),
                None,
                BTreeMap::from([
                    response_inline(BTreeMap::new(), "400"),
                    response_inline(BTreeMap::new(), "default"),
                ]),
            ),
            route(
                Method::Get,
                "/server-error",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "500")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        let plan = plan_from(&generated);
        assert_eq!(plan.steps().len(), 3);
        for step in plan.steps() {
            assert_eq!(
                step.expect_status,
                vec![200],
                "step {} must fall back to [200]",
                step.name
            );
        }
    }

    fn path_parameter(name: &str) -> ParameterDraft {
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: name.to_owned(),
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation(),
            description: None,
        }
    }

    fn provider(path: &str) -> RouteFragment {
        route(
            Method::Get,
            path,
            Vec::new(),
            None,
            BTreeMap::from([response_inline(
                BTreeMap::from([("id".to_owned(), scalar("id"))]),
                "200",
            )]),
        )
    }

    #[test]
    fn hyphen_and_dot_placeholders_match_declared_parameters_with_or_without_drafts() {
        let routes = vec![
            provider("/api/users"),
            provider("/api/files"),
            route(
                Method::Get,
                "/api/users/{user-id}",
                vec![path_parameter("user-id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/files/{file.name}",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 4);
        assert_eq!(generated.commented_steps, 0);
        let plan = plan_from(&generated);
        let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
        assert!(paths.contains(&"/api/users/{{user_id}}"), "{paths:?}");
        assert!(paths.contains(&"/api/files/{{file_name}}"), "{paths:?}");
        let users = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/users")
            .expect("users provider step");
        assert_eq!(users.save["user_id"].path, "$.id");
        let files = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/files")
            .expect("files provider step");
        assert_eq!(files.save["file_id"].path, "$.id");
    }

    #[test]
    fn placeholder_variable_collisions_within_route_get_unique_names() {
        let routes = vec![route(
            Method::Get,
            "/api/things/{a-b}/{a_b}",
            vec![path_parameter("a-b"), path_parameter("a_b")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        )];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 0);
        assert_eq!(generated.commented_steps, 1);
        assert!(
            generated
                .toml
                .contains("# path = \"/api/things/{{a_b}}/{{a_b_2}}\""),
            "{}",
            generated.toml
        );
        assert!(
            generated.toml.contains("{{a_b}}, {{a_b_2}}"),
            "{}",
            generated.toml
        );
    }

    #[test]
    fn chain_collision_between_resource_id_and_user_id_placeholder() {
        let mut provider_route = provider("/api/users");
        provider_route.responses = BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([
                    ("id".to_owned(), scalar("id")),
                    ("user_id".to_owned(), scalar("user_id")),
                ]),
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
            },
        )]);
        let routes = vec![
            provider_route,
            route(
                Method::Get,
                "/api/users/{id}",
                vec![path_parameter("id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/users/{user_id}",
                vec![path_parameter("user_id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 3);
        let plan = plan_from(&generated);
        let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
        assert!(paths.contains(&"/api/users/{{user_id}}"), "{paths:?}");
        assert!(paths.contains(&"/api/users/{{user_id_2}}"), "{paths:?}");
        let provider_step = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/users")
            .expect("provider step");
        assert_eq!(provider_step.save["user_id"].path, "$.id");
        assert_eq!(provider_step.save["user_id_2"].path, "$.user_id");
    }

    #[test]
    fn parallel_routes_sharing_multi_id_provider_keep_distinct_saves() {
        let mut provider_route = provider("/api/widgets");
        provider_route.responses = BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([
                    ("id".to_owned(), scalar("id")),
                    ("widget_id".to_owned(), scalar("widget_id")),
                ]),
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
            },
        )]);
        let routes = vec![
            provider_route,
            route(
                Method::Get,
                "/api/widgets/{id}/parts",
                vec![path_parameter("id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/widgets/{widget-id}/owner",
                vec![path_parameter("widget-id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 3);
        let plan = plan_from(&generated);
        let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
        assert!(
            paths.contains(&"/api/widgets/{{widget_id}}/parts"),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"/api/widgets/{{widget_id_2}}/owner"),
            "{paths:?}"
        );
        let provider_step = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/widgets")
            .expect("provider step");
        assert_eq!(provider_step.save["widget_id"].path, "$.id");
        assert_eq!(provider_step.save["widget_id_2"].path, "$.widget_id");
    }

    #[test]
    fn chosen_id_candidate_prefers_raw_or_sanitized_field_matches() {
        let mut users_provider = provider("/api/users");
        users_provider.responses = BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([
                    ("id".to_owned(), scalar("id")),
                    ("user_id".to_owned(), scalar("user_id")),
                ]),
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
            },
        )]);
        let mut accounts_provider = provider("/api/accounts");
        accounts_provider.responses = BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([
                    ("id".to_owned(), scalar("id")),
                    ("account_id".to_owned(), scalar("account_id")),
                ]),
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
            },
        )]);
        let routes = vec![
            users_provider,
            accounts_provider,
            route(
                Method::Get,
                "/api/users/{user-id}",
                vec![path_parameter("user-id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/accounts/{account.id}",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 4);
        let plan = plan_from(&generated);
        let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
        assert!(paths.contains(&"/api/users/{{user_id}}"), "{paths:?}");
        assert!(paths.contains(&"/api/accounts/{{account_id}}"), "{paths:?}");
        let users = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/users")
            .expect("users provider");
        assert_eq!(users.save["user_id"].path, "$.user_id");
        let accounts = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/accounts")
            .expect("accounts provider");
        assert_eq!(accounts.save["account_id"].path, "$.account_id");
    }

    #[test]
    fn constrained_and_angle_and_colon_placeholders_extract_parameter_names() {
        let routes = vec![
            provider("/api/runs"),
            route(
                Method::Get,
                "/api/runs/{id:[0-9]+}",
                vec![path_parameter("id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/runs/<int:id>/detail",
                vec![path_parameter("id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/runs/:user-id/extra",
                vec![path_parameter("user-id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 4);
        assert_eq!(generated.commented_steps, 0);
        let plan = plan_from(&generated);
        let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
        assert!(paths.contains(&"/api/runs/{{run_id}}"), "{paths:?}");
        assert!(paths.contains(&"/api/runs/{{run_id}}/detail"), "{paths:?}");
        assert!(paths.contains(&"/api/runs/{{user_id}}/extra"), "{paths:?}");
        assert!(!generated.toml.contains("path = \"/api/runs/{id:[0-9]+}\""));
    }

    #[test]
    fn catch_all_placeholders_force_steps_commented_with_unsupported_todo() {
        let routes = vec![
            provider("/api/files"),
            route(
                Method::Get,
                "/api/files/{*rest}",
                vec![path_parameter("rest")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/files/<*tail>",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 1);
        assert_eq!(generated.commented_steps, 2);
        assert_eq!(
            generated
                .toml
                .matches("TODO: unsupported path placeholder")
                .count(),
            2,
            "{}",
            generated.toml
        );
        assert!(generated.toml.contains("# path = \"/api/files/{{rest}}\""));
        assert!(generated.toml.contains("# path = \"/api/files/{{tail}}\""));
        assert!(!generated.toml.contains("path = \"/api/files/{*rest}\""));
        let plan = plan_from(&generated);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(plan.steps()[0].path, "/api/files");
    }

    #[test]
    fn save_hints_come_only_from_success_responses() {
        let routes = vec![
            route(
                Method::Get,
                "/api/widgets",
                Vec::new(),
                None,
                BTreeMap::from([
                    response_inline(BTreeMap::from([("id".to_owned(), scalar("id"))]), "default"),
                    response_inline(BTreeMap::from([("id".to_owned(), scalar("id"))]), "404"),
                ]),
            ),
            route(
                Method::Get,
                "/api/broken",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(
                    BTreeMap::from([("id".to_owned(), scalar("id"))]),
                    "500",
                )]),
            ),
            route(
                Method::Get,
                "/api/okay",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(
                    BTreeMap::from([("id".to_owned(), scalar("id"))]),
                    "2XX",
                )]),
            ),
            route(
                Method::Get,
                "/api/widgets/{id}",
                vec![path_parameter("id")],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
        assert_eq!(generated.ready_steps, 3);
        assert_eq!(generated.commented_steps, 1);
        assert!(
            generated
                .toml
                .contains("# TODO: provide values for unresolved path parameter"),
            "{}",
            generated.toml
        );
        let plan = plan_from(&generated);
        let widgets = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/widgets")
            .expect("widgets step");
        assert!(widgets.save.is_empty(), "{:?}", widgets.save);
        let broken = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/broken")
            .expect("broken step");
        assert!(broken.save.is_empty(), "{:?}", broken.save);
        let okay = plan
            .steps()
            .iter()
            .find(|step| step.path == "/api/okay")
            .expect("okay step");
        assert_eq!(okay.save["okay_id"].path, "$.id");
    }

    #[test]
    fn all_commented_plan_still_validates_invalid_auth_header() {
        let mut post = route(
            Method::Post,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "201")]),
        );
        post.security = Some(SecurityDraft {
            scheme: "api_key".to_owned(),
            name: "gateKey".to_owned(),
            header_name: Some("Bad Header".to_owned()),
            citation: citation(),
        });
        let err = generate_probe_plan(&[post], &BTreeMap::new()).expect_err("invalid header");
        assert!(
            err.to_string().contains("invalid auth header name"),
            "{err}"
        );

        // A valid all-commented plan (ready_steps == 0) still succeeds.
        let mut valid = route(
            Method::Post,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "201")]),
        );
        valid.security = Some(SecurityDraft {
            scheme: "api_key".to_owned(),
            name: "gateKey".to_owned(),
            header_name: Some("X-Gate-Key".to_owned()),
            citation: citation(),
        });
        let generated = generate_probe_plan(&[valid], &BTreeMap::new()).expect("valid skeleton");
        assert_eq!(generated.ready_steps, 0);
        assert_eq!(generated.commented_steps, 1);
        assert!(generated.auth_configured);
    }

    #[test]
    fn auth_block_maps_bearer_api_key_and_none() {
        let base_route = || {
            route(
                Method::Get,
                "/api/runs",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            )
        };
        let schemas = BTreeMap::new();

        let mut bearer = base_route();
        bearer.security = Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: citation(),
        });
        let generated = generate_probe_plan(&[bearer], &schemas).expect("bearer");
        assert!(generated.auth_configured);
        assert!(generated.toml.contains(
            "[auth]\nheader = \"Authorization\"\nvalue = \"Bearer ${NASCA_PROBE_TOKEN}\""
        ));

        let mut api_key = base_route();
        api_key.security = Some(SecurityDraft {
            scheme: "api_key".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: Some("X-API-Key".to_owned()),
            citation: citation(),
        });
        let generated = generate_probe_plan(&[api_key], &schemas).expect("api key");
        assert!(
            generated
                .toml
                .contains("[auth]\nheader = \"X-API-Key\"\nvalue = \"${NASCA_PROBE_TOKEN}\"")
        );

        let mut named = base_route();
        named.security = Some(SecurityDraft {
            scheme: "api_key".to_owned(),
            name: "X-Scheme-Key".to_owned(),
            header_name: None,
            citation: citation(),
        });
        let generated = generate_probe_plan(&[named], &schemas).expect("named api key");
        assert!(generated.toml.contains("header = \"X-Scheme-Key\""));

        let generated = generate_probe_plan(&[base_route()], &schemas).expect("no auth");
        assert!(!generated.auth_configured);
        assert!(!generated.toml.contains("[auth]"));
    }

    #[test]
    fn generation_is_deterministic_deduped_and_orders_providers_first() {
        let routes = vec![
            route(
                Method::Get,
                "/api/aa/{id}",
                vec![ParameterDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    name: "id".to_owned(),
                    location: ParameterLocation::Path,
                    required: true,
                    schema_type: SchemaType::String,
                    format: None,
                    pattern: None,
                    citation: citation(),
                    description: None,
                }],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/aa/{id}",
                vec![ParameterDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    name: "id".to_owned(),
                    location: ParameterLocation::Path,
                    required: true,
                    schema_type: SchemaType::String,
                    format: None,
                    pattern: None,
                    citation: citation(),
                    description: None,
                }],
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/aa",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(
                    BTreeMap::from([("id".to_owned(), scalar("id"))]),
                    "200",
                )]),
            ),
        ];
        let first = generate_probe_plan(&routes, &BTreeMap::new()).expect("first");
        let second = generate_probe_plan(&routes, &BTreeMap::new()).expect("second");
        assert_eq!(first.toml, second.toml);
        assert_eq!(first.steps, 2);
        assert_eq!(first.ready_steps, 2);
        assert_eq!(first.commented_steps, 0);
        let plan = plan_from(&first);
        assert_eq!(plan.steps()[0].path, "/api/aa");
        assert_eq!(plan.steps()[0].save["aa_id"].path, "$.id");
        assert_eq!(plan.steps()[1].path, "/api/aa/{{aa_id}}");
    }

    #[test]
    fn missing_schema_ref_and_empty_routes_are_errors() {
        let routes = vec![route(
            Method::Get,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_ref("Missing", "200")]),
        )];
        let err = generate_probe_plan(&routes, &BTreeMap::new()).expect_err("missing schema");
        assert!(err.to_string().contains("unknown schema"), "{err}");

        let err = generate_probe_plan(&[], &BTreeMap::new()).expect_err("no routes");
        assert!(err.to_string().contains("no route operations"), "{err}");
    }

    #[test]
    fn kindread_like_fixture_generates_every_safe_get_step() {
        let items = PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Array,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation(),
            description: None,
            properties: BTreeMap::new(),
            items: Some(Box::new(PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Object,
                format: None,
                schema_ref: None,
                required: true,
                citation: citation(),
                description: None,
                properties: BTreeMap::from([
                    ("id".to_owned(), scalar("id")),
                    ("status".to_owned(), scalar("status")),
                ]),
                items: None,
            })),
        };
        let run_list = schema("RunList", BTreeMap::from([("items".to_owned(), items)]));
        let path_parameter = || {
            vec![ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "id".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation(),
                description: None,
            }]
        };
        let routes = vec![
            route(
                Method::Get,
                "/healthz",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(
                    BTreeMap::from([("status".to_owned(), scalar("status"))]),
                    "200",
                )]),
            ),
            route(
                Method::Get,
                "/api/runs",
                Vec::new(),
                None,
                BTreeMap::from([response_ref("RunList", "200")]),
            ),
            route(
                Method::Get,
                "/api/runs/{id}/config",
                path_parameter(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Get,
                "/api/runs/{id}/metrics",
                path_parameter(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
            route(
                Method::Post,
                "/api/runs",
                Vec::new(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "201")]),
            ),
            route(
                Method::Delete,
                "/api/runs/{id}",
                path_parameter(),
                None,
                BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
            ),
        ];
        let generated = generate_probe_plan(&routes, &schema_map(&[run_list])).expect("generate");
        assert_eq!(generated.ready_steps, 4);
        assert_eq!(generated.commented_steps, 2);
        let plan = plan_from(&generated);
        let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/api/runs",
                "/api/runs/{{run_id}}/config",
                "/api/runs/{{run_id}}/metrics",
                "/healthz",
            ]
        );
        assert_eq!(plan.steps()[0].save["run_id"].path, "$.items[0].id");

        // State-changing POST and DELETE steps are emitted commented out with
        // the chain variable available for the DELETE path.
        assert!(
            generated
                .toml
                .contains("# Inactive by default: POST changes server state.")
        );
        assert!(
            generated
                .toml
                .contains("# Inactive by default: DELETE changes server state.")
        );
        assert!(generated.toml.contains("# path = \"/api/runs/{{run_id}}\""));
        assert!(generated.toml.contains("# expect_status = [201]"));
    }

    #[test]
    fn custom_base_url_is_still_localhost_only() {
        let routes = vec![route(
            Method::Get,
            "/healthz",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        )];
        let generated =
            generate_probe_plan_with_base_url(&routes, &BTreeMap::new(), "http://127.0.0.1:9999")
                .expect("localhost override");
        assert!(
            generated
                .toml
                .contains("base_url = \"http://127.0.0.1:9999\"")
        );

        let err =
            generate_probe_plan_with_base_url(&routes, &BTreeMap::new(), "http://example.com:8080")
                .expect_err("remote refused");
        assert!(err.to_string().contains("remote probe host"), "{err}");
    }
}
