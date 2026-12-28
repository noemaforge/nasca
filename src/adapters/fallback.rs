//! Citation-gated `register-route` fallback adapter.
//!
//! See issue #48.
//!
//! The fallback lets an agent register a route missed by deterministic
//! adapters (unsupported frameworks or dynamically computed routes). It is
//! always citation-gated: the operation citation must pass the full rule-5
//! gate through [`CitationReader::verify_element_citation`] with an
//! [`AnchorTarget::Operation`] anchor, and the fallback never overrides an
//! identical canonical `(Method, Path)` already discovered by a deterministic
//! adapter (`core::discovery` gives `AdapterStatic` precedence over
//! `AgentRegistered`).

use std::fmt;

use crate::adapters::{route_key, validate_route_path};
use crate::core::citation::{DropReason, SourceKind};
use crate::core::discovery::{
    Candidate, DiscoveredRoute, DiscoverySource, Method, RouteKey, Transport,
};
use crate::core::evidence::ElementKind;
use crate::core::fragment::Citation;
use crate::io::citation_reader::{
    AnchorRules, AnchorTarget, CitationCheck, CitationFailure, CitationReader, ElementRequest,
    ElementResult,
};

/// Which citation of a fallback route failed verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CitedElement {
    /// The route-registration citation (operation anchor).
    Operation,
    /// The optional handler citation (rules 1–4 only).
    Handler,
}

impl CitedElement {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Operation => "operation",
            Self::Handler => "handler",
        }
    }
}

/// A request to register one fallback route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterRouteRequest {
    /// HTTP method (canonical enum; parse raw strings with
    /// [`Self::parse`]).
    pub method: Method,
    /// Raw route path, must start with `/`.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Citation of the route registration / router declaration.
    pub operation_citation: Citation,
    /// Optional citation of the handler declaration.
    pub handler_citation: Option<Citation>,
}

impl RegisterRouteRequest {
    /// Construct a request with an operation citation and no handler citation.
    #[must_use]
    pub fn new(
        method: Method,
        path: impl Into<String>,
        transport: Transport,
        operation_citation: Citation,
    ) -> Self {
        Self {
            method,
            path: path.into(),
            transport,
            operation_citation,
            handler_citation: None,
        }
    }

    /// Attach an optional handler citation.
    #[must_use]
    pub fn with_handler_citation(mut self, citation: Citation) -> Self {
        self.handler_citation = Some(citation);
        self
    }

    /// Parse and validate a request from raw strings.
    ///
    /// `method` is parsed case-insensitively (canonicalized to uppercase
    /// through [`Method`]); `path` must be non-empty, start with `/`, and
    /// contain no whitespace or control characters.
    pub fn parse(
        method: &str,
        path: &str,
        transport: Transport,
        operation_citation: Citation,
    ) -> Result<Self, RegisterRouteError> {
        let method = Method::parse(method).map_err(|_| RegisterRouteError::InvalidMethod {
            value: method.to_owned(),
        })?;
        validate_route_path(path)?;
        Ok(Self {
            method,
            path: path.to_owned(),
            transport,
            operation_citation,
            handler_citation: None,
        })
    }

    /// Canonical route key (see [`crate::adapters::route_key`]).
    #[must_use]
    pub fn route_key(&self) -> RouteKey {
        route_key(self.method, &self.path)
    }

    /// Task id (`route:METHOD /path`) matching `app::build_route_task`.
    #[must_use]
    pub fn task_id(&self) -> String {
        format!("route:{} {}", self.method.as_str(), self.path)
    }
}

/// Verification results for one fallback route, produced by
/// [`verify_route_citations`].
///
/// The verification is bound to the request it was produced for: it carries
/// the verified task id and citations, and [`register_verified_route`] rejects
/// a verification whose task id or citations do not match the request being
/// registered. Fields are private so a verification can only be obtained by
/// running the citation gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteVerification {
    task_id: String,
    operation_citation: Citation,
    handler_citation: Option<Citation>,
    operation: ElementResult,
    handler: Option<CitationCheck>,
}

impl RouteVerification {
    /// Task id (`route:METHOD /path`) the verification was produced for.
    #[must_use]
    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// Operation citation the verification was produced for.
    #[must_use]
    pub fn operation_citation(&self) -> &Citation {
        &self.operation_citation
    }

    /// Handler citation the verification was produced for, if any.
    #[must_use]
    pub fn handler_citation(&self) -> Option<&Citation> {
        self.handler_citation.as_ref()
    }

    /// Operation citation gate result.
    #[must_use]
    pub fn operation(&self) -> &ElementResult {
        &self.operation
    }

    /// Handler rules 1–4 check, if a handler citation was verified.
    #[must_use]
    pub fn handler(&self) -> Option<&CitationCheck> {
        self.handler.as_ref()
    }

