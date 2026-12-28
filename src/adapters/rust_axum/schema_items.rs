//! Struct and enum serde item parsing and schema scanning.

use super::*;

/// Struct body shapes.
enum StructBody {
    Unit,
    Tuple { open: usize, close: usize },
    Named { open: usize, close: usize },
}

/// Locate a struct body starting after the struct name.
fn find_struct_body(source: &str, from: usize) -> Option<(StructBody, usize)> {
    let bytes = source.as_bytes();
    let mut i = from;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut seen_where = false;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' => angle += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'(' if angle == 0 && bracket == 0 && paren == 0 && !seen_where => {
                let close = find_matching_delim(source, i, b'(', b')')?;
                let semi = find_top_level_semi(source, close + 1)?;
                return Some((StructBody::Tuple { open: i, close }, semi + 1));
            }
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'{' if angle == 0 && bracket == 0 && paren == 0 => {
                let close = find_matching_delim(source, i, b'{', b'}')?;
                return Some((StructBody::Named { open: i, close }, close + 1));
            }
            b';' if angle == 0 && bracket == 0 && paren == 0 => {
                return Some((StructBody::Unit, i + 1));
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "where" {
                seen_where = true;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    None
}

/// First `;` at bracket depth zero from `from`.
fn find_top_level_semi(source: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = from;
    let mut depth = 0isize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => return Some(i),
            _ => {}
        }
        i = advance_char(source, i);
    }
    None
}

/// Build a declaration citation containing the item name and within the span
/// cap: attributes are preferred, but the window always keeps the name.
/// Citation for a property declaration: exact lines from `start` to `end`,
/// clamped so the identifier at `anchor` stays inside the span cap even when a
/// long attribute block precedes the field.
pub(super) fn property_citation(
    lines: &LineMap,
    rel: &str,
    start: usize,
    end: usize,
    anchor: usize,
) -> Citation {
    let start_line = lines.line_index(start);
    let end_line = lines.line_index(end);
    let anchor_line = lines.line_index(anchor);
    let cap = MAX_SPAN_LINE_DIFF as usize;
    let start_line = start_line.max(anchor_line.saturating_sub(cap));
    lines.citation(rel, start_line, end_line)
}

fn declaration_citation(
    lines: &LineMap,
    rel: &str,
    attrs: &[AttrBlock],
    name_start: usize,
    header: usize,
) -> Citation {
    let name_line = lines.line_index(name_start);
    let header_line = lines.line_index(header);
    let attr_line = attrs
        .first()
        .map_or(name_line, |attr| lines.line_index(attr.start));
    let mut start = attr_line.min(name_line);
    let mut end = header_line.max(name_line);
    let cap = MAX_SPAN_LINE_DIFF as usize;
    if end - start > cap {
        end = end.min(name_line + cap);
        start = end.saturating_sub(cap);
    }
    lines.citation(rel, start, end)
}

struct ItemParse {
    schema: Option<SchemaDraft>,
    next: usize,
}

