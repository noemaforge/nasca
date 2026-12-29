use std::collections::BTreeMap;

use crate::app::{RouteTaskPayload, TaskPayload};
use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{ParameterLocation, PropertyDraft, RouteFragment};
use crate::core::path_template::normalize_path_template;
use crate::io::pointer::{
    append_token, emitted_path, flatten_constraints, route_fragment_pointer, route_pointer,
};
use crate::io::store::{Task, TaskStatus};

use super::derive::{StoredFragment, route_identity, route_identity_pointer, route_payload};
use super::probe::{
    ProbeCoverage, ProbeIndex, RowSet, bounded, observed_count, status_has_no_content,
    weakest_grade,
};
use super::types::CompletenessStatus;
use super::{
    CAPABILITY_HANDLER_SCHEMA, CAPABILITY_LIVE_VERIFICATION, CAPABILITY_OPERATION,
    CAPABILITY_PATH_PARAMETERS, CAPABILITY_REQUEST_BODY, CAPABILITY_RESPONSE_SCHEMA,
    CAPABILITY_SECURITY,
};

/// Classify one route, under the pointers that `assemble` emits. Everything the
/// workspace stores has the path as the source spells it, so the rows are made
/// with that and moved at the end.
pub(super) fn classify_route(
    task: &Task,
    payload: Option<&TaskPayload>,
    stored: Option<&StoredFragment>,
    probes: &ProbeIndex,
    rows: &mut RowSet,
) {
    classify_stored_route(task, payload, stored, probes, rows);
    let route = match stored {
        Some(StoredFragment::Route { fragment, .. }) => {
            Some((fragment.method, fragment.path.clone(), fragment.transport))
        }
        _ => route_identity(task, route_payload(payload)),
    };
    if let Some((method, path, transport)) = route {
        let method = method.as_str();
        let base = route_identity_pointer(transport, method, &path);
        if base == route_pointer(method, &path) {
            rows.rebase(
                &task.id,
                &base,
                &route_pointer(method, &emitted_path(&path)),
            );
        }
    }
}

fn classify_stored_route(
    task: &Task,
    payload: Option<&TaskPayload>,
    stored: Option<&StoredFragment>,
    probes: &ProbeIndex,
    rows: &mut RowSet,
) {
    let payload = route_payload(payload);
    let identity = route_identity(task, payload);
    let stored_route = match stored {
        Some(StoredFragment::Route { fragment, kept }) => Some((fragment.as_ref(), kept)),
        _ => None,
    };
    let base = stored_route.map_or_else(
        || {
            identity.as_ref().map(|(method, path, transport)| {
                route_identity_pointer(*transport, method.as_str(), path)
            })
        },
        |(fragment, _)| Some(route_fragment_pointer(fragment)),
    );

    let kept_operation = stored_route
        .and_then(|(_, kept)| base.as_ref().and_then(|base| kept.get(base)))
        .map(String::as_str);
    let (status, reason, grade) = if let Some(grade) = kept_operation {
        (CompletenessStatus::Known, None, Some(grade))
    } else {
        match stored {
            Some(StoredFragment::Route { .. }) => (
                CompletenessStatus::Unknown,
                Some("operation element dropped".to_owned()),
                None,
            ),
            Some(StoredFragment::Schema { .. }) => (
                CompletenessStatus::Unknown,
                Some("verified fragment kind mismatch".to_owned()),
                None,
            ),
            Some(StoredFragment::Unreadable(reason)) => (
                CompletenessStatus::Unknown,
                Some(format!("unreadable stored fragment: {reason}")),
                None,
            ),
            None => match task.status {
                TaskStatus::Done => (
                    CompletenessStatus::Unknown,
                    Some("done without a verified fragment".to_owned()),
                    None,
                ),
                TaskStatus::Excluded => (
                    CompletenessStatus::Unknown,
                    Some("task excluded".to_owned()),
                    None,
                ),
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
            },
        }
    };
    rows.push(
        &task.id,
        CAPABILITY_OPERATION,
        status,
        reason,
        base.clone(),
        grade,
    );

    classify_handler_schema(&task.id, payload, base.clone(), rows);

    let Some((fragment, kept)) = stored_route else {
        classify_route_without_fragment(&task.id, identity.as_ref(), base.as_ref(), rows);
        return;
    };

    classify_security(payload, fragment, kept, rows);
    classify_request_body(fragment, kept, rows);
    classify_path_parameters(fragment, kept, rows);
    classify_response_schema(fragment, kept, rows);
    classify_live_verification(fragment, kept, probes, rows);
}

