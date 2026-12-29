use std::collections::{BTreeMap, BTreeSet};

use crate::core::fingerprint::{layers, too_many_layers};

use crate::core::bundle::member;
use crate::core::evidence::ElementKind;
use crate::core::fragment::{Bound, Constraint, EnumValue, ParameterLocation};
use crate::io::citation_reader::AnchorTarget;
use crate::io::pointer::{
    STATIC_FALLBACK_POINTER, append_token, enum_value_pointer, request_body_items_depth,
    response_body_status, route_pointer, schema_pointer, security_scheme_pointer, unescape_token,
};

use super::HTTP_METHODS;
use super::anchors::{exact_status_target, pointer_anchor_identifier, ref_name, schema_ref_target};
use super::evidence::example_pointer;

/// One element discovered in the emitted OpenAPI document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SpecElement {
    /// Report label (`operation`, `parameter`, `schemaProperty`, ...).
    pub(super) label: &'static str,
    /// Element kind used by the citation gate.
    pub(super) gate_kind: ElementKind,
    /// Anchor the cited span must contain; `None` checks the range only.
    pub(super) target: Option<AnchorTarget>,
}

#[derive(Debug, Default)]
pub(super) struct SpecWalk {
    pub(super) required: BTreeMap<String, SpecElement>,
    pub(super) allowed: BTreeMap<String, SpecElement>,
    /// Pointers of the examples of responses.
    pub(super) examples: BTreeSet<String>,
    /// A path whose item was not read to its end.
    pub(super) too_long: Option<String>,
}

impl SpecWalk {
    fn require(&mut self, pointer: String, element: SpecElement) {
        self.allowed.insert(pointer.clone(), element.clone());
        self.required.insert(pointer, element);
    }

    fn allow(&mut self, pointer: String, element: SpecElement) {
        self.allowed.insert(pointer, element);
    }
}

pub(super) fn walk_spec(spec: &serde_yaml_ng::Value) -> SpecWalk {
    let mut walk = SpecWalk::default();
    let Some(root) = spec.as_mapping() else {
        return walk;
    };

    let key_targets = api_key_targets(spec);
    if let Some(paths) = root.get("paths").and_then(serde_yaml_ng::Value::as_mapping) {
        for (path_key, item) in paths {
            let Some(path) = path_key.as_str() else {
                continue;
            };
            let layers = layers(item, |layer| local_ref_target(spec, layer));
            if too_many_layers(&layers) {
                walk.too_long = Some(path.to_owned());
            }
            for method in HTTP_METHODS {
                let upper = method.to_ascii_uppercase();
                let base = route_pointer(&upper, path);
                for operation in operations_of(&layers, method) {
                    walk_operation(&mut walk, &base, &upper, path, operation, &key_targets);
                }
            }
        }
    }

    if let Some(fallback) = root.get(STATIC_FALLBACK_POINTER.trim_start_matches('/'))
        && fallback.is_mapping()
    {
        let method = fallback
            .get("method")
            .and_then(serde_yaml_ng::Value::as_str)
            .unwrap_or("GET")
            .to_owned();
        let path = fallback
            .get("path")
            .and_then(serde_yaml_ng::Value::as_str)
            .unwrap_or("/*")
            .to_owned();
        walk_operation(
            &mut walk,
            STATIC_FALLBACK_POINTER,
            &method,
            &path,
            fallback,
            &key_targets,
        );
    }

    if let Some(components) = root
        .get("components")
        .and_then(serde_yaml_ng::Value::as_mapping)
    {
        if let Some(schemas) = components
            .get("schemas")
            .and_then(serde_yaml_ng::Value::as_mapping)
        {
            for (name_key, schema) in schemas {
                let Some(name) = name_key.as_str() else {
                    continue;
                };
                let pointer = schema_pointer(name);
                walk_schema_node(
                    &mut walk,
                    &pointer,
                    schema,
                    "schema",
                    ElementKind::RequestField,
                );
            }
        }
        if let Some(schemes) = components
            .get("securitySchemes")
            .and_then(serde_yaml_ng::Value::as_mapping)
        {
            for name_key in schemes.keys() {
                let Some(name) = name_key.as_str() else {
                    continue;
                };
                walk.require(
                    security_scheme_pointer(name),
                    SpecElement {
                        label: "securityScheme",
                        gate_kind: ElementKind::Security,
                        target: Some(
                            key_targets
                                .get(name)
                                .cloned()
                                .unwrap_or_else(AnchorTarget::security),
                        ),
                    },
                );
            }
        }
    }
    walk
}

