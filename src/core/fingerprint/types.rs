use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Current structural fingerprint format version.
pub const FINGERPRINT_VERSION: u32 = 1;

/// Optional precomputed fingerprint sidecar filename, read next to a spec in
/// the port profile so version skew can be exercised and future versions can
/// be supplied explicitly.
pub const FINGERPRINT_FILENAME: &str = "fingerprint.json";

/// Maximum schema nesting followed before recording a truncation marker.
/// Mirrors the change diff's `MAX_SCHEMA_DEPTH` convention.
pub const MAX_FINGERPRINT_DEPTH: usize = 32;

/// Fields ignored by the fingerprint wherever they appear.
pub const PROSE_FIELDS: &[&str] = &[
    "summary",
    "description",
    "example",
    "examples",
    "externalDocs",
    "tags",
    "title",
    "$schema",
    "$id",
    "$comment",
];

/// Canonical structural fields compared by the fingerprint.
pub const STRUCTURAL_FIELDS: &[&str] = &[
    "paths",
    "path_item_refs",
    "methods",
    "operationId",
    "parameters.name",
    "parameters.in",
    "parameters.required",
    "parameters.schema",
    "request_body.required",
    "responses.status",
    "responses.headers",
    "content_types",
    "security",
    "schema.boolean",
    "schema.type",
    "schema.format",
    "schema.enum",
    "schema.pattern",
    "schema.bounds",
    "schema.uniqueItems",
    "schema.nullable",
    "schema.default",
    "schema.additionalProperties",
    "schema.required",
    "schema.items",
    "schema.properties",
    "schema.$ref",
    "schema.const",
    "schema.oneOf",
    "schema.anyOf",
    "schema.allOf",
    "schema.not",
    "schema.patternProperties",
    "schema.prefixItems",
    "schema.discriminator",
    "schema.xml",
    "schema.x-fingerprint-unsupported",
    "schema.x-fingerprint-truncated",
    "schema.x-fingerprint-truncated-sha256",
];

/// HTTP method keys recognized in an OpenAPI `paths` object, in canonical
/// order.
pub(super) const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// One field-level changelog entry for a fingerprint version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FingerprintChangelogEntry {
    /// Version this entry describes.
    pub version: u32,
    /// Structural fields added in this version.
    pub added: &'static [&'static str],
    /// Structural fields removed in this version.
    pub removed: &'static [&'static str],
    /// Structural fields whose definition changed in this version.
    pub redefined: &'static [&'static str],
    /// Short human note.
    pub note: &'static str,
}

/// Version metadata: current version, canonical field split, and field
/// changelog. Skew failures use the changelog to name changed fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FingerprintVersionMetadata {
    /// Current emitted version.
    pub version: u32,
    /// Structural fields compared by this version.
    pub structural_fields: &'static [&'static str],
    /// Prose fields ignored by this version.
    pub prose_fields: &'static [&'static str],
    /// Versioned field changelog.
    pub changelog: &'static [FingerprintChangelogEntry],
}

/// Field changelog across fingerprint versions.
///
/// Version 2 is reserved in this changelog so version-skew diagnostics can
/// name concrete changed fields and be exercised end-to-end before a v2
/// emitter exists; this release only emits version 1.
pub const FINGERPRINT_CHANGELOG: &[FingerprintChangelogEntry] = &[
    FingerprintChangelogEntry {
        version: 1,
        added: STRUCTURAL_FIELDS,
        removed: &[],
        redefined: &[],
        note: "initial versioned structural fingerprint; prose fields are ignored",
    },
    FingerprintChangelogEntry {
        version: 2,
        added: &["operation.deprecated"],
        removed: &[],
        redefined: &[],
        note: "reserved next version for skew diagnostics; adds operation.deprecated (schema readOnly/writeOnly/deprecated are already retained under x-fingerprint-unsupported in v1); not emitted by this release",
    },
];

/// Return the version metadata for the current fingerprint implementation.
#[must_use]
pub const fn version_metadata() -> FingerprintVersionMetadata {
    FingerprintVersionMetadata {
        version: FINGERPRINT_VERSION,
        structural_fields: STRUCTURAL_FIELDS,
        prose_fields: PROSE_FIELDS,
        changelog: FINGERPRINT_CHANGELOG,
    }
}

