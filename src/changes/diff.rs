use super::report::Change;
use super::schema_diff::{
    compact_json, describe_body, describe_parameter, diff_content, diff_schema_pair, parameter_key,
    parameters, responses, schema_type, schemas_equivalent,
};
use super::types::{HTTP_METHODS, MAX_SCHEMA_DEPTH, Severity};
use crate::core::fingerprint::{path_item_layers, path_item_member, path_item_place};
use crate::io::pointer::{append_token, route_pointer, schema_pointer, unescape_token};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// Spec view
// ---------------------------------------------------------------------------

/// One OpenAPI operation identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct OperationKey {
    pub(super) method: String,
    pub(super) path: String,
}

impl OperationKey {
    fn label(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

pub(super) struct PathItemParameters {
    pub(super) values: Vec<Value>,
    /// Pointer to the resolved path item, which differs from the alias under
    /// `paths` when the operation came through a path-item `$ref`.
    pub(super) pointer: String,
}

/// Indexed view of one OpenAPI document.
pub(super) struct SpecView {
    pub(super) doc: Value,
    pub(super) paths: usize,
    pub(super) operations: BTreeMap<OperationKey, Value>,
    /// Path-item-level parameters keyed by operation identity. Operation
    /// parameters override these by `(in, name)`.
    pub(super) path_item_parameters: BTreeMap<OperationKey, PathItemParameters>,
    pub(super) schemas: BTreeMap<String, Value>,
    /// Schema name -> operations that reference it.
    pub(super) schema_uses: BTreeMap<String, BTreeSet<String>>,
}

impl SpecView {
    pub(super) fn new(doc: &Value) -> Self {
        let mut operations = BTreeMap::new();
        let mut path_item_parameters = BTreeMap::new();
        if let Some(paths) = doc.get("paths").and_then(Value::as_object) {
            for (path, raw_item) in paths {
                let item = path_item_layers(doc, raw_item);
                let item_parameters = PathItemParameters {
                    values: path_item_member(&item, "parameters")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    pointer: parameters_owner(path, &item),
                };
                for method in HTTP_METHODS {
                    if let Some(operation) = path_item_member(&item, method) {
                        let key = OperationKey {
                            method: method.to_ascii_uppercase(),
                            path: path.clone(),
                        };
                        operations.insert(key.clone(), operation.clone());
                        path_item_parameters.insert(
                            key,
                            PathItemParameters {
                                values: item_parameters.values.clone(),
                                pointer: item_parameters.pointer.clone(),
                            },
                        );
                    }
                }
            }
        }
        let schemas: BTreeMap<String, Value> = doc
            .get("components")
            .and_then(|components| components.get("schemas"))
            .and_then(Value::as_object)
            .map(|schemas| {
                schemas
                    .iter()
                    .map(|(name, schema)| (name.clone(), schema.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut schema_uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (key, operation) in &operations {
            for name in reachable_schema_refs(doc, operation) {
                schema_uses.entry(name).or_default().insert(key.label());
            }
        }
        let paths = doc
            .get("paths")
            .and_then(Value::as_object)
            .map_or(0, serde_json::Map::len);
        Self {
            doc: doc.clone(),
            paths,
            operations,
            path_item_parameters,
            schemas,
            schema_uses,
        }
    }
}

/// The pointer of the layer of a path item that has its `parameters`, so that
/// evidence joins the element itself and not a child that an alias lacks.
fn parameters_owner(path: &str, layers: &[&Value]) -> String {
    path_item_place(layers, "parameters")
        .and_then(|(index, _)| layers.get(index.checked_sub(1)?))
        .and_then(|referrer| referrer.get("$ref")?.as_str()?.strip_prefix('#'))
        .map_or_else(|| append_token("/paths", path), str::to_owned)
}

/// Schema names reachable from `root` through local `$ref`s, following
/// component references to a fixed point (operation -> User -> Address, and
/// through `components.parameters` / `requestBodies` / `responses` / ...).
///
/// Traversal is iterative and capped at [`MAX_SCHEMA_DEPTH`] levels, so a
/// pathological document cannot overflow the stack.
fn reachable_schema_refs(doc: &Value, root: &Value) -> BTreeSet<String> {
    let mut schemas = BTreeSet::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<(&Value, usize)> = vec![(root, 0)];
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_SCHEMA_DEPTH {
            continue;
        }
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if key != "$ref" {
                        stack.push((child, depth + 1));
                        continue;
                    }
                    let Some(reference) = child.as_str() else {
                        continue;
                    };
                    if let Some(name) = schema_ref_name(reference) {
                        schemas.insert(name);
                    }
                    let Some(pointer) = reference.strip_prefix('#') else {
                        continue;
                    };
                    if visited.insert(pointer.to_owned())
                        && let Some(resolved) = resolve_pointer(doc, pointer)
                    {
                        stack.push((resolved, depth + 1));
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            _ => {}
        }
    }
    schemas
}

fn schema_ref_name(reference: &str) -> Option<String> {
    let rest = reference.strip_prefix("#/components/schemas/")?;
    let token = rest.split('/').next()?;
    if token.is_empty() {
        return None;
    }
    unescape_token(token).ok()
}

fn resolve_pointer<'a>(doc: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer.is_empty() {
        return Some(doc);
    }
    let rest = pointer.strip_prefix('/')?;
    let mut current = doc;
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

pub(super) fn resolve_json_ref<'a>(doc: &'a Value, value: &'a Value) -> &'a Value {
    let Some(reference) = value.get("$ref").and_then(Value::as_str) else {
        return value;
    };
    let Some(pointer) = reference.strip_prefix('#') else {
        return value;
    };
    resolve_pointer(doc, pointer).unwrap_or(value)
}

// ---------------------------------------------------------------------------
// Native structural diff
// ---------------------------------------------------------------------------

/// Operation counts for the summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Operations {
    pub(super) added: usize,
    pub(super) removed: usize,
    pub(super) changed: usize,
}

pub(super) struct NativeDiff {
    pub(super) changes: Vec<Change>,
    pub(super) operations: Operations,
}

/// Where a schema is used, which decides how strict a change is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Usage {
    Request,
    Response,
    Component,
}

pub(super) fn native_diff(from: &SpecView, to: &SpecView) -> NativeDiff {
    let mut changes = Vec::new();
    let mut operations = Operations::default();

    let mut removed: BTreeSet<OperationKey> = from
        .operations
        .keys()
        .filter(|key| !to.operations.contains_key(*key))
        .cloned()
        .collect();
    let mut added: BTreeSet<OperationKey> = to
        .operations
        .keys()
        .filter(|key| !from.operations.contains_key(*key))
        .cloned()
        .collect();
    operations.added = added.len();
    operations.removed = removed.len();

    // Pair path moves by operationId or a version-insensitive path before
    // reporting removed + added.
    let mut moved = Vec::new();
    for old_key in removed.clone() {
        let old_op = &from.operations[&old_key];
        let matched = added
            .iter()
            .find(|new_key| {
                operations_match_as_moved(&old_key, old_op, new_key, &to.operations[*new_key])
            })
            .cloned();
        if let Some(new_key) = matched {
            removed.remove(&old_key);
            added.remove(&new_key);
            moved.push((old_key, new_key));
        }
    }
    operations.added = added.len();
    operations.removed = removed.len();
    for (old_key, new_key) in moved {
        let before = route_pointer(&old_key.method, &old_key.path);
        let after = route_pointer(&new_key.method, &new_key.path);
        changes.push(
            Change::new("operation_moved", Severity::Breaking, after.clone())
                .with_operation(&new_key.method, &new_key.path)
                .with_before(format!("{} {}", old_key.method, old_key.path))
                .with_after(format!("{} {}", new_key.method, new_key.path))
                .with_pointer_before(before.clone())
                .with_pointer_after(after.clone())
                .with_affected_operations(vec![old_key.label(), new_key.label()]),
        );
        // A moved operation is still the same operation: report its internal
        // changes too, with old-side pointers for the before evidence.
        operations.changed += 1;
        diff_operation(
            &mut changes,
            from,
            to,
            &new_key,
            &from.operations[&old_key],
            &to.operations[&new_key],
            &after,
            &before,
        );
    }
    for key in removed {
        changes.push(
            Change::new(
                "operation_removed",
                Severity::Breaking,
                route_pointer(&key.method, &key.path),
            )
            .with_operation(&key.method, &key.path)
            .with_before(key.label()),
        );
    }
    for key in added {
        changes.push(
            Change::new(
                "operation_added",
                Severity::NonBreaking,
                route_pointer(&key.method, &key.path),
            )
            .with_operation(&key.method, &key.path)
            .with_after(key.label()),
        );
    }

    for (key, old_op) in &from.operations {
        let Some(new_op) = to.operations.get(key) else {
            continue;
        };
        if old_op != new_op {
            operations.changed += 1;
        }
        let base = route_pointer(&key.method, &key.path);
        diff_operation(&mut changes, from, to, key, old_op, new_op, &base, &base);
    }

    diff_schemas(&mut changes, from, to);

    NativeDiff {
        changes,
        operations,
    }
}

/// Whether two operations on different paths are the same endpoint moved:
/// same method (guaranteed by the key), and the same non-empty operationId or
/// the same path ignoring whole `v<digits>` segments.
fn operations_match_as_moved(
    old_key: &OperationKey,
    old: &Value,
    new_key: &OperationKey,
    new: &Value,
) -> bool {
    if old_key.method != new_key.method {
        return false;
    }
    let old_id = old.get("operationId").and_then(Value::as_str);
    let new_id = new.get("operationId").and_then(Value::as_str);
    if let (Some(old_id), Some(new_id)) = (old_id, new_id)
        && !old_id.is_empty()
        && old_id == new_id
    {
        return true;
    }
    normalized_path(&old_key.path) == normalized_path(&new_key.path)
}

pub(super) fn normalized_path(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            let lower = segment.to_ascii_lowercase();
            if lower.len() > 1
                && lower.starts_with('v')
                && lower[1..].chars().all(|ch| ch.is_ascii_digit())
            {
                "v"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[allow(clippy::too_many_arguments)]
fn diff_operation(
    changes: &mut Vec<Change>,
    from: &SpecView,
    to: &SpecView,
    key: &OperationKey,
    old_op: &Value,
    new_op: &Value,
    base: &str,
    base_before: &str,
) {
    let start = changes.len();
    // Parameters, keyed by (in, name) so list reordering is not a change.
    let old_params = parameters(old_op);
    let new_params = parameters(new_op);
    let old_index: BTreeMap<String, usize> = old_params
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| parameter_key(parameter).map(|key| (key, index)))
        .collect();
    let new_index: BTreeMap<String, usize> = new_params
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| parameter_key(parameter).map(|key| (key, index)))
        .collect();
    for (parameter_key_value, index) in &new_index {
        let pointer = append_token(&append_token(base, "parameters"), &index.to_string());
        match old_index.get(parameter_key_value) {
            None => {
                let parameter = &new_params[*index];
                let required = parameter
                    .get("required")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                changes.push(
                    Change::new(
                        "parameter_added",
                        if required {
                            Severity::Breaking
                        } else {
                            Severity::NonBreaking
                        },
                        pointer,
                    )
                    .with_operation(&key.method, &key.path)
                    .with_after(describe_parameter(parameter)),
                );
            }
            Some(old_position) => {
                let old_parameter = &old_params[*old_position];
                let new_parameter = &new_params[*index];
                diff_parameter(
                    changes,
                    &key.method,
                    &key.path,
                    &pointer,
                    &append_token(
                        &append_token(base_before, "parameters"),
                        &old_position.to_string(),
                    ),
                    old_parameter,
                    new_parameter,
                );
            }
        }
    }
    for (parameter_key_value, index) in &old_index {
        if new_index.contains_key(parameter_key_value) {
            continue;
        }
        let pointer = append_token(&append_token(base_before, "parameters"), &index.to_string());
        changes.push(
            Change::new("parameter_removed", Severity::Breaking, pointer)
                .with_operation(&key.method, &key.path)
                .with_before(describe_parameter(old_params[*index])),
        );
    }

    // Request body.
    let old_body = old_op.get("requestBody");
    let new_body = new_op.get("requestBody");
    let body_pointer = append_token(base, "requestBody");
    match (old_body, new_body) {
        (None, Some(body)) => {
            let required = body
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            changes.push(
                Change::new(
                    "request_body_added",
                    if required {
                        Severity::Breaking
                    } else {
                        Severity::NonBreaking
                    },
                    body_pointer,
                )
                .with_operation(&key.method, &key.path)
                .with_after(describe_body(body)),
            );
        }
        (Some(body), None) => {
            changes.push(
                Change::new("request_body_removed", Severity::Breaking, body_pointer)
                    .with_operation(&key.method, &key.path)
                    .with_before(describe_body(body)),
            );
        }
        (Some(old_body), Some(new_body)) => {
            let old_required = old_body
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let new_required = new_body
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if old_required != new_required {
                changes.push(
                    Change::new(
                        "request_body_required_changed",
                        if new_required {
                            Severity::Breaking
                        } else {
                            Severity::NonBreaking
                        },
                        body_pointer.clone(),
                    )
                    .with_operation(&key.method, &key.path)
                    .with_before(format!("required={old_required}"))
                    .with_after(format!("required={new_required}")),
                );
            }
            diff_content(
                changes,
                from,
                to,
                &key.method,
                &key.path,
                &body_pointer,
                Usage::Request,
                old_body.get("content"),
                new_body.get("content"),
            );
        }
        (None, None) => {}
    }

    // Responses by status key.
    let old_responses = responses(old_op);
    let new_responses = responses(new_op);
    for (status, old_response) in &old_responses {
        let pointer = append_token(&append_token(base, "responses"), status);
        match new_responses.get(status) {
            None => changes.push(
                Change::new("response_removed", Severity::Breaking, pointer)
                    .with_operation(&key.method, &key.path)
                    .with_before(format!("status {status}"))
                    .with_affected_operations(vec![key.label()]),
            ),
            Some(new_response) => {
                diff_content(
                    changes,
                    from,
                    to,
                    &key.method,
                    &key.path,
                    &pointer,
                    Usage::Response,
                    old_response.get("content"),
                    new_response.get("content"),
                );
            }
        }
    }
    for status in new_responses.keys() {
        if old_responses.contains_key(status) {
            continue;
        }
        let pointer = append_token(&append_token(base, "responses"), status);
        changes.push(
            Change::new("response_added", Severity::NonBreaking, pointer)
                .with_operation(&key.method, &key.path)
                .with_after(format!("status {status}")),
        );
    }

    // Security requirements are not structurally classified; flag changes
    // for review.
    if old_op.get("security") != new_op.get("security") {
        changes.push(
            Change::new(
                "operation_security_changed",
                Severity::Review,
                base.to_owned(),
            )
            .with_operation(&key.method, &key.path)
            .with_before(compact_json(old_op.get("security")))
            .with_after(compact_json(new_op.get("security"))),
        );
    }

    if base_before != base {
        for change in &mut changes[start..] {
            if change.pointer_before.is_none()
                && let Some(rest) = change.pointer.strip_prefix(base)
            {
                change.pointer_before = Some(format!("{base_before}{rest}"));
            }
        }
    }
}

/// Compare the `components.schemas` section, pairing structurally identical
/// removed/added schemas as renames first.
fn diff_schemas(changes: &mut Vec<Change>, from: &SpecView, to: &SpecView) {
    let mut removed: BTreeSet<String> = from
        .schemas
        .keys()
        .filter(|name| !to.schemas.contains_key(*name))
        .cloned()
        .collect();
    let mut added: BTreeSet<String> = to
        .schemas
        .keys()
        .filter(|name| !from.schemas.contains_key(*name))
        .cloned()
        .collect();

    for old_name in removed.clone() {
        let Some(new_name) = added.iter().find(|new_name| {
            schemas_equivalent(
                &from.doc,
                &to.doc,
                &from.schemas[&old_name],
                &to.schemas[*new_name],
            )
        }) else {
            continue;
        };
        let new_name = new_name.clone();
        removed.remove(&old_name);
        added.remove(&new_name);
        let before_pointer = schema_pointer(&old_name);
        let after_pointer = schema_pointer(&new_name);
        let mut affected = BTreeSet::new();
        if let Some(uses) = from.schema_uses.get(&old_name) {
            affected.extend(uses.iter().cloned());
        }
        if let Some(uses) = to.schema_uses.get(&new_name) {
            affected.extend(uses.iter().cloned());
        }
        changes.push(
            Change::new("schema_renamed", Severity::Review, after_pointer.clone())
                .with_before(old_name)
                .with_after(new_name)
                .with_pointer_before(before_pointer)
                .with_pointer_after(after_pointer)
                .with_affected_operations(affected.into_iter().collect()),
        );
    }

    for name in removed {
        let severity = if from.schema_uses.contains_key(&name) {
            Severity::Breaking
        } else {
            Severity::Review
        };
        changes.push(
            Change::new("schema_removed", severity, schema_pointer(&name))
                .with_before(name.clone())
                .with_affected_operations(
                    from.schema_uses
                        .get(&name)
                        .map(|uses| uses.iter().cloned().collect())
                        .unwrap_or_default(),
                ),
        );
    }
    for name in added {
        changes.push(
            Change::new("schema_added", Severity::NonBreaking, schema_pointer(&name))
                .with_after(name),
        );
    }
    for (name, old_schema) in &from.schemas {
        let Some(new_schema) = to.schemas.get(name) else {
            continue;
        };
        diff_schema_pair(
            changes,
            from,
            to,
            old_schema,
            new_schema,
            &schema_pointer(name),
            Usage::Component,
            None,
            0,
        );
    }
}

fn diff_parameter(
    changes: &mut Vec<Change>,
    method: &str,
    path: &str,
    new_pointer: &str,
    old_pointer: &str,
    old_parameter: &Value,
    new_parameter: &Value,
) {
    let old_required = old_parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let new_required = new_parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if old_required != new_required {
        changes.push(
            Change::new(
                "parameter_required_changed",
                if new_required {
                    Severity::Breaking
                } else {
                    Severity::NonBreaking
                },
                new_pointer.to_owned(),
            )
            .with_operation(method, path)
            .with_before(format!("required={old_required}"))
            .with_after(format!("required={new_required}"))
            .with_pointer_before(old_pointer.to_owned())
            .with_pointer_after(new_pointer.to_owned()),
        );
    }
    let old_schema = old_parameter.get("schema");
    let new_schema = new_parameter.get("schema");
    if old_schema != new_schema {
        let old_type = schema_type(&old_schema.cloned().unwrap_or(Value::Null));
        let new_type = schema_type(&new_schema.cloned().unwrap_or(Value::Null));
        let severity = if old_type != new_type {
            Severity::Breaking
        } else {
            Severity::Review
        };
        changes.push(
            Change::new(
                if old_type != new_type {
                    "parameter_type_changed"
                } else {
                    "parameter_schema_changed"
                },
                severity,
                new_pointer.to_owned(),
            )
            .with_operation(method, path)
            .with_before(compact_json(old_schema))
            .with_after(compact_json(new_schema))
            .with_pointer_before(old_pointer.to_owned())
            .with_pointer_after(new_pointer.to_owned()),
        );
    }
}