/// The operations of a path item, given its layers, that a sidecar names with one
/// method. A method in capitals is not OpenAPI and no other command reads it, but
/// it needs evidence all the same. The operation that the others read is the last.
fn operations_of<'a>(
    layers: &[&'a serde_yaml_ng::Value],
    method: &str,
) -> Vec<&'a serde_yaml_ng::Value> {
    let mut found: Vec<_> = layers
        .iter()
        .filter_map(|layer| layer.as_mapping())
        .flatten()
        .filter(|(key, _)| {
            key.as_str()
                .is_some_and(|key| key != method && key.eq_ignore_ascii_case(method))
        })
        .map(|(_, operation)| operation)
        .collect();
    // As `path_item_member` does.
    found.extend(
        member(layers, |layer| {
            layer.get(method).filter(|value| value.is_mapping())
        })
        .or_else(|| member(layers, |layer| layer.get(method))),
    );
    found
}

/// The member of a mapping whose key is `name` in JSON, where the keys `1` and
/// `true` are texts. Another spelling, such as `0x10`, counts as its value.
fn json_member<'a>(
    value: &'a serde_yaml_ng::Value,
    name: &str,
) -> Option<&'a serde_yaml_ng::Value> {
    let named = |key: &serde_yaml_ng::Value| match key {
        serde_yaml_ng::Value::Number(number) => number.to_string() == name,
        serde_yaml_ng::Value::Bool(flag) => flag.to_string() == name,
        _ => false,
    };
    value.get(name).or_else(|| {
        let mut members = value.as_mapping()?.iter();
        members.find_map(|(key, member)| named(key).then_some(member))
    })
}

/// What the `$ref` of a value leads to in this document.
fn local_ref_target<'a>(
    spec: &'a serde_yaml_ng::Value,
    value: &serde_yaml_ng::Value,
) -> Option<&'a serde_yaml_ng::Value> {
    let pointer = value.get("$ref")?.as_str()?.strip_prefix('#')?;
    if pointer.is_empty() {
        return Some(spec);
    }
    pointer
        .strip_prefix('/')?
        .split('/')
        .try_fold(spec, |value, token| {
            let token = unescape_token(token).ok()?;
            match value {
                serde_yaml_ng::Value::Sequence(items) => items.get(token.parse::<usize>().ok()?),
                _ => json_member(value, &token),
            }
        })
}

/// Anchor target for every declared API key sent in a header or cookie, by
/// scheme name.
fn api_key_targets(spec: &serde_yaml_ng::Value) -> BTreeMap<&str, AnchorTarget> {
    let schemes = spec
        .get("components")
        .and_then(|components| components.get("securitySchemes"))
        .and_then(serde_yaml_ng::Value::as_mapping);
    schemes
        .into_iter()
        .flatten()
        .filter_map(|(name, scheme)| {
            let text = |key: &str| scheme.get(key).and_then(serde_yaml_ng::Value::as_str);
            if text("type") != Some("apiKey") {
                return None;
            }
            let key_name = text("name")?;
            let target = match text("in") {
                Some("header") => AnchorTarget::api_key(key_name),
                Some("cookie") => AnchorTarget::api_key_cookie(key_name),
                _ => return None,
            };
            Some((name.as_str()?, target))
        })
        .collect()
}

/// Anchor target for one security requirement mapping `{ <scheme>: [...] }`.
fn security_requirement_target(
    requirement: &serde_yaml_ng::Value,
    key_targets: &BTreeMap<&str, AnchorTarget>,
) -> AnchorTarget {
    let mut names = requirement
        .as_mapping()
        .into_iter()
        .flat_map(serde_yaml_ng::Mapping::keys);
    match (names.next().and_then(|name| name.as_str()), names.next()) {
        (Some(name), None) => key_targets
            .get(name)
            .cloned()
            .unwrap_or_else(AnchorTarget::security),
        _ => AnchorTarget::security(),
    }
}

/// What the citation of an operation's `security` must show. One citation can
/// show that a header/cookie is read only for one scheme, so more than one
/// need a guard.
fn security_target(
    security: &serde_yaml_ng::Value,
    key_targets: &BTreeMap<&str, AnchorTarget>,
) -> AnchorTarget {
    let mut names = security
        .as_sequence()
        .into_iter()
        .flatten()
        .filter_map(serde_yaml_ng::Value::as_mapping)
        .flat_map(|requirement| requirement.keys());
    match (names.next().and_then(|name| name.as_str()), names.next()) {
        (Some(name), None) => key_targets
            .get(name)
            .cloned()
            .unwrap_or_else(AnchorTarget::security),
        _ => AnchorTarget::security(),
    }
}