/// Describe the fields that changed between two fingerprint versions, using
/// the version changelog. Unknown versions are named explicitly rather than
/// silently treated as equal.
#[must_use]
pub fn changed_fields_between(from: u32, to: u32) -> String {
    if from == to {
        return "none".to_owned();
    }
    let low = from.min(to);
    let high = from.max(to);
    let mut parts = Vec::new();
    for version in (low + 1)..=high {
        match FINGERPRINT_CHANGELOG
            .iter()
            .find(|entry| entry.version == version)
        {
            Some(entry) => {
                if !entry.added.is_empty() {
                    parts.push(format!("v{version} added: {}", entry.added.join(", ")));
                }
                if !entry.removed.is_empty() {
                    parts.push(format!("v{version} removed: {}", entry.removed.join(", ")));
                }
                if !entry.redefined.is_empty() {
                    parts.push(format!(
                        "v{version} redefined: {}",
                        entry.redefined.join(", ")
                    ));
                }
            }
            None => parts.push(format!("v{version}: no changelog entry")),
        }
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join("; ")
    }
}

/// Structural shape of one JSON Schema / OpenAPI schema object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SchemaShape {
    /// Local or external `$ref` target, kept by name.
    #[serde(rename = "$ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// JSON Schema boolean schema (`true`/`false`), when the input is not an
    /// object.
    #[serde(rename = "boolean", default, skip_serializing_if = "Option::is_none")]
    pub boolean_schema: Option<bool>,
    /// Canonical sorted type set.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub schema_type: Option<Vec<String>>,
    /// Format spelling (`int64`, `uuid`, ...); structural.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Enum values in canonical serialized order.
    #[serde(rename = "enum", default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<Vec<Value>>,
    /// Regular-expression pattern.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Numeric/length/property-count bounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<Value>,
    /// Maximum bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<Value>,
    /// Exclusive minimum bound.
    #[serde(
        rename = "exclusiveMinimum",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub exclusive_minimum: Option<Value>,
    /// Exclusive maximum bound.
    #[serde(
        rename = "exclusiveMaximum",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub exclusive_maximum: Option<Value>,
    /// Multiple-of bound.
    #[serde(
        rename = "multipleOf",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub multiple_of: Option<Value>,
    /// Minimum string length.
    #[serde(rename = "minLength", default, skip_serializing_if = "Option::is_none")]
    pub min_length: Option<Value>,
    /// Maximum string length.
    #[serde(rename = "maxLength", default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<Value>,
    /// Minimum array items.
    #[serde(rename = "minItems", default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<Value>,
    /// Maximum array items.
    #[serde(rename = "maxItems", default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<Value>,
    /// Minimum object properties.
    #[serde(
        rename = "minProperties",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub min_properties: Option<Value>,
    /// Maximum object properties.
    #[serde(
        rename = "maxProperties",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub max_properties: Option<Value>,
    /// Whether array items must be unique.
    #[serde(
        rename = "uniqueItems",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub unique_items: Option<bool>,
    /// OpenAPI 3.0 `nullable` flag; structural.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nullable: Option<bool>,
    /// Default value when the field is omitted; structural.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// Additional properties policy (boolean or nested schema).
    #[serde(
        rename = "additionalProperties",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub additional_properties: Option<AdditionalProperties>,
    /// Required property names, sorted as a set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<Vec<String>>,
    /// Array item schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<SchemaShape>>,
    /// Object properties, sorted by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, SchemaShape>,
    /// `const` value, when present.
    #[serde(rename = "const", default, skip_serializing_if = "Option::is_none")]
    pub const_value: Option<Value>,
    /// `oneOf` branches, in canonical order.
    #[serde(rename = "oneOf", default, skip_serializing_if = "Vec::is_empty")]
    pub one_of: Vec<SchemaShape>,
    /// `anyOf` branches, in canonical order.
    #[serde(rename = "anyOf", default, skip_serializing_if = "Vec::is_empty")]
    pub any_of: Vec<SchemaShape>,
    /// `allOf` branches, in canonical order.
    #[serde(rename = "allOf", default, skip_serializing_if = "Vec::is_empty")]
    pub all_of: Vec<SchemaShape>,
    /// `not` subschema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not: Option<Box<SchemaShape>>,
    /// `patternProperties` schemas, sorted by pattern.
    #[serde(
        rename = "patternProperties",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub pattern_properties: BTreeMap<String, SchemaShape>,
    /// `prefixItems` schemas, in canonical order.
    #[serde(rename = "prefixItems", default, skip_serializing_if = "Vec::is_empty")]
    pub prefix_items: Vec<SchemaShape>,
    /// OpenAPI `discriminator` object, canonicalized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discriminator: Option<Value>,
    /// OpenAPI `xml` metadata object, canonicalized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xml: Option<Value>,
    /// Unrecognized schema keywords retained verbatim so they cannot drift
    /// silently.
    #[serde(
        rename = "x-fingerprint-unsupported",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub unsupported: BTreeMap<String, Value>,
    /// Set when traversal stopped at [`MAX_FINGERPRINT_DEPTH`].
    #[serde(
        rename = "x-fingerprint-truncated",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub truncated: Option<bool>,
    /// SHA-256 of the canonical subtree beyond the depth cap, so two
    /// truncated shapes are only equal when their hidden subtrees are equal.
    #[serde(
        rename = "x-fingerprint-truncated-sha256",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub truncated_sha256: Option<String>,
}

