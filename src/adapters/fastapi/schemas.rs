//! Pydantic model and enum schema discovery.

use super::*;

// ---------------------------------------------------------------------------
// Pydantic schema discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SchemaProperty {
    pub(super) name: String,
    pub(super) rust_name: String,
    pub(super) schema_type: SchemaType,
    pub(super) required: bool,
    pub(super) nullable: bool,
    pub(super) citation: Citation,
    pub(super) item_type: Option<SchemaType>,
    pub(super) type_name: Option<String>,
    pub(super) type_refs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SchemaOrigin {
    Pydantic,
    Enum,
}

#[derive(Debug, Clone)]
pub(super) struct SchemaClassDecl {
    pub(super) name: String,
    /// Resolved by [`scan_schema_classes`] from the base chain: `None` when the
    /// class is not a Pydantic model or enum.
    pub(super) origin: Option<SchemaOrigin>,
    /// Directly inherits `Enum`, `StrEnum` or `IntEnum`.
    pub(super) is_enum: bool,
    /// Directly inherits `BaseModel`/`SQLModel`.
    pub(super) direct_pydantic: bool,
    pub(super) bases: Vec<String>,
    pub(super) citation: Citation,
    pub(super) properties: Vec<SchemaProperty>,
    /// The members of an enum, empty unless all of them could be read.
    pub(super) enum_values: Vec<AdapterEnumValue>,
}

impl SchemaClassDecl {
    pub(super) fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        schema.enum_values = self.enum_values;
        for property in self.properties {
            let metadata = AdapterProperty {
                rust_name: property.rust_name,
                wire_name: property.name.clone(),
                schema_type: property.schema_type,
                required: property.required,
                nullable: Some(property.nullable),
                item_type: property.item_type,
                type_name: property.type_name,
                type_refs: property.type_refs,
            };
            schema
                .property_metadata
                .entry(property.name.clone())
                .or_insert(metadata);
            schema
                .property_spans
                .entry(property.name)
                .or_insert(property.citation);
        }
        schema
    }
}

pub(super) fn scan_schema_classes(files: &[ParsedFile]) -> Vec<SchemaClassDecl> {
    let mut all: Vec<SchemaClassDecl> = Vec::new();
    for file in files {
        all.extend(file.schemas.iter().cloned());
    }
    let mut index: HashMap<String, usize> = HashMap::new();
    for (idx, class) in all.iter().enumerate() {
        index.entry(class.name.clone()).or_insert(idx);
    }
    // Resolve the origin of every class through its base chain: a class that
    // (transitively) inherits `BaseModel`/`SQLModel` is Pydantic, a class that
    // inherits `Enum` is an enum projection.
    let mut origin_memo: Vec<Option<Option<SchemaOrigin>>> = vec![None; all.len()];
    for idx in 0..all.len() {
        let origin =
            resolve_schema_origin(idx, &all, &index, &mut origin_memo, &mut HashSet::new());
        all[idx].origin = origin;
    }
    all.retain(|class| class.origin.is_some());
    let mut index: HashMap<String, usize> = HashMap::new();
    for (idx, class) in all.iter().enumerate() {
        index.entry(class.name.clone()).or_insert(idx);
    }
    let mut memo: Vec<Option<Vec<SchemaProperty>>> = vec![None; all.len()];
    for idx in 0..all.len() {
        let properties =
            resolve_schema_properties(idx, &all, &index, &mut memo, &mut HashSet::new(), 0);
        all[idx].properties = properties;
    }
    let mut out: Vec<SchemaClassDecl> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for class in all {
        if seen.insert(class.name.clone()) {
            out.push(class);
        }
    }
    out.sort_by(|left, right| left.name.cmp(&right.name));
    out
}