/// Capability rows for a route task with no verified fragment.
///
/// Every route capability is represented so per-capability rates include
/// this route as missing (`unknown`) rather than silently omitting it.
/// Capabilities that provably cannot apply to the known identity (method,
/// path template, transport) are `not_applicable` instead.
fn classify_route_without_fragment(
    subject: &str,
    identity: Option<&(Method, String, Transport)>,
    base: Option<&String>,
    rows: &mut RowSet,
) {
    let reason = Some("no verified fragment".to_owned());
    let template = identity.map(|(_, path, _)| normalize_path_template(path));

    rows.push(
        subject,
        CAPABILITY_SECURITY,
        CompletenessStatus::Unknown,
        reason.clone(),
        base.map(|base| append_token(base, "security")),
        None,
    );

    let (status, detail) = match identity {
        Some((method, _, _)) if matches!(method, Method::Get | Method::Head) => (
            CompletenessStatus::NotApplicable,
            Some(format!("{} has no request body", method.as_str())),
        ),
        _ => (CompletenessStatus::Unknown, reason.clone()),
    };
    rows.push(
        subject,
        CAPABILITY_REQUEST_BODY,
        status,
        detail,
        base.map(|base| append_token(base, "requestBody")),
        None,
    );

    let (status, detail) = match &template {
        Some(template) if template.parameters.is_empty() => (
            CompletenessStatus::NotApplicable,
            Some("no path parameters".to_owned()),
        ),
        _ => (CompletenessStatus::Unknown, reason.clone()),
    };
    rows.push(
        subject,
        CAPABILITY_PATH_PARAMETERS,
        status,
        detail,
        base.map(|base| append_token(base, "parameters")),
        None,
    );

    rows.push(
        subject,
        CAPABILITY_RESPONSE_SCHEMA,
        CompletenessStatus::Unknown,
        reason.clone(),
        base.map(|base| append_token(base, "responses")),
        None,
    );

    let (status, detail) = match identity {
        Some((_, _, transport)) if *transport != Transport::Http => (
            CompletenessStatus::NotApplicable,
            Some(format!(
                "{} transport is not probed by the HTTP probe plan",
                transport.as_str()
            )),
        ),
        _ => (CompletenessStatus::Unknown, reason),
    };
    rows.push(
        subject,
        CAPABILITY_LIVE_VERIFICATION,
        status,
        detail,
        base.cloned(),
        None,
    );
}

pub(super) fn classify_security(
    payload: Option<&RouteTaskPayload>,
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let pointer = append_token(&base, "security");
    let (status, reason, grade) = if let Some(grade) = kept.get(&pointer) {
        (CompletenessStatus::Known, None, Some(grade.as_str()))
    } else if fragment.security.is_some() {
        (
            CompletenessStatus::Unknown,
            Some("security requirement dropped".to_owned()),
            None,
        )
    } else {
        match payload.and_then(|payload| payload.security) {
            Some(hint) if !hint.requires_auth => (
                // The adapter read the handler's explicit `requires_auth =
                // False` from source. A RouteFragment has no "no auth" element
                // to cite, so this is expected known metadata with no
                // fragment evidence grade rather than an absent element.
                CompletenessStatus::Known,
                Some("explicit no-auth (requires_auth=false)".to_owned()),
                None,
            ),
            Some(_) => (
                CompletenessStatus::Unknown,
                Some("auth required but no security requirement documented".to_owned()),
                None,
            ),
            None => (
                CompletenessStatus::Unknown,
                Some("no security hint or requirement".to_owned()),
                None,
            ),
        }
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_SECURITY,
        status,
        reason,
        Some(pointer),
        grade,
    );
}

fn missing_property_pointers(
    prefix: &str,
    properties: &BTreeMap<String, PropertyDraft>,
    kept: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for (name, property) in properties {
        collect_missing_property(append_token(prefix, name), property, kept, &mut missing);
    }
    missing
}

