//! Typed `DraftFragment` JSON contract (blueprint §5).
//!
//! Models never submit raw OpenAPI YAML. They submit one of two typed
//! `DraftFragment` variants — `schema` (Phase 1.5 shared component schemas)
//! or `route` (Phase 2 per-operation fragments referencing schemas by
//! `schema_ref`) — and every structural element carries its own citation.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access. It
//! defines the contract shape, serde mapping for the core enums, and
//! contract-level validation. The deterministic citation gate itself lives in
//! [`crate::core::citation`] and [`crate::io::citation_reader`].
//!
//! # JSON mapping
//!
//! - `source_kind`: `"llm_draft" | "deterministic_static"` maps to
//!   [`SourceKind`].
//! - `method`: `"GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" |
//!   "OPTIONS"` maps to [`Method`] (case-insensitive on input, uppercase on
//!   output).
//! - `transport`: `"http" | "sse" | "websocket" | "static_fallback"` maps to
//!   [`Transport`].
//! - `schema_type`: `"string" | "integer" | "number" | "boolean" | "array" |
//!   "object" | "null"` maps to [`SchemaType`].
//!
//! Inline object fields on a schema property, request body, or response use
//! the same [`PropertyDraft`] shape as top-level schema properties, and each
//! property carries its own citation. Inline fields are always verified as
//! `LlmDraft` (`cited`), never trusted as adapter-derived `static`.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub use crate::core::citation::SourceKind;
use crate::core::discovery::{DiscoverySource, Method, Transport};
use crate::core::evidence::Evidence;
use crate::core::probe::PrimType;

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

/// A `file:line` citation with its self-contained source snippet.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Citation {
    /// Repo-relative file path exactly as cited.
    pub file: String,
    /// First cited line, 1-based.
    pub start_line: u32,
    /// Last cited line, 1-based, inclusive.
    pub end_line: u32,
    /// Exact source text at `[start_line..=end_line]`.
    pub snippet: String,
}

impl Citation {
    /// Validate citation presence and basic line-range sanity.
    pub fn validate(&self) -> Result<(), FragmentError> {
        self.validate_at("citation")
    }

    /// Validate citation presence and basic line-range sanity at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        if self.file.trim().is_empty() {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "file must not be empty".to_owned(),
            });
        }
        if self.snippet.is_empty() {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "snippet must not be empty".to_owned(),
            });
        }
        if self.start_line == 0 {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "start_line must be >= 1".to_owned(),
            });
        }
        if self.end_line < self.start_line {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "end_line must be >= start_line".to_owned(),
            });
        }
        Ok(())
    }
}

/// JSON Schema / OpenAPI 3.1 scalar and container types accepted by the
/// contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaType {
    /// JSON string.
    String,
    /// JSON integer.
    Integer,
    /// JSON number (integer or floating point).
    Number,
    /// JSON boolean.
    Boolean,
    /// JSON array.
    Array,
    /// JSON object.
    Object,
    /// JSON null.
    Null,
}

impl SchemaType {
    /// Stable JSON spelling of the schema type.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Array => "array",
            Self::Object => "object",
            Self::Null => "null",
        }
    }

    /// Parse a `schema_type` spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "string" => Ok(Self::String),
            "integer" => Ok(Self::Integer),
            "number" => Ok(Self::Number),
            "boolean" => Ok(Self::Boolean),
            "array" => Ok(Self::Array),
            "object" => Ok(Self::Object),
            "null" => Ok(Self::Null),
            other => Err(FragmentError::InvalidSchemaType {
                value: other.to_owned(),
            }),
        }
    }

    /// Map to the probe model's primitive type tag.
    #[must_use]
    pub const fn to_prim_type(self) -> PrimType {
        match self {
            Self::String => PrimType::String,
            Self::Integer => PrimType::Int,
            Self::Number => PrimType::Number,
            Self::Boolean => PrimType::Bool,
            Self::Array => PrimType::Array,
            Self::Object => PrimType::Object,
            Self::Null => PrimType::Null,
        }
    }

    /// Map from the probe model's primitive type tag.
    #[must_use]
    pub const fn from_prim_type(prim: PrimType) -> Self {
        match prim {
            PrimType::String => Self::String,
            PrimType::Int => Self::Integer,
            PrimType::Number => Self::Number,
            PrimType::Bool => Self::Boolean,
            PrimType::Array => Self::Array,
            PrimType::Object => Self::Object,
            PrimType::Null => Self::Null,
        }
    }
}

/// An allowed value of a schema: a string or a number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnumValue {
    /// A string.
    Text(String),
    /// A number.
    Number(serde_json::Number),
}

impl EnumValue {
    /// Whether a schema of this type can have the value.
    #[must_use]
    pub fn fits(&self, schema_type: SchemaType) -> bool {
        match self {
            Self::Text(_) => schema_type == SchemaType::String,
            Self::Number(value) => match schema_type {
                SchemaType::Integer => is_integer(value),
                SchemaType::Number => true,
                _ => false,
            },
        }
    }

    /// The value as JSON.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Text(value) => serde_json::Value::String(value.clone()),
            Self::Number(value) => serde_json::Value::Number(value.clone()),
        }
    }

    /// Whether two values are equal as JSON Schema compares them: `1` is `1.0`.
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(left), Self::Text(right)) => left == right,
            (Self::Number(left), Self::Number(right)) => {
                left == right
                    || (left.is_f64() || right.is_f64()) && left.as_f64() == right.as_f64()
            }
            _ => false,
        }
    }
}

impl fmt::Display for EnumValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.to_json().fmt(f)
    }
}

fn is_integer(value: &serde_json::Number) -> bool {
    value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|value| value.fract() == 0.0)
}

/// A value with the citation of the code that shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cited<T> {
    /// The value.
    pub value: T,
    /// Where the code shows it.
    pub citation: Citation,
}

/// The bounds of a schema, in the order in which they are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bound {
    /// `minimum`
    Minimum,
    /// `maximum`
    Maximum,
    /// `exclusiveMinimum`
    ExclusiveMinimum,
    /// `exclusiveMaximum`
    ExclusiveMaximum,
    /// `minLength`
    MinLength,
    /// `maxLength`
    MaxLength,
    /// `minItems`
    MinItems,
    /// `maxItems`
    MaxItems,
}

impl Bound {
    /// Every bound.
    pub const ALL: [Self; 8] = [
        Self::Minimum,
        Self::Maximum,
        Self::ExclusiveMinimum,
        Self::ExclusiveMaximum,
        Self::MinLength,
        Self::MaxLength,
        Self::MinItems,
        Self::MaxItems,
    ];

    /// The JSON Schema keyword.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Minimum => "minimum",
            Self::Maximum => "maximum",
            Self::ExclusiveMinimum => "exclusiveMinimum",
            Self::ExclusiveMaximum => "exclusiveMaximum",
            Self::MinLength => "minLength",
            Self::MaxLength => "maxLength",
            Self::MinItems => "minItems",
            Self::MaxItems => "maxItems",
        }
    }

    /// Whether a schema of this type can have the bound.
    #[must_use]
    pub const fn fits(self, schema_type: SchemaType) -> bool {
        match self {
            Self::Minimum | Self::Maximum | Self::ExclusiveMinimum | Self::ExclusiveMaximum => {
                matches!(schema_type, SchemaType::Integer | SchemaType::Number)
            }
            Self::MinLength | Self::MaxLength => matches!(schema_type, SchemaType::String),
            Self::MinItems | Self::MaxItems => matches!(schema_type, SchemaType::Array),
        }
    }

    /// Whether the bound counts characters or items.
    const fn counts(self) -> bool {
        !matches!(
            self,
            Self::Minimum | Self::Maximum | Self::ExclusiveMinimum | Self::ExclusiveMaximum
        )
    }
}

