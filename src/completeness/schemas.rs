use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::core::discovery::{Method, RouteKey};

use crate::adapters::REASON_UNREACHABLE_SCHEMA;
use crate::app::{SchemaTaskPayload, TaskPayload};
use crate::io::pointer::{append_token, route_pointer, schema_pointer};
use crate::io::store::{Meta, Task, TaskStatus};

use super::derive::{
    RouteReachability, StoredFragment, exclusion_blocks_reachability, requeue_reason,
    schema_payload, task_route_key,
};
use super::probe::{RowSet, bounded, structural_schema_pointers, weakest_grade};
use super::types::CompletenessStatus;
use super::{
    CAPABILITY_ADAPTER, CAPABILITY_FIELDS, CAPABILITY_OPERATION, CAPABILITY_REFERENCED_BY_ROUTES,
    CAPABILITY_SCHEMA, WORKSPACE_SUBJECT,
};

pub(super) fn classify_schema(
    task: &Task,
    payload: Option<&TaskPayload>,
    stored: Option<&StoredFragment>,
    referenced: &BTreeSet<String>,
    reachability: RouteReachability,
    rows: &mut RowSet,
) {
    let payload = schema_payload(payload);
    let name = payload
        .map(|payload| payload.schema_name.clone())
        .unwrap_or_else(|| task.target_key.clone());
    let base = schema_pointer(&name);
    let exclusion = payload.and_then(|payload| payload.excluded_reason.as_deref());
    let unreachable =
        task.status == TaskStatus::Excluded && exclusion == Some(REASON_UNREACHABLE_SCHEMA);

    let (status, reason, grade) = match task.status {
        TaskStatus::Done => match stored {
            Some(StoredFragment::Schema { kept, .. }) if kept.contains_key(&base) => (
                CompletenessStatus::Known,
                None,
                kept.get(&base).map(String::as_str),
            ),
            Some(StoredFragment::Schema { .. }) => (
                CompletenessStatus::Unknown,
                Some("schema declaration dropped".to_owned()),
                None,
            ),
            Some(StoredFragment::Route { .. }) => (
                CompletenessStatus::Unknown,
                Some("verified fragment kind mismatch".to_owned()),
                None,
            ),
            Some(StoredFragment::Unreadable(reason)) => (
                CompletenessStatus::Unknown,
                Some(format!("unreadable stored fragment: {reason}")),
                None,
            ),
            None => (
                CompletenessStatus::Unknown,
                Some("done without a verified fragment".to_owned()),
                None,
            ),
        },
        TaskStatus::Excluded => {
            if unreachable {
                (
                    CompletenessStatus::Absent,
                    Some("not reachable from any route".to_owned()),
                    None,
                )
            } else {
                (
                    CompletenessStatus::Unknown,
                    Some(exclusion.unwrap_or("unknown").to_owned()),
                    None,
                )
            }
        }
        TaskStatus::Pending => (
            CompletenessStatus::Unknown,
            Some("task pending".to_owned()),
            None,
        ),
        TaskStatus::Claimed => (
            CompletenessStatus::Unknown,
            Some("task claimed".to_owned()),
            None,
        ),
    };
    rows.push(
        &task.id,
        CAPABILITY_SCHEMA,
        status,
        reason,
        Some(base.clone()),
        grade,
    );

    classify_fields(&task.id, payload, stored, &base, unreachable, rows);
    let (status, reason) = if referenced.contains(&name) {
        (
            CompletenessStatus::Known,
            Some("referenced by a route".to_owned()),
        )
    } else if unreachable {
        (
            CompletenessStatus::Absent,
            Some("not reachable from any route".to_owned()),
        )
    } else if reachability.is_complete() {
        (
            CompletenessStatus::Absent,
            Some("no route references it".to_owned()),
        )
    } else {
        (
            CompletenessStatus::Unknown,
            Some(reachability.block_reason().to_owned()),
        )
    };
    rows.push(
        &task.id,
        CAPABILITY_REFERENCED_BY_ROUTES,
        status,
        reason,
        Some(base),
        None,
    );
}

