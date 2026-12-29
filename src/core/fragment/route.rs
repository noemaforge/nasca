use crate::core::citation::SourceKind;
use crate::core::discovery::{Method, Transport};
use crate::core::evidence::Evidence;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use super::enums::{FragmentError, FragmentKind};
use super::schema::{
    ParameterDraft, PropertyDraft, RequestBodyDraft, ResponseDraft, SchemaFragment, SecurityDraft,
};
use super::types::Citation;

/// Variant B: one Phase 2 operation fragment referencing schemas via `$ref`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteFragment {
    /// Owning task id, e.g. `route:POST /api/runs`.
    pub task_id: String,
    /// HTTP method.
    pub method: Method,
    /// Optional OpenAPI `operationId`; structural when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// Canonical route path.
    pub path: String,
    /// How the route is served.
    pub transport: Transport,
    /// Citation for the router declaration.
    pub operation_citation: Citation,
    /// Citation for the handler declaration.
    pub handler_citation: Citation,
    /// Optional inferred operation summary, permitted only under a verified
    /// parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Optional inferred operation description, permitted only under a
    /// verified parent.
    ///
    /// Descriptions are free text and carry **no citation** (blueprint §5
    /// rule 5): the citation gate admits them only as `Evidence::Inferred`
    /// when the parent operation verified, and drops them otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional security requirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityDraft>,
    /// Optional OR security alternatives (emitted as OpenAPI
    /// `security: [{s0: []}, {s1: []}, ...]`). Combined with [`Self::security`]
    /// when both are set; each entry is gated independently.
    #[serde(default, alias = "security_any", skip_serializing_if = "Vec::is_empty")]
    pub security_alternatives: Vec<SecurityDraft>,
    /// Operation parameters.
    #[serde(default)]
    pub parameters: Vec<ParameterDraft>,
    /// Optional request body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body: Option<RequestBodyDraft>,
    /// Responses keyed by status code (`"200"`, `"201"`, `"default"`, ...).
    pub responses: BTreeMap<String, ResponseDraft>,
}

impl RouteFragment {
    /// Validate this route fragment's kind/task_id consistency, required
    /// fields, citations, parameters, request body, and responses.
    pub fn validate(&self) -> Result<(), FragmentError> {
        validate_kind_task_id(FragmentKind::Route, &self.task_id)?;
        validate_path(&self.path)?;
        let expected = self.expected_task_id();
        if self.task_id != expected {
            return Err(FragmentError::TaskIdMismatch {
                expected,
                actual: self.task_id.clone(),
            });
        }
        self.operation_citation.validate_at("operation_citation")?;
        self.handler_citation.validate_at("handler_citation")?;
        if let Some(operation_id) = &self.operation_id {
            require_nonempty("operation_id", operation_id)?;
        }
        if let Some(description) = &self.description {
            require_nonempty("description", description)?;
        }
        if let Some(security) = &self.security {
            security.validate_at("security")?;
        }
        for (index, security) in self.security_alternatives.iter().enumerate() {
            security.validate_at(&format!("security_alternatives[{index}]"))?;
        }
        let mut seen_schemes = BTreeSet::new();
        for security in self.all_security() {
            if !seen_schemes.insert(security.name.as_str()) {
                return Err(FragmentError::DuplicateSecurityScheme {
                    name: security.name.clone(),
                });
            }
        }
        for (index, parameter) in self.parameters.iter().enumerate() {
            parameter.validate_at(&format!("parameters[{index}]"))?;
        }
        if let Some(request_body) = &self.request_body {
            request_body.validate_at("request_body")?;
        }
        if self.responses.is_empty() {
            return Err(FragmentError::EmptyResponses);
        }
        for (status, response) in &self.responses {
            if !is_valid_status_key(status) {
                return Err(FragmentError::InvalidStatus {
                    status: status.clone(),
                });
            }
            response.validate_at(&format!("responses.{status}"))?;
        }
        Ok(())
    }

    /// All security requirement alternatives on this route in declared order
    /// (`security` first when present, followed by `security_alternatives`).
    #[must_use]
    pub fn all_security(&self) -> Vec<&SecurityDraft> {
        self.security
            .iter()
            .chain(self.security_alternatives.iter())
            .collect()
    }

    /// The canonical target key for this route.
    #[must_use]
    pub fn target_key(&self) -> String {
        format!("{} {}", self.method.as_str(), self.path)
    }

    /// The canonical task id for this route.
    #[must_use]
    pub fn expected_task_id(&self) -> String {
        format!("route:{}", self.target_key())
    }
}

/// A submitted draft fragment: either a shared schema or a route operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(
    clippy::large_enum_variant,
    reason = "a schema draft of 250 bytes is small, and few exist at a time"
)]
pub enum DraftFragment {
    /// Phase 1.5 shared `components/schemas` fragment.
    Schema(SchemaFragment),
    /// Phase 2 per-operation route fragment.
    ///
    /// Boxed because a route fragment is much larger than a schema fragment.
    Route(Box<RouteFragment>),
}

impl DraftFragment {
    /// Which variant this fragment is.
    #[must_use]
    pub const fn kind(&self) -> FragmentKind {
        match self {
            Self::Schema(_) => FragmentKind::Schema,
            Self::Route(_) => FragmentKind::Route,
        }
    }