    /// Whether the operation citation passed the gate.
    #[must_use]
    pub fn operation_kept(&self) -> bool {
        self.operation.is_kept()
    }

    /// Whether the optional handler check passed (`true` when absent).
    #[must_use]
    pub fn handler_passed(&self) -> bool {
        self.handler.as_ref().is_none_or(CitationCheck::passed)
    }
}

/// Result of registering a fallback route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterRouteResult {
    /// The `AgentRegistered` candidate claim.
    pub candidate: Candidate,
    /// The merged-route view of `candidate` (`Cited` evidence, `Pending`
    /// gate).
    pub route: DiscoveredRoute,
    /// The validated raw route path from the request.
    pub path: String,
    /// The verified operation citation.
    pub operation_citation: Citation,
    /// The verified handler citation, if one was supplied.
    pub handler_citation: Option<Citation>,
}

impl RegisterRouteResult {
    /// Task id (`route:METHOD /path`) matching `app::build_route_task`.
    #[must_use]
    pub fn task_id(&self) -> String {
        format!("route:{} {}", self.candidate.key.method.as_str(), self.path)
    }
}

/// Error returned when a fallback route cannot be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterRouteError {
    /// The method spelling is not a recognised HTTP method.
    InvalidMethod {
        /// The rejected spelling.
        value: String,
    },
    /// The route path is empty, relative, or contains whitespace/control
    /// characters.
    InvalidPath {
        /// The rejected path.
        path: String,
    },
    /// A deterministic adapter already discovered the same canonical
    /// `(Method, Path)`; the fallback never overrides it.
    OverridesDeterministicRoute {
        /// HTTP method of the rejected route.
        method: Method,
        /// Raw path of the rejected route.
        path: String,
        /// Transport the deterministic adapter reported.
        existing_transport: Transport,
    },
    /// The agent already registered the same canonical `(Method, Path)`.
    DuplicateAgentRegisteredRoute {
        /// HTTP method of the duplicate route.
        method: Method,
        /// Raw path of the duplicate route.
        path: String,
    },
    /// The citation failed the deterministic citation gate.
    CitationFailed {
        /// Which citation failed.
        which: CitedElement,
        /// Exact core drop reason.
        drop_reason: DropReason,
        /// Concrete gate failure detail, when available.
        failure: Option<CitationFailure>,
    },
    /// Pre-verified citation results were produced for a different request
    /// (different task id, operation citation, or handler citation).
    VerificationMismatch {
        /// Field that disagreed (`"task_id"`, `"operation_citation"`, or
        /// `"handler_citation"`).
        field: &'static str,
        /// Value from the request being registered.
        expected: String,
        /// Value from the verification.
        actual: String,
    },
}

impl fmt::Display for RegisterRouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMethod { value } => write!(f, "invalid HTTP method {value:?}"),
            Self::InvalidPath { path } => write!(
                f,
                "invalid route path {path:?}: must start with '/' and contain no whitespace or \
                 control characters"
            ),
            Self::OverridesDeterministicRoute {
                method,
                path,
                existing_transport,
            } => write!(
                f,
                "route {} {} is already discovered deterministically by an adapter (transport \
                 {}) and cannot be overridden by register-route",
                method.as_str(),
                path,
                existing_transport.as_str()
            ),
            Self::DuplicateAgentRegisteredRoute { method, path } => write!(
                f,
                "route {} {} is already registered by the agent",
                method.as_str(),
                path
            ),
            Self::CitationFailed {
                which,
                drop_reason,
                failure,
            } => {
                write!(
                    f,
                    "{} citation failed ({})",
                    which.as_str(),
                    drop_reason.as_str()
                )?;
                if let Some(failure) = failure {
                    write!(f, ": {failure}")?;
                }
                Ok(())
            }
            Self::VerificationMismatch {
                field,
                expected,
                actual,
            } => write!(
                f,
                "route verification mismatch on {field}: request has {expected} but verification \
                 has {actual}"
            ),
        }
    }
}

impl std::error::Error for RegisterRouteError {}

/// Verify the operation and optional handler citations for `request`.
///
/// The operation citation is checked with the full rule-5 gate
/// ([`CitationReader::verify_element_citation`]) anchored on the declared
/// `METHOD /path` route. The optional handler citation carries handler source
/// context and is checked for rules 1–4 (repo confinement, range, span cap,
/// snippet match); structural anchoring stays on the operation citation.
#[must_use]
pub fn verify_route_citations(
    reader: &CitationReader,
    request: &RegisterRouteRequest,
    rules: &AnchorRules<'_>,
) -> RouteVerification {
    let task_id = request.task_id();
    let operation_request = ElementRequest::new(
        task_id.clone(),
        ElementKind::Operation,
        "/operation",
        SourceKind::LlmDraft,
        request.operation_citation.clone(),
        AnchorTarget::operation(request.method.as_str(), request.path.as_str()),
    );
    let operation = reader.verify_element_citation(&operation_request, rules);
    let handler = request.handler_citation.as_ref().map(|citation| {
        // Rules 1-4 only: a permissive anchor predicate reports `true` once
        // every earlier rule passes.
        reader.verify_citation(citation, &|_| true)
    });
    RouteVerification {
        task_id,
        operation_citation: request.operation_citation.clone(),
        handler_citation: request.handler_citation.clone(),
        operation,
        handler,
    }
}

