//! Shared schema discovery (`@derive(std.Json)`) and Blood type mapping.

use super::*;

pub(super) struct SchemaDraft {
    pub(super) name: String,
    pub(super) declaration_span: Citation,
    pub(super) property_spans: BTreeMap<String, Citation>,
    pub(super) property_metadata: BTreeMap<String, AdapterProperty>,
}

pub(super) fn scan_schemas(file: &ParsedFile) -> Vec<SchemaDraft> {
    let mut out = Vec::new();
    let code = &file.code;
    let mut offset = 0usize;

    while let Some(rel) = code[offset..].find("@derive") {
        let derive_start = offset + rel;
        let after_kw = derive_start + "@derive".len();
        if !is_word_boundary_after(code, after_kw) {
            offset = derive_start + 1;
            continue;
        }
        let open_paren = skip_ws(code, after_kw);
        if code.as_bytes().get(open_paren) != Some(&b'(') {
            offset = derive_start + 1;
            continue;
        }
        let Some(close_paren) = find_matching(code, open_paren, b'(', b')') else {
            offset = derive_start + 1;
            continue;
        };
        let derive_args = &code[open_paren + 1..close_paren];
        let has_std_json = split_top_level(derive_args, b',')
            .iter()
            .any(|item| item.trim() == "std.Json");
        if !has_std_json {
            offset = close_paren + 1;
            continue;
        }

        // Skip stacked `@attr(...)` attributes and visibility modifiers.
        let mut pos = close_paren + 1;
        loop {
            pos = skip_ws(code, pos);
            if code.as_bytes().get(pos) == Some(&b'@')
                && let Some(after_attr) = skip_attribute(code, pos)
            {
                pos = after_attr;
                continue;
            }
            break;
        }
        pos = skip_visibility(code, pos);
        let Some((kw, after_struct)) = read_ident(code, pos) else {
            offset = close_paren + 1;
            continue;
        };
        if kw != "struct" {
            offset = close_paren + 1;
            continue;
        }
        let name_start = skip_ws(code, after_struct);
        let Some((name, after_name)) = read_ident(code, name_start) else {
            offset = after_struct;
            continue;
        };
        let mut header_end = skip_ws(code, after_name);
        if code.as_bytes().get(header_end) == Some(&b'<')
            && let Some(close_gen) = find_matching(code, header_end, b'<', b'>')
        {
            header_end = skip_ws(code, close_gen + 1);
        }
        if code.as_bytes().get(header_end) != Some(&b'{') {
            offset = after_name;
            continue;
        }
        let Some(body_close) = find_matching(code, header_end, b'{', b'}') else {
            offset = header_end + 1;
            continue;
        };

        let decl_start_line = file.line_index(derive_start);
        let decl_end_line = file.line_index(body_close);
        let declaration_span = file.citation(decl_start_line, decl_end_line);
        let (property_spans, property_metadata) =
            parse_struct_fields(file, header_end + 1, body_close);

        out.push(SchemaDraft {
            name: name.to_owned(),
            declaration_span,
            property_spans,
            property_metadata,
        });
        offset = body_close + 1;
    }

    out
}

#[derive(Debug, Default)]
pub(super) struct JsonFieldAttr {
    pub(super) rename: Option<String>,
    pub(super) omit_empty: bool,
    pub(super) skip: bool,
    pub(super) raw: bool,
}

