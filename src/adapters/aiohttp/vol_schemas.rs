//! `vol.Schema({...})` / `probatio.Schema({...})` Phase 1.5 schema scanning.

use crate::core::fragment::SchemaType;

use super::citations::clamped_citation;
use super::ha_views::ParsedFile;
use super::lexer::{
    FunctionRange, MaskedLine, collect_function_ranges, element_static_value, find_assignment_eq,
    find_matching_bracket, find_top_level_byte, is_ident_start, is_simple_py_identifier,
    last_dotted_component, line_for_joined_offset, masked_joined_offset, matching_py_delim,
    parse_python_call, scan_ident_end, scan_py_literals, skip_ws, split_top_level_elements,
    split_top_level_py, strip_outer_parens, strip_py_comments_preserve_len,
};
use super::schemas::{PyPropertyInfo, PySchemaDraft, PyTypeInfo, SchemaOrigin, parse_annotation};

struct VolKey {
    name: String,
    required: bool,
    name_offset: usize,
}

fn parse_vol_key(key_text: &str) -> Option<VolKey> {
    let trimmed = key_text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((value, first)) = element_static_value(trimmed)
        && !value.is_empty()
    {
        return Some(VolKey {
            name: value,
            required: true,
            name_offset: first,
        });
    }
    let (callee, args) = parse_python_call(trimmed)?;
    let required = match last_dotted_component(callee) {
        "Required" => true,
        "Optional" => false,
        _ => return None,
    };
    let first_arg = split_top_level_py(args, b',')
        .into_iter()
        .next()
        .unwrap_or("")
        .trim();
    let (value, _) = element_static_value(first_arg)?;
    if value.is_empty() {
        return None;
    }
    let name_offset = scan_py_literals(trimmed)
        .first()
        .map_or(0, |literal| literal.start);
    Some(VolKey {
        name: value,
        required,
        name_offset,
    })
}

fn vol_name_type(name: &str) -> Option<PyTypeInfo> {
    let schema_type = match name {
        "str" | "string" | "string_with_no_html" | "slug" | "url" | "email" | "entity_id" => {
            SchemaType::String
        }
        "entity_ids" => {
            return Some(
                PyTypeInfo::new(SchemaType::Array).with_item(PyTypeInfo::new(SchemaType::String)),
            );
        }
        "int" | "positive_int" | "negative_int" | "port" | "small_positive_int" | "byte"
        | "small_int" => SchemaType::Integer,
        "float" | "positive_float" | "negative_float" | "small_float" => SchemaType::Number,
        "bool" | "boolean" => SchemaType::Boolean,
        "list" | "List" | "ensure_list" => SchemaType::Array,
        "dict" | "Dict" | "ensure_dict" => SchemaType::Object,
        "Any" => SchemaType::Object,
        "None" | "NoneType" => SchemaType::Null,
        _ => return None,
    };
    Some(PyTypeInfo::new(schema_type))
}

fn parse_vol_type_expression(expr: &str) -> Option<PyTypeInfo> {
    let trimmed = strip_outer_parens(expr.trim());
    if trimmed.is_empty() {
        return None;
    }
    let last = last_dotted_component(trimmed);
    if let Some(ty) = vol_name_type(last) {
        return Some(ty);
    }
    if trimmed.contains('[') || trimmed.contains('|') || trimmed.contains('(') {
        let parsed = parse_annotation(trimmed);
        return Some(parsed.ty);
    }
    None
}

fn infer_vol_in_type(args: &str) -> PyTypeInfo {
    let trimmed = args.trim();
    let candidate = trimmed
        .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '[' | '{' | '('))
        .trim_start();
    if candidate.starts_with('"') || candidate.starts_with('\'') {
        PyTypeInfo::new(SchemaType::String)
    } else if candidate.starts_with("True") || candidate.starts_with("False") {
        PyTypeInfo::new(SchemaType::Boolean)
    } else if candidate
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_digit() || ch == '-' || ch == '+')
    {
        if candidate.contains('.') {
            PyTypeInfo::new(SchemaType::Number)
        } else {
            PyTypeInfo::new(SchemaType::Integer)
        }
    } else {
        PyTypeInfo::new(SchemaType::String)
    }
}

