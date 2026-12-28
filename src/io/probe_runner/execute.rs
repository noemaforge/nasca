use super::model::{
    AuthConfig, EnvTemplateSegment, JsonPathSegment, Method, ProbeError, Step, fence_host,
    is_localhost_url, validate_base_url,
};
use super::outcome::{ProbeRunError, ProbeRunResult, RunOptions, StepOutcome};
use super::plan::{ProbePlan, is_valid_identifier, refused_mutation_message};
use crate::core::fence::{Caller, Grant, Refusal, fence};
use crate::core::probe::NegativeVerdict;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

/// Executes a validated probe plan.
///
/// ## Runtime policy
///
/// - **Policy revalidation:** `plan`'s `base_url` is revalidated against the
///   [`BaseUrlPolicy`] stored on the plan at construction before any request;
///   a manually assembled or stale plan that targets a remote host without the
///   required policy is refused with [`ProbeRunError::InvalidBaseUrl`].
/// - **Auth:** `[auth]` is expanded from the injected `env` lookup at run
///   time. The expanded header is sent on every authenticated request except
///   when a step header with the same name (case-insensitive) overrides it.
///   Missing environment variables, or expanded values containing control
///   characters, fail preflight with [`ProbeRunError`] before any HTTP request.
/// - **Ordering and continuation:** Steps run strictly in order. Preflight
///   failures (invalid base URL, auth expansion failure) return `Err`; after
///   preflight, every step receives a [`StepOutcome`] and later steps still
///   run. A status mismatch sets `status_matched = false` (it is not itself a
///   step error) and does not prevent parsing/saving from the response. If a
///   step's `save` cannot be captured (invalid JSON or missing path), the
///   step records an error and publishes none of that step's variables;
///   dependent later steps fail with [`ProbeRunError::UnresolvedPlaceholder`].
/// - **Paths:** `{{var}}` values in paths are percent-encoded as a single
///   path segment (only ASCII alphanumerics, `-`, `_`, `.`, `~` remain
///   literal), so `/`, `?`, `#`, `%` and similar cannot inject segments or
///   query text. A value that is exactly `.` or `..`, or that contains `\`,
///   is rejected. The resolved URL origin must equal the base origin.
/// - **Headers/body/JSON:** `{{var}}` values are substituted as raw text
///   (strings use their unquoted contents; numbers/booleans/objects/arrays
///   use compact JSON). Header substitution rejects control characters. JSON
///   string values are substituted before `serde_json` serializes the body,
///   so quotes/newlines in values are escaped correctly. A `json` step gets
///   `Content-Type: application/json` unless it supplies that header. A
///   `body` step sends its raw UTF-8 bytes with no implicit content type.
///   A body or JSON body explicitly set on GET/HEAD is sent as given; no body
///   is synthesized otherwise.
/// - **Redirects / limits / encoding:** Automatic redirects are disabled; a
///   3xx response is recorded as the step status and its `Location` is not
///   followed. Responses are read with a byte cap (`max_response_size`)
///   and non-UTF-8/non-JSON bodies do not error unless `save` requires JSON.
/// - **Unauthenticated probe:** With `check_unauthenticated` and `[auth]`,
///   each step first sends the same request without the `[auth]` header
///   (including omitting any step override of that header name) and records
///   only its status; failures are ignored. Because this duplicates every
///   step, including mutating verbs, it is off by default.
#[derive(Debug, Clone)]
pub struct ProbeRunner {
    options: RunOptions,
}

impl ProbeRunner {
    /// Create a runner with the given options.
    #[must_use]
    pub fn new(options: RunOptions) -> Self {
        Self { options }
    }

    /// Options this runner executes with.
    #[must_use]
    pub fn options(&self) -> &RunOptions {
        &self.options
    }

