//! ID-candidate discovery, provider matching, topological sorting, and TOML rendering.

use super::*;

pub(super) fn id_property_rank(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    if lower == "id" {
        Some(0)
    } else if lower == "uuid" {
        Some(1)
    } else if lower == "key" {
        Some(2)
    } else if lower.ends_with("_id") || (name.ends_with("Id") && name.len() > 2) {
        Some(3)
    } else {
        None
    }
}

pub(super) fn save_field_ok(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '.' | '[' | ']'))
}

pub(super) fn scalar_property(property: &PropertyDraft) -> bool {
    matches!(
        property.schema_type,
        SchemaType::String | SchemaType::Integer | SchemaType::Number
    )
}

pub(super) fn best_id_field(properties: &BTreeMap<String, PropertyDraft>) -> Option<String> {
    let mut candidates: Vec<(u8, String)> = properties
        .iter()
        .filter(|(name, property)| {
            id_property_rank(name).is_some() && scalar_property(property) && save_field_ok(name)
        })
        .filter_map(|(name, _)| id_property_rank(name).map(|rank| (rank, name.clone())))
        .collect();
    candidates.sort();
    candidates.into_iter().next().map(|(_, name)| name)
}

pub(super) fn find_id_candidates(properties: &BTreeMap<String, PropertyDraft>) -> Vec<IdCandidate> {
    let mut candidates = Vec::new();
    let mut top_level: Vec<(u8, String)> = properties
        .iter()
        .filter(|(name, property)| {
            id_property_rank(name).is_some() && scalar_property(property) && save_field_ok(name)
        })
        .filter_map(|(name, _)| id_property_rank(name).map(|rank| (rank, name.clone())))
        .collect();
    top_level.sort();
    for (_, field) in top_level {
        candidates.push(IdCandidate {
            path: format!("$.{field}"),
            field,
        });
    }

    let mut arrays: Vec<(u8, String)> = Vec::new();
    for (array_name, property) in properties {
        if property.schema_type != SchemaType::Array || !save_field_ok(array_name) {
            continue;
        }
        let Some(items) = &property.items else {
            continue;
        };
        if items.schema_type != SchemaType::Object {
            continue;
        }
        if best_id_field(&items.properties).is_some() {
            let preference = match array_name.as_str() {
                "items" => 0,
                "data" => 1,
                "results" => 2,
                _ => 3,
            };
            arrays.push((preference, array_name.clone()));
        }
    }
    arrays.sort();
    for (_, array_name) in arrays {
        let property = &properties[&array_name];
        if let Some(items) = &property.items
            && let Some(field) = best_id_field(&items.properties)
        {
            candidates.push(IdCandidate {
                path: format!("$.{array_name}[0].{field}"),
                field,
            });
        }
    }
    candidates
}

