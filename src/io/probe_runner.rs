//! Ordered HTTP probe runner with variable capture and localhost safety lock.
//!
//! This module owns the probe-plan parser and the localhost safety lock
//! (T5.1), the ordered HTTP runner with environment-variable expansion of
//! `[auth]`, `{{var}}` capture/substitution, bounded response handling, and
//! sanitized run summaries (T5.2), and verdict reconciliation against
//! `src/core/probe.rs` (T5.3). [`ProbeRunResult`] exposes the raw in-memory
//! response JSON and saved values for reconciliation while its `Serialize`
//! implementation emits only the sanitized [`ProbeRunSummary`].
//!
//! # `nasca.probe.toml` rules
//!
//! - **Base URL:** must be an absolute `http` or `https` URL with no embedded
//!   credentials, query string, fragment, or path component other than empty or
//!   `/` (it must be an origin; step paths are always joined at the origin
//!   root). Only `127.0.0.1`, `localhost`, and `[::1]` are allowed by default;
//!   any other host is refused unless both [`BaseUrlPolicy::allow_remote`] and
//!   [`BaseUrlPolicy::confirm_remote`] are set (the CLI pairs `--allow-remote`
//!   with `--confirm-remote`).
//! - **Auth:** optional `[auth]` table; `header` and `value` must be supplied
//!   together. Header values use `${ENV_VAR}` templates only: a value with no
//!   environment reference, a malformed placeholder, or a literal `$` is
//!   rejected so hardcoded secrets cannot be committed to a plan. Expansion
//!   happens at run time (T5.2); parsed plans retain only the raw template and
//!   never resolve or log secrets.
//! - **Steps:** at least one ordered `[[steps]]` entry. Names are non-empty,
//!   unique, and trimmed. Methods are canonicalized case-insensitively to the
//!   standard HTTP verbs in [`Method`]. Paths must start with `/`, must not
//!   start with `//`, and must not contain `\` (so the base host cannot be
//!   bypassed by URL resolution). The T5.2 runner additionally re-checks the
//!   resolved URL origin after joining and percent-encodes substituted
//!   placeholder segments.
//!   `json` and raw `body` are mutually exclusive. `expect_status` defaults to
//!   `[200]` and must contain HTTP status codes in `100..=599`.
//! - **Save and substitution:** `save` maps variable names to JSON paths that
//!   start with `$.` and use dotted fields with optional `[index]` segments
//!   (for example `$.items[0].id`). `{{var}}` placeholders may appear in step
//!   paths, header values, raw bodies, and JSON string values, and may only
//!   reference variables saved by an earlier step (`save` on the same step is
//!   not visible until its response arrives).
//! - **Unknown keys:** unknown fields in the plan, `[auth]`, or a step are
//!   rejected to catch typos early.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::Transport;
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fence::{
    Caller, Grant, Host as FenceHost, Refusal, fence, host_refusal, is_local, method_refusal,
};
use crate::core::fragment::{
    Citation, ParameterLocation, PropertyDraft, ResponseDraft, RouteFragment, SchemaFragment,
    SchemaType,
};
use crate::core::path_template::normalize_path_template;
use crate::core::probe::{
    NegativeVerdict, Observation, ObservedPresence, Place, PrimType, ProbeState, ProbeVerdict,
    Rule, confirm, negative_verdict, reconcile_negative, select_route, verdict_of,
};
use crate::io::pointer::{append_token, route_fragment_pointer, schema_pointer};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use url::{Host, Url};

/// Structured errors produced when loading or validating a probe plan.
#[derive(Debug)]
pub enum ProbeError {
    /// Reading the plan file from disk failed.
    Io {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The TOML document could not be parsed or had missing/unknown fields.
    Parse(toml::de::Error),
    /// `base_url` is syntactically invalid or not an allowed HTTP(S) base URL.
    InvalidBaseUrl {
        /// Human-readable reason (never includes credentials from the URL).
        reason: String,
    },
    /// A remote host was given without `allow_remote`.
    RemoteNotAllowed {
        /// The host that was refused.
        host: String,
    },
    /// `allow_remote` was set, but explicit confirmation was not.
    RemoteConfirmationRequired {
        /// The host awaiting confirmation.
        host: String,
    },
    /// The optional `[auth]` table is invalid or its value is hardcoded.
    InvalidAuth {
        /// Human-readable reason; never echoes the auth value.
        message: String,
    },
    /// The plan as a whole is invalid (for example, no steps).
    InvalidPlan {
        /// Human-readable reason.
        message: String,
    },
    /// A single step failed validation.
    InvalidStep {
        /// Zero-based index of the step in the plan.
        index: usize,
        /// Step name when it was non-empty enough to display.
        name: Option<String>,
        /// Human-readable reason.
        message: String,
    },
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(
                    f,
                    "failed to read probe plan `{}`: {source}",
                    path.display()
                )
            }
            Self::Parse(err) => write!(f, "failed to parse probe plan TOML: {err}"),
            Self::InvalidBaseUrl { reason } => write!(f, "invalid probe base_url: {reason}"),
            Self::RemoteNotAllowed { host } => write!(
                f,
                "remote probe host `{host}` is refused by default; only 127.0.0.1, \
                 localhost, and [::1] are allowed unless --allow-remote and explicit \
                 confirmation are both provided"
            ),
            Self::RemoteConfirmationRequired { host } => write!(
                f,
                "remote probe host `{host}` requires explicit confirmation in addition \
                 to --allow-remote"
            ),
            Self::InvalidAuth { message } => write!(f, "invalid probe [auth] config: {message}"),
            Self::InvalidPlan { message } => write!(f, "invalid probe plan: {message}"),
            Self::InvalidStep {
                index,
                name,
                message,
            } => match name {
                Some(name) => write!(f, "invalid probe step[{index}] (`{name}`): {message}"),
                None => write!(f, "invalid probe step[{index}]: {message}"),
            },
        }
    }
}

impl std::error::Error for ProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse(err) => Some(err),
            Self::InvalidBaseUrl { .. }
            | Self::RemoteNotAllowed { .. }
            | Self::RemoteConfirmationRequired { .. }
            | Self::InvalidAuth { .. }
            | Self::InvalidPlan { .. }
            | Self::InvalidStep { .. } => None,
        }
    }
}

/// Policy controlling whether a probe plan may target non-localhost hosts.
///
/// Defaults to local-only: both `allow_remote` and `confirm_remote` must be set
/// before a remote host is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BaseUrlPolicy {
    /// Whether `--allow-remote` was explicitly passed.
    pub allow_remote: bool,
    /// Whether the caller also recorded explicit confirmation for remote probing.
    pub confirm_remote: bool,
}

impl BaseUrlPolicy {
    /// What the policy and an opt-in for other methods than `GET` allow.
    #[must_use]
    pub const fn grant(self, mutations: bool) -> Grant {
        Grant {
            allow_remote: self.allow_remote,
            confirm_remote: self.confirm_remote,
            mutations,
        }
    }

    /// Localhost-only safety policy (the default).
    pub const LOCAL_ONLY: Self = Self {
        allow_remote: false,
        confirm_remote: false,
    };

    /// Construct a policy from the two independent opt-in flags.
    #[must_use]
    pub const fn new(allow_remote: bool, confirm_remote: bool) -> Self {
        Self {
            allow_remote,
            confirm_remote,
        }
    }
}

/// Whether `url` targets exactly `127.0.0.1`, `localhost`, or `[::1]`.
#[must_use]
pub fn is_localhost_url(url: &Url) -> bool {
    fence_host(url).is_some_and(is_local)
}

/// The host of a URL, as the fence sees it.
pub(crate) fn fence_host(url: &Url) -> Option<FenceHost<'_>> {
    Some(match url.host()? {
        Host::Domain(name) => FenceHost::Name(name),
        Host::Ipv4(address) => FenceHost::V4(address),
        Host::Ipv6(address) => FenceHost::V6(address),
    })
}

/// Parse and validate a probe `base_url` against the localhost safety lock.
///
/// The URL must be an absolute `http` or `https` URL without surrounding
/// whitespace, credentials, query string, or fragment. Hosts other than
/// `127.0.0.1`, `localhost`, and `[::1]` require both
/// [`BaseUrlPolicy::allow_remote`] and [`BaseUrlPolicy::confirm_remote`].
pub fn validate_base_url(base_url: &str, policy: BaseUrlPolicy) -> Result<Url, ProbeError> {
    if base_url.is_empty() || base_url.trim() != base_url {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must be non-empty and must not have surrounding whitespace"
                .to_string(),
        });
    }
    if base_url
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must not contain whitespace or control characters".to_string(),
        });
    }
    if base_url.contains('\\') {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must not contain `\\`".to_string(),
        });
    }

    let url = Url::parse(base_url).map_err(|err| ProbeError::InvalidBaseUrl {
        reason: err.to_string(),
    })?;

    if !matches!(url.scheme(), "http" | "https") {
        return Err(ProbeError::InvalidBaseUrl {
            reason: format!(
                "unsupported scheme `{}`; only http and https are allowed",
                url.scheme()
            ),
        });
    }

    if !url.username().is_empty() || url.password().is_some() {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "credentials in base_url are not allowed; use [auth] with ${ENV_VAR} \
                     references instead"
                .to_string(),
        });
    }

    if url.query().is_some() || url.fragment().is_some() {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must not include a query string or fragment".to_string(),
        });
    }

    if !matches!(url.path(), "" | "/") {
        return Err(ProbeError::InvalidBaseUrl {
            reason: format!(
                "base_url must not include a path component (found `{}`); only an origin \
                 with an empty or `/` path is allowed",
                url.path()
            ),
        });
    }

    let Some(host) = fence_host(&url) else {
        return Err(ProbeError::InvalidBaseUrl {
            reason: "base_url must include a host".to_string(),
        });
    };

    match host_refusal(host, policy.grant(false)) {
        None => Ok(url),
        Some(refusal) => {
            let host = url.host_str().unwrap_or_default().to_owned();
            Err(match refusal {
                Refusal::RemoteNotConfirmed => ProbeError::RemoteConfirmationRequired { host },
                Refusal::RemoteNotAllowed | Refusal::Mutation => {
                    ProbeError::RemoteNotAllowed { host }
                }
            })
        }
    }
}

/// Standard HTTP methods accepted by probe steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
    /// `HEAD`.
    Head,
    /// `OPTIONS`.
    Options,
    /// `TRACE`.
    Trace,
    /// `CONNECT`.
    Connect,
}

impl Method {
    /// Parse a method case-insensitively into its canonical variant.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let candidates = [
            (Self::Get, "GET"),
            (Self::Post, "POST"),
            (Self::Put, "PUT"),
            (Self::Patch, "PATCH"),
            (Self::Delete, "DELETE"),
            (Self::Head, "HEAD"),
            (Self::Options, "OPTIONS"),
            (Self::Trace, "TRACE"),
            (Self::Connect, "CONNECT"),
        ];
        candidates
            .into_iter()
            .find_map(|(method, spelling)| value.eq_ignore_ascii_case(spelling).then_some(method))
    }

    /// Canonical uppercase HTTP method spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Trace => "TRACE",
            Self::Connect => "CONNECT",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One segment of a validated `${ENV_VAR}` auth template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvTemplateSegment {
    /// Literal text (for example the `Bearer ` prefix).
    Literal(String),
    /// Name of an environment variable to expand at run time.
    Var(String),
}

/// Parse and validate an auth value template containing `${ENV_VAR}`
/// references.
///
/// A value must reference at least one environment variable, must not contain
/// control characters, and must not contain a literal `$` outside a valid
/// `${NAME}` placeholder. Error messages never include the template text.
pub fn parse_env_template(template: &str) -> Result<Vec<EnvTemplateSegment>, ProbeError> {
    let invalid = |message: &str| ProbeError::InvalidAuth {
        message: message.to_string(),
    };

    if template.is_empty() {
        return Err(invalid("auth value must not be empty"));
    }
    if template.chars().any(char::is_control) {
        return Err(invalid("auth value must not contain control characters"));
    }

    let mut segments = Vec::new();
    let mut literal = String::new();
    let mut saw_var = false;
    let mut chars = template.chars();

    while let Some(ch) = chars.next() {
        if ch != '$' {
            literal.push(ch);
            continue;
        }

        match chars.next() {
            Some('{') => {
                let mut name = String::new();
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    name.push(inner);
                }
                if !closed {
                    return Err(invalid("auth value has an unclosed `${...}` placeholder"));
                }
                if !is_valid_identifier(&name) {
                    return Err(invalid(
                        "auth value has an invalid `${...}` environment variable name",
                    ));
                }
                if !literal.is_empty() {
                    segments.push(EnvTemplateSegment::Literal(std::mem::take(&mut literal)));
                }
                segments.push(EnvTemplateSegment::Var(name));
                saw_var = true;
            }
            _ => {
                return Err(invalid(
                    "auth value contains a literal `$`; only `${ENV_VAR}` references are allowed",
                ));
            }
        }
    }

    if !saw_var {
        return Err(invalid(
            "auth value must reference at least one `${ENV_VAR}`; hardcoded auth values are rejected",
        ));
    }
    if !literal.is_empty() {
        segments.push(EnvTemplateSegment::Literal(literal));
    }

    Ok(segments)
}

/// Optional `[auth]` header configuration.
///
/// `value` is retained as the original `${ENV_VAR}` template; expansion happens
/// in the runner (T5.2), never during parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// HTTP header name to send (for example `Authorization`).
    pub header: String,
    /// Validated `${ENV_VAR}` template; never a hardcoded secret.
    pub value: String,
}

impl AuthConfig {
    /// Split [`Self::value`] into literal and environment-variable segments.
    pub fn template_segments(&self) -> Result<Vec<EnvTemplateSegment>, ProbeError> {
        parse_env_template(&self.value)
    }

    /// Environment-variable names referenced by [`Self::value`], in order.
    pub fn env_var_names(&self) -> Result<Vec<String>, ProbeError> {
        Ok(self
            .template_segments()?
            .into_iter()
            .filter_map(|segment| match segment {
                EnvTemplateSegment::Literal(_) => None,
                EnvTemplateSegment::Var(name) => Some(name),
            })
            .collect())
    }
}

/// A single segment of a JSON path used by a step's `save` map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonPathSegment {
    /// Object field access.
    Field(String),
    /// Array index access (`[0]`).
    Index(usize),
}

/// A validated variable-capture instruction from a step's `save` map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveSpec {
    /// Original JSON path expression, beginning with `$.`.
    pub path: String,
    /// Parsed path segments.
    pub segments: Vec<JsonPathSegment>,
}

/// One ordered probe request.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Unique non-empty step name.
    pub name: String,
    /// Canonical HTTP method.
    pub method: Method,
    /// Request path beginning with a single `/`.
    pub path: String,
    /// Extra literal/placeholder request headers (excluding `[auth]`).
    pub headers: BTreeMap<String, String>,
    /// Raw request body when `body` was supplied; supports `{{var}}`.
    pub body: Option<String>,
    /// JSON request body when `json` was supplied; string values support
    /// `{{var}}`.
    pub json: Option<serde_json::Value>,
    /// Accepted HTTP status codes; defaults to `[200]`. Empty on a negative
    /// step means any 4xx.
    pub expect_status: Vec<u16>,
    /// Variables to capture from the response, keyed by variable name.
    pub save: BTreeMap<String, SaveSpec>,
    /// Set when the step sends invalid input and expects a refusal.
    pub negative: Option<NegativeSpec>,
}

impl Step {
    /// The path that names the operation this step calls. A negative step can
    /// have an invalid value where the operation has a parameter.
    #[must_use]
    pub fn operation_path(&self) -> &str {
        self.negative
            .as_ref()
            .map_or(&self.path, |negative| &negative.operation)
    }
}

/// Which rule of the contract a negative step breaks (issue #149).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NegativeSpec {
    /// Path of the operation as the contract spells it.
    pub operation: String,
    /// Where the invalid input is.
    #[serde(rename = "in")]
    pub place: Place,
    /// Name of the parameter or of the body field.
    pub field: String,
    /// The broken rule.
    pub rule: Rule,
}

impl fmt::Display for NegativeSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let place = match self.place {
            Place::Path => "path parameter",
            Place::Query => "query parameter",
            Place::Header => "header",
            Place::Body => "body field",
        };
        write!(f, "{} of {place} {:?}", self.rule.as_str(), self.field)
    }
}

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
    base_url: String,
    auth: Option<AuthConfig>,
    steps: Vec<Step>,
    policy: BaseUrlPolicy,
    seed: Option<u64>,
    allow_negative_mutations: bool,
}

impl Step {
    /// Who sends the step, for the fence.
    const fn caller(&self) -> Caller {
        if self.negative.is_some() {
            Caller::Negative
        } else {
            Caller::Step
        }
    }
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
    const fn grant(&self) -> Grant {
        self.policy.grant(self.allow_negative_mutations)
    }

    /// The first negative step that needs an opt-in which the plan lacks.
    fn refused_mutation(&self) -> Option<&Step> {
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

fn refused_mutation_message(step: &Step) -> String {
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

/// Default timeout for one HTTP exchange (connect, response headers, and body).
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The newest plan version. Version 2 adds negative steps (issue #149).
pub const PROBE_PLAN_VERSION: u32 = 2;

/// Default probe-plan filename used by `nasca probe` and `nasca doctor`.
pub const DEFAULT_PROBE_PLAN_FILE: &str = "nasca.probe.toml";

/// Default upper bound on a probe response body (1 MiB).
pub const DEFAULT_MAX_RESPONSE_SIZE: usize = 1024 * 1024;

/// Runtime options for executing a [`ProbePlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    /// End-to-end timeout for each HTTP exchange (connect plus response read).
    pub timeout: Duration,
    /// Maximum number of response-body bytes read for a step.
    pub max_response_size: usize,
    /// When true and the plan has an `[auth]` table, send an unauthenticated
    /// copy of each request first and record its HTTP status in
    /// [`StepOutcome::unauthenticated_status`]. Unauthenticated failures are
    /// ignored and never fail the step.
    pub check_unauthenticated: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_PROBE_TIMEOUT,
            max_response_size: DEFAULT_MAX_RESPONSE_SIZE,
            check_unauthenticated: false,
        }
    }
}

/// Structured errors produced while executing a probe plan.
///
/// Errors never contain expanded `[auth]` header values, response body
/// contents, or saved variable values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProbeRunError {
    /// The plan's `base_url` could not be parsed or is not an HTTP(S) origin.
    InvalidBaseUrl {
        /// Human-readable reason.
        reason: String,
    },
    /// The plan cannot be executed as given (for example, it has no steps).
    InvalidPlan {
        /// Human-readable reason.
        reason: String,
    },
    /// The parsed `[auth]` template could not be split into segments.
    InvalidAuthConfig {
        /// Header name (never the value).
        header: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A `${VAR}` referenced by `[auth]` was not present in the injected env.
    MissingEnvVar {
        /// Name of the missing environment variable.
        var: String,
    },
    /// The expanded `[auth]` header value is invalid (for example contains
    /// control characters).
    InvalidAuthHeader {
        /// Header name (never the value).
        header: String,
        /// Human-readable reason (never the expanded value).
        reason: String,
    },
    /// A step header value became invalid after placeholder substitution.
    InvalidHeaderValue {
        /// Step name.
        step: String,
        /// Header name (never the value).
        header: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A placeholder template was malformed at run time.
    InvalidPlaceholder {
        /// Step name.
        step: String,
        /// Human-readable reason.
        message: String,
    },
    /// A placeholder referenced a variable that has not been captured (for
    /// example because an earlier step failed before saving it).
    UnresolvedPlaceholder {
        /// Step name.
        step: String,
        /// Variable name that could not be resolved.
        variable: String,
    },
    /// A substituted path value could not be safely encoded as one path
    /// segment (for example a literal backslash or `.`/`..`).
    UnsafePathValue {
        /// Step name.
        step: String,
        /// Variable whose value was rejected.
        variable: String,
        /// Human-readable reason; never includes the variable's value.
        reason: String,
    },
    /// The request path could not be joined into a valid URL.
    InvalidUrl {
        /// Step name.
        step: String,
        /// Human-readable reason.
        reason: String,
    },
    /// The resolved URL origin differs from the validated `base_url` origin.
    OriginChanged {
        /// Step name.
        step: String,
        /// Origin of the plan's `base_url`.
        base_origin: String,
        /// Origin the request would have targeted; refused.
        resolved_origin: String,
    },
    /// The HTTP request could not be constructed.
    InvalidRequest {
        /// Step name.
        step: String,
        /// Human-readable reason.
        reason: String,
    },
    /// The HTTP exchange failed at the transport layer.
    Http {
        /// Step name.
        step: String,
        /// Sanitized underlying error description (never request headers).
        source: String,
    },
    /// The HTTP exchange exceeded the configured timeout.
    Timeout {
        /// Step name.
        step: String,
    },
    /// The response body exceeded [`RunOptions::max_response_size`].
    ResponseTooLarge {
        /// Step name.
        step: String,
        /// Configured byte limit.
        limit: usize,
    },
    /// A JSON body could not be serialized, or a response that must be parsed
    /// for `save` was not valid JSON.
    Json {
        /// Step name.
        step: String,
        /// Human-readable reason.
        message: String,
    },
    /// A `save` JSON path was missing or did not match the response shape.
    SavePath {
        /// Step name.
        step: String,
        /// Variable that could not be captured.
        variable: String,
        /// Configured JSON path expression.
        path: String,
    },
}

impl fmt::Display for ProbeRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBaseUrl { reason } => write!(f, "invalid probe base_url: {reason}"),
            Self::InvalidPlan { reason } => {
                write!(f, "invalid probe plan for execution: {reason}")
            }
            Self::InvalidAuthConfig { header, reason } => {
                write!(
                    f,
                    "invalid probe [auth] config for header `{header}`: {reason}"
                )
            }
            Self::MissingEnvVar { var } => {
                write!(
                    f,
                    "missing environment variable `{var}` required by probe [auth]"
                )
            }
            Self::InvalidAuthHeader { header, reason } => {
                write!(
                    f,
                    "expanded probe [auth] header `{header}` is invalid: {reason}"
                )
            }
            Self::InvalidHeaderValue {
                step,
                header,
                reason,
            } => write!(
                f,
                "probe step `{step}` header `{header}` is invalid: {reason}"
            ),
            Self::InvalidPlaceholder { step, message } => {
                write!(
                    f,
                    "probe step `{step}` has an invalid placeholder: {message}"
                )
            }
            Self::UnresolvedPlaceholder { step, variable } => write!(
                f,
                "probe step `{step}` references missing or unsaved variable `{variable}`"
            ),
            Self::UnsafePathValue {
                step,
                variable,
                reason,
            } => write!(
                f,
                "probe step `{step}` path value for variable `{variable}` is unsafe: {reason}"
            ),
            Self::InvalidUrl { step, reason } => {
                write!(
                    f,
                    "probe step `{step}` has an invalid resolved URL: {reason}"
                )
            }
            Self::OriginChanged {
                step,
                base_origin,
                resolved_origin,
            } => write!(
                f,
                "probe step `{step}` resolved to origin `{resolved_origin}`, refusing; \
                 base_url origin is `{base_origin}`"
            ),
            Self::InvalidRequest { step, reason } => {
                write!(
                    f,
                    "probe step `{step}` request could not be built: {reason}"
                )
            }
            Self::Http { step, source } => {
                write!(f, "probe step `{step}` HTTP request failed: {source}")
            }
            Self::Timeout { step } => write!(f, "probe step `{step}` timed out"),
            Self::ResponseTooLarge { step, limit } => write!(
                f,
                "probe step `{step}` response body exceeded the {limit}-byte limit"
            ),
            Self::Json { step, message } => {
                write!(f, "probe step `{step}` response JSON error: {message}")
            }
            Self::SavePath {
                step,
                variable,
                path,
            } => write!(
                f,
                "probe step `{step}` could not capture variable `{variable}` from JSON path `{path}`"
            ),
        }
    }
}

