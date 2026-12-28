//! Schema drafts, `#[serde(flatten)]` resolution, type mapping, and field parsing.

use super::*;

/// Mapped shape of one Rust field type.
///
/// `items` holds every element schema the model can see: one entry for
/// `Vec<T>`/`[T; N]`, and one per element for tuples (`(A, B)` keeps both), so
/// tuple element types are not lost even though `PropertyInfo` records only
/// the first one for the current shared-schema contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TypeInfo {
    pub(super) schema_type: SchemaType,
    pub(super) optional: bool,
    pub(super) items: Vec<TypeInfo>,
    pub(super) type_name: Option<String>,
    /// Every named type component encountered while parsing this type
    /// (including inside nested generic arguments).
    pub(super) type_refs: Vec<String>,
}

impl TypeInfo {
    pub(super) fn new(schema_type: SchemaType) -> Self {
        Self {
            schema_type,
            optional: false,
            items: Vec::new(),
            type_name: None,
            type_refs: Vec::new(),
        }
    }

    pub(super) fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    fn with_item(mut self, item: TypeInfo) -> Self {
        self.items.push(item);
        self
    }

    fn with_items(mut self, items: impl IntoIterator<Item = TypeInfo>) -> Self {
        self.items.extend(items);
        self
    }

    pub(super) fn first_item(&self) -> Option<&TypeInfo> {
        self.items.first()
    }

    fn named(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        if !self.type_refs.contains(&name) {
            self.type_refs.push(name.clone());
        }
        self.type_name = Some(name);
        self
    }

    fn with_refs(mut self, refs: impl IntoIterator<Item = String>) -> Self {
        for name in refs {
            if !self.type_refs.contains(&name) {
                self.type_refs.push(name);
            }
        }
        self
    }
}

/// One discovered property: Rust declaration name, effective wire name,
/// mapped type, and citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PropertyInfo {
    pub(super) rust_name: String,
    pub(super) name: String,
    pub(super) schema_type: SchemaType,
    pub(super) required: bool,
    /// Whether the field type allows JSON `null` (top-level `Option<T>` with
    /// no skip that would omit it instead); `None` when the shape cannot say
    /// (enum discriminators, flattened fields).
    pub(super) nullable: Option<bool>,
    pub(super) citation: Citation,
    pub(super) item_type: Option<SchemaType>,
    pub(super) type_name: Option<String>,
    pub(super) type_refs: Vec<String>,
    /// Marker for `#[serde(flatten)]` (or a transparent/newtype projection):
    /// resolved into the target schema's properties in the second pass.
    pub(super) flattened: bool,
    /// Name of the flattened/transparent target type, when it is a named type.
    pub(super) flatten_target: Option<String>,
    /// Whether the property belongs to one branch of a tagged enum and
    /// therefore cannot be required: `resolve_flattened` downgrades it after
    /// inlining.
    pub(super) conditional: bool,
}

impl PropertyInfo {
    fn direct(
        rust_name: String,
        name: String,
        ty: &TypeInfo,
        required: bool,
        citation: Citation,
    ) -> Self {
        Self {
            rust_name,
            name,
            schema_type: ty.schema_type,
            required,
            nullable: None,
            citation,
            item_type: ty.first_item().map(|item| item.schema_type),
            type_name: ty.type_name.clone(),
            type_refs: ty.type_refs.clone(),
            flattened: false,
            flatten_target: None,
            conditional: false,
        }
    }

    /// Mark whether the field type allows JSON `null`.
    pub(super) fn with_nullable(mut self, nullable: bool) -> Self {
        self.nullable = Some(nullable);
        self
    }

    pub(super) fn flatten(name: String, ty: &TypeInfo, citation: Citation) -> Self {
        Self {
            rust_name: name.clone(),
            name,
            schema_type: ty.schema_type,
            required: false,
            nullable: None,
            citation,
            item_type: ty.first_item().map(|item| item.schema_type),
            type_name: ty.type_name.clone(),
            type_refs: ty.type_refs.clone(),
            flattened: true,
            flatten_target: ty.type_name.clone(),
            conditional: false,
        }
    }
}