fn walk_operation(
    walk: &mut SpecWalk,
    base: &str,
    method: &str,
    path: &str,
    operation: &serde_yaml_ng::Value,
    key_targets: &BTreeMap<&str, AnchorTarget>,
) {
    walk.require(
        base.to_owned(),
        SpecElement {
            label: "operation",
            gate_kind: ElementKind::Operation,
            target: Some(AnchorTarget::operation(method, path)),
        },
    );
    if operation.get("summary").is_some() {
        walk.require(description_pointer(base, "summary"), description_element());
    }
    if operation.get("description").is_some() {
        walk.require(
            description_pointer(base, "description"),
            description_element(),
        );
    }

    if let Some(parameters) = operation
        .get("parameters")
        .and_then(serde_yaml_ng::Value::as_sequence)
    {
        for (index, parameter) in parameters.iter().enumerate() {
            let pointer = append_token(&append_token(base, "parameters"), &index.to_string());
            let name = parameter
                .get("name")
                .and_then(serde_yaml_ng::Value::as_str)
                .unwrap_or_default();
            let location = parameter
                .get("in")
                .and_then(serde_yaml_ng::Value::as_str)
                .and_then(|location| ParameterLocation::parse(location).ok());
            walk.require(
                pointer.clone(),
                SpecElement {
                    label: "parameter",
                    gate_kind: ElementKind::Param,
                    target: Some(match location {
                        Some(location) => AnchorTarget::parameter(name, location),
                        None => AnchorTarget::identifier(name),
                    }),
                },
            );
            if parameter.get("description").is_some() {
                walk.require(
                    description_pointer(&pointer, "description"),
                    description_element(),
                );
            }
            // The `pattern` of a parameter comes from its path and is uncited.
            if let Some(schema) = parameter.get("schema") {
                walk_constraints(walk, &pointer, name, schema, ElementKind::Param);
            }
        }
    }

    if let Some(body) = operation.get("requestBody") {
        let pointer = append_token(base, "requestBody");
        walk.require(
            pointer.clone(),
            SpecElement {
                label: "requestBody",
                gate_kind: ElementKind::RequestField,
                target: schema_ref_target(body),
            },
        );
        if body.get("description").is_some() {
            walk.require(
                description_pointer(&pointer, "description"),
                description_element(),
            );
        }
        walk_content_schemas(
            walk,
            &pointer,
            body,
            "requestField",
            ElementKind::RequestField,
        );
    }

    if let Some(responses) = operation
        .get("responses")
        .and_then(serde_yaml_ng::Value::as_mapping)
    {
        for (status_key, response) in responses {
            let Some(status) = status_key.as_str() else {
                continue;
            };
            let pointer = append_token(&append_token(base, "responses"), status);
            walk.require(
                pointer.clone(),
                SpecElement {
                    label: "response",
                    gate_kind: ElementKind::StatusCode,
                    target: exact_status_target(status),
                },
            );
            // A response `description` is always emitted (the drafted text or
            // the HTTP reason phrase), so an evidence entry for it is allowed
            // but never required: only a drafted description was recorded.
            if response.get("description").is_some() {
                walk.allow(
                    description_pointer(&pointer, "description"),
                    description_element(),
                );
            }
            if let Some(headers) = response
                .get("headers")
                .and_then(serde_yaml_ng::Value::as_mapping)
            {
                for (header_key, header) in headers {
                    let Some(name) = header_key.as_str() else {
                        continue;
                    };
                    let header_pointer = append_token(&append_token(&pointer, "headers"), name);
                    walk.require(
                        header_pointer.clone(),
                        SpecElement {
                            label: "header",
                            gate_kind: ElementKind::Header,
                            target: Some(AnchorTarget::identifier(pointer_anchor_identifier(
                                &header_pointer,
                            ))),
                        },
                    );
                    if header.get("description").is_some() {
                        walk.require(
                            description_pointer(&header_pointer, "description"),
                            description_element(),
                        );
                    }
                    if let Some(schema) = header.get("schema") {
                        walk_schema_children(
                            walk,
                            &header_pointer,
                            schema,
                            "headerField",
                            ElementKind::Header,
                        );
                    }
                }
            }
            let content = response
                .get("content")
                .and_then(serde_yaml_ng::Value::as_mapping);
            for media in content.into_iter().flat_map(|content| content.values()) {
                let examples = media
                    .get("examples")
                    .and_then(serde_yaml_ng::Value::as_mapping);
                for name in examples.into_iter().flat_map(|examples| examples.keys()) {
                    walk.examples
                        .extend(name.as_str().map(|name| example_pointer(&pointer, name)));
                }
            }
            walk_content_schemas(
                walk,
                &pointer,
                response,
                "responseField",
                ElementKind::ResponseField,
            );
            if let Some(sse) = response
                .get("x-nasca-sse")
                .and_then(serde_yaml_ng::Value::as_mapping)
            {
                let sse_pointer = append_token(&pointer, "x-nasca-sse");
                if sse.get("description").is_some() {
                    walk.require(
                        description_pointer(&sse_pointer, "description"),
                        description_element(),
                    );
                }
                if let Some(heartbeat) = sse
                    .get("heartbeat")
                    .and_then(serde_yaml_ng::Value::as_mapping)
                    && let Some(comment) = heartbeat
                        .get("comment")
                        .and_then(serde_yaml_ng::Value::as_str)
                {
                    walk.require(
                        append_token(&sse_pointer, "heartbeat"),
                        SpecElement {
                            label: "sseHeartbeat",
                            gate_kind: ElementKind::ResponseField,
                            target: Some(AnchorTarget::sse_heartbeat(comment)),
                        },
                    );
                }
                if sse
                    .get("lastEventIdReconnect")
                    .and_then(serde_yaml_ng::Value::as_bool)
                    == Some(true)
                {
                    walk.require(
                        append_token(&sse_pointer, "reconnect"),
                        SpecElement {
                            label: "sseReconnect",
                            gate_kind: ElementKind::Header,
                            target: Some(AnchorTarget::sse_reconnect()),
                        },
                    );
                }
                if let Some(events) = sse.get("events").and_then(serde_yaml_ng::Value::as_mapping) {
                    let events_pointer = append_token(&sse_pointer, "events");
                    for (ev_key, ev_val) in events {
                        let Some(ev_name) = ev_key.as_str() else {
                            continue;
                        };
                        let ev_pointer = append_token(&events_pointer, ev_name);
                        walk.require(
                            ev_pointer.clone(),
                            SpecElement {
                                label: "sseEvent",
                                gate_kind: ElementKind::ResponseField,
                                target: Some(AnchorTarget::sse_event(ev_name)),
                            },
                        );
                        if ev_val.get("description").is_some() {
                            walk.require(
                                description_pointer(&ev_pointer, "description"),
                                description_element(),
                            );
                        }
                        if let Some(schema) = ev_val.get("schema") {
                            walk_schema_children(
                                walk,
                                &ev_pointer,
                                schema,
                                "responseField",
                                ElementKind::ResponseField,
                            );
                        }
                    }
                }
            }
        }
    }

    if let Some(security) = operation.get("security") {
        let sec_base = append_token(base, "security");
        if let Some(items) = security.as_sequence()
            && items.len() > 1
        {
            for (index, item) in items.iter().enumerate() {
                walk.require(
                    append_token(&sec_base, &index.to_string()),
                    SpecElement {
                        label: "security",
                        gate_kind: ElementKind::Security,
                        target: Some(security_requirement_target(item, key_targets)),
                    },
                );
            }
        } else {
            walk.require(
                sec_base,
                SpecElement {
                    label: "security",
                    gate_kind: ElementKind::Security,
                    target: Some(security_target(security, key_targets)),
                },
            );
        }
    }
}

