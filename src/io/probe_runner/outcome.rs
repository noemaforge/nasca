use super::model::{Method, NegativeSpec};
use crate::core::probe::{NegativeVerdict, negative_verdict};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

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