impl SchemaShape {
    /// Every direct subschema, whatever keyword holds it.
    pub(crate) fn children(&self) -> impl Iterator<Item = &Self> {
        let additional = match &self.additional_properties {
            Some(AdditionalProperties::Schema(schema)) => Some(schema.as_ref()),
            _ => None,
        };
        self.items
            .as_deref()
            .into_iter()
            .chain(self.not.as_deref())
            .chain(additional)
            .chain(self.properties.values())
            .chain(self.pattern_properties.values())
            .chain(&self.one_of)
            .chain(&self.any_of)
            .chain(&self.all_of)
            .chain(&self.prefix_items)
    }

    pub(super) fn bounds_value(&self) -> BTreeMap<&'static str, Value> {
        let mut bounds = BTreeMap::new();
        let fields: [(&'static str, Option<&Value>); 11] = [
            ("minimum", self.minimum.as_ref()),
            ("maximum", self.maximum.as_ref()),
            ("exclusiveMinimum", self.exclusive_minimum.as_ref()),
            ("exclusiveMaximum", self.exclusive_maximum.as_ref()),
            ("multipleOf", self.multiple_of.as_ref()),
            ("minLength", self.min_length.as_ref()),
            ("maxLength", self.max_length.as_ref()),
            ("minItems", self.min_items.as_ref()),
            ("maxItems", self.max_items.as_ref()),
            ("minProperties", self.min_properties.as_ref()),
            ("maxProperties", self.max_properties.as_ref()),
        ];
        for (name, value) in fields {
            if let Some(value) = value {
                bounds.insert(name, value.clone());
            }
        }
        bounds
    }
}

/// `additionalProperties` may be a boolean or a nested schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AdditionalProperties {
    /// `additionalProperties: true|false`.
    Bool(bool),
    /// `additionalProperties: { ... }`.
    Schema(Box<SchemaShape>),
}

/// One parameter of an operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParameterFingerprint {
    /// Parameter name.
    pub name: String,
    /// Parameter location (`in`).
    #[serde(rename = "in")]
    pub location: String,
    /// Whether the parameter is required.
    pub required: bool,
    /// Parameter schema shape.
    pub schema: SchemaShape,
}

/// Request body of an operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestBodyFingerprint {
    /// Whether the request body is required.
    pub required: bool,
    /// Content types (lowercase) mapped to schema shapes.
    pub content: BTreeMap<String, SchemaShape>,
}

/// Structural shape of one SSE event inside `x-nasca-sse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SseEventFingerprint {
    /// Optional payload schema shape (`$ref` or inline).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<SchemaShape>,
    /// Whether observing this event ends the logical stream.
    #[serde(default, skip_serializing_if = "is_false")]
    pub terminal: bool,
    /// Whether observing this event resets monotonic ID tracking.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reset: bool,
}

/// Canonical prose-free structural fingerprint of `x-nasca-sse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseStreamFingerprint {
    /// Event ID ordering guarantee (`"none"` or `"monotonic"`).
    #[serde(rename = "idOrdering", default)]
    pub id_ordering: String,
    /// Whether `Last-Event-ID` reconnect is supported.
    #[serde(
        rename = "lastEventIdReconnect",
        default,
        skip_serializing_if = "is_false"
    )]
    pub last_event_id_reconnect: bool,
    /// Optional heartbeat comment template.
    #[serde(
        rename = "heartbeatComment",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub heartbeat_comment: Option<String>,
    /// Declared events keyed by name (sorted canonically).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, SseEventFingerprint>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_false(value: &bool) -> bool {
    !*value
}

/// One response of an operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseFingerprint {
    /// Status code or `default`.
    pub status: String,
    /// Response headers mapped to their schema shapes.
    pub headers: BTreeMap<String, SchemaShape>,
    /// Content types (lowercase) mapped to schema shapes.
    pub content: BTreeMap<String, SchemaShape>,
    /// Canonical prose-free SSE stream contract (`x-nasca-sse`), when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sse: Option<SseStreamFingerprint>,
}

