use super::plan::is_valid_identifier;
use crate::core::fence::{Caller, Grant, Host as FenceHost, Refusal, host_refusal, is_local};
use crate::core::probe::{Place, Rule};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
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

impl Step {
    /// Who sends the step, for the fence.
    pub(super) const fn caller(&self) -> Caller {
        if self.negative.is_some() {
            Caller::Negative
        } else {
            Caller::Step
        }
    }
}