fn walk_content_schemas(
    walk: &mut SpecWalk,
    pointer: &str,
    object: &serde_yaml_ng::Value,
    label: &'static str,
    kind: ElementKind,
) {
    let Some(content) = object
        .get("content")
        .and_then(serde_yaml_ng::Value::as_mapping)
    else {
        return;
    };
    for media in content.values() {
        if let Some(schema) = media.get("schema") {
            walk_schema_children(walk, pointer, schema, label, kind);
        }
    }
}

fn walk_schema_node(
    walk: &mut SpecWalk,
    pointer: &str,
    node: &serde_yaml_ng::Value,
    label: &'static str,
    kind: ElementKind,
) {
    // The entries of a list response or list request body have no name: a
    // `$ref` anchors on its schema name; inline list responses fall back to the
    // status code while inline list request entries check range only.
    let target = if let Some((status, _)) = response_body_status(pointer) {
        ref_name(node)
            .map(AnchorTarget::identifier)
            .or_else(|| exact_status_target(&status))
    } else if request_body_items_depth(pointer).is_some_and(|depth| depth > 0) {
        ref_name(node).map(AnchorTarget::identifier)
    } else {
        Some(AnchorTarget::identifier(pointer_anchor_identifier(pointer)))
    };
    walk.require(
        pointer.to_owned(),
        SpecElement {
            label,
            gate_kind: kind,
            target,
        },
    );
    if node.get("description").is_some() {
        walk.require(
            description_pointer(pointer, "description"),
            description_element(),
        );
    }
    walk_schema_children(walk, pointer, node, label, kind);
}