impl std::error::Error for ProbeRunError {}

/// Outcome of executing one probe step.
///
/// This in-memory type keeps captured values and parsed response JSON for
/// downstream reconciliation (T5.3). Its `Serialize` and `Debug`
/// implementations emit only the sanitized [`StepSummary`] view; use
/// [`Self::summary`] for the typed sanitized form.
#[derive(Clone, PartialEq)]
pub struct StepOutcome {
    /// Step name from the plan.
    pub name: String,
    /// Canonical HTTP method.
    pub method: Method,
    /// Original path template from the plan.
    pub path_template: String,
    /// Resolved request path+query actually sent (may embed saved values and
    /// is omitted from the sanitized summary).
    pub path_resolved: Option<String>,
    /// Real HTTP response status, when a response was received.
    pub status: Option<u16>,
    /// Whether [`Self::status`] was one of [`Self::expected_status`].
    pub status_matched: bool,
    /// Accepted statuses from the step's `expect_status`.
    pub expected_status: Vec<u16>,
    /// Status of the optional unauthenticated probe, when requested and
    /// received.
    pub unauthenticated_status: Option<u16>,
    /// Variables captured by this step from its response JSON (in-memory
    /// values; omitted from the sanitized summary).
    pub saved_variables: BTreeMap<String, serde_json::Value>,
    /// Parsed response JSON when the body was non-empty and valid JSON.
    pub response_json: Option<serde_json::Value>,
    /// Response `Content-Type` header value, when present and UTF-8.
    pub response_content_type: Option<String>,
    /// Structured error for this step, if any.
    pub error: Option<ProbeRunError>,
    /// The broken rule, on a negative step.
    pub negative: Option<NegativeSpec>,
}

/// A negative step in a run summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegativeSummary {
    /// The broken rule.
    pub spec: NegativeSpec,
    /// What the answer shows; none when the server did not answer.
    pub verdict: Option<NegativeVerdict>,
}

/// Sanitized serializable summary of one step outcome.
///
/// Contains no response bodies, no saved variable values, no resolved request
/// path (which can embed saved values), and never any auth header value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepSummary {
    /// Step name.
    pub name: String,
    /// Canonical method spelling.
    pub method: String,
    /// Original path template.
    pub path_template: String,
    /// Real HTTP status, when received.
    pub status: Option<u16>,
    /// Whether the status matched `expect_status`.
    pub status_matched: bool,
    /// Accepted statuses.
    pub expected_status: Vec<u16>,
    /// Unauthenticated probe status, when performed.
    pub unauthenticated_status: Option<u16>,
    /// Names of variables captured by this step, sorted; values are omitted.
    pub saved_variables: Vec<String>,
    /// Whether a parsed JSON response body is available in-memory.
    pub response_json_present: bool,
    /// Response content type, when present.
    pub response_content_type: Option<String>,
    /// Step error, if any.
    pub error: Option<ProbeRunError>,
    /// Set on a negative step. Such a step never shows that the operation
    /// works, whatever [`Self::status_matched`] says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative: Option<NegativeSummary>,
}

impl StepOutcome {
    /// What the answer to a negative step shows.
    #[must_use]
    pub fn negative_verdict(&self) -> Option<NegativeVerdict> {
        let place = self.negative.as_ref()?.place;
        Some(negative_verdict(place, &self.expected_status, self.status?))
    }

    /// Produce the sanitized summary view of this step.
    #[must_use]
    pub fn summary(&self) -> StepSummary {
        StepSummary {
            name: self.name.clone(),
            method: self.method.as_str().to_string(),
            path_template: self.path_template.clone(),
            status: self.status,
            status_matched: self.status_matched,
            expected_status: self.expected_status.clone(),
            unauthenticated_status: self.unauthenticated_status,
            saved_variables: self.saved_variables.keys().cloned().collect(),
            response_json_present: self.response_json.is_some(),
            response_content_type: self.response_content_type.clone(),
            error: self.error.clone(),
            negative: self.negative.clone().map(|spec| NegativeSummary {
                spec,
                verdict: self.negative_verdict(),
            }),
        }
    }
}

impl Serialize for StepOutcome {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.summary().serialize(serializer)
    }
}

impl fmt::Debug for StepOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.summary(), f)
    }
}

/// Sanitized serializable summary of an entire probe run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRunSummary {
    /// Validated base URL as written in the plan.
    pub base_url: String,
    /// Whether `[auth]` was configured (never its header value).
    pub auth_configured: bool,
    /// Per-step sanitized summaries in execution order.
    pub steps: Vec<StepSummary>,
    /// Whether every step received a response whose status matched.
    pub all_statuses_matched: bool,
    /// Whether any step recorded an error.
    pub has_errors: bool,
}

/// Result of executing a [`ProbePlan`].
///
/// `run_plan` returns `Ok(ProbeRunResult)` once preflight succeeds (base URL
/// and auth expansion valid); per-step request, transport, status, JSON, and
/// save failures are recorded in [`StepOutcome::error`] while later steps
/// still run. Its `Serialize` and `Debug` implementations emit only the
/// sanitized [`ProbeRunSummary`].
#[derive(Clone, PartialEq)]
pub struct ProbeRunResult {
    /// Validated base URL as written in the plan.
    pub base_url: String,
    /// Whether `[auth]` was configured (never the expanded value).
    pub auth_configured: bool,
    /// Per-step outcomes in execution order.
    pub steps: Vec<StepOutcome>,
}

impl ProbeRunResult {
    /// Whether any step recorded an error.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.steps.iter().any(|step| step.error.is_some())
    }

    /// First step error in execution order, if any.
    #[must_use]
    pub fn first_error(&self) -> Option<&ProbeRunError> {
        self.steps.iter().find_map(|step| step.error.as_ref())
    }

    /// Whether every step received a status in its `expect_status`.
    #[must_use]
    pub fn all_statuses_matched(&self) -> bool {
        self.steps.iter().all(|step| step.status_matched)
    }

    /// Produce the sanitized summary view of this run.
    #[must_use]
    pub fn summary(&self) -> ProbeRunSummary {
        ProbeRunSummary {
            base_url: self.base_url.clone(),
            auth_configured: self.auth_configured,
            steps: self.steps.iter().map(StepOutcome::summary).collect(),
            all_statuses_matched: self.all_statuses_matched(),
            has_errors: self.has_errors(),
        }
    }

    /// Serialize the sanitized summary to JSON.
    pub fn summary_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(&self.summary())
    }
}

impl Serialize for ProbeRunResult {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.summary().serialize(serializer)
    }
}

impl fmt::Debug for ProbeRunResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.summary(), f)
    }
}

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

fn is_valid_identifier(name: &str) -> bool {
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

// ---------------------------------------------------------------------------
// T5.3: Verdict reconciliation against drafted fragments
// ---------------------------------------------------------------------------

/// Which drafted fragments one probe step reconciles against.
///
/// The caller (T5.4 `App::probe`) builds at most one target per step, for the
/// verified route that the step's method and path template choose, and
/// [`Self::matches_step`] finds the target again by the step's name.
#[derive(Debug, Clone)]
pub struct ProbeTarget<'a> {
    /// Step name from the probe plan this target reconciles.
    pub step_name: &'a str,
    /// Canonical route task id (`route:<METHOD> <path>`).
    pub route_task_id: &'a str,
    /// The drafted route fragment.
    pub route: &'a RouteFragment,
    /// Shared component schemas reachable from the route's `$ref`s, keyed by
    /// schema name (`RunSummary` -> `SchemaFragment`).
    pub schemas: BTreeMap<String, &'a SchemaFragment>,
}

impl ProbeTarget<'_> {
    /// Whether a method and path template are those of this target's route.
    ///
    /// Methods compare case-insensitively. In a path, every placeholder counts
    /// as `{}`, whatever its name, spelling (`{id}`, `:id`, `<int:id>`,
    /// `{{id}}`) or constraint (`{id:[0-9]+}`), and a trailing `?query` of the
    /// template does not count. Literal text must be equal.
    #[must_use]
    pub fn matches_route(&self, method: &str, path_template: &str) -> bool {
        has_template(self.route, method, path_template)
    }

    /// Whether this target was made for a probe step. The caller chooses the
    /// route of each step, so nothing but the step's name counts here: a step
    /// without a target must not take that of another step.
    #[must_use]
    pub fn matches_step(&self, step: &StepOutcome) -> bool {
        self.step_name == step.name.as_str()
    }
}

/// [`ProbeTarget::matches_route`] for a route.
fn has_template(route: &RouteFragment, method: &str, path_template: &str) -> bool {
    route.method.as_str().eq_ignore_ascii_case(method)
        && canonical_step_path(path_template) == canonical_stored_path(&route.path)
}

/// The path of a stored route or of a contract with every placeholder as `{}`,
/// without constraints, empty segments and a trailing slash.
pub(crate) fn canonical_stored_path(path: &str) -> String {
    let template = normalize_path_template(path);
    let mut path = template.path;
    for name in &template.parameters {
        path = path.replace(&format!("{{{name}}}"), "{}");
    }
    crate::adapters::canonical_route_path(&path)
}

/// Which stored route a step confirms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepRoute {
    /// The route at this index.
    One(usize),
    /// Several routes fit, and nothing says which one the step calls.
    Several,
    /// No route fits.
    Unknown,
}

/// The stored route that a step confirms.
///
/// An ordinary step finds a route by its method and path template. A negative
/// step names its operation as the contract does, so it finds a route by its
/// contract spelling first (`{id}` for a stored `{id:[0-9]+}`).
pub(crate) fn step_route(routes: &[(String, RouteFragment)], step: &Step) -> StepRoute {
    let fits = |fits: &dyn Fn(&RouteFragment) -> bool| -> Vec<bool> {
        routes.iter().map(|(_, route)| fits(route)).collect()
    };
    let path = step.operation_path();
    let mut calls = fits(&|route| has_template(route, step.method.as_str(), path));
    // A trailing slash counts only where it tells routes apart.
    let slash = path.split('?').next().unwrap_or(path).ends_with('/');
    let same_slash: Vec<bool> = routes
        .iter()
        .zip(&calls)
        .map(|((_, route), fits)| *fits && route.path.ends_with('/') == slash)
        .collect();
    if same_slash.contains(&true) {
        calls = same_slash;
    }
    let named = step.negative.as_ref().map(|negative| {
        let operation = normalize_path_template(&negative.operation).path;
        fits(&|route| {
            route.method.as_str() == step.method.as_str()
                && normalize_path_template(&route.path).path == operation
        })
    });
    match select_route(named.as_deref(), &calls) {
        Some(index) => StepRoute::One(index),
        None if calls.iter().chain(named.iter().flatten()).any(|fits| *fits) => StepRoute::Several,
        None => StepRoute::Unknown,
    }
}

/// Canonicalize a probe step path template for route matching.
///
/// Any query component after `?` is stripped first (route fragments carry
/// path templates only), then `{{var}}` placeholders collapse to `{}` (they
/// are not simple route placeholders), then the path is spelled as
/// [`canonical_stored_path`] does.
pub(crate) fn canonical_step_path(template: &str) -> String {
    let path = template
        .split_once('?')
        .map_or(template, |(path, _query)| path);
    canonical_stored_path(&collapse_placeholders(path))
}

/// Replace every `{{name}}` occurrence with `{}`.
fn collapse_placeholders(template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                out.push_str("{}");
                rest = &after[end + 2..];
            }
            None => {
                // Unclosed: keep verbatim (T5.1 rejects these at parse time).
                out.push_str(rest);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One evidence upgrade produced by reconciliation.
///
/// Confirmed live observations upgrade the element to `observed(n)` while the
/// original `file:line` citation is preserved unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceUpdate {
    /// Fragment task owning the element (`route:...` or `schema:...`).
    pub task_id: String,
    /// Canonical RFC 6901 pointer of the upgraded element.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// New evidence grade spelling (`observed:<n>`), matching
    /// [`crate::app::KeptElementRecord::evidence`].
    pub evidence: String,
    /// The element's original citation, preserved unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

/// One mismatch requeue task produced by reconciliation.
///
/// Carries the real HTTP status and a sanitized response JSON excerpt so the
/// drafting agent can fix the fragment with live evidence. Never carries auth
/// header values or unsanitized secrets.
///
/// # Mapping to `app::RequeuePayload`
///
/// `io` does not depend on `app`, so callers persist a `ProbeRequeue` through
/// the helper accessors here:
///
/// - `RequeuePayload.task_id` = [`Self::requeue_task_id`] (`requeue:<target_key>`);
/// - `RequeuePayload.target_key` = [`Self::target_key`];
/// - `RequeuePayload.reason` = [`Self::verdict`] — the verdict spelling maps
///   directly to the stable `RequeuePayload.reason` code: `typeMismatch`,
///   `missingRequired`, `undocumentedField`, `unexpectedStatus`, or for a
///   negative step `invalidInputAccepted`, `invalidInputServerError` or
///   `invalidInputUnexpectedStatus`;
/// - `RequeuePayload.http_status` = [`Self::http_status`];
/// - `RequeuePayload.response_json` = [`Self::response_json_string`];
/// - `RequeuePayload.pointer` = [`Self::pointer`];
/// - `RequeuePayload.element_kind` = [`Self::element_kind`];
/// - `RequeuePayload.expected` = [`Self::expected`];
/// - `RequeuePayload.observed` = [`Self::observed`];
/// - `RequeuePayload.canonical_task_id` = [`Self::task_id`];
/// - `RequeuePayload.canonical_kind` / `source_kind` are populated by the
///   caller from the canonical task payload (`with_source_kind` in `app`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeRequeue {
    /// Fragment task id owning the mismatching element (`route:...` or
    /// `schema:...`).
    pub task_id: String,
    /// Canonical target key of the owning task (`METHOD /path` for routes or
    /// schema name for shared schemas).
    pub target_key: String,
    /// Canonical pointer of the mismatching element, when one is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Stable model spelling of the element kind, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    /// Verdict spelling (`typeMismatch`, `missingRequired`,
    /// `undocumentedField`, `unexpectedStatus`), matching
    /// `RequeuePayload.reason`.
    pub verdict: String,
    /// What the drafted schema expected, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the live response showed, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    /// The real HTTP status of the response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Sanitized response JSON excerpt (see [`sanitize_response_json`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_json: Option<serde_json::Value>,
}

impl ProbeRequeue {
    /// Canonical requeue task id: `requeue:<target_key>`.
    ///
    /// Matches `app::RequeuePayload::task_id` and the `tasks.id` row for a
    /// requeued target.
    #[must_use]
    pub fn requeue_task_id(&self) -> String {
        format!("requeue:{}", self.target_key)
    }

    /// The sanitized response JSON serialized as the string stored in
    /// `app::RequeuePayload::response_json`, or `None` when there is no
    /// captured body.
    #[must_use]
    pub fn response_json_string(&self) -> Option<String> {
        self.response_json
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok())
    }
}

/// What one run observed at one contract element. Never holds response values.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ElementObservation {
    /// Canonical pointer.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// Verdict spelling (`confirmed`, `typeMismatch`, ...).
    pub verdict: String,
    /// The JSON type, status or media type seen; `None` when it was absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
}

/// Result of reconciling one probe run against drafted fragments.
///
/// Pure: no store writes, no HTTP. T5.4 persists [`Self::updates`] into
/// `verified_fragments.evidence_json` and enqueues [`Self::requeues`] as
/// requeue tasks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconciliationResult {
    /// Evidence upgrades in canonical pointer order.
    pub updates: Vec<EvidenceUpdate>,
    /// Mismatch requeue tasks, deduplicated by `(task_id, pointer, verdict)`
    /// with the first witness's `http_status` and `response_json` retained.
    pub requeues: Vec<ProbeRequeue>,
    /// Every distinct observation, sorted. Unlike [`Self::updates`] and the
    /// requeue tasks, this keeps all mismatches of a target (issue #142).
    #[serde(default)]
    pub observations: Vec<ElementObservation>,
    /// Number of confirmed observations (including status/header checks).
    pub confirmed: usize,
    /// Number of mismatch observations.
    pub mismatched: usize,
    /// Steps that produced no reconciliation (errors, no target, no response).
    pub skipped: usize,
}

/// Current evidence grades by canonical pointer, used to increment existing
/// `observed(n)` counts on reconfirmation.
pub type ExistingEvidence = BTreeMap<String, Evidence>;

/// Map a drafted [`SchemaType`] to the probe model's [`PrimType`].
///
/// `Integer` and `Number` stay distinct tags, mirroring the Lean model (no
/// numeric coercion): a drafted `number` field observed with a JSON integer
/// is a `typeMismatch`.
#[must_use]
pub fn schema_type_to_prim(schema_type: SchemaType) -> PrimType {
    match schema_type {
        SchemaType::String => PrimType::String,
        SchemaType::Integer => PrimType::Int,
        SchemaType::Number => PrimType::Number,
        SchemaType::Boolean => PrimType::Bool,
        SchemaType::Array => PrimType::Array,
        SchemaType::Object => PrimType::Object,
        SchemaType::Null => PrimType::Null,
    }
}

/// Map a live JSON value to the probe model's [`PrimType`].
///
/// JSON integers map to [`PrimType::Int`] and non-integral numbers to
/// [`PrimType::Number`], mirroring the Lean model's distinct tags.
#[must_use]
pub fn json_value_to_prim(value: &serde_json::Value) -> PrimType {
    match value {
        serde_json::Value::Null => PrimType::Null,
        serde_json::Value::Bool(_) => PrimType::Bool,
        serde_json::Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                PrimType::Int
            } else {
                PrimType::Number
            }
        }
        serde_json::Value::String(_) => PrimType::String,
        serde_json::Value::Array(_) => PrimType::Array,
        serde_json::Value::Object(_) => PrimType::Object,
    }
}

/// Map a live JSON value to the probe model's [`ObservedPresence`].
#[must_use]
pub fn json_value_to_presence(value: Option<&serde_json::Value>) -> ObservedPresence {
    match value {
        None => ObservedPresence::Missing,
        Some(value) => ObservedPresence::Present(json_value_to_prim(value)),
    }
}

