//! Auth block selection, operation preparation, placeholder parsing, and example helpers.

use super::*;

pub(super) fn invalid_plan(message: impl Into<String>) -> ProbeError {
    ProbeError::InvalidPlan {
        message: message.into(),
    }
}

pub(super) fn method_rank(method: Method) -> u8 {
    match method {
        Method::Get => 0,
        Method::Post => 1,
        Method::Put => 2,
        Method::Patch => 3,
        Method::Delete => 4,
        Method::Head => 5,
        Method::Options => 6,
    }
}

pub(super) fn verified_auth_block(
    routes: &[RouteFragment],
) -> Result<Option<AuthBlock>, ProbeError> {
    let mut schemes: BTreeMap<String, SecurityDraft> = BTreeMap::new();
    for route in routes {
        let Some(security) = &route.security else {
            continue;
        };
        if let Some(existing) = schemes.get(&security.name) {
            if existing.scheme != security.scheme || existing.header_name != security.header_name {
                return Err(invalid_plan(format!(
                    "conflicting security schemes for `{}`",
                    security.name
                )));
            }
        } else {
            schemes.insert(security.name.clone(), security.clone());
        }
    }
    let Some(security) = schemes.values().next() else {
        return Ok(None);
    };
    let (header, value) = match security.scheme.as_str() {
        "bearer" | "oauth2" | "openIdConnect" => (
            "Authorization".to_owned(),
            "Bearer ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        "api_key" => (
            security
                .header_name
                .clone()
                .unwrap_or_else(|| security.name.clone()),
            "${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        "basic" => (
            "Authorization".to_owned(),
            "Basic ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        "digest" => (
            "Authorization".to_owned(),
            "Digest ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
        _ => (
            "Authorization".to_owned(),
            "Bearer ${NASCA_PROBE_TOKEN}".to_owned(),
        ),
    };
    Ok(Some(AuthBlock { header, value }))
}

pub(super) fn build_pending_op<'a>(
    route: &'a RouteFragment,
    schemas: &BTreeMap<String, SchemaFragment>,
) -> Result<PendingOp<'a>, ProbeError> {
    let segments: Vec<&str> = route.path.split('/').collect();
    let mut placeholders = Vec::new();
    for (segment_index, segment) in segments.iter().enumerate() {
        if let Some(parsed) = parse_placeholder_segment(segment) {
            let var_name = placeholder_var(parsed.param_name, &segments, segment_index);
            placeholders.push(Placeholder {
                segment_index,
                param_name: parsed.param_name.to_owned(),
                var_name,
                unsupported: parsed.unsupported.then(|| (*segment).to_owned()),
            });
        }
    }
    let resource = route_resource(&segments, &placeholders);

    let mut required_non_path = Vec::new();
    let mut unmatched_declared_path = Vec::new();
    for parameter in &route.parameters {
        if parameter.location == ParameterLocation::Path {
            if !placeholders
                .iter()
                .any(|placeholder| placeholder.param_name == parameter.name)
            {
                unmatched_declared_path.push(parameter.name.clone());
            }
        } else if parameter.required {
            required_non_path.push(format!(
                "{} ({})",
                parameter.name,
                parameter.location.as_str()
            ));
        }
    }

    for (status, response) in &route.responses {
        if let Some(schema_ref) = response.schema_name()
            && !schemas.contains_key(schema_ref)
        {
            return Err(invalid_plan(format!(
                "route {} {} response {status} references unknown schema `{schema_ref}`",
                route.method.as_str(),
                route.path
            )));
        }
    }
    if let Some(body) = &route.request_body
        && let Some(schema_ref) = body.schema_name()
        && !schemas.contains_key(schema_ref)
    {
        return Err(invalid_plan(format!(
            "route {} {} request body references unknown schema `{schema_ref}`",
            route.method.as_str(),
            route.path
        )));
    }

    let response_ids = if let Some(response) = success_response(route) {
        let properties = response_properties(route, response, schemas)?;
        find_id_candidates(properties)
    } else {
        Vec::new()
    };

    Ok(PendingOp {
        route,
        path_canonical: canonical_route_path(&route.path),
        placeholders,
        resource,
        required_non_path,
        unmatched_declared_path,
        response_ids,
        expect_status: documented_expect_status(route),
    })
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ParsedPlaceholder<'a> {
    pub(super) param_name: &'a str,
    pub(super) unsupported: bool,
}