fn walk_schema_children(
    walk: &mut SpecWalk,
    pointer: &str,
    node: &serde_yaml_ng::Value,
    label: &'static str,
    kind: ElementKind,
) {
    let child_label = match label {
        "schema" => "schemaProperty",
        "header" => "headerField",
        other => other,
    };
    let name = pointer_anchor_identifier(pointer);
    walk_constraints(walk, pointer, &name, node, kind);
    if let Some(pattern) = node.get("pattern") {
        let pattern = pattern.as_str().unwrap_or_default().to_owned();
        walk.require(
            append_token(pointer, "pattern"),
            constraint_element(
                kind,
                &name,
                (response_body_status(pointer).is_none()
                    && request_body_items_depth(pointer).is_none())
                .then_some(Constraint::Pattern(pattern)),
            ),
        );
    }
    if let Some(properties) = node
        .get("properties")
        .and_then(serde_yaml_ng::Value::as_mapping)
    {
        let properties_pointer = append_token(pointer, "properties");
        for (name_key, property) in properties {
            let Some(name) = name_key.as_str() else {
                continue;
            };
            let property_pointer = append_token(&properties_pointer, name);
            walk_schema_node(walk, &property_pointer, property, child_label, kind);
        }
    }
    if let Some(items) = node.get("items") {
        let items_pointer = append_token(pointer, "items");
        walk_schema_node(walk, &items_pointer, items, child_label, kind);
    }
}

/// Require the evidence of every allowed value and every bound of the element
/// called `name` at `pointer`. The `null` that goes with a nullable type is not
/// evidence of its own.
fn walk_constraints(
    walk: &mut SpecWalk,
    pointer: &str,
    name: &str,
    node: &serde_yaml_ng::Value,
    kind: ElementKind,
) {
    // A status or unnamed list body has no name that could tie a constraint.
    let named =
        response_body_status(pointer).is_none() && request_body_items_depth(pointer).is_none();
    let nullable = node
        .get("type")
        .and_then(serde_yaml_ng::Value::as_sequence)
        .is_some_and(|types| types.iter().any(|kind| kind.as_str() == Some("null")));
    let values = node.get("enum").and_then(serde_yaml_ng::Value::as_sequence);
    for (index, value) in values.into_iter().flatten().enumerate() {
        if value.is_null() && nullable {
            continue;
        }
        let value = serde_json::to_value(value)
            .ok()
            .and_then(|value| serde_json::from_value::<EnumValue>(value).ok())
            .filter(|_| named);
        walk.require(
            enum_value_pointer(pointer, index),
            constraint_element(kind, name, value.map(Constraint::Value)),
        );
    }
    for bound in Bound::ALL {
        let Some(value) = node.get(bound.keyword()) else {
            continue;
        };
        let value = serde_json::to_value(value)
            .ok()
            .and_then(|value| value.as_number().cloned())
            .filter(|_| named);
        walk.require(
            append_token(pointer, bound.keyword()),
            constraint_element(
                kind,
                name,
                value.map(|value| Constraint::Bound(bound, value)),
            ),
        );
    }
}

/// `constraint` is `None` for a value that no citation can show.
fn constraint_element(
    gate_kind: ElementKind,
    name: &str,
    constraint: Option<Constraint>,
) -> SpecElement {
    SpecElement {
        label: "constraint",
        gate_kind,
        target: Some(match constraint {
            Some(constraint) => AnchorTarget::Constraint {
                constraint,
                names: vec![name.to_owned()],
            },
            None => AnchorTarget::StatusCode(0),
        }),
    }
}

pub(super) fn description_element() -> SpecElement {
    SpecElement {
        label: "description",
        gate_kind: ElementKind::Description,
        target: None,
    }
}

fn description_pointer(parent: &str, token: &str) -> String {
    append_token(parent, token)
}