    /// The task id this fragment claims to answer.
    #[must_use]
    pub fn task_id(&self) -> &str {
        match self {
            Self::Schema(schema) => &schema.task_id,
            Self::Route(route) => &route.task_id,
        }
    }

    /// The canonical target key for this fragment: the schema name for a
    /// schema fragment, or `METHOD /path` for a route fragment.
    #[must_use]
    pub fn target_key(&self) -> String {
        match self {
            Self::Schema(schema) => schema.name.clone(),
            Self::Route(route) => route.target_key(),
        }
    }

    /// Validate kind/task_id consistency, required fields, citations, and
    /// schema types.
    pub fn validate(&self) -> Result<(), FragmentError> {
        match self {
            Self::Schema(schema) => schema.validate(),
            Self::Route(route) => route.validate(),
        }
    }

    /// Validate the fragment and require it to answer `expected_task_id`.
    pub fn validate_for_task(&self, expected_task_id: &str) -> Result<(), FragmentError> {
        self.validate()?;
        if self.task_id() != expected_task_id {
            return Err(FragmentError::TaskIdMismatch {
                expected: expected_task_id.to_owned(),
                actual: self.task_id().to_owned(),
            });
        }
        Ok(())
    }
}

/// Whether an inferred description is allowed under a parent element: only
/// when the parent passed verification (blueprint §5 rule 5).
#[must_use]
pub const fn description_allowed(parent_verified: bool) -> bool {
    parent_verified
}

/// Evidence grade for an inferred description annotation: `Inferred` only
/// when its parent element passed verification, otherwise `None` (drop it).
#[must_use]
pub const fn description_evidence(parent_verified: bool) -> Option<Evidence> {
    if parent_verified {
        Some(Evidence::Inferred)
    } else {
        None
    }
}

/// Inline object fields are never adapter-derived static facts: they are
/// always verified through the citation gate as an LLM draft (`cited`).
#[must_use]
pub const fn inline_field_source_kind() -> SourceKind {
    SourceKind::LlmDraft
}

/// Serde helper: omit a boolean field when it is `false`.
pub(super) fn is_false(value: &bool) -> bool {
    !*value
}

pub(super) fn require_nonempty(field: &str, value: &str) -> Result<(), FragmentError> {
    if value.trim().is_empty() {
        Err(FragmentError::MissingField {
            field: field.to_owned(),
        })
    } else {
        Ok(())
    }
}

pub(super) fn validate_kind_task_id(
    kind: FragmentKind,
    task_id: &str,
) -> Result<(), FragmentError> {
    let prefix = kind.task_id_prefix();
    if !task_id.starts_with(prefix) || task_id.len() == prefix.len() {
        return Err(FragmentError::KindTaskIdMismatch {
            kind,
            task_id: task_id.to_owned(),
        });
    }
    Ok(())
}

/// Whether `path` is a valid raw route path: non-empty, starting with `/`,
/// and containing no whitespace or control characters.
///
/// This is the single shared route-path rule used by `RouteFragment`
/// validation, adapter-emitted path checks (`adapters`), `register-route`
/// (`adapters::fallback`), `AnchorTarget::parse_for_kind`
/// (`io::citation_reader`), and route task construction
/// (`app::build_route_task`).
#[must_use]
pub fn is_valid_route_path(path: &str) -> bool {
    !path.is_empty()
        && path.starts_with('/')
        && !path.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

pub(super) fn validate_path(path: &str) -> Result<(), FragmentError> {
    if is_valid_route_path(path) {
        Ok(())
    } else {
        Err(FragmentError::InvalidPath {
            path: path.to_owned(),
        })
    }
}

pub(super) fn validate_property_map(
    properties: &BTreeMap<String, PropertyDraft>,
    pointer: &str,
) -> Result<(), FragmentError> {
    for (name, property) in properties {
        if name.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: format!("{pointer} property name"),
            });
        }
        property.validate_at(&format!("{pointer}.{name}"))?;
    }
    Ok(())
}

/// The entries of a list response have no name, and a citation shows a
/// constraint only together with the name of what it is on.
pub(super) fn validate_unnamed_items(
    items: &PropertyDraft,
    pointer: &str,
) -> Result<(), FragmentError> {
    if !items.constraints.is_empty() || items.pattern.is_some() {
        return Err(FragmentError::InvalidConstraint {
            pointer: pointer.to_owned(),
            reason: "is on the entries of a list body, which have no name to cite; \
                     put it on a shared schema and set schema_ref"
                .to_owned(),
        });
    }
    match &items.items {
        Some(nested) => validate_unnamed_items(nested, &format!("{pointer}.items")),
        None => Ok(()),
    }
}

pub(super) fn is_valid_status_key(status: &str) -> bool {
    if status == "default" {
        return true;
    }
    let bytes = status.as_bytes();
    if bytes.len() != 3 {
        return false;
    }
    if bytes.iter().all(u8::is_ascii_digit) {
        return status
            .parse::<u16>()
            .is_ok_and(|code| (100..=599).contains(&code));
    }
    (b'1'..=b'5').contains(&bytes[0]) && bytes[1] == b'X' && bytes[2] == b'X'
}
