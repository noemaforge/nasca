use super::model::{
    AuthConfig, BaseUrlPolicy, JsonPathSegment, Method, NegativeSpec, ProbeError, SaveSpec, Step,
    parse_env_template, validate_base_url,
};
use super::outcome::PROBE_PLAN_VERSION;
use super::reconcile::collapse_placeholders;
use crate::core::fence::{Grant, method_refusal};
use crate::core::path_template::normalize_path_template;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use url::Url;

/// A fully parsed and validated `nasca.probe.toml` plan.
///
/// Fields are private so callers cannot bypass parse-time validation. The
/// constructors ([`Self::from_toml_str`], [`Self::from_toml_str_with_policy`],
/// [`Self::from_path`], [`Self::from_path_with_policy`], and [`Self::new`]) are
/// the enforcement boundary for the localhost safety lock: they validate
/// `base_url` against the supplied [`BaseUrlPolicy`] and store that policy on
/// the plan. [`run_plan`] revalidates `base_url` against the stored policy
/// before sending any request.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbePlan {
    pub(super) base_url: String,
    pub(super) auth: Option<AuthConfig>,
    pub(super) steps: Vec<Step>,
    pub(super) policy: BaseUrlPolicy,
    pub(super) seed: Option<u64>,
    pub(super) allow_negative_mutations: bool,
}

impl ProbePlan {
    /// Construct a plan from already-typed parts under `policy`.
    ///
    /// Like the TOML/path constructors, this is an enforcement boundary:
    /// `base_url` is validated against `policy`, the policy is retained for
    /// [`run_plan`]'s revalidation, and any `[auth]` template/header is
    /// rechecked. Step fields are still validated at run time before each
    /// request.
    pub fn new(
        base_url: impl Into<String>,
        auth: Option<AuthConfig>,
        steps: Vec<Step>,
        policy: BaseUrlPolicy,
    ) -> Result<Self, ProbeError> {
        let base_url = base_url.into();
        validate_base_url(&base_url, policy)?;
        if let Some(config) = &auth {
            validate_header_name(&config.header).map_err(|message| ProbeError::InvalidAuth {
                message: format!("invalid auth header name: {message}"),
            })?;
            parse_env_template(&config.value)?;
        }
        if steps.is_empty() {
            return Err(ProbeError::InvalidPlan {
                message: "probe plan must define at least one [[steps]] entry".to_string(),
            });
        }
        Ok(Self {
            base_url,
            auth,
            steps,
            policy,
            seed: None,
            allow_negative_mutations: false,
        })
    }

    /// Let negative steps use methods other than `GET`. Without this,
    /// [`run_plan`] refuses a plan that has such a step.
    #[must_use]
    pub const fn with_negative_mutations(mut self, allow: bool) -> Self {
        self.allow_negative_mutations = allow;
        self
    }

    /// The seed that the invalid values were generated from, when recorded.
    #[must_use]
    pub const fn seed(&self) -> Option<u64> {
        self.seed
    }

    /// What the person who wrote and ran the plan has allowed.
    pub(super) const fn grant(&self) -> Grant {
        self.policy.grant(self.allow_negative_mutations)
    }

    /// The first negative step that needs an opt-in which the plan lacks.
    pub(super) fn refused_mutation(&self) -> Option<&Step> {
        self.steps.iter().find(|step| {
            method_refusal(step.caller(), step.method.as_str(), self.grant()).is_some()
        })
    }

    /// Validated base URL as written in the plan.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Optional environment-expanded auth header.
    #[must_use]
    pub fn auth(&self) -> Option<&AuthConfig> {
        self.auth.as_ref()
    }

    /// Ordered probe steps.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Policy retained from construction and revalidated by [`run_plan`].
    #[must_use]
    pub const fn policy(&self) -> BaseUrlPolicy {
        self.policy
    }

    /// Load a probe plan from TOML under the localhost-only safety policy.
    pub fn from_toml_str(input: &str) -> Result<Self, ProbeError> {
        Self::from_toml_str_with_policy(input, BaseUrlPolicy::LOCAL_ONLY)
    }

    /// Load a probe plan from TOML under the given remote-host policy.
    pub fn from_toml_str_with_policy(
        input: &str,
        policy: BaseUrlPolicy,
    ) -> Result<Self, ProbeError> {
        let raw: RawProbePlan = toml::from_str(input).map_err(ProbeError::Parse)?;
        Self::from_raw(raw, policy)
    }

