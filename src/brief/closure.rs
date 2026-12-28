use super::manifest::{BriefError, BriefSource, SCHEMA_REF_PREFIX};
use super::markdown::{BriefElement, CycleMarker, CycleMarkers};
use crate::core::brief::reference_closure;
use crate::core::fingerprint::{path_item_layers, path_item_member};
use crate::core::fragment::Bound;
use crate::core::schema_places::{mentioned_name, shape_references};
use crate::fingerprint::{OperationFingerprint, SchemaShape};
use crate::io::openapi_emit::PointerEvidence;
use crate::io::pointer::{append_token, enum_value_pointer, schema_pointer, unescape_token};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn raw_operation<'a>(
    contract: &'a Value,
    method: &str,
    path: &str,
) -> Option<&'a Value> {
    path_item_member(&raw_path_item(contract, path), &method.to_ascii_lowercase())
}

/// The layers of a path item, or none when the contract has no such path.
pub(super) fn raw_path_item<'a>(contract: &'a Value, path: &str) -> Vec<&'a Value> {
    contract
        .get("paths")
        .and_then(|paths| paths.get(path))
        .map(|item| path_item_layers(contract, item))
        .unwrap_or_default()
}

pub(super) fn schema_references(
    value: &Value,
    pointer: &str,
) -> Result<Vec<(String, String)>, BriefError> {
    let mut refs = Vec::new();
    collect_schema_references(value, pointer, &mut refs)?;
    refs.sort();
    refs.dedup();
    Ok(refs)
}

pub(super) fn collect_schema_references(
    value: &Value,
    pointer: &str,
    refs: &mut Vec<(String, String)>,
) -> Result<(), BriefError> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let child_pointer = append_token(pointer, key);
                if key == "$ref"
                    && let Some(reference) = child.as_str()
                    && let Some(rest) = reference.strip_prefix(SCHEMA_REF_PREFIX)
                {
                    if rest.is_empty() || rest.contains('/') {
                        return Err(BriefError::DanglingRef {
                            pointer: child_pointer,
                            target: reference.to_owned(),
                        });
                    }
                    let target = unescape_token(rest).map_err(|err| BriefError::DanglingRef {
                        pointer: child_pointer.clone(),
                        target: err.to_string(),
                    })?;
                    refs.push((target, child_pointer.clone()));
                }
                collect_schema_references(child, &child_pointer, refs)?;
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                collect_schema_references(child, &append_token(pointer, &index.to_string()), refs)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn transitive_closure(
    contract: &Value,
    roots: &[(String, String)],
) -> Result<BTreeSet<String>, BriefError> {
    let mut edges = BTreeMap::new();
    if let Some(schemas) = contract
        .get("components")
        .and_then(|components| components.get("schemas"))
        .and_then(Value::as_object)
    {
        for (name, schema) in schemas {
            let pointer = schema_pointer(name);
            let references = schema_references(schema, &pointer)?;
            for (target, ref_pointer) in &references {
                if resolve_pointer(contract, &schema_pointer(target)).is_none() {
                    return Err(BriefError::DanglingRef {
                        pointer: ref_pointer.clone(),
                        target: target.clone(),
                    });
                }
            }
            edges.insert(
                name.clone(),
                references
                    .into_iter()
                    .map(|(target, _)| target)
                    .collect::<Vec<_>>(),
            );
        }
    }
    for (name, pointer) in roots {
        if resolve_pointer(contract, &schema_pointer(name)).is_none() {
            return Err(BriefError::DanglingRef {
                pointer: pointer.clone(),
                target: name.clone(),
            });
        }
    }
    let root_names = roots
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    Ok(reference_closure(&root_names, &edges))
}

pub(super) fn closure_with_cycles(
    contract: &Value,
    roots: &[(String, String)],
) -> Result<(BTreeSet<String>, CycleMarkers), BriefError> {
    let mut visited = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut markers: BTreeMap<String, Vec<CycleMarker>> = BTreeMap::new();
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(schemas) = contract
        .get("components")
        .and_then(|components| components.get("schemas"))
        .and_then(Value::as_object)
    {
        for (name, schema) in schemas {
            let pointer = schema_pointer(name);
            graph.insert(
                name.clone(),
                schema_references(schema, &pointer)?
                    .into_iter()
                    .map(|(target, _)| target)
                    .collect(),
            );
        }
    }
    let mut roots = roots.to_vec();
    roots.sort();
    roots.dedup();
    for (name, pointer) in roots {
        visit_cycles(
            contract,
            &graph,
            &name,
            &pointer,
            &mut visited,
            &mut visiting,
            &mut markers,
        )?;
    }
    for markers in markers.values_mut() {
        markers.sort_by(|left, right| left.pointer.cmp(&right.pointer));
        markers
            .dedup_by(|left, right| left.pointer == right.pointer && left.target == right.target);
    }
    Ok((visited, markers))
}