    /// Execute `plan` using the runner's options and the injected environment.
    pub fn run(
        &self,
        plan: &ProbePlan,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<ProbeRunResult, ProbeRunError> {
        run_plan(plan, &self.options, env)
    }
}

/// Execute `plan` in step order with `options` and the injected `env` lookup.
///
/// See [`ProbeRunner`] for the full runtime policy.
pub fn run_plan(
    plan: &ProbePlan,
    options: &RunOptions,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<ProbeRunResult, ProbeRunError> {
    let base_url = validate_base_url(plan.base_url(), plan.policy()).map_err(|err| {
        let reason = match err {
            ProbeError::InvalidBaseUrl { reason } => reason,
            other => other.to_string(),
        };
        ProbeRunError::InvalidBaseUrl { reason }
    })?;
    if plan.steps().is_empty() {
        return Err(ProbeRunError::InvalidPlan {
            reason: "probe plan must define at least one step".to_string(),
        });
    }

    if let Some(step) = plan.refused_mutation() {
        return Err(ProbeRunError::InvalidPlan {
            reason: refused_mutation_message(step),
        });
    }

    let auth = plan
        .auth()
        .map(|config| expand_auth(config, env))
        .transpose()?;

    let agent = http_agent(&base_url, options.timeout, "nasca-probe/0.1");

    let base_origin = base_url.origin().ascii_serialization();
    let mut variables: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let mut steps = Vec::with_capacity(plan.steps().len());

    for step in plan.steps() {
        steps.push(execute_step(
            &agent,
            plan.grant(),
            &base_url,
            &base_origin,
            auth.as_ref(),
            step,
            options,
            &mut variables,
        ));
    }

    Ok(ProbeRunResult {
        base_url: plan.base_url().to_string(),
        auth_configured: plan.auth().is_some(),
        steps,
    })
}

/// The client for requests to `base_url`. It follows no redirects.
pub(crate) fn http_agent(base_url: &Url, timeout: Duration, user_agent: &str) -> ureq::Agent {
    let builder = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout))
        .timeout_per_read(Some(timeout))
        .user_agent(user_agent);
    // A loopback request must never be routed through an environment proxy
    // (HTTP_PROXY / HTTPS_PROXY / ALL_PROXY): the localhost safety lock
    // guarantees the target is local, and honoring a proxy would let it
    // capture or refuse a request that is supposed to stay on the machine.
    // Remote requests keep the environment proxy (there is no lock to
    // protect and operators may need it to reach the host).
    let builder = if is_localhost_url(base_url) {
        builder.proxy(None)
    } else {
        builder
    };
    builder.build().into()
}

/// Expanded `[auth]` header. Deliberately does not derive `Debug` so secret
/// values cannot leak through formatting.
struct PreparedAuth {
    header: String,
    value: String,
}