    /// Load a probe plan from disk under the localhost-only safety policy.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ProbeError> {
        Self::from_path_with_policy(path, BaseUrlPolicy::LOCAL_ONLY)
    }

    /// Load a probe plan from disk under the given remote-host policy.
    pub fn from_path_with_policy(
        path: impl AsRef<Path>,
        policy: BaseUrlPolicy,
    ) -> Result<Self, ProbeError> {
        let path = path.as_ref();
        let input = fs::read_to_string(path).map_err(|source| ProbeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str_with_policy(&input, policy)
    }

    /// Validate a generated probe plan document without requiring an active
    /// `[[steps]]` entry.
    ///
    /// Unlike the normal plan constructors, this accepts a skeleton whose
    /// steps are all commented out so generation can still parse and validate
    /// `base_url`, `[auth]` header/template syntax, and any active steps
    /// before writing the file.
    pub(crate) fn validate_document(input: &str) -> Result<(), ProbeError> {
        let raw: RawProbePlan = toml::from_str(input).map_err(ProbeError::Parse)?;
        validate_plan_parts(raw, BaseUrlPolicy::LOCAL_ONLY, false)?;
        Ok(())
    }

    /// Re-parse the validated base URL as a [`url::Url`].
    pub fn base_url_url(&self) -> Result<Url, ProbeError> {
        Url::parse(&self.base_url).map_err(|err| ProbeError::InvalidBaseUrl {
            reason: err.to_string(),
        })
    }

    fn from_raw(raw: RawProbePlan, policy: BaseUrlPolicy) -> Result<Self, ProbeError> {
        let (seed, allow) = (raw.seed, raw.allow_negative_mutations.unwrap_or(false));
        let (base_url, auth, steps) = validate_plan_parts(raw, policy, true)?;
        let plan = Self::new(base_url, auth, steps, policy)?;
        let plan = Self { seed, ..plan }.with_negative_mutations(allow);
        match plan.refused_mutation() {
            Some(step) => Err(ProbeError::InvalidPlan {
                message: refused_mutation_message(step),
            }),
            None => Ok(plan),
        }
    }
}

pub(super) fn refused_mutation_message(step: &Step) -> String {
    format!(
        "negative step {:?} sends invalid input with {}, which can change data when the server \
         accepts it; set `allow_negative_mutations = true` in the plan to allow this",
        step.name,
        step.method.as_str()
    )
}

/// Refuse an unknown plan version, and negative steps in a plan that does not
/// say it is version 2. A plan without a version is version 1.
fn validate_plan_version(raw: &RawProbePlan) -> Result<(), ProbeError> {
    let version = raw.version.unwrap_or(1);
    if !(1..=PROBE_PLAN_VERSION).contains(&version) {
        return Err(ProbeError::InvalidPlan {
            message: format!(
                "unsupported plan version {version}; this Nasca reads versions 1 to \
                 {PROBE_PLAN_VERSION}"
            ),
        });
    }
    let newer = [
        ("seed", raw.seed.is_some()),
        (
            "allow_negative_mutations",
            raw.allow_negative_mutations.is_some(),
        ),
        (
            "negative",
            raw.steps.iter().any(|step| step.negative.is_some()),
        ),
    ];
    match newer.iter().find(|(_, used)| *used) {
        Some((name, _)) if version < 2 => Err(ProbeError::InvalidPlan {
            message: format!("`{name}` needs `version = 2` at the top of the plan"),
        }),
        _ => Ok(()),
    }
}

