//! Handler schema-seed analysis, Go struct/JSON-tag scanning, and schema resolution.

use super::*;

pub(super) fn func_citation(file: &ParsedFile, func: &FuncDecl) -> Citation {
    let start = file.line_of(func.start);
    let mut end = file.line_of(func.signature_end);
    if end < start {
        end = start;
    }
    if end - start > MAX_SPAN_LINE_DIFF as usize {
        end = start;
    }
    file.citation(start, end)
}

/// Named Go type at the start of a type expression (`*CreateUser`,
/// `[]Item`, `pkg.Model`).
pub(super) fn leading_type_name(text: &str) -> Option<String> {
    let mut rest = text.trim();
    while let Some(stripped) = rest.strip_prefix(['*', '&', ']', '[']) {
        rest = stripped.trim_start();
    }
    if let Some(inner) = rest.strip_prefix("[]") {
        return leading_type_name(inner);
    }
    if let Some(inner) = rest.strip_prefix("map[") {
        let close = inner.find(']')?;
        return leading_type_name(&inner[close + 1..]);
    }
    let (name, _) = ident_at(rest, 0)?;
    if matches!(
        name,
        "string" | "bool" | "int" | "float64" | "float32" | "byte" | "rune" | "any"
    ) {
        return None;
    }
    let after = skip_ws(rest, name.len());
    if rest.as_bytes().get(after) == Some(&b'.')
        && let Some((second, _)) = ident_at(rest, skip_ws(rest, after + 1))
    {
        return Some(format!("{name}.{second}"));
    }
    Some(name.to_owned())
}

/// Schema names are unqualified (`Input`), so a qualified Go type spelling
/// (`models.Input`) is reduced to its last segment when seeding schemas.
fn unqualified_seed_name(name: &str) -> String {
    name.rsplit('.').next().unwrap_or(name).to_owned()
}

/// Collect `name -> type` for locals and parameters visible in a handler body.
fn collect_local_types(func: &FuncDecl, body: &str) -> HashMap<String, String> {
    let mut locals = HashMap::new();
    for param in &func.params {
        if param.name.is_empty() {
            continue;
        }
        if let Some(name) = leading_type_name(&param.type_text) {
            locals.insert(param.name.clone(), unqualified_seed_name(&name));
        }
    }
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_go_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let Some((name, end)) = ident_at(body, i) else {
            i += 1;
            continue;
        };
        let after = skip_ws(body, end);
        if body[after..].starts_with(":=")
            || (bytes.get(after) == Some(&b'=') && bytes.get(after + 1) != Some(&b'='))
        {
            let init = skip_ws(
                body,
                after
                    + if body[after..].starts_with(":=") {
                        2
                    } else {
                        1
                    },
            );
            if let Some(type_name) = leading_composite_type(body, init) {
                locals.insert(name.to_owned(), unqualified_seed_name(&type_name));
            }
            i = init.max(end);
            continue;
        }
        if name == "var" {
            let var_start = skip_ws(body, end);
            if let Some((var_name, var_end)) = ident_at(body, var_start) {
                let type_start = skip_ws(body, var_end);
                let type_end = expression_end(body, type_start);
                if let Some(type_name) = leading_type_name(&body[type_start..type_end]) {
                    locals.insert(var_name.to_owned(), unqualified_seed_name(&type_name));
                }
                i = type_end;
                continue;
            }
        }
        i = end;
    }
    locals
}