/// Verify citations and register one fallback route.
///
/// Fails with a structured [`RegisterRouteError`] when the path/method is
/// invalid, the canonical `(Method, Path)` already exists in `existing`
/// (deterministic adapter or prior agent registration), or a citation fails
/// the deterministic gate.
pub fn register_route(
    reader: &CitationReader,
    request: &RegisterRouteRequest,
    existing: &[DiscoveredRoute],
    rules: &AnchorRules<'_>,
) -> Result<RegisterRouteResult, RegisterRouteError> {
    let key = validate_and_check_duplicates(request, existing)?;
    let verification = verify_route_citations(reader, request, rules);
    finish_registration(request, key, &verification)
}

/// Register one fallback route from pre-verified citation results.
///
/// Accepts a [`RouteVerification`] produced by [`verify_route_citations`] and
/// enforces the duplicate/override checks, the request-binding check (task id
/// and citations must match `request`), and the kept-citation checks.
pub fn register_verified_route(
    request: &RegisterRouteRequest,
    existing: &[DiscoveredRoute],
    verification: &RouteVerification,
) -> Result<RegisterRouteResult, RegisterRouteError> {
    let key = validate_and_check_duplicates(request, existing)?;
    finish_registration(request, key, verification)
}

fn validate_and_check_duplicates(
    request: &RegisterRouteRequest,
    existing: &[DiscoveredRoute],
) -> Result<RouteKey, RegisterRouteError> {
    validate_route_path(&request.path)?;
    let key = request.route_key();
    for route in existing {
        if route.key != key {
            continue;
        }
        return Err(match route.source {
            DiscoverySource::AdapterStatic => RegisterRouteError::OverridesDeterministicRoute {
                method: request.method,
                path: request.path.clone(),
                existing_transport: route.transport,
            },
            DiscoverySource::AgentRegistered => RegisterRouteError::DuplicateAgentRegisteredRoute {
                method: request.method,
                path: request.path.clone(),
            },
        });
    }
    Ok(key)
}

fn finish_registration(
    request: &RegisterRouteRequest,
    key: RouteKey,
    verification: &RouteVerification,
) -> Result<RegisterRouteResult, RegisterRouteError> {
    verify_matches_request(request, verification)?;
    ensure_kept(verification.operation(), CitedElement::Operation)?;
    if let Some(handler) = verification.handler()
        && !handler.passed()
    {
        return Err(RegisterRouteError::CitationFailed {
            which: CitedElement::Handler,
            drop_reason: handler.drop_reason().unwrap_or(DropReason::AnchorMismatch),
            failure: handler.failure.clone(),
        });
    }
    let candidate = Candidate {
        key,
        source: DiscoverySource::AgentRegistered,
        transport: request.transport,
    };
    let route = candidate.to_route();
    Ok(RegisterRouteResult {
        candidate,
        route,
        path: request.path.clone(),
        operation_citation: request.operation_citation.clone(),
        handler_citation: request.handler_citation.clone(),
    })
}

/// Ensure a pre-verified result was produced for this exact request: task id
/// (method + path) and citations must match.
fn verify_matches_request(
    request: &RegisterRouteRequest,
    verification: &RouteVerification,
) -> Result<(), RegisterRouteError> {
    let expected_task_id = request.task_id();
    if verification.task_id != expected_task_id {
        return Err(RegisterRouteError::VerificationMismatch {
            field: "task_id",
            expected: expected_task_id,
            actual: verification.task_id.clone(),
        });
    }
    if verification.operation_citation != request.operation_citation {
        return Err(RegisterRouteError::VerificationMismatch {
            field: "operation_citation",
            expected: format!("{:?}", request.operation_citation),
            actual: format!("{:?}", verification.operation_citation),
        });
    }
    if verification.handler_citation != request.handler_citation {
        return Err(RegisterRouteError::VerificationMismatch {
            field: "handler_citation",
            expected: format!("{:?}", request.handler_citation),
            actual: format!("{:?}", verification.handler_citation),
        });
    }
    Ok(())
}

fn ensure_kept(result: &ElementResult, which: CitedElement) -> Result<(), RegisterRouteError> {
    match result {
        ElementResult::Kept(_) => Ok(()),
        ElementResult::Dropped(dropped) => Err(RegisterRouteError::CitationFailed {
            which,
            drop_reason: dropped.drop_reason,
            failure: dropped.check.failure.clone(),
        }),
    }
}

#[cfg(test)]
mod tests;