/// Parse-time validation shared by [`ProbePlan::from_raw`] and
/// [`ProbePlan::validate_document`].
fn validate_plan_parts(
    raw: RawProbePlan,
    policy: BaseUrlPolicy,
    require_steps: bool,
) -> Result<(String, Option<AuthConfig>, Vec<Step>), ProbeError> {
    validate_plan_version(&raw)?;
    validate_base_url(&raw.base_url, policy)?;
    let auth = raw.auth.map(validate_auth).transpose()?;

    if require_steps && raw.steps.is_empty() {
        return Err(ProbeError::InvalidPlan {
            message: "probe plan must define at least one [[steps]] entry".to_string(),
        });
    }

    let mut seen_names = BTreeSet::new();
    let mut saved_vars = BTreeSet::new();
    let mut steps = Vec::with_capacity(raw.steps.len());

    for (index, raw_step) in raw.steps.into_iter().enumerate() {
        let display_name = if raw_step.name.trim().is_empty() {
            None
        } else {
            Some(raw_step.name.clone())
        };
        let step = validate_step(raw_step, &seen_names, &saved_vars).map_err(|message| {
            ProbeError::InvalidStep {
                index,
                name: display_name,
                message,
            }
        })?;
        seen_names.insert(step.name.clone());
        for variable in step.save.keys() {
            saved_vars.insert(variable.clone());
        }
        steps.push(step);
    }

    Ok((raw.base_url, auth, steps))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProbePlan {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    allow_negative_mutations: Option<bool>,
    base_url: String,
    #[serde(default)]
    auth: Option<RawAuth>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAuth {
    #[serde(default)]
    header: Option<String>,
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    name: String,
    method: String,
    path: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    json: Option<serde_json::Value>,
    #[serde(default)]
    expect_status: Option<Vec<i64>>,
    #[serde(default)]
    save: BTreeMap<String, String>,
    #[serde(default)]
    negative: Option<NegativeSpec>,
}

/// Whether a path segment is one of a contract's, such as `{name}:cancel`, with
/// any text for each placeholder. A variable fits as a whole segment or in the
/// place of a placeholder, not for a part of the literal text.
fn segment_fits(expected: &str, sent: &str) -> bool {
    // A variable can hold the text of the whole segment.
    if sent == "{}" && expected.contains('{') {
        return true;
    }
    let mut literals =
        expected
            .split('{')
            .enumerate()
            .map(|(index, part)| match part.split_once('}') {
                Some((_, literal)) if index > 0 => literal,
                _ => part,
            });
    let Some(mut rest) = literals.next().and_then(|first| sent.strip_prefix(first)) else {
        return false;
    };
    let mut literals = literals.peekable();
    if literals.peek().is_none() {
        return rest.is_empty();
    }
    while let Some(literal) = literals.next() {
        if literals.peek().is_none() {
            return rest.ends_with(literal);
        }
        match rest.find(literal) {
            Some(at) => rest = &rest[at + literal.len()..],
            None => return false,
        }
    }
    true
}

/// Check a negative step: it calls the operation it names, saves nothing, and
/// expects only refusals.
fn validate_negative(raw: &RawStep, negative: &NegativeSpec) -> Result<(), String> {
    if negative.field.is_empty() {
        return Err("negative.field must not be empty".to_owned());
    }
    if !negative.operation.starts_with('/') {
        return Err("negative.operation must start with '/'".to_owned());
    }
    let operation = normalize_path_template(&negative.operation).path;
    // Not `canonical_step_path`: what is sent is text, and `:cancel` in it is no
    // parameter.
    let path = raw.path.split('?').next().unwrap_or_default();
    let path = collapse_placeholders(path);
    let present = |segment: &&str| !segment.is_empty();
    let operation_segments: Vec<&str> = operation.split('/').filter(present).collect();
    let segments: Vec<&str> = path.split('/').filter(present).collect();
    let fits = |(expected, sent): (&&str, &&str)| segment_fits(expected, sent);
    if operation_segments.len() != segments.len()
        || !operation_segments.iter().zip(&segments).all(fits)
    {
        return Err(format!(
            "path {:?} does not call negative.operation {:?}",
            raw.path, negative.operation
        ));
    }
    if !raw.save.is_empty() {
        return Err("a negative step must not save variables".to_owned());
    }
    if let Some(status) = raw
        .expect_status
        .iter()
        .flatten()
        .find(|status| !(400..=499).contains(*status))
    {
        return Err(format!(
            "a negative step expects a refusal, so expect_status can only have 4xx codes, not \
             {status}"
        ));
    }
    Ok(())
}

/// Validate one step into its typed form.
///
/// `saved_vars` contains only variables saved by earlier steps. Placeholders on
/// this step are checked against that set, and the caller adds this step's save
/// variables only after validation succeeds.
fn validate_step(
    raw: RawStep,
    seen_names: &BTreeSet<String>,
    saved_vars: &BTreeSet<String>,
) -> Result<Step, String> {
    if raw.name.trim().is_empty() {
        return Err("step name must not be empty".to_string());
    }
    if raw.name != raw.name.trim() {
        return Err("step name must not have leading or trailing whitespace".to_string());
    }
    if raw.name.chars().any(char::is_control) {
        return Err("step name must not contain control characters".to_string());
    }
    if seen_names.contains(&raw.name) {
        return Err(format!("duplicate step name `{}`", raw.name));
    }

    let method = Method::parse(&raw.method)
        .ok_or_else(|| format!("invalid HTTP method `{}`", raw.method))?;

    if !raw.path.starts_with('/') {
        return Err("path must start with '/'".to_string());
    }
    if raw.path.starts_with("//") {
        return Err(
            "path must not start with '//' (scheme-relative paths could bypass the base_url \
             host lock)"
                .to_string(),
        );
    }
    if raw.path.contains('\\') {
        return Err(
            "path must not contain `\\` (WHATWG URL resolution treats it as a path separator \
             and could bypass the base_url host lock)"
                .to_string(),
        );
    }
    if raw
        .path
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("path must not contain control characters or whitespace".to_string());
    }
    validate_placeholders(&raw.path, saved_vars, "path")?;
    if let Some(negative) = &raw.negative {
        validate_negative(&raw, negative)?;
    }

    let mut headers = BTreeMap::new();
    for (name, value) in raw.headers {
        validate_header_name(&name)
            .map_err(|message| format!("invalid header `{name}`: {message}"))?;
        validate_header_value(&value)
            .map_err(|message| format!("invalid value for header `{name}`: {message}"))?;
        validate_placeholders(&value, saved_vars, &format!("header `{name}`"))?;
        headers.insert(name, value);
    }

    if raw.body.is_some() && raw.json.is_some() {
        return Err("step must not set both `json` and `body`".to_string());
    }
    if let Some(body) = &raw.body {
        validate_placeholders(body, saved_vars, "body")?;
    }
    if let Some(json) = &raw.json {
        validate_json_placeholders(json, saved_vars)?;
    }

    let any_refusal = raw.negative.is_some() && raw.expect_status.is_none();
    let statuses = match raw.expect_status {
        Some(statuses) => statuses,
        None if any_refusal => Vec::new(),
        None => vec![200],
    };
    if statuses.is_empty() && !any_refusal {
        return Err("expect_status must not be empty".to_string());
    }
    let mut expect_status = Vec::with_capacity(statuses.len());
    for status in statuses {
        if !(100..=599).contains(&status) {
            return Err(format!(
                "expect_status value {status} is outside the valid HTTP status range 100..=599"
            ));
        }
        expect_status.push(status as u16);
    }

    let mut save = BTreeMap::new();
    for (variable, path) in raw.save {
        if !is_valid_identifier(&variable) {
            return Err(format!(
                "save variable `{variable}` must be an identifier ([A-Za-z_][A-Za-z0-9_]*)"
            ));
        }
        let segments = parse_json_path(&path)?;
        save.insert(variable, SaveSpec { path, segments });
    }

    Ok(Step {
        name: raw.name,
        method,
        path: raw.path,
        headers,
        body: raw.body,
        json: raw.json,
        expect_status,
        save,
        negative: raw.negative,
    })
}

fn validate_auth(raw: RawAuth) -> Result<AuthConfig, ProbeError> {
    let (header, value) = match (raw.header, raw.value) {
        (Some(header), Some(value)) => (header, value),
        _ => {
            return Err(ProbeError::InvalidAuth {
                message: "[auth] requires both `header` and `value`".to_string(),
            });
        }
    };

    validate_header_name(&header).map_err(|message| ProbeError::InvalidAuth {
        message: format!("invalid auth header name: {message}"),
    })?;
    parse_env_template(&value)?;

    Ok(AuthConfig { header, value })
}

pub(super) fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_http_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(
            ch,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
        )
}

