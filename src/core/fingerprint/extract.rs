use crate::core::bundle::member;
use crate::io::pointer::unescape_token;
use crate::io::sha256::sha256_hex;
use serde_json::Value;
use std::collections::BTreeMap;

use super::diff::canonical_value;
use super::types::{
    AdditionalProperties, FINGERPRINT_VERSION, FingerprintDocument, HTTP_METHODS,
    MAX_FINGERPRINT_DEPTH, OperationFingerprint, ParameterFingerprint, RequestBodyFingerprint,
    ResponseFingerprint, SchemaShape, SecuritySchemeFingerprint, SseEventFingerprint,
    SseStreamFingerprint,
};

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

    let security_schemes = contract
        .get("components")
        .and_then(|components| components.get("securitySchemes"))
        .and_then(Value::as_object)
        .map(|schemes| {
            schemes
                .iter()
                .map(|(name, scheme)| {
                    let scheme = resolve_local_ref(contract, scheme, 0);
                    (name.clone(), extract_security_scheme(scheme))
                })
                .collect()
        })
        .unwrap_or_default();

    FingerprintDocument {
        fingerprint: FINGERPRINT_VERSION,
        operations,
        schemas,
        path_item_refs,
        security_schemes,
    }
}

pub(super) fn extract_security_scheme(scheme: &Value) -> SecuritySchemeFingerprint {
    let string_field = |key: &str| scheme.get(key).and_then(Value::as_str).map(str::to_owned);
    SecuritySchemeFingerprint {
        scheme_type: string_field("type"),
        scheme: string_field("scheme"),
        location: string_field("in"),
        name: string_field("name"),
        bearer_format: string_field("bearerFormat"),
        open_id_connect_url: string_field("openIdConnectUrl"),
        flows: scheme.get("flows").cloned(),
    }
}

pub(super) fn extract_operation(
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

pub(super) fn extract_parameter(_contract: &Value, parameter: &Value) -> ParameterFingerprint {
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

pub(super) fn extract_request_body(contract: &Value, body: &Value) -> RequestBodyFingerprint {
    let body = resolve_local_ref(contract, body, 0);
    let required = body
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let content = extract_content(contract, body.get("content"));
    RequestBodyFingerprint { required, content }
}

pub(super) fn extract_response(
    contract: &Value,
    status: &str,
    response: &Value,
) -> ResponseFingerprint {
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
    let sse = extract_sse_stream(response.get("x-nasca-sse"));
    ResponseFingerprint {
        status: status.to_owned(),
        headers,
        content,
        sse,
    }
}

pub(super) fn extract_sse_stream(value: Option<&Value>) -> Option<SseStreamFingerprint> {
    let map = value?.as_object()?;
    let id_ordering = map
        .get("idOrdering")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_owned();
    let last_event_id_reconnect = map
        .get("lastEventIdReconnect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let heartbeat_comment = map
        .get("heartbeat")
        .and_then(Value::as_object)
        .and_then(|hb| hb.get("comment"))
        .and_then(Value::as_str)
        .or_else(|| map.get("heartbeatComment").and_then(Value::as_str))
        .map(str::to_owned);
    let mut events = BTreeMap::new();
    if let Some(ev_map) = map.get("events").and_then(Value::as_object) {
        for (name, ev_val) in ev_map {
            let ev_obj = ev_val.as_object();
            let schema = ev_obj
                .and_then(|o| o.get("schema"))
                .map(|s| extract_schema(s, 0));
            let terminal = ev_obj
                .and_then(|o| o.get("terminal"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let reset = ev_obj
                .and_then(|o| o.get("reset"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            events.insert(
                name.clone(),
                SseEventFingerprint {
                    schema,
                    terminal,
                    reset,
                },
            );
        }
    }
    Some(SseStreamFingerprint {
        id_ordering,
        last_event_id_reconnect,
        heartbeat_comment,
        events,
    })
}

pub(super) fn extract_content(
    contract: &Value,
    content: Option<&Value>,
) -> BTreeMap<String, SchemaShape> {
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

pub(super) fn canonical_security(security: Option<&Value>) -> Vec<BTreeMap<String, Vec<String>>> {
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
            if let Some(events) = response
                .get("x-nasca-sse")
                .and_then(Value::as_object)
                .and_then(|sse| sse.get("events"))
                .and_then(Value::as_object)
            {
                for ev in events.values() {
                    if let Some(schema) = ev.get("schema") {
                        self.schemas.push(schema);
                    }
                }
            }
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

pub(super) const KNOWN_SCHEMA_KEYWORDS: &[&str] = &[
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
pub(super) const MAX_PATH_ITEM_REFS: usize = 64;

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
pub(super) fn local_ref_target<'a>(contract: &'a Value, value: &'a Value) -> Option<&'a Value> {
    let target = local_target(contract, value.get("$ref")?.as_str()?)?;
    (!std::ptr::eq(target, value)).then_some(target)
}

/// What a reference such as `#/components/schemas/Health` leads to.
pub(crate) fn local_target<'a>(contract: &'a Value, reference: &str) -> Option<&'a Value> {
    resolve_pointer(contract, reference.strip_prefix('#')?)
}

pub(super) fn resolve_pointer<'a>(contract: &'a Value, pointer: &str) -> Option<&'a Value> {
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
