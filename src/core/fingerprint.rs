//! Versioned structural fingerprint of an assembled OpenAPI 3.1 contract
//! (issue #138).
//!
//! The fingerprint is the single shared definition of what is **structural**
//! versus **prose** for a contract:
//!
//! - **Prose (ignored):** `summary`, `description`, `example`/`examples`,
//!   `externalDocs`, `tags`, `title`, `$schema`, `$id`, and `$comment` — the
//!   exact list is [`PROSE_FIELDS`].
//! - **Structural (compared):** paths, path-item `$ref` targets, methods,
//!   `operationId`, parameter name/in/required/schema, request-body required,
//!   response statuses/headers, content types, security requirements, and
//!   schema boolean/type/format/enum/pattern/bounds/`uniqueItems`/`nullable`/
//!   `default`/`additionalProperties`/`required`/`items`/`properties`/`$ref`/
//!   `const`/`oneOf`/`anyOf`/`allOf`/`not`/`patternProperties`/`prefixItems`/
//!   `discriminator`/`xml` plus retained unsupported keywords and depth-cap
//!   truncation markers — the exact list is [`STRUCTURAL_FIELDS`].
//!
//! Names are structural: a schema rename appears as a remove+add pair, never
//! as a silent rename. `format`, `default`, and `nullable` are structural
//! because they change wire behavior.
//!
//! The document is versioned with `"fingerprint": 1` and ordered
//! deterministically (`BTreeMap`s and sorted vectors) so two runs over the
//! same contract serialize byte-identically. Comparisons across fingerprint
//! versions are detectable; [`changed_fields_between`] names the fields that
//! changed between two versions from [`FINGERPRINT_CHANGELOG`].
//!
//! Core-purity note: this module is a pure decision module with no filesystem,
//! network, or process I/O. It imports only dependency-free helper functions
//! from `crate::io::pointer` (JSON-pointer escaping/spelling) and
//! `crate::io::sha256` (in-memory hashing); neither performs I/O.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::bundle::member;
use crate::io::pointer::{
    append_token, escape_token, route_pointer, schema_pointer, unescape_token,
};
use crate::io::sha256::sha256_hex;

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
const HTTP_METHODS: [&str; 8] = [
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

    fn bounds_value(&self) -> BTreeMap<&'static str, Value> {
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

/// One response of an operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseFingerprint {
    /// Status code or `default`.
    pub status: String,
    /// Response headers mapped to their schema shapes.
    pub headers: BTreeMap<String, SchemaShape>,
    /// Content types (lowercase) mapped to schema shapes.
    pub content: BTreeMap<String, SchemaShape>,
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

/// Build the structural fingerprint of an assembled OpenAPI 3.1 contract.
#[must_use]
pub fn fingerprint(contract: &Value) -> FingerprintDocument {
    let mut operations = Vec::new();
    let mut path_item_refs = BTreeMap::new();
    if let Some(paths) = contract.get("paths").and_then(Value::as_object) {
        for (path, raw_item) in paths {
            if !raw_item.is_object() {
                continue;
            }
            if let Some(reference) = raw_item.get("$ref").and_then(Value::as_str) {
                path_item_refs.insert(path.clone(), reference.to_owned());
            }
            let item = path_item_layers(contract, raw_item);
            for method in HTTP_METHODS {
                if let Some(operation) = path_item_member(&item, method) {
                    let shared = path_item_member(&item, "parameters");
                    operations.push(extract_operation(contract, shared, method, path, operation));
                }
            }
        }
    }
    operations.sort_by(|left, right| {
        left.method
            .cmp(&right.method)
            .then_with(|| left.path.cmp(&right.path))
    });

    let schemas = contract
        .get("components")
        .and_then(|components| components.get("schemas"))
        .and_then(Value::as_object)
        .map(|schemas| {
            schemas
                .iter()
                .map(|(name, schema)| (name.clone(), extract_schema(schema, 0)))
                .collect()
        })
        .unwrap_or_default();

    FingerprintDocument {
        fingerprint: FINGERPRINT_VERSION,
        operations,
        schemas,
        path_item_refs,
    }
}

fn extract_operation(
    contract: &Value,
    path_parameters: Option<&Value>,
    method: &str,
    path: &str,
    operation: &Value,
) -> OperationFingerprint {
    let operation = resolve_local_ref(contract, operation, 0);
    let operation_id = operation
        .get("operationId")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut parameters: BTreeMap<(String, String), ParameterFingerprint> = BTreeMap::new();
    for source in [path_parameters, operation.get("parameters")] {
        if let Some(array) = source.and_then(Value::as_array) {
            for parameter in array {
                let parameter = resolve_local_ref(contract, parameter, 0);
                let extracted = extract_parameter(contract, parameter);
                parameters.insert(
                    (extracted.location.clone(), extracted.name.clone()),
                    extracted,
                );
            }
        }
    }

    let request_body = operation
        .get("requestBody")
        .map(|body| extract_request_body(contract, body));

    let mut responses_map: BTreeMap<String, ResponseFingerprint> = BTreeMap::new();
    if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
        for (status, response) in responses {
            responses_map.insert(status.clone(), extract_response(contract, status, response));
        }
    }

    let security_source = operation
        .get("security")
        .or_else(|| contract.get("security"));
    let security = canonical_security(security_source);

    OperationFingerprint {
        method: method.to_ascii_uppercase(),
        path: path.to_owned(),
        operation_id,
        parameters: parameters.into_values().collect(),
        request_body,
        responses: responses_map.into_values().collect(),
        security,
    }
}

fn extract_parameter(_contract: &Value, parameter: &Value) -> ParameterFingerprint {
    let name = parameter
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let location = parameter
        .get("in")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let required = parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let schema = parameter
        .get("schema")
        .map(|schema| extract_schema(schema, 0))
        .unwrap_or_default();
    ParameterFingerprint {
        name,
        location,
        required,
        schema,
    }
}

fn extract_request_body(contract: &Value, body: &Value) -> RequestBodyFingerprint {
    let body = resolve_local_ref(contract, body, 0);
    let required = body
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let content = extract_content(contract, body.get("content"));
    RequestBodyFingerprint { required, content }
}

fn extract_response(contract: &Value, status: &str, response: &Value) -> ResponseFingerprint {
    let response = resolve_local_ref(contract, response, 0);
    let mut headers = BTreeMap::new();
    if let Some(map) = response.get("headers").and_then(Value::as_object) {
        for (name, header) in map {
            let header = resolve_local_ref(contract, header, 0);
            let schema = header
                .get("schema")
                .map(|schema| extract_schema(schema, 0))
                .unwrap_or_default();
            // HTTP header names are case-insensitive; compare them in one
            // canonical lowercase spelling.
            headers.insert(name.to_ascii_lowercase(), schema);
        }
    }
    let content = extract_content(contract, response.get("content"));
    ResponseFingerprint {
        status: status.to_owned(),
        headers,
        content,
    }
}

fn extract_content(contract: &Value, content: Option<&Value>) -> BTreeMap<String, SchemaShape> {
    let mut result = BTreeMap::new();
    if let Some(map) = content.and_then(Value::as_object) {
        for (media_type, entry) in map {
            let entry = resolve_local_ref(contract, entry, 0);
            let schema = entry
                .get("schema")
                .map(|schema| extract_schema(schema, 0))
                .unwrap_or_default();
            result.insert(normalize_media_type(media_type), schema);
        }
    }
    result
}

pub(crate) fn normalize_media_type(media_type: &str) -> String {
    let mut parts = media_type.split(';');
    let essence = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let mut parameters: Vec<String> = Vec::new();
    for parameter in parts {
        let parameter = parameter.trim();
        if parameter.is_empty() {
            continue;
        }
        let (name, value) = parameter
            .split_once('=')
            .map_or((parameter, ""), |(name, value)| (name, value));
        let mut normalized = name.trim().to_ascii_lowercase();
        if parameter.contains('=') {
            normalized.push('=');
            normalized.push_str(value.trim());
        }
        parameters.push(normalized);
    }
    parameters.sort();
    let mut out = essence;
    for parameter in parameters {
        out.push(';');
        out.push_str(&parameter);
    }
    out
}

/// The parts of a contract that [`fingerprint`] reads for some operations.
#[derive(Debug, Default)]
pub(crate) struct SeenParts<'a> {
    /// The schemas that operations use.
    pub schemas: Vec<&'a Value>,
    /// Values whose `$ref` was followed, and nothing else in them read.
    pub holders: Vec<&'a Value>,
    /// The path items, and what the holders' references lead to.
    pub read: Vec<&'a Value>,
    /// The operations.
    pub operations: Vec<&'a Value>,
    /// The operations of the same path items that were not asked for.
    pub others: Vec<&'a Value>,
}

impl<'a> SeenParts<'a> {
    /// [`resolve_local_ref`], noting the steps.
    fn resolve(&mut self, contract: &'a Value, mut value: &'a Value) -> &'a Value {
        let mut depth = 0;
        while depth <= 8
            && let Some(next) = local_ref_target(contract, value)
        {
            self.holders.push(value);
            self.read.push(next);
            value = next;
            depth += 1;
        }
        value
    }

    fn content(&mut self, contract: &'a Value, content: Option<&'a Value>) {
        // A later entry replaces an earlier one of the same key.
        let mut schemas = BTreeMap::new();
        for (media, entry) in content.and_then(Value::as_object).into_iter().flatten() {
            let entry = self.resolve(contract, entry);
            schemas.insert(normalize_media_type(media), entry.get("schema"));
        }
        self.schemas.extend(schemas.into_values().flatten());
    }

    fn operation(
        &mut self,
        contract: &'a Value,
        path_parameters: Option<&'a Value>,
        operation: &'a Value,
    ) {
        let operation = self.resolve(contract, operation);
        let mut parameters = BTreeMap::new();
        for source in [path_parameters, operation.get("parameters")] {
            for parameter in source.and_then(Value::as_array).into_iter().flatten() {
                let parameter = self.resolve(contract, parameter);
                let text = |key| parameter.get(key).and_then(Value::as_str).unwrap_or("");
                parameters.insert((text("in"), text("name")), parameter.get("schema"));
            }
        }
        self.schemas.extend(parameters.into_values().flatten());
        if let Some(body) = operation.get("requestBody") {
            let body = self.resolve(contract, body);
            self.content(contract, body.get("content"));
        }
        let responses = operation.get("responses").and_then(Value::as_object);
        for response in responses.into_iter().flat_map(|map| map.values()) {
            let response = self.resolve(contract, response);
            let mut headers = BTreeMap::new();
            let map = response.get("headers").and_then(Value::as_object);
            for (name, header) in map.into_iter().flatten() {
                let header = self.resolve(contract, header);
                headers.insert(name.to_ascii_lowercase(), header.get("schema"));
            }
            self.schemas.extend(headers.into_values().flatten());
            self.content(contract, response.get("content"));
        }
    }
}

/// What [`fingerprint`] reads for the operations that `wanted` picks by method
/// and path. It must take the same steps, so that nothing counts as read that is
/// not.
pub(crate) fn seen_parts(contract: &Value, wanted: impl Fn(&str, &str) -> bool) -> SeenParts<'_> {
    let mut seen = SeenParts::default();
    let paths = contract.get("paths").and_then(Value::as_object);
    for (path, raw_item) in paths.into_iter().flatten() {
        let item = path_item_layers(contract, raw_item);
        let mut any = false;
        for method in HTTP_METHODS {
            if let Some(operation) = path_item_member(&item, method) {
                if wanted(&method.to_ascii_uppercase(), path) {
                    any = true;
                    seen.operations.push(operation);
                    seen.operation(contract, path_item_member(&item, "parameters"), operation);
                } else {
                    seen.others.push(operation);
                }
            }
        }
        if any {
            // The reference of the last layer is not followed.
            let (_, holders) = item.split_last().unwrap_or((&raw_item, &[]));
            seen.holders.extend(holders);
            seen.read.extend(&item);
        }
    }
    seen
}

