use crate::io::pointer::{
    append_token, escape_token, route_pointer, security_scheme_pointer, unescape_token,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

use super::diff_schema::{diff_schema_shape, diff_schemas};
use super::types::{
    AdditionalProperties, FingerprintDelta, FingerprintDeltaClass, FingerprintDocument,
    OperationFingerprint, ParameterFingerprint, ResponseFingerprint, SchemaShape,
    SseStreamFingerprint,
};

pub(super) fn canonical_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

pub(super) fn bounded_value(value: &Value) -> String {
    let text = canonical_value(value);
    if text.chars().count() <= 240 {
        text
    } else {
        let mut truncated: String = text.chars().take(240).collect();
        truncated.push_str("...");
        truncated
    }
}

pub(super) fn shape_json(shape: &SchemaShape) -> String {
    bounded_value(&serde_json::to_value(shape).unwrap_or(Value::Null))
}

pub(super) fn option_json(value: Option<&Value>) -> String {
    value.map_or_else(|| "(absent)".to_owned(), bounded_value)
}

pub(super) fn option_string(value: Option<&str>) -> String {
    value.map_or_else(|| "(none)".to_owned(), str::to_owned)
}

pub(super) fn delta(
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

pub(super) fn with_operation(
    mut delta: FingerprintDelta,
    method: &str,
    path: &str,
) -> FingerprintDelta {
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
    diff_security_schemes(from, to, &mut deltas);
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

pub(super) fn operation_map(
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

pub(super) fn diff_security_schemes(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
    deltas: &mut Vec<FingerprintDelta>,
) {
    let names: BTreeSet<&String> = from
        .security_schemes
        .keys()
        .chain(to.security_schemes.keys())
        .collect();
    for name in names {
        let old = from.security_schemes.get(name);
        let new = to.security_schemes.get(name);
        if old == new {
            continue;
        }
        let pointer = security_scheme_pointer(name);
        let change = match (old, new) {
            (Some(old), None) => {
                let mut change = delta(
                    "security_scheme_removed",
                    FingerprintDeltaClass::Missing,
                    pointer,
                );
                change.before = Some(bounded_value(
                    &serde_json::to_value(old).unwrap_or(Value::Null),
                ));
                change
            }
            (None, Some(new)) => {
                let mut change = delta(
                    "security_scheme_added",
                    FingerprintDeltaClass::Added,
                    pointer,
                );
                change.after = Some(bounded_value(
                    &serde_json::to_value(new).unwrap_or(Value::Null),
                ));
                change
            }
            (Some(old), Some(new)) => {
                let mut change = delta(
                    "security_scheme_changed",
                    FingerprintDeltaClass::Changed,
                    pointer,
                );
                change.before = Some(bounded_value(
                    &serde_json::to_value(old).unwrap_or(Value::Null),
                ));
                change.after = Some(bounded_value(
                    &serde_json::to_value(new).unwrap_or(Value::Null),
                ));
                change
            }
            (None, None) => continue,
        };
        deltas.push(change);
    }
}

pub(super) fn diff_path_item_refs(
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

pub(super) fn diff_operations(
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

pub(super) fn diff_operation(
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
                diff_sse_stream(
                    old.sse.as_ref(),
                    new.sse.as_ref(),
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

pub(super) fn diff_content(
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

pub(super) fn diff_sse_stream(
    from: Option<&SseStreamFingerprint>,
    to: Option<&SseStreamFingerprint>,
    response_pointer: &str,
    method: &str,
    path: &str,
    deltas: &mut Vec<FingerprintDelta>,
) {
    let sse_pointer = append_token(response_pointer, "x-nasca-sse");
    let (old, new) = match (from, to) {
        (None, None) => return,
        (None, Some(new)) => {
            let mut change = delta(
                "sse_stream_added",
                FingerprintDeltaClass::Added,
                sse_pointer,
            );
            change.after = Some(format!("{} event(s)", new.events.len()));
            deltas.push(with_operation(change, method, path));
            return;
        }
        (Some(old), None) => {
            let mut change = delta(
                "sse_stream_removed",
                FingerprintDeltaClass::Missing,
                sse_pointer,
            );
            change.before = Some(format!("{} event(s)", old.events.len()));
            deltas.push(with_operation(change, method, path));
            return;
        }
        (Some(old), Some(new)) => (old, new),
    };

    if old.id_ordering != new.id_ordering {
        let mut change = delta(
            "sse_id_ordering_changed",
            FingerprintDeltaClass::Changed,
            append_token(&sse_pointer, "idOrdering"),
        );
        change.before = Some(old.id_ordering.clone());
        change.after = Some(new.id_ordering.clone());
        deltas.push(with_operation(change, method, path));
    }

    if old.last_event_id_reconnect != new.last_event_id_reconnect {
        let mut change = delta(
            "sse_reconnect_changed",
            FingerprintDeltaClass::Changed,
            append_token(&sse_pointer, "lastEventIdReconnect"),
        );
        change.before = Some(old.last_event_id_reconnect.to_string());
        change.after = Some(new.last_event_id_reconnect.to_string());
        deltas.push(with_operation(change, method, path));
    }

    if old.heartbeat_comment != new.heartbeat_comment {
        let hb_pointer = append_token(&sse_pointer, "heartbeat");
        let change = match (&old.heartbeat_comment, &new.heartbeat_comment) {
            (None, Some(after)) => {
                let mut c = delta(
                    "sse_heartbeat_added",
                    FingerprintDeltaClass::Added,
                    hb_pointer,
                );
                c.after = Some(after.clone());
                c
            }
            (Some(before), None) => {
                let mut c = delta(
                    "sse_heartbeat_removed",
                    FingerprintDeltaClass::Missing,
                    hb_pointer,
                );
                c.before = Some(before.clone());
                c
            }
            (Some(before), Some(after)) => {
                let mut c = delta(
                    "sse_heartbeat_changed",
                    FingerprintDeltaClass::Changed,
                    hb_pointer,
                );
                c.before = Some(before.clone());
                c.after = Some(after.clone());
                c
            }
            (None, None) => unreachable!(),
        };
        deltas.push(with_operation(change, method, path));
    }

    let events_pointer = append_token(&sse_pointer, "events");
    for (name, old_ev) in &old.events {
        let ev_pointer = append_token(&events_pointer, name);
        let Some(new_ev) = new.events.get(name) else {
            let mut change = delta(
                "sse_event_removed",
                FingerprintDeltaClass::Missing,
                ev_pointer,
            );
            change.before = Some(name.clone());
            deltas.push(with_operation(change, method, path));
            continue;
        };
        if old_ev.terminal != new_ev.terminal {
            let mut change = delta(
                "sse_event_terminal_changed",
                FingerprintDeltaClass::Changed,
                append_token(&ev_pointer, "terminal"),
            );
            change.before = Some(old_ev.terminal.to_string());
            change.after = Some(new_ev.terminal.to_string());
            deltas.push(with_operation(change, method, path));
        }
        if old_ev.reset != new_ev.reset {
            let mut change = delta(
                "sse_event_reset_changed",
                FingerprintDeltaClass::Changed,
                append_token(&ev_pointer, "reset"),
            );
            change.before = Some(old_ev.reset.to_string());
            change.after = Some(new_ev.reset.to_string());
            deltas.push(with_operation(change, method, path));
        }
        let schema_pointer = append_token(&ev_pointer, "schema");
        match (&old_ev.schema, &new_ev.schema) {
            (None, None) => {}
            (None, Some(after)) => {
                let mut change = delta(
                    "sse_event_schema_added",
                    FingerprintDeltaClass::Added,
                    schema_pointer,
                );
                change.after = Some(shape_json(after));
                deltas.push(with_operation(change, method, path));
            }
            (Some(before), None) => {
                let mut change = delta(
                    "sse_event_schema_removed",
                    FingerprintDeltaClass::Missing,
                    schema_pointer,
                );
                change.before = Some(shape_json(before));
                deltas.push(with_operation(change, method, path));
            }
            (Some(before), Some(after)) => {
                diff_schema_shape(before, after, &schema_pointer, method, path, 0, deltas);
            }
        }
    }
    for name in new.events.keys() {
        if old.events.contains_key(name) {
            continue;
        }
        let ev_pointer = append_token(&events_pointer, name);
        let mut change = delta("sse_event_added", FingerprintDeltaClass::Added, ev_pointer);
        change.after = Some(name.clone());
        deltas.push(with_operation(change, method, path));
    }
}

pub(super) fn normalize_reference(reference: &str, mapping: &BTreeMap<String, String>) -> String {
    if let Some((prefix, token)) = reference.rsplit_once('/')
        && let Ok(name) = unescape_token(token)
        && let Some(new_name) = mapping.get(&name)
    {
        return format!("{prefix}/{}", escape_token(new_name));
    }
    reference.to_owned()
}

pub(super) fn map_shape_refs(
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
pub(super) fn anchored_schema_renames<K, S>(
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
pub(super) fn schema_rename_skip_same_name<K: Ord>(renames: &BTreeMap<K, K>, name: &K) -> bool {
    let renamed_away = renames.get(name).is_some_and(|new_name| new_name != name);
    let renamed_into = renames.values().any(|new_name| new_name == name);
    renamed_away && renamed_into
}

/// Whether a changed `$ref` target follows a likely rename and is therefore
/// accounted for by the remove+add pair rather than a drift delta.
pub(super) fn ref_change_follows_rename<K: Ord>(
    renames: &BTreeMap<K, K>,
    old: &K,
    new: &K,
) -> bool {
    renames.get(old).is_some_and(|mapped| mapped == new)
}

pub(super) fn rename_hint_for_removed<K: Ord + Clone>(
    renames: &BTreeMap<K, K>,
    old: &K,
) -> Option<(K, K)> {
    renames
        .get(old)
        .map(|new_name| (old.clone(), new_name.clone()))
}

pub(super) fn rename_hint_for_added<K: Ord + Clone>(
    renames: &BTreeMap<K, K>,
    new: &K,
) -> Option<(K, K)> {
    renames
        .iter()
        .find(|(_, mapped)| *mapped == new)
        .map(|(old_name, mapped)| (old_name.clone(), mapped.clone()))
}

pub(super) struct SchemaDeltaPlan<K> {
    pub(super) removed: Vec<K>,
    pub(super) added: Vec<K>,
    pub(super) changed: Vec<K>,
}

pub(super) fn plan_schema_deltas<K, S>(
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

pub(super) fn schema_renames(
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
pub(super) fn ref_target_name(reference: &str) -> Option<&str> {
    let token = reference.rsplit('/').next()?;
    if token.is_empty() { None } else { Some(token) }
}