fn parse_struct_item(
    source: &str,
    lines: &LineMap,
    rel: &str,
    keyword: usize,
    attrs: &[AttrBlock],
) -> ItemParse {
    let bytes = source.as_bytes();
    let name_start = skip_trivia_until(source, keyword + "struct".len(), bytes.len());
    if name_start >= bytes.len() || !is_ident_start(bytes[name_start]) {
        return ItemParse {
            schema: None,
            next: keyword + "struct".len(),
        };
    }
    let (name_end, name) = scan_logical_ident(source, name_start);
    let Some((body, next)) = find_struct_body(source, name_end) else {
        return ItemParse {
            schema: None,
            next: name_end,
        };
    };
    let item_attrs = collect_item_attrs(source, attrs);
    if !item_attrs.derive_serde {
        return ItemParse { schema: None, next };
    }
    let (properties, shape) = match &body {
        StructBody::Named { open, close } => {
            let properties = parse_named_fields(
                source,
                lines,
                rel,
                *open,
                *close,
                item_attrs.serde.rename_all,
                item_attrs.serde.default,
            );
            if item_attrs.serde.transparent && properties.len() == 1 {
                let property = properties.into_iter().next().expect("one property");
                if let Some(target) = &property.type_name {
                    let ty = TypeInfo {
                        schema_type: property.schema_type,
                        optional: false,
                        items: property.item_type.into_iter().map(TypeInfo::new).collect(),
                        type_name: Some(target.clone()),
                        type_refs: property.type_refs.clone(),
                    };
                    (
                        vec![PropertyInfo::flatten(
                            "value".to_owned(),
                            &ty,
                            property.citation,
                        )],
                        SchemaShape::Reference(target.clone()),
                    )
                } else {
                    let ty = TypeInfo {
                        schema_type: property.schema_type,
                        optional: false,
                        items: property.item_type.into_iter().map(TypeInfo::new).collect(),
                        type_name: None,
                        type_refs: property.type_refs.clone(),
                    };
                    (Vec::new(), SchemaShape::Scalar(ty))
                }
            } else {
                (properties, SchemaShape::Object)
            }
        }
        StructBody::Tuple { open, close } => {
            let scan = parse_tuple_fields(source, lines, rel, *open, *close);
            match scan.types.as_slice() {
                [] => (Vec::new(), SchemaShape::Object),
                [single] => {
                    let shape = match &single.type_name {
                        Some(target) => SchemaShape::Reference(target.clone()),
                        None => SchemaShape::Scalar(single.clone()),
                    };
                    let properties = if single.type_name.is_some() {
                        let citation = scan
                            .properties
                            .first()
                            .map_or_else(|| lines.citation(rel, 0, 0), |p| p.citation.clone());
                        vec![PropertyInfo::flatten("0".to_owned(), single, citation)]
                    } else {
                        Vec::new()
                    };
                    (properties, shape)
                }
                _ => (scan.properties, SchemaShape::Array(scan.types)),
            }
        }
        StructBody::Unit => (Vec::new(), SchemaShape::Object),
    };
    let header = match body {
        StructBody::Named { open, .. } => open,
        StructBody::Tuple { close, .. } => close,
        StructBody::Unit => name_end,
    };
    ItemParse {
        schema: Some(SchemaDraft {
            name,
            citation: declaration_citation(lines, rel, attrs, name_start, header),
            properties,
            enum_values: Vec::new(),
            shape,
        }),
        next,
    }
}