fn canonical_security(security: Option<&Value>) -> Vec<BTreeMap<String, Vec<String>>> {
    let Some(array) = security.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut requirements: Vec<BTreeMap<String, Vec<String>>> = array
        .iter()
        .filter_map(Value::as_object)
        .map(|requirement| {
            requirement
                .iter()
                .map(|(scheme, scopes)| {
                    let mut scopes: Vec<String> = scopes
                        .as_array()
                        .map(|scopes| {
                            scopes
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    scopes.sort();
                    scopes.dedup();
                    (scheme.clone(), scopes)
                })
                .collect()
        })
        .collect();
    requirements.sort_by(|left, right| {
        canonical_value(&serde_json::to_value(left).unwrap_or(Value::Null)).cmp(&canonical_value(
            &serde_json::to_value(right).unwrap_or(Value::Null),
        ))
    });
    requirements
}

pub(crate) fn extract_schema(value: &Value, depth: usize) -> SchemaShape {
    if depth > MAX_FINGERPRINT_DEPTH {
        let canonical = canonical_value(value);
        return SchemaShape {
            truncated: Some(true),
            truncated_sha256: Some(sha256_hex(canonical.as_bytes())),
            ..SchemaShape::default()
        };
    }
    if let Value::Bool(boolean) = value {
        return SchemaShape {
            boolean_schema: Some(*boolean),
            ..SchemaShape::default()
        };
    }
    let Some(map) = value.as_object() else {
        return SchemaShape::default();
    };
    let reference = map.get("$ref").and_then(Value::as_str).map(str::to_owned);
    let schema_type = map.get("type").and_then(|value| match value {
        Value::String(single) => Some(vec![single.clone()]),
        Value::Array(types) => {
            let mut types: Vec<String> = types
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            types.sort();
            types.dedup();
            Some(types)
        }
        _ => None,
    });
    let format = map.get("format").and_then(Value::as_str).map(str::to_owned);
    let enum_values = map.get("enum").and_then(Value::as_array).map(|values| {
        let mut values = values.clone();
        values.sort_by_key(canonical_value);
        values
    });
    let pattern = map
        .get("pattern")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let nullable = map.get("nullable").and_then(Value::as_bool);
    let default = map.get("default").cloned();
    let const_value = map.get("const").cloned();
    let additional_properties = map
        .get("additionalProperties")
        .and_then(|value| match value {
            Value::Bool(boolean) => Some(AdditionalProperties::Bool(*boolean)),
            Value::Object(_) => Some(AdditionalProperties::Schema(Box::new(extract_schema(
                value,
                depth + 1,
            )))),
            _ => None,
        });
    let required = map
        .get("required")
        .and_then(Value::as_array)
        .map(|required| {
            let mut required: Vec<String> = required
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            required.sort();
            required.dedup();
            required
        });
    let required = required.filter(|required| !required.is_empty());
    let items = map
        .get("items")
        .filter(|items| items.is_object() || items.is_boolean())
        .map(|items| Box::new(extract_schema(items, depth + 1)));
    let properties = map
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| {
            properties
                .iter()
                .map(|(name, schema)| (name.clone(), extract_schema(schema, depth + 1)))
                .collect()
        })
        .unwrap_or_default();
    let schema_list = |key: &str| {
        map.get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item.is_object() || item.is_boolean())
                    .map(|item| extract_schema(item, depth + 1))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let one_of = schema_list("oneOf");
    let any_of = schema_list("anyOf");
    let all_of = schema_list("allOf");
    let prefix_items = schema_list("prefixItems");
    let not = map
        .get("not")
        .filter(|value| value.is_object() || value.is_boolean())
        .map(|value| Box::new(extract_schema(value, depth + 1)));
    let pattern_properties = map
        .get("patternProperties")
        .and_then(Value::as_object)
        .map(|properties| {
            properties
                .iter()
                .map(|(name, schema)| (name.clone(), extract_schema(schema, depth + 1)))
                .collect()
        })
        .unwrap_or_default();
    let discriminator = map.get("discriminator").cloned();
    let xml = map.get("xml").cloned();
    let mut unsupported = BTreeMap::new();
    for (key, value) in map {
        if !KNOWN_SCHEMA_KEYWORDS.contains(&key.as_str()) {
            unsupported.insert(key.clone(), value.clone());
        }
    }

    SchemaShape {
        reference,
        boolean_schema: None,
        schema_type,
        format,
        enum_values,
        pattern,
        minimum: map.get("minimum").cloned(),
        maximum: map.get("maximum").cloned(),
        exclusive_minimum: map.get("exclusiveMinimum").cloned(),
        exclusive_maximum: map.get("exclusiveMaximum").cloned(),
        multiple_of: map.get("multipleOf").cloned(),
        min_length: map.get("minLength").cloned(),
        max_length: map.get("maxLength").cloned(),
        min_items: map.get("minItems").cloned(),
        max_items: map.get("maxItems").cloned(),
        min_properties: map.get("minProperties").cloned(),
        max_properties: map.get("maxProperties").cloned(),
        unique_items: map.get("uniqueItems").and_then(Value::as_bool),
        nullable,
        default,
        additional_properties,
        required,
        items,
        properties,
        const_value,
        one_of,
        any_of,
        all_of,
        not,
        pattern_properties,
        prefix_items,
        discriminator,
        xml,
        unsupported,
        truncated: None,
        truncated_sha256: None,
    }
}

const KNOWN_SCHEMA_KEYWORDS: &[&str] = &[
    "$ref",
    "type",
    "format",
    "enum",
    "pattern",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minProperties",
    "maxProperties",
    "uniqueItems",
    "nullable",
    "default",
    "additionalProperties",
    "required",
    "items",
    "properties",
    "const",
    "oneOf",
    "anyOf",
    "allOf",
    "not",
    "patternProperties",
    "prefixItems",
    "discriminator",
    "xml",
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

pub(crate) fn resolve_local_ref<'a>(
    contract: &'a Value,
    value: &'a Value,
    depth: usize,
) -> &'a Value {
    if depth > 8 {
        return value;
    }
    match local_ref_target(contract, value) {
        Some(target) => resolve_local_ref(contract, target, depth + 1),
        None => value,
    }
}

/// How many `$ref`s of path items are followed one after the other. A contract
/// with more is refused, since what is behind them would go unread.
const MAX_PATH_ITEM_REFS: usize = 64;

/// `item` and what `next` leads to from it, one after the other. A loop ends
/// where it would begin again. Ends early when [`too_many_layers`].
pub(crate) fn layers<'a, T>(item: &'a T, next: impl Fn(&'a T) -> Option<&'a T>) -> Vec<&'a T> {
    let mut found = vec![item];
    let mut last = item;
    while found.len() <= MAX_PATH_ITEM_REFS + 1
        && let Some(layer) = next(last)
        && !found.iter().any(|seen| std::ptr::eq(*seen, layer))
    {
        found.push(layer);
        last = layer;
    }
    found
}

/// Whether [`layers`] ended before the last reference.
pub(crate) fn too_many_layers<T>(layers: &[T]) -> bool {
    layers.len() > MAX_PATH_ITEM_REFS + 1
}

/// Why a path whose item has [`too_many_layers`] is refused.
pub(crate) fn long_path_item(path: &str) -> String {
    format!("the path item of {path} leads through more than {MAX_PATH_ITEM_REFS} references")
}

/// Refuses a contract with a path item that cannot be read to its end.
pub(crate) fn check_path_items(contract: &Value) -> Result<(), String> {
    let paths = contract.get("paths").and_then(Value::as_object);
    for (path, item) in paths.into_iter().flatten() {
        if too_many_layers(&path_item_layers(contract, item)) {
            return Err(long_path_item(path));
        }
    }
    Ok(())
}

/// A path item and the items that its `$ref` leads to in this document, in that
/// order. OpenAPI 3.1 lets an item have members beside its `$ref`.
pub(crate) fn path_item_layers<'a>(contract: &'a Value, item: &'a Value) -> Vec<&'a Value> {
    layers(item, |layer| local_ref_target(contract, layer))
}

/// What a path item says under `key`, given its [`path_item_layers`]. A value of
/// the wrong shape, such as an empty `get:`, hides no later one.
pub(crate) fn path_item_member<'a>(layers: &[&'a Value], key: &str) -> Option<&'a Value> {
    path_item_place(layers, key).map(|(_, value)| value)
}

/// [`path_item_member`] with the index of its layer.
pub(crate) fn path_item_place<'a>(layers: &[&'a Value], key: &str) -> Option<(usize, &'a Value)> {
    let shaped = |value: &&Value| match key {
        "parameters" => value.is_array(),
        _ => value.is_object(),
    };
    let places: Vec<(usize, &Value)> = layers
        .iter()
        .enumerate()
        .filter_map(|(index, layer)| Some((index, layer.get(key)?)))
        .collect();
    member(&places, |(index, value)| {
        shaped(value).then_some((*index, *value))
    })
    .or_else(|| places.first().copied())
}

/// What the `$ref` of `value` leads to in this document.
fn local_ref_target<'a>(contract: &'a Value, value: &'a Value) -> Option<&'a Value> {
    let target = local_target(contract, value.get("$ref")?.as_str()?)?;
    (!std::ptr::eq(target, value)).then_some(target)
}

/// What a reference such as `#/components/schemas/Health` leads to.
pub(crate) fn local_target<'a>(contract: &'a Value, reference: &str) -> Option<&'a Value> {
    resolve_pointer(contract, reference.strip_prefix('#')?)
}