/// Recognize any non-empty `{...}`, `<...>`, or `:...` path segment as a
/// placeholder. The returned `param_name` is the raw inner name used for
/// declared-parameter matching; constrained forms extract their name before
/// the constraint/converter separator, while wildcard/catch-all forms are
/// marked `unsupported` so the step is forced commented instead of emitted as
/// a literal static path.
pub(super) fn parse_placeholder_segment(segment: &str) -> Option<ParsedPlaceholder<'_>> {
    if segment.len() > 2 && segment.starts_with('{') && segment.ends_with('}') {
        let inner = &segment[1..segment.len() - 1];
        if inner.trim().is_empty() {
            return None;
        }
        if let Some(rest) = inner.strip_prefix('*') {
            let name = rest.trim_matches('*').trim();
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { "rest" } else { name },
                unsupported: true,
            });
        }
        if let Some((name, pattern)) = inner.split_once(':') {
            let name = name.trim();
            if !name.is_empty() {
                return Some(ParsedPlaceholder {
                    param_name: name,
                    unsupported: pattern.trim().is_empty(),
                });
            }
            return Some(ParsedPlaceholder {
                param_name: inner,
                unsupported: true,
            });
        }
        return Some(ParsedPlaceholder {
            param_name: inner,
            unsupported: false,
        });
    }
    if segment.len() > 2 && segment.starts_with('<') && segment.ends_with('>') {
        let inner = &segment[1..segment.len() - 1];
        if inner.trim().is_empty() {
            return None;
        }
        if let Some(rest) = inner.strip_prefix('*') {
            let name = rest.trim_matches('*').trim();
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { "rest" } else { name },
                unsupported: true,
            });
        }
        if let Some((converter, name)) = inner.split_once(':') {
            let name = name.trim();
            if !converter.trim().is_empty() && !name.is_empty() {
                return Some(ParsedPlaceholder {
                    param_name: name,
                    unsupported: false,
                });
            }
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { inner } else { name },
                unsupported: true,
            });
        }
        return Some(ParsedPlaceholder {
            param_name: inner,
            unsupported: false,
        });
    }
    if let Some(rest) = segment.strip_prefix(':') {
        if rest.trim().is_empty() {
            return None;
        }
        if let Some(stripped) = rest.strip_prefix('*') {
            let name = stripped.trim_matches('*').trim();
            return Some(ParsedPlaceholder {
                param_name: if name.is_empty() { "rest" } else { name },
                unsupported: true,
            });
        }
        return Some(ParsedPlaceholder {
            param_name: rest,
            unsupported: false,
        });
    }
    None
}

pub(super) fn is_placeholder_segment(segment: &str) -> bool {
    parse_placeholder_segment(segment).is_some()
}

pub(super) fn is_valid_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub(super) fn sanitize_identifier(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        return out;
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    out
}

pub(super) fn singularize(segment: &str) -> String {
    let lower = sanitize_identifier(segment);
    if lower.len() > 3 && lower.ends_with("ies") {
        format!("{}y", &lower[..lower.len() - 3])
    } else if lower.ends_with('s') && !lower.ends_with("ss") && lower.len() > 1 {
        lower[..lower.len() - 1].to_owned()
    } else {
        lower
    }
}

pub(super) fn resource_before_segment(segments: &[&str], segment_index: usize) -> Option<String> {
    for segment in segments[..segment_index].iter().rev() {
        if !segment.is_empty() && !is_placeholder_segment(segment) {
            let singular = singularize(segment);
            if !singular.is_empty() {
                return Some(singular);
            }
        }
    }
    None
}

pub(super) fn route_resource(segments: &[&str], placeholders: &[Placeholder]) -> Option<String> {
    if let Some(first) = placeholders.first() {
        return resource_before_segment(segments, first.segment_index);
    }
    resource_before_segment(segments, segments.len())
}

pub(super) fn placeholder_var(param_name: &str, segments: &[&str], segment_index: usize) -> String {
    if param_name.eq_ignore_ascii_case("id") {
        return match resource_before_segment(segments, segment_index) {
            Some(resource) => format!("{resource}_id"),
            None => "id".to_owned(),
        };
    }
    let sanitized = sanitize_identifier(param_name);
    if sanitized.is_empty() {
        "id".to_owned()
    } else {
        sanitized
    }
}

pub(super) fn documented_expect_status(route: &RouteFragment) -> Vec<u16> {
    let mut exact_success: Vec<u16> = route
        .responses
        .keys()
        .filter_map(|status| parse_status(status))
        .filter(|code| (200..=299).contains(code))
        .collect();
    exact_success.sort_unstable();
    exact_success.dedup();
    if !exact_success.is_empty() {
        return exact_success;
    }
    if route.responses.contains_key("2XX") {
        return vec![200];
    }
    vec![200]
}