/// Payload shape of an enum variant.
#[derive(Debug, Clone, PartialEq, Eq)]
enum VariantPayload {
    Unit,
    Newtype(TypeInfo),
    Tuple(Vec<TypeInfo>),
    Struct(Vec<PropertyInfo>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VariantInfo {
    rust_name: String,
    wire_name: String,
    citation: Citation,
    payload: VariantPayload,
    opaque: bool,
}

fn parse_enum_variants(
    source: &str,
    lines: &LineMap,
    rel: &str,
    open: usize,
    close: usize,
    container: &SerdeAttrs,
) -> (Vec<VariantInfo>, bool) {
    let bytes = source.as_bytes();
    let mut variants = Vec::new();
    // Whether all that stands between the braces was read.
    let mut complete = true;
    let mut attrs: Vec<AttrBlock> = Vec::new();
    let mut attr_start: Option<usize> = None;
    let mut i = open + 1;
    while i < close {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= close {
            break;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                if attr_start.is_none() {
                    attr_start = Some(i);
                }
                i = block.end;
                attrs.push(block);
                continue;
            }
            i += 1;
            continue;
        }
        if !is_ident_start(bytes[i]) {
            if !bytes[i].is_ascii_whitespace() {
                complete &= bytes[i] == b',';
                attrs.clear();
                attr_start = None;
            }
            i = advance_char(source, i);
            continue;
        }
        let name_start = i;
        let (name_end, rust_name) = scan_logical_ident(source, i);
        complete &= bytes.get(name_end).is_none_or(u8::is_ascii);
        let serde = collect_serde_attrs(source, &attrs);
        let after = skip_trivia_until(source, name_end, close);
        let mut payload = VariantPayload::Unit;
        let mut payload_end = name_end;
        let mut next = after;
        if bytes.get(after) == Some(&b'=') {
            let comma = find_field_end(source, after + 1, close);
            payload_end = comma.min(close.saturating_sub(1));
            next = if comma < close { comma + 1 } else { close };
        } else if bytes.get(after) == Some(&b'(') {
            if let Some(group_close) = find_matching_delim(source, after, b'(', b')') {
                let types = parse_tuple_payload(source, after + 1, group_close);
                payload = match types.as_slice() {
                    [single] => VariantPayload::Newtype(single.clone()),
                    _ => VariantPayload::Tuple(types),
                };
                payload_end = group_close;
                let comma = find_field_end(source, group_close + 1, close);
                next = if comma < close { comma + 1 } else { close };
            }
        } else if bytes.get(after) == Some(&b'{') {
            if let Some(group_close) = find_matching_delim(source, after, b'{', b'}') {
                let field_rule = serde.rename_all.or(container.rename_all_fields);
                payload = VariantPayload::Struct(parse_named_fields(
                    source,
                    lines,
                    rel,
                    after,
                    group_close,
                    field_rule,
                    serde.default,
                ));
                payload_end = group_close;
                let comma = find_field_end(source, group_close + 1, close);
                next = if comma < close { comma + 1 } else { close };
            }
        } else {
            let comma = find_field_end(source, after, close);
            next = if comma < close { comma + 1 } else { close };
        }
        if !serde.skip {
            let wire_name = serde
                .rename
                .clone()
                .unwrap_or_else(|| match container.rename_all {
                    Some(rule) => rule.apply_to_variant(&rust_name),
                    None => rust_name.clone(),
                });
            let start = attr_start.unwrap_or(name_start);
            variants.push(VariantInfo {
                rust_name,
                wire_name,
                citation: property_citation(lines, rel, start, payload_end, name_start),
                payload,
                opaque: serde.opaque,
            });
        }
        attrs.clear();
        attr_start = None;
        i = next.max(name_end);
    }
    (variants, complete)
}

/// Parse the types of a tuple-variant payload.
fn parse_tuple_payload(source: &str, start: usize, end: usize) -> Vec<TypeInfo> {
    let bytes = source.as_bytes();
    let mut types = Vec::new();
    let mut segment_start = start;
    let mut i = start;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    while i <= end {
        let at_end = i >= end;
        let is_separator =
            !at_end && bytes[i] == b',' && angle == 0 && paren == 0 && bracket == 0 && brace == 0;
        if at_end || is_separator {
            let type_start = field_type_start(source, segment_start, i);
            if type_start < i {
                types.push(parse_type(&source[type_start..i]));
            }
            segment_start = i + 1;
        } else {
            match bytes[i] {
                b'<' => angle += 1,
                b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                b'[' => bracket += 1,
                b']' => bracket = bracket.saturating_sub(1),
                b'{' => brace += 1,
                b'}' => brace = brace.saturating_sub(1),
                _ => {}
            }
        }
        i = advance_char(source, i);
    }
    types
}

fn payload_type(payload: &VariantPayload) -> TypeInfo {
    match payload {
        VariantPayload::Unit => TypeInfo::new(SchemaType::String),
        VariantPayload::Newtype(ty) => ty.clone(),
        VariantPayload::Tuple(_) => TypeInfo::new(SchemaType::Array),
        VariantPayload::Struct(_) => TypeInfo::new(SchemaType::Object),
    }
}

fn variant_property(variant: &VariantInfo, all_unit: bool) -> PropertyInfo {
    let ty = payload_type(&variant.payload);
    PropertyInfo {
        rust_name: variant.rust_name.clone(),
        name: variant.wire_name.clone(),
        schema_type: if all_unit {
            SchemaType::String
        } else {
            ty.schema_type
        },
        required: false,
        // A newtype variant's payload keeps its Option nullability; unit
        // variants are string discriminators with no payload.
        nullable: match &variant.payload {
            VariantPayload::Unit => None,
            _ => Some(ty.optional),
        },
        citation: variant.citation.clone(),
        item_type: ty.first_item().map(|item| item.schema_type),
        type_name: ty.type_name,
        type_refs: ty.type_refs,
        flattened: false,
        flatten_target: None,
        conditional: false,
    }
}

fn push_unique_name(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|existing| existing == name) {
        names.push(name.to_owned());
    }
}

