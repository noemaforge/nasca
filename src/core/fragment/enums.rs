use crate::core::citation::SourceKind;
use crate::core::discovery::{DiscoverySource, Method, Transport};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A contract validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FragmentError {
    /// A required string field was empty or whitespace-only.
    MissingField {
        /// Field name or JSON-pointer-style location.
        field: String,
    },
    /// The `task_id` prefix does not match the fragment kind.
    KindTaskIdMismatch {
        /// Fragment kind declared by the variant.
        kind: FragmentKind,
        /// Submitted task id.
        task_id: String,
    },
    /// The fragment's `task_id` does not match the task it was submitted for.
    TaskIdMismatch {
        /// Task id the caller expected.
        expected: String,
        /// Task id inside the fragment.
        actual: String,
    },
    /// A citation is missing required content or has an invalid line range.
    InvalidCitation {
        /// Location of the offending citation.
        pointer: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A `schema_type` spelling is not one of the blueprint JSON types.
    InvalidSchemaType {
        /// The rejected spelling.
        value: String,
    },
    /// Inline nested fields were attached to a non-object schema.
    InvalidNestedFields {
        /// Location of the offending property.
        pointer: String,
    },
    /// Array `items` were attached to a non-array schema.
    InvalidArrayItems {
        /// Location of the offending property.
        pointer: String,
    },
    /// A `schema_ref` property carried a sibling the emitter would drop.
    InvalidSchemaRefSibling {
        /// Location of the offending property.
        pointer: String,
        /// Rejected sibling field (`format`, `nullable`, or `description`).
        field: String,
    },
    /// An allowed value or a bound does not fit its schema.
    InvalidConstraint {
        /// Location of the constraint.
        pointer: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A fragment kind spelling is not recognised.
    InvalidKind {
        /// The rejected spelling.
        value: String,
    },
    /// A `source_kind` spelling is not recognised.
    InvalidSourceKind {
        /// The rejected spelling.
        value: String,
    },
    /// A `discovery_source` spelling is not recognised.
    InvalidDiscoverySource {
        /// The rejected spelling.
        value: String,
    },
    /// A `transport` spelling is not recognised.
    InvalidTransport {
        /// The rejected spelling.
        value: String,
    },
    /// A `ParameterLocation` (`in`) spelling is not recognised.
    InvalidParameterLocation {
        /// The rejected spelling.
        value: String,
    },
    /// A security `scheme` spelling is not in the supported vocabulary.
    InvalidSecurityScheme {
        /// The rejected spelling.
        value: String,
    },
    /// An `api_key` location (`in`) spelling is not recognised.
    InvalidApiKeyLocation {
        /// The rejected spelling.
        value: String,
    },
    /// A security requirement combined incompatible or forbidden fields.
    InvalidSecurityField {
        /// Location of the offending security requirement.
        pointer: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A route listed the same security scheme name more than once.
    DuplicateSecurityScheme {
        /// Duplicated scheme name.
        name: String,
    },
    /// An HTTP method spelling is not recognised.
    InvalidMethod {
        /// The rejected spelling.
        value: String,
    },
    /// A route path is empty, relative, or contains whitespace/control bytes.
    InvalidPath {
        /// The rejected path.
        path: String,
    },
    /// A request body has neither a `schema_ref` nor inline fields.
    MissingRequestBodySchema {
        /// Location of the request body.
        pointer: String,
    },
    /// A request body or response declared both a `schema_ref` and inline
    /// `properties`; the contract allows exactly one of the two.
    ConflictingBodySchema {
        /// Location of the offending request body or response.
        pointer: String,
    },
    /// A route fragment declared no responses.
    EmptyResponses,
    /// A response status key is not `default`, a 3-digit code, or an `NXX`
    /// range.
    InvalidStatus {
        /// The rejected status key.
        status: String,
    },
    /// An SSE stream contract (`ResponseDraft.sse`) failed validation.
    InvalidSseContract {
        /// Location of the offending SSE contract element.
        pointer: String,
        /// Human-readable reason.
        reason: String,
    },
}

impl fmt::Display for FragmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingField { field } => write!(f, "missing required field {field:?}"),
            Self::KindTaskIdMismatch { kind, task_id } => write!(
                f,
                "task_id {task_id:?} does not match fragment kind {:?}",
                kind.as_str()
            ),
            Self::TaskIdMismatch { expected, actual } => {
                write!(
                    f,
                    "fragment task_id {actual:?} does not match task {expected:?}"
                )
            }
            Self::InvalidCitation { pointer, reason } => {
                write!(f, "invalid citation at {pointer}: {reason}")
            }
            Self::InvalidSchemaType { value } => {
                write!(f, "invalid schema_type {value:?}")
            }
            Self::InvalidNestedFields { pointer } => {
                write!(f, "nested properties on non-object schema at {pointer}")
            }
            Self::InvalidArrayItems { pointer } => {
                write!(f, "array items on non-array schema at {pointer}")
            }
            Self::InvalidSchemaRefSibling { pointer, field } => {
                write!(f, "schema_ref cannot be combined with {field} at {pointer}")
            }
            Self::InvalidConstraint { pointer, reason } => write!(f, "{pointer}: {reason}"),
            Self::InvalidKind { value } => write!(f, "invalid fragment kind {value:?}"),
            Self::InvalidSourceKind { value } => write!(f, "invalid source_kind {value:?}"),
            Self::InvalidDiscoverySource { value } => {
                write!(f, "invalid discovery_source {value:?}")
            }
            Self::InvalidTransport { value } => write!(f, "invalid transport {value:?}"),
            Self::InvalidParameterLocation { value } => {
                write!(f, "invalid parameter location {value:?}")
            }
            Self::InvalidSecurityScheme { value } => {
                write!(f, "invalid security scheme {value:?}")
            }
            Self::InvalidApiKeyLocation { value } => {
                write!(f, "invalid api_key location {value:?}")
            }
            Self::InvalidSecurityField { pointer, reason } => {
                write!(f, "invalid security field at {pointer}: {reason}")
            }
            Self::DuplicateSecurityScheme { name } => {
                write!(f, "duplicate security scheme {name:?}")
            }
            Self::InvalidMethod { value } => write!(f, "invalid HTTP method {value:?}"),
            Self::InvalidPath { path } => write!(f, "invalid route path {path:?}"),
            Self::MissingRequestBodySchema { pointer } => {
                write!(
                    f,
                    "request body at {pointer} has neither schema_ref nor inline fields"
                )
            }
            Self::ConflictingBodySchema { pointer } => {
                write!(
                    f,
                    "body at {pointer} declares both schema_ref and inline properties; use exactly one"
                )
            }
            Self::EmptyResponses => f.write_str("route fragment has no responses"),
            Self::InvalidStatus { status } => write!(f, "invalid response status {status:?}"),
            Self::InvalidSseContract { pointer, reason } => {
                write!(f, "invalid SSE contract at {pointer}: {reason}")
            }
        }
    }
}

