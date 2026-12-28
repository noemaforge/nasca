//! Rust attribute and `#[serde(...)]` container/field attribute parsing.

use super::*;

/// One Rust attribute block attached to an item, field, or variant.
#[derive(Debug, Clone)]
pub(super) struct AttrBlock {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) path: String,
    pub(super) body: Option<(usize, usize)>,
    pub(super) inner: bool,
}

/// Last path segment of an attribute path (`serde::derive` -> `derive`).
pub(super) fn attr_path_last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path).trim()
}

/// Parse one `#[...]` / `#![...]` attribute starting at `hash`.
pub(super) fn parse_attr_block(source: &str, hash: usize) -> Option<AttrBlock> {
    let bytes = source.as_bytes();
    if bytes.get(hash) != Some(&b'#') {
        return None;
    }
    let mut pos = hash + 1;
    let mut inner = false;
    if bytes.get(pos) == Some(&b'!') {
        inner = true;
        pos += 1;
    }
    pos = skip_trivia_until(source, pos, bytes.len());
    if bytes.get(pos) != Some(&b'[') {
        return None;
    }
    let close = find_matching_delim(source, pos, b'[', b']')?;
    let mut cursor = skip_trivia_until(source, pos + 1, close);
    let path_start = cursor;
    if cursor >= close || !is_ident_start(bytes[cursor]) {
        return Some(AttrBlock {
            start: hash,
            end: close + 1,
            path: String::new(),
            body: None,
            inner,
        });
    }
    let mut path_end = scan_ident_end(source, cursor);
    loop {
        let separator = skip_trivia_until(source, path_end, close);
        if separator + 1 < close && bytes[separator] == b':' && bytes[separator + 1] == b':' {
            cursor = skip_trivia_until(source, separator + 2, close);
            if cursor < close && is_ident_start(bytes[cursor]) {
                path_end = scan_ident_end(source, cursor);
                continue;
            }
        }
        break;
    }
    let path = source[path_start..path_end].to_owned();
    let after = skip_trivia_until(source, path_end, close);
    let body = if bytes.get(after) == Some(&b'(') {
        find_matching_delim(source, after, b'(', b')').map(|body_close| (after + 1, body_close))
    } else {
        None
    };
    Some(AttrBlock {
        start: hash,
        end: close + 1,
        path,
        body,
        inner,
    })
}

/// Serde container/field options that affect the projected schema.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct SerdeAttrs {
    pub(super) rename: Option<String>,
    pub(super) rename_all: Option<RenameRule>,
    pub(super) rename_all_fields: Option<RenameRule>,
    pub(super) default: bool,
    pub(super) skip: bool,
    pub(super) skip_serializing: bool,
    pub(super) skip_deserializing: bool,
    pub(super) skip_serializing_if: Option<String>,
    pub(super) flatten: bool,
    pub(super) tag: Option<String>,
    pub(super) content: Option<String>,
    pub(super) untagged: bool,
    pub(super) transparent: bool,
    /// The name is not all that decides what is sent or accepted: a conversion,
    /// a function, `other`, or another name in each direction.
    pub(super) opaque: bool,
}

/// `serde(rename_all = "...")` casing rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RenameRule {
    Lower,
    Upper,
    Pascal,
    Camel,
    Snake,
    ScreamingSnake,
    Kebab,
    ScreamingKebab,
}

impl RenameRule {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "lowercase" => Some(Self::Lower),
            "UPPERCASE" => Some(Self::Upper),
            "PascalCase" => Some(Self::Pascal),
            "camelCase" => Some(Self::Camel),
            "snake_case" => Some(Self::Snake),
            "SCREAMING_SNAKE_CASE" => Some(Self::ScreamingSnake),
            "kebab-case" => Some(Self::Kebab),
            "SCREAMING-KEBAB-CASE" => Some(Self::ScreamingKebab),
            _ => None,
        }
    }

    /// serde's `RenameRule::apply_to_field` exactly: field names are assumed
    /// to already be `snake_case`, so `lowercase`/`snake_case` keep the name,
    /// `UPPERCASE`/`SCREAMING_SNAKE_CASE` only uppercase it (underscores stay),
    /// `PascalCase` capitalizes after each `_`, and `camelCase` lowercases the
    /// first character of the Pascal form.
    pub(super) fn apply_to_field(self, field: &str) -> String {
        match self {
            Self::Lower | Self::Snake => field.to_owned(),
            Self::Upper | Self::ScreamingSnake => field.to_ascii_uppercase(),
            Self::Pascal => {
                let mut pascal = String::new();
                let mut capitalize_next = true;
                for ch in field.chars() {
                    if ch == '_' {
                        capitalize_next = true;
                    } else if capitalize_next {
                        pascal.push(ch.to_ascii_uppercase());
                        capitalize_next = false;
                    } else {
                        pascal.push(ch);
                    }
                }
                pascal
            }
            Self::Camel => lowercase_first(&Self::Pascal.apply_to_field(field)),
            Self::Kebab => field.replace('_', "-"),
            Self::ScreamingKebab => Self::ScreamingSnake.apply_to_field(field).replace('_', "-"),
        }
    }

    /// serde's `RenameRule::apply_to_variant` exactly: variants are assumed to
    /// be `PascalCase`, `snake_case` inserts `_` before every uppercase
    /// character (so `HTTPStatus` -> `h_t_t_p_status`), and `camelCase` only
    /// lowercases the first character.
    pub(super) fn apply_to_variant(self, variant: &str) -> String {
        match self {
            Self::Pascal => variant.to_owned(),
            Self::Lower => variant.to_ascii_lowercase(),
            Self::Upper => variant.to_ascii_uppercase(),
            Self::Camel => lowercase_first(variant),
            Self::Snake => {
                let mut snake = String::new();
                for (index, ch) in variant.char_indices() {
                    if index > 0 && ch.is_uppercase() {
                        snake.push('_');
                    }
                    snake.push(ch.to_ascii_lowercase());
                }
                snake
            }
            Self::ScreamingSnake => Self::Snake.apply_to_variant(variant).to_ascii_uppercase(),
            Self::Kebab => Self::Snake.apply_to_variant(variant).replace('_', "-"),
            Self::ScreamingKebab => Self::ScreamingSnake
                .apply_to_variant(variant)
                .replace('_', "-"),
        }
    }
}