/// Resolve whether `idx` is a Pydantic model or enum through its base chain.
pub(super) fn resolve_schema_origin(
    idx: usize,
    all: &[SchemaClassDecl],
    index: &HashMap<String, usize>,
    memo: &mut [Option<Option<SchemaOrigin>>],
    visiting: &mut HashSet<usize>,
) -> Option<SchemaOrigin> {
    if let Some(cached) = memo[idx] {
        return cached;
    }
    if !visiting.insert(idx) {
        return None;
    }
    let class = &all[idx];
    let origin = if class.is_enum {
        Some(SchemaOrigin::Enum)
    } else if class.direct_pydantic {
        Some(SchemaOrigin::Pydantic)
    } else {
        let mut found = None;
        for base in &class.bases {
            if let Some(base_idx) = index.get(base)
                && resolve_schema_origin(*base_idx, all, index, memo, visiting)
                    == Some(SchemaOrigin::Pydantic)
            {
                found = Some(SchemaOrigin::Pydantic);
                break;
            }
        }
        found
    };
    visiting.remove(&idx);
    memo[idx] = Some(origin);
    origin
}

/// Merge a Pydantic model's inherited properties with its own (own wins,
/// base order first). Cycle-safe and depth-bounded.
pub(super) fn resolve_schema_properties(
    idx: usize,
    all: &[SchemaClassDecl],
    index: &HashMap<String, usize>,
    memo: &mut [Option<Vec<SchemaProperty>>],
    visiting: &mut HashSet<usize>,
    depth: usize,
) -> Vec<SchemaProperty> {
    if let Some(cached) = &memo[idx] {
        return cached.clone();
    }
    if depth > 32 || !visiting.insert(idx) {
        return all[idx].properties.clone();
    }
    let class = &all[idx];
    let mut properties: Vec<SchemaProperty> = Vec::new();
    if class.origin == Some(SchemaOrigin::Pydantic) {
        for base in &class.bases {
            let Some(base_idx) = index.get(base) else {
                continue;
            };
            if all[*base_idx].origin != Some(SchemaOrigin::Pydantic) {
                continue;
            }
            for property in
                resolve_schema_properties(*base_idx, all, index, memo, visiting, depth + 1)
            {
                push_unique_property(&mut properties, property);
            }
        }
    }
    for property in &class.properties {
        replace_or_push_property(&mut properties, property.clone());
    }
    visiting.remove(&idx);
    memo[idx] = Some(properties.clone());
    properties
}

pub(super) fn push_unique_property(properties: &mut Vec<SchemaProperty>, property: SchemaProperty) {
    if properties
        .iter()
        .any(|existing| existing.name == property.name)
    {
        return;
    }
    properties.push(property);
}

pub(super) fn replace_or_push_property(
    properties: &mut Vec<SchemaProperty>,
    property: SchemaProperty,
) {
    if let Some(existing) = properties
        .iter_mut()
        .find(|existing| existing.name == property.name)
    {
        *existing = property;
    } else {
        properties.push(property);
    }
}

/// Clamped citation that keeps `anchor` inside the span.
pub(super) fn clamped_citation(
    lines: &[String],
    rel: &str,
    start: usize,
    end: usize,
    anchor: usize,
) -> Citation {
    if lines.is_empty() {
        return build_citation(lines, rel, 0, 0);
    }
    let cap = MAX_SPAN_LINE_DIFF as usize;
    let last = lines.len() - 1;
    let anchor = anchor.min(last);
    let mut start = start.min(anchor);
    let mut end = end.max(anchor).min(last);
    if anchor.saturating_sub(start) > cap {
        start = anchor;
    }
    if end.saturating_sub(start) > cap {
        end = start + cap;
    }
    build_citation(lines, rel, start, end)
}

pub(super) fn base_last_component(part: &str) -> String {
    let head = part.split('[').next().unwrap_or(part).trim();
    last_dotted_component(head).to_owned()
}