/// Synthetic property for a serde `tag`/`content` discriminator key.
fn discriminator_property(
    name: &str,
    schema_type: SchemaType,
    required: bool,
    declaration: &Citation,
) -> PropertyInfo {
    PropertyInfo {
        rust_name: name.to_owned(),
        name: name.to_owned(),
        schema_type,
        required,
        nullable: None,
        citation: declaration.clone(),
        item_type: None,
        type_name: None,
        type_refs: Vec::new(),
        flattened: false,
        flatten_target: None,
        conditional: false,
    }
}

/// Every named type a variant payload can reference. The adjacent `content`
/// property carries the union because its shape depends on the tag.
fn variant_payload_refs(variant: &VariantInfo) -> Vec<String> {
    let mut refs = Vec::new();
    match &variant.payload {
        VariantPayload::Struct(fields) => {
            for field in fields {
                for name in &field.type_refs {
                    push_unique_name(&mut refs, name);
                }
                if let Some(name) = &field.type_name {
                    push_unique_name(&mut refs, name);
                }
            }
        }
        payload => {
            let ty = payload_type(payload);
            for name in &ty.type_refs {
                push_unique_name(&mut refs, name);
            }
            if let Some(name) = &ty.type_name {
                push_unique_name(&mut refs, name);
            }
        }
    }
    refs
}

/// Tagged enums: keep the discriminator, never invent variant-key properties.
///
/// Internally tagged enums inline their variant fields, marked conditional so
/// the flat schema can never require a field that only one tag carries.
fn tagged_enum_properties(
    container: &SerdeAttrs,
    tag: &str,
    variants: &[VariantInfo],
    declaration: &Citation,
) -> Vec<PropertyInfo> {
    let mut properties = vec![discriminator_property(
        tag,
        SchemaType::String,
        true,
        declaration,
    )];
    if let Some(content) = &container.content {
        let mut content_property =
            discriminator_property(content, SchemaType::Object, false, declaration);
        for variant in variants {
            for name in variant_payload_refs(variant) {
                push_unique_name(&mut content_property.type_refs, &name);
            }
        }
        properties.push(content_property);
        return properties;
    }
    for variant in variants {
        match &variant.payload {
            VariantPayload::Struct(fields) => {
                for field in fields {
                    let mut field = field.clone();
                    field.required = false;
                    field.conditional = true;
                    push_unique_property(&mut properties, field);
                }
            }
            VariantPayload::Newtype(ty) if ty.type_name.is_some() => {
                let mut flatten = PropertyInfo::flatten(
                    format!("{}::payload", variant.wire_name),
                    ty,
                    variant.citation.clone(),
                );
                flatten.conditional = true;
                properties.push(flatten);
            }
            _ => {}
        }
    }
    properties
}

/// Whether an enum has only unit variants in serde's default (externally tagged)
/// representation, where each is sent as its name.
fn is_unit_enum(container: &SerdeAttrs, variants: &[VariantInfo]) -> bool {
    container.tag.is_none()
        && !container.untagged
        && variants
            .iter()
            .all(|variant| matches!(variant.payload, VariantPayload::Unit))
}