/// Lowercase the first character without assuming an ASCII byte boundary.
fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_ascii_lowercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// Parse the contents of one `#[serde(...)]` attribute into `attrs`.
fn parse_serde_attr(source: &str, body: (usize, usize), attrs: &mut SerdeAttrs) {
    let (start, end) = body;
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        if !is_ident_start(bytes[i]) {
            i = advance_char(source, i);
            continue;
        }
        let ident_end = scan_ident_end(source, i).min(end);
        let key = &source[i..ident_end];
        let after = skip_trivia_until(source, ident_end, end);
        match key {
            "rename"
            | "rename_all"
            | "rename_all_fields"
            | "tag"
            | "content"
            | "skip_serializing_if" => {
                let value = if bytes.get(after) == Some(&b'=') {
                    let value_start = skip_trivia_until(source, after + 1, end);
                    parse_string_literal_at(source, value_start, end).map(|(value, value_end)| {
                        i = value_end;
                        value
                    })
                } else if bytes.get(after) == Some(&b'(') {
                    find_matching_delim(source, after, b'(', b')').and_then(|close| {
                        i = close + 1;
                        let (serialize, deserialize) =
                            directional_serde_strings(source, after + 1, close);
                        attrs.opaque |= serialize != deserialize;
                        serialize.or(deserialize)
                    })
                } else {
                    None
                };
                if let Some(value) = value {
                    match key {
                        "rename" => attrs.rename = Some(value),
                        "rename_all" => attrs.rename_all = RenameRule::parse(&value),
                        "rename_all_fields" => {
                            attrs.rename_all_fields = RenameRule::parse(&value);
                        }
                        "tag" => attrs.tag = Some(value),
                        "content" => attrs.content = Some(value),
                        "skip_serializing_if" => attrs.skip_serializing_if = Some(value),
                        _ => {}
                    }
                    continue;
                }
                i = i.max(after).max(ident_end);
                continue;
            }
            "default" => {
                attrs.default = true;
                if bytes.get(after) == Some(&b'=') {
                    i = skip_serde_value(source, after + 1, end);
                } else {
                    i = ident_end;
                }
                continue;
            }
            "skip" => {
                attrs.skip = true;
                i = ident_end;
                continue;
            }
            "skip_serializing" => {
                attrs.skip_serializing = true;
                i = ident_end;
                continue;
            }
            "skip_deserializing" => {
                attrs.skip_deserializing = true;
                i = ident_end;
                continue;
            }
            "flatten" => {
                attrs.flatten = true;
                i = ident_end;
                continue;
            }
            "untagged" => {
                attrs.untagged = true;
                i = ident_end;
                continue;
            }
            "transparent" => {
                attrs.transparent = true;
                i = ident_end;
                continue;
            }
            _ => {
                attrs.opaque |= matches!(
                    key,
                    "into"
                        | "from"
                        | "try_from"
                        | "remote"
                        | "other"
                        | "with"
                        | "serialize_with"
                        | "deserialize_with"
                );
                if bytes.get(after) == Some(&b'(') {
                    i = find_matching_delim(source, after, b'(', b')')
                        .map_or(end, |close| close + 1);
                } else if bytes.get(after) == Some(&b'=') {
                    i = skip_serde_value(source, after + 1, end);
                } else {
                    i = ident_end;
                }
                continue;
            }
        }
    }
}

