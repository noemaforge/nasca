use super::diff::{SpecView, Usage, resolve_json_ref};
use super::report::Change;
use super::types::{MAX_SCHEMA_DEPTH, Severity};
use crate::fingerprint::normalize_media_type;
use crate::io::pointer::append_token;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn parameters(operation: &Value) -> Vec<&Value> {
    operation
        .get("parameters")
        .and_then(Value::as_array)
        .map(|parameters| parameters.iter().collect())
        .unwrap_or_default()
}

pub(super) fn parameter_key(parameter: &Value) -> Option<String> {
    let name = parameter.get("name")?.as_str()?;
    let location = parameter.get("in")?.as_str()?;
    Some(format!("{location}:{name}"))
}

pub(super) fn describe_parameter(parameter: &Value) -> String {
    let name = parameter
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("(unnamed)");
    let location = parameter
        .get("in")
        .and_then(Value::as_str)
        .unwrap_or("(unknown)");
    let required = parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    format!("{name} (in {location}, required={required})")
}

pub(super) fn responses(operation: &Value) -> BTreeMap<String, Value> {
    operation
        .get("responses")
        .and_then(Value::as_object)
        .map(|responses| {
            responses
                .iter()
                .map(|(status, response)| (status.clone(), response.clone()))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn describe_body(body: &Value) -> String {
    let required = body
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    format!("request body (required={required})")
}

fn media_schemas(content: Option<&Value>) -> BTreeMap<String, Value> {
    content
        .and_then(Value::as_object)
        .map(|content| {
            content
                .iter()
                .map(|(media_type, entry)| {
                    (
                        normalize_media_type(media_type),
                        entry.get("schema").cloned().unwrap_or(Value::Null),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn diff_content(
    changes: &mut Vec<Change>,
    from: &SpecView,
    to: &SpecView,
    method: &str,
    path: &str,
    pointer: &str,
    usage: Usage,
    old_content: Option<&Value>,
    new_content: Option<&Value>,
) {
    let old = media_schemas(old_content);
    let new = media_schemas(new_content);
    for (media_type, old_schema) in &old {
        match new.get(media_type) {
            None => changes.push(
                Change::new("media_type_removed", Severity::Breaking, pointer.to_owned())
                    .with_operation(method, path)
                    .with_before(format!("{media_type}: {}", compact_json(Some(old_schema)))),
            ),
            Some(new_schema) => diff_schema_pair(
                changes,
                from,
                to,
                old_schema,
                new_schema,
                pointer,
                usage,
                Some((method, path)),
                0,
            ),
        }
    }
    for media_type in new.keys() {
        if old.contains_key(media_type) {
            continue;
        }
        changes.push(
            Change::new(
                "media_type_added",
                Severity::NonBreaking,
                pointer.to_owned(),
            )
            .with_operation(method, path)
            .with_after(media_type.clone()),
        );
    }
}

pub(super) fn schema_type(value: &Value) -> String {
    match value.get("type") {
        Some(Value::String(schema_type)) => schema_type.clone(),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("|"),
        _ => "any".to_owned(),
    }
}

fn schema_type_set(value: &Value) -> BTreeSet<String> {
    match value.get("type") {
        Some(Value::String(schema_type)) => BTreeSet::from([schema_type.clone()]),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => BTreeSet::new(),
    }
}

fn type_change_severity(old: &Value, new: &Value) -> Severity {
    let old_set = schema_type_set(old);
    let new_set = schema_type_set(new);
    if old_set == new_set {
        return Severity::Review;
    }
    // An empty set means "no type constraint" (universal).
    let narrowed = if old_set.is_empty() {
        !new_set.is_empty()
    } else if new_set.is_empty() {
        false
    } else {
        new_set.is_subset(&old_set)
    };
    if narrowed {
        return Severity::Breaking;
    }
    let widened = if new_set.is_empty() {
        true
    } else if old_set.is_empty() {
        false
    } else {
        old_set.is_subset(&new_set)
    };
    if widened {
        let added: BTreeSet<&String> = new_set.difference(&old_set).collect();
        if added.iter().all(|value| value.as_str() == "null") {
            Severity::NonBreaking
        } else {
            Severity::Review
        }
    } else {
        Severity::Breaking
    }
}

fn object_properties(value: &Value) -> BTreeMap<String, Value> {
    value
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| {
            properties
                .iter()
                .map(|(name, schema)| (name.clone(), schema.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn required_set(value: &Value) -> BTreeSet<String> {
    value
        .get("required")
        .and_then(Value::as_array)
        .map(|required| {
            required
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn enum_values(value: &Value) -> Option<BTreeSet<String>> {
    value.get("enum").and_then(Value::as_array).map(|values| {
        values
            .iter()
            .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()))
            .collect()
    })
}

fn describe_schema(value: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(reference) = value.get("$ref").and_then(Value::as_str) {
        parts.push(format!("$ref={reference}"));
    }
    if value.get("type").is_some() {
        parts.push(format!("type={}", schema_type(value)));
    }
    if let Some(format) = value.get("format").and_then(Value::as_str) {
        parts.push(format!("format={format}"));
    }
    if let Some(values) = enum_values(value) {
        parts.push(format!(
            "enum=[{}]",
            values.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if parts.is_empty() {
        bounded_json(value, 160)
    } else {
        parts.join(" ")
    }
}

pub(super) fn compact_json(value: Option<&Value>) -> String {
    value
        .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()))
        .unwrap_or_else(|| "null".to_owned())
}

fn bounded_json(value: &Value, max: usize) -> String {
    let text = compact_json(Some(value));
    if text.chars().count() <= max {
        text
    } else {
        let mut truncated: String = text.chars().take(max).collect();
        truncated.push_str("...");
        truncated
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn diff_schema_pair(
    changes: &mut Vec<Change>,
    from: &SpecView,
    to: &SpecView,
    old: &Value,
    new: &Value,
    pointer: &str,
    usage: Usage,
    operation: Option<(&str, &str)>,
    depth: usize,
) {
    if depth > MAX_SCHEMA_DEPTH {
        let mut change = Change::new("schema_nesting_limit", Severity::Review, pointer.to_owned())
            .with_before("comparison stopped at the nesting cap")
            .with_after(format!("depth > {MAX_SCHEMA_DEPTH}"));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
        return;
    }
    let old_ref = old.get("$ref").and_then(Value::as_str);
    let new_ref = new.get("$ref").and_then(Value::as_str);
    if old_ref.is_some() || new_ref.is_some() {
        if old_ref != new_ref {
            let equivalent = schemas_equivalent(&from.doc, &to.doc, old, new);
            let mut change = Change::new(
                "schema_ref_changed",
                if equivalent {
                    Severity::Review
                } else {
                    Severity::Breaking
                },
                pointer.to_owned(),
            )
            .with_before(
                old_ref
                    .map(str::to_owned)
                    .unwrap_or_else(|| "(inline)".to_owned()),
            )
            .with_after(
                new_ref
                    .map(str::to_owned)
                    .unwrap_or_else(|| "(inline)".to_owned()),
            );
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
        return;
    }

    let old_type = schema_type(old);
    let new_type = schema_type(new);
    if old_type != new_type {
        let mut change = Change::new(
            "schema_type_changed",
            type_change_severity(old, new),
            pointer.to_owned(),
        )
        .with_before(old_type)
        .with_after(new_type);
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }

    let old_properties = object_properties(old);
    let new_properties = object_properties(new);
    let old_required = required_set(old);
    let new_required = required_set(new);

    // Pair property renames (same structure under a different name).
    let mut removed: BTreeSet<String> = old_properties
        .keys()
        .filter(|name| !new_properties.contains_key(*name))
        .cloned()
        .collect();
    let mut added: BTreeSet<String> = new_properties
        .keys()
        .filter(|name| !old_properties.contains_key(*name))
        .cloned()
        .collect();
    let mut renamed: BTreeMap<String, String> = BTreeMap::new();
    for old_name in removed.clone() {
        let Some(new_name) = added.iter().find(|new_name| {
            schemas_equivalent(
                &from.doc,
                &to.doc,
                &old_properties[&old_name],
                &new_properties[*new_name],
            )
        }) else {
            continue;
        };
        let new_name = new_name.clone();
        removed.remove(&old_name);
        added.remove(&new_name);
        renamed.insert(old_name.clone(), new_name.clone());
        let old_pointer = append_token(&append_token(pointer, "properties"), &old_name);
        let new_pointer = append_token(&append_token(pointer, "properties"), &new_name);
        let mut change = Change::new(
            "schema_property_renamed",
            Severity::Review,
            new_pointer.clone(),
        )
        .with_before(old_name.clone())
        .with_after(new_name.clone())
        .with_pointer_before(old_pointer)
        .with_pointer_after(new_pointer);
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }

    for name in &removed {
        let property = &old_properties[name];
        let severity = match usage {
            Usage::Response => Severity::Breaking,
            Usage::Request => {
                if old_required.contains(name) {
                    Severity::Breaking
                } else {
                    Severity::Review
                }
            }
            Usage::Component => Severity::Breaking,
        };
        let pointer = append_token(&append_token(pointer, "properties"), name);
        let mut change = Change::new("schema_property_removed", severity, pointer)
            .with_before(format!("{name}: {}", describe_schema(property)));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }
    for name in &added {
        let property = &new_properties[name];
        let severity = match usage {
            Usage::Request => {
                if new_required.contains(name) {
                    Severity::Breaking
                } else {
                    Severity::NonBreaking
                }
            }
            Usage::Response | Usage::Component => {
                if new_required.contains(name) {
                    Severity::Review
                } else {
                    Severity::NonBreaking
                }
            }
        };
        let pointer = append_token(&append_token(pointer, "properties"), name);
        let mut change = Change::new("schema_property_added", severity, pointer)
            .with_after(format!("{name}: {}", describe_schema(property)));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }

    for (name, old_property) in &old_properties {
        let Some(new_property) = new_properties.get(name) else {
            continue;
        };
        if renamed.values().any(|new_name| new_name == name) {
            continue;
        }
        let was_required = old_required.contains(name);
        let is_required = new_required.contains(name);
        if was_required != is_required {
            let severity = match (was_required, is_required, usage) {
                (false, true, Usage::Response) => Severity::NonBreaking,
                (false, true, _) => Severity::Breaking,
                (true, false, Usage::Response) => Severity::Breaking,
                (true, false, Usage::Component) => Severity::Review,
                (true, false, Usage::Request) => Severity::NonBreaking,
                (true, true, _) | (false, false, _) => Severity::Review,
            };
            let pointer = append_token(&append_token(pointer, "properties"), name);
            let mut change = Change::new("schema_property_required_changed", severity, pointer)
                .with_before(format!("required={was_required}"))
                .with_after(format!("required={is_required}"));
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
        let property_pointer = append_token(&append_token(pointer, "properties"), name);
        diff_schema_pair(
            changes,
            from,
            to,
            old_property,
            new_property,
            &property_pointer,
            usage,
            operation,
            depth + 1,
        );
    }

    let old_enum = enum_values(old);
    let new_enum = enum_values(new);
    if old_enum != new_enum
        && let (Some(old_values), Some(new_values)) = (old_enum, new_enum)
    {
        for removed_value in old_values.difference(&new_values) {
            let mut change = Change::new(
                "schema_enum_value_removed",
                Severity::Breaking,
                pointer.to_owned(),
            )
            .with_before(removed_value.clone());
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
        for added_value in new_values.difference(&old_values) {
            let mut change = Change::new(
                "schema_enum_value_added",
                Severity::Review,
                pointer.to_owned(),
            )
            .with_after(added_value.clone());
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
    }

    if let (Some(old_items), Some(new_items)) = (old.get("items"), new.get("items")) {
        let items_pointer = append_token(pointer, "items");
        diff_schema_pair(
            changes,
            from,
            to,
            old_items,
            new_items,
            &items_pointer,
            usage,
            operation,
            depth + 1,
        );
    }

    let old_format = old.get("format").and_then(Value::as_str);
    let new_format = new.get("format").and_then(Value::as_str);
    if old_format != new_format {
        let mut change = Change::new(
            "schema_format_changed",
            Severity::Review,
            pointer.to_owned(),
        )
        .with_before(old_format.unwrap_or("(none)"))
        .with_after(new_format.unwrap_or("(none)"));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }
}

/// Structural equality used for rename detection, resolving local `$ref`s
/// and ignoring annotations that do not change the payload shape.
pub(super) fn schemas_equivalent(
    old_doc: &Value,
    new_doc: &Value,
    old: &Value,
    new: &Value,
) -> bool {
    let mut visited = BTreeSet::new();
    equivalent_inner(old_doc, new_doc, old, new, &mut visited, 0)
}

fn equivalent_inner(
    old_doc: &Value,
    new_doc: &Value,
    old: &Value,
    new: &Value,
    visited: &mut BTreeSet<(String, String)>,
    depth: usize,
) -> bool {
    const IGNORED_KEYS: [&str; 6] = [
        "description",
        "title",
        "example",
        "examples",
        "$comment",
        "$id",
    ];
    if depth > 32 {
        return false;
    }
    let old_resolved = resolve_json_ref(old_doc, old);
    let new_resolved = resolve_json_ref(new_doc, new);
    if !std::ptr::eq(old_resolved, old) || !std::ptr::eq(new_resolved, new) {
        let old_ref = compact_json(old.get("$ref"));
        let new_ref = compact_json(new.get("$ref"));
        if !visited.insert((old_ref, new_ref)) {
            return true;
        }
        return equivalent_inner(
            old_doc,
            new_doc,
            old_resolved,
            new_resolved,
            visited,
            depth + 1,
        );
    }
    match (old, new) {
        (Value::Object(old_map), Value::Object(new_map)) => {
            let old_keys: BTreeSet<&String> = old_map
                .keys()
                .filter(|key| !IGNORED_KEYS.contains(&key.as_str()))
                .collect();
            let new_keys: BTreeSet<&String> = new_map
                .keys()
                .filter(|key| !IGNORED_KEYS.contains(&key.as_str()))
                .collect();
            if old_keys != new_keys {
                return false;
            }
            old_keys.iter().all(|key| {
                let old_value = &old_map[*key];
                let new_value = &new_map[*key];
                // These JSON Schema keywords are sets: order is not semantic.
                if matches!(key.as_str(), "required" | "enum" | "type")
                    && let (Value::Array(old_items), Value::Array(new_items)) =
                        (old_value, new_value)
                {
                    return unordered_array_eq(old_items, new_items);
                }
                equivalent_inner(old_doc, new_doc, old_value, new_value, visited, depth + 1)
            })
        }
        (Value::Array(old_items), Value::Array(new_items)) => {
            old_items.len() == new_items.len()
                && old_items.iter().zip(new_items).all(|(old_item, new_item)| {
                    equivalent_inner(old_doc, new_doc, old_item, new_item, visited, depth + 1)
                })
        }
        _ => old == new,
    }
}

/// Compare two JSON arrays as multisets of their serialized values.
fn unordered_array_eq(old: &[Value], new: &[Value]) -> bool {
    if old.len() != new.len() {
        return false;
    }
    let mut old_values: Vec<String> = old.iter().map(|value| compact_json(Some(value))).collect();
    let mut new_values: Vec<String> = new.iter().map(|value| compact_json(Some(value))).collect();
    old_values.sort_unstable();
    new_values.sort_unstable();
    old_values == new_values
}