pub(super) fn find_provider(
    dep_idx: usize,
    placeholder: &Placeholder,
    ops: &[PendingOp<'_>],
    ready: &BTreeSet<usize>,
) -> Option<usize> {
    let prefix = path_prefix_before_segment(&ops[dep_idx].route.path, placeholder.segment_index)?;
    let prefix_canonical = canonical_route_path(&prefix);
    for &candidate_idx in ready {
        if candidate_idx == dep_idx {
            continue;
        }
        let candidate = &ops[candidate_idx];
        if candidate.route.method != Method::Get || candidate.route.transport != Transport::Http {
            continue;
        }
        if candidate.response_ids.is_empty() {
            continue;
        }
        if candidate.path_canonical == prefix_canonical {
            return Some(candidate_idx);
        }
    }
    None
}

pub(super) fn path_prefix_before_segment(path: &str, segment_index: usize) -> Option<String> {
    let segments: Vec<&str> = path.split('/').collect();
    if segment_index > segments.len() {
        return None;
    }
    let prefix = segments[..segment_index].join("/");
    if prefix.is_empty() {
        Some("/".to_owned())
    } else {
        Some(prefix)
    }
}

pub(super) fn assign_unique_placeholder_vars(
    ops: &mut [PendingOp<'_>],
    resolved_providers: &[Vec<Option<usize>>],
) {
    let mut used = BTreeSet::new();
    let mut assigned: BTreeMap<PlaceholderIdentity, String> = BTreeMap::new();
    let mut final_names: Vec<Vec<String>> = Vec::with_capacity(ops.len());
    for (idx, op) in ops.iter().enumerate() {
        let mut op_names = Vec::with_capacity(op.placeholders.len());
        for (placeholder_idx, placeholder) in op.placeholders.iter().enumerate() {
            let base_var = placeholder.var_name.clone();
            let provider_idx = resolved_providers[idx][placeholder_idx];
            let candidate_path = provider_idx
                .and_then(|provider_idx| {
                    chosen_id_candidate(&ops[provider_idx], &placeholder.param_name)
                })
                .map(|candidate| candidate.path.clone());
            let identity = PlaceholderIdentity {
                base_var: base_var.clone(),
                param_name: placeholder.param_name.clone(),
                provider_idx,
                candidate_path,
            };
            let var_name = if let Some(existing) = assigned.get(&identity) {
                existing.clone()
            } else {
                let name = unique_placeholder_var_name(&base_var, &used);
                used.insert(name.clone());
                assigned.insert(identity, name.clone());
                name
            };
            op_names.push(var_name);
        }
        final_names.push(op_names);
    }
    for (idx, op) in ops.iter_mut().enumerate() {
        for (placeholder, var_name) in op.placeholders.iter_mut().zip(final_names[idx].iter()) {
            placeholder.var_name = var_name.clone();
        }
    }
}

pub(super) fn unique_placeholder_var_name(base: &str, used: &BTreeSet<String>) -> String {
    if !used.contains(base) {
        return base.to_owned();
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !used.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

pub(super) fn chosen_id_candidate<'a>(
    op: &'a PendingOp<'_>,
    param_name: &str,
) -> Option<&'a IdCandidate> {
    let sanitized_param = sanitize_identifier(param_name);
    op.response_ids
        .iter()
        .find(|candidate| {
            let raw_field = candidate.field.as_str();
            let sanitized_field = sanitize_identifier(raw_field);
            let needles = [param_name, sanitized_param.as_str()];
            needles.iter().any(|needle| {
                !needle.is_empty()
                    && (raw_field.eq_ignore_ascii_case(needle)
                        || sanitized_field.eq_ignore_ascii_case(needle))
            })
        })
        .or_else(|| op.response_ids.first())
}

pub(super) fn self_save_var(resource: Option<&str>, field: &str) -> String {
    let field_part = sanitize_identifier(field);
    if field_part.is_empty() {
        return String::new();
    }
    match field_part.as_str() {
        "id" => match resource {
            Some(resource) => format!("{resource}_id"),
            None => "id".to_owned(),
        },
        "uuid" => match resource {
            Some(resource) => format!("{resource}_uuid"),
            None => "uuid".to_owned(),
        },
        "key" => match resource {
            Some(resource) => format!("{resource}_key"),
            None => "key".to_owned(),
        },
        _ => field_part,
    }
}

pub(super) fn render_step_path(path: &str, placeholders: &[Placeholder]) -> String {
    if placeholders.is_empty() {
        return path.to_owned();
    }
    let mut segments: Vec<String> = path.split('/').map(str::to_owned).collect();
    for placeholder in placeholders {
        if let Some(segment) = segments.get_mut(placeholder.segment_index) {
            *segment = format!("{{{{{}}}}}", placeholder.var_name);
        }
    }
    segments.join("/")
}

#[derive(Default)]
pub(super) struct StepNames {
    pub(super) used: BTreeSet<String>,
}

impl StepNames {
    pub(super) fn next_name(&mut self, base: &str) -> String {
        if self.used.insert(base.to_owned()) {
            return base.to_owned();
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if self.used.insert(candidate.clone()) {
                return candidate;
            }
            suffix += 1;
        }
    }
}

/// Lowercase ASCII letters and digits, with one dash for each other run.
pub(super) fn slug(text: &str) -> String {
    let mut part = String::new();
    let mut last_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            part.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !part.is_empty() {
            part.push('-');
            last_dash = true;
        }
    }
    while part.ends_with('-') {
        part.pop();
    }
    part
}

pub(super) fn step_slug(method: Method, path: &str) -> String {
    let mut parts = vec![method.as_str().to_ascii_lowercase()];
    for segment in path.split('/') {
        if segment.is_empty() {
            continue;
        }
        let part = slug(segment);
        if !part.is_empty() {
            parts.push(part);
        }
    }
    if parts.len() == 1 {
        parts.push("root".to_owned());
    }
    parts.join("-")
}

pub(super) fn topological_order(
    provider_edges: &[Vec<usize>],
    steps: &[RenderedStep],
) -> Vec<usize> {
    let n = steps.len();
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indegree = vec![0usize; n];
    let mut seen_edges = BTreeSet::new();
    for (dependent_idx, providers) in provider_edges.iter().enumerate() {
        for &provider_idx in providers {
            if provider_idx >= n || provider_idx == dependent_idx {
                continue;
            }
            if seen_edges.insert((provider_idx, dependent_idx)) {
                dependents[provider_idx].push(dependent_idx);
                indegree[dependent_idx] += 1;
            }
        }
    }
    for list in &mut dependents {
        list.sort_unstable();
    }
    let mut available: BTreeSet<usize> = (0..n).filter(|idx| indegree[*idx] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(idx) = available.pop_first() {
        order.push(idx);
        for &dependent in &dependents[idx] {
            indegree[dependent] -= 1;
            if indegree[dependent] == 0 {
                available.insert(dependent);
            }
        }
    }
    if order.len() < n {
        for idx in 0..n {
            if !order.contains(&idx) {
                order.push(idx);
            }
        }
    }
    order
}

pub(super) fn render_step(step: &RenderedStep) -> String {
    let mut lines = Vec::new();
    for comment in &step.comments {
        // A name from the contract can have a line break.
        let comment = comment.replace(char::is_control, " ");
        lines.push(format!("# {comment}"));
    }
    let mut body = vec![
        "[[steps]]".to_owned(),
        format!("name = {}", toml_quote(&step.name)),
        format!("method = {}", toml_quote(&step.method)),
        format!("path = {}", toml_quote(&step.path)),
    ];
    if let Some(negative) = &step.negative {
        body.push(format!(
            "negative = {{ operation = {}, in = {}, field = {}, rule = {} }}",
            toml_quote(&negative.operation),
            toml_quote(negative.place.as_str()),
            toml_quote(&negative.field),
            toml_quote(negative.rule.as_str()),
        ));
    }
    if !step.headers.is_empty() {
        let entries = step
            .headers
            .iter()
            .map(|(name, value)| format!("{} = {}", render_toml_key(name), toml_quote(value)))
            .collect::<Vec<_>>()
            .join(", ");
        body.push(format!("headers = {{ {entries} }}"));
    }
    if let Some(json) = &step.json {
        body.push(format!("json = {}", render_toml_value(json)));
    }
    if !step.expect_status.is_empty() {
        body.push(format!(
            "expect_status = [{}]",
            step.expect_status
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !step.save.is_empty() {
        let entries = step
            .save
            .iter()
            .map(|(key, value)| format!("{key} = {}", toml_quote(value)))
            .collect::<Vec<_>>()
            .join(", ");
        body.push(format!("save = {{ {entries} }}"));
    }
    if step.active {
        lines.extend(body);
    } else {
        for line in body {
            lines.push(format!("# {line}"));
        }
    }
    lines.join("\n")
}

pub(super) fn render_toml_value(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => toml_quote(""),
        JsonValue::Bool(boolean) => boolean.to_string(),
        JsonValue::Number(number) => number.to_string(),
        JsonValue::String(text) => toml_quote(text),
        JsonValue::Array(items) => {
            let entries = items
                .iter()
                .map(render_toml_value)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[{entries}]")
        }
        JsonValue::Object(map) => {
            if map.is_empty() {
                return "{}".to_owned();
            }
            let entries = map
                .iter()
                .map(|(key, value)| {
                    format!("{} = {}", render_toml_key(key), render_toml_value(value))
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{ {entries} }}")
        }
    }
}

pub(super) fn render_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        key.to_owned()
    } else {
        toml_quote(key)
    }
}

pub(super) fn toml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                if (ch as u32) <= 0xFFFF {
                    out.push_str(&format!("\\u{:04X}", ch as u32));
                } else {
                    out.push_str(&format!("\\U{:08X}", ch as u32));
                }
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