pub(super) fn scan_schemas_in_file(file: &ParsedFile) -> Vec<SchemaClassDecl> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < file.masked.len() {
        if !file.masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = file.masked[i].text.trim_start();
        if keyword_rest(trimmed, "class").is_none() {
            i += 1;
            continue;
        }
        let Some((name, header_end, bases)) = parse_class_header(file, i) else {
            i += 1;
            continue;
        };
        let class_indent = file.masked[i].indent;
        let body_start = header_end + 1;
        let body_end = file.masked[body_start..]
            .iter()
            .position(|line| line.statement && line.indent <= class_indent)
            .map_or(file.masked.len(), |offset| body_start + offset);
        let body_indent = file.masked[body_start..body_end]
            .iter()
            .find(|line| line.statement && line.indent > class_indent)
            .map(|line| line.indent);
        let base_names: Vec<String> = bases.iter().map(|base| base_last_component(base)).collect();
        let is_enum = base_names
            .iter()
            .any(|base| matches!(base.as_str(), "Enum" | "StrEnum" | "IntEnum"));
        let direct_pydantic = base_names
            .iter()
            .any(|base| base == "BaseModel" || base == "SQLModel");
        let citation = clamped_citation(&file.lines, &file.rel, i, header_end, i);
        let mut properties = Vec::new();
        let mut enum_values = Vec::new();
        if let Some(body_indent) = body_indent {
            if is_enum {
                enum_values =
                    parse_enum_members(file, body_start, body_end, body_indent, &base_names)
                        .unwrap_or_default();
            } else {
                properties = parse_pydantic_fields(file, body_start, body_end, body_indent);
            }
        }
        out.push(SchemaClassDecl {
            name,
            origin: None,
            is_enum,
            direct_pydantic,
            bases: base_names,
            citation,
            properties,
            enum_values,
        });
        i = header_end + 1;
    }
    out
}

/// Parse `class Name(bases):` at `line_idx`, returning the name, header end
/// line, and base expressions.
pub(super) fn parse_class_header(
    file: &ParsedFile,
    line_idx: usize,
) -> Option<(String, usize, Vec<String>)> {
    let text = &file.masked[line_idx].text;
    let trimmed = text.trim_start();
    let rest = keyword_rest(trimmed, "class")?;
    let leading = text.len() - trimmed.len();
    let class_end = trimmed.len() - rest.len();
    let ws = rest.len() - rest.trim_start().len();
    let name_start = class_end + ws;
    let name = leading_ident(&trimmed[name_start..]);
    if name.is_empty() {
        return None;
    }
    let name_end_col = leading + name_start + name.len();
    let (header_end, colon_col) = find_statement_colon_pos(&file.masked, line_idx, name_end_col)?;
    let joined_masked = file.masked[line_idx..=header_end]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let start_off = masked_joined_offset(&file.masked, line_idx, line_idx, name_end_col);
    let end_off = masked_joined_offset(&file.masked, line_idx, header_end, colon_col);
    let region = &joined_masked[start_off.min(end_off)..end_off];
    let mut bases = Vec::new();
    if let Some(open_rel) = find_top_level_byte(region, b'(')
        && let Some(close_rel) = matching_py_delim(region, open_rel, b'(', b')')
    {
        let args = &region[open_rel + 1..close_rel];
        for part in split_top_level_py(args, b',') {
            let part = part.trim();
            if part.is_empty() || find_top_level_byte(part, b'=').is_some() {
                continue;
            }
            bases.push(part.to_owned());
        }
    }
    Some((name.to_owned(), header_end, bases))
}