pub(super) fn visit_cycles(
    contract: &Value,
    graph: &BTreeMap<String, Vec<String>>,
    name: &str,
    pointer: &str,
    visited: &mut BTreeSet<String>,
    visiting: &mut BTreeSet<String>,
    markers: &mut BTreeMap<String, Vec<CycleMarker>>,
) -> Result<(), BriefError> {
    if visited.contains(name) {
        return Ok(());
    }
    let schema_pointer = schema_pointer(name);
    let schema =
        resolve_pointer(contract, &schema_pointer).ok_or_else(|| BriefError::DanglingRef {
            pointer: pointer.to_owned(),
            target: name.to_owned(),
        })?;
    visiting.insert(name.to_owned());
    for (target, ref_pointer) in schema_references(schema, &schema_pointer)? {
        if visiting.contains(&target)
            && crate::core::brief::closes_cycle(graph, &name.to_owned(), &target)
        {
            markers
                .entry(name.to_owned())
                .or_default()
                .push(CycleMarker {
                    pointer: ref_pointer,
                    reference: format!(
                        "{SCHEMA_REF_PREFIX}{}",
                        crate::io::pointer::escape_token(&target)
                    ),
                    target,
                });
        } else {
            visit_cycles(
                contract,
                graph,
                &target,
                &ref_pointer,
                visited,
                visiting,
                markers,
            )?;
        }
    }
    visiting.remove(name);
    visited.insert(name.to_owned());
    Ok(())
}

pub(super) fn resolve_pointer<'a>(contract: &'a Value, pointer: &str) -> Option<&'a Value> {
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

/// Return the transitive schema names referenced by an operation fingerprint.
/// Used by the port gate to scope component diffs to the manifest operations.
#[must_use]
pub fn operation_schema_closure(
    document: &crate::fingerprint::FingerprintDocument,
    operation: &OperationFingerprint,
) -> BTreeSet<String> {
    let mut roots = BTreeSet::new();
    for parameter in &operation.parameters {
        collect_shape_refs(&parameter.schema, &mut roots);
    }
    if let Some(body) = &operation.request_body {
        for schema in body.content.values() {
            collect_shape_refs(schema, &mut roots);
        }
    }
    for response in &operation.responses {
        for schema in response.headers.values() {
            collect_shape_refs(schema, &mut roots);
        }
        for schema in response.content.values() {
            collect_shape_refs(schema, &mut roots);
        }
    }
    let mut closure = BTreeSet::new();
    let mut pending: Vec<String> = roots.into_iter().collect();
    while let Some(name) = pending.pop() {
        if !closure.insert(name.clone()) {
            continue;
        }
        if let Some(schema) = document.schemas.get(&name) {
            let mut refs = BTreeSet::new();
            collect_shape_refs(schema, &mut refs);
            pending.extend(refs);
        }
    }
    closure
}

/// The schemas that `schema` refers to, in any subschema and in the keywords that
/// the fingerprint keeps as they are written.
pub(super) fn collect_shape_refs(schema: &SchemaShape, refs: &mut BTreeSet<String>) {
    refs.extend(shape_references(schema).filter_map(mentioned_name));
    for child in schema.children() {
        collect_shape_refs(child, refs);
    }
}

pub(super) fn element(
    pointer: &str,
    value: &Value,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    let source = evidence
        .get(pointer)
        .ok_or_else(|| BriefError::MissingSource {
            pointer: pointer.to_owned(),
            reason: "no verified evidence entry exists".to_owned(),
        })
        .and_then(|entry| BriefSource::from_evidence(pointer, entry))?;
    out.push(BriefElement {
        pointer: pointer.to_owned(),
        value: value.clone(),
        source,
    });
    Ok(())
}

