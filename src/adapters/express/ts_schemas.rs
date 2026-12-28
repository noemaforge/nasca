//! TypeScript interface and type-alias schema discovery.

use super::*;

// ---------------------------------------------------------------------------
// Phase 1.5 TypeScript schema discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TsTypeInfo {
    pub(super) schema_type: SchemaType,
    pub(super) optional: bool,
    /// Whether a `null` member appears in the type (distinct from
    /// `undefined`, which is only optional).
    pub(super) nullable: bool,
    pub(super) item_type: Option<SchemaType>,
    pub(super) type_name: Option<String>,
    pub(super) type_refs: Vec<String>,
}

/// Named TypeScript type aliases resolved to their underlying shape
/// (`type OrderStatus = "placed" | "cancelled"` -> string).
pub(super) type TsAliases = HashMap<String, TsTypeInfo>;

impl TsTypeInfo {
    pub(super) fn new(schema_type: SchemaType) -> Self {
        Self {
            schema_type,
            optional: false,
            nullable: false,
            item_type: None,
            type_name: None,
            type_refs: Vec::new(),
        }
    }

    pub(super) fn with_refs(mut self, refs: impl IntoIterator<Item = String>) -> Self {
        for name in refs {
            if !self.type_refs.contains(&name) {
                self.type_refs.push(name);
            }
        }
        self
    }

    pub(super) fn named(name: impl Into<String>) -> Self {
        let name = name.into();
        let mut info = Self::new(SchemaType::Object);
        info.type_name = Some(name.clone());
        info.type_refs.push(name);
        info
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TsPropertyInfo {
    pub(super) name: String,
    pub(super) schema_type: SchemaType,
    pub(super) required: bool,
    pub(super) nullable: bool,
    pub(super) citation: Citation,
    pub(super) item_type: Option<SchemaType>,
    pub(super) type_name: Option<String>,
    pub(super) type_refs: Vec<String>,
    /// File that declared this property, which resolves class names in its
    /// type (not necessarily the file of the derived schema when inherited
    /// from a cross-file base interface).
    pub(super) declaring_file: usize,
}

impl TsPropertyInfo {
    pub(super) fn to_metadata(&self) -> AdapterProperty {
        AdapterProperty {
            rust_name: self.name.clone(),
            wire_name: self.name.clone(),
            schema_type: self.schema_type,
            required: self.required,
            nullable: Some(self.nullable),
            item_type: self.item_type,
            type_name: self.type_name.clone(),
            type_refs: self.type_refs.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TsSchemaDraft {
    pub(super) name: String,
    pub(super) bases: Vec<String>,
    pub(super) citation: Citation,
    pub(super) properties: Vec<TsPropertyInfo>,
}

pub(super) fn scan_ts_schemas(
    lex: &Lexed,
    lines: &LineMap,
    rel: &str,
    aliases: &TsAliases,
    file_index: usize,
) -> Vec<TsSchemaDraft> {
    let bytes = lex.masked.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &lex.masked[start..i];
        if word != "interface" && word != "type" {
            continue;
        }
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        let parsed = if word == "interface" {
            parse_interface_decl(lex, lines, rel, start, i, aliases, file_index)
        } else {
            parse_type_alias_decl(lex, lines, rel, start, i, aliases, file_index)
        };
        if let Some((draft, decl_end)) = parsed {
            out.push(draft);
            i = decl_end.max(i);
        }
    }
    out
}

pub(super) fn parse_interface_decl(
    lex: &Lexed,
    lines: &LineMap,
    rel: &str,
    start: usize,
    keyword_end: usize,
    aliases: &TsAliases,
    file_index: usize,
) -> Option<(TsSchemaDraft, usize)> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let name_start = skip_ws(masked, keyword_end);
    if name_start >= bytes.len() || !is_js_ident_start(bytes[name_start]) {
        return None;
    }
    let mut name_end = name_start + 1;
    while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
        name_end += 1;
    }
    let name = masked[name_start..name_end].to_owned();
    let mut pos = skip_ws(masked, name_end);
    if bytes.get(pos) == Some(&b'<') {
        let close = find_matching_ts_angle_masked(masked, pos)?;
        pos = skip_ws(masked, close + 1);
    }
    let mut bases = Vec::new();
    if starts_with_keyword(masked, pos, "extends") {
        let ext_start = skip_ws(masked, pos + "extends".len());
        let mut depth = 0usize;
        let mut open = ext_start;
        while open < bytes.len() {
            if bytes[open] == b'>' && open > 0 && bytes[open - 1] == b'=' {
                open += 1;
                continue;
            }
            match bytes[open] {
                b'<' => depth += 1,
                b'>' => depth = depth.saturating_sub(1),
                b'{' if depth == 0 => break,
                _ => {}
            }
            open += 1;
        }
        if open >= bytes.len() || bytes[open] != b'{' {
            return None;
        }
        let ext_text = trim_whitespace_slice(&lex.no_comments, ext_start, open);
        for part in split_top_level_ts(ext_text, b',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some(base) = base_type_name(part) {
                bases.push(base);
            }
        }
        pos = open;
    }
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    let close = find_matching_masked(masked, pos, b'{', b'}')?;
    let properties = parse_ts_members(lex, lines, rel, pos + 1, close, aliases, file_index);
    let citation = lines.citation(rel, lines.line_index(start), lines.line_index(close));
    Some((
        TsSchemaDraft {
            name,
            bases,
            citation,
            properties,
        },
        close + 1,
    ))
}

pub(super) fn parse_type_alias_decl(
    lex: &Lexed,
    lines: &LineMap,
    rel: &str,
    start: usize,
    keyword_end: usize,
    aliases: &TsAliases,
    file_index: usize,
) -> Option<(TsSchemaDraft, usize)> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let name_start = skip_ws(masked, keyword_end);
    if name_start >= bytes.len() || !is_js_ident_start(bytes[name_start]) {
        return None;
    }
    let mut name_end = name_start + 1;
    while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
        name_end += 1;
    }
    let name = masked[name_start..name_end].to_owned();
    let mut pos = skip_ws(masked, name_end);
    if bytes.get(pos) == Some(&b'<') {
        let close = find_matching_ts_angle_masked(masked, pos)?;
        pos = skip_ws(masked, close + 1);
    }
    if bytes.get(pos) != Some(&b'=') {
        return None;
    }
    pos = skip_ws(masked, pos + 1);
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    let close = find_matching_masked(masked, pos, b'{', b'}')?;
    let mut after = close + 1;
    while after < bytes.len() && matches!(bytes[after], b' ' | b'\t' | b'\r') {
        after += 1;
    }
    match bytes.get(after).copied() {
        Some(b';') => after += 1,
        Some(b'\n') | None => {}
        Some(b'|' | b'&') => {
            // `type X = { ... } | null` / intersections are not interpreted.
            return None;
        }
        Some(_) => return None,
    }
    let properties = parse_ts_members(lex, lines, rel, pos + 1, close, aliases, file_index);
    let citation = lines.citation(rel, lines.line_index(start), lines.line_index(close));
    Some((
        TsSchemaDraft {
            name,
            bases: Vec::new(),
            citation,
            properties,
        },
        after,
    ))
}