/// Collect `pointer` (and nested properties/items) when not kept.
fn collect_missing_property(
    pointer: String,
    property: &PropertyDraft,
    kept: &BTreeMap<String, String>,
    missing: &mut Vec<String>,
) {
    if !kept.contains_key(&pointer) {
        missing.push(pointer.clone());
    }
    let mut constraints = Vec::new();
    flatten_constraints(
        &pointer,
        None,
        &property.constraints,
        property.pattern.as_deref(),
        &mut constraints,
    );
    let dropped = constraints.into_iter().map(|element| element.pointer);
    missing.extend(dropped.filter(|pointer| !kept.contains_key(pointer)));
    if !property.properties.is_empty() {
        let properties = append_token(&pointer, "properties");
        for (name, nested) in &property.properties {
            collect_missing_property(append_token(&properties, name), nested, kept, missing);
        }
    }
    if let Some(items) = &property.items {
        collect_missing_property(append_token(&pointer, "items"), items, kept, missing);
    }
}

fn classify_request_body(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let pointer = append_token(&base, "requestBody");
    let (status, reason, grade) = if let Some(body) = &fragment.request_body {
        match kept.get(&pointer) {
            Some(grade) => {
                let mut missing = missing_property_pointers(
                    &append_token(&pointer, "properties"),
                    &body.properties,
                    kept,
                );
                if let Some(items) = &body.items {
                    collect_missing_property(
                        append_token(&pointer, "items"),
                        items,
                        kept,
                        &mut missing,
                    );
                }
                if missing.is_empty() {
                    (CompletenessStatus::Known, None, Some(grade.as_str()))
                } else {
                    (
                        CompletenessStatus::Unknown,
                        Some(format!("dropped inline fields: {}", bounded(&missing))),
                        None,
                    )
                }
            }
            None => (
                CompletenessStatus::Unknown,
                Some("request body dropped".to_owned()),
                None,
            ),
        }
    } else if matches!(fragment.method, Method::Get | Method::Head) {
        (
            CompletenessStatus::NotApplicable,
            Some(format!("{} has no request body", fragment.method.as_str())),
            None,
        )
    } else {
        (
            CompletenessStatus::Unknown,
            Some("no request body documented".to_owned()),
            None,
        )
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_REQUEST_BODY,
        status,
        reason,
        Some(pointer),
        grade,
    );
}

fn classify_path_parameters(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let parameters = append_token(&base, "parameters");
    let template = normalize_path_template(&fragment.path);
    let (status, reason, grade) = if !template.is_expressible() {
        let issues: Vec<String> = template
            .unsupported
            .iter()
            .map(|issue| format!("{} ({})", issue.form, issue.reason))
            .collect();
        (
            CompletenessStatus::Unknown,
            Some(format!("unsupported path template: {}", bounded(&issues))),
            None,
        )
    } else if template.parameters.is_empty() {
        (
            CompletenessStatus::NotApplicable,
            Some("no path parameters".to_owned()),
            None,
        )
    } else {
        let mut missing = Vec::new();
        let mut dropped = Vec::new();
        let mut grades = Vec::new();
        for name in &template.parameters {
            match fragment.parameters.iter().position(|parameter| {
                parameter.name == *name && parameter.location == ParameterLocation::Path
            }) {
                Some(index) => {
                    let pointer = append_token(&parameters, &index.to_string());
                    match kept.get(&pointer) {
                        Some(grade) => grades.push(grade.as_str()),
                        None => dropped.push(name.clone()),
                    }
                }
                None => missing.push(name.clone()),
            }
        }
        if !missing.is_empty() {
            (
                CompletenessStatus::Unknown,
                Some(format!(
                    "undocumented path parameters: {}",
                    bounded(&missing)
                )),
                None,
            )
        } else if !dropped.is_empty() {
            (
                CompletenessStatus::Unknown,
                Some(format!("dropped path parameters: {}", bounded(&dropped))),
                None,
            )
        } else {
            (CompletenessStatus::Known, None, weakest_grade(&grades))
        }
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_PATH_PARAMETERS,
        status,
        reason,
        Some(parameters),
        grade,
    );
}