fn validate_header_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("header name must not be empty");
    }
    if !name.chars().all(is_http_token_char) {
        return Err("header name must be a valid HTTP token");
    }
    Ok(())
}

fn validate_header_value(value: &str) -> Result<(), &'static str> {
    if value.chars().any(char::is_control) {
        return Err("header value must not contain control characters");
    }
    Ok(())
}

/// Extract and validate `{{var}}` references from a template string.
fn scan_placeholders(text: &str) -> Result<Vec<String>, String> {
    let mut variables = Vec::new();
    let mut rest = text;
    loop {
        let Some(start) = rest.find("{{") else {
            if rest.contains("}}") {
                return Err("stray `}}` without a matching `{{` placeholder".to_string());
            }
            break;
        };
        let before = &rest[..start];
        if before.contains("}}") {
            return Err("stray `}}` without a matching `{{` placeholder".to_string());
        }
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return Err("unclosed `{{` placeholder".to_string());
        };
        let name = &after_open[..end];
        if !is_valid_identifier(name) {
            return Err(format!(
                "invalid placeholder `{{{{{name}}}}}`; names must match [A-Za-z_][A-Za-z0-9_]*"
            ));
        }
        variables.push(name.to_string());
        rest = &after_open[end + 2..];
    }
    Ok(variables)
}