pub(super) fn starts_with_keyword(text: &str, idx: usize, keyword: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(slice) = text.get(idx..idx + keyword.len()) else {
        return false;
    };
    if slice != keyword {
        return false;
    }
    let end = idx + keyword.len();
    let left_ok = idx == 0 || !is_js_ident_byte(bytes[idx - 1]);
    let right_ok = end >= bytes.len() || !is_js_ident_byte(bytes[end]);
    left_ok && right_ok
}

pub(super) fn base_type_name(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let before_generic = trimmed.split('<').next().unwrap_or(trimmed);
    let last = before_generic
        .rsplit('.')
        .next()
        .unwrap_or(before_generic)
        .trim();
    is_simple_js_ident(last).then(|| last.to_owned())
}

pub(super) fn parse_ts_members(
    lex: &Lexed,
    lines: &LineMap,
    rel: &str,
    body_start: usize,
    body_end: usize,
    aliases: &TsAliases,
    file_index: usize,
) -> Vec<TsPropertyInfo> {
    let text = &lex.no_comments;
    let bytes = text.as_bytes();
    let mut props = Vec::new();
    let mut i = body_start;
    while i < body_end {
        while i < body_end
            && (bytes[i].is_ascii_whitespace() || bytes[i] == b';' || bytes[i] == b',')
        {
            i += 1;
        }
        if i >= body_end {
            break;
        }
        let member_start = i;
        let mut j = i;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        let mut brace = 0i32;
        let mut angle = 0i32;
        let mut seen_colon = false;
        while j < body_end {
            if let Some(after) = skip_local_quoted(text, j) {
                j = after;
                continue;
            }
            let byte = bytes[j];
            if byte == b'\n' || byte == b'\r' {
                if paren == 0 && bracket == 0 && brace == 0 && angle == 0 && seen_colon {
                    let before = trim_whitespace_slice(text, member_start, j);
                    let mut next = j;
                    while next < body_end && bytes[next].is_ascii_whitespace() {
                        next += 1;
                    }
                    let next_char = bytes.get(next).copied();
                    let continues = before.ends_with(':')
                        || before.ends_with('|')
                        || before.ends_with('&')
                        || before.ends_with('<')
                        || before.ends_with('(')
                        || before.ends_with('[')
                        || before.ends_with('{')
                        || before.ends_with(',')
                        || before.ends_with("=>")
                        || matches!(
                            next_char,
                            Some(b'|' | b'&' | b')' | b']' | b'}' | b';' | b',')
                        );
                    if !continues {
                        break;
                    }
                }
                j += 1;
                continue;
            }
            if byte == b'>' && j > 0 && bytes[j - 1] == b'=' {
                j += 1;
                continue;
            }
            match byte {
                b'(' => paren += 1,
                b')' => paren -= 1,
                b'[' => bracket += 1,
                b']' => bracket -= 1,
                b'{' => brace += 1,
                b'}' => {
                    if brace == 0 {
                        break;
                    }
                    brace -= 1;
                }
                b'<' => angle += 1,
                b'>' if angle > 0 => angle -= 1,
                b';' | b',' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                    break;
                }
                b':' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                    seen_colon = true;
                }
                _ => {}
            }
            if paren < 0 || bracket < 0 {
                break;
            }
            j += 1;
        }
        let member_end = j;
        if let Some(prop) = parse_ts_member(
            lex,
            lines,
            rel,
            member_start,
            member_end,
            aliases,
            file_index,
        ) {
            props.push(prop);
        }
        if j <= i {
            i += 1;
        } else if j < body_end && (bytes[j] == b';' || bytes[j] == b',') {
            i = j + 1;
        } else {
            i = j;
        }
    }
    props
}