fn resolve_pointer<'a>(contract: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer.is_empty() {
        return Some(contract);
    }
    let rest = pointer.strip_prefix('/')?;
    let mut current = contract;
    for token in rest.split('/') {
        let token = unescape_token(token).ok()?;
        current = match current {
            Value::Object(map) => map.get(&token)?,
            Value::Array(items) => items.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn canonical_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

fn bounded_value(value: &Value) -> String {
    let text = canonical_value(value);
    if text.chars().count() <= 240 {
        text
    } else {
        let mut truncated: String = text.chars().take(240).collect();
        truncated.push_str("...");
        truncated
    }
}

fn shape_json(shape: &SchemaShape) -> String {
    bounded_value(&serde_json::to_value(shape).unwrap_or(Value::Null))
}

fn option_json(value: Option<&Value>) -> String {
    value.map_or_else(|| "(absent)".to_owned(), bounded_value)
}

fn option_string(value: Option<&str>) -> String {
    value.map_or_else(|| "(none)".to_owned(), str::to_owned)
}

fn delta(
    kind: impl Into<String>,
    class: FingerprintDeltaClass,
    pointer: impl Into<String>,
) -> FingerprintDelta {
    FingerprintDelta {
        kind: kind.into(),
        class,
        pointer: pointer.into(),
        method: None,
        path: None,
        before: None,
        after: None,
        likely_rename: None,
    }
}

fn with_operation(mut delta: FingerprintDelta, method: &str, path: &str) -> FingerprintDelta {
    delta.method = Some(method.to_owned());
    delta.path = Some(path.to_owned());
    delta
}

/// Diff two structural fingerprints into deterministic deltas.
///
/// A schema rename is never collapsed: it surfaces as a `schema_removed`
/// (missing) plus `schema_added` (added) pair, both carrying a
/// [`LikelyRename`] hint when their shapes match.
#[must_use]
pub fn diff_fingerprints(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
) -> Vec<FingerprintDelta> {
    let mut deltas = Vec::new();
    let renames = schema_renames(from, to);
    diff_path_item_refs(from, to, &mut deltas);
    diff_operations(from, to, &mut deltas);
    diff_schemas(from, to, &renames, &mut deltas);
    // A schema rename updates `$ref` targets to the new name. The remove+add
    // pair already accounts for that rename, so a `$ref` change that exactly
    // follows a likely rename must not also fail as an unrelaxable changed
    // delta; unrelated ref retargets still surface as PORT-DRIFT.
    deltas.retain(|delta| {
        if delta.kind != "schema_ref_changed" {
            return true;
        }
        let before = delta.before.as_deref().and_then(ref_target_name);
        let after = delta.after.as_deref().and_then(ref_target_name);
        match (before, after) {
            (Some(old), Some(new)) => {
                !ref_change_follows_rename(&renames, &old.to_owned(), &new.to_owned())
            }
            _ => true,
        }
    });
    deltas.sort_by(|left, right| {
        left.pointer
            .cmp(&right.pointer)
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.class.cmp(&right.class))
            .then_with(|| left.before.cmp(&right.before))
            .then_with(|| left.after.cmp(&right.after))
    });
    deltas
}

fn operation_map(
    document: &FingerprintDocument,
) -> BTreeMap<(String, String), &OperationFingerprint> {
    document
        .operations
        .iter()
        .map(|operation| {
            (
                (operation.method.clone(), operation.path.clone()),
                operation,
            )
        })
        .collect()
}

fn diff_path_item_refs(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
    deltas: &mut Vec<FingerprintDelta>,
) {
    let paths: BTreeSet<&String> = from
        .path_item_refs
        .keys()
        .chain(to.path_item_refs.keys())
        .collect();
    for path in paths {
        let old = from.path_item_refs.get(path);
        let new = to.path_item_refs.get(path);
        if old == new {
            continue;
        }
        let pointer = append_token(&append_token("/paths", path), "$ref");
        let mut change = match (old, new) {
            (None, Some(new)) => {
                let mut change =
                    delta("path_item_ref_added", FingerprintDeltaClass::Added, pointer);
                change.after = Some(new.clone());
                change
            }
            (Some(old), None) => {
                let mut change = delta(
                    "path_item_ref_removed",
                    FingerprintDeltaClass::Missing,
                    pointer,
                );
                change.before = Some(old.clone());
                change
            }
            (Some(old), Some(new)) => {
                let mut change = delta(
                    "path_item_ref_changed",
                    FingerprintDeltaClass::Changed,
                    pointer,
                );
                change.before = Some(old.clone());
                change.after = Some(new.clone());
                change
            }
            (None, None) => continue,
        };
        change.likely_rename = None;
        deltas.push(change);
    }
}

fn diff_operations(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
    deltas: &mut Vec<FingerprintDelta>,
) {
    let from_ops = operation_map(from);
    let to_ops = operation_map(to);
    for ((method, path), old) in &from_ops {
        let pointer = route_pointer(method, path);
        match to_ops.get(&(method.clone(), path.clone())) {
            None => {
                let mut change =
                    delta("operation_removed", FingerprintDeltaClass::Missing, pointer);
                change.before = Some(format!("{method} {path}"));
                deltas.push(with_operation(change, method, path));
            }
            Some(new) => diff_operation(method, path, &pointer, old, new, deltas),
        }
    }
    for (method, path) in to_ops.keys() {
        if from_ops.contains_key(&(method.clone(), path.clone())) {
            continue;
        }
        let pointer = route_pointer(method, path);
        let mut change = delta("operation_added", FingerprintDeltaClass::Added, pointer);
        change.after = Some(format!("{method} {path}"));
        deltas.push(with_operation(change, method, path));
    }
}

fn diff_operation(
    method: &str,
    path: &str,
    pointer: &str,
    from: &OperationFingerprint,
    to: &OperationFingerprint,
    deltas: &mut Vec<FingerprintDelta>,
) {
    if from.operation_id != to.operation_id {
        let mut change = delta(
            "operation_id_changed",
            FingerprintDeltaClass::Changed,
            pointer,
        );
        change.before = Some(option_string(from.operation_id.as_deref()));
        change.after = Some(option_string(to.operation_id.as_deref()));
        deltas.push(with_operation(change, method, path));
    }

    let from_params: BTreeMap<(String, String), &ParameterFingerprint> = from
        .parameters
        .iter()
        .map(|parameter| {
            (
                (parameter.location.clone(), parameter.name.clone()),
                parameter,
            )
        })
        .collect();
    let to_params: BTreeMap<(String, String), &ParameterFingerprint> = to
        .parameters
        .iter()
        .map(|parameter| {
            (
                (parameter.location.clone(), parameter.name.clone()),
                parameter,
            )
        })
        .collect();
    let from_indices: BTreeMap<(String, String), usize> = from
        .parameters
        .iter()
        .enumerate()
        .map(|(index, parameter)| ((parameter.location.clone(), parameter.name.clone()), index))
        .collect();
    let to_indices: BTreeMap<(String, String), usize> = to
        .parameters
        .iter()
        .enumerate()
        .map(|(index, parameter)| ((parameter.location.clone(), parameter.name.clone()), index))
        .collect();

    for (key, old) in &from_params {
        let from_pointer = append_token(
            &append_token(pointer, "parameters"),
            &from_indices[key].to_string(),
        );
        match to_params.get(key) {
            None => {
                let mut change = delta(
                    "parameter_removed",
                    FingerprintDeltaClass::Missing,
                    from_pointer,
                );
                change.before = Some(format!(
                    "{} (in {}, required={})",
                    old.name, old.location, old.required
                ));
                deltas.push(with_operation(change, method, path));
            }
            Some(new) => {
                let to_pointer = append_token(
                    &append_token(pointer, "parameters"),
                    &to_indices[key].to_string(),
                );
                if old.required != new.required {
                    let mut change = delta(
                        "parameter_required_changed",
                        FingerprintDeltaClass::Changed,
                        to_pointer.clone(),
                    );
                    change.before = Some(format!("required={}", old.required));
                    change.after = Some(format!("required={}", new.required));
                    deltas.push(with_operation(change, method, path));
                }
                diff_schema_shape(
                    &old.schema,
                    &new.schema,
                    &to_pointer,
                    method,
                    path,
                    0,
                    deltas,
                );
            }
        }
    }
    for (key, new) in &to_params {
        if from_params.contains_key(key) {
            continue;
        }
        let to_pointer = append_token(
            &append_token(pointer, "parameters"),
            &to_indices[key].to_string(),
        );
        let mut change = delta("parameter_added", FingerprintDeltaClass::Added, to_pointer);
        change.after = Some(format!(
            "{} (in {}, required={})",
            new.name, new.location, new.required
        ));
        deltas.push(with_operation(change, method, path));
    }

    let body_pointer = append_token(pointer, "requestBody");
    match (&from.request_body, &to.request_body) {
        (None, Some(new)) => {
            let mut change = delta(
                "request_body_added",
                FingerprintDeltaClass::Added,
                body_pointer,
            );
            change.after = Some(format!("required={}", new.required));
            deltas.push(with_operation(change, method, path));
        }
        (Some(old), None) => {
            let mut change = delta(
                "request_body_removed",
                FingerprintDeltaClass::Missing,
                body_pointer,
            );
            change.before = Some(format!("required={}", old.required));
            deltas.push(with_operation(change, method, path));
        }
        (Some(old), Some(new)) => {
            if old.required != new.required {
                let mut change = delta(
                    "request_body_required_changed",
                    FingerprintDeltaClass::Changed,
                    body_pointer.clone(),
                );
                change.before = Some(format!("required={}", old.required));
                change.after = Some(format!("required={}", new.required));
                deltas.push(with_operation(change, method, path));
            }
            diff_content(
                &old.content,
                &new.content,
                &body_pointer,
                method,
                path,
                deltas,
            );
        }
        (None, None) => {}
    }

    let from_responses: BTreeMap<&str, &ResponseFingerprint> = from
        .responses
        .iter()
        .map(|response| (response.status.as_str(), response))
        .collect();
    let to_responses: BTreeMap<&str, &ResponseFingerprint> = to
        .responses
        .iter()
        .map(|response| (response.status.as_str(), response))
        .collect();
    for (status, old) in &from_responses {
        let response_pointer = append_token(&append_token(pointer, "responses"), status);
        match to_responses.get(status) {
            None => {
                let mut change = delta(
                    "response_removed",
                    FingerprintDeltaClass::Missing,
                    response_pointer,
                );
                change.before = Some(format!("status {status}"));
                deltas.push(with_operation(change, method, path));
            }
            Some(new) => {
                for (name, old_header) in &old.headers {
                    let header_pointer =
                        append_token(&append_token(&response_pointer, "headers"), name);
                    match new.headers.get(name) {
                        None => {
                            let mut change = delta(
                                "response_header_removed",
                                FingerprintDeltaClass::Missing,
                                header_pointer,
                            );
                            change.before = Some(format!("{name}: {}", shape_json(old_header)));
                            deltas.push(with_operation(change, method, path));
                        }
                        Some(new_header) => {
                            if old_header != new_header {
                                diff_schema_shape(
                                    old_header,
                                    new_header,
                                    &header_pointer,
                                    method,
                                    path,
                                    0,
                                    deltas,
                                );
                            }
                        }
                    }
                }
                for name in new.headers.keys() {
                    if old.headers.contains_key(name) {
                        continue;
                    }
                    let header_pointer =
                        append_token(&append_token(&response_pointer, "headers"), name);
                    let mut change = delta(
                        "response_header_added",
                        FingerprintDeltaClass::Added,
                        header_pointer,
                    );
                    change.after = Some(format!("{name}: {}", shape_json(&new.headers[name])));
                    deltas.push(with_operation(change, method, path));
                }
                diff_content(
                    &old.content,
                    &new.content,
                    &response_pointer,
                    method,
                    path,
                    deltas,
                );
            }
        }
    }
    for status in to_responses.keys() {
        if from_responses.contains_key(status) {
            continue;
        }
        let response_pointer = append_token(&append_token(pointer, "responses"), status);
        let mut change = delta(
            "response_added",
            FingerprintDeltaClass::Added,
            response_pointer,
        );
        change.after = Some(format!("status {status}"));
        deltas.push(with_operation(change, method, path));
    }

    if from.security != to.security {
        let mut change = delta(
            "operation_security_changed",
            FingerprintDeltaClass::Changed,
            pointer,
        );
        change.before = Some(bounded_value(
            &serde_json::to_value(&from.security).unwrap_or(Value::Null),
        ));
        change.after = Some(bounded_value(
            &serde_json::to_value(&to.security).unwrap_or(Value::Null),
        ));
        deltas.push(with_operation(change, method, path));
    }
}

fn diff_content(
    from: &BTreeMap<String, SchemaShape>,
    to: &BTreeMap<String, SchemaShape>,
    pointer: &str,
    method: &str,
    path: &str,
    deltas: &mut Vec<FingerprintDelta>,
) {
    for (media_type, old_schema) in from {
        match to.get(media_type) {
            None => {
                let mut change = delta(
                    "media_type_removed",
                    FingerprintDeltaClass::Missing,
                    pointer,
                );
                change.before = Some(media_type.clone());
                deltas.push(with_operation(change, method, path));
            }
            Some(new_schema) => {
                diff_schema_shape(old_schema, new_schema, pointer, method, path, 0, deltas)
            }
        }
    }
    for media_type in to.keys() {
        if from.contains_key(media_type) {
            continue;
        }
        let mut change = delta("media_type_added", FingerprintDeltaClass::Added, pointer);
        change.after = Some(media_type.clone());
        deltas.push(with_operation(change, method, path));
    }
}

fn normalize_reference(reference: &str, mapping: &BTreeMap<String, String>) -> String {
    if let Some((prefix, token)) = reference.rsplit_once('/')
        && let Ok(name) = unescape_token(token)
        && let Some(new_name) = mapping.get(&name)
    {
        return format!("{prefix}/{}", escape_token(new_name));
    }
    reference.to_owned()
}

fn map_shape_refs(
    shape: &SchemaShape,
    mapping: &BTreeMap<String, String>,
    erase: bool,
) -> SchemaShape {
    let mut out = shape.clone();
    if out.reference.is_some() {
        out.reference = if erase {
            Some("#ref".to_owned())
        } else {
            out.reference
                .as_deref()
                .map(|reference| normalize_reference(reference, mapping))
        };
    }
    out.items = out
        .items
        .map(|items| Box::new(map_shape_refs(&items, mapping, erase)));
    out.not = out
        .not
        .map(|not| Box::new(map_shape_refs(&not, mapping, erase)));
    out.properties = out
        .properties
        .iter()
        .map(|(name, schema)| (name.clone(), map_shape_refs(schema, mapping, erase)))
        .collect();
    out.pattern_properties = out
        .pattern_properties
        .iter()
        .map(|(name, schema)| (name.clone(), map_shape_refs(schema, mapping, erase)))
        .collect();
    out.one_of = out
        .one_of
        .iter()
        .map(|schema| map_shape_refs(schema, mapping, erase))
        .collect();
    out.any_of = out
        .any_of
        .iter()
        .map(|schema| map_shape_refs(schema, mapping, erase))
        .collect();
    out.all_of = out
        .all_of
        .iter()
        .map(|schema| map_shape_refs(schema, mapping, erase))
        .collect();
    out.prefix_items = out
        .prefix_items
        .iter()
        .map(|schema| map_shape_refs(schema, mapping, erase))
        .collect();
    out.additional_properties = match out.additional_properties {
        Some(AdditionalProperties::Bool(value)) => Some(AdditionalProperties::Bool(value)),
        Some(AdditionalProperties::Schema(schema)) => Some(AdditionalProperties::Schema(Box::new(
            map_shape_refs(&schema, mapping, erase),
        ))),
        None => None,
    };
    out
}

/// Anchored schema-rename pairing over abstract schema shapes.
///
/// `erase` turns a shape into its reference-erased skeleton; `normalize`
/// rewrites references through the current rename mapping. The loop pairs
/// unique skeleton matches whose normalized old shape equals the new shape,
/// locking unchanged same-name shapes first. Only chains anchored by a
/// genuinely removed old name and a genuinely added new name survive; pure
/// permutations/cycles are discarded together. Shared by production
/// [`schema_renames`] and the abstract model mirror.
fn anchored_schema_renames<K, S>(
    from: &BTreeMap<K, S>,
    to: &BTreeMap<K, S>,
    erase: impl Fn(&S) -> S,
    normalize: impl Fn(&S, &BTreeMap<K, K>) -> S,
) -> BTreeMap<K, K>
where
    K: Ord + Clone,
    S: PartialEq,
{
    let mut mapping: BTreeMap<K, K> = BTreeMap::new();
    let mut used_new: BTreeSet<K> = BTreeSet::new();
    // Names present on both sides with byte-identical shapes are unchanged;
    // lock them so a cascade cannot steal an unchanged name.
    for (name, old_shape) in from {
        if let Some(new_shape) = to.get(name)
            && old_shape == new_shape
        {
            mapping.insert(name.clone(), name.clone());
            used_new.insert(name.clone());
        }
    }
    loop {
        let mut progress = false;
        for (old_name, old_shape) in from {
            if mapping.contains_key(old_name) {
                continue;
            }
            let old_skeleton = erase(old_shape);
            let candidates: Vec<&K> = to
                .iter()
                .filter(|(new_name, new_shape)| {
                    !used_new.contains(*new_name) && erase(new_shape) == old_skeleton
                })
                .filter_map(|(new_name, new_shape)| {
                    let mut tentative = mapping.clone();
                    tentative.insert(old_name.clone(), new_name.clone());
                    (normalize(old_shape, &tentative) == *new_shape).then_some(new_name)
                })
                .collect();
            if candidates.len() == 1 {
                let new_name = candidates[0].clone();
                mapping.insert(old_name.clone(), new_name.clone());
                used_new.insert(new_name);
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    // Keep only rename chains anchored by a genuinely removed old name and a
    // genuinely added new name. A pure permutation has neither anchor: treating
    // it as a rename would skip every same-name diff and suppress its ref delta.
    // Walk each removed start to a fixed point so cycles and chains that do not
    // terminate at an added name are discarded together.
    let mut anchored = BTreeSet::new();
    for start in mapping.keys() {
        if to.contains_key(start) {
            continue;
        }
        let mut path = BTreeSet::new();
        let mut current = start;
        loop {
            if !path.insert(current.clone()) {
                break;
            }
            let Some(new_name) = mapping.get(current) else {
                break;
            };
            if !from.contains_key(new_name) {
                anchored.extend(path);
                break;
            }
            current = new_name;
        }
    }
    mapping.retain(|old_name, new_name| old_name != new_name && anchored.contains(old_name));
    mapping
}

/// Whether a same-name schema diff is suppressed because the old name moved
/// elsewhere and the new name was reused by another old schema (cascade/swap).
fn schema_rename_skip_same_name<K: Ord>(renames: &BTreeMap<K, K>, name: &K) -> bool {
    let renamed_away = renames.get(name).is_some_and(|new_name| new_name != name);
    let renamed_into = renames.values().any(|new_name| new_name == name);
    renamed_away && renamed_into
}

/// Whether a changed `$ref` target follows a likely rename and is therefore
/// accounted for by the remove+add pair rather than a drift delta.
fn ref_change_follows_rename<K: Ord>(renames: &BTreeMap<K, K>, old: &K, new: &K) -> bool {
    renames.get(old).is_some_and(|mapped| mapped == new)
}

fn rename_hint_for_removed<K: Ord + Clone>(renames: &BTreeMap<K, K>, old: &K) -> Option<(K, K)> {
    renames
        .get(old)
        .map(|new_name| (old.clone(), new_name.clone()))
}

fn rename_hint_for_added<K: Ord + Clone>(renames: &BTreeMap<K, K>, new: &K) -> Option<(K, K)> {
    renames
        .iter()
        .find(|(_, mapped)| *mapped == new)
        .map(|(old_name, mapped)| (old_name.clone(), mapped.clone()))
}

struct SchemaDeltaPlan<K> {
    removed: Vec<K>,
    added: Vec<K>,
    changed: Vec<K>,
}

fn plan_schema_deltas<K, S>(
    from: &BTreeMap<K, S>,
    to: &BTreeMap<K, S>,
    renames: &BTreeMap<K, K>,
    shapes_equal: impl Fn(&S, &S) -> bool,
) -> SchemaDeltaPlan<K>
where
    K: Ord + Clone,
{
    let removed = from
        .keys()
        .filter(|name| !to.contains_key(*name))
        .cloned()
        .collect();
    let added = to
        .keys()
        .filter(|name| !from.contains_key(*name))
        .cloned()
        .collect();
    let changed = from
        .iter()
        .filter_map(|(name, old_shape)| {
            let new_shape = to.get(name)?;
            if schema_rename_skip_same_name(renames, name) {
                return None;
            }
            (!shapes_equal(old_shape, new_shape)).then(|| name.clone())
        })
        .collect();
    SchemaDeltaPlan {
        removed,
        added,
        changed,
    }
}

fn schema_renames(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
) -> BTreeMap<String, String> {
    anchored_schema_renames(
        &from.schemas,
        &to.schemas,
        |shape| map_shape_refs(shape, &BTreeMap::new(), true),
        |shape, mapping| map_shape_refs(shape, mapping, false),
    )
}
fn ref_target_name(reference: &str) -> Option<&str> {
    let token = reference.rsplit('/').next()?;
    if token.is_empty() { None } else { Some(token) }
}

fn diff_schemas(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
    renames: &BTreeMap<String, String>,
    deltas: &mut Vec<FingerprintDelta>,
) {
    let plan = plan_schema_deltas(&from.schemas, &to.schemas, renames, |old, new| old == new);
    for name in &plan.removed {
        let pointer = schema_pointer(name);
        let mut change = delta("schema_removed", FingerprintDeltaClass::Missing, pointer);
        change.before = Some(name.clone());
        if let Some((from_name, to_name)) = rename_hint_for_removed(renames, name) {
            change.likely_rename = Some(LikelyRename {
                from: from_name,
                to: to_name,
            });
        }
        deltas.push(change);
    }
    for name in &plan.added {
        let pointer = schema_pointer(name);
        let mut change = delta("schema_added", FingerprintDeltaClass::Added, pointer);
        change.after = Some(name.clone());
        if let Some((from_name, to_name)) = rename_hint_for_added(renames, name) {
            change.likely_rename = Some(LikelyRename {
                from: from_name,
                to: to_name,
            });
        }
        deltas.push(change);
    }
    for name in &plan.changed {
        let old_schema = &from.schemas[name];
        let new_schema = &to.schemas[name];
        let pointer = schema_pointer(name);
        diff_schema_shape(old_schema, new_schema, &pointer, "", "", 0, deltas);
    }
}
#[allow(clippy::too_many_arguments)]
fn diff_schema_shape(
    from: &SchemaShape,
    to: &SchemaShape,
    pointer: &str,
    method: &str,
    path: &str,
    depth: usize,
    deltas: &mut Vec<FingerprintDelta>,
) {
    if depth > MAX_FINGERPRINT_DEPTH {
        if from != to {
            let mut change = delta(
                "schema_nesting_limit",
                FingerprintDeltaClass::Changed,
                pointer,
            );
            change.before = Some("comparison stopped at the nesting cap".to_owned());
            change.after = Some(format!("depth > {MAX_FINGERPRINT_DEPTH}"));
            push_scoped(deltas, change, method, path);
        }
        return;
    }

    let field_pointer = |keyword: &str| append_token(pointer, keyword);

    if from.boolean_schema != to.boolean_schema {
        let mut change = delta(
            "schema_boolean_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("boolean"),
        );
        change.before = Some(
            from.boolean_schema
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
        change.after = Some(
            to.boolean_schema
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
        push_scoped(deltas, change, method, path);
    }
    if from.reference != to.reference {
        let mut change = delta(
            "schema_ref_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("$ref"),
        );
        change.before = Some(option_string(from.reference.as_deref()));
        change.after = Some(option_string(to.reference.as_deref()));
        push_scoped(deltas, change, method, path);
    }
    if from.schema_type != to.schema_type {
        let mut change = delta(
            "schema_type_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("type"),
        );
        change.before = Some(
            from.schema_type
                .as_ref()
                .map_or_else(|| "(none)".to_owned(), |types| types.join("|")),
        );
        change.after = Some(
            to.schema_type
                .as_ref()
                .map_or_else(|| "(none)".to_owned(), |types| types.join("|")),
        );
        push_scoped(deltas, change, method, path);
    }
    if from.format != to.format {
        let mut change = delta(
            "schema_format_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("format"),
        );
        change.before = Some(option_string(from.format.as_deref()));
        change.after = Some(option_string(to.format.as_deref()));
        push_scoped(deltas, change, method, path);
    }
    if from.enum_values != to.enum_values {
        match (&from.enum_values, &to.enum_values) {
            (None, Some(values)) => {
                let mut change = delta(
                    "schema_enum_added",
                    FingerprintDeltaClass::Added,
                    field_pointer("enum"),
                );
                change.after = Some(bounded_value(&Value::Array(values.clone())));
                push_scoped(deltas, change, method, path);
            }
            (Some(values), None) => {
                let mut change = delta(
                    "schema_enum_removed",
                    FingerprintDeltaClass::Missing,
                    field_pointer("enum"),
                );
                change.before = Some(bounded_value(&Value::Array(values.clone())));
                push_scoped(deltas, change, method, path);
            }
            (Some(old_values), Some(new_values)) => {
                let old_set: BTreeMap<String, &Value> = old_values
                    .iter()
                    .map(|value| (canonical_value(value), value))
                    .collect();
                let new_set: BTreeMap<String, &Value> = new_values
                    .iter()
                    .map(|value| (canonical_value(value), value))
                    .collect();
                for (canonical, value) in &old_set {
                    if new_set.contains_key(canonical) {
                        continue;
                    }
                    let mut change = delta(
                        "schema_enum_value_removed",
                        FingerprintDeltaClass::Missing,
                        field_pointer("enum"),
                    );
                    change.before = Some(bounded_value(value));
                    push_scoped(deltas, change, method, path);
                }
                for (canonical, value) in &new_set {
                    if old_set.contains_key(canonical) {
                        continue;
                    }
                    let mut change = delta(
                        "schema_enum_value_added",
                        FingerprintDeltaClass::Added,
                        field_pointer("enum"),
                    );
                    change.after = Some(bounded_value(value));
                    push_scoped(deltas, change, method, path);
                }
            }
            (None, None) => {}
        }
    }
    if from.pattern != to.pattern {
        let mut change = delta(
            "schema_pattern_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("pattern"),
        );
        change.before = Some(option_string(from.pattern.as_deref()));
        change.after = Some(option_string(to.pattern.as_deref()));
        push_scoped(deltas, change, method, path);
    }
    if from.bounds_value() != to.bounds_value() {
        let old_bounds = from.bounds_value();
        let new_bounds = to.bounds_value();
        for (name, old_value) in &old_bounds {
            let new_value = new_bounds.get(name);
            if new_value == Some(old_value) {
                continue;
            }
            let mut change = delta(
                format!("schema_{}_changed", snake_case(name)),
                FingerprintDeltaClass::Changed,
                field_pointer(name),
            );
            change.before = Some(bounded_value(old_value));
            change.after = Some(new_value.map_or_else(|| "(absent)".to_owned(), bounded_value));
            push_scoped(deltas, change, method, path);
        }
        for (name, new_value) in &new_bounds {
            if old_bounds.contains_key(name) {
                continue;
            }
            let mut change = delta(
                format!("schema_{}_changed", snake_case(name)),
                FingerprintDeltaClass::Changed,
                field_pointer(name),
            );
            change.before = Some("(absent)".to_owned());
            change.after = Some(bounded_value(new_value));
            push_scoped(deltas, change, method, path);
        }
    }
    if from.unique_items != to.unique_items {
        let mut change = delta(
            "schema_unique_items_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("uniqueItems"),
        );
        change.before = Some(
            from.unique_items
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
        change.after = Some(
            to.unique_items
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
        push_scoped(deltas, change, method, path);
    }
    if from.nullable != to.nullable {
        let mut change = delta(
            "schema_nullable_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("nullable"),
        );
        change.before = Some(
            from.nullable
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
        change.after = Some(
            to.nullable
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
        push_scoped(deltas, change, method, path);
    }
    if from.default != to.default {
        let mut change = delta(
            "schema_default_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("default"),
        );
        change.before = Some(option_json(from.default.as_ref()));
        change.after = Some(option_json(to.default.as_ref()));
        push_scoped(deltas, change, method, path);
    }
    if from.additional_properties != to.additional_properties {
        let mut change = delta(
            "schema_additional_properties_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("additionalProperties"),
        );
        change.before = Some(additional_properties_json(
            from.additional_properties.as_ref(),
        ));
        change.after = Some(additional_properties_json(
            to.additional_properties.as_ref(),
        ));
        push_scoped(deltas, change, method, path);
    }
    if from.const_value != to.const_value {
        let mut change = delta(
            "schema_const_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("const"),
        );
        change.before = Some(option_json(from.const_value.as_ref()));
        change.after = Some(option_json(to.const_value.as_ref()));
        push_scoped(deltas, change, method, path);
    }
    if from.one_of != to.one_of {
        let mut change = delta(
            "schema_one_of_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("oneOf"),
        );
        change.before = Some(bounded_value(
            &serde_json::to_value(&from.one_of).unwrap_or(Value::Null),
        ));
        change.after = Some(bounded_value(
            &serde_json::to_value(&to.one_of).unwrap_or(Value::Null),
        ));
        push_scoped(deltas, change, method, path);
    }
    if from.any_of != to.any_of {
        let mut change = delta(
            "schema_any_of_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("anyOf"),
        );
        change.before = Some(bounded_value(
            &serde_json::to_value(&from.any_of).unwrap_or(Value::Null),
        ));
        change.after = Some(bounded_value(
            &serde_json::to_value(&to.any_of).unwrap_or(Value::Null),
        ));
        push_scoped(deltas, change, method, path);
    }
    if from.all_of != to.all_of {
        let mut change = delta(
            "schema_all_of_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("allOf"),
        );
        change.before = Some(bounded_value(
            &serde_json::to_value(&from.all_of).unwrap_or(Value::Null),
        ));
        change.after = Some(bounded_value(
            &serde_json::to_value(&to.all_of).unwrap_or(Value::Null),
        ));
        push_scoped(deltas, change, method, path);
    }
    if from.not != to.not {
        let mut change = delta(
            "schema_not_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("not"),
        );
        change.before = Some(
            from.not
                .as_ref()
                .map_or_else(|| "(absent)".to_owned(), |shape| shape_json(shape)),
        );
        change.after = Some(
            to.not
                .as_ref()
                .map_or_else(|| "(absent)".to_owned(), |shape| shape_json(shape)),
        );
        push_scoped(deltas, change, method, path);
    }
    if from.pattern_properties != to.pattern_properties {
        let mut change = delta(
            "schema_pattern_properties_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("patternProperties"),
        );
        change.before = Some(bounded_value(
            &serde_json::to_value(&from.pattern_properties).unwrap_or(Value::Null),
        ));
        change.after = Some(bounded_value(
            &serde_json::to_value(&to.pattern_properties).unwrap_or(Value::Null),
        ));
        push_scoped(deltas, change, method, path);
    }
    if from.prefix_items != to.prefix_items {
        let mut change = delta(
            "schema_prefix_items_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("prefixItems"),
        );
        change.before = Some(bounded_value(
            &serde_json::to_value(&from.prefix_items).unwrap_or(Value::Null),
        ));
        change.after = Some(bounded_value(
            &serde_json::to_value(&to.prefix_items).unwrap_or(Value::Null),
        ));
        push_scoped(deltas, change, method, path);
    }
    if from.discriminator != to.discriminator {
        let mut change = delta(
            "schema_discriminator_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("discriminator"),
        );
        change.before = Some(option_json(from.discriminator.as_ref()));
        change.after = Some(option_json(to.discriminator.as_ref()));
        push_scoped(deltas, change, method, path);
    }
    if from.xml != to.xml {
        let mut change = delta(
            "schema_xml_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("xml"),
        );
        change.before = Some(option_json(from.xml.as_ref()));
        change.after = Some(option_json(to.xml.as_ref()));
        push_scoped(deltas, change, method, path);
    }
    if from.unsupported != to.unsupported {
        let mut change = delta(
            "schema_unsupported_keyword_changed",
            FingerprintDeltaClass::Changed,
            pointer,
        );
        change.before = Some(bounded_value(
            &serde_json::to_value(&from.unsupported).unwrap_or(Value::Null),
        ));
        change.after = Some(bounded_value(
            &serde_json::to_value(&to.unsupported).unwrap_or(Value::Null),
        ));
        push_scoped(deltas, change, method, path);
    }
    if from.required != to.required {
        let mut change = delta(
            "schema_required_changed",
            FingerprintDeltaClass::Changed,
            field_pointer("required"),
        );
        change.before = Some(required_json(from.required.as_deref()));
        change.after = Some(required_json(to.required.as_deref()));
        push_scoped(deltas, change, method, path);
    }
    for (name, old_property) in &from.properties {
        let property_pointer = append_token(&append_token(pointer, "properties"), name);
        match to.properties.get(name) {
            None => {
                let mut change = delta(
                    "schema_property_removed",
                    FingerprintDeltaClass::Missing,
                    property_pointer,
                );
                change.before = Some(format!("{name}: {}", shape_json(old_property)));
                push_scoped(deltas, change, method, path);
            }
            Some(new_property) => diff_schema_shape(
                old_property,
                new_property,
                &property_pointer,
                method,
                path,
                depth + 1,
                deltas,
            ),
        }
    }
    for (name, new_property) in &to.properties {
        if from.properties.contains_key(name) {
            continue;
        }
        let property_pointer = append_token(&append_token(pointer, "properties"), name);
        let mut change = delta(
            "schema_property_added",
            FingerprintDeltaClass::Added,
            property_pointer,
        );
        change.after = Some(format!("{name}: {}", shape_json(new_property)));
        push_scoped(deltas, change, method, path);
    }
    match (&from.items, &to.items) {
        (None, Some(items)) => {
            let mut change = delta(
                "schema_items_added",
                FingerprintDeltaClass::Added,
                field_pointer("items"),
            );
            change.after = Some(shape_json(items));
            push_scoped(deltas, change, method, path);
        }
        (Some(items), None) => {
            let mut change = delta(
                "schema_items_removed",
                FingerprintDeltaClass::Missing,
                field_pointer("items"),
            );
            change.before = Some(shape_json(items));
            push_scoped(deltas, change, method, path);
        }
        (Some(old_items), Some(new_items)) => diff_schema_shape(
            old_items,
            new_items,
            &field_pointer("items"),
            method,
            path,
            depth + 1,
            deltas,
        ),
        (None, None) => {}
    }
    if from.truncated != to.truncated || from.truncated_sha256 != to.truncated_sha256 {
        let mut change = delta(
            "schema_truncated_changed",
            FingerprintDeltaClass::Changed,
            pointer,
        );
        change.before = Some(format!(
            "truncated={} sha256={}",
            from.truncated
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
            from.truncated_sha256.as_deref().unwrap_or("(none)")
        ));
        change.after = Some(format!(
            "truncated={} sha256={}",
            to.truncated
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
            to.truncated_sha256.as_deref().unwrap_or("(none)")
        ));
        push_scoped(deltas, change, method, path);
    }
}

fn push_scoped(
    deltas: &mut Vec<FingerprintDelta>,
    change: FingerprintDelta,
    method: &str,
    path: &str,
) {
    if method.is_empty() && path.is_empty() {
        deltas.push(change);
    } else {
        deltas.push(with_operation(change, method, path));
    }
}

fn additional_properties_json(value: Option<&AdditionalProperties>) -> String {
    match value {
        None => "(absent)".to_owned(),
        Some(AdditionalProperties::Bool(boolean)) => boolean.to_string(),
        Some(AdditionalProperties::Schema(schema)) => shape_json(schema),
    }
}

fn required_json(required: Option<&[String]>) -> String {
    match required {
        None => "(none)".to_owned(),
        Some(required) => format!("[{}]", required.join(", ")),
    }
}

fn snake_case(keyword: &str) -> String {
    let mut out = String::new();
    for (index, ch) in keyword.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Pure abstract model mirrors (`formal/NascaProofs/Fingerprint.lean`)
// ---------------------------------------------------------------------------
//
// The Lean model works over opaque natural-number field, value, operation and
// schema identities; raw OpenAPI JSON/YAML strings, pointers, canonical media
// types, SHA-256 hashing and recursion caps stay in the extraction functions
// above. These pure helpers mirror the Lean definitions rule-for-rule and are
// replayed by the differential oracle.

/// Number of canonical structural field slots (0..38) in the abstract model.
pub const MODEL_STRUCTURAL_FIELD_COUNT: u64 = 39;
/// First prose field id in the abstract model.
pub const MODEL_PROSE_FIELD_START: u64 = 39;
/// One past the last prose field id in the abstract model.
pub const MODEL_PROSE_FIELD_END: u64 = 49;

/// Whether an opaque field id is structural in the canonical split.
#[must_use]
pub const fn model_is_structural_field(field: u64) -> bool {
    field < MODEL_STRUCTURAL_FIELD_COUNT
}

/// Whether an opaque field id is prose in the canonical split.
#[must_use]
pub const fn model_is_prose_field(field: u64) -> bool {
    field >= MODEL_PROSE_FIELD_START && field < MODEL_PROSE_FIELD_END
}

/// First value for an opaque field id in an abstract shape.
#[must_use]
pub fn model_field_value(field: u64, shape: &[(u64, u64)]) -> Option<u64> {
    shape
        .iter()
        .find_map(|(key, value)| (*key == field).then_some(*value))
}

/// Canonical structural view of an abstract shape: one slot per structural
/// field in fixed order, prose and unknown fields ignored.
#[must_use]
pub fn model_canonical_shape(shape: &[(u64, u64)]) -> Vec<Option<u64>> {
    (0..MODEL_STRUCTURAL_FIELD_COUNT)
        .map(|field| model_field_value(field, shape))
        .collect()
}

/// Abstract operation before canonicalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOperation {
    /// Opaque operation identity (method/path).
    pub key: u64,
    /// Raw opaque `(field, value)` shape.
    pub shape: Vec<(u64, u64)>,
}

/// Abstract component schema before canonicalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSchema {
    /// Opaque schema name.
    pub name: u64,
    /// Raw opaque `(field, value)` shape.
    pub shape: Vec<(u64, u64)>,
    /// Opaque `$ref` target names in traversal order.
    pub refs: Vec<u64>,
}

/// Abstract assembled contract supplied to the fingerprint model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelContract {
    /// Operations in input order.
    pub operations: Vec<ModelOperation>,
    /// Component schemas in input order.
    pub schemas: Vec<ModelSchema>,
    /// Path-item reference shape.
    pub path_item_refs: Vec<(u64, u64)>,
}

/// Canonical operation view in an abstract fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOperationView {
    /// Opaque operation identity.
    pub key: u64,
    /// Canonical structural shape.
    pub shape: Vec<Option<u64>>,
}

/// Canonical schema view in an abstract fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSchemaView {
    /// Opaque schema name.
    pub name: u64,
    /// Canonical structural shape.
    pub shape: Vec<Option<u64>>,
    /// Opaque `$ref` target names in traversal order.
    pub refs: Vec<u64>,
}

/// Abstract schema shape separated from its name for rename pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelSchemaShape {
    shape: Vec<Option<u64>>,
    refs: Vec<u64>,
}

/// Canonical abstract fingerprint document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFingerprint {
    /// Fingerprint format version.
    pub version: u64,
    /// Operations sorted by opaque key.
    pub operations: Vec<ModelOperationView>,
    /// Schemas sorted by opaque name.
    pub schemas: Vec<ModelSchemaView>,
    /// Canonical path-item reference shape.
    pub path_item_refs: Vec<Option<u64>>,
}

/// Likely schema rename hint attached to a remove+add pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLikelyRename {
    /// Removed schema name.
    pub from_name: u64,
    /// Added schema name.
    pub to_name: u64,
}

/// One abstract fingerprint delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelDelta {
    /// Added / missing / changed classification.
    pub class: FingerprintDeltaClass,
    /// Opaque target identity (schema name, operation key, or 0 fallback).
    pub target: u64,
    /// Likely rename hint when paired.
    pub likely_rename: Option<ModelLikelyRename>,
}

fn model_insert_operation(
    item: &ModelOperationView,
    items: &[ModelOperationView],
) -> Vec<ModelOperationView> {
    let mut out = Vec::with_capacity(items.len() + 1);
    let mut inserted = false;
    for existing in items {
        if !inserted && item.key < existing.key {
            out.push(item.clone());
            inserted = true;
        }
        out.push(existing.clone());
    }
    if !inserted {
        out.push(item.clone());
    }
    out
}

fn model_sort_operations(items: &[ModelOperationView]) -> Vec<ModelOperationView> {
    items
        .iter()
        .rev()
        .fold(Vec::new(), |acc, item| model_insert_operation(item, &acc))
}

fn model_insert_schema(item: &ModelSchemaView, items: &[ModelSchemaView]) -> Vec<ModelSchemaView> {
    let mut out = Vec::with_capacity(items.len() + 1);
    let mut inserted = false;
    for existing in items {
        if !inserted && item.name < existing.name {
            out.push(item.clone());
            inserted = true;
        }
        out.push(existing.clone());
    }
    if !inserted {
        out.push(item.clone());
    }
    out
}

fn model_sort_schemas(items: &[ModelSchemaView]) -> Vec<ModelSchemaView> {
    items
        .iter()
        .rev()
        .fold(Vec::new(), |acc, item| model_insert_schema(item, &acc))
}

/// Abstract structural fingerprint: canonical structural shapes, sorted
/// operations and schemas.
#[must_use]
pub fn model_fingerprint(contract: &ModelContract) -> ModelFingerprint {
    let operations: Vec<ModelOperationView> = contract
        .operations
        .iter()
        .map(|operation| ModelOperationView {
            key: operation.key,
            shape: model_canonical_shape(&operation.shape),
        })
        .collect();
    let schemas: Vec<ModelSchemaView> = contract
        .schemas
        .iter()
        .map(|schema| ModelSchemaView {
            name: schema.name,
            shape: model_canonical_shape(&schema.shape),
            refs: schema.refs.clone(),
        })
        .collect();
    ModelFingerprint {
        version: 1,
        operations: model_sort_operations(&operations),
        schemas: model_sort_schemas(&schemas),
        path_item_refs: model_canonical_shape(&contract.path_item_refs),
    }
}

fn model_delta(class: FingerprintDeltaClass, target: u64) -> ModelDelta {
    ModelDelta {
        class,
        target,
        likely_rename: None,
    }
}

fn model_diff_operations(
    from: &[ModelOperationView],
    to: &[ModelOperationView],
) -> Vec<ModelDelta> {
    if from == to {
        return Vec::new();
    }
    let mut missing = Vec::new();
    for operation in from {
        if !to.iter().any(|candidate| candidate.key == operation.key) {
            missing.push(model_delta(FingerprintDeltaClass::Missing, operation.key));
        }
    }
    let mut added = Vec::new();
    for operation in to {
        if !from.iter().any(|candidate| candidate.key == operation.key) {
            added.push(model_delta(FingerprintDeltaClass::Added, operation.key));
        }
    }
    let mut changed = Vec::new();
    for operation in from {
        if let Some(candidate) = to.iter().find(|candidate| candidate.key == operation.key)
            && candidate.shape != operation.shape
        {
            changed.push(model_delta(FingerprintDeltaClass::Changed, operation.key));
        }
    }
    let mut base = Vec::new();
    base.extend(missing);
    base.extend(added);
    base.extend(changed);
    if base.is_empty() {
        vec![model_delta(FingerprintDeltaClass::Changed, 0)]
    } else {
        base
    }
}

fn model_schema_shape(schema: &ModelSchemaView) -> ModelSchemaShape {
    ModelSchemaShape {
        shape: schema.shape.clone(),
        refs: schema.refs.clone(),
    }
}

fn model_erase_schema_shape(shape: &ModelSchemaShape) -> ModelSchemaShape {
    ModelSchemaShape {
        shape: shape.shape.clone(),
        refs: shape.refs.iter().map(|_| 0).collect(),
    }
}

fn model_normalize_schema_shape(
    shape: &ModelSchemaShape,
    mapping: &BTreeMap<u64, u64>,
) -> ModelSchemaShape {
    ModelSchemaShape {
        shape: shape.shape.clone(),
        refs: shape
            .refs
            .iter()
            .map(|reference| mapping.get(reference).copied().unwrap_or(*reference))
            .collect(),
    }
}

fn model_schema_renames(from: &[ModelSchemaView], to: &[ModelSchemaView]) -> BTreeMap<u64, u64> {
    let from_map: BTreeMap<u64, ModelSchemaShape> = from
        .iter()
        .map(|schema| (schema.name, model_schema_shape(schema)))
        .collect();
    let to_map: BTreeMap<u64, ModelSchemaShape> = to
        .iter()
        .map(|schema| (schema.name, model_schema_shape(schema)))
        .collect();
    anchored_schema_renames(
        &from_map,
        &to_map,
        model_erase_schema_shape,
        model_normalize_schema_shape,
    )
}

fn model_refs_follow_rename(
    renames: &BTreeMap<u64, u64>,
    old_refs: &[u64],
    new_refs: &[u64],
) -> bool {
    old_refs.len() == new_refs.len()
        && old_refs
            .iter()
            .zip(new_refs.iter())
            .all(|(old, new)| old == new || ref_change_follows_rename(renames, old, new))
}

fn model_schema_changed(
    renames: &BTreeMap<u64, u64>,
    old: &ModelSchemaView,
    new: &ModelSchemaView,
) -> bool {
    old.shape != new.shape || !model_refs_follow_rename(renames, &old.refs, &new.refs)
}

fn model_diff_schemas(
    from: &[ModelSchemaView],
    to: &[ModelSchemaView],
    renames: &BTreeMap<u64, u64>,
) -> Vec<ModelDelta> {
    if from == to {
        return Vec::new();
    }
    let from_map: BTreeMap<u64, ModelSchemaView> = from
        .iter()
        .map(|schema| (schema.name, schema.clone()))
        .collect();
    let to_map: BTreeMap<u64, ModelSchemaView> = to
        .iter()
        .map(|schema| (schema.name, schema.clone()))
        .collect();
    let plan = plan_schema_deltas(&from_map, &to_map, renames, |old, new| {
        !model_schema_changed(renames, old, new)
    });
    let missing_deltas: Vec<ModelDelta> = plan
        .removed
        .iter()
        .map(|name| ModelDelta {
            class: FingerprintDeltaClass::Missing,
            target: *name,
            likely_rename: rename_hint_for_removed(renames, name)
                .map(|(from_name, to_name)| ModelLikelyRename { from_name, to_name }),
        })
        .collect();
    let added_deltas: Vec<ModelDelta> = plan
        .added
        .iter()
        .map(|name| ModelDelta {
            class: FingerprintDeltaClass::Added,
            target: *name,
            likely_rename: rename_hint_for_added(renames, name)
                .map(|(from_name, to_name)| ModelLikelyRename { from_name, to_name }),
        })
        .collect();
    let changed_deltas: Vec<ModelDelta> = plan
        .changed
        .iter()
        .map(|name| model_delta(FingerprintDeltaClass::Changed, *name))
        .collect();
    let mut base = Vec::new();
    base.extend(missing_deltas);
    base.extend(added_deltas);
    base.extend(changed_deltas);
    if base.is_empty() {
        vec![model_delta(FingerprintDeltaClass::Changed, 0)]
    } else {
        base
    }
}

fn model_diff_path_refs(from: &[Option<u64>], to: &[Option<u64>]) -> Vec<ModelDelta> {
    if from == to {
        Vec::new()
    } else {
        vec![model_delta(FingerprintDeltaClass::Changed, 0)]
    }
}

/// Abstract fingerprint diff: operation, schema and path-item-ref deltas in
/// deterministic order. Schema renames are anchored chains (never collapsed);
/// they surface as missing+added deltas with likely-rename hints, suppress
/// same-name diffs only on cascade/swap reuse, and suppress `$ref` changes
/// following a rename.
#[must_use]
pub fn model_diff_fingerprints(from: &ModelFingerprint, to: &ModelFingerprint) -> Vec<ModelDelta> {
    let renames = model_schema_renames(&from.schemas, &to.schemas);
    let mut deltas = model_diff_operations(&from.operations, &to.operations);
    deltas.extend(model_diff_schemas(&from.schemas, &to.schemas, &renames));
    deltas.extend(model_diff_path_refs(
        &from.path_item_refs,
        &to.path_item_refs,
    ));
    deltas
}

/// Convenience helper for tests and future briefs: build a minimal JSON
/// value for a fingerprint document (same as serde serialization).
#[must_use]
pub fn to_json(document: &FingerprintDocument) -> Value {
    serde_json::to_value(document).unwrap_or_else(|_| json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::port_gate::{PortFlags, classify_delta, decide_gate, gate_pass};

    fn base_spec() -> Value {
        json!({
            "openapi": "3.1.0",
            "info": { "title": "Users API", "version": "1.0.0", "description": "Prose info" },
            "paths": {
                "/users/{id}": {
                    "get": {
                        "summary": "Get a user",
                        "description": "Returns one user.",
                        "operationId": "getUser",
                        "tags": ["users"],
                        "externalDocs": { "url": "https://example.com/docs" },
                        "parameters": [
                            {
                                "name": "id",
                                "in": "path",
                                "required": true,
                                "description": "User identifier",
                                "schema": { "type": "string", "example": "abc" }
                            }
                        ],
                        "responses": {
                            "200": {
                                "description": "ok",
                                "headers": {
                                    "X-Request-Id": {
                                        "description": "correlation",
                                        "schema": { "type": "string" }
                                    }
                                },
                                "content": {
                                    "application/json": {
                                        "schema": { "$ref": "#/components/schemas/User" }
                                    }
                                }
                            }
                        },
                        "security": [{ "bearer": [] }]
                    }
                }
            },
            "components": {
                "schemas": {
                    "User": {
                        "type": "object",
                        "description": "A user",
                        "required": ["id", "email"],
                        "properties": {
                            "id": { "type": "string", "format": "uuid", "description": "id prose" },
                            "email": { "type": "string", "examples": ["a@example.com"] },
                            "score": { "type": "number", "default": 0, "nullable": false, "minimum": 0 }
                        }
                    }
                }
            }
        })
    }

    #[test]
    fn what_a_fingerprint_reads_of_a_path_item_covers_every_layer() {
        let schema = |name: &str| json!({"title": name});
        let parameter = |name: &str| json!([{"name": name, "in": "query", "schema": schema(name)}]);
        let contract = json!({
            "paths": {
                "/a": {"$ref": "#/components/pathItems/A", "get": {"parameters": parameter("get")}},
                "/b": {"put": {}},
            },
            "components": {"pathItems": {"A": {
                "get": {"parameters": parameter("hidden")},
                "post": {},
                "parameters": parameter("shared"),
                "x-more": {},
            }}},
        });
        let seen = seen_parts(&contract, |method, path| (method, path) == ("GET", "/a"));
        let raw = &contract["paths"]["/a"];
        let target = &contract["components"]["pathItems"]["A"];
        let same = |found: &[&Value], expected: &[&Value]| {
            found.len() == expected.len()
                && found
                    .iter()
                    .zip(expected)
                    .all(|(a, b)| std::ptr::eq(*a, *b))
        };
        assert!(same(&seen.read, &[raw, target]));
        assert!(same(&seen.holders, &[raw]));
        assert!(same(&seen.operations, &[&raw["get"]]));
        assert!(same(
            &seen.others,
            &[&target["post"], &contract["paths"]["/b"]["put"]]
        ));
        let titles: Vec<&Value> = seen.schemas.iter().map(|schema| &schema["title"]).collect();
        assert_eq!(titles, ["get", "shared"]);
    }

    #[test]
    fn prose_only_edit_yields_identical_fingerprint() {
        let old = base_spec();
        let mut new = base_spec();
        new["info"]["description"] = json!("Completely rewritten info prose");
        new["paths"]["/users/{id}"]["get"]["summary"] = json!("Fetch one user");
        new["paths"]["/users/{id}"]["get"]["description"] = json!("Different prose.");
        new["paths"]["/users/{id}"]["get"]["tags"] = json!(["people", "accounts"]);
        new["paths"]["/users/{id}"]["get"]["externalDocs"]["url"] =
            json!("https://example.org/other");
        new["paths"]["/users/{id}"]["get"]["parameters"][0]["description"] =
            json!("Changed parameter prose");
        new["paths"]["/users/{id}"]["get"]["parameters"][0]["schema"]["example"] = json!("xyz");
        new["paths"]["/users/{id}"]["get"]["responses"]["200"]["description"] = json!("changed");
        new["paths"]["/users/{id}"]["get"]["responses"]["200"]["headers"]["X-Request-Id"]["description"] =
            json!("changed header prose");
        new["components"]["schemas"]["User"]["description"] = json!("Rewritten schema prose");
        new["components"]["schemas"]["User"]["properties"]["id"]["description"] =
            json!("rewritten property prose");
        new["components"]["schemas"]["User"]["properties"]["email"]["examples"] =
            json!(["b@example.com"]);
        new["components"]["schemas"]["User"]["properties"]["score"]["example"] = json!(5);

        let old_fp = fingerprint(&old);
        let new_fp = fingerprint(&new);
        assert_eq!(old_fp, new_fp);
        assert_eq!(
            old_fp.to_canonical_json().expect("serialize old"),
            new_fp.to_canonical_json().expect("serialize new")
        );
    }

    #[test]
    fn format_change_yields_delta() {
        let old = base_spec();
        let mut new = base_spec();
        new["components"]["schemas"]["User"]["properties"]["id"]["format"] = json!("int64");
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        let format = deltas
            .iter()
            .find(|delta| delta.kind == "schema_format_changed")
            .expect("format delta");
        assert_eq!(format.class, FingerprintDeltaClass::Changed);
        assert_eq!(
            format.pointer,
            "/components/schemas/User/properties/id/format"
        );
        assert_eq!(format.before.as_deref(), Some("uuid"));
        assert_eq!(format.after.as_deref(), Some("int64"));
    }

    #[test]
    fn schema_rename_is_remove_add_pair_with_hint() {
        let old = base_spec();
        let mut new = base_spec();
        let schema = new["components"]["schemas"]["User"].clone();
        new["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("User");
        new["components"]["schemas"]["Account"] = schema;
        replace_ref(&mut new, "User", "Account");
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        let removed = deltas
            .iter()
            .find(|delta| delta.kind == "schema_removed")
            .expect("schema removed");
        assert_eq!(removed.class, FingerprintDeltaClass::Missing);
        assert_eq!(
            removed.likely_rename.as_ref().map(|hint| hint.to.as_str()),
            Some("Account")
        );
        let added = deltas
            .iter()
            .find(|delta| delta.kind == "schema_added")
            .expect("schema added");
        assert_eq!(added.class, FingerprintDeltaClass::Added);
        assert_eq!(
            added.likely_rename.as_ref().map(|hint| hint.from.as_str()),
            Some("User")
        );
        assert!(
            !deltas.iter().any(|delta| delta.kind == "schema_renamed"),
            "renames must never be collapsed: {deltas:?}"
        );
        assert!(
            !deltas
                .iter()
                .any(|delta| delta.kind == "schema_ref_changed"),
            "refs following a likely rename are accounted by the remove+add pair: {deltas:?}"
        );
    }

    #[test]
    fn default_and_nullable_changes_yield_deltas() {
        let old = base_spec();
        let mut new = base_spec();
        new["components"]["schemas"]["User"]["properties"]["score"]["default"] = json!(10);
        new["components"]["schemas"]["User"]["properties"]["score"]["nullable"] = json!(true);
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        assert!(deltas.iter().any(|delta| {
            delta.kind == "schema_default_changed" && delta.class == FingerprintDeltaClass::Changed
        }));
        assert!(deltas.iter().any(|delta| {
            delta.kind == "schema_nullable_changed" && delta.class == FingerprintDeltaClass::Changed
        }));
    }

    #[test]
    fn serialization_is_byte_identical_across_runs() {
        let spec = base_spec();
        let first = fingerprint(&spec).to_canonical_json().expect("first");
        let second = fingerprint(&spec).to_canonical_json().expect("second");
        assert_eq!(first.as_bytes(), second.as_bytes());
    }

    #[test]
    fn recursive_schema_input_stops_at_the_nesting_cap() {
        let mut schema = json!({ "type": "string" });
        for index in (0..48).rev() {
            schema = json!({
                "type": "object",
                "properties": { format!("p{index}"): schema }
            });
        }
        let document = json!({
            "openapi": "3.1.0",
            "paths": {},
            "components": { "schemas": { "Deep": schema } }
        });
        let fp = fingerprint(&document);
        let serialized = fp.to_canonical_json().expect("serialize deep");
        assert!(
            serialized.contains("x-fingerprint-truncated"),
            "{serialized}"
        );
        // Diffing the deeply nested fingerprint against itself terminates.
        let deltas = diff_fingerprints(&fp, &fp);
        assert!(deltas.is_empty(), "{deltas:?}");
    }

    #[test]
    fn version_metadata_has_field_changelog() {
        let metadata = version_metadata();
        assert_eq!(metadata.version, 1);
        for field in [
            "schema.format",
            "schema.oneOf",
            "schema.const",
            "path_item_refs",
            "schema.x-fingerprint-unsupported",
            "schema.x-fingerprint-truncated-sha256",
        ] {
            assert!(
                metadata.structural_fields.contains(&field),
                "missing structural field {field}"
            );
        }
        for field in ["description", "title", "$schema", "$id", "$comment"] {
            assert!(
                metadata.prose_fields.contains(&field),
                "missing prose field {field}"
            );
        }
        let changed = changed_fields_between(1, 2);
        assert!(changed.contains("operation.deprecated"), "{changed}");
        assert!(
            !changed.contains("schema.readOnly"),
            "schema.readOnly is already retained in v1 under x-fingerprint-unsupported: {changed}"
        );
        assert_eq!(changed_fields_between(1, 1), "none");
    }

    #[test]
    fn structural_fields_participate_in_deltas() {
        let old = base_spec();
        let mut new = base_spec();
        new["components"]["schemas"]["User"]["properties"]["id"]["pattern"] = json!("^u-");
        new["components"]["schemas"]["User"]["properties"]["score"]["maximum"] = json!(100);
        new["components"]["schemas"]["User"]["required"] = json!(["id"]);
        new["components"]["schemas"]["User"]["additionalProperties"] = json!(false);
        new["components"]["schemas"]["User"]["properties"]["tags"] =
            json!({ "type": "array", "items": { "type": "string" } });
        new["paths"]["/users/{id}"]["get"]["responses"]["200"]["headers"]["X-Rate-Limit"] =
            json!({ "schema": { "type": "integer" } });
        new["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"]["application/xml"] =
            json!({ "schema": { "type": "string" } });
        new["paths"]["/users/{id}"]["get"]["security"] = json!([{ "apiKey": ["read"] }]);
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        for expected in [
            "schema_pattern_changed",
            "schema_maximum_changed",
            "schema_required_changed",
            "schema_additional_properties_changed",
            "schema_property_added",
            "response_header_added",
            "media_type_added",
            "operation_security_changed",
        ] {
            assert!(
                deltas.iter().any(|delta| delta.kind == expected),
                "missing {expected}: {deltas:#?}"
            );
        }
    }

    #[test]
    fn self_referential_schema_rename_is_paired_and_refs_are_suppressed() {
        let old = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/nodes": { "get": {
                "operationId": "listNodes",
                "responses": { "200": { "description": "ok", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/Node" }
                } } } }
            } } },
            "components": { "schemas": {
                "Node": {
                    "type": "object",
                    "required": ["children"],
                    "properties": {
                        "children": { "type": "array", "items": { "$ref": "#/components/schemas/Node" } }
                    }
                }
            } }
        });
        let mut new = old.clone();
        let schema = new["components"]["schemas"]["Node"].clone();
        new["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("Node");
        new["components"]["schemas"]["TreeNode"] = schema;
        replace_ref(&mut new, "Node", "TreeNode");
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        let removed = deltas
            .iter()
            .find(|delta| delta.kind == "schema_removed")
            .expect("removed");
        assert_eq!(
            removed.likely_rename.as_ref().map(|hint| hint.to.as_str()),
            Some("TreeNode")
        );
        let added = deltas
            .iter()
            .find(|delta| delta.kind == "schema_added")
            .expect("added");
        assert_eq!(
            added.likely_rename.as_ref().map(|hint| hint.from.as_str()),
            Some("Node")
        );
        assert!(
            !deltas
                .iter()
                .any(|delta| delta.kind == "schema_ref_changed"),
            "{deltas:?}"
        );
    }

    #[test]
    fn cascade_schema_rename_a_to_b_while_b_to_c_passes_with_hints() {
        let old = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/a": { "get": {
                "operationId": "getA",
                "responses": { "200": { "description": "ok", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/A" }
                } } } }
            } } },
            "components": { "schemas": {
                "A": {
                    "type": "object",
                    "required": ["b"],
                    "properties": { "b": { "$ref": "#/components/schemas/B" } }
                },
                "B": {
                    "type": "object",
                    "properties": { "value": { "type": "string" } }
                }
            } }
        });
        let mut new = old.clone();
        let old_a = old["components"]["schemas"]["A"].clone();
        let old_b = old["components"]["schemas"]["B"].clone();
        new["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("A");
        let mut new_b = old_a;
        replace_ref(&mut new_b, "B", "C");
        new["components"]["schemas"]["B"] = new_b;
        new["components"]["schemas"]["C"] = old_b;
        replace_ref(&mut new, "A", "B");
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        let removed = deltas
            .iter()
            .find(|delta| delta.kind == "schema_removed")
            .expect("removed A");
        assert_eq!(removed.before.as_deref(), Some("A"));
        assert_eq!(
            removed.likely_rename.as_ref().map(|hint| hint.to.as_str()),
            Some("B")
        );
        let added = deltas
            .iter()
            .find(|delta| delta.kind == "schema_added")
            .expect("added C");
        assert_eq!(added.after.as_deref(), Some("C"));
        assert_eq!(
            added.likely_rename.as_ref().map(|hint| hint.from.as_str()),
            Some("B")
        );
        assert_eq!(deltas.len(), 2, "{deltas:#?}");
    }

    #[test]
    fn changed_same_name_with_added_old_shape_is_drift_not_rename() {
        let old = json!({
            "openapi": "3.1.0",
            "paths": {},
            "components": { "schemas": {
                "A": { "type": "string" }
            } }
        });
        let new = json!({
            "openapi": "3.1.0",
            "paths": {},
            "components": { "schemas": {
                "A": { "type": "integer" },
                "B": { "type": "string" }
            } }
        });
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        assert!(
            deltas.iter().any(|delta| {
                delta.kind == "schema_type_changed" && delta.pointer == "/components/schemas/A/type"
            }),
            "{deltas:#?}"
        );
        assert!(
            deltas.iter().any(|delta| {
                delta.kind == "schema_added"
                    && delta.pointer == "/components/schemas/B"
                    && delta.likely_rename.is_none()
            }),
            "{deltas:#?}"
        );
        assert!(
            deltas.iter().all(|delta| delta.likely_rename.is_none()),
            "a still-present name must not be paired as a rename: {deltas:#?}"
        );
    }

    fn assert_permutation_is_drift(old: &Value, new: &Value) {
        let deltas = diff_fingerprints(&fingerprint(old), &fingerprint(new));
        assert!(
            deltas
                .iter()
                .any(|delta| delta.kind == "schema_type_changed"),
            "same-name schema diffs must survive an unanchored permutation: {deltas:#?}"
        );
        assert!(
            deltas
                .iter()
                .any(|delta| delta.kind == "schema_ref_changed"),
            "an unanchored permutation must not suppress ref drift: {deltas:#?}"
        );
        assert!(
            deltas.iter().all(|delta| delta.likely_rename.is_none()
                || (delta.kind == "schema_removed" || delta.kind == "schema_added")),
            "only genuine remove+add pairs may carry rename hints: {deltas:#?}"
        );
    }

    #[test]
    fn pure_schema_swap_is_same_name_drift_not_a_rename() {
        let old = json!({
            "openapi": "3.1.0",
            "paths": { "/a": { "get": { "responses": { "200": {
                "content": { "application/json": { "schema": { "$ref": "#/components/schemas/A" } } }
            } } } } },
            "components": { "schemas": {
                "A": { "type": "string" },
                "B": { "type": "integer" }
            } }
        });
        let mut new = old.clone();
        new["components"]["schemas"]["A"] = json!({ "type": "integer" });
        new["components"]["schemas"]["B"] = json!({ "type": "string" });
        replace_ref(&mut new, "A", "B");
        assert_permutation_is_drift(&old, &new);
    }

    #[test]
    fn pure_schema_three_cycle_is_same_name_drift_not_a_rename() {
        let old = json!({
            "openapi": "3.1.0",
            "paths": { "/a": { "get": { "responses": { "200": {
                "content": { "application/json": { "schema": { "$ref": "#/components/schemas/A" } } }
            } } } } },
            "components": { "schemas": {
                "A": { "type": "string" },
                "B": { "type": "integer" },
                "C": { "type": "boolean" }
            } }
        });
        let mut new = old.clone();
        new["components"]["schemas"]["A"] = json!({ "type": "integer" });
        new["components"]["schemas"]["B"] = json!({ "type": "boolean" });
        new["components"]["schemas"]["C"] = json!({ "type": "string" });
        replace_ref(&mut new, "A", "C");
        assert_permutation_is_drift(&old, &new);
    }

    #[test]
    fn unrelated_anchors_do_not_validate_a_pure_schema_swap() {
        let old = json!({
            "openapi": "3.1.0",
            "paths": { "/a": { "get": { "responses": { "200": {
                "content": { "application/json": { "schema": { "$ref": "#/components/schemas/A" } } }
            } } } } },
            "components": { "schemas": {
                "A": { "type": "string" },
                "B": { "type": "integer" },
                "Old": { "type": "boolean" }
            } }
        });
        let mut new = old.clone();
        new["components"]["schemas"]["A"] = json!({ "type": "integer" });
        new["components"]["schemas"]["B"] = json!({ "type": "string" });
        new["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("Old");
        new["components"]["schemas"]["New"] = json!({ "type": "boolean" });
        replace_ref(&mut new, "A", "B");
        assert_permutation_is_drift(&old, &new);
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        assert!(
            deltas.iter().any(|delta| {
                delta.kind == "schema_removed"
                    && delta
                        .likely_rename
                        .as_ref()
                        .is_some_and(|hint| hint.from == "Old" && hint.to == "New")
            }),
            "the independently anchored rename must remain: {deltas:#?}"
        );
    }

    #[test]
    fn media_type_parameters_are_sorted_for_equivalence() {
        let mut old = base_spec();
        let mut new = base_spec();
        old["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
            "application/json; charset=utf-8; profile=a": {
                "schema": { "$ref": "#/components/schemas/User" }
            }
        });
        new["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
            "Application/JSON; Profile=a; Charset=utf-8": {
                "schema": { "$ref": "#/components/schemas/User" }
            }
        });
        assert_eq!(fingerprint(&old), fingerprint(&new));
    }

    #[test]
    fn unmodeled_schema_keywords_and_path_item_refs_cannot_equate() {
        let base = json!({
            "type": "object",
            "properties": {
                "value": { "type": "string" }
            }
        });
        type Mutation = fn(&mut Value);
        let cases: Vec<(&str, Mutation, &str)> = vec![
            (
                "const",
                |schema| schema["const"] = json!("new"),
                "schema_const_changed",
            ),
            (
                "oneOf",
                |schema| schema["oneOf"] = json!([{"type": "integer"}]),
                "schema_one_of_changed",
            ),
            (
                "anyOf",
                |schema| schema["anyOf"] = json!([{"type": "integer"}]),
                "schema_any_of_changed",
            ),
            (
                "allOf",
                |schema| schema["allOf"] = json!([{"type": "integer"}]),
                "schema_all_of_changed",
            ),
            (
                "not",
                |schema| schema["not"] = json!({"type": "null"}),
                "schema_not_changed",
            ),
            (
                "patternProperties",
                |schema| schema["patternProperties"] = json!({"^x": {"type": "string"}}),
                "schema_pattern_properties_changed",
            ),
            (
                "prefixItems",
                |schema| schema["prefixItems"] = json!([{"type": "string"}]),
                "schema_prefix_items_changed",
            ),
            (
                "discriminator",
                |schema| schema["discriminator"] = json!({"propertyName": "kind"}),
                "schema_discriminator_changed",
            ),
            (
                "xml",
                |schema| schema["xml"] = json!({"name": "item"}),
                "schema_xml_changed",
            ),
            (
                "unsupported",
                |schema| schema["if"] = json!({"type": "string"}),
                "schema_unsupported_keyword_changed",
            ),
        ];
        for (name, mutate, expected_kind) in cases {
            let mut old = base.clone();
            if name == "const" {
                old["const"] = json!("old");
            }
            let mut new = old.clone();
            mutate(&mut new);
            let old_doc = json!({"components": {"schemas": {"Thing": old}}});
            let new_doc = json!({"components": {"schemas": {"Thing": new}}});
            let deltas = diff_fingerprints(&fingerprint(&old_doc), &fingerprint(&new_doc));
            assert!(
                deltas.iter().any(|delta| delta.kind == expected_kind),
                "{name}: missing {expected_kind}: {deltas:#?}"
            );
        }

        let old = json!({
            "openapi": "3.1.0",
            "paths": { "/alias": { "$ref": "#/components/pathItems/A" } },
            "components": { "pathItems": {
                "A": { "get": { "operationId": "same", "responses": { "200": { "description": "ok" } } } },
                "B": { "get": { "operationId": "same", "responses": { "200": { "description": "ok" } } } }
            } }
        });
        let mut new = old.clone();
        new["paths"]["/alias"]["$ref"] = json!("#/components/pathItems/B");
        let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
        assert!(
            deltas
                .iter()
                .any(|delta| delta.kind == "path_item_ref_changed"),
            "{deltas:#?}"
        );
    }

    #[test]
    fn depth_cap_truncation_digest_detects_hidden_drift() {
        fn deep(leaf: &str) -> Value {
            let mut schema = json!({"type": leaf});
            for index in (0..48).rev() {
                schema = json!({
                    "type": "object",
                    "properties": { format!("p{index}"): schema }
                });
            }
            schema
        }
        let old = json!({"components": {"schemas": {"Deep": deep("string")}}});
        let new = json!({"components": {"schemas": {"Deep": deep("integer")}}});
        let old_fp = fingerprint(&old);
        let new_fp = fingerprint(&new);
        assert_ne!(old_fp, new_fp);
        let deltas = diff_fingerprints(&old_fp, &new_fp);
        assert!(
            deltas.iter().any(|delta| {
                delta.kind == "schema_nesting_limit" || delta.kind == "schema_truncated_changed"
            }),
            "{deltas:#?}"
        );
        assert!(diff_fingerprints(&old_fp, &old_fp).is_empty());
    }

    #[test]
    fn header_names_and_media_type_parameters_normalize() {
        let mut old = base_spec();
        let mut new = base_spec();
        new["paths"]["/users/{id}"]["get"]["responses"]["200"]["headers"] = json!({
            "x-request-id": { "schema": { "type": "string" } }
        });
        new["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
            "Application/JSON; Charset=UTF-8": {
                "schema": { "$ref": "#/components/schemas/User" }
            }
        });
        old["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
            "application/json;charset=UTF-8": {
                "schema": { "$ref": "#/components/schemas/User" }
            }
        });
        assert_eq!(fingerprint(&old), fingerprint(&new));
    }

    #[test]
    fn model_field_constants_match_structural_and_prose_fields() {
        assert_eq!(
            MODEL_STRUCTURAL_FIELD_COUNT as usize,
            STRUCTURAL_FIELDS.len()
        );
        assert_eq!(
            (MODEL_PROSE_FIELD_END - MODEL_PROSE_FIELD_START) as usize,
            PROSE_FIELDS.len()
        );
        assert_eq!(STRUCTURAL_FIELDS.first(), Some(&"paths"));
        assert_eq!(
            STRUCTURAL_FIELDS.last(),
            Some(&"schema.x-fingerprint-truncated-sha256")
        );
        assert_eq!(PROSE_FIELDS.first(), Some(&"summary"));
        assert_eq!(PROSE_FIELDS.last(), Some(&"$comment"));
        for field in 0..MODEL_STRUCTURAL_FIELD_COUNT {
            assert!(model_is_structural_field(field));
            assert!(!model_is_prose_field(field));
            let shape = [(field, 7)];
            assert_eq!(
                model_canonical_shape(&shape)[field as usize],
                Some(7),
                "structural field slot {field}"
            );
        }
        for index in 0..PROSE_FIELDS.len() {
            let field = MODEL_PROSE_FIELD_START + index as u64;
            assert!(model_is_prose_field(field));
            assert!(!model_is_structural_field(field));
            assert!(
                model_canonical_shape(&[(field, 7)])
                    .iter()
                    .all(Option::is_none)
            );
        }
        assert!(!model_is_prose_field(MODEL_PROSE_FIELD_END));
        assert!(!model_is_structural_field(MODEL_PROSE_FIELD_END));
    }

    fn bridge_erase_refs(shape: &mut SchemaShape) {
        if shape.reference.is_some() {
            shape.reference = Some("#ref".to_owned());
        }
        if let Some(items) = shape.items.as_deref_mut() {
            bridge_erase_refs(items);
        }
        if let Some(not) = shape.not.as_deref_mut() {
            bridge_erase_refs(not);
        }
        for child in shape.properties.values_mut() {
            bridge_erase_refs(child);
        }
        for child in shape.pattern_properties.values_mut() {
            bridge_erase_refs(child);
        }
        for child in &mut shape.one_of {
            bridge_erase_refs(child);
        }
        for child in &mut shape.any_of {
            bridge_erase_refs(child);
        }
        for child in &mut shape.all_of {
            bridge_erase_refs(child);
        }
        for child in &mut shape.prefix_items {
            bridge_erase_refs(child);
        }
        if let Some(AdditionalProperties::Schema(child)) = shape.additional_properties.as_mut() {
            bridge_erase_refs(child);
        }
    }

    fn bridge_collect_refs(shape: &SchemaShape, out: &mut Vec<String>) {
        if let Some(reference) = shape.reference.as_deref()
            && let Some(name) = ref_target_name(reference)
        {
            out.push(name.to_owned());
        }
        if let Some(items) = shape.items.as_deref() {
            bridge_collect_refs(items, out);
        }
        if let Some(not) = shape.not.as_deref() {
            bridge_collect_refs(not, out);
        }
        for child in shape.properties.values() {
            bridge_collect_refs(child, out);
        }
        for child in shape.pattern_properties.values() {
            bridge_collect_refs(child, out);
        }
        for child in &shape.one_of {
            bridge_collect_refs(child, out);
        }
        for child in &shape.any_of {
            bridge_collect_refs(child, out);
        }
        for child in &shape.all_of {
            bridge_collect_refs(child, out);
        }
        for child in &shape.prefix_items {
            bridge_collect_refs(child, out);
        }
        if let Some(AdditionalProperties::Schema(child)) = shape.additional_properties.as_ref() {
            bridge_collect_refs(child, out);
        }
    }

    fn bridge_erase_operation_refs(operation: &OperationFingerprint) -> OperationFingerprint {
        let mut erased = operation.clone();
        for parameter in &mut erased.parameters {
            bridge_erase_refs(&mut parameter.schema);
        }
        if let Some(body) = erased.request_body.as_mut() {
            for schema in body.content.values_mut() {
                bridge_erase_refs(schema);
            }
        }
        for response in &mut erased.responses {
            for schema in response.headers.values_mut() {
                bridge_erase_refs(schema);
            }
            for schema in response.content.values_mut() {
                bridge_erase_refs(schema);
            }
        }
        erased
    }

    struct BridgeInterner {
        next: u64,
        ids: BTreeMap<String, u64>,
    }

    impl BridgeInterner {
        fn new() -> Self {
            Self {
                next: 0,
                ids: BTreeMap::new(),
            }
        }

        fn intern(&mut self, key: &str) -> u64 {
            if let Some(id) = self.ids.get(key) {
                return *id;
            }
            let id = self.next;
            self.next += 1;
            self.ids.insert(key.to_owned(), id);
            id
        }
    }

    fn bridge_model_fingerprint(
        document: &FingerprintDocument,
        interner: &mut BridgeInterner,
        schema_ids: &BTreeMap<String, u64>,
        operation_ids: &BTreeMap<String, u64>,
    ) -> ModelFingerprint {
        let operations = document
            .operations
            .iter()
            .map(|operation| {
                let key = format!("{} {}", operation.method, operation.path);
                let body = serde_json::to_string(&bridge_erase_operation_refs(operation))
                    .expect("serialize operation");
                ModelOperationView {
                    key: operation_ids[&key],
                    shape: vec![Some(interner.intern(&format!("op-body:{body}")))],
                }
            })
            .collect();
        let schemas = document
            .schemas
            .iter()
            .map(|(name, shape)| {
                let mut body = shape.clone();
                bridge_erase_refs(&mut body);
                let body_key = serde_json::to_string(&body).expect("serialize schema body");
                let mut refs = Vec::new();
                bridge_collect_refs(shape, &mut refs);
                let refs = refs
                    .into_iter()
                    .map(|reference| {
                        *schema_ids
                            .get(&reference)
                            .unwrap_or_else(|| interner.ids.get(&reference).expect("ref id"))
                    })
                    .collect();
                ModelSchemaView {
                    name: schema_ids[name],
                    shape: vec![Some(interner.intern(&format!("schema-body:{body_key}")))],
                    refs,
                }
            })
            .collect();
        let path_item_refs = document
            .path_item_refs
            .iter()
            .map(|(path, reference)| Some(interner.intern(&format!("path-ref:{path}={reference}"))))
            .collect();
        ModelFingerprint {
            version: u64::from(document.fingerprint),
            operations,
            schemas,
            path_item_refs,
        }
    }

    fn bridge_to_model(
        from: &FingerprintDocument,
        to: &FingerprintDocument,
    ) -> (ModelFingerprint, ModelFingerprint, BTreeMap<String, u64>) {
        let mut schema_names = BTreeSet::new();
        for document in [from, to] {
            schema_names.extend(document.schemas.keys().cloned());
        }
        let mut operation_keys = BTreeSet::new();
        for document in [from, to] {
            for operation in &document.operations {
                operation_keys.insert(format!("{} {}", operation.method, operation.path));
            }
        }
        let mut interner = BridgeInterner::new();
        let mut schema_ids = BTreeMap::new();
        for name in &schema_names {
            let id = interner.intern(&format!("schema-name:{name}"));
            schema_ids.insert(name.clone(), id);
        }
        let mut operation_ids = BTreeMap::new();
        for key in &operation_keys {
            let id = interner.intern(&format!("operation-key:{key}"));
            operation_ids.insert(key.clone(), id);
        }
        for document in [from, to] {
            for shape in document.schemas.values() {
                let mut refs = Vec::new();
                bridge_collect_refs(shape, &mut refs);
                for reference in refs {
                    interner.intern(&format!("schema-name:{reference}"));
                }
            }
        }
        let model_from = bridge_model_fingerprint(from, &mut interner, &schema_ids, &operation_ids);
        let model_to = bridge_model_fingerprint(to, &mut interner, &schema_ids, &operation_ids);
        (model_from, model_to, schema_ids)
    }

    type SchemaSummaryEntry = (FingerprintDeltaClass, u64, Option<(u64, u64)>);

    fn bridge_production_schema_summary(
        deltas: &[FingerprintDelta],
        schema_ids: &BTreeMap<String, u64>,
    ) -> Vec<SchemaSummaryEntry> {
        let mut entries = BTreeSet::new();
        for delta in deltas {
            let hint = delta
                .likely_rename
                .as_ref()
                .map(|hint| (schema_ids[&hint.from], schema_ids[&hint.to]));
            match delta.kind.as_str() {
                "schema_removed" => {
                    let name = delta.before.as_deref().expect("removed schema name");
                    entries.insert((FingerprintDeltaClass::Missing, schema_ids[name], hint));
                }
                "schema_added" => {
                    let name = delta.after.as_deref().expect("added schema name");
                    entries.insert((FingerprintDeltaClass::Added, schema_ids[name], hint));
                }
                _ if delta.class == FingerprintDeltaClass::Changed
                    && delta.pointer.starts_with("/components/schemas/") =>
                {
                    let rest = delta.pointer.trim_start_matches("/components/schemas/");
                    let name = rest.split('/').next().expect("schema name");
                    if let Some(id) = schema_ids.get(name) {
                        entries.insert((FingerprintDeltaClass::Changed, *id, None));
                    }
                }
                _ => {}
            }
        }
        entries.into_iter().collect()
    }

    fn bridge_model_schema_summary(
        deltas: &[ModelDelta],
        schema_ids: &BTreeMap<String, u64>,
    ) -> Vec<SchemaSummaryEntry> {
        let schema_id_set: BTreeSet<u64> = schema_ids.values().copied().collect();
        let mut entries = BTreeSet::new();
        for delta in deltas {
            if !schema_id_set.contains(&delta.target) {
                continue;
            }
            let hint = delta
                .likely_rename
                .as_ref()
                .map(|hint| (hint.from_name, hint.to_name));
            entries.insert((delta.class, delta.target, hint));
        }
        entries.into_iter().collect()
    }

    fn bridge_production_gate_pass(
        deltas: &[FingerprintDelta],
        flags: crate::core::port_gate::PortFlags,
    ) -> bool {
        let drift_failed = deltas
            .iter()
            .any(|delta| !classify_delta(flags, delta.class).allowed);
        decide_gate(false, false, drift_failed).passed
    }

    #[test]
    fn production_and_model_agree_on_rename_and_gate_semantics() {
        fn spec(schemas: Value, path_ref: &str) -> Value {
            json!({
                "openapi": "3.1.0",
                "paths": {
                    "/a": {
                        "get": {
                            "operationId": "getA",
                            "responses": {
                                "200": {
                                    "description": "ok",
                                    "content": {
                                        "application/json": {
                                            "schema": { "$ref": format!("#/components/schemas/{path_ref}") }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                "components": { "schemas": schemas }
            })
        }

        let cascade_old = spec(
            json!({
                "A": {
                    "type": "object",
                    "required": ["b"],
                    "properties": { "b": { "$ref": "#/components/schemas/B" } }
                },
                "B": { "type": "object", "properties": { "value": { "type": "string" } } }
            }),
            "A",
        );
        let mut cascade_new = cascade_old.clone();
        let old_a = cascade_old["components"]["schemas"]["A"].clone();
        let old_b = cascade_old["components"]["schemas"]["B"].clone();
        cascade_new["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("A");
        let mut new_b = old_a;
        replace_ref(&mut new_b, "B", "C");
        cascade_new["components"]["schemas"]["B"] = new_b;
        cascade_new["components"]["schemas"]["C"] = old_b;
        replace_ref(&mut cascade_new, "A", "B");

        let self_old = spec(
            json!({
                "Node": {
                    "type": "object",
                    "properties": {
                        "children": {
                            "type": "array",
                            "items": { "$ref": "#/components/schemas/Node" }
                        }
                    }
                }
            }),
            "Node",
        );
        let mut self_new = self_old.clone();
        let node = self_old["components"]["schemas"]["Node"].clone();
        self_new["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("Node");
        self_new["components"]["schemas"]["TreeNode"] = node;
        replace_ref(&mut self_new, "Node", "TreeNode");

        let swap_old = spec(
            json!({
                "A": { "type": "string" },
                "B": { "type": "integer" },
                "Wrapper": {
                    "type": "object",
                    "properties": { "w": { "$ref": "#/components/schemas/A" } }
                }
            }),
            "A",
        );
        let mut swap_new = swap_old.clone();
        swap_new["components"]["schemas"]["A"] = json!({ "type": "integer" });
        swap_new["components"]["schemas"]["B"] = json!({ "type": "string" });
        swap_new["components"]["schemas"]["Wrapper"]["properties"]["w"]["$ref"] =
            json!("#/components/schemas/B");
        replace_ref(&mut swap_new, "A", "B");

        let reuse_old = spec(
            json!({
                "A": { "type": "string" },
                "Old": { "type": "boolean" }
            }),
            "A",
        );
        let reuse_new = spec(
            json!({
                "A": { "type": "integer" },
                "New": { "type": "boolean" }
            }),
            "A",
        );

        let prose_old = spec(
            json!({ "A": { "type": "string", "description": "old prose" } }),
            "A",
        );
        let prose_new = spec(
            json!({ "A": { "type": "string", "description": "rewritten prose" } }),
            "A",
        );

        let added_old = spec(
            json!({
                "A": { "type": "string" },
                "B": { "type": "integer" }
            }),
            "A",
        );
        let added_new = spec(
            json!({
                "A": { "type": "boolean" },
                "C": { "type": "string" }
            }),
            "A",
        );

        let ref_follows_old = spec(
            json!({
                "A": { "type": "string" },
                "Wrapper": {
                    "type": "object",
                    "properties": { "w": { "$ref": "#/components/schemas/A" } }
                }
            }),
            "A",
        );
        let mut ref_follows_new = ref_follows_old.clone();
        let a_shape = ref_follows_old["components"]["schemas"]["A"].clone();
        ref_follows_new["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("A");
        ref_follows_new["components"]["schemas"]["B"] = a_shape;
        replace_ref(&mut ref_follows_new, "A", "B");

        let cases: Vec<(&str, Value, Value, bool)> = vec![
            ("cascade", cascade_old, cascade_new, true),
            ("self_ref_rename", self_old, self_new, true),
            ("swap", swap_old, swap_new, false),
            ("reuse", reuse_old, reuse_new, false),
            ("prose_edit", prose_old, prose_new, true),
            ("added_missing_changed", added_old, added_new, false),
            ("ref_follows_rename", ref_follows_old, ref_follows_new, true),
        ];
        let both_flags = PortFlags {
            allow_added: true,
            allow_missing: true,
            ..PortFlags::default()
        };
        for (name, old_spec, new_spec, rename_only) in cases {
            let production_from = fingerprint(&old_spec);
            let production_to = fingerprint(&new_spec);
            let production_deltas = diff_fingerprints(&production_from, &production_to);
            let (model_from, model_to, schema_ids) =
                bridge_to_model(&production_from, &production_to);
            let model_deltas = model_diff_fingerprints(&model_from, &model_to);
            assert_eq!(
                bridge_production_schema_summary(&production_deltas, &schema_ids),
                bridge_model_schema_summary(&model_deltas, &schema_ids),
                "{name}: production vs model schema classification/hints differ; production={production_deltas:#?} model={model_deltas:#?}"
            );
            for flags in [PortFlags::default(), both_flags] {
                assert_eq!(
                    bridge_production_gate_pass(&production_deltas, flags),
                    gate_pass(flags, &model_from, &model_to, false),
                    "{name}: gate pass disagrees for flags={flags:?}"
                );
            }
            if rename_only {
                assert!(
                    gate_pass(both_flags, &model_from, &model_to, false),
                    "{name}: rename/prose case should pass under both allow flags"
                );
                assert!(
                    !gate_pass(PortFlags::default(), &model_from, &model_to, false)
                        || production_deltas.is_empty(),
                    "{name}: non-equal case should fail zero flags"
                );
            }
            if name == "ref_follows_rename" {
                assert!(
                    production_deltas
                        .iter()
                        .all(|delta| delta.kind != "schema_ref_changed"),
                    "production should suppress ref changes following a rename: {production_deltas:#?}"
                );
                let wrapper_id = schema_ids["Wrapper"];
                assert!(
                    model_deltas.iter().all(|delta| {
                        !(delta.class == FingerprintDeltaClass::Changed
                            && delta.target == wrapper_id)
                    }),
                    "model bridge should not classify wrapper as changed: {model_deltas:#?}"
                );
            }
            if name == "swap" {
                assert!(
                    production_deltas
                        .iter()
                        .any(|delta| delta.kind == "schema_ref_changed"),
                    "unanchored swap must not suppress ref drift: {production_deltas:#?}"
                );
            }
        }
    }

    fn replace_ref(value: &mut Value, old: &str, new: &str) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if key == "$ref"
                        && child.as_str().is_some_and(|reference| {
                            reference == format!("#/components/schemas/{old}")
                        })
                    {
                        *child = json!(format!("#/components/schemas/{new}"));
                    } else {
                        replace_ref(child, old, new);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    replace_ref(item, old, new);
                }
            }
            _ => {}
        }
    }
}