/// Type name of a composite literal or allocation at `idx`:
/// `Type{...}`, `&Type{...}`, `new(Type)`, `Type(...)`.
pub(super) fn leading_composite_type(text: &str, idx: usize) -> Option<String> {
    let rest = text[idx.min(text.len())..].trim_start();
    let rest = rest
        .strip_prefix('&')
        .map_or(rest, |rest| rest.trim_start());
    if let Some(inner) = rest.strip_prefix("new(") {
        return leading_type_name(inner);
    }
    let (name, end) = ident_at(rest, 0)?;
    let mut cursor = end;
    let mut name = name.to_owned();
    while rest.as_bytes().get(cursor) == Some(&b'.') {
        let (segment, segment_end) = ident_at(rest, skip_ws(rest, cursor + 1))?;
        name.push('.');
        name.push_str(segment);
        cursor = segment_end;
    }
    let next = skip_ws(rest, cursor);
    let last = name.rsplit('.').next().unwrap_or(&name);
    let type_like = last.chars().next().is_some_and(char::is_uppercase) && !last.starts_with("New");
    match rest.as_bytes().get(next) {
        Some(b'{') => Some(name),
        Some(b'(') if type_like => Some(name),
        _ => None,
    }
}

pub(super) fn analyze_seeds(
    file: &ParsedFile,
    func: Option<&FuncDecl>,
    body: Option<(usize, usize)>,
    schema_spans: &BTreeMap<String, Citation>,
) -> (Vec<String>, bool, BTreeMap<String, Citation>) {
    let Some((body_open, body_close)) = body else {
        return (Vec::new(), true, BTreeMap::new());
    };
    let masked = file.masked();
    let body = &masked[body_open..body_close.min(masked.len())];
    let locals = func.map_or_else(HashMap::new, |func| collect_local_types(func, body));
    let mut seeds: BTreeSet<String> = BTreeSet::new();
    let mut unknown = false;
    let mut i = 0usize;
    while i < body.len() {
        if !is_go_ident_start(body.as_bytes()[i]) {
            i += 1;
            continue;
        }
        let Some((name, end)) = ident_at(body, i) else {
            i += 1;
            continue;
        };
        let open = skip_ws(body, end);
        if body.as_bytes().get(open) == Some(&b'(')
            && matches!(
                name,
                "Decode"
                    | "Unmarshal"
                    | "BindJSON"
                    | "ShouldBindJSON"
                    | "Bind"
                    | "Encode"
                    | "Render"
                    | "JSON"
                    | "Respond"
                    | "RenderList"
            )
        {
            let Some(close) = matching_delim(body, open, b'(', b')') else {
                i = open;
                continue;
            };
            let ranges = split_top_level(body, open + 1, close);
            let is_response = matches!(
                name,
                "Encode" | "Render" | "JSON" | "Respond" | "RenderList"
            );
            let considered: Vec<(usize, usize)> = if is_response || ranges.len() > 1 {
                ranges.last().copied().into_iter().collect()
            } else {
                ranges
            };
            for (arg_start, arg_end) in considered {
                let (arg_start, arg_end) = trim_range(body, arg_start, arg_end);
                let arg = body[arg_start..arg_end].trim();
                if arg.is_empty() {
                    continue;
                }
                let target = arg
                    .strip_prefix('&')
                    .map_or(arg, |stripped| stripped.trim_start());
                let target_name = target
                    .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                    .next()
                    .unwrap_or("");
                if let Some(type_name) = leading_composite_type(body, arg_start) {
                    seeds.insert(unqualified_seed_name(&type_name));
                } else if let Some(type_name) = locals.get(target_name) {
                    seeds.insert(type_name.clone());
                } else if !target_name.is_empty()
                    && !matches!(target_name, "nil" | "true" | "false")
                    && matches!(
                        name,
                        "Encode" | "Bind" | "Decode" | "Unmarshal" | "BindJSON" | "ShouldBindJSON"
                    )
                {
                    unknown = true;
                }
            }
            i = close + 1;
            continue;
        }
        i = end;
    }
    let nearby: BTreeMap<String, Citation> = seeds
        .iter()
        .filter_map(|seed| {
            schema_spans
                .get(seed)
                .map(|citation| (seed.clone(), citation.clone()))
        })
        .collect();
    (seeds.into_iter().collect(), unknown, nearby)
}