/// Reconcile one probe run against the drafted fragments it targeted.
///
/// For every step with a matching [`ProbeTarget`]:
///
/// - An unexpected HTTP status requeues the whole operation (verdict
///   `unexpectedStatus`) and upgrades nothing.
/// - When the status matched the plan but no response draft matches (exact
///   key, `NXX` range key, or `default`), the status element is requeued as
///   `undocumentedField` — no phantom `EvidenceUpdate` is emitted.
/// - Non-JSON routes (SSE/WebSocket/static-fallback transports, or a drafted
///   or observed response media type that is not JSON) are verified on status
///   code plus `Content-Type` only: when both media types exist they must be
///   compatible, otherwise the status element is requeued as `typeMismatch`
///   with no status update; when they agree or either is absent the status
///   element is confirmed. Parsed JSON is never used on non-JSON routes (the
///   T5.2 runner still attempts JSON parsing on any non-empty body; T5.3
///   simply ignores that parsed body unless the route is JSON).
/// - Empty or unparseable bodies on JSON routes requeue the response as
///   `typeMismatch` with observed `invalid-json` and no captured response JSON
///   when the draft expects a body (no status `EvidenceUpdate` is emitted for
///   that pointer); when no body is expected the status is confirmed.
/// - Non-object JSON bodies and dangling `$ref` responses requeue the
///   `/responses/{status}` pointer (`typeMismatch` / `undocumentedField`) and
///   likewise emit no status `EvidenceUpdate` for that pointer.
/// - JSON responses reconcile field-by-field against the drafted response
///   schema (shared `$ref` schema or inline properties), including nested
///   object properties and, when a non-empty array is observed, the first
///   array element's `/items`. An absent or empty array property skips
///   `/items` entirely (no confirm, no requeue). Confirmed fields upgrade
///   to `observed(n)` — through `$ref` into the shared schema itself — while
///   preserving their original citations. Mismatches requeue with the real
///   status and the once-sanitized response excerpt.
/// - Duplicate confirmations of the same pointer across steps accumulate on
///   one working evidence map, producing a single update per pointer with the
///   final cumulative grade (`observed:2`, or `existing observed:1` ->
///   `observed:3`).
/// - When `[auth]` is configured and the optional unauthenticated probe
///   returned `401`/`403` for a route declaring `security`, the security
///   element upgrades to `observed(n)`; any other unauthenticated status
///   requeues the security element.
///
/// Deterministic: updates sort by pointer, requeues deduplicate by
/// `(task_id, pointer, verdict)` and keep first-witness order. Deduplication
/// retains the first witness's `http_status` and `response_json`; later
/// witnesses with the same key are dropped even if their bodies differ.
#[must_use]
pub fn reconcile_run(
    run: &ProbeRunResult,
    targets: &[ProbeTarget<'_>],
    existing: &ExistingEvidence,
) -> ReconciliationResult {
    let mut reconciler = Reconciler {
        working: existing.clone(),
        updates: BTreeMap::new(),
        requeues: Vec::new(),
        observations: BTreeSet::new(),
        confirmed: 0,
        mismatched: 0,
        skipped: 0,
        step_status: None,
        sanitized_response: None,
    };
    for step in &run.steps {
        let Some(target) = targets
            .iter()
            .find(|target| target.matches_step(step))
            .cloned()
        else {
            reconciler.skipped += 1;
            continue;
        };
        reconciler.reconcile_step(step, &target);
    }
    let mut observations = reconciler.observations;
    observations.extend(reconciler.requeues.iter().filter_map(|requeue| {
        if is_negative_reason(&requeue.verdict) {
            // Recorded with its rule by `reconcile_negative_step`.
            return None;
        }
        Some(ElementObservation {
            pointer: requeue.pointer.clone()?,
            element_kind: requeue.element_kind.clone().unwrap_or_default(),
            verdict: requeue.verdict.clone(),
            observed: requeue.observed.clone(),
        })
    }));
    let mut seen = BTreeSet::new();
    // `Vec::retain` preserves the first witness in place, so the retained
    // requeue keeps its original `http_status` and `response_json`.
    reconciler.requeues.retain(|requeue| {
        seen.insert((
            requeue.task_id.clone(),
            requeue.pointer.clone(),
            requeue.verdict.clone(),
        ))
    });
    ReconciliationResult {
        updates: reconciler.updates.into_values().collect(),
        requeues: reconciler.requeues,
        observations: observations.into_iter().collect(),
        confirmed: reconciler.confirmed,
        mismatched: reconciler.mismatched,
        skipped: reconciler.skipped,
    }
}

/// Requeue reason and observation spelling of a judged negative step.
const fn negative_reason(verdict: NegativeVerdict) -> Option<&'static str> {
    match verdict {
        NegativeVerdict::Rejected => Some("invalidInputRejected"),
        NegativeVerdict::Accepted => Some("invalidInputAccepted"),
        NegativeVerdict::ServerError => Some("invalidInputServerError"),
        NegativeVerdict::Unexpected => Some("invalidInputUnexpectedStatus"),
        NegativeVerdict::Blocked => None,
    }
}

fn is_negative_reason(reason: &str) -> bool {
    reason.starts_with("invalidInput")
}

/// Pointer and kind of the element that a negative step is about. A body field
/// is reported at the request body, because its schema can be shared.
fn negative_element(route: &RouteFragment, negative: &NegativeSpec) -> (String, ElementKind) {
    let base = route_fragment_pointer(route);
    let location = match negative.place {
        Place::Body => {
            return if route.request_body.is_some() {
                (
                    append_token(&base, "requestBody"),
                    ElementKind::RequestField,
                )
            } else {
                (base, ElementKind::Operation)
            };
        }
        Place::Path => ParameterLocation::Path,
        Place::Query => ParameterLocation::Query,
        Place::Header => ParameterLocation::Header,
    };
    let same_name = |name: &str| match negative.place {
        Place::Header => name.eq_ignore_ascii_case(&negative.field),
        _ => name == negative.field,
    };
    match route
        .parameters
        .iter()
        .position(|parameter| parameter.location == location && same_name(&parameter.name))
    {
        Some(index) => (
            append_token(&append_token(&base, "parameters"), &index.to_string()),
            ElementKind::Param,
        ),
        None => (base, ElementKind::Operation),
    }
}

struct Reconciler {
    /// Mutable working evidence grade map seeded from `existing`, so repeated
    /// confirmations within one run accumulate rather than overwrite.
    working: BTreeMap<String, Evidence>,
    /// One update per pointer, keyed by pointer for canonical order and
    /// cumulative merging.
    updates: BTreeMap<String, EvidenceUpdate>,
    requeues: Vec<ProbeRequeue>,
    /// Confirmed observations; mismatches are added from `requeues`.
    observations: BTreeSet<ElementObservation>,
    confirmed: usize,
    mismatched: usize,
    skipped: usize,
    /// Concrete HTTP status of the step currently being reconciled.
    step_status: Option<u16>,
    /// Response JSON of the current step, sanitized once and reused for every
    /// requeue emitted while reconciling that step.
    sanitized_response: Option<serde_json::Value>,
}

impl Reconciler {
    /// A negative step never changes evidence: a refusal does not show that an
    /// element is as drafted.
    fn reconcile_negative_step(
        &mut self,
        step: &StepOutcome,
        negative: &NegativeSpec,
        status: u16,
        target: &ProbeTarget<'_>,
    ) {
        let (pointer, kind) = negative_element(target.route, negative);
        let state = ProbeState {
            evidence: self
                .working
                .get(&pointer)
                .copied()
                .unwrap_or(Evidence::Cited),
            citation: None,
        };
        let outcome = reconcile_negative(negative.place, &step.expected_status, status, state);
        let Some(reason) = negative_reason(outcome.verdict) else {
            return;
        };
        self.observations.insert(ElementObservation {
            pointer: pointer.clone(),
            element_kind: kind.as_str().to_owned(),
            verdict: reason.to_owned(),
            observed: Some(negative.to_string()),
        });
        if !outcome.requeue {
            return;
        }
        self.mismatched += 1;
        let expected = if step.expected_status.is_empty() {
            "4xx".to_owned()
        } else {
            step.expected_status
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        self.requeues.push(ProbeRequeue {
            task_id: target.route_task_id.to_owned(),
            target_key: target.route.target_key(),
            pointer: Some(pointer),
            element_kind: Some(kind.as_str().to_owned()),
            verdict: reason.to_owned(),
            expected: Some(format!("{expected} for input that breaks {negative}")),
            observed: Some(status.to_string()),
            http_status: Some(status),
            response_json: self.sanitized_response.clone(),
        });
    }

    fn reconcile_step(&mut self, step: &StepOutcome, target: &ProbeTarget<'_>) {
        self.step_status = step.status;
        self.sanitized_response = step.response_json.as_ref().map(sanitize_response_json);
        let Some(status) = step.status else {
            self.skipped += 1;
            return;
        };
        if let Some(negative) = &step.negative {
            self.reconcile_negative_step(step, negative, status, target);
            return;
        }
        if !step.status_matched {
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: target.route_task_id.to_owned(),
                target_key: target.route.target_key(),
                pointer: Some(route_fragment_pointer(target.route)),
                element_kind: Some(ElementKind::Operation.as_str().to_owned()),
                verdict: ProbeVerdict::UnexpectedStatus.as_str().to_owned(),
                expected: Some(
                    step.expected_status
                        .iter()
                        .map(u16::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                observed: Some(status.to_string()),
                http_status: Some(status),
                response_json: self.sanitized_response.clone(),
            });
            return;
        }

        // Unauthenticated security check: 401/403 confirms the guard; any
        // other status requeues the security element.
        if let Some(unauthenticated) = step.unauthenticated_status
            && let Some(security) = target.route.security.as_ref()
            && (unauthenticated == 401 || unauthenticated == 403)
        {
            let pointer = append_token(&route_fragment_pointer(target.route), "security");
            self.confirm_element(
                &pointer,
                ElementKind::Security,
                target.route_task_id,
                Evidence::Cited,
                Some(security.citation.clone()),
                Some(unauthenticated.to_string()),
            );
        } else if let Some(unauthenticated) = step.unauthenticated_status
            && let Some(_security) = target.route.security.as_ref()
        {
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: target.route_task_id.to_owned(),
                target_key: target.route.target_key(),
                pointer: Some(append_token(
                    &route_fragment_pointer(target.route),
                    "security",
                )),
                element_kind: Some(ElementKind::Security.as_str().to_owned()),
                verdict: ProbeVerdict::UnexpectedStatus.as_str().to_owned(),
                expected: Some("401,403".to_owned()),
                observed: Some(unauthenticated.to_string()),
                http_status: Some(unauthenticated),
                response_json: None,
            });
        }

        let Some((matched_key, draft)) = match_response(target.route, status) else {
            // Status matched the plan but the fragment drafts no response for
            // it: requeue the status element as undocumented rather than
            // emitting a phantom pointer that does not exist in the fragment.
            let sanitized = self.sanitized_response.clone();
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: target.route_task_id.to_owned(),
                target_key: target.route.target_key(),
                pointer: Some(response_status_pointer(target.route, &status.to_string())),
                element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
                verdict: ProbeVerdict::UndocumentedField.as_str().to_owned(),
                expected: None,
                observed: Some(status.to_string()),
                http_status: Some(status),
                response_json: sanitized,
            });
            return;
        };

        let draft_content_type = draft.content_type.as_deref();
        let observed_content_type = step.response_content_type.as_deref();
        let non_json_route = target.route.transport != Transport::Http
            || draft_content_type.is_some_and(|content_type| !is_json_media_type(content_type))
            || observed_content_type.is_some_and(|content_type| !is_json_media_type(content_type));
        if non_json_route {
            if let (Some(draft_ct), Some(observed_ct)) = (draft_content_type, observed_content_type)
                && !media_types_compatible(draft_ct, observed_ct)
            {
                let sanitized = self.sanitized_response.clone();
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: target.route_task_id.to_owned(),
                    target_key: target.route.target_key(),
                    pointer: Some(response_status_pointer(target.route, matched_key)),
                    element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
                    verdict: ProbeVerdict::TypeMismatch.as_str().to_owned(),
                    expected: Some(draft_ct.to_owned()),
                    observed: Some(observed_ct.to_owned()),
                    http_status: Some(status),
                    response_json: sanitized,
                });
                return;
            }
            // Agreement or an absent media type: confirm status only. The T5.2
            // runner still attempts JSON parsing on any non-empty body; T5.3
            // simply does not use parsed JSON for non-JSON routes.
            self.confirm_status(target, matched_key, draft);
            return;
        }

        let Some(response) = &step.response_json else {
            // Empty or unparseable body on a JSON route. `StepOutcome` exposes
            // only parsed JSON (`response_json: None`) plus the observed
            // Content-Type for both cases, so handle them deterministically.
            let expects_body =
                draft.has_schema() || observed_content_type.is_some_and(is_json_media_type);
            if expects_body {
                // Requeue the response status pointer instead of confirming
                // it: this body mismatch must not upgrade the same pointer.
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: target.route_task_id.to_owned(),
                    target_key: target.route.target_key(),
                    pointer: Some(response_status_pointer(target.route, matched_key)),
                    // The pointer is the response status entry, which
                    // `flatten_route_fragment` types as `statusCode`; the
                    // requeue concerns that response body contract.
                    element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
                    verdict: ProbeVerdict::TypeMismatch.as_str().to_owned(),
                    expected: Some("json".to_owned()),
                    observed: Some("invalid-json".to_owned()),
                    http_status: Some(status),
                    response_json: None,
                });
            } else {
                self.confirm_status(target, matched_key, draft);
            }
            return;
        };

        self.reconcile_fields(status, target, matched_key, draft, response);
    }

    /// Confirm the response status element at the matched draft key while
    /// preserving the draft citation.
    fn confirm_status(
        &mut self,
        target: &ProbeTarget<'_>,
        matched_key: &str,
        draft: &ResponseDraft,
    ) {
        let pointer = response_status_pointer(target.route, matched_key);
        self.confirm_element(
            &pointer,
            ElementKind::StatusCode,
            target.route_task_id,
            Evidence::Cited,
            Some(draft.citation.clone()),
            self.step_status.map(|status| status.to_string()),
        );
    }

    /// Reconcile every field of a JSON response against the drafted schema.
    ///
    /// The status element is confirmed only when the body reaches field
    /// reconciliation: a body-level mismatch that requeues the
    /// `/responses/{status}` pointer (non-object body, dangling `$ref`) never
    /// emits a confirming `EvidenceUpdate` for that same pointer.
    fn reconcile_fields(
        &mut self,
        status: u16,
        target: &ProbeTarget<'_>,
        matched_key: &str,
        draft: &ResponseDraft,
        response: &serde_json::Value,
    ) {
        let response_ptr = response_status_pointer(target.route, matched_key);
        if let Some(items) = draft.items.as_deref() {
            let serde_json::Value::Array(entries) = response else {
                self.requeue_body(
                    status,
                    target,
                    response_ptr,
                    ProbeVerdict::TypeMismatch,
                    "array",
                    Some(prim_spelling(json_value_to_prim(response))),
                );
                return;
            };
            // As for an array property, an empty list says nothing about its
            // entries, and only the first entry is read.
            let shared = match items.schema_ref.as_deref() {
                Some(name) => match target.schemas.get(name) {
                    Some(schema) => Some(schema),
                    None => {
                        self.requeue_body(
                            status,
                            target,
                            response_ptr,
                            ProbeVerdict::UndocumentedField,
                            name,
                            None,
                        );
                        return;
                    }
                },
                None => None,
            };
            self.confirm_status(target, matched_key, draft);
            let Some(first) = entries.first() else {
                return;
            };
            let confirmed = self.reconcile_items(
                first,
                items,
                shared.map_or(items.schema_type, |schema| schema.schema_type),
                &append_token(&response_ptr, "items"),
                target.route_task_id,
                &target.route.target_key(),
                SchemaOrigin::Inline,
            );
            if confirmed
                && let Some(schema) = shared
                && let serde_json::Value::Object(entry) = first
            {
                self.reconcile_properties(
                    entry,
                    &schema.properties,
                    &schema_pointer(&schema.name),
                    &schema.task_id,
                    &schema.name,
                    SchemaOrigin::Shared,
                );
            }
            return;
        }
        let serde_json::Value::Object(object) = response else {
            // A non-object JSON body: requeue the response body as a type
            // mismatch, without confirming the status pointer.
            self.requeue_body(
                status,
                target,
                response_ptr,
                ProbeVerdict::TypeMismatch,
                "object",
                Some(prim_spelling(json_value_to_prim(response))),
            );
            return;
        };

        if let Some(schema_name) = draft.schema_ref.as_deref() {
            let Some(schema) = target.schemas.get(schema_name) else {
                // Dangling ref at probe time: requeue as undocumented, without
                // confirming the status pointer.
                self.requeue_body(
                    status,
                    target,
                    response_ptr,
                    ProbeVerdict::UndocumentedField,
                    schema_name,
                    None,
                );
                return;
            };
            self.confirm_status(target, matched_key, draft);
            let base = schema_pointer(schema_name);
            let schema_task = schema.task_id.as_str();
            self.reconcile_properties(
                object,
                &schema.properties,
                &base,
                schema_task,
                schema.name.as_str(),
                SchemaOrigin::Shared,
            );
        } else {
            self.confirm_status(target, matched_key, draft);
            let target_key = target.route.target_key();
            self.reconcile_properties(
                object,
                &draft.properties,
                &response_ptr,
                target.route_task_id,
                &target_key,
                SchemaOrigin::Inline,
            );
        }
    }

    /// Requeue the response status entry for a body that is not what the draft
    /// says.
    fn requeue_body(
        &mut self,
        status: u16,
        target: &ProbeTarget<'_>,
        response_ptr: String,
        verdict: ProbeVerdict,
        expected: &str,
        observed: Option<&str>,
    ) {
        let sanitized = self.sanitized_response.clone();
        self.mismatched += 1;
        self.requeues.push(ProbeRequeue {
            task_id: target.route_task_id.to_owned(),
            target_key: target.route.target_key(),
            pointer: Some(response_ptr),
            // The pointer is the response status entry, which
            // `flatten_route_fragment` types as `statusCode`.
            element_kind: Some(ElementKind::StatusCode.as_str().to_owned()),
            verdict: verdict.as_str().to_owned(),
            expected: Some(expected.to_owned()),
            observed: observed.map(str::to_owned),
            http_status: Some(status),
            response_json: sanitized,
        });
    }

    /// Reconcile the first entry of an array with the drafted `items`, whose
    /// type is `schema_type`, and say whether the type was confirmed.
    #[allow(clippy::too_many_arguments)]
    fn reconcile_items(
        &mut self,
        first: &serde_json::Value,
        items: &PropertyDraft,
        schema_type: SchemaType,
        items_pointer: &str,
        owning_task: &str,
        target_key: &str,
        origin: SchemaOrigin,
    ) -> bool {
        let element_kind = origin.element_kind();
        let presence = json_value_to_presence(Some(first));
        let expected = schema_type_to_prim(schema_type);
        let verdict = verdict_of(Observation {
            status_ok: true,
            expected: Some(expected),
            required: true,
            observed: presence,
        });
        if verdict != ProbeVerdict::Confirmed {
            let sanitized = self.sanitized_response.clone();
            self.mismatched += 1;
            self.requeues.push(ProbeRequeue {
                task_id: owning_task.to_owned(),
                target_key: target_key.to_owned(),
                pointer: Some(items_pointer.to_owned()),
                element_kind: Some(element_kind.as_str().to_owned()),
                verdict: verdict.as_str().to_owned(),
                expected: Some(prim_spelling(expected).to_owned()),
                observed: match presence {
                    ObservedPresence::Missing => None,
                    ObservedPresence::Present(prim) => Some(prim_spelling(prim).to_owned()),
                },
                http_status: self.step_status,
                response_json: sanitized,
            });
            return false;
        }
        self.confirm_element(
            items_pointer,
            element_kind,
            owning_task,
            origin.default_grade(schema_type),
            Some(items.citation.clone()),
            presence_spelling(presence),
        );
        if let serde_json::Value::Object(nested) = first
            && !items.properties.is_empty()
        {
            self.reconcile_properties(
                nested,
                &items.properties,
                items_pointer,
                owning_task,
                target_key,
                origin,
            );
        }
        true
    }

    /// Reconcile one object level: documented fields (recursing into nested
    /// objects and the first array element) and undocumented extras.
    fn reconcile_properties(
        &mut self,
        object: &serde_json::Map<String, serde_json::Value>,
        properties: &BTreeMap<String, PropertyDraft>,
        base_pointer: &str,
        owning_task: &str,
        target_key: &str,
        origin: SchemaOrigin,
    ) {
        let element_kind = origin.element_kind();
        for (name, draft) in properties {
            let observed = object.get(name);
            let presence = json_value_to_presence(observed);
            let expected = schema_type_to_prim(draft.schema_type);
            let observation = Observation {
                status_ok: true,
                expected: Some(expected),
                required: draft.required,
                observed: presence,
            };
            let verdict = verdict_of(observation);
            let pointer = append_token(&append_token(base_pointer, "properties"), name);
            if verdict == ProbeVerdict::Confirmed {
                self.confirm_element(
                    &pointer,
                    element_kind,
                    owning_task,
                    origin.default_grade(draft.schema_type),
                    Some(draft.citation.clone()),
                    presence_spelling(presence),
                );
                // Recurse into nested object properties.
                if let Some(serde_json::Value::Object(nested)) = observed
                    && !draft.properties.is_empty()
                {
                    self.reconcile_properties(
                        nested,
                        &draft.properties,
                        &pointer,
                        owning_task,
                        target_key,
                        origin,
                    );
                }
                // Reconcile the array `/items` element only when an element
                // was actually observed: an absent or empty array says nothing
                // about the element schema, so skip `/items` entirely (no
                // confirm and no requeue).
                if let Some(items) = draft.items.as_deref()
                    && let Some(first) = match observed {
                        Some(serde_json::Value::Array(elements)) => elements.first(),
                        _ => None,
                    }
                {
                    self.reconcile_items(
                        first,
                        items,
                        items.schema_type,
                        &append_token(&pointer, "items"),
                        owning_task,
                        target_key,
                        origin,
                    );
                }
            } else {
                let sanitized = self.sanitized_response.clone();
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: owning_task.to_owned(),
                    target_key: target_key.to_owned(),
                    pointer: Some(pointer),
                    element_kind: Some(element_kind.as_str().to_owned()),
                    verdict: verdict.as_str().to_owned(),
                    expected: Some(prim_spelling(expected).to_owned()),
                    observed: match presence {
                        ObservedPresence::Missing => None,
                        ObservedPresence::Present(prim) => Some(prim_spelling(prim).to_owned()),
                    },
                    http_status: self.step_status,
                    response_json: sanitized,
                });
            }
        }

        // Undocumented extras present in the response.
        for (name, value) in object {
            if !properties.contains_key(name) {
                let sanitized = self.sanitized_response.clone();
                self.mismatched += 1;
                self.requeues.push(ProbeRequeue {
                    task_id: owning_task.to_owned(),
                    target_key: target_key.to_owned(),
                    pointer: Some(append_token(
                        &append_token(base_pointer, "properties"),
                        name,
                    )),
                    element_kind: Some(element_kind.as_str().to_owned()),
                    verdict: ProbeVerdict::UndocumentedField.as_str().to_owned(),
                    expected: None,
                    observed: Some(prim_spelling(json_value_to_prim(value)).to_owned()),
                    http_status: self.step_status,
                    response_json: sanitized,
                });
            }
        }
    }

    /// Record one confirmed element against the working evidence map: upgrade
    /// to `observed(n)`, preserve the original citation, and merge into the
    /// single update for that pointer.
    fn confirm_element(
        &mut self,
        pointer: &str,
        element_kind: ElementKind,
        task_id: &str,
        default_grade: Evidence,
        citation: Option<Citation>,
        observed: Option<String>,
    ) {
        self.confirmed += 1;
        self.observations.insert(ElementObservation {
            pointer: pointer.to_owned(),
            element_kind: element_kind.as_str().to_owned(),
            verdict: ProbeVerdict::Confirmed.as_str().to_owned(),
            observed,
        });
        let current = self.working.get(pointer).copied().unwrap_or(default_grade);
        let upgraded = confirm(current);
        self.working.insert(pointer.to_owned(), upgraded);
        self.updates.insert(
            pointer.to_owned(),
            EvidenceUpdate {
                task_id: task_id.to_owned(),
                pointer: pointer.to_owned(),
                element_kind: element_kind.as_str().to_owned(),
                evidence: upgraded.as_str(),
                citation,
            },
        );
    }
}