/// Parse `serialize = "...", deserialize = "..."` inside a serde option.
///
/// Deterministic choice for the shared schema: the `serialize` spelling wins
/// (the name the server emits on the wire), falling back to `deserialize`
/// when only that direction is given.
fn directional_serde_strings(
    source: &str,
    start: usize,
    end: usize,
) -> (Option<String>, Option<String>) {
    let bytes = source.as_bytes();
    let mut serialize = None;
    let mut deserialize = None;
    let mut i = start;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i).min(end);
            let key = &source[i..ident_end];
            let after = skip_trivia_until(source, ident_end, end);
            if (key == "serialize" || key == "deserialize") && bytes.get(after) == Some(&b'=') {
                let value_start = skip_trivia_until(source, after + 1, end);
                if let Some((value, value_end)) = parse_string_literal_at(source, value_start, end)
                {
                    if key == "serialize" {
                        serialize = Some(value);
                    } else {
                        deserialize = Some(value);
                    }
                    i = value_end;
                    continue;
                }
            }
            i = ident_end;
            continue;
        }
        i = advance_char(source, i);
    }
    (serialize, deserialize)
}

/// Skip one serde option value (`= "..."` or `= path`) and return its end.
fn skip_serde_value(source: &str, start: usize, end: usize) -> usize {
    let pos = skip_trivia_until(source, start, end);
    if let Some((_, after)) = parse_string_literal_at(source, pos, end) {
        return after;
    }
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = pos;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return i,
            _ => {}
        }
        i = advance_char(source, i);
    }
    end
}

/// Whether a `derive(...)` body names `Serialize` or `Deserialize`.
fn derive_includes_serde(source: &str, body: (usize, usize)) -> bool {
    let (start, end) = body;
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i).min(end);
            let ident = &source[i..ident_end];
            if ident == "Serialize" || ident == "Deserialize" {
                return true;
            }
            i = ident_end;
            continue;
        }
        i = advance_char(source, i);
    }
    false
}

/// Whether a `cfg_attr(...)` body contains a serde `derive(...)`.
fn cfg_attr_derives_serde(source: &str, body: (usize, usize)) -> bool {
    let (start, end) = body;
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i).min(end);
            if &source[i..ident_end] == "derive" {
                let after = skip_trivia_until(source, ident_end, end);
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                    && derive_includes_serde(source, (after + 1, close))
                {
                    return true;
                }
            }
            i = ident_end;
            continue;
        }
        i = advance_char(source, i);
    }
    false
}

/// Collect the bodies of every `serde(...)` option nested inside a
/// `cfg_attr(...)` body, so `#[cfg_attr(feature, serde(rename_all = "..."))]`
/// behaves like the unconditional form. Nested `cfg_attr`s are scanned
/// linearly, which keeps the result deterministic.
fn cfg_attr_serde_bodies(source: &str, body: (usize, usize)) -> Vec<(usize, usize)> {
    let (start, end) = body;
    let bytes = source.as_bytes();
    let mut bodies = Vec::new();
    let mut i = start;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i).min(end);
            if &source[i..ident_end] == "serde" {
                let after = skip_trivia_until(source, ident_end, end);
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                {
                    bodies.push((after + 1, close));
                    i = close + 1;
                    continue;
                }
            }
            i = ident_end;
            continue;
        }
        i = advance_char(source, i);
    }
    bodies
}

/// Collected item-level attributes relevant to schema discovery.
#[derive(Debug, Default, Clone)]
pub(super) struct ItemAttrs {
    pub(super) derive_serde: bool,
    pub(super) serde: SerdeAttrs,
}

pub(super) fn collect_item_attrs(source: &str, attrs: &[AttrBlock]) -> ItemAttrs {
    let mut result = ItemAttrs::default();
    for attr in attrs {
        match attr_path_last(&attr.path) {
            "derive" => {
                if let Some(body) = attr.body
                    && derive_includes_serde(source, body)
                {
                    result.derive_serde = true;
                }
            }
            "serde" => {
                if let Some(body) = attr.body {
                    parse_serde_attr(source, body, &mut result.serde);
                }
            }
            "cfg_attr" => {
                if let Some(body) = attr.body {
                    if cfg_attr_derives_serde(source, body) {
                        result.derive_serde = true;
                    }
                    for serde_body in cfg_attr_serde_bodies(source, body) {
                        parse_serde_attr(source, serde_body, &mut result.serde);
                    }
                }
            }
            _ => {}
        }
    }
    result
}

pub(super) fn collect_serde_attrs(source: &str, attrs: &[AttrBlock]) -> SerdeAttrs {
    let mut serde = SerdeAttrs::default();
    for attr in attrs {
        match attr_path_last(&attr.path) {
            "serde" => {
                if let Some(body) = attr.body {
                    parse_serde_attr(source, body, &mut serde);
                }
            }
            "cfg_attr" => {
                if let Some(body) = attr.body {
                    for serde_body in cfg_attr_serde_bodies(source, body) {
                        parse_serde_attr(source, serde_body, &mut serde);
                    }
                }
            }
            _ => {}
        }
    }
    serde
}