fn parse_vol_validator_opt(expr: &str) -> Option<PyTypeInfo> {
    let trimmed = strip_outer_parens(expr.trim());
    if trimmed.is_empty() {
        return None;
    }
    if let Some((callee, args)) = parse_python_call(trimmed) {
        let last = last_dotted_component(callee);
        return match last {
            "Required" | "Optional" => {
                let first = split_top_level_py(args, b',')
                    .into_iter()
                    .next()
                    .unwrap_or("")
                    .trim();
                parse_vol_validator_opt(first)
            }
            "All" | "Any" => {
                for part in split_top_level_py(args, b',') {
                    if let Some(ty) = parse_vol_validator_opt(part) {
                        return Some(ty);
                    }
                }
                None
            }
            "Coerce" => {
                let first = split_top_level_py(args, b',')
                    .into_iter()
                    .next()
                    .unwrap_or("")
                    .trim();
                parse_vol_validator_opt(first).or_else(|| parse_vol_type_expression(first))
            }
            "In" => Some(infer_vol_in_type(args)),
            "Schema" => Some(PyTypeInfo::new(SchemaType::Object)),
            "Url" | "Email" | "Fqdn" | "Hostname" | "IpAddress" | "IPv4Address" | "IPv6Address"
            | "Match" | "Lower" | "Upper" => Some(PyTypeInfo::new(SchemaType::String)),
            "Range" | "Clamp" => Some(PyTypeInfo::new(SchemaType::Number)),
            _ => vol_name_type(last),
        };
    }
    if trimmed.starts_with('[')
        && let Some(close) = matching_py_delim(trimmed, 0, b'[', b']')
        && close == trimmed.len() - 1
    {
        let inner = &trimmed[1..close];
        let first = split_top_level_py(inner, b',')
            .into_iter()
            .next()
            .unwrap_or("")
            .trim();
        let mut ty = PyTypeInfo::new(SchemaType::Array);
        if !first.is_empty()
            && let Some(item) =
                parse_vol_validator_opt(first).or_else(|| parse_vol_type_expression(first))
        {
            ty = ty.with_item(item);
        }
        return Some(ty);
    }
    parse_vol_type_expression(trimmed)
}

fn parse_vol_validator(expr: &str) -> PyTypeInfo {
    parse_vol_validator_opt(expr).unwrap_or_else(|| PyTypeInfo::new(SchemaType::Object))
}

fn find_vol_schema_call(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        if !is_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let end = scan_ident_end(text, i);
        let ident = &text[i..end];
        if ident == "vol" || ident == "voluptuous" || ident == "probatio" {
            let mut j = skip_ws(text, end);
            if bytes.get(j) == Some(&b'.') {
                j += 1;
                j = skip_ws(text, j);
                if j < bytes.len() && is_ident_start(bytes[j]) {
                    let schema_end = scan_ident_end(text, j);
                    if &text[j..schema_end] == "Schema" {
                        let open = skip_ws(text, schema_end);
                        if bytes.get(open) == Some(&b'(') {
                            return Some((i, open));
                        }
                    }
                    i = schema_end;
                    continue;
                }
            }
        }
        i = end;
    }
    None
}