fn expand_auth(
    auth: &AuthConfig,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<PreparedAuth, ProbeRunError> {
    let segments = auth
        .template_segments()
        .map_err(|err| ProbeRunError::InvalidAuthConfig {
            header: auth.header.clone(),
            reason: err.to_string(),
        })?;
    let mut value = String::new();
    for segment in segments {
        match segment {
            EnvTemplateSegment::Literal(text) => value.push_str(&text),
            EnvTemplateSegment::Var(name) => match env(&name) {
                Some(found) => value.push_str(&found),
                None => return Err(ProbeRunError::MissingEnvVar { var: name }),
            },
        }
    }
    if value.chars().any(char::is_control) {
        return Err(ProbeRunError::InvalidAuthHeader {
            header: auth.header.clone(),
            reason: "expanded value contains control characters".to_string(),
        });
    }
    Ok(PreparedAuth {
        header: auth.header.clone(),
        value,
    })
}

/// A request that is ready to be sent by [`send_request`].
#[derive(Clone)]
pub(crate) struct PreparedRequest {
    /// Who sends it, for the fence.
    pub(crate) caller: Caller,
    /// What a person has allowed.
    pub(crate) grant: Grant,
    pub(crate) method: Method,
    pub(crate) url: Url,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Vec<u8>>,
}

#[allow(clippy::too_many_arguments)]
fn execute_step(
    agent: &ureq::Agent,
    grant: Grant,
    base_url: &Url,
    base_origin: &str,
    auth: Option<&PreparedAuth>,
    step: &Step,
    options: &RunOptions,
    variables: &mut BTreeMap<String, serde_json::Value>,
) -> StepOutcome {
    let mut outcome = StepOutcome {
        name: step.name.clone(),
        method: step.method,
        path_template: step.path.clone(),
        path_resolved: None,
        status: None,
        status_matched: false,
        expected_status: step.expect_status.clone(),
        unauthenticated_status: None,
        saved_variables: BTreeMap::new(),
        response_json: None,
        response_content_type: None,
        error: None,
        negative: step.negative.clone(),
    };
    if let Err(error) = execute_step_inner(
        agent,
        grant,
        base_url,
        base_origin,
        auth,
        step,
        options,
        variables,
        &mut outcome,
    ) {
        outcome.error = Some(error);
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn execute_step_inner(
    agent: &ureq::Agent,
    grant: Grant,
    base_url: &Url,
    base_origin: &str,
    auth: Option<&PreparedAuth>,
    step: &Step,
    options: &RunOptions,
    variables: &mut BTreeMap<String, serde_json::Value>,
    outcome: &mut StepOutcome,
) -> Result<(), ProbeRunError> {
    let rendered_path = render_path(&step.path, &step.name, variables)?;
    if rendered_path.contains('\\') {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must not contain `\\`".to_string(),
        });
    }
    if !rendered_path.starts_with('/') {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must begin with '/'".to_string(),
        });
    }
    if rendered_path
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must not contain control characters or whitespace".to_string(),
        });
    }

    let resolved = base_url
        .join(&rendered_path)
        .map_err(|err| ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: err.to_string(),
        })?;
    if !same_origin(base_url, &resolved) {
        return Err(ProbeRunError::OriginChanged {
            step: step.name.clone(),
            base_origin: base_origin.to_string(),
            resolved_origin: resolved.origin().ascii_serialization(),
        });
    }
    if rendered_path.starts_with("//") {
        return Err(ProbeRunError::InvalidUrl {
            step: step.name.clone(),
            reason: "path must not start with '//'".to_string(),
        });
    }
    if !resolved.username().is_empty() || resolved.password().is_some() {
        return Err(ProbeRunError::OriginChanged {
            step: step.name.clone(),
            base_origin: base_origin.to_string(),
            resolved_origin: resolved.origin().ascii_serialization(),
        });
    }
    let mut resolved_path = resolved.path().to_string();
    if let Some(query) = resolved.query() {
        resolved_path.push('?');
        resolved_path.push_str(query);
    }
    outcome.path_resolved = Some(resolved_path);

    let mut headers = Vec::new();
    for (name, template) in &step.headers {
        let value = render_template(template, &step.name, variables, |_, text| {
            Ok(text.to_string())
        })?;
        if value.chars().any(char::is_control) {
            return Err(ProbeRunError::InvalidHeaderValue {
                step: step.name.clone(),
                header: name.clone(),
                reason: "substituted value contains control characters".to_string(),
            });
        }
        headers.push((name.clone(), value));
    }
    if let Some(auth) = auth
        && !has_header(&headers, &auth.header)
    {
        headers.push((auth.header.clone(), auth.value.clone()));
    }

    let body = if let Some(json) = &step.json {
        if !has_header(&headers, "content-type") {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        let substituted = substitute_json(json, &step.name, variables)?;
        let bytes = serde_json::to_vec(&substituted).map_err(|err| ProbeRunError::Json {
            step: step.name.clone(),
            message: format!("failed to serialize JSON body: {err}"),
        })?;
        Some(bytes)
    } else if let Some(raw) = &step.body {
        let substituted =
            render_template(raw, &step.name, variables, |_, text| Ok(text.to_string()))?;
        Some(substituted.into_bytes())
    } else {
        None
    };

    let prepared = PreparedRequest {
        caller: step.caller(),
        grant,
        method: step.method,
        url: resolved,
        headers,
        body,
    };

    // A refusal without credentials says nothing about invalid input.
    if options.check_unauthenticated
        && step.negative.is_none()
        && let Some(auth) = auth
    {
        let mut unauthenticated = prepared.clone();
        unauthenticated
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case(&auth.header));
        if let Ok(response) = send_request(agent, &unauthenticated, &step.name) {
            outcome.unauthenticated_status = Some(response.status().as_u16());
        }
    }

    let response = send_request(agent, &prepared, &step.name)?;
    let status = response.status().as_u16();
    outcome.status = Some(status);
    outcome.status_matched = match outcome.negative_verdict() {
        Some(verdict) => verdict == NegativeVerdict::Rejected,
        None => step.expect_status.contains(&status),
    };
    outcome.response_content_type = response
        .headers()
        .get(ureq::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);

    let mut body = response.into_body();
    let bytes = match body
        .with_config()
        .limit(options.max_response_size as u64)
        .read_to_vec()
    {
        Ok(bytes) => bytes,
        Err(ureq::Error::BodyExceedsLimit(_)) => {
            return Err(ProbeRunError::ResponseTooLarge {
                step: step.name.clone(),
                limit: options.max_response_size,
            });
        }
        Err(err) => return Err(map_ureq_error(&step.name, err)),
    };

    let response_json = if bytes.is_empty() {
        None
    } else {
        match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(value) => Some(value),
            Err(err) => {
                if !step.save.is_empty() {
                    return Err(ProbeRunError::Json {
                        step: step.name.clone(),
                        message: format!("response body is not valid JSON: {err}"),
                    });
                }
                None
            }
        }
    };

    outcome.response_json = response_json.clone();
    if !step.save.is_empty() {
        let Some(json) = &response_json else {
            return Err(ProbeRunError::Json {
                step: step.name.clone(),
                message: "response body is empty; cannot capture saved variables".to_string(),
            });
        };
        let mut captured = BTreeMap::new();
        for (variable, spec) in &step.save {
            let value =
                resolve_json_path(json, &spec.segments).ok_or_else(|| ProbeRunError::SavePath {
                    step: step.name.clone(),
                    variable: variable.clone(),
                    path: spec.path.clone(),
                })?;
            captured.insert(variable.clone(), value.clone());
        }
        for (variable, value) in &captured {
            variables.insert(variable.clone(), value.clone());
        }
        outcome.saved_variables = captured;
    }

    Ok(())
}

fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers
        .iter()
        .any(|(header, _)| header.eq_ignore_ascii_case(name))
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host() == b.host()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn value_to_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn render_template<F>(
    template: &str,
    step: &str,
    variables: &BTreeMap<String, serde_json::Value>,
    mut transform: F,
) -> Result<String, ProbeRunError>
where
    F: FnMut(&str, &str) -> Result<String, ProbeRunError>,
{
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    loop {
        let Some(start) = rest.find("{{") else {
            if rest.contains("}}") {
                return Err(ProbeRunError::InvalidPlaceholder {
                    step: step.to_string(),
                    message: "stray `}}` without a matching `{{` placeholder".to_string(),
                });
            }
            output.push_str(rest);
            break;
        };
        let before = &rest[..start];
        if before.contains("}}") {
            return Err(ProbeRunError::InvalidPlaceholder {
                step: step.to_string(),
                message: "stray `}}` without a matching `{{` placeholder".to_string(),
            });
        }
        output.push_str(before);
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return Err(ProbeRunError::InvalidPlaceholder {
                step: step.to_string(),
                message: "unclosed `{{` placeholder".to_string(),
            });
        };
        let name = &after_open[..end];
        if !is_valid_identifier(name) {
            return Err(ProbeRunError::InvalidPlaceholder {
                step: step.to_string(),
                message: "placeholder name must match [A-Za-z_][A-Za-z0-9_]*".to_string(),
            });
        }
        let value = variables
            .get(name)
            .ok_or_else(|| ProbeRunError::UnresolvedPlaceholder {
                step: step.to_string(),
                variable: name.to_string(),
            })?;
        let text = value_to_text(value);
        output.push_str(&transform(name, &text)?);
        rest = &after_open[end + 2..];
    }
    Ok(output)
}

fn render_path(
    template: &str,
    step: &str,
    variables: &BTreeMap<String, serde_json::Value>,
) -> Result<String, ProbeRunError> {
    render_template(template, step, variables, |name, value| {
        if value.contains('\\') {
            return Err(ProbeRunError::UnsafePathValue {
                step: step.to_string(),
                variable: name.to_string(),
                reason: "value must not contain `\\`".to_string(),
            });
        }
        if value == "." || value == ".." {
            return Err(ProbeRunError::UnsafePathValue {
                step: step.to_string(),
                variable: name.to_string(),
                reason: "value must not be a `.` or `..` path segment".to_string(),
            });
        }
        Ok(encode_path_segment(value))
    })
}

pub(crate) fn encode_path_segment(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    encoded
}