pub(super) fn parse_pydantic_fields(
    file: &ParsedFile,
    body_start: usize,
    body_end: usize,
    body_indent: usize,
) -> Vec<SchemaProperty> {
    let mut out: Vec<SchemaProperty> = Vec::new();
    let mut line_idx = body_start;
    while line_idx < body_end {
        let line = &file.masked[line_idx];
        if !line.statement || line.indent != body_indent {
            line_idx += 1;
            continue;
        }
        let text = &line.text;
        let trimmed = text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
        {
            line_idx += 1;
            continue;
        }
        let leading = text.len() - trimmed.len();
        let name = leading_ident(trimmed);
        if name.is_empty() || name.starts_with('_') {
            line_idx += 1;
            continue;
        }
        let end = logical_statement_end(&file.masked, line_idx).min(body_end.saturating_sub(1));
        let joined_masked = file.masked[line_idx..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = file.lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let name_end = leading + name.len();
        let Some(colon) = find_top_level_byte_from(&joined_masked, name_end, b':') else {
            line_idx = end + 1;
            continue;
        };
        if !joined_masked[name_end..colon].trim().is_empty() {
            line_idx = end + 1;
            continue;
        }
        let eq = find_assignment_eq(&joined_masked, colon + 1);
        let ann_end = eq.unwrap_or(joined_masked.len());
        let annotation = clean_orig[colon + 1..ann_end].trim();
        if annotation.is_empty() {
            line_idx = end + 1;
            continue;
        }
        if matches!(
            annotation_wrapper_name(annotation),
            Some("ClassVar" | "InitVar")
        ) {
            line_idx = end + 1;
            continue;
        }
        let default_text = eq.map(|eq| clean_orig[eq + 1..].trim().to_owned());
        let (mut has_default, mut alias) = pydantic_default_facts(default_text.as_deref());
        // `Annotated[T, Field(alias=..., default=...)]` carries the same field
        // metadata as an `= Field(...)` default; merge it (the `=` form wins).
        if let Some((annotated_default, annotated_alias)) = annotated_field_facts(annotation) {
            has_default |= annotated_default;
            if alias.is_none() {
                alias = annotated_alias;
            }
        }
        let ty = parse_annotation(annotation);
        let required = !has_default && !ty.optional;
        let citation = clamped_citation(&file.lines, &file.rel, line_idx, end, line_idx);
        let property = SchemaProperty {
            name: alias.clone().unwrap_or_else(|| name.to_owned()),
            rust_name: name.to_owned(),
            schema_type: ty.schema_type,
            required,
            nullable: ty.optional,
            citation,
            item_type: ty.first_item().map(|item| item.schema_type),
            type_name: ty.type_name,
            type_refs: ty.type_refs,
        };
        if !out.iter().any(|existing| existing.name == property.name) {
            out.push(property);
        }
        line_idx = end + 1;
    }
    out
}

/// Requiredness and alias carried by `Annotated[T, Field(...)]` (or `Query`,
/// `Path`, `Header`, `Cookie`, `Body`, `Form`, `File`) metadata arguments.
pub(super) fn annotated_field_facts(annotation: &str) -> Option<(bool, Option<String>)> {
    let (base, args) = find_py_generic(annotation.trim())?;
    if last_dotted_component(base) != "Annotated" {
        return None;
    }
    let parts = split_top_level_py(args, b',');
    let mut has_default = false;
    let mut alias = None;
    for part in parts.iter().skip(1) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((callee, call_args)) = parse_python_call(part) else {
            continue;
        };
        if !matches!(
            last_dotted_component(callee),
            "Field" | "Query" | "Path" | "Header" | "Cookie" | "Body" | "Form" | "File"
        ) {
            continue;
        }
        let (arg_default, arg_alias) =
            pydantic_default_facts(Some(&format!("{callee}({call_args})")));
        has_default |= arg_default;
        if alias.is_none() {
            alias = arg_alias;
        }
    }
    (has_default || alias.is_some()).then_some((has_default, alias))
}

/// Requiredness and alias of a Pydantic field default.
pub(super) fn pydantic_default_facts(default: Option<&str>) -> (bool, Option<String>) {
    let Some(default) = default else {
        return (false, None);
    };
    let trimmed = default.trim();
    if trimmed.is_empty() {
        return (false, None);
    }
    if let Some((callee, args)) = parse_python_call(trimmed)
        && matches!(
            last_dotted_component(callee),
            "Field" | "Query" | "Path" | "Header" | "Cookie" | "Body" | "Form" | "File"
        )
    {
        let mut has_default = false;
        let mut alias = None;
        for (idx, arg) in split_top_level_py(args, b',').into_iter().enumerate() {
            let arg = arg.trim();
            if arg.is_empty() {
                continue;
            }
            match find_top_level_byte(arg, b'=') {
                Some(eq) => {
                    let key = arg[..eq].trim();
                    let value = arg[eq + 1..].trim();
                    match key {
                        "default" | "default_factory" => has_default = true,
                        "alias" => {
                            alias = element_static_value(value).map(|(value, _)| value);
                        }
                        _ => {}
                    }
                }
                None => {
                    if idx == 0 {
                        // `Field(...)` (Ellipsis) means required; any other
                        // positional value is the default.
                        has_default = arg != "...";
                    }
                }
            }
        }
        return (has_default, alias);
    }
    (true, None)
}

