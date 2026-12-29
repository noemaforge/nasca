use super::assemble_plan::RouteParameterRemap;
use std::collections::{BTreeMap, BTreeSet};

use crate::core::constraint::{kept_bounds, kept_values};
use crate::core::fragment::{Bound, Cited, Constraints, DraftFragment, PropertyDraft};
use crate::io::pointer::{
    append_token, enum_value_pointer, route_fragment_pointer, schema_pointer,
};

/// Prune a stored draft down to the elements that passed the citation gate,
/// so dropped elements can never be emitted. Returns `None` when the
/// fragment's root (schema declaration or route operation) was dropped, or
/// when a route has no surviving responses.
pub(super) fn prune_fragment_to_kept(
    fragment: &DraftFragment,
    kept: &BTreeSet<String>,
    parameter_remap: &RouteParameterRemap,
) -> Option<DraftFragment> {
    match fragment {
        DraftFragment::Schema(schema) => {
            let base = schema_pointer(&schema.name);
            if !kept.contains(&base) {
                return None;
            }
            let description = keep_description(
                schema.description.as_ref(),
                &append_token(&base, "description"),
                kept,
            );
            let properties =
                prune_property_map(&append_token(&base, "properties"), &schema.properties, kept);
            let mut pruned = schema.clone();
            pruned.description = description;
            pruned.properties = properties;
            prune_constraints(&base, &mut pruned.constraints, None, kept);
            Some(DraftFragment::Schema(pruned))
        }
        DraftFragment::Route(route) => {
            let base = route_fragment_pointer(route);
            if !kept.contains(&base) {
                return None;
            }
            let summary = keep_description(
                route.summary.as_ref(),
                &append_token(&base, "summary"),
                kept,
            );
            let description = keep_description(
                route.description.as_ref(),
                &append_token(&base, "description"),
                kept,
            );
            let params_base = append_token(&base, "parameters");
            let mut parameters = Vec::new();
            for (old_index, parameter) in route.parameters.iter().enumerate() {
                let Some(new_index) = parameter_remap.new_index(old_index) else {
                    continue;
                };
                let pointer = append_token(&params_base, &new_index.to_string());
                if !kept.contains(&pointer) {
                    continue;
                }
                let mut parameter = parameter.clone();
                parameter.description = keep_description(
                    parameter.description.as_ref(),
                    &append_token(&pointer, "description"),
                    kept,
                );
                prune_constraints(&pointer, &mut parameter.constraints, None, kept);
                parameters.push(parameter);
            }
            let request_body = route.request_body.as_ref().and_then(|body| {
                let pointer = append_token(&base, "requestBody");
                if !kept.contains(&pointer) {
                    return None;
                }
                let mut body = body.clone();
                body.description = keep_description(
                    body.description.as_ref(),
                    &append_token(&pointer, "description"),
                    kept,
                );
                if !body.properties.is_empty() {
                    body.properties = prune_property_map(
                        &append_token(&pointer, "properties"),
                        &body.properties,
                        kept,
                    );
                }
                if let Some(items) = &body.items {
                    let items_pointer = append_token(&pointer, "items");
                    body.items = prune_property(items_pointer, items, kept).map(Box::new);
                }
                if !body.has_schema() {
                    return None;
                }
                Some(body)
            });
            let responses_base = append_token(&base, "responses");
            let mut responses = BTreeMap::new();
            for (status, response) in &route.responses {
                let pointer = append_token(&responses_base, status);
                if !kept.contains(&pointer) {
                    continue;
                }
                let mut response = response.clone();
                response.description = keep_description(
                    response.description.as_ref(),
                    &append_token(&pointer, "description"),
                    kept,
                );
                if !response.headers.is_empty() {
                    let headers_base = append_token(&pointer, "headers");
                    let mut headers = BTreeMap::new();
                    for (name, header) in &response.headers {
                        let header_pointer = append_token(&headers_base, name);
                        if let Some(pruned) = prune_property(header_pointer, header, kept) {
                            headers.insert(name.clone(), pruned);
                        }
                    }
                    response.headers = headers;
                }
                if !response.properties.is_empty() {
                    response.properties = prune_property_map(
                        &append_token(&pointer, "properties"),
                        &response.properties,
                        kept,
                    );
                }
                if let Some(items) = &response.items {
                    let items_pointer = append_token(&pointer, "items");
                    response.items = prune_property(items_pointer, items, kept).map(Box::new);
                }
                if let Some(mut sse) = response.sse.take() {
                    let sse_base = append_token(&pointer, "x-nasca-sse");
                    sse.description = keep_description(
                        sse.description.as_ref(),
                        &append_token(&sse_base, "description"),
                        kept,
                    );
                    let events_base = append_token(&sse_base, "events");
                    let mut surviving_events = Vec::new();
                    for mut event in sse.events {
                        let ev_pointer = append_token(&events_base, &event.name);
                        if !kept.contains(&ev_pointer) {
                            continue;
                        }
                        event.description = keep_description(
                            event.description.as_ref(),
                            &append_token(&ev_pointer, "description"),
                            kept,
                        );
                        if !event.properties.is_empty() {
                            event.properties = prune_property_map(
                                &append_token(&ev_pointer, "properties"),
                                &event.properties,
                                kept,
                            );
                        }
                        surviving_events.push(event);
                    }
                    if let Some(heartbeat) = sse.heartbeat.take()
                        && kept.contains(&append_token(&sse_base, "heartbeat"))
                    {
                        sse.heartbeat = Some(heartbeat);
                    }
                    if sse.last_event_id_reconnect
                        && !kept.contains(&append_token(&sse_base, "reconnect"))
                    {
                        sse.last_event_id_reconnect = false;
                        sse.reconnect_citation = None;
                    }
                    if !surviving_events.is_empty() {
                        sse.events = surviving_events;
                        response.sse = Some(sse);
                    }
                }
                responses.insert(status.clone(), response);
            }
            if responses.is_empty() {
                return None;
            }
            let all_sec = route.all_security();
            let (security, security_alternatives) = if all_sec.len() == 1 {
                let kept_single = kept
                    .contains(&append_token(&base, "security"))
                    .then(|| all_sec[0].clone());
                (kept_single, Vec::new())
            } else if all_sec.len() > 1 {
                let sec_base = append_token(&base, "security");
                let mut surviving = Vec::new();
                for (old_index, draft) in all_sec.into_iter().enumerate() {
                    if let Some(new_index) = parameter_remap.security_new_index(old_index) {
                        let pointer = if parameter_remap.security_old_to_new.len() == 1 {
                            sec_base.clone()
                        } else {
                            append_token(&sec_base, &new_index.to_string())
                        };
                        if kept.contains(&pointer) {
                            surviving.push(draft.clone());
                        }
                    }
                }
                if surviving.len() == 1 {
                    (surviving.pop(), Vec::new())
                } else {
                    (None, surviving)
                }
            } else {
                (None, Vec::new())
            };
            let mut pruned = (**route).clone();
            pruned.summary = summary;
            pruned.description = description;
            pruned.parameters = parameters;
            pruned.request_body = request_body;
            pruned.responses = responses;
            pruned.security = security;
            pruned.security_alternatives = security_alternatives;
            Some(DraftFragment::Route(Box::new(pruned)))
        }
    }
}