fn unit_enum_values(variants: &[VariantInfo]) -> Vec<AdapterEnumValue> {
    let mut values: Vec<AdapterEnumValue> = Vec::new();
    for variant in variants {
        let value = EnumValue::Text(variant.wire_name.clone());
        if !values.iter().any(|existing| existing.value == value) {
            values.push(AdapterEnumValue {
                name: variant.rust_name.clone(),
                value,
                citation: variant.citation.clone(),
            });
        }
    }
    values
}

/// serde's default (externally tagged) representation: the variant name is the
/// wire key of its payload.
fn externally_tagged_enum_properties(variants: &[VariantInfo]) -> Vec<PropertyInfo> {
    let mut properties: Vec<PropertyInfo> = Vec::new();
    for variant in variants {
        let property = variant_property(variant, false);
        if !properties
            .iter()
            .any(|existing| existing.name == property.name)
        {
            properties.push(property);
        }
    }
    properties
}

/// `#[serde(untagged)]` has no wire discriminator: keep the Rust variant name
/// as the documented payload-shape inventory.
fn untagged_enum_properties(variants: &[VariantInfo]) -> Vec<PropertyInfo> {
    let all_unit = variants
        .iter()
        .all(|variant| matches!(variant.payload, VariantPayload::Unit));
    let mut properties: Vec<PropertyInfo> = Vec::new();
    for variant in variants {
        let mut property = variant_property(variant, all_unit);
        property.name = variant.rust_name.clone();
        if !properties
            .iter()
            .any(|existing| existing.name == property.name)
        {
            properties.push(property);
        }
    }
    properties
}

/// Project an enum into the shared-schema property map (see the module docs
/// for the tagging rules).
fn enum_properties(
    container: &SerdeAttrs,
    variants: &[VariantInfo],
    declaration: &Citation,
) -> Vec<PropertyInfo> {
    if let Some(tag) = &container.tag {
        return tagged_enum_properties(container, tag, variants, declaration);
    }
    if container.untagged {
        return untagged_enum_properties(variants);
    }
    externally_tagged_enum_properties(variants)
}

fn parse_enum_item(
    source: &str,
    lines: &LineMap,
    rel: &str,
    keyword: usize,
    attrs: &[AttrBlock],
) -> ItemParse {
    let bytes = source.as_bytes();
    let name_start = skip_trivia_until(source, keyword + "enum".len(), bytes.len());
    if name_start >= bytes.len() || !is_ident_start(bytes[name_start]) {
        return ItemParse {
            schema: None,
            next: keyword + "enum".len(),
        };
    }
    let (name_end, name) = scan_logical_ident(source, name_start);
    let mut i = name_end;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut body = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' => angle += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' if angle == 0 && paren == 0 && bracket == 0 => {
                if let Some(close) = find_matching_delim(source, i, b'{', b'}') {
                    body = Some((i, close));
                }
                break;
            }
            b';' if angle == 0 && paren == 0 && bracket == 0 => break,
            _ => {}
        }
        i = advance_char(source, i);
    }
    let Some((open, close)) = body else {
        return ItemParse {
            schema: None,
            next: name_end,
        };
    };
    let item_attrs = collect_item_attrs(source, attrs);
    let schema = if item_attrs.derive_serde {
        let (variants, complete) =
            parse_enum_variants(source, lines, rel, open, close, &item_attrs.serde);
        let citation = declaration_citation(lines, rel, attrs, name_start, open);
        // An enum of names is never an object, but its values are listed only
        // when they are certain.
        let names = is_unit_enum(&item_attrs.serde, &variants);
        let certain =
            complete && !item_attrs.serde.opaque && !variants.iter().any(|variant| variant.opaque);
        let enum_values = if names && certain {
            unit_enum_values(&variants)
        } else {
            Vec::new()
        };
        let properties = if names {
            Vec::new()
        } else {
            enum_properties(&item_attrs.serde, &variants, &citation)
        };
        Some(SchemaDraft {
            name,
            citation,
            properties,
            enum_values,
            shape: SchemaShape::Object,
        })
    } else {
        None
    };
    ItemParse {
        schema,
        next: close + 1,
    }
}