pub(super) fn skip_local_quoted(text: &str, idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let quote = *bytes.get(idx)?;
    if quote != b'\'' && quote != b'"' && quote != b'`' {
        return None;
    }
    let mut j = idx + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'\n' if quote != b'`' => return None,
            byte if byte == quote => return Some(j + 1),
            _ => j += 1,
        }
    }
    Some(bytes.len())
}

pub(super) fn parse_ts_member(
    lex: &Lexed,
    lines: &LineMap,
    rel: &str,
    start: usize,
    end: usize,
    aliases: &TsAliases,
    file_index: usize,
) -> Option<TsPropertyInfo> {
    let text = &lex.no_comments;
    let (start, end) = trim_range(text, start, end);
    if start >= end {
        return None;
    }
    let slice = &text[start..end];
    let bytes = slice.as_bytes();
    let mut k = 0usize;
    if starts_with_keyword(slice, 0, "readonly") {
        let after = skip_ws(slice, "readonly".len());
        if after < bytes.len()
            && (is_js_ident_start(bytes[after]) || matches!(bytes[after], b'"' | b'\''))
        {
            k = after;
        }
    }
    let name;
    if matches!(bytes.get(k), Some(b'"' | b'\'')) {
        let quote = bytes[k];
        let name_start = k + 1;
        let close = closing_local_quote(slice, name_start, quote)?;
        name = slice[name_start..close].to_owned();
        k = close + 1;
    } else if bytes.get(k).is_some_and(|byte| is_js_ident_start(*byte)) {
        let name_start = k;
        k += 1;
        while k < bytes.len() && is_js_ident_byte(bytes[k]) {
            k += 1;
        }
        name = slice[name_start..k].to_owned();
    } else {
        return None;
    }
    k = skip_ws(slice, k);
    let mut field_optional = false;
    if bytes.get(k) == Some(&b'?') {
        field_optional = true;
        k = skip_ws(slice, k + 1);
    }
    if bytes.get(k) != Some(&b':') {
        return None;
    }
    k = skip_ws(slice, k + 1);
    if k >= slice.len() {
        return None;
    }
    let type_start = start + k;
    let ty = parse_ts_type(&text[type_start..end], aliases);
    let required = !field_optional && !ty.optional;
    let citation = lines.citation(rel, lines.line_index(start), lines.line_index(end - 1));
    Some(TsPropertyInfo {
        name,
        schema_type: ty.schema_type,
        required,
        nullable: ty.nullable,
        citation,
        item_type: ty.item_type,
        type_name: ty.type_name,
        type_refs: ty.type_refs,
        declaring_file: file_index,
    })
}

pub(super) fn closing_local_quote(text: &str, start: usize, quote: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = start;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'\n' => return None,
            byte if byte == quote => return Some(j),
            _ => j += 1,
        }
    }
    None
}