fn substitute_json(
    value: &serde_json::Value,
    step: &str,
    variables: &BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Value, ProbeRunError> {
    match value {
        serde_json::Value::String(text) => Ok(serde_json::Value::String(render_template(
            text,
            step,
            variables,
            |_, value| Ok(value.to_string()),
        )?)),
        serde_json::Value::Array(items) => {
            let mut output = Vec::with_capacity(items.len());
            for item in items {
                output.push(substitute_json(item, step, variables)?);
            }
            Ok(serde_json::Value::Array(output))
        }
        serde_json::Value::Object(map) => {
            let mut output = serde_json::Map::with_capacity(map.len());
            for (key, item) in map {
                output.insert(key.clone(), substitute_json(item, step, variables)?);
            }
            Ok(serde_json::Value::Object(output))
        }
        other => Ok(other.clone()),
    }
}

fn resolve_json_path<'a>(
    value: &'a serde_json::Value,
    segments: &[JsonPathSegment],
) -> Option<&'a serde_json::Value> {
    let mut current = value;
    for segment in segments {
        current = match (segment, current) {
            (JsonPathSegment::Field(name), serde_json::Value::Object(map)) => map.get(name)?,
            (JsonPathSegment::Index(index), serde_json::Value::Array(items)) => {
                items.get(*index)?
            }
            _ => return None,
        };
    }
    Some(current)
}

fn to_http_method(method: Method) -> ureq::http::Method {
    use ureq::http::Method as HttpMethod;
    match method {
        Method::Get => HttpMethod::GET,
        Method::Post => HttpMethod::POST,
        Method::Put => HttpMethod::PUT,
        Method::Patch => HttpMethod::PATCH,
        Method::Delete => HttpMethod::DELETE,
        Method::Head => HttpMethod::HEAD,
        Method::Options => HttpMethod::OPTIONS,
        Method::Trace => HttpMethod::TRACE,
        Method::Connect => HttpMethod::CONNECT,
    }
}

/// Send a request that passes the fence. Every request of Nasca to an API goes
/// through here. `step` names it in errors.
pub(crate) fn send_request(
    agent: &ureq::Agent,
    request: &PreparedRequest,
    step: &str,
) -> Result<ureq::http::Response<ureq::Body>, ProbeRunError> {
    let refused = match fence_host(&request.url) {
        Some(host) => {
            fence(request.caller, host, request.method.as_str(), request.grant).map(refusal_message)
        }
        None => Some("the URL has no host"),
    };
    if let Some(reason) = refused {
        return Err(ProbeRunError::InvalidRequest {
            step: step.to_string(),
            reason: reason.to_string(),
        });
    }
    let mut builder = ureq::http::Request::builder()
        .method(to_http_method(request.method))
        .uri(request.url.as_str());
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let result = match &request.body {
        Some(bytes) => {
            let req = builder
                .body(bytes.clone())
                .map_err(|err| ProbeRunError::InvalidRequest {
                    step: step.to_string(),
                    reason: format!("could not build HTTP request: {err}"),
                })?;
            agent.run(req)
        }
        None => {
            let req = builder
                .body(())
                .map_err(|err| ProbeRunError::InvalidRequest {
                    step: step.to_string(),
                    reason: format!("could not build HTTP request: {err}"),
                })?;
            agent.run(req)
        }
    };
    result.map_err(|err| map_ureq_error(step, err))
}

/// Why the fence refuses a request.
pub(crate) const fn refusal_message(refusal: Refusal) -> &'static str {
    match refusal {
        Refusal::RemoteNotAllowed => "the host is not this machine, and --allow-remote is not set",
        Refusal::RemoteNotConfirmed => {
            "the host is not this machine, and --confirm-remote is not set"
        }
        Refusal::Mutation => "the method is not GET, and there is no opt-in for others",
    }
}

pub(crate) fn map_ureq_error(step: &str, err: ureq::Error) -> ProbeRunError {
    match err {
        ureq::Error::Timeout(_) => ProbeRunError::Timeout {
            step: step.to_string(),
        },
        ureq::Error::Io(io_err)
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            ProbeRunError::Timeout {
                step: step.to_string(),
            }
        }
        other => ProbeRunError::Http {
            step: step.to_string(),
            source: other.to_string(),
        },
    }
}