/// [`element_static_value`] with the escapes resolved.
pub(super) fn resolved_text(element: &str) -> Option<String> {
    element_static_value(element)?;
    let mut value = String::new();
    for literal in scan_py_literals(element) {
        let own = &element[literal.start..literal.end];
        let quote = own.find(['"', '\''])?;
        let (prefix, own) = own.split_at(quote);
        let triple = own.starts_with("\"\"\"") || own.starts_with("'''");
        let delimiter = if triple { 3 } else { 1 };
        let content = own.get(delimiter..own.len().checked_sub(delimiter)?)?;
        value.push_str(&python_text(prefix, content)?);
    }
    Some(value)
}

/// The members of an enum with what is sent for them, or `None` if one of them
/// cannot be read: a list with a gap would look like a complete one.
pub(super) fn parse_enum_members(
    file: &ParsedFile,
    body_start: usize,
    body_end: usize,
    body_indent: usize,
    bases: &[String],
) -> Option<Vec<AdapterEnumValue>> {
    let has = |name: &str| bases.iter().any(|base| base == name);
    let mut out: Vec<AdapterEnumValue> = Vec::new();
    let mut line_idx = body_start;
    while line_idx < body_end {
        let line = &file.masked[line_idx];
        if !line.statement || line.indent != body_indent {
            line_idx += 1;
            continue;
        }
        let trimmed = line.text.trim_start();
        let leading = line.text.len() - trimmed.len();
        let end = logical_statement_end(&file.masked, line_idx).min(body_end.saturating_sub(1));
        let name = leading_ident(trimmed);
        let after = trimmed[name.len()..].trim_start();
        // `_ignore_` names members that are none, and `__new__` makes values.
        if name == "_ignore_" || (name == "def" && after.starts_with("__new__")) {
            return None;
        }
        if matches!(name, "def" | "async" | "class") {
            line_idx += 1;
            continue;
        }
        let special = name.len() > 2 && name.starts_with('_') && name.ends_with('_');
        if special
            || name.starts_with("__")
            || name == "pass"
            || trimmed.is_empty()
            || trimmed.starts_with(['@', '"', '\'', ')', ']', '}', '.'])
        {
            line_idx = end + 1;
            continue;
        }
        let joined_orig = file.lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        // `label: str` declares no member.
        let eq = find_assignment_eq(&file.masked[line_idx].text, leading + name.len());
        if eq.is_none() && !name.is_empty() && after.starts_with(':') {
            line_idx = end + 1;
            continue;
        }
        let eq = eq.filter(|_| !name.is_empty() && after.starts_with(['=', ':']))?;
        let value_text = clean_orig[eq + 1..].trim();
        let mut start = line_idx;
        let value = if let Some(value) = resolved_text(value_text) {
            EnumValue::Text(value)
        } else if let Ok(number) = value_text.replace('_', "").parse::<serde_json::Number>()
            // A larger integer would lose digits.
            && (!number.is_f64() || value_text.contains(['.', 'e', 'E']))
            && !has("str")
            && !has("StrEnum")
        {
            EnumValue::Number(number)
        } else if has("StrEnum")
            && !file.masked[body_start..body_end]
                .iter()
                .any(|line| line.text.contains("_generate_next_value_"))
            && parse_python_call(value_text)
                .is_some_and(|(callee, _)| last_dotted_component(callee) == "auto")
        {
            // Only the class says what `auto()` makes, so it is cited too.
            while start > 0
                && (file.masked[start].indent >= body_indent
                    || keyword_rest(file.masked[start].text.trim_start(), "class").is_none())
            {
                start -= 1;
            }
            if end - start > MAX_SPAN_LINE_DIFF as usize {
                return None;
            }
            EnumValue::Text(name.to_lowercase())
        } else {
            return None;
        };
        // A second name for the same value is an alias.
        if !out.iter().any(|member| member.value.same(&value)) {
            out.push(AdapterEnumValue {
                name: name.to_owned(),
                value,
                citation: clamped_citation(&file.lines, &file.rel, start, end, line_idx),
            });
        }
        line_idx = end + 1;
    }
    let texts = out
        .iter()
        .filter(|member| matches!(member.value, EnumValue::Text(_)))
        .count();
    (texts == 0 || texts == out.len()).then_some(out)
}