/// Where a drafted property lives: a shared `$ref` schema or an inline
/// response object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaOrigin {
    Shared,
    Inline,
}

impl SchemaOrigin {
    /// Default grade for an element not present in `existing`: shared
    /// deterministic schemas are `static`, inline fields are `cited`.
    fn default_grade(self, _schema_type: SchemaType) -> Evidence {
        match self {
            Self::Shared => Evidence::Static,
            Self::Inline => Evidence::Cited,
        }
    }

    /// Element kind reported on probe updates and requeues for property/items
    /// observations. Every field the reconciler inspects was observed in a
    /// response body, so both origins report `responseField`, including
    /// properties of a shared `$ref` schema at
    /// `/components/schemas/<Name>/properties/<field>`. (The schema
    /// fragment's own kept records keep the submission-time `requestField`
    /// convention; updates are applied by pointer, so the reported kind does
    /// not need to match the stored record's kind.) `ResponseField` already
    /// exists in the formal `ElementKind` model, so this adds no model drift.
    fn element_kind(self) -> ElementKind {
        match self {
            Self::Shared | Self::Inline => ElementKind::ResponseField,
        }
    }
}

/// Find the response draft matching a concrete status, preferring the exact
/// key, then the `NXX` range key, then the `default` fallback. Returns the
/// matched map key alongside its draft so pointers target the key actually
/// stored in the fragment.
fn match_response(route: &RouteFragment, status: u16) -> Option<(&str, &ResponseDraft)> {
    let exact = status.to_string();
    if let Some((key, draft)) = route.responses.get_key_value(&exact) {
        return Some((key.as_str(), draft));
    }
    let range = format!("{}XX", status / 100);
    if let Some((key, draft)) = route.responses.get_key_value(&range) {
        return Some((key.as_str(), draft));
    }
    route
        .responses
        .get_key_value("default")
        .map(|(key, draft)| (key.as_str(), draft))
}

/// The body of a successful JSON response that the contract has, and the pointer
/// of that response in the assembled contract.
pub(crate) fn capturable<'a>(
    route: &RouteFragment,
    step: &'a StepOutcome,
) -> Option<(String, &'a serde_json::Value)> {
    let status = step
        .status
        .filter(|status| step.status_matched && (200..300).contains(status))?;
    let json = step
        .response_content_type
        .as_deref()
        .is_none_or(is_json_media_type);
    if !json
        || step.error.is_some()
        || step.negative.is_some()
        || route.transport != Transport::Http
    {
        return None;
    }
    let body = step.response_json.as_ref()?;
    let (key, _) = match_response(route, status)?;
    let mut route = route.clone();
    route.path = normalize_path_template(&route.path).path;
    Some((response_status_pointer(&route, key), body))
}

/// Canonical pointer of a response status entry under a route operation.
fn response_status_pointer(route: &RouteFragment, key: &str) -> String {
    let route_ptr = route_fragment_pointer(route);
    append_token(&append_token(&route_ptr, "responses"), key)
}

/// Normalize a media type for comparison: strip parameters after `;`, trim,
/// and lowercase.
fn normalized_media_type(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Whether a media type is JSON (`application/json`, `application/foo+json`).
pub(crate) fn is_json_media_type(content_type: &str) -> bool {
    let mime = normalized_media_type(content_type);
    mime == "application/json" || mime.ends_with("+json")
}

/// Whether two media types are compatible for Content-Type verification:
/// normalized equality (parameters and case ignored), or both JSON media
/// types (so a drafted `application/json` matches an observed JSON media type
/// with parameters or a vendor `+json` spelling).
fn media_types_compatible(draft: &str, observed: &str) -> bool {
    let draft = normalized_media_type(draft);
    let observed = normalized_media_type(observed);
    draft == observed || (is_json_media_type(&draft) && is_json_media_type(&observed))
}

/// Stable model spelling of a [`PrimType`].
fn presence_spelling(presence: ObservedPresence) -> Option<String> {
    match presence {
        ObservedPresence::Missing => None,
        ObservedPresence::Present(prim) => Some(prim_spelling(prim).to_owned()),
    }
}

fn prim_spelling(prim: PrimType) -> &'static str {
    match prim {
        PrimType::Null => "null",
        PrimType::Bool => "bool",
        PrimType::Int => "int",
        PrimType::Number => "number",
        PrimType::String => "string",
        PrimType::Array => "array",
        PrimType::Object => "object",
    }
}

impl ProbeVerdict {
    /// Stable model spelling of the verdict.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::TypeMismatch => "typeMismatch",
            Self::MissingRequired => "missingRequired",
            Self::UndocumentedField => "undocumentedField",
            Self::UnexpectedStatus => "unexpectedStatus",
        }
    }
}

/// Sanitize a live response JSON excerpt for a requeue task.
///
/// - Field names that look secret-bearing (`token`, `password`, `secret`,
///   `authorization`, `api_key`, `access_key`, `credentials`, `cookie`,
///   `set-cookie`, `jwt`, `passphrase`, `session`, `bearer`, plus `sessionId`,
///   case- and separator-insensitive, at any depth) are replaced with
///   `"[redacted]"`.
/// - Strings longer than 256 characters truncate with an ellipsis marker.
/// - Arrays keep at most 8 elements; objects keep at most 32 entries
///   (deterministically, since inputs are `BTreeMap`-ordered via serde_json
///   preserve_order off); nesting is capped at depth 6.
pub fn sanitize_response_json(value: &serde_json::Value) -> serde_json::Value {
    sanitize_value(value, 0)
}

fn sanitize_value(value: &serde_json::Value, depth: usize) -> serde_json::Value {
    const MAX_DEPTH: usize = 6;
    const MAX_ARRAY: usize = 8;
    const MAX_OBJECT: usize = 32;
    const MAX_STRING: usize = 256;
    match value {
        serde_json::Value::Null => serde_json::Value::Null,
        serde_json::Value::Bool(boolean) => serde_json::Value::Bool(*boolean),
        serde_json::Value::Number(number) => serde_json::Value::Number(number.clone()),
        serde_json::Value::String(text) => {
            if text.chars().count() > MAX_STRING {
                let truncated: String = text.chars().take(MAX_STRING).collect();
                serde_json::Value::String(format!("{truncated}…[truncated]"))
            } else {
                serde_json::Value::String(text.clone())
            }
        }
        serde_json::Value::Array(items) => {
            if depth >= MAX_DEPTH {
                return serde_json::Value::String("[depth-limit]".to_owned());
            }
            serde_json::Value::Array(
                items
                    .iter()
                    .take(MAX_ARRAY)
                    .map(|item| sanitize_value(item, depth + 1))
                    .collect(),
            )
        }
        serde_json::Value::Object(map) => {
            if depth >= MAX_DEPTH {
                return serde_json::Value::String("[depth-limit]".to_owned());
            }
            let mut out = serde_json::Map::new();
            for (key, item) in map.iter().take(MAX_OBJECT) {
                if is_secret_key(key) {
                    out.insert(
                        key.clone(),
                        serde_json::Value::String("[redacted]".to_owned()),
                    );
                } else {
                    out.insert(key.clone(), sanitize_value(item, depth + 1));
                }
            }
            serde_json::Value::Object(out)
        }
    }
}

/// Whether a field name looks secret-bearing.
fn is_secret_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "token"
            | "tokens"
            | "password"
            | "passwd"
            | "secret"
            | "secrets"
            | "authorization"
            | "auth"
            | "apikey"
            | "apikeys"
            | "accesskey"
            | "accesskeys"
            | "credentials"
            | "credential"
            | "accesstoken"
            | "refreshtoken"
            | "sessionid"
            | "session"
            | "privatekey"
            | "cookie"
            | "setcookie"
            | "jwt"
            | "passphrase"
            | "bearer"
    ) || normalized.ends_with("token")
        || normalized.ends_with("password")
        || normalized.ends_with("secret")
        || normalized.ends_with("apikey")
        || normalized.ends_with("accesskey")
        || normalized.ends_with("privatekey")
        || normalized.ends_with("secretkey")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    const BLUEPRINT_PLAN: &str = r#"
base_url = "http://127.0.0.1:8080"
# Refuses non-localhost unless `--allow-remote` and `--confirm-remote` are passed.

[auth]
# Optional header expansion from environment variables only (never hardcoded secrets)
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "create-run"
method = "POST"
path = "/api/runs"
json = { seed = 42 }
expect_status = [200, 201]
save = { run_id = "$.id" }

[[steps]]
name = "get-run-config"
method = "GET"
path = "/api/runs/{{run_id}}/config"
expect_status = [200]

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
"#;

    fn minimal_plan_with_steps(steps: &str) -> String {
        format!("base_url = \"http://127.0.0.1:8080\"\n{steps}")
    }

    fn single_step(body: &str) -> String {
        minimal_plan_with_steps(&format!(
            "[[steps]]\nname = \"only\"\nmethod = \"GET\"\npath = \"/ok\"\n{body}\n"
        ))
    }

    fn assert_invalid_step(input: &str, needle: &str) {
        match ProbePlan::from_toml_str(input) {
            Err(ProbeError::InvalidStep { message, .. }) => {
                assert!(
                    message.contains(needle),
                    "expected InvalidStep message containing {needle:?}, got {message:?}"
                );
            }
            other => panic!("expected InvalidStep({needle:?}), got {other:?}"),
        }
    }

    #[test]
    fn parses_full_blueprint_example_exactly() {
        let plan = ProbePlan::from_toml_str(BLUEPRINT_PLAN).expect("blueprint plan parses");
        assert_eq!(plan.base_url(), "http://127.0.0.1:8080");
        assert_eq!(
            plan.auth(),
            Some(&AuthConfig {
                header: "Authorization".to_string(),
                value: "Bearer ${NASCA_PROBE_TOKEN}".to_string(),
            })
        );
        assert_eq!(
            plan.auth().unwrap().env_var_names().unwrap(),
            vec!["NASCA_PROBE_TOKEN".to_string()]
        );
        assert_eq!(plan.steps().len(), 3);

        let create = &plan.steps()[0];
        assert_eq!(create.name, "create-run");
        assert_eq!(create.method, Method::Post);
        assert_eq!(create.path, "/api/runs");
        assert!(create.headers.is_empty());
        assert_eq!(create.body, None);
        assert_eq!(create.json, Some(serde_json::json!({ "seed": 42 })));
        assert_eq!(create.expect_status, vec![200, 201]);
        let save = create.save.get("run_id").expect("run_id save");
        assert_eq!(save.path, "$.id");
        assert_eq!(save.segments, vec![JsonPathSegment::Field("id".into())]);

        let get = &plan.steps()[1];
        assert_eq!(get.name, "get-run-config");
        assert_eq!(get.method, Method::Get);
        assert_eq!(get.path, "/api/runs/{{run_id}}/config");
        assert_eq!(get.expect_status, vec![200]);
        assert!(get.save.is_empty());
        assert_eq!(get.json, None);

        let delete = &plan.steps()[2];
        assert_eq!(delete.name, "delete-run");
        assert_eq!(delete.method, Method::Delete);
        assert_eq!(delete.path, "/api/runs/{{run_id}}");
        assert_eq!(delete.expect_status, vec![200, 204]);

        assert_eq!(
            plan.base_url_url().unwrap().as_str(),
            "http://127.0.0.1:8080/"
        );
    }

    #[test]
    fn auth_env_templates_accept_valid_forms() {
        assert_eq!(
            parse_env_template("${VAR}").unwrap(),
            vec![EnvTemplateSegment::Var("VAR".into())]
        );
        assert_eq!(
            parse_env_template("Bearer ${NASCA_PROBE_TOKEN}").unwrap(),
            vec![
                EnvTemplateSegment::Literal("Bearer ".into()),
                EnvTemplateSegment::Var("NASCA_PROBE_TOKEN".into()),
            ]
        );
        assert_eq!(
            parse_env_template("Basic ${A}-${B_2}").unwrap(),
            vec![
                EnvTemplateSegment::Literal("Basic ".into()),
                EnvTemplateSegment::Var("A".into()),
                EnvTemplateSegment::Literal("-".into()),
                EnvTemplateSegment::Var("B_2".into()),
            ]
        );
        let config = AuthConfig {
            header: "X-Api-Key".into(),
            value: "prefix-${KEY}-suffix".into(),
        };
        assert_eq!(config.env_var_names().unwrap(), vec!["KEY".to_string()]);
    }

    #[test]
    fn auth_env_templates_reject_hardcoded_and_malformed_values() {
        for (value, needle) in [
            ("", "empty"),
            ("hardcoded-secret", "hardcoded"),
            ("Bearer literal-token", "hardcoded"),
            ("Bearer ${UNCLOSED", "unclosed"),
            ("Bearer ${}", "invalid"),
            ("Bearer ${1BAD}", "invalid"),
            ("Bearer ${BAD-NAME}", "invalid"),
            ("Bearer ${VAR} $LITERAL", "literal `$`"),
            ("Bearer $VAR", "literal `$`"),
            ("Bearer ${VAR}\n", "control"),
        ] {
            match parse_env_template(value) {
                Err(ProbeError::InvalidAuth { message }) => {
                    assert!(
                        message.contains(needle),
                        "value {value:?}: expected {needle:?} in {message:?}"
                    );
                    assert!(
                        !message.contains("hardcoded-secret") && !message.contains("literal-token"),
                        "error must not echo auth value: {message:?}"
                    );
                }
                other => panic!("value {value:?}: expected InvalidAuth, got {other:?}"),
            }
        }
    }

    #[test]
    fn auth_table_requires_both_header_and_value() {
        for auth in [
            "[auth]\nheader = \"Authorization\"\n",
            "[auth]\nvalue = \"Bearer ${TOKEN}\"\n",
            "[auth]\n",
        ] {
            let input = format!(
                "base_url = \"http://127.0.0.1:8080\"\n{auth}[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"
            );
            match ProbePlan::from_toml_str(&input) {
                Err(ProbeError::InvalidAuth { message }) => {
                    assert!(message.contains("both"), "unexpected message: {message}");
                }
                other => panic!("expected InvalidAuth, got {other:?}"),
            }
        }
    }

    #[test]
    fn auth_table_rejects_bad_header_name_and_hardcoded_value() {
        let bad_header = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Bad Header"
value = "Bearer ${TOKEN}"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
        match ProbePlan::from_toml_str(bad_header) {
            Err(ProbeError::InvalidAuth { message }) => {
                assert!(message.contains("header name"), "{message}");
            }
            other => panic!("expected InvalidAuth, got {other:?}"),
        }

        let hardcoded = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Authorization"
value = "supersecret-value"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
        match ProbePlan::from_toml_str(hardcoded) {
            Err(ProbeError::InvalidAuth { message }) => {
                assert!(message.contains("hardcoded"), "{message}");
                assert!(!message.contains("supersecret-value"), "{message}");
            }
            other => panic!("expected InvalidAuth, got {other:?}"),
        }
    }

    #[test]
    fn parses_plan_without_auth() {
        let plan = ProbePlan::from_toml_str(&single_step("")).unwrap();
        assert_eq!(plan.auth(), None);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(plan.steps()[0].expect_status, vec![200]);
    }

    #[test]
    fn localhost_base_url_variants_are_accepted() {
        for url in [
            "http://127.0.0.1:8080",
            "http://127.0.0.1",
            "https://localhost",
            "http://localhost:8080",
            "http://LOCALHOST:8080",
            "http://[::1]:8080",
            "https://[::1]",
            "http://127.0.0.1:8080/",
        ] {
            let parsed = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY)
                .unwrap_or_else(|err| panic!("{url}: {err}"));
            assert!(is_localhost_url(&parsed), "{url}");
        }
    }

    #[test]
    fn remote_hosts_are_refused_by_default_and_need_both_flags() {
        let remote_input = "base_url = \"https://api.example.com:8443\"\n[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n";

        match ProbePlan::from_toml_str(remote_input) {
            Err(ProbeError::RemoteNotAllowed { host }) => assert_eq!(host, "api.example.com"),
            other => panic!("expected RemoteNotAllowed, got {other:?}"),
        }

        match validate_base_url("https://api.example.com", BaseUrlPolicy::new(false, true)) {
            Err(ProbeError::RemoteNotAllowed { host }) => assert_eq!(host, "api.example.com"),
            other => panic!("expected RemoteNotAllowed, got {other:?}"),
        }
        match validate_base_url("https://api.example.com", BaseUrlPolicy::new(true, false)) {
            Err(ProbeError::RemoteConfirmationRequired { host }) => {
                assert_eq!(host, "api.example.com");
            }
            other => panic!("expected RemoteConfirmationRequired, got {other:?}"),
        }

        let allowed =
            ProbePlan::from_toml_str_with_policy(remote_input, BaseUrlPolicy::new(true, true))
                .expect("remote plan allowed with both flags");
        assert_eq!(allowed.base_url(), "https://api.example.com:8443");

        for url in [
            "http://127.0.0.2:8080",
            "http://0.0.0.0:8080",
            "http://localhost.evil.example",
            "http://[::2]:8080",
            "http://example.com",
        ] {
            let err = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).unwrap_err();
            assert!(
                matches!(err, ProbeError::RemoteNotAllowed { .. }),
                "{url}: unexpected {err:?}"
            );
        }
        for url in [
            "http://127.0.0.1.example",
            "http://localhost:8080@evil.example",
        ] {
            let err = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).unwrap_err();
            assert!(
                matches!(
                    err,
                    ProbeError::RemoteNotAllowed { .. } | ProbeError::InvalidBaseUrl { .. }
                ),
                "{url}: unexpected {err:?}"
            );
        }
    }

    #[test]
    fn invalid_base_urls_are_rejected() {
        for url in [
            "",
            " ",
            " 127.0.0.1:8080",
            "http://127.0.0.1:8080 ",
            "127.0.0.1:8080",
            "http://",
            "ftp://127.0.0.1:8080",
            "ws://localhost:8080",
            "http://user:pass@127.0.0.1:8080",
            "http://user@localhost:8080",
            "http://localhost:8080?x=1",
            "http://localhost:8080/#frag",
            "http://[::1",
            "http://127.0.0.1:65535/base",
            "http://localhost:8080/api/v1",
            "https://localhost/base/",
        ] {
            match validate_base_url(url, BaseUrlPolicy::new(true, true)) {
                Err(ProbeError::InvalidBaseUrl { .. }) => {}
                other => panic!("{url:?}: expected InvalidBaseUrl, got {other:?}"),
            }
        }

        // A non-root path component is rejected with a clear reason rather
        // than being silently discarded by `base_url.join(step.path)`.
        let err = validate_base_url("http://127.0.0.1:65535/base", BaseUrlPolicy::LOCAL_ONLY)
            .unwrap_err();
        match err {
            ProbeError::InvalidBaseUrl { reason } => {
                assert!(reason.contains("path"), "{reason}");
                assert!(reason.contains("/base"), "{reason}");
            }
            other => panic!("expected InvalidBaseUrl, got {other:?}"),
        }

        // Error messages must not leak credentials embedded in a URL.
        let err = validate_base_url(
            "http://user:topsecret@localhost:8080",
            BaseUrlPolicy::LOCAL_ONLY,
        )
        .unwrap_err();
        assert!(!err.to_string().contains("topsecret"), "{err}");
    }

    #[test]
    fn step_names_must_be_nonempty_trimmed_and_unique() {
        assert_invalid_step(
            &single_step("").replace("name = \"only\"", "name = \"\""),
            "must not be empty",
        );
        assert_invalid_step(
            &single_step("").replace("name = \"only\"", "name = \"  \""),
            "must not be empty",
        );
        assert_invalid_step(
            &single_step("").replace("name = \"only\"", "name = \" only \""),
            "leading or trailing",
        );
        let dup = minimal_plan_with_steps(
            r#"
[[steps]]
name = "same"
method = "GET"
path = "/a"
[[steps]]
name = "same"
method = "GET"
path = "/b"
"#,
        );
        assert_invalid_step(&dup, "duplicate");
    }

    #[test]
    fn methods_are_validated_and_canonicalized() {
        assert_eq!(Method::parse("get"), Some(Method::Get));
        assert_eq!(Method::parse("Post"), Some(Method::Post));
        assert_eq!(Method::parse("PATCH"), Some(Method::Patch));
        assert_eq!(Method::parse("fetch"), None);
        assert_eq!(Method::parse(" GET"), None);
        assert_eq!(Method::parse(""), None);
        for method in [
            Method::Get,
            Method::Post,
            Method::Put,
            Method::Patch,
            Method::Delete,
            Method::Head,
            Method::Options,
            Method::Trace,
            Method::Connect,
        ] {
            assert_eq!(Method::parse(method.as_str()), Some(method));
            assert_eq!(method.to_string(), method.as_str());
        }

        let input = single_step("").replace("method = \"GET\"", "method = \"post\"");
        let plan = ProbePlan::from_toml_str(&input).unwrap();
        assert_eq!(plan.steps()[0].method, Method::Post);
        assert_eq!(plan.steps()[0].method.as_str(), "POST");

        assert_invalid_step(
            &single_step("").replace("method = \"GET\"", "method = \"BREW\""),
            "invalid HTTP method",
        );
    }

    #[test]
    fn paths_must_be_absolute_and_not_scheme_relative() {
        for bad in ["api/runs", "", " /a", "//evil.example/a", "/a b"] {
            let input = single_step("").replace("path = \"/ok\"", &format!("path = {bad:?}"));
            assert_invalid_step(&input, "path");
        }
        let plan = ProbePlan::from_toml_str(&single_step("")).unwrap();
        assert_eq!(plan.steps()[0].path, "/ok");
    }

    #[test]
    fn expect_status_range_nonempty_and_default() {
        for bad in ["[]", "[99]", "[600]", "[-1]", "[200, 0]", "[100, 601]"] {
            let input = single_step(&format!("expect_status = {bad}"));
            assert_invalid_step(&input, "expect_status");
        }
        let plan =
            ProbePlan::from_toml_str(&single_step("expect_status = [100, 200, 599]")).unwrap();
        assert_eq!(plan.steps()[0].expect_status, vec![100, 200, 599]);
        let default = ProbePlan::from_toml_str(&single_step("")).unwrap();
        assert_eq!(default.steps()[0].expect_status, vec![200]);
    }

    #[test]
    fn save_paths_and_variable_names_are_validated() {
        let plan = ProbePlan::from_toml_str(&single_step(
            "save = { item = \"$.data.items[0].id\", first = \"$.items[12][0]\" }",
        ))
        .unwrap();
        assert_eq!(
            plan.steps()[0].save["item"].segments,
            vec![
                JsonPathSegment::Field("data".into()),
                JsonPathSegment::Field("items".into()),
                JsonPathSegment::Index(0),
                JsonPathSegment::Field("id".into()),
            ]
        );
        assert_eq!(
            plan.steps()[0].save["first"].segments,
            vec![
                JsonPathSegment::Field("items".into()),
                JsonPathSegment::Index(12),
                JsonPathSegment::Index(0),
            ]
        );

        for bad_path in [
            "id", "$", "$.", "$..id", "$.a..b", "$.a.", "$.a[", "$.a[]", "$.a[x]", "$.a[-1]",
            "$.a[0", "$.a]", "$.a b", "$[0]",
        ] {
            let input = single_step(&format!("save = {{ value = {bad_path:?} }}"));
            assert_invalid_step(&input, "save JSON path");
        }

        for bad_var in ["1bad", "bad-name", "a.b"] {
            let input = single_step(&format!("save = {{ {bad_var:?} = \"$.id\" }}"));
            assert_invalid_step(&input, "save variable");
        }
    }

    #[test]
    fn placeholders_must_reference_earlier_saves() {
        let ok = minimal_plan_with_steps(
            r#"
[[steps]]
name = "create"
method = "POST"
path = "/runs"
expect_status = [201]
save = { run_id = "$.id" }
[[steps]]
name = "fetch"
method = "POST"
path = "/runs/{{run_id}}"
headers = { "X-Run" = "{{run_id}}" }
body = "id={{run_id}}"
"#,
        );
        let plan = ProbePlan::from_toml_str(&ok).unwrap();
        assert_eq!(plan.steps()[1].headers["X-Run"], "{{run_id}}");
        assert_eq!(plan.steps()[1].body.as_deref(), Some("id={{run_id}}"));

        // Unknown in the first step.
        assert_invalid_step(
            &minimal_plan_with_steps(
                "[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/{{missing}}\"\n",
            ),
            "not-yet-saved",
        );

        // Forward reference to a later step's save.
        let forward = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "GET"
path = "/{{later}}"
[[steps]]
name = "second"
method = "GET"
path = "/x"
save = { later = "$.id" }
"#,
        );
        assert_invalid_step(&forward, "not-yet-saved");

        // A step cannot reference a variable it saves itself.
        let same_step = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "GET"