/// Wire shape of a discovered schema, used by the adapter's mapping logic and
/// tests; property spans and metadata are surfaced through `AdapterSchema`.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SchemaShape {
    Object,
    Array(Vec<TypeInfo>),
    Scalar(TypeInfo),
    Reference(String),
}

/// One discovered serde type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SchemaDraft {
    pub(super) name: String,
    pub(super) citation: Citation,
    pub(super) properties: Vec<PropertyInfo>,
    /// The variants of an enum whose values are strings.
    pub(super) enum_values: Vec<AdapterEnumValue>,
    /// Retained for tests and future shape diagnostics.
    #[allow(dead_code)]
    pub(super) shape: SchemaShape,
}

impl SchemaDraft {
    pub(super) fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        schema.enum_values = self.enum_values;
        for property in self.properties {
            if property.flattened {
                continue;
            }
            let metadata = AdapterProperty {
                rust_name: property.rust_name,
                wire_name: property.name.clone(),
                schema_type: property.schema_type,
                required: property.required,
                nullable: property.nullable,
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

/// Second pass: inline flattened/transparent properties whose target is a
/// serde schema discovered in the same run.
///
/// Targets that are not discovered schemas (external types such as
/// `serde_json::Value`, `HashMap`, or a type defined in another crate)
/// contribute no property; this is documented in the module docs.
pub(super) fn resolve_flattened(drafts: &mut [SchemaDraft]) {
    let lookup: HashMap<String, usize> = drafts
        .iter()
        .enumerate()
        .map(|(index, draft)| (draft.name.clone(), index))
        .collect();
    let raw: Vec<Vec<PropertyInfo>> = drafts
        .iter()
        .map(|draft| draft.properties.clone())
        .collect();
    let mut memo: Vec<Option<Vec<PropertyInfo>>> = vec![None; drafts.len()];
    for (index, draft) in drafts.iter_mut().enumerate() {
        let (resolved, _tainted) =
            resolve_properties(index, &raw, &lookup, &mut memo, &mut HashSet::new());
        draft.properties = resolved;
    }
    // A union branch's field is only present when that branch matches, so it
    // can never be claimed required in the shared flat schema.
    for draft in drafts.iter_mut() {
        for property in &mut draft.properties {
            if property.conditional {
                property.required = false;
            }
        }
    }
}

/// Resolve one schema's properties, returning the properties and whether a
/// flatten cycle was cut while computing them.
///
/// Tainted results are never memoized: their content depends on which nodes
/// happened to be on the `visiting` stack, so caching them would make later
/// resolutions order-dependent (for example `B` resolved while `A` was on the
/// stack would miss `C`'s fields that `A` can reach after the cycle is cut).
fn resolve_properties(
    index: usize,
    raw: &[Vec<PropertyInfo>],
    lookup: &HashMap<String, usize>,
    memo: &mut [Option<Vec<PropertyInfo>>],
    visiting: &mut HashSet<usize>,
) -> (Vec<PropertyInfo>, bool) {
    if let Some(resolved) = &memo[index] {
        return (resolved.clone(), false);
    }
    if !visiting.insert(index) {
        // Flatten cycle: drop the cyclic contribution rather than recurse.
        return (Vec::new(), true);
    }
    let mut out: Vec<PropertyInfo> = Vec::new();
    let mut tainted = false;
    // Direct fields win over inlined flattened fields.
    for property in raw[index].iter().filter(|property| !property.flattened) {
        push_unique_property(&mut out, property.clone());
    }
    for property in raw[index].iter().filter(|property| property.flattened) {
        let Some(target) = &property.flatten_target else {
            continue;
        };
        let Some(&target_index) = lookup.get(target) else {
            continue;
        };
        let (expanded, child_tainted) =
            resolve_properties(target_index, raw, lookup, memo, visiting);
        tainted |= child_tainted;
        for mut expanded_property in expanded {
            if property.conditional {
                expanded_property.conditional = true;
            }
            push_unique_property(&mut out, expanded_property);
        }
    }
    visiting.remove(&index);
    if !tainted {
        memo[index] = Some(out.clone());
    }
    (out, tainted)
}

pub(super) fn push_unique_property(properties: &mut Vec<PropertyInfo>, property: PropertyInfo) {
    if properties
        .iter()
        .any(|existing| existing.name == property.name)
    {
        return;
    }
    properties.push(property);
}

/// Map a Rust type spelling to the core schema type model.
pub(super) fn parse_type(type_text: &str) -> TypeInfo {
    let stripped = strip_comments(type_text, true);
    let trimmed = stripped.trim();
    let without_ref = strip_reference(trimmed);
    parse_type_inner(without_ref.trim())
}

/// Strip `&`, an optional lifetime, and `mut` from the front of a type.
pub(super) fn strip_reference(mut text: &str) -> &str {
    loop {
        let Some(rest) = text.strip_prefix('&') else {
            return text;
        };
        text = rest.trim_start();
        if text.starts_with('\'') {
            let after_quote = &text[1..];
            let end = after_quote
                .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .unwrap_or(after_quote.len());
            text = after_quote[end..].trim_start();
        }
        if let Some(rest) = text.strip_prefix("mut") {
            let boundary = rest
                .chars()
                .next()
                .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
            if boundary {
                text = rest.trim_start();
            }
        }
    }
}

fn parse_type_inner(text: &str) -> TypeInfo {
    let text = strip_reference(text.trim()).trim();
    if text.is_empty() {
        return TypeInfo::new(SchemaType::Null);
    }
    if let Some(rest) = text.strip_prefix('[')
        && let Some(inner) = rest.strip_suffix(']')
    {
        let item_text = split_top_level(inner, ';')
            .first()
            .copied()
            .unwrap_or(inner);
        let item = parse_type_inner(item_text);
        let refs = item.type_refs.clone();
        return TypeInfo::new(SchemaType::Array)
            .with_refs(refs)
            .with_item(item);
    }
    if text.starts_with('(') && text.ends_with(')') {
        let inner = &text[1..text.len() - 1];
        if inner.trim().is_empty() {
            return TypeInfo::new(SchemaType::Null);
        }
        let parts: Vec<TypeInfo> = split_top_level(inner, ',')
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(parse_type_inner)
            .collect();
        let refs: Vec<String> = parts
            .iter()
            .flat_map(|part| part.type_refs.iter().cloned())
            .collect();
        return TypeInfo::new(SchemaType::Array)
            .with_refs(refs)
            .with_items(parts);
    }
    if let Some((base, args)) = split_generic(text) {
        let base_name = base.rsplit("::").next().unwrap_or(base).trim();
        match base_name {
            "Option" => return parse_type_inner(first_arg(args)).optional(),
            "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "LinkedList" | "BinaryHeap"
            | "ArrayVec" => {
                let item = parse_type_inner(first_arg(args));
                let refs = item.type_refs.clone();
                return TypeInfo::new(SchemaType::Array)
                    .with_refs(refs)
                    .with_item(item);
            }
            "HashMap" | "BTreeMap" | "IndexMap" | "Map" | "JsonMap" => {
                let refs: Vec<String> = split_top_level(args, ',')
                    .into_iter()
                    .flat_map(|arg| parse_type_inner(arg).type_refs)
                    .collect();
                return TypeInfo::new(SchemaType::Object).with_refs(refs);
            }
            "Box" | "Arc" | "Rc" | "Cell" | "RefCell" | "Mutex" | "RwLock" | "Pin" => {
                return parse_type_inner(first_arg(args));
            }
            "Cow" => {
                // `Cow<'a, T>`: the last top-level argument is the borrowed
                // type, which may itself be generic (`HashMap<String, u8>`).
                let last = split_top_level(args, ',').last().copied().unwrap_or(args);
                return parse_type_inner(last);
            }
            "DateTime" | "NaiveDate" | "NaiveDateTime" | "NaiveTime" => {
                return TypeInfo::new(SchemaType::String);
            }
            "Duration" => return TypeInfo::new(SchemaType::Object),
            "PhantomData" => return TypeInfo::new(SchemaType::Null),
            "Json" => {
                let refs = parse_type_inner(first_arg(args)).type_refs;
                return TypeInfo::new(SchemaType::Object).with_refs(refs);
            }
            _ => {
                let mut refs = vec![base_name.to_owned()];
                for arg in split_top_level(args, ',') {
                    refs.extend(parse_type_inner(arg).type_refs);
                }
                return TypeInfo::new(SchemaType::Object)
                    .named(base_name)
                    .with_refs(refs);
            }
        }
    }
    let base = text.rsplit("::").next().unwrap_or(text).trim();
    match base {
        "String" | "str" | "char" | "Uuid" | "Url" | "PathBuf" | "Path" | "IpAddr" | "Ipv4Addr"
        | "Ipv6Addr" | "DateTime" | "NaiveDate" | "NaiveDateTime" | "NaiveTime" => {
            TypeInfo::new(SchemaType::String)
        }
        // serde serializes `std::time::Duration` as `{ "secs": u64, "nanos": u32 }`.
        "Duration" => TypeInfo::new(SchemaType::Object),
        "bool" => TypeInfo::new(SchemaType::Boolean),
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128"
        | "isize" => TypeInfo::new(SchemaType::Integer),
        "f32" | "f64" => TypeInfo::new(SchemaType::Number),
        "Value" | "Object" | "Null" => TypeInfo::new(SchemaType::Object),
        _ => TypeInfo::new(SchemaType::Object).named(base),
    }
}

/// Split `Base<...>` into the base spelling and the outer argument list.
pub(super) fn split_generic(text: &str) -> Option<(&str, &str)> {
    let open = text.find('<')?;
    if !text.ends_with('>') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'<' => depth += 1,
            b'>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (index == bytes.len() - 1)
                        .then(|| (&text[..open], &text[open + 1..index]));
                }
            }
            _ => {}
        }
    }
    None
}