fn classify_fields(
    subject: &str,
    payload: Option<&SchemaTaskPayload>,
    stored: Option<&StoredFragment>,
    base: &str,
    unreachable: bool,
    rows: &mut RowSet,
) {
    let properties = append_token(base, "properties");
    if unreachable {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Absent,
            Some("schema not reachable from any route".to_owned()),
            Some(properties),
            None,
        );
        return;
    }
    let Some(StoredFragment::Schema { fragment, kept }) = stored else {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Unknown,
            Some("schema not documented".to_owned()),
            Some(properties),
            None,
        );
        return;
    };
    if fragment.properties.is_empty() && fragment.constraints.is_empty() {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::NotApplicable,
            Some("schema has no properties".to_owned()),
            Some(properties),
            None,
        );
        return;
    }
    let structural = structural_schema_pointers(fragment);
    let dropped: Vec<String> = structural
        .iter()
        .filter(|pointer| *pointer != base && !kept.contains_key(*pointer))
        .cloned()
        .collect();
    let metadata: BTreeSet<&str> = payload
        .map(|payload| {
            payload
                .source_spans
                .property_metadata
                .keys()
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default();
    let missing_metadata: Vec<String> = fragment
        .properties
        .keys()
        .filter(|name| !metadata.contains(name.as_str()))
        .cloned()
        .collect();
    if !dropped.is_empty() {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Unknown,
            Some(format!("dropped fields: {}", bounded(&dropped))),
            Some(properties),
            None,
        );
    } else if !missing_metadata.is_empty() {
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Unknown,
            Some(format!(
                "field metadata missing: {}",
                bounded(&missing_metadata)
            )),
            Some(properties),
            None,
        );
    } else {
        let grades: Vec<&str> = structural
            .iter()
            .filter(|pointer| *pointer != base)
            .filter_map(|pointer| kept.get(pointer).map(String::as_str))
            .collect();
        rows.push(
            subject,
            CAPABILITY_FIELDS,
            CompletenessStatus::Known,
            None,
            Some(properties),
            weakest_grade(&grades),
        );
    }
}

pub(super) fn classify_exclusion(
    task: &Task,
    payload: Option<&TaskPayload>,
    route_ids: &HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
    rows: &mut RowSet,
) {
    if !task.id.starts_with("exclude:") {
        return;
    }
    let reason = requeue_reason(payload).unwrap_or("unknown");
    if reason == crate::adapters::REASON_TEST_CODE {
        // Skipped test sources are not operations.
        return;
    }
    let identity = task_route_key(task);
    if let Some(identity) = identity.as_ref() {
        if route_ids.contains(identity) {
            // One row per canonical route: the route task's own rows win.
            return;
        }
        if !seen_exclusions.insert(*identity) {
            // A duplicate exclusion row for a canonical route already
            // represented here (the report's `unaccounted` bucket): it adds
            // no distinct operation row.
            return;
        }
    }
    // An excluded route is never emitted, and its path can hold a marker such as
    // `<unsupported-path>`, so it keeps the stored pointer.
    let pointer = task.target_key.split_once(' ').and_then(|(method, path)| {
        Method::parse(method)
            .ok()
            .map(|method| route_pointer(method.as_str(), path))
    });
    let (status, reason) = if exclusion_blocks_reachability(reason) {
        (CompletenessStatus::Unknown, reason.to_owned())
    } else {
        // Positively not an API operation (served file/asset service, or
        // skipped test code): nothing to document here.
        (
            CompletenessStatus::NotApplicable,
            format!("non-API route ({reason})"),
        )
    };
    rows.push(
        &task.id,
        CAPABILITY_OPERATION,
        status,
        Some(reason),
        pointer,
        None,
    );
}

pub(super) fn classify_adapter(meta: Option<&Meta>, rows: &mut RowSet) {
    let (status, reason) = match meta {
        None => (
            CompletenessStatus::Unknown,
            Some("workspace metadata unavailable".to_owned()),
        ),
        Some(meta) => match serde_json::from_str::<Vec<String>>(&meta.adapters_json) {
            Ok(adapters) if adapters.is_empty() => (
                CompletenessStatus::NotApplicable,
                Some("no built-in adapter matched".to_owned()),
            ),
            Ok(adapters) => (
                CompletenessStatus::Known,
                Some(format!("adapters: {}", adapters.join(", "))),
            ),
            Err(_) => (
                CompletenessStatus::Unknown,
                Some("adapter metadata unreadable".to_owned()),
            ),
        },
    };
    rows.push(
        WORKSPACE_SUBJECT,
        CAPABILITY_ADAPTER,
        status,
        reason,
        None,
        None,
    );
}

pub(super) fn referenced_schema_names(
    stored: &BTreeMap<String, StoredFragment>,
    payloads: &BTreeMap<&str, TaskPayload>,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for fragment in stored.values() {
        let StoredFragment::Route { fragment, .. } = fragment else {
            continue;
        };
        if let Some(body) = &fragment.request_body
            && let Some(name) = body.schema_name()
        {
            names.insert(name.to_owned());
        }
        for response in fragment.responses.values() {
            if let Some(name) = response.schema_name() {
                names.insert(name.to_owned());
            }
            if let Some(sse) = &response.sse {
                for name in sse.referenced_schema_names() {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    for payload in payloads.values() {
        if let TaskPayload::Route(route) = payload {
            names.extend(route.source_spans.nearby_schema_spans.keys().cloned());
        }
    }
    names
}
