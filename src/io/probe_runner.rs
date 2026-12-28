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
mod tests;

#[cfg(test)]
mod runner_tests;