fn first_arg(args: &str) -> &str {
    split_top_level(args, ',')
        .first()
        .copied()
        .unwrap_or(args)
        .trim()
}

/// Split on `separator` at bracket depth zero.
pub(super) fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            byte if byte == separator as u8 && depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(text[start..].trim());
    parts
}

/// Find the end (comma or `limit`) of a field/type expression.
pub(super) fn find_field_end(source: &str, start: usize, limit: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = start;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    while i < limit {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= limit {
            break;
        }
        match bytes[i] {
            b'<' => angle += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b',' if angle == 0 && paren == 0 && bracket == 0 && brace == 0 => return i,
            _ => {}
        }
        i = advance_char(source, i);
    }
    limit
}

/// Position of the first non-attribute, non-visibility token of a field.
pub(super) fn field_type_start(source: &str, start: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = skip_trivia_until(source, start, end);
    loop {
        if i >= end {
            return end;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                i = skip_trivia_until(source, block.end, end);
                continue;
            }
            return i;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i);
            if &source[i..ident_end] == "pub" {
                let after = skip_trivia_until(source, ident_end, end);
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                {
                    i = skip_trivia_until(source, close + 1, end);
                    continue;
                }
                i = skip_trivia_until(source, ident_end, end);
                continue;
            }
        }
        return i;
    }
}