/// Scan one Rust file for serde-derived structs and enums.
pub(super) fn scan_schema_items(source: &str, lines: &LineMap, rel: &str) -> Vec<SchemaDraft> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut attrs: Vec<AttrBlock> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                i = block.end;
                if !block.inner {
                    attrs.push(block);
                }
                continue;
            }
            attrs.clear();
            i += 1;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            // Macro invocation token trees are normally templates
            // (`quote! { ... }`, `json!(...)`): skip them so they cannot
            // produce phantom schemas. Item-defining macros in the documented
            // allowlist are transparent instead: their brace bodies contain
            // real items and are scanned normally.
            let word = &source[i..end];
            let bang = skip_trivia_until(source, end, bytes.len());
            if bytes.get(bang) == Some(&b'!') {
                let open = skip_trivia_until(source, bang + 1, bytes.len());
                if let Some(&delimiter) = bytes.get(open) {
                    if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                        attrs.clear();
                        i = open + 1;
                        continue;
                    }
                    let close_byte = match delimiter {
                        b'{' => Some(b'}'),
                        b'(' => Some(b')'),
                        b'[' => Some(b']'),
                        _ => None,
                    };
                    if let Some(close_byte) = close_byte
                        && let Some(close) =
                            find_matching_delim(source, open, delimiter, close_byte)
                    {
                        attrs.clear();
                        i = close + 1;
                        continue;
                    }
                }
            }
            match word {
                "pub" => {
                    let after = skip_trivia_until(source, end, bytes.len());
                    if bytes.get(after) == Some(&b'(')
                        && let Some(close) = find_matching_delim(source, after, b'(', b')')
                    {
                        i = close + 1;
                    } else {
                        i = end;
                    }
                    continue;
                }
                "struct" => {
                    let parsed = parse_struct_item(source, lines, rel, i, &attrs);
                    if let Some(schema) = parsed.schema {
                        out.push(schema);
                    }
                    i = parsed.next;
                    attrs.clear();
                    continue;
                }
                "enum" => {
                    let parsed = parse_enum_item(source, lines, rel, i, &attrs);
                    if let Some(schema) = parsed.schema {
                        out.push(schema);
                    }
                    i = parsed.next;
                    attrs.clear();
                    continue;
                }
                "macro_rules" => {
                    let bang = skip_trivia_until(source, end, bytes.len());
                    if bytes.get(bang) == Some(&b'!') {
                        let name_end = scan_ident_end(
                            source,
                            skip_trivia_until(source, bang + 1, bytes.len()),
                        );
                        let open = skip_trivia_until(source, name_end, bytes.len());
                        if let Some(&delimiter) = bytes.get(open) {
                            let close_byte = match delimiter {
                                b'{' => Some(b'}'),
                                b'(' => Some(b')'),
                                b'[' => Some(b']'),
                                _ => None,
                            };
                            if let Some(close_byte) = close_byte
                                && let Some(close) =
                                    find_matching_delim(source, open, delimiter, close_byte)
                            {
                                attrs.clear();
                                i = close + 1;
                                continue;
                            }
                        }
                    }
                    attrs.clear();
                    i = end;
                    continue;
                }
                "fn" | "impl" | "trait" | "use" | "mod" | "const" | "static" | "type" | "union"
                | "extern" | "crate" | "async" | "unsafe" | "where" | "let" | "macro" => {
                    attrs.clear();
                    i = end;
                    continue;
                }
                _ => {
                    attrs.clear();
                    i = end;
                    continue;
                }
            }
        }
        if matches!(bytes[i], b';' | b'{' | b'}') {
            attrs.clear();
        }
        i = advance_char(source, i);
    }
    out
}