pub(super) fn parse_struct_fields(
    file: &ParsedFile,
    body_start: usize,
    body_end: usize,
) -> (
    BTreeMap<String, Citation>,
    BTreeMap<String, AdapterProperty>,
) {
    let mut spans = BTreeMap::new();
    let mut metadata = BTreeMap::new();
    let code = &file.code;
    let bytes = code.as_bytes();

    let mut pos = body_start;
    let mut pending_attr = JsonFieldAttr::default();
    let mut pending_attr_start: Option<usize> = None;

    while pos < body_end {
        pos = skip_ws(code, pos);
        if pos >= body_end {
            break;
        }
        if bytes[pos] == b',' {
            pos += 1;
            continue;
        }
        if bytes[pos] == b'@' {
            let attr_start = pos;
            if let Some((attr_path, after_path)) = read_dotted_path(code, pos + 1) {
                let after_ws = skip_ws(code, after_path);
                let attr_end = if bytes.get(after_ws) == Some(&b'(') {
                    if let Some(close) = find_matching(code, after_ws, b'(', b')') {
                        if attr_path == "std.Json" {
                            parse_std_json_attr(file, after_ws + 1, close, &mut pending_attr);
                            if pending_attr_start.is_none() {
                                pending_attr_start = Some(attr_start);
                            }
                        }
                        close + 1
                    } else {
                        break;
                    }
                } else {
                    after_path
                };
                pos = attr_end;
                continue;
            }
            pos += 1;
            continue;
        }

        let field_start = pos;
        let ident_start = skip_visibility(code, pos);
        let Some((field_name, after_name)) = read_ident(code, ident_start) else {
            pos += 1;
            continue;
        };
        let colon_pos = skip_ws(code, after_name);
        if bytes.get(colon_pos) != Some(&b':') {
            pending_attr = JsonFieldAttr::default();
            pending_attr_start = None;
            pos = after_name;
            continue;
        }

        // Scan type expression (and optional `= default`) until top-level `,`, `\n`, or `body_end`.
        let type_start = skip_ws(code, colon_pos + 1);
        let (type_end, field_end) = scan_field_type_and_end(code, type_start, body_end);
        let type_raw = code[type_start..type_end].trim();

        let attr = std::mem::take(&mut pending_attr);
        let attr_start_offset = pending_attr_start.take();

        if !attr.skip && !type_raw.is_empty() {
            let wire_name = attr.rename.unwrap_or_else(|| field_name.to_owned());
            let mapped = map_blood_type(type_raw);
            let required = !attr.omit_empty && !mapped.is_option;
            let _ = attr.raw;

            let span_start_offset = attr_start_offset.unwrap_or(field_start);
            let span_start_line = file.line_index(span_start_offset);
            let span_end_line = file.line_index(field_end.saturating_sub(1).max(field_start));
            // Keep field span within the citation cap; prefer field line if attr pushes it past cap.
            let citation =
                if span_end_line.saturating_sub(span_start_line) > MAX_SPAN_LINE_DIFF as usize {
                    let fs_line = file.line_index(field_start);
                    file.citation(fs_line, span_end_line)
                } else {
                    file.citation(span_start_line, span_end_line)
                };

            let prop = AdapterProperty::new(
                field_name.to_owned(),
                wire_name.clone(),
                mapped.schema_type,
                required,
            )
            .with_nullable(mapped.is_option)
            .with_item_type(mapped.item_type)
            .with_type_name(mapped.type_name)
            .with_type_refs(mapped.type_refs);

            spans.insert(wire_name.clone(), citation);
            metadata.insert(wire_name, prop);
        }

        pos = field_end;
        if pos < body_end && bytes[pos] == b',' {
            pos += 1;
        }
    }

    (spans, metadata)
}

pub(super) fn parse_std_json_attr(
    file: &ParsedFile,
    start: usize,
    end: usize,
    attr: &mut JsonFieldAttr,
) {
    let code = &file.code;
    for (part_start, part_end) in split_top_level_offsets(&code[start..end], start, b',') {
        let trimmed_start = skip_ws(code, part_start);
        let trimmed_end = skip_ws_back(code, part_end);
        if trimmed_start >= trimmed_end {
            continue;
        }
        let Some((key, after_key)) = read_ident(code, trimmed_start) else {
            continue;
        };
        let sep = skip_ws(code, after_key);
        if sep >= trimmed_end {
            match key {
                "omit_empty" => attr.omit_empty = true,
                "skip" => attr.skip = true,
                "raw" => attr.raw = true,
                _ => {}
            }
            continue;
        }
        if matches!(code.as_bytes().get(sep), Some(b':' | b'=')) {
            let val_start = skip_ws(code, sep + 1);
            match key {
                "rename" | "name" => {
                    if let Some((lit, _)) = file.string_literal_at(val_start) {
                        attr.rename = Some(lit);
                    }
                }
                "omit_empty" => {
                    let val = code[val_start..trimmed_end].trim();
                    attr.omit_empty = val != "false";
                }
                "skip" => {
                    let val = code[val_start..trimmed_end].trim();
                    attr.skip = val != "false";
                }
                "raw" => {
                    let val = code[val_start..trimmed_end].trim();
                    attr.raw = val != "false";
                }
                _ => {}
            }
        }
    }
}