path = "/{{mine}}"
save = { mine = "$.id" }
"#,
        );
        assert_invalid_step(&same_step, "not-yet-saved");

        for bad in ["/{{}}", "/{{1bad}}", "/{{unclosed"] {
            let input = single_step("").replace("path = \"/ok\"", &format!("path = {bad:?}"));
            assert_invalid_step(&input, "placeholder");
        }
        let bad_space = single_step("body = \"{{ bad }}\"");
        assert_invalid_step(&bad_space, "placeholder");

        // Placeholders in JSON string values and nested JSON are validated too.
        let bad_json = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "POST"
path = "/x"
json = { nested = { value = "{{later}}" } }
"#,
        );
        assert_invalid_step(&bad_json, "json body");

        let ok_json = minimal_plan_with_steps(
            r#"
[[steps]]
name = "first"
method = "POST"
path = "/x"
save = { id = "$.id" }
[[steps]]
name = "second"
method = "POST"
path = "/y"
json = { nested = [1, "{{id}}", { "k" = "pre-{{id}}" }] }
"#,
        );
        let plan = ProbePlan::from_toml_str(&ok_json).unwrap();
        assert_eq!(
            plan.steps()[1].json,
            Some(serde_json::json!({ "nested": [1, "{{id}}", { "k": "pre-{{id}}" }] }))
        );
    }

    #[test]
    fn headers_and_body_options_are_parsed_and_validated() {
        let with_headers =
            single_step(r#"headers = { "X-Trace" = "abc", "Content-Type" = "application/json" }"#);
        let plan = ProbePlan::from_toml_str(&with_headers).unwrap();
        assert_eq!(plan.steps()[0].headers["X-Trace"], "abc");
        assert_eq!(plan.steps()[0].headers["Content-Type"], "application/json");

        let raw_body = single_step("body = \"\"\"line one\nline two\"\"\"");
        let plan = ProbePlan::from_toml_str(&raw_body).unwrap();
        assert_eq!(plan.steps()[0].body.as_deref(), Some("line one\nline two"));
        assert_eq!(plan.steps()[0].json, None);

        let both = single_step("body = \"raw\"\njson = { a = 1 }");
        assert_invalid_step(&both, "both `json` and `body`");

        for bad_header in ["\"Bad Header\" = \"x\"", "\"X-Ok\" = \"bad\\nvalue\""] {
            let input = single_step(&format!("headers = {{ {bad_header} }}"));
            assert_invalid_step(&input, "header");
        }

        // Inline table, array, booleans, floats and nested values survive.
        let rich_json = single_step(
            "json = { n = 42, f = 1.5, ok = true, items = [1, 2], nested = { a = \"b\" } }",
        );
        let plan = ProbePlan::from_toml_str(&rich_json).unwrap();
        assert_eq!(
            plan.steps()[0].json,
            Some(serde_json::json!({
                "n": 42,
                "f": 1.5,
                "ok": true,
                "items": [1, 2],
                "nested": { "a": "b" }
            }))
        );
    }

    #[test]
    fn null_is_rejected_as_toml_value_and_missing_fields_are_parse_errors() {
        let null_json = single_step("json = { a = null }");
        assert!(matches!(
            ProbePlan::from_toml_str(&null_json),
            Err(ProbeError::Parse(_))
        ));

        assert!(matches!(
            ProbePlan::from_toml_str("[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"),
            Err(ProbeError::Parse(_))
        ));
        assert!(matches!(
            ProbePlan::from_toml_str("base_url = \"http://localhost:1\"\n"),
            Err(ProbeError::InvalidPlan { .. })
        ));
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let unknown_top = format!(
            "base_url = \"http://127.0.0.1:8080\"\nwhat = 1\n{}",
            "[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"
        );
        assert!(matches!(
            ProbePlan::from_toml_str(&unknown_top),
            Err(ProbeError::Parse(_))
        ));

        let unknown_step = single_step("bogus = 1");
        assert!(matches!(
            ProbePlan::from_toml_str(&unknown_step),
            Err(ProbeError::Parse(_))
        ));

        let unknown_auth = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"
extra = "no"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
        assert!(matches!(
            ProbePlan::from_toml_str(unknown_auth),
            Err(ProbeError::Parse(_))
        ));
    }

    #[test]
    fn from_path_reads_plan_and_reports_missing_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nasca.probe.toml");
        fs::write(&path, BLUEPRINT_PLAN).unwrap();
        let plan = ProbePlan::from_path(&path).unwrap();
        assert_eq!(plan.steps().len(), 3);

        let missing = dir.path().join("does-not-exist.toml");
        match ProbePlan::from_path(&missing) {
            Err(ProbeError::Io { path: reported, .. }) => assert_eq!(reported, missing),
            other => panic!("expected Io, got {other:?}"),
        }

        let remote_path = dir.path().join("remote.toml");
        fs::write(
            &remote_path,
            "base_url = \"https://api.example.com\"\n[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n",
        )
        .unwrap();
        assert!(matches!(
            ProbePlan::from_path(&remote_path),
            Err(ProbeError::RemoteNotAllowed { .. })
        ));
        let plan =
            ProbePlan::from_path_with_policy(&remote_path, BaseUrlPolicy::new(true, true)).unwrap();
        assert_eq!(plan.base_url(), "https://api.example.com");
    }

    #[test]
    fn errors_display_clearly() {
        let err = ProbeError::RemoteNotAllowed {
            host: "evil.example".into(),
        };
        let message = err.to_string();
        assert!(message.contains("evil.example"), "{message}");
        assert!(message.contains("--allow-remote"), "{message}");

        let err = ProbeError::InvalidStep {
            index: 2,
            name: Some("create".into()),
            message: "bad".into(),
        };
        assert_eq!(err.to_string(), "invalid probe step[2] (`create`): bad");
    }
    #[test]
    fn backslash_paths_and_stray_braces_are_rejected() {
        for path in ["/\\\\evil.example", "/api/\\\\x"] {
            let toml = format!(
                "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"{path}\"\n"
            );
            let err = ProbePlan::from_toml_str(&toml).expect_err(path);
            assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
        }
        for path in ["/x}}", "/{{a}}}}"] {
            let toml = format!(
                "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"{path}\"\nsave = {{ a = \"$.id\" }}\n"
            );
            let err = ProbePlan::from_toml_str(&toml).expect_err(path);
            assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
        }
        let key_toml = "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"POST\"\npath = \"/x\"\njson = { \"{{later}}\" = 1 }\n";
        let err = ProbePlan::from_toml_str(key_toml).expect_err("json key braces");
        assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
    }

    #[test]
    fn base_url_and_localhost_normalization_edges() {
        for bad in [
            "http://local\nhost:8080",
            "http://localhost:8080/a b",
            "http://localhost\t:8080",
        ] {
            assert!(
                matches!(
                    validate_base_url(bad, BaseUrlPolicy::LOCAL_ONLY),
                    Err(ProbeError::InvalidBaseUrl { .. })
                ),
                "{bad}"
            );
        }
        for url in [
            "http://127.1:8080",
            "http://2130706433:8080",
            "http://0x7f.0.0.1:8080",
            "http://0177.0.0.1:8080",
        ] {
            let parsed = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY)
                .unwrap_or_else(|err| panic!("{url}: {err}"));
            assert!(is_localhost_url(&parsed), "{url}");
        }
        for url in [
            "http://127.0.0.1.nip.io",
            "http://localhost.",
            "http://[::ffff:127.0.0.1]:8080",
            "http://localhost\\@evil.example",
        ] {
            assert!(
                validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).is_err(),
                "{url} must be refused"
            );
        }
        let duplicate_save = "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"/x\"\nsave = { a = \"$.id\", a = \"$.id2\" }\n";
        assert!(ProbePlan::from_toml_str(duplicate_save).is_err());
    }
}

#[cfg(test)]
mod runner_tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl RecordedRequest {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }

        fn header_values(&self, name: &str) -> Vec<&str> {
            self.headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
                .collect()
        }
    }

    struct ServerResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        delay: Option<Duration>,
        abort: bool,
    }

    impl ServerResponse {
        fn json(status: u16, value: serde_json::Value) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: serde_json::to_vec(&value).unwrap(),
                delay: None,
                abort: false,
            }
        }

        fn text(status: u16, body: &str) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: body.as_bytes().to_vec(),
                delay: None,
                abort: false,
            }
        }

        fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
            Self {
                status,
                headers: vec![("Content-Type".into(), content_type.into())],
                body,
                delay: None,
                abort: false,
            }
        }

        fn empty(status: u16) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: Vec::new(),
                delay: None,
                abort: false,
            }
        }

        fn abort() -> Self {
            Self {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
                delay: None,
                abort: true,
            }
        }

        fn with_header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }

        fn delayed(mut self, delay: Duration) -> Self {
            self.delay = Some(delay);
            self
        }
    }

    struct TestServer {
        base_url: String,
        recorded: Arc<Mutex<Vec<RecordedRequest>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl TestServer {
        fn start<F>(expected_requests: usize, handler: F) -> Self
        where
            F: Fn(&RecordedRequest, usize) -> ServerResponse + Send + Sync + 'static,
        {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind local test server");
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let recorded_thread = Arc::clone(&recorded);
            let stop_thread = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                let mut handled = 0usize;
                while !stop_thread.load(Ordering::SeqCst) && handled < expected_requests {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let Ok(Some(request)) = read_request(&mut stream) else {
                                continue;
                            };
                            let index = handled;
                            handled += 1;
                            recorded_thread.lock().unwrap().push(request.clone());
                            let response = handler(&request, index);
                            if let Some(delay) = response.delay {
                                thread::sleep(delay);
                            }
                            if !response.abort {
                                let _ = write_response(&mut stream, &response);
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base_url: format!("http://127.0.0.1:{port}"),
                recorded,
                stop,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<RecordedRequest> {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                handle.join().unwrap();
            }
            self.recorded.lock().unwrap().clone()
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<RecordedRequest>> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 2048];
        let header_end = loop {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                return Ok(None);
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = find_subslice(&buffer, b"\r\n\r\n") {
                break position;
            }
            if buffer.len() > 64 * 1024 {
                return Ok(None);
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();
        let mut headers = Vec::new();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                let name = name.trim();
                let value = value.trim();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.parse().unwrap_or(0);
                }
                headers.push((name.to_string(), value.to_string()));
            }
        }
        let mut body = buffer[header_end + 4..].to_vec();
        while body.len() < content_length {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(content_length);
        Ok(Some(RecordedRequest {
            method,
            target,
            headers,
            body,
        }))
    }

    fn write_response(stream: &mut TcpStream, response: &ServerResponse) -> std::io::Result<()> {
        let reason = match response.status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            302 => "Found",
            401 => "Unauthorized",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "Status",
        };
        let mut output = format!(
            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            response.status,
            reason,
            response.body.len()
        )
        .into_bytes();
        for (name, value) in &response.headers {
            output.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        output.extend_from_slice(b"\r\n");
        output.extend_from_slice(&response.body);
        stream.write_all(&output)?;
        stream.flush()
    }

    fn env_of<const N: usize>(pairs: [(&str, &str); N]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn no_env() -> impl Fn(&str) -> Option<String> {
        |_| None
    }

    fn make_plan(base_url: &str, rest: &str) -> ProbePlan {
        let input = format!("base_url = \"{base_url}\"\n{rest}");
        ProbePlan::from_toml_str(&input).unwrap_or_else(|err| panic!("plan parse failed: {err}"))
    }

    #[test]
    fn default_options_are_bounded() {
        let options = RunOptions::default();
        assert_eq!(options.timeout, Duration::from_secs(10));
        assert_eq!(options.max_response_size, 1024 * 1024);
        assert!(!options.check_unauthenticated);
    }

    #[test]
    fn ordered_chaining_with_auth_and_summary_sanitization() {
        let server = TestServer::start(3, |request, _| {
            match (request.method.as_str(), request.target.as_str()) {
                ("POST", "/api/runs") => ServerResponse::json(201, json!({"id": "run-42"})),
                ("GET", "/api/runs/run-42/config") => {
                    ServerResponse::json(200, json!({"config": {"value": "cfg-secret"}}))
                }
                ("DELETE", "/api/runs/run-42") => ServerResponse::empty(204),
                _ => ServerResponse::json(404, json!({"error": "unexpected"})),
            }
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "create-run"
method = "POST"
path = "/api/runs"
json = { seed = 42 }
expect_status = [200, 201]
save = { run_id = "$.id" }

[[steps]]
name = "get-run-config"
method = "GET"
path = "/api/runs/{{run_id}}/config"
expect_status = [200]
save = { config_value = "$.config.value" }

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
"#,
        );
        let env = env_of([("NASCA_PROBE_TOKEN", "tok-secret")]);
        let result = ProbeRunner::new(RunOptions::default())
            .run(&plan, &env)
            .expect("run succeeds");

        assert_eq!(result.steps.len(), 3);
        assert!(!result.has_errors(), "{:?}", result.first_error());
        assert!(result.all_statuses_matched());
        assert_eq!(result.steps[0].status, Some(201));
        assert_eq!(result.steps[1].status, Some(200));
        assert_eq!(result.steps[2].status, Some(204));
        assert_eq!(result.steps[0].saved_variables["run_id"], json!("run-42"));
        assert_eq!(
            result.steps[1].saved_variables["config_value"],
            json!("cfg-secret")
        );
        assert_eq!(result.steps[0].response_json, Some(json!({"id": "run-42"})));
        assert_eq!(result.steps[2].response_json, None);
        assert_eq!(
            result.steps[1].path_resolved.as_deref(),
            Some("/api/runs/run-42/config")
        );

        let requests = server.finish();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests
                .iter()
                .map(|request| format!("{} {}", request.method, request.target))
                .collect::<Vec<_>>(),
            vec![
                "POST /api/runs",
                "GET /api/runs/run-42/config",
                "DELETE /api/runs/run-42",
            ]
        );
        for request in &requests {
            assert_eq!(request.header("authorization"), Some("Bearer tok-secret"));
        }
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        let sent: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(sent, json!({"seed": 42}));
        assert!(requests[2].body.is_empty());

        let summary = result.summary();
        assert_eq!(summary.steps[0].saved_variables, vec!["run_id".to_string()]);
        assert_eq!(
            summary.steps[1].saved_variables,
            vec!["config_value".to_string()]
        );
        assert!(summary.steps[0].response_json_present);
        assert!(!summary.steps[2].response_json_present);
        let summary_json = result.summary_json().unwrap();
        for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
            assert!(
                !summary_json.contains(secret),
                "summary leaked {secret}: {summary_json}"
            );
        }
        assert_eq!(
            serde_json::to_value(&result).unwrap(),
            serde_json::to_value(&summary).unwrap()
        );
        let debug = format!("{result:?}");
        for step in &result.steps {
            let step_debug = format!("{step:?}");
            for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
                assert!(
                    !step_debug.contains(secret),
                    "step Debug leaked {secret}: {step_debug}"
                );
            }
        }
        for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
            assert!(!debug.contains(secret), "Debug leaked {secret}: {debug}");
        }
        let roundtrip: ProbeRunSummary =
            serde_json::from_str(&serde_json::to_string(&summary).unwrap()).unwrap();
        assert_eq!(roundtrip, summary);
    }

    #[test]
    fn auth_env_expansion_missing_env_invalid_value_and_header_override() {
        let plan_toml = r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "probe"
method = "GET"
path = "/secure"
"#;

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, plan_toml);
        let err = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap_err();
        assert!(
            matches!(&err, ProbeRunError::MissingEnvVar { var } if var == "NASCA_PROBE_TOKEN"),
            "{err:?}"
        );
        assert!(!err.to_string().contains("Bearer"));
        let requests = server.finish();
        assert!(requests.is_empty(), "unexpected requests: {requests:?}");

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, plan_toml);
        let err = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("NASCA_PROBE_TOKEN", "supersecret\nvalue")]),
        )
        .unwrap_err();
        assert!(
            matches!(&err, ProbeRunError::InvalidAuthHeader { header, .. } if header == "Authorization"),
            "{err:?}"
        );
        assert!(!err.to_string().contains("supersecret"));
        assert!(!format!("{err:?}").contains("supersecret"));
        let requests = server.finish();
        assert!(requests.is_empty(), "unexpected requests: {requests:?}");

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, plan_toml);
        let result = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("NASCA_PROBE_TOKEN", "tok-abc")]),
        )
        .unwrap();
        assert!(!result.has_errors());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("authorization"), Some("Bearer tok-abc"));

        let override_plan = r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "override"