/// What the citation of one constraint has to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Constraint {
    /// An allowed value.
    Value(EnumValue),
    /// The regular expression.
    Pattern(String),
    /// A bound.
    Bound(Bound, serde_json::Number),
}

/// The allowed values and the bounds of a schema, each with its own citation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Constraints {
    /// The allowed values (`enum`). They are kept as a whole or not at all.
    #[serde(default, rename = "enum", skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Cited<EnumValue>>,
    /// `minimum`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<Box<Cited<serde_json::Number>>>,
    /// `maximum`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<Box<Cited<serde_json::Number>>>,
    /// `exclusiveMinimum`
    #[serde(
        default,
        alias = "exclusiveMinimum",
        skip_serializing_if = "Option::is_none"
    )]
    pub exclusive_minimum: Option<Box<Cited<serde_json::Number>>>,
    /// `exclusiveMaximum`
    #[serde(
        default,
        alias = "exclusiveMaximum",
        skip_serializing_if = "Option::is_none"
    )]
    pub exclusive_maximum: Option<Box<Cited<serde_json::Number>>>,
    /// `minLength`
    #[serde(default, alias = "minLength", skip_serializing_if = "Option::is_none")]
    pub min_length: Option<Box<Cited<serde_json::Number>>>,
    /// `maxLength`
    #[serde(default, alias = "maxLength", skip_serializing_if = "Option::is_none")]
    pub max_length: Option<Box<Cited<serde_json::Number>>>,
    /// `minItems`
    #[serde(default, alias = "minItems", skip_serializing_if = "Option::is_none")]
    pub min_items: Option<Box<Cited<serde_json::Number>>>,
    /// `maxItems`
    #[serde(default, alias = "maxItems", skip_serializing_if = "Option::is_none")]
    pub max_items: Option<Box<Cited<serde_json::Number>>>,
}

impl Constraints {
    /// Whether nothing is constrained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.bounds().next().is_none()
    }

    /// One bound.
    #[must_use]
    pub fn bound(&self, bound: Bound) -> Option<&Cited<serde_json::Number>> {
        match bound {
            Bound::Minimum => self.minimum.as_deref(),
            Bound::Maximum => self.maximum.as_deref(),
            Bound::ExclusiveMinimum => self.exclusive_minimum.as_deref(),
            Bound::ExclusiveMaximum => self.exclusive_maximum.as_deref(),
            Bound::MinLength => self.min_length.as_deref(),
            Bound::MaxLength => self.max_length.as_deref(),
            Bound::MinItems => self.min_items.as_deref(),
            Bound::MaxItems => self.max_items.as_deref(),
        }
    }

    /// The place of one bound.
    pub const fn bound_mut(&mut self, bound: Bound) -> &mut Option<Box<Cited<serde_json::Number>>> {
        match bound {
            Bound::Minimum => &mut self.minimum,
            Bound::Maximum => &mut self.maximum,
            Bound::ExclusiveMinimum => &mut self.exclusive_minimum,
            Bound::ExclusiveMaximum => &mut self.exclusive_maximum,
            Bound::MinLength => &mut self.min_length,
            Bound::MaxLength => &mut self.max_length,
            Bound::MinItems => &mut self.min_items,
            Bound::MaxItems => &mut self.max_items,
        }
    }

    /// The bounds that are set.
    pub fn bounds(&self) -> impl Iterator<Item = (Bound, &Cited<serde_json::Number>)> {
        Bound::ALL
            .into_iter()
            .filter_map(|bound| Some((bound, self.bound(bound)?)))
    }

    /// Validate the constraints of a schema of this type at `pointer`.
    pub fn validate_at(&self, pointer: &str, schema_type: SchemaType) -> Result<(), FragmentError> {
        let invalid = |field: &str, reason: String| {
            Err(FragmentError::InvalidConstraint {
                pointer: format!("{pointer}.{field}"),
                reason,
            })
        };
        for (index, value) in self.values.iter().enumerate() {
            let field = format!("enum[{index}]");
            value
                .citation
                .validate_at(&format!("{pointer}.{field}.citation"))?;
            if !value.value.fits(schema_type) {
                return invalid(
                    &field,
                    format!("{} is no {}", value.value, schema_type.as_str()),
                );
            }
            if self.values[..index]
                .iter()
                .any(|other| other.value.same(&value.value))
            {
                return invalid(&field, format!("{} is listed twice", value.value));
            }
        }
        for (bound, value) in self.bounds() {
            let keyword = bound.keyword();
            value
                .citation
                .validate_at(&format!("{pointer}.{keyword}.citation"))?;
            if !bound.fits(schema_type) {
                return invalid(
                    keyword,
                    format!("does not apply to type {}", schema_type.as_str()),
                );
            }
            if bound.counts() && !value.value.is_u64() {
                return invalid(keyword, "must be a whole number of 0 or more".to_owned());
            }
        }
        for (low, high) in [
            (Bound::Minimum, Bound::Maximum),
            (Bound::MinLength, Bound::MaxLength),
            (Bound::MinItems, Bound::MaxItems),
        ] {
            if let (Some(low_value), Some(high_value)) = (self.bound(low), self.bound(high))
                && low_value.value.as_f64() > high_value.value.as_f64()
            {
                return invalid(low.keyword(), format!("is above {}", high.keyword()));
            }
        }
        Ok(())
    }
}

/// One schema property, inline object field, or response header.
///
/// `properties` holds inline nested object fields; `items` holds the inline
/// element schema for an array. Every field carries its own citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyDraft {
    /// JSON Schema type of this field.
    ///
    /// This field is required in the draft contract even when `schema_ref` is
    /// set; the emitter emits only `$ref` and ignores `schema_type` in that
    /// case. `format`, `nullable`, and `description` are rejected with
    /// `schema_ref` instead of being silently dropped.
    pub schema_type: SchemaType,
    /// Optional JSON Schema `format` spelling (for example `uuid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Optional shared-schema reference target; mutually exclusive with inline
    /// nested fields/items and with `format`/`nullable`/`description`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_ref: Option<String>,
    /// Whether the parent schema requires this field.
    #[serde(default)]
    pub required: bool,
    /// Whether the value may also be JSON `null` (JSON Schema 2020-12
    /// `type: ["<type>", "null"]`). The drafter sets it; the report-only
    /// `nullability-mismatch` semantic check compares it with the adapter
    /// metadata recorded for the source declaration (`Option<T>`,
    /// `Optional[...]`, `T | null`). Omitted from JSON when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub nullable: bool,
    /// The allowed values and the bounds.
    #[serde(flatten)]
    pub constraints: Constraints,
    /// The regular expression that the value matches, with its own citation.
    /// The citation has to show the whole expression as one literal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<Box<Cited<String>>>,
    /// Citation for this field's declaration.
    pub citation: Citation,
    /// Optional inferred description, permitted only under a verified parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Inline nested object fields (object schemas only).
    #[serde(default, alias = "fields", skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, PropertyDraft>,
    /// Inline array item schema (array schemas only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<PropertyDraft>>,
}

impl PropertyDraft {
    /// Validate this property's citation and nested fields.
    pub fn validate(&self) -> Result<(), FragmentError> {
        self.validate_at("property")
    }