pub(super) fn scan_field_type_and_end(
    code: &str,
    type_start: usize,
    body_end: usize,
) -> (usize, usize) {
    let bytes = code.as_bytes();
    let mut pos = type_start;
    let mut type_end = None;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;

    while pos < body_end {
        let b = bytes[pos];
        match b {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => {
                if pos == 0 || bytes[pos - 1] != b'=' {
                    angle = angle.saturating_sub(1);
                }
            }
            b'=' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                if type_end.is_none() {
                    type_end = Some(skip_ws_back(code, pos));
                }
            }
            b',' | b'\n' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                let te = type_end.unwrap_or_else(|| skip_ws_back(code, pos));
                return (te, pos);
            }
            _ => {}
        }
        pos += 1;
    }
    let te = type_end.unwrap_or_else(|| skip_ws_back(code, body_end));
    (te, body_end)
}

#[derive(Debug, Clone)]
pub(super) struct MappedType {
    pub(super) schema_type: SchemaType,
    pub(super) is_option: bool,
    pub(super) item_type: Option<SchemaType>,
    pub(super) type_name: Option<String>,
    pub(super) type_refs: Vec<String>,
}

pub(super) fn map_blood_type(raw: &str) -> MappedType {
    let mut ty = raw.trim();
    for prefix in ["view ", "mut ", "&"] {
        while let Some(rest) = ty.strip_prefix(prefix) {
            ty = rest.trim();
        }
    }

    // Slice/array syntax `[T]` or `[T; N]`.
    if let Some(inner) = ty.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let elem = split_top_level(inner, b';').first().copied().unwrap_or("");
        let mapped_elem = map_blood_type(elem);
        return MappedType {
            schema_type: SchemaType::Array,
            is_option: false,
            item_type: Some(mapped_elem.schema_type),
            type_name: None,
            type_refs: mapped_elem.type_refs,
        };
    }

    if ty == "()" {
        return MappedType {
            schema_type: SchemaType::Null,
            is_option: false,
            item_type: None,
            type_name: None,
            type_refs: Vec::new(),
        };
    }

    // Split outer type name and optional generic args `<...>`.
    let (base, args) = if let Some(lt) = ty.find('<')
        && let Some(gt) = find_matching(ty, lt, b'<', b'>')
        && gt + 1 == ty.len()
    {
        (ty[..lt].trim(), Some(&ty[lt + 1..gt]))
    } else {
        (ty, None)
    };
    let simple = base.rsplit('.').next().unwrap_or(base);

    match simple {
        "Option" => {
            if let Some(args) = args {
                let mut inner = map_blood_type(args);
                inner.is_option = true;
                return inner;
            }
        }
        "Vec" => {
            if let Some(args) = args {
                let mapped_elem = map_blood_type(args);
                return MappedType {
                    schema_type: SchemaType::Array,
                    is_option: false,
                    item_type: Some(mapped_elem.schema_type),
                    type_name: None,
                    type_refs: mapped_elem.type_refs,
                };
            }
            return MappedType {
                schema_type: SchemaType::Array,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "Map" => {
            let mut refs = Vec::new();
            if let Some(args) = args {
                for arg in split_top_level(args, b',') {
                    refs.extend(map_blood_type(arg).type_refs);
                }
            }
            refs.sort();
            refs.dedup();
            return MappedType {
                schema_type: SchemaType::Object,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: refs,
            };
        }
        "str" => {
            return MappedType {
                schema_type: SchemaType::String,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "bool" => {
            return MappedType {
                schema_type: SchemaType::Boolean,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" => {
            return MappedType {
                schema_type: SchemaType::Integer,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "f32" | "f64" => {
            return MappedType {
                schema_type: SchemaType::Number,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "Value" if base == "std.json.Value" => {
            return MappedType {
                schema_type: SchemaType::Object,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        _ => {}
    }

    let mut refs = Vec::new();
    let type_name = if is_valid_type_name(simple) {
        refs.push(simple.to_owned());
        Some(simple.to_owned())
    } else {
        None
    };
    if let Some(args) = args {
        for arg in split_top_level(args, b',') {
            refs.extend(map_blood_type(arg).type_refs);
        }
    }
    refs.sort();
    refs.dedup();
    MappedType {
        schema_type: SchemaType::Object,
        is_option: false,
        item_type: None,
        type_name,
        type_refs: refs,
    }
}

pub(super) fn is_valid_type_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    is_ident_start(first) && bytes.all(is_ident_byte)
}