method = "GET"
path = "/secure"
headers = { "authorization" = "Custom step token" }
"#;
        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(&server.base_url, override_plan);
        let result = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("NASCA_PROBE_TOKEN", "ignored-token")]),
        )
        .unwrap();
        assert!(!result.has_errors());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].header_values("authorization"),
            vec!["Custom step token"]
        );
    }

    #[test]
    fn status_mismatch_is_recorded_and_saving_still_occurs() {
        let server = TestServer::start(2, |request, _| match request.target.as_str() {
            "/bad" => ServerResponse::json(500, json!({"id": "x1"})),
            "/next/x1" => ServerResponse::json(200, json!({"ok": true})),
            _ => ServerResponse::json(404, json!({})),
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "first"
method = "GET"
path = "/bad"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "second"
method = "GET"
path = "/next/{{id}}"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps.len(), 2);
        assert_eq!(result.steps[0].status, Some(500));
        assert!(!result.steps[0].status_matched);
        assert_eq!(result.steps[0].expected_status, vec![200]);
        assert_eq!(result.steps[0].saved_variables["id"], json!("x1"));
        assert!(result.steps[0].error.is_none());
        assert_eq!(result.steps[1].status, Some(200));
        assert!(result.steps[1].status_matched);
        assert_eq!(result.steps[1].path_resolved.as_deref(), Some("/next/x1"));
        assert!(!result.all_statuses_matched());
        assert!(!result.has_errors());
        let requests = server.finish();
        assert_eq!(
            requests
                .iter()
                .map(|request| request.target.as_str())
                .collect::<Vec<_>>(),
            vec!["/bad", "/next/x1"]
        );
    }

    #[test]
    fn save_path_invalid_json_and_unresolved_placeholder_errors() {
        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"other": 1})));
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "one"
method = "GET"
path = "/one"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "two"
method = "GET"
path = "/two/{{id}}"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert!(result.steps[0].saved_variables.is_empty());
        assert_eq!(result.steps[0].response_json, Some(json!({"other": 1})));
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::SavePath { ref step, ref variable, ref path })
                if step == "one" && variable == "id" && path == "$.id"
        ));
        assert!(matches!(
            result.steps[1].error,
            Some(ProbeRunError::UnresolvedPlaceholder { ref step, ref variable })
                if step == "two" && variable == "id"
        ));
        assert_eq!(result.steps[1].status, None);
        assert_eq!(result.steps[1].path_resolved, None);
        assert!(result.has_errors());
        assert!(matches!(
            result.first_error(),
            Some(ProbeRunError::SavePath { .. })
        ));
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/one");

        let server = TestServer::start(1, |_, _| ServerResponse::text(200, "not json"));
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "bad-json"
method = "GET"
path = "/bad"
expect_status = [200]
save = { id = "$.id" }
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::Json { ref step, .. }) if step == "bad-json"
        ));
        assert_eq!(result.steps[0].response_json, None);
        assert!(result.steps[0].saved_variables.is_empty());
        server.finish();

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "empty"
method = "GET"
path = "/empty"
expect_status = [200]
save = { id = "$.id" }
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::Json { ref step, .. }) if step == "empty"
        ));
        server.finish();
    }

    #[test]
    fn path_placeholder_encoding_dot_segments_backslash_and_origin_change() {
        let server = TestServer::start(2, |request, _| match request.target.as_str() {
            "/seed" => ServerResponse::json(200, json!({"id": "../evil/x?y#z%2F"})),
            "/api/..%2Fevil%2Fx%3Fy%23z%252F/config" => {
                ServerResponse::json(200, json!({"ok": true}))
            }
            _ => ServerResponse::json(404, json!({"error": "wrong path"})),
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "use"
method = "GET"
path = "/api/{{id}}/config"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(!result.has_errors(), "{:?}", result.first_error());
        assert!(result.steps[1].status_matched);
        assert_eq!(
            result.steps[1].path_resolved.as_deref(),
            Some("/api/..%2Fevil%2Fx%3Fy%23z%252F/config")
        );
        let requests = server.finish();
        assert_eq!(
            requests
                .iter()
                .map(|request| request.target.as_str())
                .collect::<Vec<_>>(),
            vec!["/seed", "/api/..%2Fevil%2Fx%3Fy%23z%252F/config"]
        );

        for (value, reason_fragment) in [
            (".", "path segment"),
            ("..", "path segment"),
            ("a\\b", "\\"),
        ] {
            let server = TestServer::start(1, move |_, _| {
                ServerResponse::json(200, json!({"id": value}))
            });
            let plan = make_plan(
                &server.base_url,
                r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "use"
method = "GET"
path = "/api/{{id}}"
expect_status = [200]
"#,
            );
            let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
            assert!(result.steps[0].error.is_none());
            match &result.steps[1].error {
                Some(ProbeRunError::UnsafePathValue {
                    step,
                    variable,
                    reason,
                }) => {
                    assert_eq!(step, "use");
                    assert_eq!(variable, "id");
                    assert!(reason.contains(reason_fragment), "{reason}");
                }
                other => panic!("expected UnsafePathValue, got {other:?}"),
            }
            assert_eq!(result.steps[1].status, None);
            let requests = server.finish();
            assert_eq!(requests.len(), 1);
        }

        let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
        let plan = ProbePlan::new(
            server.base_url.clone(),
            None,
            vec![Step {
                name: "escape".into(),
                method: Method::Get,
                path: "//evil.example/x".into(),
                headers: BTreeMap::new(),
                body: None,
                json: None,
                expect_status: vec![200],
                save: BTreeMap::new(),
                negative: None,
            }],
            BaseUrlPolicy::LOCAL_ONLY,
        )
        .expect("local plan constructs");
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        match &result.steps[0].error {
            Some(ProbeRunError::OriginChanged {
                step,
                base_origin,
                resolved_origin,
            }) => {
                assert_eq!(step, "escape");
                assert!(base_origin.contains("127.0.0.1"), "{base_origin}");
                assert!(
                    resolved_origin.contains("evil.example"),
                    "{resolved_origin}"
                );
            }
            other => panic!("expected OriginChanged, got {other:?}"),
        }
        assert_eq!(result.steps[0].status, None);
        let requests = server.finish();
        assert!(requests.is_empty(), "unexpected requests: {requests:?}");
    }

    #[test]
    fn raw_and_json_body_substitution_nested_json_and_header_control_rejection() {
        let server = TestServer::start(4, |request, _| match request.target.as_str() {
            "/seed" => ServerResponse::json(
                200,
                json!({
                    "id": "abc",
                    "n": 7,
                    "weird": "a\"b\nc",
                    "bad": "line1\nline2",
                    "obj": {"k": "v"}
                }),
            ),
            "/raw" => ServerResponse::json(200, json!({"ok": true})),
            "/json" => ServerResponse::json(200, json!({"ok": true})),
            "/get-body" => ServerResponse::json(200, json!({"ok": true})),
            _ => ServerResponse::json(404, json!({})),
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id", n = "$.n", weird = "$.weird", obj = "$.obj" }

[[steps]]
name = "raw"
method = "POST"
path = "/raw"
headers = { "X-Token" = "id-{{id}}", "Content-Type" = "text/plain" }
body = "token={{id}}&n={{n}}&obj={{obj}}"
expect_status = [200]

[[steps]]
name = "json"
method = "POST"
path = "/json"
json = { nested = [1, "{{id}}", { "k" = "pre-{{n}}" }], weird = "{{weird}}", obj = "{{obj}}" }
expect_status = [200]

[[steps]]
name = "get-body"
method = "GET"
path = "/get-body"
body = "hello-get"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(!result.has_errors(), "{:?}", result.first_error());
        let requests = server.finish();
        assert_eq!(requests.len(), 4);

        assert_eq!(requests[1].header("x-token"), Some("id-abc"));
        assert_eq!(requests[1].header("content-type"), Some("text/plain"));
        assert_eq!(
            String::from_utf8(requests[1].body.clone()).unwrap(),
            "token=abc&n=7&obj={\"k\":\"v\"}"
        );

        assert_eq!(requests[2].header("content-type"), Some("application/json"));
        let sent_json: serde_json::Value = serde_json::from_slice(&requests[2].body).unwrap();
        assert_eq!(
            sent_json,
            json!({
                "nested": [1, "abc", {"k": "pre-7"}],
                "weird": "a\"b\nc",
                "obj": "{\"k\":\"v\"}"
            })
        );

        assert_eq!(
            String::from_utf8(requests[3].body.clone()).unwrap(),
            "hello-get"
        );

        let server = TestServer::start(1, |_, _| {
            ServerResponse::json(200, json!({"bad": "line1\nline2"}))
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { bad = "$.bad" }

[[steps]]
name = "hdr"
method = "GET"
path = "/hdr"
headers = { "X-Bad" = "{{bad}}" }
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(result.steps[0].error.is_none());
        match &result.steps[1].error {
            Some(ProbeRunError::InvalidHeaderValue {
                step,
                header,
                reason,
            }) => {
                assert_eq!(step, "hdr");
                assert_eq!(header, "X-Bad");
                assert!(reason.contains("control"), "{reason}");
            }
            other => panic!("expected InvalidHeaderValue, got {other:?}"),
        }
        assert_eq!(result.steps[1].status, None);
        let err = result.steps[1].error.clone().unwrap();
        assert!(!err.to_string().contains("line1"));
        assert!(!format!("{err:?}").contains("line2"));
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn redirect_not_followed_response_limit_timeout_and_non_json() {
        let server = TestServer::start(1, |_, _| {
            ServerResponse::empty(302).with_header("Location", "http://evil.example/other")
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "redir"
method = "GET"
path = "/redir"
expect_status = [302]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(302));
        assert!(result.steps[0].status_matched);
        assert!(result.steps[0].error.is_none());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/redir");

        let server = TestServer::start(1, |_, _| {
            ServerResponse::json(200, json!({"payload": "0123456789abcdef0123456789abcdef"}))
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "big"
method = "GET"
path = "/big"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            max_response_size: 16,
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::ResponseTooLarge { ref step, limit: 16 }) if step == "big"
        ));
        assert_eq!(result.steps[0].response_json, None);
        server.finish();

        let server = TestServer::start(1, |_, _| {
            ServerResponse::json(200, json!({"ok": true})).delayed(Duration::from_millis(400))
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "slow"
method = "GET"
path = "/slow"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            timeout: Duration::from_millis(100),
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &no_env()).unwrap();
        assert_eq!(result.steps[0].status, None);
        assert!(!result.steps[0].status_matched);
        assert!(matches!(
            result.steps[0].error,
            Some(ProbeRunError::Timeout { ref step }) if step == "slow"
        ));
        server.finish();

        let server = TestServer::start(1, |_, _| {
            ServerResponse::bytes(200, "application/octet-stream", vec![0xff, 0xfe, 0x00])
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "binary"
method = "GET"
path = "/bin"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert!(result.steps[0].error.is_none());
        assert_eq!(result.steps[0].response_json, None);
        assert_eq!(
            result.steps[0].response_content_type.as_deref(),
            Some("application/octet-stream")
        );
        server.finish();
    }

    #[test]
    fn optional_unauthenticated_probe_records_status_without_failing_step() {
        let server = TestServer::start(2, |request, _| {
            if request.header("authorization") == Some("Bearer tok") {
                ServerResponse::json(200, json!({"ok": true}))
            } else {
                ServerResponse::json(401, json!({"error": "unauthorized"}))
            }
        });
        let plan_toml = r#"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#;
        let plan = make_plan(&server.base_url, plan_toml);
        let options = RunOptions {
            check_unauthenticated: true,
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &env_of([("TOKEN", "tok")])).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert_eq!(result.steps[0].unauthenticated_status, Some(401));
        assert!(result.steps[0].error.is_none());
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/secure");
        assert_eq!(requests[0].header("authorization"), None);
        assert_eq!(requests[1].target, "/secure");
        assert_eq!(requests[1].header("authorization"), Some("Bearer tok"));

        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
        let plan = make_plan(&server.base_url, plan_toml);
        let result = run_plan(&plan, &RunOptions::default(), &env_of([("TOKEN", "tok")])).unwrap();
        assert_eq!(result.steps[0].unauthenticated_status, None);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("authorization"), Some("Bearer tok"));

        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
        let no_auth_plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "open"
method = "GET"
path = "/open"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            check_unauthenticated: true,
            ..RunOptions::default()
        };
        let result = run_plan(&no_auth_plan, &options, &no_env()).unwrap();
        assert_eq!(result.steps[0].unauthenticated_status, None);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("authorization"), None);
    }

    #[test]
    fn unauthenticated_probe_failures_are_ignored() {
        let server = TestServer::start(2, |request, _| {
            if request.header("authorization").is_some() {
                ServerResponse::json(200, json!({"ok": true}))
            } else {
                // Close the connection without a response so the
                // unauthenticated probe fails at the transport layer.
                ServerResponse::abort()
            }
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#,
        );
        let options = RunOptions {
            check_unauthenticated: true,
            ..RunOptions::default()
        };
        let result = run_plan(&plan, &options, &env_of([("TOKEN", "tok")])).unwrap();
        assert_eq!(result.steps[0].status, Some(200));
        assert!(result.steps[0].status_matched);
        assert_eq!(result.steps[0].unauthenticated_status, None);
        assert!(result.steps[0].error.is_none());
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].header("authorization"), None);
        assert_eq!(requests[1].header("authorization"), Some("Bearer tok"));
    }

    #[test]
    fn auth_template_expands_multiple_env_segments() {
        let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
        let plan = make_plan(
            &server.base_url,
            r#"
[auth]
header = "X-Api-Key"
value = "${A}-${B}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#,
        );
        let result = run_plan(
            &plan,
            &RunOptions::default(),
            &env_of([("A", "left"), ("B", "right")]),
        )
        .unwrap();
        assert!(!result.has_errors(), "{:?}", result.first_error());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("x-api-key"), Some("left-right"));
    }

    #[test]
    fn every_request_asks_the_fence_whatever_was_checked_before() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let local = format!("http://{}/", listener.local_addr().unwrap());
        let open = Grant {
            allow_remote: true,
            confirm_remote: true,
            mutations: true,
        };
        for (caller, url, method, grant) in [
            // Nothing listens at .invalid, so a request that was sent has another error.
            (
                Caller::Step,
                "http://api.invalid/",
                Method::Get,
                Grant::default(),
            ),
            (
                Caller::Tool,
                "http://api.invalid/",
                Method::Get,
                Grant {
                    confirm_remote: false,
                    ..open
                },
            ),
            (Caller::Tool, &local, Method::Delete, Grant::default()),
            (
                Caller::Negative,
                &local,
                Method::Post,
                Grant {
                    mutations: false,
                    ..open
                },
            ),
        ] {
            let url = Url::parse(url).unwrap();
            let request = PreparedRequest {
                caller,
                grant,
                method,
                url: url.clone(),
                headers: Vec::new(),
                body: None,
            };
            let agent = http_agent(&url, Duration::from_secs(1), "test");
            let err = send_request(&agent, &request, "x").unwrap_err();
            assert!(matches!(err, ProbeRunError::InvalidRequest { .. }), "{err}");
        }
        assert!(listener.accept().is_err(), "a request was sent");
    }

    #[test]
    fn manually_built_remote_plan_without_remote_policy_is_refused() {
        let step = Step {
            name: "remote".into(),
            method: Method::Get,
            path: "/".into(),
            headers: BTreeMap::new(),
            body: None,
            json: None,
            expect_status: vec![200],
            save: BTreeMap::new(),
            negative: None,
        };

        // The public constructor itself enforces the policy boundary.
        let err = ProbePlan::new(
            "https://api.example.com",
            None,
            vec![step.clone()],
            BaseUrlPolicy::LOCAL_ONLY,
        )
        .unwrap_err();
        assert!(
            matches!(&err, ProbeError::RemoteNotAllowed { host } if host == "api.example.com"),
            "{err:?}"
        );

        // Even a plan built inside the crate with a remote URL and a local
        // policy is refused again by `run_plan` before any request.
        let plan = ProbePlan {
            base_url: "https://api.example.com".to_string(),
            auth: None,
            steps: vec![step],
            policy: BaseUrlPolicy::LOCAL_ONLY,
            seed: None,
            allow_negative_mutations: false,
        };
        let err = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap_err();
        match err {
            ProbeRunError::InvalidBaseUrl { reason } => {
                assert!(reason.contains("api.example.com"), "{reason}");
                assert!(reason.contains("--allow-remote"), "{reason}");
            }
            other => panic!("expected InvalidBaseUrl, got {other:?}"),
        }

        let allowed = ProbePlan::new(
            "https://api.example.com",
            None,
            vec![Step {
                name: "remote".into(),
                method: Method::Get,
                path: "/".into(),
                headers: BTreeMap::new(),
                body: None,
                json: None,
                expect_status: vec![200],
                save: BTreeMap::new(),
                negative: None,
            }],
            BaseUrlPolicy::new(true, true),
        )
        .expect("remote policy allows remote base_url");
        assert_eq!(allowed.base_url(), "https://api.example.com");
        assert_eq!(allowed.policy(), BaseUrlPolicy::new(true, true));
    }
    // -------------------------------------------------------------------
    // T5.3: verdict reconciliation
    // -------------------------------------------------------------------

    fn t53_citation(file: &str, snippet: &str) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: snippet.to_owned(),
        }
    }

    fn t53_property(
        schema_type: SchemaType,
        required: bool,
        file: &str,
        snippet: &str,
    ) -> PropertyDraft {
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type,
            format: None,
            schema_ref: None,
            required,
            citation: t53_citation(file, snippet),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        }
    }

    fn t53_schema() -> SchemaFragment {
        let mut properties = BTreeMap::new();
        properties.insert(
            "id".to_owned(),
            t53_property(
                SchemaType::String,
                true,
                "sim/src/domain.rs",
                "pub id: String,",
            ),
        );
        properties.insert(
            "seed".to_owned(),
            t53_property(
                SchemaType::Integer,
                true,
                "sim/src/domain.rs",
                "pub seed: u64,",
            ),
        );
        SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:RunSummary".to_owned(),
            name: "RunSummary".to_owned(),
            source_kind: crate::core::fragment::SourceKind::DeterministicStatic,
            citation: t53_citation("sim/src/domain.rs", "pub struct RunSummary {"),
            description: None,
            properties,
        }
    }

    fn t53_route(
        security: Option<crate::core::fragment::SecurityDraft>,
        transport: Transport,
    ) -> RouteFragment {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: Some("RunSummary".to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: t53_citation("sim/src/server.rs", "Json(summary)"),
                description: None,
            },
        );
        RouteFragment {
            task_id: "route:GET /api/runs/{id}".to_owned(),
            method: crate::core::discovery::Method::Get,
            operation_id: None,
            path: "/api/runs/{id}".to_owned(),
            transport,
            operation_citation: t53_citation("sim/src/server.rs", ".route(\"/api/runs/{id}\""),
            handler_citation: t53_citation("sim/src/server.rs", "async fn get_run("),
            summary: None,
            description: None,
            security,
            parameters: Vec::new(),
            request_body: None,
            responses,
        }
    }

    fn t53_step(
        name: &str,
        path_template: &str,
        status: u16,
        matched: bool,
        response: Option<serde_json::Value>,
    ) -> StepOutcome {
        let response_content_type = response.as_ref().map(|_| "application/json".to_owned());
        StepOutcome {
            name: name.to_owned(),
            method: Method::Get,
            path_template: path_template.to_owned(),
            path_resolved: None,
            status: Some(status),
            status_matched: matched,
            expected_status: vec![200],
            unauthenticated_status: None,
            saved_variables: BTreeMap::new(),
            response_json: response,
            response_content_type,
            error: None,
            negative: None,
        }
    }

    #[test]
    fn only_an_expected_success_of_the_contract_is_captured() {
        let mut route = t53_route(None, Transport::Http);
        let any = route.responses["200"].clone();
        route.responses.insert("default".to_owned(), any);
        let body = serde_json::json!({"id": 1});
        let step = |status, matched| {
            t53_step(
                "get",
                "/api/runs/{{id}}",
                status,
                matched,
                Some(body.clone()),
            )
        };
        let found = |step: &StepOutcome| capturable(&route, step).map(|(pointer, _)| pointer);
        let responses = "/paths/GET ~1api~1runs~1{id}/responses";
        assert_eq!(found(&step(200, true)), Some(format!("{responses}/200")));
        assert_eq!(
            found(&step(201, true)),
            Some(format!("{responses}/default"))
        );
        for (status, matched) in [(200, false), (404, true), (302, true), (500, true)] {
            assert_eq!(found(&step(status, matched)), None, "{status}");
        }
        let mut html = step(200, true);
        html.response_content_type = Some("text/html".to_owned());
        assert_eq!(found(&html), None);
        let socket = t53_route(None, Transport::Sse);
        assert!(capturable(&socket, &step(200, true)).is_none());
    }

    fn t53_run(steps: Vec<StepOutcome>) -> ProbeRunResult {
        ProbeRunResult {
            base_url: "http://127.0.0.1:8080".to_owned(),
            auth_configured: false,
            steps,
        }
    }

    fn t53_target<'a>(route: &'a RouteFragment, schema: &'a SchemaFragment) -> ProbeTarget<'a> {
        ProbeTarget {
            step_name: "get-run",
            route_task_id: "route:GET /api/runs/{id}",
            route,
            schemas: BTreeMap::from([("RunSummary".to_owned(), schema)]),
        }
    }

    #[test]
    fn reconcile_confirms_fields_through_ref_schema_preserving_citations() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let response = serde_json::json!({ "id": "run", "seed": 7 });
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(response),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );

        assert_eq!(result.skipped, 0);
        assert_eq!(result.mismatched, 0);
        assert_eq!(result.confirmed, 3, "{result:?}");
        assert_eq!(result.requeues.len(), 0);

        // Status element upgrades on the route task with the draft citation.
        let status_update = result
            .updates
            .iter()
            .find(|update| update.element_kind == "statusCode")
            .expect("status update");
        assert_eq!(
            status_update.pointer,
            "/paths/GET ~1api~1runs~1{id}/responses/200"
        );
        assert_eq!(status_update.task_id, "route:GET /api/runs/{id}");
        assert_eq!(status_update.element_kind, "statusCode");
        assert_eq!(status_update.evidence, "observed:1");
        assert_eq!(
            status_update.citation,
            Some(route.responses["200"].citation.clone())
        );

        // $ref traversal: shared schema properties upgrade on the schema task
        // with their own citations preserved.
        let id_update = result
            .updates
            .iter()
            .find(|update| update.pointer.ends_with("/properties/id"))
            .expect("id update");
        assert_eq!(id_update.task_id, "schema:RunSummary");
        // Shared-schema properties observed in a response body report
        // `responseField` (they were seen in a response, not a request).
        assert_eq!(id_update.element_kind, "responseField");
        assert_eq!(id_update.evidence, "observed:1");
        assert_eq!(
            id_update.citation,
            Some(t53_citation("sim/src/domain.rs", "pub id: String,"))
        );
        let seed_update = result
            .updates
            .iter()
            .find(|update| update.pointer.ends_with("/properties/seed"))
            .expect("seed update");
        assert_eq!(seed_update.element_kind, "responseField");
        assert_eq!(seed_update.evidence, "observed:1");
    }

    #[test]
    fn reconcile_increments_existing_observed_counts() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        )]);
        let mut existing = ExistingEvidence::new();
        existing.insert(
            "/components/schemas/RunSummary/properties/id".to_owned(),
            Evidence::Observed(2),
        );
        let result = reconcile_run(&run, &[t53_target(&route, &schema)], &existing);
        let id_update = result
            .updates
            .iter()
            .find(|update| update.pointer.ends_with("/properties/id"))
            .expect("id update");
        assert_eq!(id_update.evidence, "observed:3");
    }

    #[test]
    fn reconcile_type_mismatch_missing_required_and_undocumented_fields() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        // `seed` has the wrong type; `id` (required) is missing; `extra` and
        // `token` are undocumented.
        let response = serde_json::json!({
            "seed": "seven",
            "extra": true,
            "token": "super-secret",
        });
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(response.clone()),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );

        assert_eq!(result.mismatched, 4, "{:?}", result.requeues);
        assert_eq!(result.requeues.len(), 4);
        // Every field-level requeue carries the live status and a sanitized
        // response excerpt (blueprint section 9).
        let sanitized = sanitize_response_json(&response);
        for requeue in &result.requeues {
            assert_eq!(requeue.http_status, Some(200), "{requeue:?}");
            assert_eq!(
                requeue.response_json.as_ref(),
                Some(&sanitized),
                "{requeue:?}"
            );
            assert_eq!(requeue.element_kind.as_deref(), Some("responseField"));
            assert_eq!(requeue.task_id, "schema:RunSummary");
            assert_eq!(requeue.target_key, "RunSummary");
        }

        let mismatch = result
            .requeues
            .iter()
            .find(|requeue| {
                requeue
                    .pointer
                    .as_deref()
                    .unwrap()
                    .ends_with("/properties/seed")
            })
            .expect("seed mismatch");
        assert_eq!(mismatch.verdict, "typeMismatch");
        assert_eq!(mismatch.expected.as_deref(), Some("int"));
        assert_eq!(mismatch.observed.as_deref(), Some("string"));

        let missing = result
            .requeues
            .iter()
            .find(|requeue| {
                requeue
                    .pointer
                    .as_deref()
                    .unwrap()
                    .ends_with("/properties/id")
            })
            .expect("id missing");
        assert_eq!(missing.verdict, "missingRequired");
        assert!(missing.observed.is_none());

        let extra = result
            .requeues
            .iter()
            .find(|requeue| {
                requeue
                    .pointer
                    .as_deref()
                    .unwrap()
                    .ends_with("/properties/extra")
            })
            .expect("extra undocumented");
        assert_eq!(extra.verdict, "undocumentedField");
        assert_eq!(extra.observed.as_deref(), Some("bool"));

        let token = result
            .requeues
            .iter()
            .find(|requeue| {
                requeue
                    .pointer
                    .as_deref()
                    .unwrap()
                    .ends_with("/properties/token")
            })
            .expect("token undocumented");
        assert_eq!(token.verdict, "undocumentedField");
        assert_eq!(
            token.response_json.as_ref().unwrap()["token"],
            serde_json::json!("[redacted]")
        );

        // Only the status element was confirmed; no field upgrades.
        assert_eq!(result.confirmed, 1);
        assert!(
            result
                .updates
                .iter()
                .all(|update| update.element_kind == "statusCode")
        );
    }

    #[test]
    fn reconcile_json_number_tags_do_not_coerce() {
        let mut schema = t53_schema();
        schema.properties.insert(
            "ratio".to_owned(),
            t53_property(
                SchemaType::Number,
                false,
                "sim/src/domain.rs",
                "pub ratio: f64,",
            ),
        );
        let route = t53_route(None, Transport::Http);
        // A JSON integer observed for a drafted `number` field is a mismatch:
        // the probe model keeps `int` and `number` distinct.
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7, "ratio": 3 })),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        let ratio = result
            .requeues
            .iter()
            .find(|requeue| {
                requeue
                    .pointer
                    .as_deref()
                    .unwrap()
                    .ends_with("/properties/ratio")
            })
            .expect("ratio mismatch");
        assert_eq!(ratio.verdict, "typeMismatch");
        assert_eq!(ratio.expected.as_deref(), Some("number"));
        assert_eq!(ratio.observed.as_deref(), Some("int"));
    }

    #[test]
    fn reconcile_unexpected_status_requeues_operation_only() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            500,
            false,
            Some(serde_json::json!({ "error": "boom", "token": "super-secret" })),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );

        assert_eq!(result.mismatched, 1);
        assert_eq!(result.confirmed, 0);
        assert_eq!(result.requeues.len(), 1);
        let requeue = &result.requeues[0];
        assert_eq!(requeue.verdict, "unexpectedStatus");
        assert_eq!(
            requeue.pointer.as_deref(),
            Some("/paths/GET ~1api~1runs~1{id}")
        );
        assert_eq!(requeue.element_kind.as_deref(), Some("operation"));
        assert_eq!(requeue.http_status, Some(500));
        // Response JSON is sanitized even on status mismatches.
        let response = requeue.response_json.as_ref().expect("response");
        assert_eq!(response["token"], serde_json::json!("[redacted]"));
        assert_eq!(response["error"], serde_json::json!("boom"));
    }

    #[test]
    fn reconcile_non_json_routes_confirm_status_and_content_type_only() {
        let schema = t53_schema();
        // SSE transport with drafted and observed event-stream media types:
        // parameter differences are ignored and only the status is confirmed.
        let mut sse_route = t53_route(None, Transport::Sse);
        sse_route.responses.get_mut("200").unwrap().content_type =
            Some("text/event-stream".to_owned());
        let mut sse_step = t53_step(
            "get-run",
            "/api/runs/{{run_id}}/replay/stream",
            200,
            true,
            None,
        );
        sse_step.response_content_type = Some("Text/Event-Stream; charset=utf-8".to_owned());
        let sse_run = t53_run(vec![sse_step]);
        let result = reconcile_run(
            &sse_run,
            &[t53_target(&sse_route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.confirmed, 1);
        assert_eq!(result.mismatched, 0);
        assert!(
            result
                .updates
                .iter()
                .all(|update| update.element_kind == "statusCode")
        );

        // Binary media type on an HTTP route drafted as image/jpeg: compatible
        // (parameters ignored), so only the status is confirmed.
        let mut binary_route = t53_route(None, Transport::Http);
        binary_route.responses.get_mut("200").unwrap().content_type = Some("image/jpeg".to_owned());
        let mut binary_step = t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::Value::Null),
        );
        binary_step.response_content_type = Some("image/jpeg; charset=binary".to_owned());
        binary_step.response_json = None;
        let binary_run = t53_run(vec![binary_step]);
        let result = reconcile_run(
            &binary_run,
            &[t53_target(&binary_route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.confirmed, 1);
        assert_eq!(result.mismatched, 0);
        assert_eq!(result.updates.len(), 1);
    }

    #[test]
    fn reconcile_content_type_mismatch_requeues_status_without_update() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);

        // Drafted application/json but observed non-JSON: must requeue, not
        // silently confirm the status.
        let mut html_step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
        html_step.response_content_type = Some("text/html; charset=utf-8".to_owned());
        let result = reconcile_run(
            &t53_run(vec![html_step]),
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.confirmed, 0);
        assert_eq!(result.mismatched, 1);
        assert!(result.updates.is_empty(), "{:?}", result.updates);
        assert_eq!(result.requeues.len(), 1);
        let requeue = &result.requeues[0];
        assert_eq!(
            requeue.pointer.as_deref(),
            Some("/paths/GET ~1api~1runs~1{id}/responses/200")
        );
        assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
        assert_eq!(requeue.verdict, "typeMismatch");
        assert_eq!(requeue.expected.as_deref(), Some("application/json"));
        assert_eq!(
            requeue.observed.as_deref(),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(requeue.http_status, Some(200));

        // Non-JSON route whose drafted and observed media types disagree.
        let mut sse_route = t53_route(None, Transport::Sse);
        sse_route.responses.get_mut("200").unwrap().content_type =
            Some("text/event-stream".to_owned());
        let mut sse_step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
        sse_step.response_content_type = Some("text/plain".to_owned());
        let result = reconcile_run(
            &t53_run(vec![sse_step]),
            &[t53_target(&sse_route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.confirmed, 0);
        assert_eq!(result.mismatched, 1);
        assert!(result.updates.is_empty());
        assert_eq!(result.requeues[0].verdict, "typeMismatch");
        assert_eq!(
            result.requeues[0].expected.as_deref(),
            Some("text/event-stream")
        );
        assert_eq!(result.requeues[0].observed.as_deref(), Some("text/plain"));

        // Media types normalize (case, parameters) before comparison.
        let mut combined = t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        );
        combined.response_content_type = Some("Application/JSON; charset=UTF-8".to_owned());
        let result = reconcile_run(
            &t53_run(vec![combined]),
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        assert_eq!(result.confirmed, 3);
    }

    #[test]
    fn reconcile_invalid_json_body_requeues_with_no_response_json() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let mut step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
        step.response_content_type = Some("application/json".to_owned());
        let result = reconcile_run(
            &t53_run(vec![step]),
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        // The unparseable/empty JSON body is requeued and the same status
        // pointer is NOT also confirmed/upgraded.
        assert_eq!(result.confirmed, 0);
        assert_eq!(result.mismatched, 1);
        assert!(result.updates.is_empty(), "{:?}", result.updates);
        let requeue = result
            .requeues
            .iter()
            .find(|requeue| requeue.observed.as_deref() == Some("invalid-json"))
            .expect("invalid-json requeue");
        assert_eq!(requeue.verdict, "typeMismatch");
        assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
        assert!(requeue.response_json.is_none());
        assert_eq!(requeue.http_status, Some(200));
        assert_eq!(
            requeue.pointer.as_deref(),
            Some("/paths/GET ~1api~1runs~1{id}/responses/200")
        );
    }

    #[test]
    fn reconcile_json_body_without_expected_body_confirms_status() {
        let schema = t53_schema();
        let mut route = t53_route(None, Transport::Http);
        let response = route.responses.get_mut("200").expect("response");
        response.schema_ref = None;
        response.properties.clear();
        let step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
        let result = reconcile_run(
            &t53_run(vec![step]),
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0);
        assert_eq!(result.confirmed, 1);
        assert_eq!(result.updates.len(), 1);
        assert_eq!(result.updates[0].element_kind, "statusCode");
    }

    #[test]
    fn reconcile_body_level_status_pointer_requeues_use_status_code_kind() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let status_pointer = "/paths/GET ~1api~1runs~1{id}/responses/200";

        // Non-object JSON body.
        let non_object_run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!(["not", "an", "object"])),
        )]);
        let result = reconcile_run(
            &non_object_run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 1);
        // Body-level requeues must not also confirm/upgrade the same status
        // pointer.
        assert_eq!(result.confirmed, 0);
        assert!(result.updates.is_empty(), "{:?}", result.updates);
        let requeue = result
            .requeues
            .iter()
            .find(|requeue| requeue.pointer.as_deref() == Some(status_pointer))
            .expect("non-object requeue");
        assert_eq!(requeue.verdict, "typeMismatch");
        assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
        assert_eq!(requeue.observed.as_deref(), Some("array"));

        // Dangling `$ref` at probe time.
        let mut dangling_route = t53_route(None, Transport::Http);
        dangling_route.responses.get_mut("200").unwrap().schema_ref = Some("Missing".to_owned());
        let dangling_run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run" })),
        )]);
        let result = reconcile_run(
            &dangling_run,
            &[t53_target(&dangling_route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 1);
        assert_eq!(result.confirmed, 0);
        assert!(result.updates.is_empty(), "{:?}", result.updates);
        let requeue = result
            .requeues
            .iter()
            .find(|requeue| requeue.pointer.as_deref() == Some(status_pointer))
            .expect("dangling ref requeue");
        assert_eq!(requeue.verdict, "undocumentedField");
        assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
        assert_eq!(requeue.expected.as_deref(), Some("Missing"));
    }

    #[test]
    fn reconcile_missing_draft_response_requeues_status_without_phantom_update() {
        let schema = t53_schema();
        let mut route = t53_route(None, Transport::Http);
        route.responses.clear();
        let response = serde_json::json!({ "id": "run", "seed": 7, "token": "super-secret" });
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(response),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        // No phantom `/responses/200` EvidenceUpdate.
        assert!(result.updates.is_empty(), "{:?}", result.updates);
        assert_eq!(result.confirmed, 0);
        assert_eq!(result.mismatched, 1);
        assert_eq!(result.requeues.len(), 1);
        let requeue = &result.requeues[0];
        assert_eq!(
            requeue.pointer.as_deref(),
            Some("/paths/GET ~1api~1runs~1{id}/responses/200")
        );
        assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
        assert_eq!(requeue.verdict, "undocumentedField");
        assert!(requeue.expected.is_none());
        assert_eq!(requeue.observed.as_deref(), Some("200"));
        assert_eq!(requeue.http_status, Some(200));
        assert_eq!(
            requeue.response_json.as_ref().unwrap()["token"],
            serde_json::json!("[redacted]")
        );
    }

    #[test]
    fn reconcile_range_and_default_drafts_upgrade_the_matched_pointer() {
        let schema = t53_schema();
        let body = serde_json::json!({ "id": "run", "seed": 7 });

        for (key, expected_pointer) in [
            ("2XX", "/paths/GET ~1api~1runs~1{id}/responses/2XX"),
            ("default", "/paths/GET ~1api~1runs~1{id}/responses/default"),
        ] {
            let mut route = t53_route(None, Transport::Http);
            let draft = route.responses.remove("200").expect("draft");
            route.responses.insert(key.to_owned(), draft);
            let run = t53_run(vec![t53_step(
                "get-run",
                "/api/runs/{{run_id}}",
                200,
                true,
                Some(body.clone()),
            )]);
            let result = reconcile_run(
                &run,
                &[t53_target(&route, &schema)],
                &ExistingEvidence::new(),
            );
            assert_eq!(result.mismatched, 0, "{key}: {:?}", result.requeues);
            let status_update = result
                .updates
                .iter()
                .find(|update| update.element_kind == "statusCode")
                .expect("status update");
            assert_eq!(status_update.pointer, expected_pointer);
            assert!(
                !result
                    .updates
                    .iter()
                    .any(|update| update.pointer.ends_with("/responses/200")),
                "{key}: phantom concrete-status pointer"
            );
            assert!(
                result
                    .updates
                    .iter()
                    .any(|update| update.pointer.ends_with("/properties/id"))
            );
        }
    }

    #[test]
    fn reconcile_duplicate_confirmations_accumulate_into_one_update() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let response = serde_json::json!({ "id": "run", "seed": 7 });
        let run = t53_run(vec![
            t53_step(
                "get-run",
                "/api/runs/{{run_id}}",
                200,
                true,
                Some(response.clone()),
            ),
            t53_step(
                "get-run",
                "/api/runs/{{run_id}}",
                200,
                true,
                Some(response.clone()),
            ),
        ]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.confirmed, 6);
        assert_eq!(result.mismatched, 0);
        assert_eq!(result.updates.len(), 3, "{:?}", result.updates);
        for update in &result.updates {
            assert_eq!(update.evidence, "observed:2", "{update:?}");
        }

        // Existing observed:1 plus two confirmations -> observed:3, with the
        // same single update per pointer.
        let mut existing = ExistingEvidence::new();
        existing.insert(
            "/components/schemas/RunSummary/properties/id".to_owned(),
            Evidence::Observed(1),
        );
        let result = reconcile_run(&run, &[t53_target(&route, &schema)], &existing);
        assert_eq!(result.updates.len(), 3, "{:?}", result.updates);
        let id_update = result
            .updates
            .iter()
            .find(|update| update.pointer.ends_with("/properties/id"))
            .expect("id update");
        assert_eq!(id_update.evidence, "observed:3");
        let status_update = result
            .updates
            .iter()
            .find(|update| update.element_kind == "statusCode")
            .expect("status update");
        assert_eq!(status_update.evidence, "observed:2");
    }

    #[test]
    fn reconcile_a_list_response() {
        let schema = t53_schema();
        let reconcile = |items: PropertyDraft, body: serde_json::Value| {
            let mut route = t53_route(None, Transport::Http);
            let response = route.responses.get_mut("200").expect("response");
            response.schema_ref = None;
            response.items = Some(Box::new(items));
            let step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, Some(body));
            let targets = [t53_target(&route, &schema)];
            let result = reconcile_run(&t53_run(vec![step]), &targets, &ExistingEvidence::new());
            let confirmed: Vec<String> = result
                .updates
                .iter()
                .map(|update| update.pointer.clone())
                .collect();
            let requeued: Vec<_> = result
                .requeues
                .iter()
                .map(|requeue| {
                    (
                        requeue.pointer.clone().expect("pointer"),
                        requeue.expected.clone(),
                        requeue.observed.clone(),
                    )
                })
                .collect();
            (confirmed, requeued)
        };
        let item = |schema_type| t53_property(schema_type, true, "sim/src/server.rs", "Json(runs)");
        let shared = |name: &str| PropertyDraft {
            schema_ref: Some(name.to_owned()),
            ..item(SchemaType::Object)
        };
        let status = "/paths/GET ~1api~1runs~1{id}/responses/200".to_owned();
        let entries = format!("{status}/items");
        let text = |value: &str| Some(value.to_owned());

        // The entries of a shared schema are read as that schema.
        let run = serde_json::json!([{"id": "run", "seed": 7}]);
        let (confirmed, requeued) = reconcile(shared("RunSummary"), run);
        assert_eq!(
            confirmed,
            [
                "/components/schemas/RunSummary/properties/id",
                "/components/schemas/RunSummary/properties/seed",
                &status,
                &entries,
            ]
        );
        assert_eq!(requeued, []);
        let (confirmed, requeued) = reconcile(
            shared("RunSummary"),
            serde_json::json!([{"id": 1, "seed": 7}]),
        );
        assert_eq!(confirmed.len(), 3, "{confirmed:?}");
        assert_eq!(requeued.len(), 1, "{requeued:?}");
        assert!(requeued[0].0.ends_with("/RunSummary/properties/id"));

        // Inline entries are read under the response.
        let mut inline = item(SchemaType::Object);
        inline
            .properties
            .insert("id".to_owned(), item(SchemaType::String));
        let (confirmed, requeued) = reconcile(inline, serde_json::json!([{"id": "run"}]));
        assert_eq!(
            confirmed,
            [
                status.clone(),
                entries.clone(),
                format!("{entries}/properties/id")
            ]
        );
        assert_eq!(requeued, []);

        // An empty list says nothing about its entries.
        let (confirmed, requeued) = reconcile(shared("RunSummary"), serde_json::json!([]));
        assert_eq!(confirmed, [status.as_str()]);
        assert_eq!(requeued, []);

        // Not a list, an entry of another type, and an unknown schema.
        let (confirmed, requeued) = reconcile(shared("RunSummary"), serde_json::json!({"id": "a"}));
        assert_eq!(confirmed, [""; 0]);
        assert_eq!(requeued, [(status.clone(), text("array"), text("object"))]);
        let (confirmed, requeued) = reconcile(shared("RunSummary"), serde_json::json!(["a"]));
        assert_eq!(confirmed, [status.as_str()]);
        assert_eq!(requeued, [(entries, text("object"), text("string"))]);
        let (confirmed, requeued) = reconcile(shared("Missing"), serde_json::json!([{}]));
        assert_eq!(confirmed, [""; 0]);
        assert_eq!(requeued, [(status, text("Missing"), None)]);
    }

    #[test]
    fn reconcile_array_items_confirm_and_type_mismatch() {
        let mut schema = t53_schema();
        let items_citation = t53_citation("sim/src/domain.rs", "// Vec<String> item");
        let mut items = t53_property(
            SchemaType::String,
            true,
            "sim/src/domain.rs",
            "// Vec<String> item",
        );
        items.citation = items_citation.clone();
        let mut tags = t53_property(
            SchemaType::Array,
            false,
            "sim/src/domain.rs",
            "pub tags: Vec<String>,",
        );
        tags.items = Some(Box::new(items));
        schema.properties.insert("tags".to_owned(), tags);
        let route = t53_route(None, Transport::Http);
        let items_pointer = "/components/schemas/RunSummary/properties/tags/items";

        // First element type matches: `/items` is confirmed with the items
        // citation and the `responseField` kind.
        let ok_run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({
                "id": "run",
                "seed": 7,
                "tags": ["alpha"],
            })),
        )]);
        let result = reconcile_run(
            &ok_run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        let items_update = result
            .updates
            .iter()
            .find(|update| update.pointer == items_pointer)
            .expect("items update");
        assert_eq!(items_update.element_kind, "responseField");
        assert_eq!(items_update.task_id, "schema:RunSummary");
        assert_eq!(items_update.evidence, "observed:1");
        assert_eq!(items_update.citation, Some(items_citation.clone()));

        // Vec<String> observed as [1]: the property is an array, but `/items`
        // is an int where string was drafted -> typeMismatch requeue.
        let response = serde_json::json!({
            "id": "run",
            "seed": 7,
            "tags": [1],
        });
        let bad_run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(response.clone()),
        )]);
        let result = reconcile_run(
            &bad_run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 1, "{:?}", result.requeues);
        assert!(
            !result
                .updates
                .iter()
                .any(|update| update.pointer == items_pointer)
        );
        let requeue = result
            .requeues
            .iter()
            .find(|requeue| requeue.pointer.as_deref() == Some(items_pointer))
            .expect("items mismatch");
        assert_eq!(requeue.verdict, "typeMismatch");
        assert_eq!(requeue.expected.as_deref(), Some("string"));
        assert_eq!(requeue.observed.as_deref(), Some("int"));
        assert_eq!(requeue.element_kind.as_deref(), Some("responseField"));
        assert_eq!(requeue.task_id, "schema:RunSummary");
        assert_eq!(requeue.target_key, "RunSummary");
        assert_eq!(requeue.http_status, Some(200));
        assert_eq!(
            requeue.response_json.as_ref(),
            Some(&sanitize_response_json(&response))
        );

        // Empty array: no element was observed, so `/items` is skipped
        // entirely (no confirm and no requeue). Previously this produced a
        // false `missingRequired` requeue; the optional array property itself
        // is still confirmed.
        let empty_run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({
                "id": "run",
                "seed": 7,
                "tags": [],
            })),
        )]);
        let result = reconcile_run(
            &empty_run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        assert!(result.requeues.is_empty(), "{:?}", result.requeues);
        assert_eq!(result.confirmed, 4, "{result:?}");
        assert!(
            !result
                .updates
                .iter()
                .any(|update| update.pointer == items_pointer),
            "{:?}",
            result.updates
        );
        let tags_update = result
            .updates
            .iter()
            .find(|update| update.pointer.ends_with("/properties/tags"))
            .expect("tags update");
        assert_eq!(tags_update.evidence, "observed:1");
    }

    #[test]
    fn reconcile_absent_optional_array_confirms_property_and_skips_items() {
        let mut schema = t53_schema();
        let items = t53_property(
            SchemaType::String,
            true,
            "sim/src/domain.rs",
            "// Vec<String> item",
        );
        let mut tags = t53_property(
            SchemaType::Array,
            false,
            "sim/src/domain.rs",
            "pub tags: Vec<String>,",
        );
        tags.items = Some(Box::new(items));
        schema.properties.insert("tags".to_owned(), tags);
        let route = t53_route(None, Transport::Http);
        let items_pointer = "/components/schemas/RunSummary/properties/tags/items";
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        assert!(result.requeues.is_empty(), "{:?}", result.requeues);
        assert_eq!(result.confirmed, 4, "{result:?}");
        let tags_update = result
            .updates
            .iter()
            .find(|update| update.pointer.ends_with("/properties/tags"))
            .expect("tags update");
        assert_eq!(tags_update.evidence, "observed:1");
        assert!(
            !result
                .updates
                .iter()
                .any(|update| update.pointer == items_pointer),
            "{:?}",
            result.updates
        );
    }

    #[test]
    fn reconcile_requeue_helpers_map_to_payload_fields() {
        let sanitized = sanitize_response_json(&serde_json::json!({
            "ok": true,
            "token": "super-secret",
        }));
        let requeue = ProbeRequeue {
            task_id: "route:GET /api/runs/{id}".to_owned(),
            target_key: "GET /api/runs/{id}".to_owned(),
            pointer: Some("/paths/GET ~1api~1runs~1{id}/responses/200".to_owned()),
            element_kind: Some("statusCode".to_owned()),
            verdict: "typeMismatch".to_owned(),
            expected: Some("application/json".to_owned()),
            observed: Some("text/plain".to_owned()),
            http_status: Some(200),
            response_json: Some(sanitized),
        };
        assert_eq!(requeue.requeue_task_id(), "requeue:GET /api/runs/{id}");
        let raw = requeue
            .response_json_string()
            .expect("response json string");
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
        assert_eq!(parsed["token"], serde_json::json!("[redacted]"));
        assert_eq!(parsed["ok"], serde_json::json!(true));

        let no_body = ProbeRequeue {
            response_json: None,
            ..requeue
        };
        assert_eq!(no_body.response_json_string(), None);
    }

    #[test]
    fn reconcile_unauthenticated_security_checks() {
        let schema = t53_schema();
        let security = crate::core::fragment::SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: t53_citation("sim/src/server.rs", "require_write_gate(&state, &headers)"),
        };
        let route = t53_route(Some(security), Transport::Http);

        // 401 confirms the guard: security upgrades to observed(1) with its
        // original citation preserved.
        let mut step = t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        );
        step.unauthenticated_status = Some(401);
        let run = t53_run(vec![step]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        let security_update = result
            .updates
            .iter()
            .find(|update| update.element_kind == "security")
            .expect("security update");
        assert_eq!(
            security_update.pointer,
            "/paths/GET ~1api~1runs~1{id}/security"
        );
        assert_eq!(security_update.evidence, "observed:1");
        assert_eq!(
            security_update.citation,
            Some(t53_citation(
                "sim/src/server.rs",
                "require_write_gate(&state, &headers)"
            ))
        );

        // 200 without auth requeues the security element.
        let mut open_step = t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        );
        open_step.unauthenticated_status = Some(200);
        let run = t53_run(vec![open_step]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        let security_requeue = result
            .requeues
            .iter()
            .find(|requeue| requeue.element_kind.as_deref() == Some("security"))
            .expect("security requeue");
        assert_eq!(security_requeue.verdict, "unexpectedStatus");
        assert_eq!(security_requeue.expected.as_deref(), Some("401,403"));
        assert_eq!(security_requeue.observed.as_deref(), Some("200"));
    }

    #[test]
    fn reconcile_fallback_route_uses_x_static_fallback_pointers() {
        let schema = t53_schema();
        let security = crate::core::fragment::SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: t53_citation("sim/src/server.rs", "require_write_gate(&state, &headers)"),
        };
        let mut route = t53_route(Some(security), Transport::StaticFallback);
        route.task_id = "route:GET /*".to_owned();
        route.path = "/*".to_owned();
        let target = ProbeTarget {
            step_name: "fallback",
            route_task_id: "route:GET /*",
            route: &route,
            schemas: BTreeMap::from([("RunSummary".to_owned(), &schema)]),
        };

        // Confirm status and security under /x-static-fallback, keeping the
        // route task identity and target key as GET /*.
        let mut step = t53_step(
            "fallback",
            "/*",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        );
        step.unauthenticated_status = Some(401);
        let result = reconcile_run(
            &t53_run(vec![step]),
            std::slice::from_ref(&target),
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        let status_update = result
            .updates
            .iter()
            .find(|update| update.element_kind == "statusCode")
            .expect("status update");
        assert_eq!(status_update.pointer, "/x-static-fallback/responses/200");
        assert_eq!(status_update.task_id, "route:GET /*");
        let security_update = result
            .updates
            .iter()
            .find(|update| update.element_kind == "security")
            .expect("security update");
        assert_eq!(security_update.pointer, "/x-static-fallback/security");
        assert_eq!(security_update.task_id, "route:GET /*");
        assert!(
            result
                .updates
                .iter()
                .all(|update| !update.pointer.starts_with("/paths/"))
        );

        // Security and response mismatches requeue on the same canonical
        // fallback pointers.
        let mut mismatch_route = route.clone();
        mismatch_route
            .responses
            .get_mut("200")
            .unwrap()
            .content_type = Some("text/html".to_owned());
        let mismatch_target = ProbeTarget {
            step_name: "fallback",
            route_task_id: "route:GET /*",
            route: &mismatch_route,
            schemas: BTreeMap::from([("RunSummary".to_owned(), &schema)]),
        };
        let mut mismatch_step = t53_step(
            "fallback",
            "/*",
            200,
            true,
            Some(serde_json::json!({ "ok": true })),
        );
        mismatch_step.unauthenticated_status = Some(200);
        let result = reconcile_run(
            &t53_run(vec![mismatch_step]),
            &[mismatch_target],
            &ExistingEvidence::new(),
        );
        let security_requeue = result
            .requeues
            .iter()
            .find(|requeue| requeue.element_kind.as_deref() == Some("security"))
            .expect("security requeue");
        assert_eq!(
            security_requeue.pointer.as_deref(),
            Some("/x-static-fallback/security")
        );
        assert_eq!(security_requeue.task_id, "route:GET /*");
        assert_eq!(security_requeue.target_key, "GET /*");
        let status_requeue = result
            .requeues
            .iter()
            .find(|requeue| requeue.element_kind.as_deref() == Some("statusCode"))
            .expect("status requeue");
        assert_eq!(
            status_requeue.pointer.as_deref(),
            Some("/x-static-fallback/responses/200")
        );
        assert_eq!(status_requeue.verdict, "typeMismatch");

        // Unexpected status requeues the operation pointer itself.
        let result = reconcile_run(
            &t53_run(vec![t53_step("fallback", "/*", 500, false, None)]),
            std::slice::from_ref(&target),
            &ExistingEvidence::new(),
        );
        let requeue = &result.requeues[0];
        assert_eq!(requeue.pointer.as_deref(), Some("/x-static-fallback"));
        assert_eq!(requeue.task_id, "route:GET /*");
        assert_eq!(requeue.target_key, "GET /*");
        assert_eq!(requeue.verdict, "unexpectedStatus");
    }

    #[test]
    fn reconcile_nested_objects_and_array_items() {
        let mut schema = t53_schema();
        let mut nested = BTreeMap::new();
        nested.insert(
            "lat".to_owned(),
            t53_property(
                SchemaType::Number,
                true,
                "sim/src/domain.rs",
                "pub lat: f64,",
            ),
        );
        let mut location = t53_property(
            SchemaType::Object,
            true,
            "sim/src/domain.rs",
            "pub location: Location,",
        );
        location.properties = nested;
        let mut tag = t53_property(
            SchemaType::Array,
            false,
            "sim/src/domain.rs",
            "pub tags: Vec<Tag>,",
        );
        let mut tag_items = t53_property(
            SchemaType::Object,
            true,
            "sim/src/domain.rs",
            "pub name: String,",
        );
        let mut tag_fields = BTreeMap::new();
        tag_fields.insert(
            "name".to_owned(),
            t53_property(
                SchemaType::String,
                true,
                "sim/src/domain.rs",
                "pub name: String,",
            ),
        );
        tag_items.properties = tag_fields;
        tag.items = Some(Box::new(tag_items));
        schema.properties.insert("location".to_owned(), location);
        schema.properties.insert("tags".to_owned(), tag);

        let route = t53_route(None, Transport::Http);
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({
                "id": "run",
                "seed": 7,
                "location": { "lat": 12.5 },
                "tags": [ { "name": "alpha" } ],
            })),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        let pointers: Vec<&str> = result
            .updates
            .iter()
            .map(|update| update.pointer.as_str())
            .collect();
        assert!(
            pointers.contains(&"/components/schemas/RunSummary/properties/location/properties/lat")
        );
        assert!(
            pointers
                .contains(&"/components/schemas/RunSummary/properties/tags/items/properties/name")
        );
        let items_update = result
            .updates
            .iter()
            .find(|update| update.pointer.ends_with("/properties/tags/items"))
            .expect("items update");
        assert_eq!(items_update.element_kind, "responseField");
        assert_eq!(items_update.evidence, "observed:1");
    }

    #[test]
    fn reconcile_inline_properties_upgrade_route_fragments() {
        let schema = t53_schema();
        let mut route = t53_route(None, Transport::Http);
        let response = route.responses.get_mut("200").expect("response");
        response.schema_ref = None;
        response.properties.insert(
            "message".to_owned(),
            t53_property(
                SchemaType::String,
                true,
                "sim/src/server.rs",
                "json!({\"message\":",
            ),
        );
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "message": "ok" })),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        let inline = result
            .updates
            .iter()
            .find(|update| {
                update
                    .pointer
                    .ends_with("/responses/200/properties/message")
            })
            .expect("inline update");
        assert_eq!(inline.task_id, "route:GET /api/runs/{id}");
        assert_eq!(inline.element_kind, "responseField");
        assert_eq!(inline.evidence, "observed:1");
        assert_eq!(
            inline.citation,
            Some(t53_citation("sim/src/server.rs", "json!({\"message\":"))
        );

        // Inline field mismatches requeue against the route target key with
        // the live status and sanitized response.
        let mismatch_run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "message": 42 })),
        )]);
        let result = reconcile_run(
            &mismatch_run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 1);
        let requeue = &result.requeues[0];
        assert_eq!(requeue.element_kind.as_deref(), Some("responseField"));
        assert_eq!(requeue.task_id, "route:GET /api/runs/{id}");
        assert_eq!(requeue.target_key, "GET /api/runs/{id}");
        assert_eq!(requeue.http_status, Some(200));
        assert_eq!(
            requeue.response_json.as_ref(),
            Some(&sanitize_response_json(
                &serde_json::json!({ "message": 42 })
            ))
        );
    }

    #[test]
    fn reconcile_skips_steps_without_targets_or_responses() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let mut errored = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
        errored.status = None;
        errored.error = Some(ProbeRunError::Timeout {
            step: "get-run".to_owned(),
        });
        let run = t53_run(vec![
            errored,
            t53_step("unknown-step", "/other", 200, true, None),
        ]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.skipped, 2);
        assert_eq!(result.confirmed, 0);
        assert_eq!(result.mismatched, 0);
    }

    #[test]
    fn reconcile_updates_are_sorted_and_requeues_deduplicated() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let mismatch_response = serde_json::json!({ "seed": "seven", "extra": 1 });
        let run = t53_run(vec![
            t53_step(
                "get-run",
                "/api/runs/{{run_id}}",
                200,
                true,
                Some(mismatch_response.clone()),
            ),
            t53_step(
                "get-run",
                "/api/runs/{{run_id}}",
                200,
                true,
                Some(mismatch_response),
            ),
        ]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        // Two identical mismatch runs produce one deduplicated requeue per
        // (task, pointer, verdict).
        let mut sorted = result.updates.clone();
        sorted.sort_by(|a, b| a.pointer.cmp(&b.pointer));
        assert_eq!(result.updates, sorted);
        let unique: std::collections::BTreeSet<(String, Option<String>, String)> = result
            .requeues
            .iter()
            .map(|requeue| {
                (
                    requeue.task_id.clone(),
                    requeue.pointer.clone(),
                    requeue.verdict.clone(),
                )
            })
            .collect();
        assert_eq!(unique.len(), result.requeues.len(), "{:?}", result.requeues);
    }

    #[test]
    fn reconcile_requeue_dedupe_retains_first_witness_status_and_body() {
        let schema = t53_schema();
        let mut route = t53_route(None, Transport::Http);
        route.responses.clear();
        let draft = t53_route(None, Transport::Http)
            .responses
            .remove("200")
            .expect("draft");
        route.responses.insert("default".to_owned(), draft);
        let first_body = serde_json::json!({ "seed": "seven", "extra": 1 });
        let second_body = serde_json::json!({ "seed": "eight", "extra": 2 });
        let mut second_step = t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            201,
            true,
            Some(second_body.clone()),
        );
        second_step.expected_status = vec![200, 201];
        let run = t53_run(vec![
            t53_step(
                "get-run",
                "/api/runs/{{run_id}}",
                200,
                true,
                Some(first_body.clone()),
            ),
            second_step,
        ]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        // Deduplication keeps the first witness in place, including its
        // `http_status` and `response_json`; the differing second witness is
        // dropped.
        assert_eq!(result.requeues.len(), 3, "{:?}", result.requeues);
        let first_sanitized = sanitize_response_json(&first_body);
        for requeue in &result.requeues {
            assert_eq!(requeue.http_status, Some(200), "{requeue:?}");
            assert_eq!(
                requeue.response_json.as_ref(),
                Some(&first_sanitized),
                "{requeue:?}"
            );
            assert_ne!(
                requeue.response_json.as_ref(),
                Some(&sanitize_response_json(&second_body))
            );
        }
    }

    #[test]
    fn reconcile_vendor_plus_json_media_type_is_treated_as_json() {
        assert!(is_json_media_type("application/vnd.api+json"));
        assert!(is_json_media_type(
            "Application/VND.API+JSON; charset=utf-8"
        ));
        assert!(media_types_compatible(
            "application/json",
            "application/vnd.api+json"
        ));
        assert!(media_types_compatible(
            "application/vnd.api+json",
            "application/json"
        ));
        assert!(!is_json_media_type("text/jsonp"));

        let schema = t53_schema();
        let mut route = t53_route(None, Transport::Http);
        route.responses.get_mut("200").unwrap().content_type =
            Some("application/vnd.api+json".to_owned());
        let mut step = t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        );
        step.response_content_type = Some("application/vnd.api+json; charset=utf-8".to_owned());
        let result = reconcile_run(
            &t53_run(vec![step]),
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        assert_eq!(result.confirmed, 3, "{result:?}");
        assert!(
            result
                .updates
                .iter()
                .any(|update| update.pointer.ends_with("/properties/id"))
        );
        assert!(
            result
                .updates
                .iter()
                .any(|update| update.pointer.ends_with("/properties/seed"))
        );
    }

    #[test]
    fn reconcile_missing_draft_content_type_with_non_json_observed_confirms_status_only() {
        let schema = t53_schema();
        let mut route = t53_route(None, Transport::Http);
        route.responses.get_mut("200").unwrap().content_type = None;
        let mut step = t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(serde_json::json!({ "id": "run", "seed": 7 })),
        );
        step.response_content_type = Some("text/html; charset=utf-8".to_owned());
        let result = reconcile_run(
            &t53_run(vec![step]),
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        // Observed non-JSON makes the route non-JSON; with the drafted media
        // type absent there is nothing to compare, so only the status is
        // confirmed and parsed JSON is ignored.
        assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
        assert!(result.requeues.is_empty(), "{:?}", result.requeues);
        assert_eq!(result.confirmed, 1, "{result:?}");
        assert_eq!(result.updates.len(), 1, "{:?}", result.updates);
        let update = &result.updates[0];
        assert_eq!(update.pointer, "/paths/GET ~1api~1runs~1{id}/responses/200");
        assert_eq!(update.element_kind, "statusCode");
        assert_eq!(update.evidence, "observed:1");
    }

    #[test]
    fn a_step_matches_only_its_own_target() {
        let schema = t53_schema();
        let route = t53_route(None, Transport::Http);
        let target = t53_target(&route, &schema);
        let path = "/api/runs/{{run_id}}";
        assert!(target.matches_step(&t53_step("get-run", path, 200, true, None)));
        assert!(!target.matches_step(&t53_step("other", path, 200, true, None)));
    }

    #[test]
    fn a_route_matches_a_path_template_whatever_its_placeholders_say() {
        let matches = |stored: &str, step: &str| {
            let mut route = t53_route(None, Transport::Http);
            route.path = stored.to_owned();
            has_template(&route, "get", step)
        };
        for stored in [
            "/api/runs/{id}",
            "/api/runs/:id",
            "/api/runs/<int:id>",
            "/api/runs/{id:[0-9]+}",
            "/api/runs/{id:[0-9]{2,4}}",
            "/api/runs/{id:[a-z]+/[0-9]+}",
            r"/api/runs/:id(\d+)",
            "/api/runs/{run-id}",
            "/api/runs/{id:path}/",
        ] {
            assert!(matches(stored, "/api/runs/{{run_id}}"), "{stored}");
            assert!(matches(stored, "/api/runs/{{run_id}}?a={{b}}"), "{stored}");
            for other in ["/api/users/{{id}}", "/api/runs/7", "/api/runs/{{a}}/{{b}}"] {
                assert!(!matches(stored, other), "{stored} {other}");
            }
        }
        assert!(matches("/f/{name}.{ext:[a-z]+}", "/f/{{a}}.{{b}}"));
        assert!(matches("/v1/{name}:cancel", "/v1/{{name}}:cancel"));
        assert!(!matches("/v1/{name}:cancel", "/v1/{{name}}:archive"));
        // What a wildcard stands for is not one segment.
        assert!(!matches("/api/runs/{*rest}", "/api/runs/{{rest}}"));
    }

    #[test]
    fn sanitize_response_json_redacts_and_truncates() {
        let value = serde_json::json!({
            "ok": true,
            "token": "abc",
            "access_token": "abc",
            "X-Api-Key": "abc",
            "password": "abc",
            "cookie": "abc",
            "set-cookie": "abc",
            "jwt": "abc",
            "passphrase": "abc",
            "session": "abc",
            "bearer": "abc",
            "user": { "Authorization": "Bearer x", "name": "ann" },
            "long": "x".repeat(300),
            "items": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        });
        let sanitized = sanitize_response_json(&value);
        assert_eq!(sanitized["ok"], serde_json::json!(true));
        assert_eq!(sanitized["token"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["access_token"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["X-Api-Key"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["password"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["cookie"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["set-cookie"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["jwt"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["passphrase"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["session"], serde_json::json!("[redacted]"));
        assert_eq!(sanitized["bearer"], serde_json::json!("[redacted]"));
        assert_eq!(
            sanitized["user"]["Authorization"],
            serde_json::json!("[redacted]")
        );
        assert_eq!(sanitized["user"]["name"], serde_json::json!("ann"));
        let long = sanitized["long"].as_str().expect("long");
        assert!(long.contains("[truncated]"));
        assert_eq!(sanitized["items"].as_array().expect("items").len(), 8);
    }
}