// ---------------------------------------------------------------------------
// Struct schemas
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct RawField {
    pub(super) names: Vec<(String, usize)>,
    pub(super) type_text: String,
    tag: Option<String>,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone)]
pub(super) struct StructDecl {
    pub(super) file: usize,
    pub(super) name: String,
    pub(super) start: usize,
    brace_open: usize,
    pub(super) fields: Vec<RawField>,
}

pub(super) fn scan_structs(
    file_index: usize,
    file: &ParsedFile,
) -> (Vec<StructDecl>, BTreeMap<String, String>, BTreeSet<String>) {
    let masked = file.masked();
    let bytes = masked.as_bytes();
    let mut structs = Vec::new();
    let mut aliases = BTreeMap::new();
    let mut true_aliases = BTreeSet::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i..].starts_with(b"type") || !word_boundary(masked, i, "type") {
            i += 1;
            continue;
        }
        let after = skip_ws(masked, i + "type".len());
        if bytes.get(after) == Some(&b'(') {
            // Grouped declaration: `type ( A = ... \n B struct { ... } )`.
            let Some(group_close) = matching_delim(masked, after, b'(', b')') else {
                i = after + 1;
                continue;
            };
            let mut cursor = skip_ws(masked, after + 1);
            while cursor < group_close {
                cursor = skip_ws(masked, cursor);
                if cursor >= group_close {
                    break;
                }
                if ident_at(masked, cursor).is_none() {
                    cursor += 1;
                    continue;
                }
                let next = scan_type_spec(
                    file,
                    file_index,
                    cursor,
                    cursor,
                    group_close,
                    &mut structs,
                    &mut aliases,
                    &mut true_aliases,
                );
                cursor = next.max(cursor + 1);
            }
            i = group_close + 1;
            continue;
        }
        if ident_at(masked, after).is_none() {
            i += "type".len();
            continue;
        }
        i = scan_type_spec(
            file,
            file_index,
            after,
            i,
            masked.len(),
            &mut structs,
            &mut aliases,
            &mut true_aliases,
        )
        .max(after + 1);
    }
    (structs, aliases, true_aliases)
}

/// Parse one `type` specification starting at `spec_start` (the declared name)
/// and bounded by `limit` (the end of the grouped declaration or the file).
/// Returns the offset just past the specification.
#[allow(clippy::too_many_arguments)]
fn scan_type_spec(
    file: &ParsedFile,
    file_index: usize,
    spec_start: usize,
    struct_start: usize,
    limit: usize,
    structs: &mut Vec<StructDecl>,
    aliases: &mut BTreeMap<String, String>,
    true_aliases: &mut BTreeSet<String>,
) -> usize {
    let masked = file.masked();
    let bytes = masked.as_bytes();
    let Some((name, name_end)) = ident_at(masked, spec_start) else {
        return spec_start + 1;
    };
    let mut cursor = skip_ws(masked, name_end);
    if bytes.get(cursor) == Some(&b'[')
        && let Some(close) = matching_delim(masked, cursor, b'[', b']')
    {
        cursor = skip_ws(masked, close + 1);
    }
    let mut is_alias = false;
    if bytes.get(cursor) == Some(&b'=') {
        is_alias = true;
        cursor = skip_ws(masked, cursor + 1);
    }
    if masked[cursor..].starts_with("struct") && word_boundary(masked, cursor, "struct") {
        let brace = skip_ws(masked, cursor + "struct".len());
        if bytes.get(brace) == Some(&b'{')
            && let Some(close) = matching_delim(masked, brace, b'{', b'}')
        {
            let fields = parse_struct_fields(file, brace + 1, close);
            structs.push(StructDecl {
                file: file_index,
                name: name.to_owned(),
                start: struct_start,
                brace_open: brace,
                fields,
            });
            return close + 1;
        }
    }
    let end = expression_end(masked, cursor).min(limit);
    let type_text = masked[cursor..end].trim();
    if !type_text.is_empty() {
        aliases
            .entry(name.to_owned())
            .or_insert_with(|| type_text.to_owned());
        if is_alias {
            true_aliases.insert(name.to_owned());
        }
    }
    end.max(name_end)
}