pub(super) fn parse_status(status: &str) -> Option<u16> {
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

/// Primary documented success response for identity save hints.
///
/// Only exact 2xx codes or a `2XX` range are considered; error responses and
/// `default` never contribute save hints.
pub(super) fn success_response(route: &RouteFragment) -> Option<&ResponseDraft> {
    for (status, response) in &route.responses {
        if parse_status(status).is_some_and(|code| (200..=299).contains(&code)) {
            return Some(response);
        }
    }
    route.responses.get("2XX")
}

pub(super) fn response_properties<'a>(
    _route: &RouteFragment,
    response: &'a ResponseDraft,
    schemas: &'a BTreeMap<String, SchemaFragment>,
) -> Result<&'a BTreeMap<String, PropertyDraft>, ProbeError> {
    if let Some(schema_ref) = &response.schema_ref {
        let schema = schemas.get(schema_ref).ok_or_else(|| {
            invalid_plan(format!("response references unknown schema `{schema_ref}`"))
        })?;
        Ok(&schema.properties)
    } else {
        Ok(&response.properties)
    }
}

pub(super) fn request_body_example(
    body: &RequestBodyDraft,
    schemas: &BTreeMap<String, SchemaFragment>,
) -> Result<JsonValue, ProbeError> {
    if let Some(items) = &body.items {
        let entry = property_example_with_schemas(items, schemas, 0)?;
        return Ok(JsonValue::Array(vec![entry]));
    }
    let properties = if let Some(schema_ref) = &body.schema_ref {
        let schema = schemas.get(schema_ref).ok_or_else(|| {
            invalid_plan(format!(
                "request body references unknown schema `{schema_ref}`"
            ))
        })?;
        &schema.properties
    } else {
        &body.properties
    };
    let mut object = JsonMap::new();
    for (name, property) in properties {
        object.insert(name.clone(), property_example(property));
    }
    Ok(JsonValue::Object(object))
}

fn property_example_with_schemas(
    property: &PropertyDraft,
    schemas: &BTreeMap<String, SchemaFragment>,
    depth: usize,
) -> Result<JsonValue, ProbeError> {
    if depth > 8 {
        return Ok(property_example(property));
    }
    if let Some(schema_ref) = &property.schema_ref {
        let schema = schemas.get(schema_ref).ok_or_else(|| {
            invalid_plan(format!(
                "request body references unknown schema `{schema_ref}`"
            ))
        })?;
        return match schema.schema_type {
            SchemaType::Object => {
                let mut object = JsonMap::new();
                for (name, prop) in &schema.properties {
                    object.insert(
                        name.clone(),
                        property_example_with_schemas(prop, schemas, depth + 1)?,
                    );
                }
                Ok(JsonValue::Object(object))
            }
            SchemaType::String | SchemaType::Null => Ok(JsonValue::String(String::new())),
            SchemaType::Integer | SchemaType::Number => Ok(JsonValue::from(0)),
            SchemaType::Boolean => Ok(JsonValue::Bool(false)),
            SchemaType::Array => Ok(JsonValue::Array(Vec::new())),
        };
    }
    if property.schema_type == SchemaType::Array
        && let Some(items) = &property.items
    {
        return Ok(JsonValue::Array(vec![property_example_with_schemas(
            items,
            schemas,
            depth + 1,
        )?]));
    }
    if property.schema_type == SchemaType::Object && !property.properties.is_empty() {
        let mut object = JsonMap::new();
        for (name, nested) in &property.properties {
            object.insert(
                name.clone(),
                property_example_with_schemas(nested, schemas, depth + 1)?,
            );
        }
        return Ok(JsonValue::Object(object));
    }
    Ok(property_example(property))
}

pub(super) fn property_example(property: &PropertyDraft) -> JsonValue {
    match property.schema_type {
        SchemaType::String | SchemaType::Null => JsonValue::String(String::new()),
        SchemaType::Integer | SchemaType::Number => JsonValue::from(0),
        SchemaType::Boolean => JsonValue::Bool(false),
        SchemaType::Array => JsonValue::Array(Vec::new()),
        SchemaType::Object => {
            let mut object = JsonMap::new();
            for (name, nested) in &property.properties {
                object.insert(name.clone(), property_example(nested));
            }
            JsonValue::Object(object)
        }
    }
}