    /// Validate this property at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        self.citation.validate_at(&format!("{pointer}.citation"))?;
        if let Some(format) = &self.format {
            require_nonempty(&format!("{pointer}.format"), format)?;
        }
        if let Some(schema_ref) = &self.schema_ref {
            require_nonempty(&format!("{pointer}.schema_ref"), schema_ref)?;
            if self.format.is_some() {
                return Err(FragmentError::InvalidSchemaRefSibling {
                    pointer: pointer.to_owned(),
                    field: "format".to_owned(),
                });
            }
            if self.nullable {
                return Err(FragmentError::InvalidSchemaRefSibling {
                    pointer: pointer.to_owned(),
                    field: "nullable".to_owned(),
                });
            }
            if self.description.is_some() {
                return Err(FragmentError::InvalidSchemaRefSibling {
                    pointer: pointer.to_owned(),
                    field: "description".to_owned(),
                });
            }
            if !self.constraints.is_empty() || self.pattern.is_some() {
                return Err(FragmentError::InvalidSchemaRefSibling {
                    pointer: pointer.to_owned(),
                    field: "enum, pattern or a bound".to_owned(),
                });
            }
            if !self.properties.is_empty() || self.items.is_some() {
                return Err(FragmentError::InvalidNestedFields {
                    pointer: pointer.to_owned(),
                });
            }
        }
        self.constraints.validate_at(pointer, self.schema_type)?;
        if let Some(pattern) = &self.pattern {
            let field = format!("{pointer}.pattern");
            require_nonempty(&field, &pattern.value)?;
            pattern.citation.validate_at(&format!("{field}.citation"))?;
            if self.schema_type != SchemaType::String {
                return Err(FragmentError::InvalidConstraint {
                    pointer: field,
                    reason: format!("does not apply to type {}", self.schema_type.as_str()),
                });
            }
        }
        if self.schema_type != SchemaType::Object && !self.properties.is_empty() {
            return Err(FragmentError::InvalidNestedFields {
                pointer: pointer.to_owned(),
            });
        }
        if self.schema_type != SchemaType::Array && self.items.is_some() {
            return Err(FragmentError::InvalidArrayItems {
                pointer: pointer.to_owned(),
            });
        }
        validate_property_map(&self.properties, pointer)?;
        if let Some(items) = &self.items {
            items.validate_at(&format!("{pointer}.items"))?;
        }
        Ok(())
    }
}

/// Variant A: a shared `components/schemas` entry (Phase 1.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaFragment {
    /// Owning task id, e.g. `schema:RunSummary`.
    pub task_id: String,
    /// Component schema name under `components/schemas`.
    pub name: String,
    /// Whether the schema was derived deterministically or drafted by an LLM.
    pub source_kind: SourceKind,
    /// Citation for the schema declaration itself.
    pub citation: Citation,
    /// Optional inferred description, permitted only under a verified parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema type; an object unless given.
    #[serde(default = "object_type", skip_serializing_if = "is_object_type")]
    pub schema_type: SchemaType,
    /// The allowed values and the bounds.
    #[serde(flatten)]
    pub constraints: Constraints,
    /// Schema properties keyed by JSON property name (object schemas only).
    #[serde(default)]
    pub properties: BTreeMap<String, PropertyDraft>,
}

const fn object_type() -> SchemaType {
    SchemaType::Object
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_object_type(schema_type: &SchemaType) -> bool {
    *schema_type == SchemaType::Object
}

impl SchemaFragment {
    /// Validate this schema fragment's kind/task_id consistency, required
    /// fields, citations, and property types.
    pub fn validate(&self) -> Result<(), FragmentError> {
        validate_kind_task_id(FragmentKind::Schema, &self.task_id)?;
        require_nonempty("name", &self.name)?;
        let expected = self.expected_task_id();
        if self.task_id != expected {
            return Err(FragmentError::TaskIdMismatch {
                expected,
                actual: self.task_id.clone(),
            });
        }
        self.citation.validate_at("citation")?;
        self.constraints.validate_at("schema", self.schema_type)?;
        if self.schema_type != SchemaType::Object && !self.properties.is_empty() {
            return Err(FragmentError::InvalidNestedFields {
                pointer: "properties".to_owned(),
            });
        }
        validate_property_map(&self.properties, "properties")
    }

    /// The canonical task id for this schema name.
    #[must_use]
    pub fn expected_task_id(&self) -> String {
        format!("schema:{}", self.name)
    }
}

/// Parameter location spelling (`in` in OpenAPI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterLocation {
    /// Query string parameter.
    Query,
    /// Path parameter.
    Path,
    /// Request header parameter.
    Header,
    /// Cookie parameter.
    Cookie,
}

impl ParameterLocation {
    /// Stable JSON spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Path => "path",
            Self::Header => "header",
            Self::Cookie => "cookie",
        }
    }

    /// Parse an OpenAPI parameter location (`in`) spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "query" => Ok(Self::Query),
            "path" => Ok(Self::Path),
            "header" => Ok(Self::Header),
            "cookie" => Ok(Self::Cookie),
            other => Err(FragmentError::InvalidParameterLocation {
                value: other.to_owned(),
            }),
        }
    }
}

/// One operation parameter with its own citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParameterDraft {
    /// Parameter name.
    pub name: String,
    /// Parameter location (`in` in OpenAPI).
    #[serde(rename = "in", alias = "location")]
    pub location: ParameterLocation,
    /// Whether the parameter is required.
    #[serde(default)]
    pub required: bool,
    /// Parameter schema type.
    pub schema_type: SchemaType,
    /// Optional JSON Schema `format` spelling (for example `uuid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Optional regex pattern for the parameter schema (for example `\d+`
    /// recorded from an aiohttp `{id:\d+}` or Express `:id(\d+)` path).
    /// Rendered as `schema.pattern`; must not be blank when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// The allowed values and the bounds.
    #[serde(flatten)]
    pub constraints: Constraints,
    /// Citation for the parameter declaration.
    pub citation: Citation,
    /// Optional inferred description, permitted only under a verified parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl ParameterDraft {
    /// Validate this parameter at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        require_nonempty(&format!("{pointer}.name"), &self.name)?;
        if let Some(format) = &self.format {
            require_nonempty(&format!("{pointer}.format"), format)?;
        }
        if let Some(pattern) = &self.pattern {
            require_nonempty(&format!("{pointer}.pattern"), pattern)?;
        }
        self.constraints.validate_at(pointer, self.schema_type)?;
        self.citation.validate_at(&format!("{pointer}.citation"))
    }
}

/// Security requirement with its own citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityDraft {
    /// Security scheme type (e.g. `bearer`, `api_key`).
    pub scheme: String,
    /// Security scheme name (e.g. `operatorPasscode`).
    pub name: String,
    /// Optional `apiKey` header name override (for example `X-API-Key` when
    /// the scheme component is named `operatorPasscode`). When absent, the
    /// emitter falls back to [`Self::name`] as the header name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    /// Citation for the auth guard/middleware declaration.
    pub citation: Citation,
}

impl SecurityDraft {
    /// Security scheme vocabulary accepted by the contract (v1).
    ///
    /// These are the OpenAPI security-scheme spellings the blueprint's
    /// `DraftFragment` uses: bearer tokens, API keys, HTTP basic/digest,
    /// OAuth 2.0, and OpenID Connect. Validation is fail-closed: a new
    /// framework spelling must be added here explicitly rather than passing
    /// through unchecked.
    pub const SCHEMES: [&'static str; 6] = [
        "api_key",
        "bearer",
        "basic",
        "digest",
        "oauth2",
        "openIdConnect",
    ];