fn next_non_ws_pos(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> Option<(usize, usize)> {
    let mut line_idx = start_line;
    let mut col = start_col;
    while line_idx <= end_line {
        let text = &masked[line_idx].text;
        let limit = if line_idx == end_line {
            end_col
        } else {
            text.len()
        };
        while col < limit && text.as_bytes()[col].is_ascii_whitespace() {
            col += 1;
        }
        if col < limit {
            return Some((line_idx, col));
        }
        line_idx += 1;
        col = 0;
    }
    None
}

fn enclosing_function(functions: &[FunctionRange], line_idx: usize) -> Option<&FunctionRange> {
    functions
        .iter()
        .filter(|range| line_idx >= range.body_start && line_idx < range.body_end)
        .max_by_key(|range| range.body_start)
}

pub(crate) fn push_unique_property(properties: &mut Vec<PyPropertyInfo>, property: PyPropertyInfo) {
    if properties
        .iter()
        .any(|existing| existing.name == property.name)
    {
        return;
    }
    properties.push(property);
}

pub(crate) fn replace_or_push_property(
    properties: &mut Vec<PyPropertyInfo>,
    property: PyPropertyInfo,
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

fn find_schema_dict_brace(
    file: &ParsedFile,
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> Option<((usize, usize), (usize, usize))> {
    let mut bounds = (start_line, start_col, end_line, end_col);
    for _ in 0..8 {
        let (line, col) = next_non_ws_pos(&file.masked, bounds.0, bounds.1, bounds.2, bounds.3)?;
        let text = &file.masked[line].text;
        let byte = *text.as_bytes().get(col)?;
        if byte == b'{' {
            let close = find_matching_bracket(&file.masked, line, col, b'{', b'}')?;
            return Some(((line, col), close));
        }
        if !is_ident_start(byte) {
            return None;
        }
        let mut p = scan_ident_end(text, col);
        let mut last = &text[col..p];
        loop {
            let dot = skip_ws(text, p);
            if text.as_bytes().get(dot) != Some(&b'.') {
                break;
            }
            let next = skip_ws(text, dot + 1);
            if !text
                .as_bytes()
                .get(next)
                .is_some_and(|byte| is_ident_start(*byte))
            {
                break;
            }
            let end = scan_ident_end(text, next);
            last = &text[next..end];
            p = end;
        }
        if !matches!(last, "All" | "Any" | "Schema") {
            return None;
        }
        let open = skip_ws(text, p);
        if text.as_bytes().get(open) != Some(&b'(') {
            return None;
        }
        let close = find_matching_bracket(&file.masked, line, open, b'(', b')')?;
        bounds = (line, open + 1, close.0, close.1);
    }
    None
}

fn parse_vol_schema_call(
    file: &ParsedFile,
    call_line: usize,
    call_col: usize,
    open_col: usize,
    close_line: usize,
    close_col: usize,
    functions: &[FunctionRange],
) -> Option<PySchemaDraft> {
    let line_text = &file.masked[call_line].text;
    let prefix = &line_text[..call_col.min(line_text.len())];
    let assignment = find_assignment_eq(prefix, 0).and_then(|eq| {
        let left = prefix[..eq].trim();
        let left = match find_top_level_byte(left, b':') {
            Some(colon) => left[..colon].trim(),
            None => left,
        };
        let name = last_dotted_component(left);
        is_simple_py_identifier(name).then(|| name.to_owned())
    });
    let (name, name_line) = if let Some(name) = assignment {
        (name, call_line)
    } else {
        let function = enclosing_function(functions, call_line)?;
        (function.name.clone(), function.def_line)
    };

    let mut properties = Vec::new();
    if let Some(((brace_line, brace_col), (dict_close_line, dict_close_col))) =
        find_schema_dict_brace(file, call_line, open_col + 1, close_line, close_col)
    {
        let joined_orig = file.lines[call_line..=close_line].join("\n");
        let joined_masked = file.masked[call_line..=close_line]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let brace_open_off = masked_joined_offset(&file.masked, call_line, brace_line, brace_col);
        let brace_close_off =
            masked_joined_offset(&file.masked, call_line, dict_close_line, dict_close_col);

        for (start, end) in
            split_top_level_elements(&joined_masked, brace_open_off + 1, brace_close_off)
        {
            let entry_orig = &clean_orig[start..end];
            if entry_orig.trim().is_empty() {
                continue;
            }
            let entry_masked = &joined_masked[start..end];
            let Some(colon) = find_top_level_byte(entry_masked, b':') else {
                continue;
            };
            let key_slice = &entry_orig[..colon];
            let key_text = key_slice.trim();
            let value_text = entry_orig[colon + 1..].trim();
            let Some(key) = parse_vol_key(key_text) else {
                continue;
            };
            let ty = parse_vol_validator(value_text);
            let entry_trim_start = entry_orig.len() - entry_orig.trim_start().len();
            let entry_trim_end = entry_orig.trim_end().len();
            let key_trim_start = key_slice.len() - key_slice.trim_start().len();
            let start_line =
                line_for_joined_offset(call_line, &joined_orig, start + entry_trim_start);
            let end_line = line_for_joined_offset(
                call_line,
                &joined_orig,
                start + entry_trim_end.saturating_sub(1).max(entry_trim_start),
            );
            let anchor_line = line_for_joined_offset(
                call_line,
                &joined_orig,
                start + key_trim_start + key.name_offset,
            );
            let citation =
                clamped_citation(&file.lines, &file.rel, start_line, end_line, anchor_line);
            push_unique_property(
                &mut properties,
                PyPropertyInfo {
                    name: key.name,
                    schema_type: ty.schema_type,
                    required: key.required,
                    optional: ty.optional,
                    citation,
                    item_type: ty.first_item().map(|item| item.schema_type),
                    type_name: ty.type_name,
                    type_refs: ty.type_refs,
                },
            );
        }
    }

    let citation = clamped_citation(&file.lines, &file.rel, name_line, close_line, name_line);
    Some(PySchemaDraft {
        name,
        origin: SchemaOrigin::Voluptuous,
        source_line: call_line,
        citation,
        properties,
    })
}

pub(crate) fn scan_vol_schemas(file: &ParsedFile) -> Vec<PySchemaDraft> {
    let functions = collect_function_ranges(&file.masked);
    let mut out = Vec::new();
    let mut line_idx = 0usize;
    while line_idx < file.masked.len() {
        let mut search_col = 0usize;
        let mut jump_line = None;
        while let Some((call_col, open_col)) =
            find_vol_schema_call(&file.masked[line_idx].text, search_col)
        {
            let Some((close_line, close_col)) =
                find_matching_bracket(&file.masked, line_idx, open_col, b'(', b')')
            else {
                search_col = open_col + 1;
                continue;
            };
            if let Some(draft) = parse_vol_schema_call(
                file, line_idx, call_col, open_col, close_line, close_col, &functions,
            ) {
                out.push(draft);
            }
            if close_line > line_idx {
                jump_line = Some(close_line);
                break;
            }
            search_col = close_col + 1;
        }
        line_idx = jump_line.unwrap_or(line_idx + 1);
    }
    out
}