/// Build a property from a field declaration.
fn build_property(
    rust_name: &str,
    ty: TypeInfo,
    serde: &SerdeAttrs,
    rename_all: Option<RenameRule>,
    default_all: bool,
    citation: Citation,
) -> PropertyInfo {
    let name = serde.rename.clone().unwrap_or_else(|| match rename_all {
        Some(rule) => rule.apply_to_field(rust_name),
        None => rust_name.to_owned(),
    });
    let required = !serde.default
        && !default_all
        && !ty.optional
        && serde.skip_serializing_if.is_none()
        && !serde.skip_serializing
        && !serde.skip_deserializing;
    // `Option<T>` allows null on the wire unless a skip would omit it
    // instead (one shared schema serves both directions, so a skip in either
    // direction is enough to make "null" not guaranteed).
    let nullable = ty.optional
        && serde.skip_serializing_if.is_none()
        && !serde.skip_serializing
        && !serde.skip_deserializing;
    PropertyInfo::direct(rust_name.to_owned(), name, &ty, required, citation)
        .with_nullable(nullable)
}

/// Parse named fields inside `open..close` (`{ ... }`).
pub(super) fn parse_named_fields(
    source: &str,
    lines: &LineMap,
    rel: &str,
    open: usize,
    close: usize,
    rename_all: Option<RenameRule>,
    default_all: bool,
) -> Vec<PropertyInfo> {
    let bytes = source.as_bytes();
    let mut properties = Vec::new();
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
        if is_ident_start(bytes[i]) {
            let (ident_end, logical_name) = scan_logical_ident(source, i);
            if logical_name == "pub" {
                let after = skip_trivia_until(source, ident_end, close);
                if bytes.get(after) == Some(&b'(')
                    && let Some(group) = find_matching_delim(source, after, b'(', b')')
                {
                    i = group + 1;
                } else {
                    i = ident_end;
                }
                continue;
            }
            let rust_name = logical_name;
            let name_start = i;
            let after = skip_trivia_until(source, ident_end, close);
            if bytes.get(after) != Some(&b':') {
                attrs.clear();
                attr_start = None;
                i = ident_end;
                continue;
            }
            let field_end = find_field_end(source, after + 1, close);
            let type_text = &source[after + 1..field_end];
            let start = attr_start.unwrap_or(name_start);
            let citation_end = if field_end < close {
                field_end
            } else {
                close.saturating_sub(1)
            };
            let serde = collect_serde_attrs(source, &attrs);
            if !serde.skip {
                let ty = parse_type(type_text);
                let citation = property_citation(lines, rel, start, citation_end, name_start);
                if serde.flatten {
                    properties.push(PropertyInfo::flatten(rust_name, &ty, citation));
                } else {
                    properties.push(build_property(
                        &rust_name,
                        ty,
                        &serde,
                        rename_all,
                        default_all,
                        citation,
                    ));
                }
            }
            attrs.clear();
            attr_start = None;
            i = if field_end < close {
                field_end + 1
            } else {
                close
            };
            continue;
        }
        if !bytes[i].is_ascii_whitespace() {
            attrs.clear();
            attr_start = None;
        }
        i = advance_char(source, i);
    }
    properties
}