fn validate_placeholders(
    text: &str,
    saved_vars: &BTreeSet<String>,
    context: &str,
) -> Result<(), String> {
    for name in scan_placeholders(text)? {
        if !saved_vars.contains(&name) {
            return Err(format!(
                "placeholder `{{{{{name}}}}}` in {context} references unknown or not-yet-saved \
                 variable `{name}`; only variables saved by earlier steps may be referenced"
            ));
        }
    }
    Ok(())
}

fn validate_json_placeholders(
    value: &serde_json::Value,
    saved_vars: &BTreeSet<String>,
) -> Result<(), String> {
    match value {
        serde_json::Value::String(text) => validate_placeholders(text, saved_vars, "json body"),
        serde_json::Value::Array(items) => {
            for item in items {
                validate_json_placeholders(item, saved_vars)?;
            }
            Ok(())
        }
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                if key.contains("{{") || key.contains("}}") {
                    return Err(format!(
                        "json object key `{key}` must not contain placeholder braces"
                    ));
                }
                validate_json_placeholders(item, saved_vars)?;
            }
            Ok(())
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            Ok(())
        }
    }
}

/// Parse a simple JSON path (`$.field`, `$.field[0].nested`).
fn parse_json_path(path: &str) -> Result<Vec<JsonPathSegment>, String> {
    let Some(rest) = path.strip_prefix("$.") else {
        return Err("save JSON path must start with \"$.\"".to_string());
    };
    if rest.is_empty() {
        return Err("save JSON path must name a field after \"$.\"".to_string());
    }

    let bytes = rest.as_bytes();
    let mut index = 0;
    let mut segments = Vec::new();
    let mut expect_field = true;

    while index < bytes.len() {
        if expect_field {
            let start = index;
            while index < bytes.len() && bytes[index] != b'.' && bytes[index] != b'[' {
                index += 1;
            }
            if start == index {
                return Err("save JSON path contains an empty field name".to_string());
            }
            let field = &rest[start..index];
            if field
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace() || ch == ']')
            {
                return Err(format!(
                    "save JSON path field `{field}` contains forbidden characters"
                ));
            }
            segments.push(JsonPathSegment::Field(field.to_string()));
            expect_field = false;
            continue;
        }

        match bytes[index] {
            b'.' => {
                index += 1;
                if index >= bytes.len() {
                    return Err("save JSON path must not end with '.'".to_string());
                }
                expect_field = true;
            }
            b'[' => {
                index += 1;
                let start = index;
                while index < bytes.len() && bytes[index] != b']' {
                    if !bytes[index].is_ascii_digit() {
                        return Err(
                            "save JSON path index must be a non-negative decimal integer"
                                .to_string(),
                        );
                    }
                    index += 1;
                }
                if index >= bytes.len() {
                    return Err("save JSON path has an unclosed '['".to_string());
                }
                if start == index {
                    return Err("save JSON path has an empty index".to_string());
                }
                let parsed = rest[start..index]
                    .parse::<usize>()
                    .map_err(|_| "save JSON path index is too large".to_string())?;
                index += 1;
                segments.push(JsonPathSegment::Index(parsed));
            }
            b']' => return Err("save JSON path has an unexpected ']'".to_string()),
            _ => return Err("save JSON path has invalid syntax".to_string()),
        }
    }

    Ok(segments)
}