fn classify_response_schema(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let responses = append_token(&base, "responses");
    let mut known_grades = Vec::new();
    let mut unknown_reasons = Vec::new();
    let mut applicable = 0usize;
    for (status, response) in &fragment.responses {
        let pointer = append_token(&responses, status);
        if response.has_schema() {
            applicable += 1;
            match kept.get(&pointer) {
                Some(grade) => {
                    known_grades.push(grade.as_str());
                    let mut missing = missing_property_pointers(
                        &append_token(&pointer, "properties"),
                        &response.properties,
                        kept,
                    );
                    if let Some(items) = &response.items {
                        collect_missing_property(
                            append_token(&pointer, "items"),
                            items,
                            kept,
                            &mut missing,
                        );
                    }
                    let headers = append_token(&pointer, "headers");
                    for (name, header) in &response.headers {
                        collect_missing_property(
                            append_token(&headers, name),
                            header,
                            kept,
                            &mut missing,
                        );
                    }
                    if !missing.is_empty() {
                        unknown_reasons.push(format!(
                            "{status} dropped inline fields: {}",
                            bounded(&missing)
                        ));
                    }
                }
                None => unknown_reasons.push(format!("{status} response dropped")),
            }
            continue;
        }
        if fragment.method == Method::Head || status_has_no_content(status) {
            continue;
        }
        applicable += 1;
        unknown_reasons.push(format!("{status} without a body schema"));
    }
    let (status, reason, grade) = if !unknown_reasons.is_empty() {
        (
            CompletenessStatus::Unknown,
            Some(format!("response issues: {}", bounded(&unknown_reasons))),
            None,
        )
    } else if !known_grades.is_empty() {
        (
            CompletenessStatus::Known,
            None,
            weakest_grade(&known_grades),
        )
    } else if applicable == 0 && !fragment.responses.is_empty() {
        (
            CompletenessStatus::NotApplicable,
            Some("no response can carry a body".to_owned()),
            None,
        )
    } else {
        (
            CompletenessStatus::Unknown,
            Some("no responses documented".to_owned()),
            None,
        )
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_RESPONSE_SCHEMA,
        status,
        reason,
        Some(responses),
        grade,
    );
}

fn classify_handler_schema(
    subject: &str,
    payload: Option<&RouteTaskPayload>,
    pointer: Option<String>,
    rows: &mut RowSet,
) {
    let Some(payload) = payload else {
        rows.push(
            subject,
            CAPABILITY_HANDLER_SCHEMA,
            CompletenessStatus::Unknown,
            Some("route task payload unavailable".to_owned()),
            pointer,
            None,
        );
        return;
    };
    let (status, reason) = if payload.source_spans.handler_span.is_none() {
        (
            CompletenessStatus::NotApplicable,
            Some("no handler citation".to_owned()),
        )
    } else {
        match payload.schema_seed_unknown {
            Some(true) => (
                CompletenessStatus::Unknown,
                Some("handler schema seeds unknown".to_owned()),
            ),
            Some(false) => (
                CompletenessStatus::Known,
                Some(format!(
                    "handler schema seeds recorded: {}",
                    payload.schema_seeds.len()
                )),
            ),
            None => (
                CompletenessStatus::Unknown,
                Some("handler seed analysis not recorded".to_owned()),
            ),
        }
    };
    rows.push(
        subject,
        CAPABILITY_HANDLER_SCHEMA,
        status,
        reason,
        pointer,
        None,
    );
}

fn classify_live_verification(
    fragment: &RouteFragment,
    kept: &BTreeMap<String, String>,
    probes: &ProbeIndex,
    rows: &mut RowSet,
) {
    let base = route_fragment_pointer(fragment);
    let observed = observed_count(kept);
    let (status, reason, grade) = if let Some(count) = observed {
        (
            CompletenessStatus::Known,
            Some(format!("observed:{count}")),
            Some("observed"),
        )
    } else if fragment.transport != Transport::Http {
        (
            CompletenessStatus::NotApplicable,
            Some(format!(
                "{} transport is not probed by the HTTP probe plan",
                fragment.transport.as_str()
            )),
            None,
        )
    } else {
        match probes.coverage(fragment.method, &fragment.path) {
            ProbeCoverage::Confirmed => {
                (CompletenessStatus::Known, Some("probed".to_owned()), None)
            }
            ProbeCoverage::Failed => (
                CompletenessStatus::Unknown,
                Some("probe step failed".to_owned()),
                None,
            ),
            ProbeCoverage::NotCovered if !probes.has_summary => (
                CompletenessStatus::Unknown,
                Some("probe summary unavailable".to_owned()),
                None,
            ),
            ProbeCoverage::NotCovered => (
                CompletenessStatus::Unknown,
                Some("not covered by any probe run".to_owned()),
                None,
            ),
            ProbeCoverage::NotRun => (
                CompletenessStatus::Unknown,
                Some("no probe run".to_owned()),
                None,
            ),
        }
    };
    rows.push(
        &fragment.task_id,
        CAPABILITY_LIVE_VERIFICATION,
        status,
        reason,
        Some(base),
        grade,
    );
}