pub(super) fn collect_operation_elements(
    operation: &Value,
    path_parameters: Option<&Value>,
    path: &str,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    element(pointer, operation, evidence, out)?;
    if let Some(parameters) = path_parameters.and_then(Value::as_array) {
        let path_item_base = append_token(&append_token("/paths", path), "parameters");
        for (index, parameter) in parameters.iter().enumerate() {
            element(
                &append_token(&path_item_base, &index.to_string()),
                parameter,
                evidence,
                out,
            )?;
        }
    }
    if let Some(parameters) = operation.get("parameters").and_then(Value::as_array) {
        for (index, parameter) in parameters.iter().enumerate() {
            let parameter_pointer =
                append_token(&append_token(pointer, "parameters"), &index.to_string());
            element(&parameter_pointer, parameter, evidence, out)?;
            if let Some(schema) = parameter.get("schema") {
                collect_constraints(schema, &parameter_pointer, evidence, out)?;
            }
        }
    }
    if let Some(body) = operation.get("requestBody") {
        let body_pointer = append_token(pointer, "requestBody");
        element(&body_pointer, body, evidence, out)?;
        collect_body_properties(body, &body_pointer, evidence, out)?;
    }
    if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
        for (status, response) in responses {
            let response_pointer = append_token(&append_token(pointer, "responses"), status);
            element(&response_pointer, response, evidence, out)?;
            if let Some(headers) = response.get("headers").and_then(Value::as_object) {
                for (name, header) in headers {
                    let header_pointer =
                        append_token(&append_token(&response_pointer, "headers"), name);
                    element(&header_pointer, header, evidence, out)?;
                    if let Some(schema) = header.get("schema") {
                        collect_constraints(schema, &header_pointer, evidence, out)?;
                        if let Some(pattern) = schema.get("pattern") {
                            let pointer = append_token(&header_pointer, "pattern");
                            element(&pointer, pattern, evidence, out)?;
                        }
                    }
                    collect_property_children(header, &header_pointer, evidence, out)?;
                }
            }
            collect_body_properties(response, &response_pointer, evidence, out)?;
        }
    }
    if let Some(security) = operation.get("security") {
        element(&append_token(pointer, "security"), security, evidence, out)?;
    }
    Ok(())
}

pub(super) fn collect_body_properties(
    body: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    if let Some(content) = body.get("content").and_then(Value::as_object) {
        for media in content.values() {
            if let Some(schema) = media.get("schema") {
                collect_property_children(schema, pointer, evidence, out)?;
            }
        }
    }
    Ok(())
}

pub(super) fn collect_schema_elements(
    schema: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    element(pointer, schema, evidence, out)?;
    collect_constraints(schema, pointer, evidence, out)?;
    if schema.get("$ref").is_none()
        && let Some(pattern) = schema.get("pattern")
    {
        element(&append_token(pointer, "pattern"), pattern, evidence, out)?;
    }
    collect_property_children(schema, pointer, evidence, out)
}

/// The allowed values and the bounds of `schema`, whose evidence pointers start
/// with `pointer`. The `null` of a nullable type has no evidence of its own.
pub(super) fn collect_constraints(
    schema: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    let values = schema.get("enum").and_then(Value::as_array);
    for (index, value) in values.into_iter().flatten().enumerate() {
        if !value.is_null() {
            element(&enum_value_pointer(pointer, index), value, evidence, out)?;
        }
    }
    for bound in Bound::ALL {
        if let Some(value) = schema.get(bound.keyword()) {
            element(
                &append_token(pointer, bound.keyword()),
                value,
                evidence,
                out,
            )?;
        }
    }
    Ok(())
}

pub(super) fn collect_property_children(
    schema: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            let property_pointer = append_token(&append_token(pointer, "properties"), name);
            collect_schema_elements(property, &property_pointer, evidence, out)?;
        }
    }
    if let Some(additional) = schema.get("additionalProperties")
        && (additional.is_object() || additional.is_boolean())
    {
        collect_schema_elements(
            additional,
            &append_token(pointer, "additionalProperties"),
            evidence,
            out,
        )?;
    }
    if let Some(items) = schema.get("items")
        && (items.is_object() || items.is_boolean())
    {
        collect_schema_elements(items, &append_token(pointer, "items"), evidence, out)?;
    }
    for keyword in ["oneOf", "anyOf", "allOf", "prefixItems"] {
        if let Some(items) = schema.get(keyword).and_then(Value::as_array) {
            let base = append_token(pointer, keyword);
            for (index, item) in items.iter().enumerate() {
                if item.is_object() || item.is_boolean() {
                    collect_schema_elements(
                        item,
                        &append_token(&base, &index.to_string()),
                        evidence,
                        out,
                    )?;
                }
            }
        }
    }
    if let Some(not) = schema.get("not")
        && (not.is_object() || not.is_boolean())
    {
        collect_schema_elements(not, &append_token(pointer, "not"), evidence, out)?;
    }
    if let Some(properties) = schema.get("patternProperties").and_then(Value::as_object) {
        let base = append_token(pointer, "patternProperties");
        for (pattern, property) in properties {
            collect_schema_elements(property, &append_token(&base, pattern), evidence, out)?;
        }
    }
    Ok(())
}