fn parse_struct_fields(file: &ParsedFile, open: usize, close: usize) -> Vec<RawField> {
    let masked = file.masked();
    let bytes = masked.as_bytes();
    let mut fields = Vec::new();
    let mut depth = 0usize;
    let mut field_start: Option<usize> = None;
    let mut i = open;
    while i <= close && i < bytes.len() {
        let byte = bytes[i];
        match byte {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => {
                if i == close {
                    break;
                }
                depth = depth.saturating_sub(1);
            }
            b'\n' | b';' if depth == 0 => {
                if let Some(start) = field_start.take()
                    && let Some(field) = parse_raw_field(file, start, i)
                {
                    fields.push(field);
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth == 0
            && !byte.is_ascii_whitespace()
            && field_start.is_none()
            && !bytes[i..].starts_with(b"//")
        {
            field_start = Some(i);
        }
        i += 1;
    }
    if let Some(start) = field_start
        && let Some(field) = parse_raw_field(file, start, close)
    {
        fields.push(field);
    }
    fields
}

fn parse_raw_field(file: &ParsedFile, start: usize, end: usize) -> Option<RawField> {
    let masked = file.masked();
    let raw_end = end;
    let (start, end) = trim_range(masked, start, end);
    if start >= end {
        return None;
    }
    let text = &masked[start..end];
    if text.is_empty() {
        return None;
    }
    // The field's own tag is a backtick string at brace depth zero relative
    // to the field start: a nested anonymous struct type
    // (`Usage *struct{...} `json:"usage"``) carries its inner fields' tags
    // inside `{...}`, and those must not leak onto the outer field even when
    // the outer field itself is untagged (issue #151).
    let tag = {
        let bytes = masked.as_bytes();
        let mut depth = 0usize;
        let mut tag = None;
        let mut i = start;
        while i < raw_end.min(bytes.len()) {
            if let Some(span) = file
                .lex
                .strings
                .iter()
                .find(|span| span.quote == b'`' && span.start == i && span.start < raw_end)
            {
                if depth == 0 {
                    tag = Some(span.content(&file.source).to_owned());
                }
                i = span.end.max(i + 1);
                continue;
            }
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
        tag
    };
    let bytes = text.as_bytes();
    let mut names = Vec::new();
    let first = ident_at(text, 0);
    let starts_type = matches!(bytes[0], b'*' | b'[' | b'(' | b'&')
        || first.is_none()
        || first.is_some_and(|(word, _)| {
            matches!(
                word,
                "map" | "chan" | "func" | "interface" | "struct" | "any" | "error"
            )
        })
        || first.is_some_and(|(_, word_end)| {
            matches!(text.as_bytes().get(word_end), Some(b'.' | b'[' | b'<'))
        });
    let type_text = if starts_type {
        text.to_owned()
    } else {
        let mut cursor = 0usize;
        loop {
            let (name, name_end) = ident_at(text, cursor)?;
            names.push((name.to_owned(), start + cursor));
            let mut after = skip_ws(text, name_end);
            if text.as_bytes().get(after) == Some(&b',') {
                cursor = skip_ws(text, after + 1);
                after = cursor;
                continue;
            }
            cursor = after;
            break;
        }
        if cursor >= text.len() {
            // A lone identifier is an embedded type, not a field name.
            return Some(RawField {
                names: Vec::new(),
                type_text: names
                    .first()
                    .map_or_else(String::new, |(name, _)| name.clone()),
                tag,
                start,
                end,
            });
        }
        masked[start + cursor..end].trim().to_owned()
    };
    Some(RawField {
        names,
        type_text,
        tag,
        start,
        end,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct JsonTag {
    name: Option<String>,
    omitempty: bool,
    skip: bool,
    as_string: bool,
}

fn parse_json_tag(tag: &str) -> Option<JsonTag> {
    let start = tag.find("json:\"")? + "json:\"".len();
    let rest = &tag[start..];
    let mut end = 0usize;
    let bytes = rest.as_bytes();
    while end < bytes.len() {
        if bytes[end] == b'\\' {
            end += 2;
            continue;
        }
        if bytes[end] == b'"' {
            break;
        }
        end += 1;
    }
    let value = &rest[..end.min(rest.len())];
    let mut parts = value.split(',');
    let name = parts.next().unwrap_or("");
    let options: Vec<&str> = parts.collect();
    Some(JsonTag {
        name: (!name.is_empty()).then(|| name.to_owned()),
        omitempty: options.contains(&"omitempty"),
        skip: name == "-",
        as_string: options.contains(&"string"),
    })
}

/// One mapped Go type.
#[derive(Debug, Clone)]
struct GoTypeInfo {
    schema_type: SchemaType,
    item_type: Option<SchemaType>,
    type_name: Option<String>,
    type_refs: Vec<String>,
    pointer: bool,
}

impl Default for GoTypeInfo {
    fn default() -> Self {
        Self {
            schema_type: SchemaType::Object,
            item_type: None,
            type_name: None,
            type_refs: Vec::new(),
            pointer: false,
        }
    }
}

impl GoTypeInfo {
    pub(super) fn new(schema_type: SchemaType) -> Self {
        Self {
            schema_type,
            ..Self::default()
        }
    }
}

fn map_go_type(
    text: &str,
    aliases: &BTreeMap<String, String>,
    schema_names: &HashSet<String>,
    depth: usize,
) -> GoTypeInfo {
    if depth > 8 {
        return GoTypeInfo::new(SchemaType::Object);
    }
    let text = text.trim();
    if text.is_empty() {
        return GoTypeInfo::new(SchemaType::Object);
    }
    if let Some(rest) = text.strip_prefix('*') {
        let mut info = map_go_type(rest, aliases, schema_names, depth + 1);
        info.pointer = true;
        return info;
    }
    if let Some(rest) = text.strip_prefix("...") {
        return map_go_type(rest, aliases, schema_names, depth + 1);
    }
    if text == "[]byte" {
        return GoTypeInfo::new(SchemaType::String);
    }
    if text.starts_with("[]") || (text.starts_with('[') && text.contains(']')) {
        let inner = text.find(']').map_or("", |close| &text[close + 1..]).trim();
        let inner_info = map_go_type(inner, aliases, schema_names, depth + 1);
        let mut info = GoTypeInfo::new(SchemaType::Array);
        info.item_type = Some(inner_info.schema_type);
        info.type_name = inner_info.type_name;
        info.type_refs = inner_info.type_refs;
        return info;
    }
    if let Some(rest) = text.strip_prefix("map[") {
        let close = rest.find(']').unwrap_or(rest.len());
        let value = &rest[close + 1..];
        let value_info = map_go_type(value, aliases, schema_names, depth + 1);
        let mut info = GoTypeInfo::new(SchemaType::Object);
        info.type_refs = value_info.type_refs;
        return info;
    }
    if text.starts_with("interface{") || text == "any" || text == "interface{}" {
        return GoTypeInfo::new(SchemaType::Object);
    }
    if text.starts_with("struct") {
        return GoTypeInfo::new(SchemaType::Object);
    }
    if text.starts_with("func") || text.starts_with("chan") {
        return GoTypeInfo::new(SchemaType::Object);
    }
    let base = text.split('[').next().unwrap_or(text).trim();
    let last = base.rsplit('.').next().unwrap_or(base).trim();
    match last {
        "string" | "error" => return GoTypeInfo::new(SchemaType::String),
        "bool" => return GoTypeInfo::new(SchemaType::Boolean),
        "int" | "int8" | "int16" | "int32" | "int64" | "uint" | "uint8" | "uint16" | "uint32"
        | "uint64" | "uintptr" | "byte" | "rune" => {
            return GoTypeInfo::new(SchemaType::Integer);
        }
        "float32" | "float64" => return GoTypeInfo::new(SchemaType::Number),
        "Time" if base == "time.Time" => return GoTypeInfo::new(SchemaType::String),
        "Duration" if base == "time.Duration" => return GoTypeInfo::new(SchemaType::Integer),
        "UUID" if base.ends_with("uuid.UUID") => return GoTypeInfo::new(SchemaType::String),
        "IP" if base.ends_with("net.IP") => return GoTypeInfo::new(SchemaType::String),
        "RawMessage" if base.ends_with("json.RawMessage") => {
            return GoTypeInfo::new(SchemaType::Object);
        }
        "NullString" => {
            let mut info = GoTypeInfo::new(SchemaType::String);
            info.pointer = true;
            return info;
        }
        "NullInt64" | "NullInt32" => {
            let mut info = GoTypeInfo::new(SchemaType::Integer);
            info.pointer = true;
            return info;
        }
        "NullFloat64" => {
            let mut info = GoTypeInfo::new(SchemaType::Number);
            info.pointer = true;
            return info;
        }
        "NullBool" => {
            let mut info = GoTypeInfo::new(SchemaType::Boolean);
            info.pointer = true;
            return info;
        }
        "NullTime" => {
            let mut info = GoTypeInfo::new(SchemaType::String);
            info.pointer = true;
            return info;
        }
        _ => {}
    }
    if let Some(alias) = aliases.get(last)
        && depth < 8
    {
        return map_go_type(alias, aliases, schema_names, depth + 1);
    }
    let mut info = GoTypeInfo::new(SchemaType::Object);
    if schema_names.contains(last) {
        info.type_name = Some(last.to_owned());
    }
    info.type_refs.push(last.to_owned());
    info
}

pub(super) struct SchemaSet {
    pub(super) schemas: Vec<AdapterSchema>,
    pub(super) spans: BTreeMap<String, Citation>,
}

pub(super) fn build_schema_set(files: &[ParsedFile]) -> SchemaSet {
    let mut all_structs: Vec<StructDecl> = Vec::new();
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    for file in files {
        all_structs.extend(file.structs.iter().cloned());
        for (name, alias) in &file.type_aliases {
            aliases.entry(name.clone()).or_insert_with(|| alias.clone());
        }
    }
    let index: HashMap<String, usize> = {
        let mut map = HashMap::new();
        for (idx, decl) in all_structs.iter().enumerate() {
            map.entry(decl.name.clone()).or_insert(idx);
        }
        map
    };
    let schema_names: HashSet<String> = all_structs.iter().map(|decl| decl.name.clone()).collect();
    let mut resolver = SchemaResolver {
        structs: &all_structs,
        index: &index,
        files,
        aliases: &aliases,
        schema_names: &schema_names,
        memo: HashMap::new(),
        visiting: HashSet::new(),
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut schemas = Vec::new();
    let mut spans = BTreeMap::new();
    for (idx, decl) in all_structs.iter().enumerate() {
        if !seen.insert(decl.name.clone()) {
            continue;
        }
        let file = &files[decl.file];
        let start = file.line_of(decl.start);
        let mut end = file.line_of(decl.brace_open);
        if end - start > MAX_SPAN_LINE_DIFF as usize {
            end = start;
        }
        let citation = file.citation(start, end);
        let (props, prop_spans) = resolver.properties(idx);
        let mut schema = AdapterSchema::new(
            decl.name.clone(),
            SourceKind::DeterministicStatic,
            citation.clone(),
        );
        for (name, property) in props {
            schema = schema.with_property_metadata(name, property);
        }
        for (name, span) in prop_spans {
            schema = schema.with_property_span(name, span);
        }
        spans.insert(decl.name.clone(), citation);
        schemas.push(schema);
    }
    schemas.sort_by(|left, right| left.name.cmp(&right.name));
    SchemaSet { schemas, spans }
}

type StructProperties = (
    BTreeMap<String, AdapterProperty>,
    BTreeMap<String, Citation>,
);

struct SchemaResolver<'a> {
    structs: &'a [StructDecl],
    index: &'a HashMap<String, usize>,
    files: &'a [ParsedFile],
    aliases: &'a BTreeMap<String, String>,
    schema_names: &'a HashSet<String>,
    memo: HashMap<usize, StructProperties>,
    visiting: HashSet<usize>,
}

impl SchemaResolver<'_> {
    fn properties(&mut self, idx: usize) -> StructProperties {
        if let Some(cached) = self.memo.get(&idx) {
            return cached.clone();
        }
        if !self.visiting.insert(idx) {
            return (BTreeMap::new(), BTreeMap::new());
        }
        let decl = &self.structs[idx];
        let file = &self.files[decl.file];
        let mut props: BTreeMap<String, AdapterProperty> = BTreeMap::new();
        let mut spans: BTreeMap<String, Citation> = BTreeMap::new();
        let mut embedded: Vec<String> = Vec::new();
        for field in &decl.fields {
            let tag = field.tag.as_deref().and_then(parse_json_tag);
            if tag.as_ref().is_some_and(|tag| tag.skip) {
                continue;
            }
            let is_embedded = field.names.is_empty();
            if is_embedded && tag.as_ref().and_then(|tag| tag.name.as_ref()).is_none() {
                embedded.push(field.type_text.clone());
                continue;
            }
            let base_names: Vec<String> = if is_embedded {
                vec![leading_type_name(&field.type_text).unwrap_or_else(|| field.type_text.clone())]
            } else {
                field.names.iter().map(|(name, _)| name.clone()).collect()
            };
            let explicit_tag_name = tag.as_ref().and_then(|tag| tag.name.clone());
            let mut info = map_go_type(&field.type_text, self.aliases, self.schema_names, 0);
            if tag.as_ref().is_some_and(|tag| tag.as_string) {
                info.schema_type = SchemaType::String;
            }
            let required = !tag.as_ref().is_some_and(|tag| tag.omitempty) && !info.pointer;
            let nullable = info.pointer;
            let start = file.line_of(field.start);
            let mut end = file.line_of(field.end.saturating_sub(1));
            if end - start > MAX_SPAN_LINE_DIFF as usize {
                end = start;
            }
            // One property per declared name (`Slots, PerMinute int` declares
            // two fields sharing a type). Unexported fields are not serialized
            // by `encoding/json` unless a `json` tag names them explicitly
            // (issue #151).
            for base_name in base_names {
                if !is_embedded
                    && explicit_tag_name.is_none()
                    && !base_name.chars().next().is_some_and(char::is_uppercase)
                {
                    continue;
                }
                let wire_name = explicit_tag_name
                    .clone()
                    .unwrap_or_else(|| base_name.clone());
                let property = AdapterProperty {
                    rust_name: base_name,
                    wire_name: wire_name.clone(),
                    schema_type: info.schema_type,
                    required,
                    nullable: Some(nullable),
                    item_type: info.item_type,
                    type_name: info.type_name.clone(),
                    type_refs: info.type_refs.clone(),
                };
                props.insert(wire_name.clone(), property);
                spans.insert(wire_name, file.citation(start, end));
            }
        }
        for embedded_type in embedded {
            let Some(base) = leading_type_name(&embedded_type) else {
                continue;
            };
            let Some(target) = self.index.get(&base).copied() else {
                continue;
            };
            let (target_props, target_spans) = self.properties(target);
            for (name, property) in target_props {
                props.entry(name).or_insert(property);
            }
            for (name, span) in target_spans {
                spans.entry(name).or_insert(span);
            }
        }
        self.visiting.remove(&idx);
        self.memo.insert(idx, (props.clone(), spans.clone()));
        (props, spans)
    }
}