impl std::error::Error for FragmentError {}

/// The two `DraftFragment` variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FragmentKind {
    /// Phase 1.5 shared component schema.
    Schema,
    /// Phase 2 per-operation route fragment.
    Route,
}

impl FragmentKind {
    /// JSON/database spelling of the kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Schema => "schema",
            Self::Route => "route",
        }
    }

    /// Required `task_id` prefix for this kind.
    #[must_use]
    pub const fn task_id_prefix(self) -> &'static str {
        match self {
            Self::Schema => "schema:",
            Self::Route => "route:",
        }
    }

    /// Parse a kind spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "schema" => Ok(Self::Schema),
            "route" => Ok(Self::Route),
            other => Err(FragmentError::InvalidKind {
                value: other.to_owned(),
            }),
        }
    }
}

impl SourceKind {
    /// Stable JSON spelling for the source kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LlmDraft => "llm_draft",
            Self::DeterministicStatic => "deterministic_static",
        }
    }

    /// Parse a `source_kind` spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "llm_draft" => Ok(Self::LlmDraft),
            "deterministic_static" => Ok(Self::DeterministicStatic),
            other => Err(FragmentError::InvalidSourceKind {
                value: other.to_owned(),
            }),
        }
    }
}

impl Serialize for SourceKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SourceKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

impl DiscoverySource {
    /// Stable JSON spelling for the discovery source.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AdapterStatic => "adapter_static",
            Self::AgentRegistered => "agent_registered",
        }
    }

    /// Parse a `discovery_source` spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "adapter_static" => Ok(Self::AdapterStatic),
            "agent_registered" => Ok(Self::AgentRegistered),
            other => Err(FragmentError::InvalidDiscoverySource {
                value: other.to_owned(),
            }),
        }
    }
}

impl Serialize for DiscoverySource {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DiscoverySource {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

impl Transport {
    /// Stable JSON spelling for the transport.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Sse => "sse",
            Self::Websocket => "websocket",
            Self::StaticFallback => "static_fallback",
        }
    }

    /// Parse a `transport` spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "http" => Ok(Self::Http),
            "sse" => Ok(Self::Sse),
            "websocket" => Ok(Self::Websocket),
            "static_fallback" => Ok(Self::StaticFallback),
            other => Err(FragmentError::InvalidTransport {
                value: other.to_owned(),
            }),
        }
    }
}

impl Serialize for Transport {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Transport {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

impl Method {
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
        }
    }

    /// Parse an HTTP method spelling (case-insensitive).
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        if value.eq_ignore_ascii_case("GET") {
            Ok(Self::Get)
        } else if value.eq_ignore_ascii_case("POST") {
            Ok(Self::Post)
        } else if value.eq_ignore_ascii_case("PUT") {
            Ok(Self::Put)
        } else if value.eq_ignore_ascii_case("PATCH") {
            Ok(Self::Patch)
        } else if value.eq_ignore_ascii_case("DELETE") {
            Ok(Self::Delete)
        } else if value.eq_ignore_ascii_case("HEAD") {
            Ok(Self::Head)
        } else if value.eq_ignore_ascii_case("OPTIONS") {
            Ok(Self::Options)
        } else {
            Err(FragmentError::InvalidMethod {
                value: value.to_owned(),
            })
        }
    }
}

impl Serialize for Method {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Method {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}