fn keep_description(
    description: Option<&String>,
    pointer: &str,
    kept: &BTreeSet<String>,
) -> Option<String> {
    description.filter(|_| kept.contains(pointer)).cloned()
}

/// Keep the allowed values if all of them passed, and every bound that did.
fn prune_constraints(
    pointer: &str,
    constraints: &mut Constraints,
    pattern: Option<&mut Option<Box<Cited<String>>>>,
    kept: &BTreeSet<String>,
) {
    let values: Vec<_> = std::mem::take(&mut constraints.values)
        .into_iter()
        .enumerate()
        .map(|(index, value)| (value, kept.contains(&enum_value_pointer(pointer, index))))
        .collect();
    constraints.values = kept_values(&values);
    let bounds: Vec<_> = constraints
        .bounds()
        .map(|(bound, _)| {
            (
                bound,
                kept.contains(&append_token(pointer, bound.keyword())),
            )
        })
        .collect();
    let bounds = kept_bounds(&bounds);
    for bound in Bound::ALL {
        if !bounds.contains(&bound) {
            *constraints.bound_mut(bound) = None;
        }
    }
    if let Some(pattern) = pattern
        && !kept.contains(&append_token(pointer, "pattern"))
    {
        *pattern = None;
    }
}

fn prune_property_map(
    base: &str,
    properties: &BTreeMap<String, PropertyDraft>,
    kept: &BTreeSet<String>,
) -> BTreeMap<String, PropertyDraft> {
    let mut out = BTreeMap::new();
    for (name, property) in properties {
        let pointer = append_token(base, name);
        if let Some(pruned) = prune_property(pointer, property, kept) {
            out.insert(name.clone(), pruned);
        }
    }
    out
}

fn prune_property(
    pointer: String,
    property: &PropertyDraft,
    kept: &BTreeSet<String>,
) -> Option<PropertyDraft> {
    if !kept.contains(&pointer) {
        return None;
    }
    let mut pruned = property.clone();
    pruned.description = keep_description(
        pruned.description.as_ref(),
        &append_token(&pointer, "description"),
        kept,
    );
    prune_constraints(
        &pointer,
        &mut pruned.constraints,
        Some(&mut pruned.pattern),
        kept,
    );
    if !pruned.properties.is_empty() {
        pruned.properties = prune_property_map(
            &append_token(&pointer, "properties"),
            &pruned.properties,
            kept,
        );
    }
    if let Some(items) = &pruned.items {
        let items_pointer = append_token(&pointer, "items");
        pruned.items = prune_property(items_pointer, items, kept).map(Box::new);
    }
    Some(pruned)
}