/// One operation view of the contract fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationFingerprint {
    /// Uppercase HTTP method.
    pub method: String,
    /// Route path.
    pub path: String,
    /// `operationId`, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// Parameters sorted by `(in, name)`.
    pub parameters: Vec<ParameterFingerprint>,
    /// Request body, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body: Option<RequestBodyFingerprint>,
    /// Responses sorted by status.
    pub responses: Vec<ResponseFingerprint>,
    /// Effective security requirements, canonicalized and sorted.
    pub security: Vec<BTreeMap<String, Vec<String>>>,
}

impl OperationFingerprint {
    /// `METHOD /path` key used by briefs and reports.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// Structural shape of one `components.securitySchemes` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SecuritySchemeFingerprint {
    /// OpenAPI security scheme `type` (`apiKey`, `http`, `oauth2`, `openIdConnect`, ...).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub scheme_type: Option<String>,
    /// OpenAPI HTTP auth `scheme` (`bearer`, `basic`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    /// OpenAPI `apiKey` location (`header`, `cookie`, `query`).
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// OpenAPI `apiKey` parameter name (header, cookie, or query name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// OpenAPI `bearerFormat`, when present.
    #[serde(
        rename = "bearerFormat",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub bearer_format: Option<String>,
    /// OpenAPI `openIdConnectUrl`, when present.
    #[serde(
        rename = "openIdConnectUrl",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub open_id_connect_url: Option<String>,
    /// OpenAPI `flows`, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flows: Option<Value>,
}

/// Versioned structural fingerprint document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintDocument {
    /// Fingerprint format version (`1` today).
    pub fingerprint: u32,
    /// Operations sorted by `(method, path)`.
    pub operations: Vec<OperationFingerprint>,
    /// Component schemas sorted by name.
    pub schemas: BTreeMap<String, SchemaShape>,
    /// Path-item `$ref` targets keyed by raw path, so path-item indirection
    /// cannot drift silently even when the referenced operations are equal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub path_item_refs: BTreeMap<String, String>,
    /// Component security schemes sorted by name (omitted when empty so
    /// existing contracts without `securitySchemes` serialize identically).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub security_schemes: BTreeMap<String, SecuritySchemeFingerprint>,
}

impl FingerprintDocument {
    /// Deterministic pretty JSON serialization (sorted maps and arrays).
    ///
    /// # Errors
    ///
    /// Returns a serde error only if serialization fails.
    pub fn to_canonical_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Per-operation view keyed by `METHOD /path`, suitable for brief
    /// acceptance checklists.
    #[must_use]
    pub fn per_operation_view(&self) -> BTreeMap<String, &OperationFingerprint> {
        self.operations
            .iter()
            .map(|operation| (operation.key(), operation))
            .collect()
    }

    /// Look up one operation by method and path.
    #[must_use]
    pub fn operation(&self, method: &str, path: &str) -> Option<&OperationFingerprint> {
        let method = method.to_ascii_uppercase();
        self.operations
            .iter()
            .find(|operation| operation.method == method && operation.path == path)
    }
}

/// Classification of one fingerprint delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FingerprintDeltaClass {
    /// Present only in the newer (port) fingerprint.
    Added,
    /// Present only in the older (original) fingerprint.
    Missing,
    /// Present on both sides with a structural difference.
    Changed,
}

/// Likely schema rename hint attached to a remove+add pair.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LikelyRename {
    /// Removed schema name.
    pub from: String,
    /// Added schema name.
    pub to: String,
}

/// One structural delta between two fingerprints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintDelta {
    /// Stable machine-readable delta kind.
    pub kind: String,
    /// Added / missing / changed classification.
    pub class: FingerprintDeltaClass,
    /// Canonical RFC 6901 pointer (or operation pointer) of the delta.
    pub pointer: String,
    /// HTTP method, for operation-scoped deltas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Route path, for operation-scoped deltas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Older value/description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Newer value/description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Likely rename hint when this delta is half of a remove+add pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub likely_rename: Option<LikelyRename>,
}

/// Convenience helper for tests and future briefs: build a minimal JSON
/// value for a fingerprint document (same as serde serialization).
#[must_use]
pub fn to_json(document: &FingerprintDocument) -> Value {
    serde_json::to_value(document).unwrap_or_else(|_| json!({}))
}
