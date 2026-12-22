//! Versioned structural fingerprint of an assembled OpenAPI 3.1 contract
//! (issue #138).
//!
//! The fingerprint is the single shared definition of what is **structural**
//! versus **prose** for a contract:
//!
//! - **Prose (ignored):** `summary`, `description`, `example`/`examples`,
//!   `externalDocs`, and `tags`.
//! - **Structural (compared):** paths, methods, `operationId`, parameter
//!   name/in/required/schema, status codes, response headers, content types,
//!   security requirements, and schema `type`/`format`/`enum`/`pattern`/
//!   bounds/`nullable`/`default`/`additionalProperties`/`required` sets/
//!   `items`/`properties`, plus `$ref` targets.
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

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::io::pointer::{append_token, route_pointer, schema_pointer, unescape_token};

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
];

/// Canonical structural fields compared by the fingerprint.
pub const STRUCTURAL_FIELDS: &[&str] = &[
    "paths",
    "methods",
    "operationId",
    "parameters.name",
    "parameters.in",
    "parameters.required",
    "parameters.schema",
    "responses.status",
    "responses.headers",
    "content_types",
    "security",
    "schema.type",
    "schema.format",
    "schema.enum",
    "schema.pattern",
    "schema.bounds",
    "schema.nullable",
    "schema.default",
    "schema.additionalProperties",
    "schema.required",
    "schema.items",
    "schema.properties",
    "schema.$ref",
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
        added: &[
            "operation.deprecated",
            "schema.readOnly",
            "schema.writeOnly",
        ],
        removed: &[],
        redefined: &[],
        note: "reserved next version for skew diagnostics; not emitted by this release",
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
    /// Set when traversal stopped at [`MAX_FINGERPRINT_DEPTH`].
    #[serde(
        rename = "x-fingerprint-truncated",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub truncated: Option<bool>,
}

impl SchemaShape {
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
    if let Some(paths) = contract.get("paths").and_then(Value::as_object) {
        for (path, item) in paths {
            if !item.is_object() {
                continue;
            }
            for method in HTTP_METHODS {
                if let Some(operation) = item.get(method) {
                    operations.push(extract_operation(contract, item, method, path, operation));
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
    }
}

fn extract_operation(
    contract: &Value,
    path_item: &Value,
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
    for source in [path_item.get("parameters"), operation.get("parameters")] {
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
            headers.insert(name.clone(), schema);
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
            result.insert(media_type.to_ascii_lowercase(), schema);
        }
    }
    result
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

fn extract_schema(value: &Value, depth: usize) -> SchemaShape {
    if depth > MAX_FINGERPRINT_DEPTH {
        return SchemaShape {
            truncated: Some(true),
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
        truncated: None,
    }
}

fn resolve_local_ref<'a>(contract: &'a Value, value: &'a Value, depth: usize) -> &'a Value {
    if depth > 8 {
        return value;
    }
    let Some(reference) = value.get("$ref").and_then(Value::as_str) else {
        return value;
    };
    let Some(pointer) = reference.strip_prefix('#') else {
        return value;
    };
    let Some(resolved) = resolve_pointer(contract, pointer) else {
        return value;
    };
    if std::ptr::eq(resolved, value) {
        return value;
    }
    resolve_local_ref(contract, resolved, depth + 1)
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
            (Some(old), Some(new)) => !renames.get(old).is_some_and(|mapped| mapped == new),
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

fn schema_renames(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
) -> BTreeMap<String, String> {
    let removed: Vec<&String> = from
        .schemas
        .keys()
        .filter(|name| !to.schemas.contains_key(*name))
        .collect();
    let added: Vec<&String> = to
        .schemas
        .keys()
        .filter(|name| !from.schemas.contains_key(*name))
        .collect();
    let mut renames: BTreeMap<String, String> = BTreeMap::new();
    let mut used_added: BTreeSet<String> = BTreeSet::new();
    for old_name in &removed {
        if let Some(new_name) = added.iter().find(|new_name| {
            !used_added.contains(new_name.as_str())
                && from.schemas.get(old_name.as_str()) == to.schemas.get(new_name.as_str())
        }) {
            renames.insert((*old_name).clone(), (*new_name).clone());
            used_added.insert((*new_name).clone());
        }
    }
    renames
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
    let removed: Vec<&String> = from
        .schemas
        .keys()
        .filter(|name| !to.schemas.contains_key(*name))
        .collect();
    let added: Vec<&String> = to
        .schemas
        .keys()
        .filter(|name| !from.schemas.contains_key(*name))
        .collect();
    for name in &removed {
        let pointer = schema_pointer(name);
        let mut change = delta("schema_removed", FingerprintDeltaClass::Missing, pointer);
        change.before = Some((*name).clone());
        if let Some(new_name) = renames.get(*name) {
            change.likely_rename = Some(LikelyRename {
                from: (*name).clone(),
                to: new_name.clone(),
            });
        }
        deltas.push(change);
    }
    for name in &added {
        let pointer = schema_pointer(name);
        let mut change = delta("schema_added", FingerprintDeltaClass::Added, pointer);
        change.after = Some((*name).clone());
        if let Some((old_name, _)) = renames.iter().find(|(_, new_name)| *new_name == *name) {
            change.likely_rename = Some(LikelyRename {
                from: old_name.clone(),
                to: (*name).clone(),
            });
        }
        deltas.push(change);
    }
    for (name, old_schema) in &from.schemas {
        let Some(new_schema) = to.schemas.get(name) else {
            continue;
        };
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
    if from.truncated != to.truncated {
        let mut change = delta(
            "schema_truncated_changed",
            FingerprintDeltaClass::Changed,
            pointer,
        );
        change.before = Some(
            from.truncated
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
        change.after = Some(
            to.truncated
                .map_or_else(|| "(absent)".to_owned(), |value| value.to_string()),
        );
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

/// Convenience helper for tests and future briefs: build a minimal JSON
/// value for a fingerprint document (same as serde serialization).
#[must_use]
pub fn to_json(document: &FingerprintDocument) -> Value {
    serde_json::to_value(document).unwrap_or_else(|_| json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(metadata.structural_fields.contains(&"schema.format"));
        assert!(metadata.prose_fields.contains(&"description"));
        let changed = changed_fields_between(1, 2);
        assert!(changed.contains("operation.deprecated"), "{changed}");
        assert!(changed.contains("schema.readOnly"), "{changed}");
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
