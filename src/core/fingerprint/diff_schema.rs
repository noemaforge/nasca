use crate::io::pointer::{append_token, schema_pointer};
use serde_json::Value;
use std::collections::BTreeMap;

use super::diff::{
    bounded_value, canonical_value, delta, option_json, option_string, plan_schema_deltas,
    rename_hint_for_added, rename_hint_for_removed, shape_json, with_operation,
};
use super::types::{
    AdditionalProperties, FingerprintDelta, FingerprintDeltaClass, FingerprintDocument,
    LikelyRename, MAX_FINGERPRINT_DEPTH, SchemaShape,
};

pub(super) fn diff_schemas(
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
pub(super) fn diff_schema_shape(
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

pub(super) fn push_scoped(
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

pub(super) fn additional_properties_json(value: Option<&AdditionalProperties>) -> String {
    match value {
        None => "(absent)".to_owned(),
        Some(AdditionalProperties::Bool(boolean)) => boolean.to_string(),
        Some(AdditionalProperties::Schema(schema)) => shape_json(schema),
    }
}

pub(super) fn required_json(required: Option<&[String]>) -> String {
    match required {
        None => "(none)".to_owned(),
        Some(required) => format!("[{}]", required.join(", ")),
    }
}

pub(super) fn snake_case(keyword: &str) -> String {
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