    /// Parse a security `scheme` spelling against [`Self::SCHEMES`].
    pub fn parse_scheme(value: &str) -> Result<&'static str, FragmentError> {
        Self::SCHEMES
            .iter()
            .find(|scheme| **scheme == value)
            .copied()
            .ok_or_else(|| FragmentError::InvalidSecurityScheme {
                value: value.to_owned(),
            })
    }

    /// Validate this security requirement at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        require_nonempty(&format!("{pointer}.scheme"), &self.scheme)?;
        Self::parse_scheme(&self.scheme)?;
        require_nonempty(&format!("{pointer}.name"), &self.name)?;
        if let Some(header_name) = &self.header_name {
            require_nonempty(&format!("{pointer}.header_name"), header_name)?;
        }
        self.citation.validate_at(&format!("{pointer}.citation"))
    }
}

/// Request body with either a `$ref` schema name or inline object fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestBodyDraft {
    /// Media type (e.g. `application/json`).
    pub content_type: String,
    /// Whether the request body is required (OpenAPI `requestBody.required`).
    /// Defaults to `false` when omitted so existing fragments stay valid.
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    /// Name of a shared component schema referenced via `$ref`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_ref: Option<String>,
    /// Inline object fields when no shared struct exists; each field carries
    /// its own citation and is verified as `cited`.
    #[serde(default, alias = "fields", skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, PropertyDraft>,
    /// Citation for the request body extraction site.
    pub citation: Citation,
    /// Optional inferred description, permitted only under a verified parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl RequestBodyDraft {
    /// Whether this body is represented by inline object fields.
    #[must_use]
    pub fn is_inline(&self) -> bool {
        self.schema_ref.is_none() && !self.properties.is_empty()
    }

    /// Validate this request body at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        require_nonempty(&format!("{pointer}.content_type"), &self.content_type)?;
        self.citation.validate_at(&format!("{pointer}.citation"))?;
        if let Some(schema_ref) = &self.schema_ref {
            require_nonempty(&format!("{pointer}.schema_ref"), schema_ref)?;
        }
        if self.schema_ref.is_some() && !self.properties.is_empty() {
            return Err(FragmentError::ConflictingBodySchema {
                pointer: pointer.to_owned(),
            });
        }
        if self.schema_ref.is_none() && self.properties.is_empty() {
            return Err(FragmentError::MissingRequestBodySchema {
                pointer: pointer.to_owned(),
            });
        }
        validate_property_map(&self.properties, pointer)
    }
}

/// Alias making the header value shape explicit: a header is a typed field
/// with its own citation.
pub type HeaderDraft = PropertyDraft;

/// One response status entry with its own citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseDraft {
    /// Optional response media type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// Name of a shared component schema referenced via `$ref`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_ref: Option<String>,
    /// Inline object fields when no shared struct exists; each field carries
    /// its own citation and is verified as `cited`.
    #[serde(default, alias = "fields", skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, PropertyDraft>,
    /// The entry of a response body that is a JSON array, instead of
    /// `schema_ref` and `properties`. It is a `schema_ref` or an inline shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<PropertyDraft>>,
    /// Response headers keyed by header name.
    #[serde(default)]
    pub headers: BTreeMap<String, HeaderDraft>,
    /// Citation for the response/status declaration.
    pub citation: Citation,
    /// Optional inferred description, permitted only under a verified parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl ResponseDraft {
    /// Whether this response is represented by inline object fields.
    #[must_use]
    pub fn is_inline(&self) -> bool {
        self.schema_ref.is_none() && !self.properties.is_empty()
    }

    /// Whether the draft says what the body looks like.
    #[must_use]
    pub fn has_schema(&self) -> bool {
        self.schema_ref.is_some() || !self.properties.is_empty() || self.items.is_some()
    }

    /// The shared schema of the body, or of the entries of a list.
    #[must_use]
    pub fn schema_name(&self) -> Option<&str> {
        let mut items = self.items.as_deref();
        while let Some(nested) = items.and_then(|items| items.items.as_deref()) {
            items = Some(nested);
        }
        self.schema_ref
            .as_deref()
            .or_else(|| items?.schema_ref.as_deref())
    }

    /// Validate this response at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        self.citation.validate_at(&format!("{pointer}.citation"))?;
        if let Some(content_type) = &self.content_type {
            require_nonempty(&format!("{pointer}.content_type"), content_type)?;
        }
        if let Some(schema_ref) = &self.schema_ref {
            require_nonempty(&format!("{pointer}.schema_ref"), schema_ref)?;
        }
        if self.schema_ref.is_some() && !self.properties.is_empty() {
            return Err(FragmentError::ConflictingBodySchema {
                pointer: pointer.to_owned(),
            });
        }
        if let Some(items) = &self.items {
            if self.schema_ref.is_some() || !self.properties.is_empty() {
                return Err(FragmentError::ConflictingBodySchema {
                    pointer: pointer.to_owned(),
                });
            }
            let pointer = format!("{pointer}.items");
            items.validate_at(&pointer)?;
            validate_unnamed_items(items, &pointer)?;
        }
        validate_property_map(&self.headers, &format!("{pointer}.headers"))?;
        validate_property_map(&self.properties, pointer)
    }
}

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
fn is_false(value: &bool) -> bool {
    !*value
}

fn require_nonempty(field: &str, value: &str) -> Result<(), FragmentError> {
    if value.trim().is_empty() {
        Err(FragmentError::MissingField {
            field: field.to_owned(),
        })
    } else {
        Ok(())
    }
}

