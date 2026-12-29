use crate::core::citation::SourceKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::enums::{FragmentError, FragmentKind};
use super::route::{
    is_false, require_nonempty, validate_kind_task_id, validate_property_map,
    validate_unnamed_items,
};
use super::types::{Citation, Cited, Constraints, SchemaType};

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

pub(super) const fn object_type() -> SchemaType {
    SchemaType::Object
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
pub(super) fn is_object_type(schema_type: &SchemaType) -> bool {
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

/// Where an `api_key` security credential is transmitted (`in` in OpenAPI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyLocation {
    /// Transmitted in an HTTP header (default when omitted).
    #[default]
    Header,
    /// Transmitted in an HTTP cookie.
    Cookie,
    /// Transmitted in a URL query parameter.
    Query,
}

impl ApiKeyLocation {
    /// Stable OpenAPI spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Cookie => "cookie",
            Self::Query => "query",
        }
    }

    /// Parse an OpenAPI `apiKey` location (`in`) spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "header" => Ok(Self::Header),
            "cookie" => Ok(Self::Cookie),
            "query" => Ok(Self::Query),
            other => Err(FragmentError::InvalidApiKeyLocation {
                value: other.to_owned(),
            }),
        }
    }
}

/// Security requirement with its own citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityDraft {
    /// Security scheme type (e.g. `bearer`, `api_key`).
    pub scheme: String,
    /// Security scheme name (e.g. `operatorPasscode`).
    pub name: String,
    /// Optional `api_key` credential location (`in` in OpenAPI: `header`,
    /// `cookie`, or `query`). Defaults to `header` (or `cookie` when
    /// `cookie_name` is set and `location` is omitted).
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub location: Option<ApiKeyLocation>,
    /// Optional `apiKey` header name override (for example `X-API-Key` when
    /// the scheme component is named `operatorPasscode`). When absent, the
    /// emitter falls back to [`Self::name`] as the header name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    /// Optional `apiKey` cookie name override (for example `identity_session`
    /// when `in: cookie`). When absent, the emitter falls back to
    /// [`Self::name`] as the cookie name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie_name: Option<String>,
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

    /// Effective `api_key` location (`in`).
    #[must_use]
    pub const fn effective_location(&self) -> ApiKeyLocation {
        match self.location {
            Some(location) => location,
            None if self.cookie_name.is_some() => ApiKeyLocation::Cookie,
            None => ApiKeyLocation::Header,
        }
    }

    /// Effective parameter/header/cookie name emitted for an `api_key` scheme.
    #[must_use]
    pub fn effective_key_name(&self) -> &str {
        match self.effective_location() {
            ApiKeyLocation::Cookie => self.cookie_name.as_deref().unwrap_or(&self.name),
            ApiKeyLocation::Header => self.header_name.as_deref().unwrap_or(&self.name),
            ApiKeyLocation::Query => &self.name,
        }
    }

    /// Validate this security requirement at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        require_nonempty(&format!("{pointer}.scheme"), &self.scheme)?;
        Self::parse_scheme(&self.scheme)?;
        require_nonempty(&format!("{pointer}.name"), &self.name)?;
        if let Some(header_name) = &self.header_name {
            require_nonempty(&format!("{pointer}.header_name"), header_name)?;
        }
        if let Some(cookie_name) = &self.cookie_name {
            require_nonempty(&format!("{pointer}.cookie_name"), cookie_name)?;
        }
        if self.scheme != "api_key" {
            if self.location.is_some() {
                return Err(FragmentError::InvalidSecurityField {
                    pointer: pointer.to_owned(),
                    reason: "`in` (location) is only valid for api_key schemes".to_owned(),
                });
            }
            if self.cookie_name.is_some() {
                return Err(FragmentError::InvalidSecurityField {
                    pointer: pointer.to_owned(),
                    reason: "`cookie_name` is only valid for api_key schemes".to_owned(),
                });
            }
        } else {
            match (
                self.location,
                self.header_name.is_some(),
                self.cookie_name.is_some(),
            ) {
                (Some(ApiKeyLocation::Cookie), true, _) => {
                    return Err(FragmentError::InvalidSecurityField {
                        pointer: pointer.to_owned(),
                        reason: "cannot combine `in: cookie` with `header_name`".to_owned(),
                    });
                }
                (Some(ApiKeyLocation::Header), _, true) => {
                    return Err(FragmentError::InvalidSecurityField {
                        pointer: pointer.to_owned(),
                        reason: "cannot combine `in: header` with `cookie_name`".to_owned(),
                    });
                }
                (Some(ApiKeyLocation::Query), true, _) | (Some(ApiKeyLocation::Query), _, true) => {
                    return Err(FragmentError::InvalidSecurityField {
                        pointer: pointer.to_owned(),
                        reason: "cannot combine `in: query` with `header_name` or `cookie_name`"
                            .to_owned(),
                    });
                }
                (None, true, true) => {
                    return Err(FragmentError::InvalidSecurityField {
                        pointer: pointer.to_owned(),
                        reason: "cannot combine `header_name` and `cookie_name`".to_owned(),
                    });
                }
                _ => {}
            }
        }
        self.citation.validate_at(&format!("{pointer}.citation"))
    }
}

/// Request body with a `$ref` schema name, inline object fields, or array `items`.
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
    /// The entry of a request body that is a JSON array, instead of
    /// `schema_ref` and `properties`. It is a `schema_ref` or an inline shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<PropertyDraft>>,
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
        if !self.has_schema() {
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
    /// Optional Server-Sent Events (SSE) stream contract when `content_type`
    /// is `text/event-stream` (issue #222).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sse: Option<crate::core::sse_contract::SseStreamDraft>,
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
        validate_property_map(&self.properties, pointer)?;
        if let Some(sse) = &self.sse {
            let is_sse = self
                .content_type
                .as_deref()
                .is_some_and(crate::core::sse_contract::is_event_stream_media_type);
            if !is_sse {
                return Err(FragmentError::InvalidSseContract {
                    pointer: format!("{pointer}.sse"),
                    reason: "requires response content_type media type text/event-stream"
                        .to_owned(),
                });
            }
            sse.validate_at(&format!("{pointer}.sse"))?;
        }
        Ok(())
    }
}