/// Result of scanning a tuple struct/newtype body.
pub(super) struct TupleScan {
    pub(super) properties: Vec<PropertyInfo>,
    pub(super) types: Vec<TypeInfo>,
}

/// Parse tuple-struct fields inside `open..close` (`( ... )`).
pub(super) fn parse_tuple_fields(
    source: &str,
    lines: &LineMap,
    rel: &str,
    open: usize,
    close: usize,
) -> TupleScan {
    let bytes = source.as_bytes();
    let mut properties = Vec::new();
    let mut types = Vec::new();
    let mut index = 0usize;
    let mut segment_start = open + 1;
    let mut i = open + 1;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    while i <= close {
        let at_end = i >= close;
        let is_separator =
            !at_end && bytes[i] == b',' && angle == 0 && paren == 0 && bracket == 0 && brace == 0;
        if at_end || is_separator {
            let type_start = field_type_start(source, segment_start, i);
            if type_start < i {
                let ty = parse_type(&source[type_start..i]);
                let citation = property_citation(
                    lines,
                    rel,
                    type_start,
                    i.saturating_sub(1).max(type_start),
                    type_start,
                );
                properties.push(build_property(
                    &index.to_string(),
                    ty.clone(),
                    &SerdeAttrs::default(),
                    None,
                    false,
                    citation,
                ));
                types.push(ty);
                index += 1;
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
    TupleScan { properties, types }
}