fn validate_kind_task_id(kind: FragmentKind, task_id: &str) -> Result<(), FragmentError> {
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

fn validate_path(path: &str) -> Result<(), FragmentError> {
    if is_valid_route_path(path) {
        Ok(())
    } else {
        Err(FragmentError::InvalidPath {
            path: path.to_owned(),
        })
    }
}

fn validate_property_map(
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
fn validate_unnamed_items(items: &PropertyDraft, pointer: &str) -> Result<(), FragmentError> {
    if !items.constraints.is_empty() || items.pattern.is_some() {
        return Err(FragmentError::InvalidConstraint {
            pointer: pointer.to_owned(),
            reason: "is on the entries of a list response, which have no name to cite; \
                     put it on a shared schema and set schema_ref"
                .to_owned(),
        });
    }
    match &items.items {
        Some(nested) => validate_unnamed_items(nested, &format!("{pointer}.items")),
        None => Ok(()),
    }
}

fn is_valid_status_key(status: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn blueprint_schema() -> Value {
        json!({
            "kind": "schema",
            "task_id": "schema:RunSummary",
            "name": "RunSummary",
            "source_kind": "deterministic_static",
            "citation": {
                "file": "sim/src/domain.rs",
                "start_line": 120,
                "end_line": 132,
                "snippet": "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}"
            },
            "description": "Summary metadata for a simulation run.",
            "properties": {
                "id": {
                    "schema_type": "string",
                    "required": true,
                    "citation": {
                        "file": "sim/src/domain.rs",
                        "start_line": 121,
                        "end_line": 121,
                        "snippet": "    pub id: String,"
                    }
                },
                "seed": {
                    "schema_type": "integer",
                    "required": true,
                    "citation": {
                        "file": "sim/src/domain.rs",
                        "start_line": 122,
                        "end_line": 122,
                        "snippet": "    pub seed: u64,"
                    }
                }
            }
        })
    }

    fn blueprint_route() -> Value {
        json!({
            "kind": "route",
            "task_id": "route:POST /api/runs",
            "method": "POST",
            "path": "/api/runs",
            "transport": "http",
            "operation_citation": {
                "file": "sim/src/server.rs",
                "start_line": 334,
                "end_line": 334,
                "snippet": ".route(\"/api/runs\", get(get_runs).post(post_run))"
            },
            "handler_citation": {
                "file": "sim/src/server.rs",
                "start_line": 480,
                "end_line": 484,
                "snippet": "async fn post_run(\n    State(state): State<AppState>,\n    Json(req): Json<CreateRunRequest>,\n) -> Result<(StatusCode, Json<RunSummary>), Response>"
            },
            "summary": "Create a new simulation run.",
            "security": {
                "scheme": "bearer",
                "name": "operatorPasscode",
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 485,
                    "end_line": 487,
                    "snippet": "if let Err(resp) = require_write_gate(&state, &headers, addr) {"
                }
            },
            "parameters": [],
            "request_body": {
                "content_type": "application/json",
                "schema_ref": "CreateRunRequest",
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 482,
                    "end_line": 482,
                    "snippet": "    Json(req): Json<CreateRunRequest>,"
                }
            },
            "responses": {
                "201": {
                    "content_type": "application/json",
                    "schema_ref": "RunSummary",
                    "headers": {},
                    "citation": {
                        "file": "sim/src/server.rs",
                        "start_line": 505,
                        "end_line": 505,
                        "snippet": "Ok((StatusCode::CREATED, Json(summary)))"
                    }
                }
            }
        })
    }

    #[test]
    fn schema_blueprint_roundtrips_through_json() {
        let value = blueprint_schema();
        let fragment: DraftFragment =
            serde_json::from_value(value.clone()).expect("deserialize schema fragment");
        assert_eq!(fragment.kind(), FragmentKind::Schema);
        fragment.validate().expect("valid schema fragment");

        let roundtripped = serde_json::to_value(&fragment).expect("serialize schema fragment");
        assert_eq!(roundtripped, value);
    }

    #[test]
    fn route_blueprint_roundtrips_through_json() {
        let value = blueprint_route();
        let fragment: DraftFragment =
            serde_json::from_value(value.clone()).expect("deserialize route fragment");
        assert_eq!(fragment.kind(), FragmentKind::Route);
        fragment.validate().expect("valid route fragment");

        let roundtripped = serde_json::to_value(&fragment).expect("serialize route fragment");
        assert_eq!(roundtripped, value);
    }

    #[test]
    fn route_blueprint_fields_are_typed() {
        let fragment: DraftFragment = serde_json::from_value(blueprint_route()).expect("parse");
        let DraftFragment::Route(route) = fragment else {
            panic!("expected route fragment");
        };
        assert_eq!(route.method, Method::Post);
        assert_eq!(route.path, "/api/runs");
        assert_eq!(route.transport, Transport::Http);
        assert_eq!(route.target_key(), "POST /api/runs");
        assert_eq!(route.expected_task_id(), "route:POST /api/runs");
        assert!(route.parameters.is_empty());
        let request_body = route.request_body.expect("request body");
        assert_eq!(request_body.content_type, "application/json");
        assert_eq!(request_body.schema_ref.as_deref(), Some("CreateRunRequest"));
        assert!(!request_body.is_inline());
        let response = route.responses.get("201").expect("201 response");
        assert_eq!(response.schema_ref.as_deref(), Some("RunSummary"));
        assert!(response.headers.is_empty());
    }

    #[test]
    fn inline_fields_roundtrip_and_require_citations() {
        let inline = json!({
            "kind": "route",
            "task_id": "route:POST /api/runs",
            "method": "POST",
            "path": "/api/runs",
            "transport": "http",
            "operation_citation": {
                "file": "sim/src/server.rs",
                "start_line": 334,
                "end_line": 334,
                "snippet": ".route(\"/api/runs\", post(post_run))"
            },
            "handler_citation": {
                "file": "sim/src/server.rs",
                "start_line": 480,
                "end_line": 480,
                "snippet": "async fn post_run(Json(req): Json<Value>)"
            },
            "parameters": [],
            "request_body": {
                "content_type": "application/json",
                "properties": {
                    "seed": {
                        "schema_type": "integer",
                        "required": true,
                        "citation": {
                            "file": "sim/src/server.rs",
                            "start_line": 481,
                            "end_line": 481,
                            "snippet": "\"seed\": seed"
                        }
                    }
                },
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 480,
                    "end_line": 480,
                    "snippet": "async fn post_run(Json(req): Json<Value>)"
                }
            },
            "responses": {
                "200": {
                    "content_type": "application/json",
                    "properties": {
                        "ok": {
                            "schema_type": "boolean",
                            "required": true,
                            "citation": {
                                "file": "sim/src/server.rs",
                                "start_line": 482,
                                "end_line": 482,
                                "snippet": "json!({ \"ok\": true })"
                            }
                        }
                    },
                    "headers": {
                        "X-Request-Id": {
                            "schema_type": "string",
                            "required": false,
                            "citation": {
                                "file": "sim/src/server.rs",
                                "start_line": 483,
                                "end_line": 483,
                                "snippet": "X-Request-Id"
                            }
                        }
                    },
                    "citation": {
                        "file": "sim/src/server.rs",
                        "start_line": 482,
                        "end_line": 482,
                        "snippet": "json!({ \"ok\": true })"
                    }
                }
            }
        });
        let fragment: DraftFragment =
            serde_json::from_value(inline.clone()).expect("deserialize inline fragment");
        fragment.validate().expect("valid inline fragment");
        let DraftFragment::Route(route) = &fragment else {
            panic!("expected route");
        };
        let body = route.request_body.as_ref().expect("request body");
        assert!(body.is_inline());
        assert_eq!(body.properties["seed"].schema_type, SchemaType::Integer);
        let response = &route.responses["200"];
        assert!(response.is_inline());
        assert_eq!(response.headers.len(), 1);
        assert_eq!(
            inline_field_source_kind(),
            SourceKind::LlmDraft,
            "inline fields are verified as cited, not static"
        );
        assert_eq!(serde_json::to_value(&fragment).expect("serialize"), inline);

        // Missing citation on an inline field fails to parse.
        let mut missing_citation = inline;
        missing_citation["request_body"]["properties"]["seed"]
            .as_object_mut()
            .expect("property object")
            .remove("citation");
        assert!(serde_json::from_value::<DraftFragment>(missing_citation).is_err());
    }

    #[test]
    fn inline_fields_alias_fields_key_is_accepted() {
        let mut value = blueprint_route();
        let request_body = value["request_body"].as_object_mut().expect("body object");
        request_body.remove("schema_ref");
        request_body.insert(
            "fields".to_owned(),
            json!({
                "seed": {
                    "schema_type": "integer",
                    "required": true,
                    "citation": {
                        "file": "sim/src/server.rs",
                        "start_line": 481,
                        "end_line": 481,
                        "snippet": "\"seed\": seed"
                    }
                }
            }),
        );
        let fragment: DraftFragment =
            serde_json::from_value(value).expect("deserialize fields alias");
        fragment.validate().expect("valid alias fragment");
        let DraftFragment::Route(route) = fragment else {
            panic!("expected route");
        };
        assert!(route.request_body.expect("body").is_inline());
    }

    #[test]
    fn nested_schema_properties_and_array_items_roundtrip() {
        let mut value = blueprint_schema();
        value["properties"]["nested"] = json!({
            "schema_type": "object",
            "required": false,
            "citation": {
                "file": "sim/src/domain.rs",
                "start_line": 130,
                "end_line": 130,
                "snippet": "    pub nested: Nested,"
            },
            "properties": {
                "label": {
                    "schema_type": "string",
                    "required": true,
                    "citation": {
                        "file": "sim/src/domain.rs",
                        "start_line": 131,
                        "end_line": 131,
                        "snippet": "    pub label: String,"
                    }
                }
            }
        });
        value["properties"]["tags"] = json!({
            "schema_type": "array",
            "required": false,
            "citation": {
                "file": "sim/src/domain.rs",
                "start_line": 132,
                "end_line": 132,
                "snippet": "    pub tags: Vec<String>,"
            },
            "items": {
                "schema_type": "string",
                "required": false,
                "citation": {
                    "file": "sim/src/domain.rs",
                    "start_line": 132,
                    "end_line": 132,
                    "snippet": "    pub tags: Vec<String>,"
                }
            }
        });
        let fragment: DraftFragment =
            serde_json::from_value(value.clone()).expect("deserialize nested");
        fragment.validate().expect("valid nested schema");
        assert_eq!(serde_json::to_value(&fragment).expect("serialize"), value);
    }

    #[test]
    fn all_schema_types_roundtrip_and_map_to_probe_types() {
        let all = [
            (SchemaType::String, "string", PrimType::String),
            (SchemaType::Integer, "integer", PrimType::Int),
            (SchemaType::Number, "number", PrimType::Number),
            (SchemaType::Boolean, "boolean", PrimType::Bool),
            (SchemaType::Array, "array", PrimType::Array),
            (SchemaType::Object, "object", PrimType::Object),
            (SchemaType::Null, "null", PrimType::Null),
        ];
        for (schema_type, spelling, prim) in all {
            assert_eq!(schema_type.as_str(), spelling);
            assert_eq!(SchemaType::parse(spelling).expect("parse"), schema_type);
            assert_eq!(schema_type.to_prim_type(), prim);
            assert_eq!(SchemaType::from_prim_type(prim), schema_type);
            assert_eq!(
                serde_json::to_string(&schema_type).expect("serialize"),
                format!("\"{spelling}\"")
            );
        }
        assert_eq!(
            SchemaType::parse("date"),
            Err(FragmentError::InvalidSchemaType {
                value: "date".to_owned()
            })
        );
    }

    #[test]
    fn source_kind_mapping_roundtrips_and_rejects_unknown() {
        assert_eq!(
            SourceKind::DeterministicStatic.as_str(),
            "deterministic_static"
        );
        assert_eq!(SourceKind::LlmDraft.as_str(), "llm_draft");
        assert_eq!(
            SourceKind::parse("deterministic_static").expect("parse"),
            SourceKind::DeterministicStatic
        );
        assert_eq!(
            SourceKind::parse("llm_draft").expect("parse"),
            SourceKind::LlmDraft
        );
        assert_eq!(
            serde_json::to_string(&SourceKind::DeterministicStatic).expect("serialize"),
            "\"deterministic_static\""
        );
        assert_eq!(
            serde_json::from_str::<SourceKind>("\"llm_draft\"").expect("deserialize"),
            SourceKind::LlmDraft
        );
        assert!(SourceKind::parse("static").is_err());
        assert!(serde_json::from_str::<SourceKind>("\"static\"").is_err());
    }

    #[test]
    fn core_enum_serde_spellings_match_contract() {
        for (method, spelling) in [
            (Method::Get, "GET"),
            (Method::Post, "POST"),
            (Method::Put, "PUT"),
            (Method::Patch, "PATCH"),
            (Method::Delete, "DELETE"),
            (Method::Head, "HEAD"),
            (Method::Options, "OPTIONS"),
        ] {
            assert_eq!(method.as_str(), spelling);
            assert_eq!(Method::parse(spelling).expect("parse"), method);
            assert_eq!(
                Method::parse(&spelling.to_ascii_lowercase()).expect("parse"),
                method
            );
            assert_eq!(
                serde_json::to_string(&method).expect("serialize"),
                format!("\"{spelling}\"")
            );
        }
        assert!(Method::parse("TRACE").is_err());

        for (transport, spelling) in [
            (Transport::Http, "http"),
            (Transport::Sse, "sse"),
            (Transport::Websocket, "websocket"),
            (Transport::StaticFallback, "static_fallback"),
        ] {
            assert_eq!(transport.as_str(), spelling);
            assert_eq!(Transport::parse(spelling).expect("parse"), transport);
            assert_eq!(
                serde_json::to_string(&transport).expect("serialize"),
                format!("\"{spelling}\"")
            );
        }
        assert!(Transport::parse("grpc").is_err());

        for (source, spelling) in [
            (DiscoverySource::AdapterStatic, "adapter_static"),
            (DiscoverySource::AgentRegistered, "agent_registered"),
        ] {
            assert_eq!(source.as_str(), spelling);
            assert_eq!(DiscoverySource::parse(spelling).expect("parse"), source);
            assert_eq!(
                serde_json::to_string(&source).expect("serialize"),
                format!("\"{spelling}\"")
            );
        }
        assert_eq!(
            DiscoverySource::parse("fallback"),
            Err(FragmentError::InvalidDiscoverySource {
                value: "fallback".to_owned()
            })
        );
    }

    #[test]
    fn route_description_roundtrips_without_citation() {
        let mut value = blueprint_route();
        value["description"] = json!("Create a new simulation run from a seed.");
        let fragment: DraftFragment = serde_json::from_value(value.clone()).expect("deserialize");
        fragment
            .validate()
            .expect("description is valid without a citation");
        let DraftFragment::Route(route) = &fragment else {
            panic!("expected route");
        };
        assert_eq!(
            route.description.as_deref(),
            Some("Create a new simulation run from a seed.")
        );
        assert_eq!(serde_json::to_value(&fragment).expect("serialize"), value);

        // A route without a description omits the field on the wire.
        let bare = serde_json::to_value(
            serde_json::from_value::<DraftFragment>(blueprint_route()).expect("parse"),
        )
        .expect("serialize");
        assert!(
            !bare
                .as_object()
                .expect("object")
                .contains_key("description")
        );

        // Empty/whitespace description is rejected by validation.
        let mut empty = blueprint_route();
        empty["description"] = json!("   ");
        let fragment: DraftFragment = serde_json::from_value(empty).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::MissingField { ref field, .. }) if field == "description"
        ));
    }

    #[test]
    fn schema_ref_and_inline_properties_are_mutually_exclusive() {
        // Request body with both schema_ref and inline properties fails.
        let mut value = blueprint_route();
        value["request_body"]["properties"] = json!({
            "seed": {
                "schema_type": "integer",
                "required": true,
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 482,
                    "end_line": 482,
                    "snippet": "\"seed\": seed"
                }
            }
        });
        let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::ConflictingBodySchema { ref pointer }) if pointer == "request_body"
        ));

        // Response with both schema_ref and inline properties fails.
        let mut value = blueprint_route();
        value["responses"]["201"]["properties"] = json!({
            "id": {
                "schema_type": "string",
                "required": true,
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 505,
                    "end_line": 505,
                    "snippet": "summary.id"
                }
            }
        });
        let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::ConflictingBodySchema { ref pointer }) if pointer == "responses.201"
        ));
    }

    #[test]
    fn a_list_response_has_entries_and_no_other_schema() {
        let citation = blueprint_route()["responses"]["201"]["citation"].clone();
        let list = |items: serde_json::Value| {
            let mut value = blueprint_route();
            let response = value["responses"]["201"].as_object_mut().expect("response");
            response.remove("schema_ref");
            response.insert("items".to_owned(), items);
            value
        };
        let validate = |value: serde_json::Value| {
            let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
            fragment.validate()
        };
        let shared = json!({"schema_type": "object", "schema_ref": "Run", "citation": citation});
        let nested = json!({"schema_type": "array", "items": shared, "citation": citation});
        for items in [&shared, &nested] {
            let value = list(items.clone());
            validate(value.clone()).expect("valid list");
            let DraftFragment::Route(route) = serde_json::from_value(value).expect("parse") else {
                panic!("expected route");
            };
            let response = &route.responses["201"];
            assert!(response.has_schema());
            assert_eq!(response.schema_name(), Some("Run"));
            let again = serde_json::to_value(response).expect("serialize");
            assert_eq!(again["items"]["citation"], citation);
        }

        for (key, other) in [
            ("schema_ref", json!("Run")),
            (
                "properties",
                json!({"id": {"schema_type": "string", "citation": citation}}),
            ),
        ] {
            let mut value = list(shared.clone());
            value["responses"]["201"][key] = other;
            assert!(matches!(
                validate(value),
                Err(FragmentError::ConflictingBodySchema { ref pointer }) if pointer == "responses.201"
            ));
        }

        // Entries have no name that a citation of a constraint could show.
        let bound = json!({"schema_type": "string", "citation": citation,
                           "max_length": {"value": 200, "citation": citation}});
        let nested = json!({"schema_type": "array", "items": bound, "citation": citation});
        for items in [bound, nested] {
            assert!(matches!(
                validate(list(items)),
                Err(FragmentError::InvalidConstraint { ref pointer, .. })
                    if pointer.starts_with("responses.201.items")
            ));
        }
    }

    #[test]
    fn request_body_required_defaults_false_and_roundtrips_true() {
        let value = blueprint_route();
        assert!(value["request_body"].get("required").is_none());
        let fragment: DraftFragment =
            serde_json::from_value(value.clone()).expect("deserialize legacy fragment");
        fragment.validate().expect("valid legacy fragment");
        let DraftFragment::Route(route) = &fragment else {
            panic!("expected route");
        };
        assert!(!route.request_body.as_ref().expect("body").required);
        let serialized = serde_json::to_value(&fragment).expect("serialize");
        assert!(serialized["request_body"].get("required").is_none());

        let mut required = value;
        required["request_body"]["required"] = json!(true);
        let fragment: DraftFragment =
            serde_json::from_value(required.clone()).expect("deserialize required body");
        fragment.validate().expect("valid required body");
        let DraftFragment::Route(route) = &fragment else {
            panic!("expected route");
        };
        assert!(route.request_body.as_ref().expect("body").required);
        assert_eq!(
            serde_json::to_value(&fragment).expect("serialize"),
            required
        );

        let mut invalid = required;
        invalid["request_body"]["required"] = json!("yes");
        assert!(serde_json::from_value::<DraftFragment>(invalid).is_err());
    }

    #[test]
    fn property_schema_ref_rejects_dropped_siblings_and_requires_schema_type() {
        let mut base = blueprint_schema();
        base["properties"]["child"] = json!({
            "schema_type": "object",
            "schema_ref": "Node",
            "required": false,
            "citation": {
                "file": "sim/src/domain.rs",
                "start_line": 130,
                "end_line": 130,
                "snippet": "    pub child: Node,"
            }
        });
        let fragment: DraftFragment =
            serde_json::from_value(base.clone()).expect("parse schema_ref property");
        fragment.validate().expect("valid schema_ref property");

        let mut with_format = base.clone();
        with_format["properties"]["child"]["format"] = json!("uuid");
        let fragment: DraftFragment =
            serde_json::from_value(with_format).expect("parse format sibling");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
                if pointer == "properties.child" && field == "format"
        ));

        let mut with_nullable = base.clone();
        with_nullable["properties"]["child"]["nullable"] = json!(true);
        let fragment: DraftFragment =
            serde_json::from_value(with_nullable).expect("parse nullable sibling");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
                if pointer == "properties.child" && field == "nullable"
        ));

        let mut with_description = base.clone();
        with_description["properties"]["child"]["description"] = json!("would be dropped");
        let fragment: DraftFragment =
            serde_json::from_value(with_description).expect("parse description sibling");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
                if pointer == "properties.child" && field == "description"
        ));

        // schema_type remains required even when schema_ref is present.
        let mut missing_type = base;
        missing_type["properties"]["child"]
            .as_object_mut()
            .expect("property object")
            .remove("schema_type");
        assert!(serde_json::from_value::<DraftFragment>(missing_type).is_err());
    }

    #[test]
    fn security_header_name_is_optional_and_validated() {
        // Absent header_name is omitted on the wire (documented fallback: the
        // scheme name is used as the apiKey header name).
        let bare: DraftFragment = serde_json::from_value(blueprint_route()).expect("parse");
        let serialized = serde_json::to_value(&bare).expect("serialize");
        assert!(serialized["security"].get("header_name").is_none());

        // Present header_name roundtrips and validates.
        let mut value = blueprint_route();
        value["security"]["scheme"] = json!("api_key");
        value["security"]["name"] = json!("operatorKey");
        value["security"]["header_name"] = json!("X-Operator-Key");
        let fragment: DraftFragment = serde_json::from_value(value.clone()).expect("parse");
        fragment.validate().expect("valid api_key with header_name");
        assert_eq!(serde_json::to_value(&fragment).expect("serialize"), value);

        // Empty/whitespace header_name is rejected.
        let mut empty = value;
        empty["security"]["header_name"] = json!("   ");
        let fragment: DraftFragment = serde_json::from_value(empty).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::MissingField { ref field }) if field == "security.header_name"
        ));
    }

    #[test]
    fn parameter_location_parse_and_security_scheme_validation() {
        for (location, spelling) in [
            (ParameterLocation::Query, "query"),
            (ParameterLocation::Path, "path"),
            (ParameterLocation::Header, "header"),
            (ParameterLocation::Cookie, "cookie"),
        ] {
            assert_eq!(location.as_str(), spelling);
            assert_eq!(ParameterLocation::parse(spelling).expect("parse"), location);
        }
        assert_eq!(
            ParameterLocation::parse("body"),
            Err(FragmentError::InvalidParameterLocation {
                value: "body".to_owned()
            })
        );
        for scheme in SecurityDraft::SCHEMES {
            assert_eq!(SecurityDraft::parse_scheme(scheme).expect("scheme"), scheme);
        }
        assert_eq!(
            SecurityDraft::parse_scheme("mutual_tls"),
            Err(FragmentError::InvalidSecurityScheme {
                value: "mutual_tls".to_owned()
            })
        );

        let mut bad_scheme = blueprint_route();
        bad_scheme["security"]["scheme"] = json!("mutual_tls");
        let fragment: DraftFragment = serde_json::from_value(bad_scheme).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidSecurityScheme { .. })
        ));
    }

    #[test]
    fn validation_rejects_kind_task_id_mismatch() {
        let mut schema = blueprint_schema();
        schema["task_id"] = json!("route:POST /api/runs");
        let fragment: DraftFragment = serde_json::from_value(schema).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::KindTaskIdMismatch {
                kind: FragmentKind::Schema,
                ..
            })
        ));

        let mut route = blueprint_route();
        route["task_id"] = json!("schema:RunSummary");
        let fragment: DraftFragment = serde_json::from_value(route).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::KindTaskIdMismatch {
                kind: FragmentKind::Route,
                ..
            })
        ));

        let mut empty_suffix = blueprint_schema();
        empty_suffix["task_id"] = json!("schema:");
        let fragment: DraftFragment = serde_json::from_value(empty_suffix).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::KindTaskIdMismatch { .. })
        ));
    }

    #[test]
    fn validation_for_task_checks_exact_task_id() {
        let fragment: DraftFragment = serde_json::from_value(blueprint_schema()).expect("parse");
        fragment
            .validate_for_task("schema:RunSummary")
            .expect("matching task");
        assert!(matches!(
            fragment.validate_for_task("schema:Other"),
            Err(FragmentError::TaskIdMismatch { .. })
        ));
    }

    #[test]
    fn validation_ties_task_id_to_schema_name() {
        let mut schema = blueprint_schema();
        schema["name"] = json!("OtherSummary");
        let fragment: DraftFragment = serde_json::from_value(schema).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::TaskIdMismatch { ref expected, ref actual })
                if expected == "schema:OtherSummary" && actual == "schema:RunSummary"
        ));
        assert!(matches!(
            fragment.validate_for_task("schema:RunSummary"),
            Err(FragmentError::TaskIdMismatch { .. })
        ));
    }

    #[test]
    fn validation_ties_task_id_to_route_method_and_path() {
        let mut path_mismatch = blueprint_route();
        path_mismatch["path"] = json!("/api/other");
        let fragment: DraftFragment = serde_json::from_value(path_mismatch).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::TaskIdMismatch { ref expected, ref actual })
                if expected == "route:POST /api/other" && actual == "route:POST /api/runs"
        ));
        assert!(matches!(
            fragment.validate_for_task("route:POST /api/runs"),
            Err(FragmentError::TaskIdMismatch { .. })
        ));

        let mut method_mismatch = blueprint_route();
        method_mismatch["method"] = json!("GET");
        let fragment: DraftFragment = serde_json::from_value(method_mismatch).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::TaskIdMismatch { ref expected, ref actual })
                if expected == "route:GET /api/runs" && actual == "route:POST /api/runs"
        ));
        assert!(matches!(
            fragment.validate_for_task("route:POST /api/runs"),
            Err(FragmentError::TaskIdMismatch { .. })
        ));
    }

    #[test]
    fn fragment_kind_parse_reports_invalid_kind() {
        assert_eq!(
            FragmentKind::parse("schema").expect("parse schema"),
            FragmentKind::Schema
        );
        assert_eq!(
            FragmentKind::parse("route").expect("parse route"),
            FragmentKind::Route
        );
        assert_eq!(
            FragmentKind::parse("operation"),
            Err(FragmentError::InvalidKind {
                value: "operation".to_owned()
            })
        );
    }

    #[test]
    fn invalid_contracts_are_rejected() {
        // Unknown fragment kind.
        let mut unknown_kind = blueprint_schema();
        unknown_kind["kind"] = json!("operation");
        assert!(serde_json::from_value::<DraftFragment>(unknown_kind).is_err());

        // Missing required field.
        let mut missing_name = blueprint_schema();
        missing_name.as_object_mut().expect("object").remove("name");
        assert!(serde_json::from_value::<DraftFragment>(missing_name).is_err());

        // Empty name passes serde but fails validation.
        let mut empty_name = blueprint_schema();
        empty_name["name"] = json!("");
        let fragment: DraftFragment = serde_json::from_value(empty_name).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::MissingField { .. })
        ));

        // Invalid citation line range.
        let mut bad_range = blueprint_schema();
        bad_range["citation"]["start_line"] = json!(0);
        let fragment: DraftFragment = serde_json::from_value(bad_range).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidCitation { .. })
        ));

        // Invalid schema_type is rejected at parse time.
        let mut bad_schema_type = blueprint_schema();
        bad_schema_type["properties"]["seed"]["schema_type"] = json!("uint64");
        assert!(serde_json::from_value::<DraftFragment>(bad_schema_type).is_err());

        // Nested fields only on object schemas.
        let mut bad_nested = blueprint_schema();
        bad_nested["properties"]["id"]["properties"] = json!({
            "x": {
                "schema_type": "string",
                "required": true,
                "citation": {
                    "file": "sim/src/domain.rs",
                    "start_line": 121,
                    "end_line": 121,
                    "snippet": "    pub id: String,"
                }
            }
        });
        let fragment: DraftFragment = serde_json::from_value(bad_nested).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidNestedFields { .. })
        ));

        // Invalid transport is rejected at parse time.
        let mut bad_transport = blueprint_route();
        bad_transport["transport"] = json!("grpc");
        assert!(serde_json::from_value::<DraftFragment>(bad_transport).is_err());

        // Missing handler citation.
        let mut missing_handler = blueprint_route();
        missing_handler
            .as_object_mut()
            .expect("object")
            .remove("handler_citation");
        assert!(serde_json::from_value::<DraftFragment>(missing_handler).is_err());

        // Empty responses fail validation.
        let mut empty_responses = blueprint_route();
        empty_responses["responses"] = json!({});
        let fragment: DraftFragment = serde_json::from_value(empty_responses).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::EmptyResponses)
        ));

        // Request body without schema_ref or inline fields fails validation.
        let mut bodyless = blueprint_route();
        bodyless["request_body"]
            .as_object_mut()
            .expect("body object")
            .remove("schema_ref");
        let fragment: DraftFragment = serde_json::from_value(bodyless).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::MissingRequestBodySchema { .. })
        ));

        // Security requires its own citation.
        let mut security_missing_citation = blueprint_route();
        security_missing_citation["security"]
            .as_object_mut()
            .expect("security object")
            .remove("citation");
        assert!(serde_json::from_value::<DraftFragment>(security_missing_citation).is_err());

        // Invalid path fails validation.
        let mut bad_path = blueprint_route();
        bad_path["path"] = json!("api/runs");
        let fragment: DraftFragment = serde_json::from_value(bad_path).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidPath { .. })
        ));

        // Invalid status key fails validation.
        let mut bad_status = blueprint_route();
        let responses = bad_status["responses"]
            .as_object_mut()
            .expect("responses object");
        let response = responses.remove("201").expect("201 response");
        responses.insert("20x".to_owned(), response);
        let fragment: DraftFragment = serde_json::from_value(bad_status).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidStatus { .. })
        ));
    }

    #[test]
    fn valid_status_keys_include_codes_default_and_ranges() {
        for status in ["200", "201", "404", "default", "2XX", "5XX"] {
            assert!(is_valid_status_key(status), "{status}");
        }
        for status in ["", "20", "999", "600", "2X", "2xx", "5xx", "abc"] {
            assert!(!is_valid_status_key(status), "{status}");
        }
    }

    #[test]
    fn lowercase_status_ranges_are_rejected() {
        let mut route = blueprint_route();
        let responses = route["responses"]
            .as_object_mut()
            .expect("responses object");
        let response = responses.remove("201").expect("201 response");
        responses.insert("2xx".to_owned(), response);
        let fragment: DraftFragment = serde_json::from_value(route).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::InvalidStatus { ref status }) if status == "2xx"
        ));
    }

    #[test]
    fn description_evidence_is_gated_on_verified_parent() {
        assert!(!description_allowed(false));
        assert!(description_allowed(true));
        assert_eq!(description_evidence(false), None);
        assert_eq!(description_evidence(true), Some(Evidence::Inferred));

        // Descriptions parse and validate as part of a cited parent; the gate
        // is applied when attaching evidence.
        let fragment: DraftFragment = serde_json::from_value(blueprint_schema()).expect("parse");
        let DraftFragment::Schema(schema) = fragment else {
            panic!("expected schema");
        };
        assert!(schema.description.is_some());
        assert!(schema.properties["id"].description.is_none());
    }

    #[test]
    fn blank_parameter_pattern_is_rejected() {
        let mut value = blueprint_route();
        value["parameters"] = json!([{
            "name": "id",
            "in": "path",
            "required": true,
            "schema_type": "string",
            "pattern": "   ",
            "citation": {
                "file": "sim/src/server.rs",
                "start_line": 480,
                "end_line": 480,
                "snippet": "Path(id): Path<String>"
            }
        }]);
        let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
        assert!(matches!(
            fragment.validate(),
            Err(FragmentError::MissingField { ref field }) if field == "parameters[0].pattern"
        ));
    }
}
