//! Python string-literal scanning, type annotations, and comment stripping.

use super::*;

// ---------------------------------------------------------------------------
// Python string-literal scanning
// ---------------------------------------------------------------------------

/// One string literal found in source text.
pub(super) struct PyLiteral {
    /// Literal content, or `None` for an f-string (dynamic).
    pub(super) value: Option<String>,
    pub(super) start: usize,
    pub(super) end: usize,
}

pub(super) fn is_py_string_prefix(ident: &str) -> bool {
    !ident.is_empty()
        && ident.len() <= 2
        && ident
            .bytes()
            .all(|byte| matches!(byte, b'r' | b'R' | b'b' | b'B' | b'u' | b'U' | b'f' | b'F'))
}

pub(super) fn parse_py_literal(text: &str, quote_idx: usize, quote: u8) -> (PyLiteral, usize) {
    let bytes = text.as_bytes();
    let triple =
        bytes.get(quote_idx + 1) == Some(&quote) && bytes.get(quote_idx + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let mut prefix_start = quote_idx;
    while prefix_start > 0 && bytes[prefix_start - 1].is_ascii_alphabetic() {
        prefix_start -= 1;
    }
    let is_f = text[prefix_start..quote_idx]
        .bytes()
        .any(|byte| matches!(byte, b'f' | b'F'));
    let content_start = quote_idx + delim;
    let mut j = content_start;
    let mut close = None;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == quote {
            if triple {
                if bytes.get(j + 1) == Some(&quote) && bytes.get(j + 2) == Some(&quote) {
                    close = Some(j);
                    break;
                }
                j += 1;
            } else {
                close = Some(j);
                break;
            }
        } else {
            j += 1;
        }
    }
    match close {
        Some(close) => {
            let value = if is_f {
                None
            } else {
                Some(text[content_start..close].to_owned())
            };
            (
                PyLiteral {
                    value,
                    start: prefix_start,
                    end: close + delim,
                },
                close + delim,
            )
        }
        None => (
            PyLiteral {
                value: None,
                start: prefix_start,
                end: bytes.len(),
            },
            bytes.len(),
        ),
    }
}

/// Scan `text` for Python string literals, skipping comments.
pub(super) fn scan_py_literals(text: &str) -> Vec<PyLiteral> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            quote @ (b'\'' | b'"') => {
                let (literal, next) = parse_py_literal(text, i, quote);
                out.push(literal);
                i = next;
            }
            byte if byte.is_ascii_alphabetic() => {
                let start = i;
                while i < bytes.len() && is_ident_byte(bytes[i]) {
                    i += 1;
                }
                let ident = &text[start..i];
                if i < bytes.len() && matches!(bytes[i], b'\'' | b'"') && is_py_string_prefix(ident)
                {
                    let (literal, next) = parse_py_literal(text, i, bytes[i]);
                    out.push(PyLiteral {
                        value: literal.value,
                        start,
                        end: next,
                    });
                    i = next;
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// Whether `gap` contains only whitespace and `#` comments.
pub(super) fn is_ignorable_gap(gap: &str) -> bool {
    gap.split('\n').all(|line| {
        let code = line.split('#').next().unwrap_or("");
        code.trim().is_empty()
    })
}

/// Static value of one expression that consists solely of string literals
/// (implicit concatenation is joined). Returns the value and the offset of the
/// first literal within `element`.
pub(super) fn element_static_value(element: &str) -> Option<(String, usize)> {
    let literals = scan_py_literals(element);
    if literals.is_empty() {
        return None;
    }
    let mut value = String::new();
    let mut cursor = 0usize;
    let mut first_start = None;
    for literal in &literals {
        if !is_ignorable_gap(&element[cursor..literal.start]) {
            return None;
        }
        let Some(text) = &literal.value else {
            return None;
        };
        if first_start.is_none() {
            first_start = Some(literal.start);
        }
        value.push_str(text);
        cursor = literal.end;
    }
    if !is_ignorable_gap(&element[cursor..]) {
        return None;
    }
    Some((value, first_start.unwrap_or(0)))
}

// ---------------------------------------------------------------------------
// Python type annotations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PyTypeInfo {
    pub(super) schema_type: SchemaType,
    pub(super) optional: bool,
    pub(super) items: Vec<PyTypeInfo>,
    pub(super) type_name: Option<String>,
    pub(super) type_refs: Vec<String>,
}

impl PyTypeInfo {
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

    pub(super) fn with_item(mut self, item: PyTypeInfo) -> Self {
        for name in &item.type_refs {
            if !self.type_refs.contains(name) {
                self.type_refs.push(name.clone());
            }
        }
        self.items.push(item);
        self
    }

    pub(super) fn named(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        if !self.type_refs.contains(&name) {
            self.type_refs.push(name.clone());
        }
        self.type_name = Some(name);
        self
    }

    pub(super) fn with_refs(mut self, refs: impl IntoIterator<Item = String>) -> Self {
        for name in refs {
            if !self.type_refs.contains(&name) {
                self.type_refs.push(name);
            }
        }
        self
    }

    pub(super) fn first_item(&self) -> Option<&PyTypeInfo> {
        self.items.first()
    }
}

pub(super) fn is_none_type(text: &str) -> bool {
    matches!(last_dotted_component(text.trim()), "None" | "NoneType")
}

pub(super) fn parse_union_parts(parts: &[&str]) -> PyTypeInfo {
    let mut has_none = false;
    let mut chosen: Option<PyTypeInfo> = None;
    let mut refs: Vec<String> = Vec::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if is_none_type(part) {
            has_none = true;
            continue;
        }
        let parsed = parse_annotation(part);
        for name in &parsed.type_refs {
            if !refs.contains(name) {
                refs.push(name.clone());
            }
        }
        if chosen.is_none() {
            chosen = Some(parsed);
        }
    }
    let mut result = chosen.unwrap_or_else(|| PyTypeInfo::new(SchemaType::Null));
    if has_none {
        result = result.optional();
    }
    result.with_refs(refs)
}

/// Parse a Python type annotation into internal schema metadata.
pub(super) fn parse_annotation(text: &str) -> PyTypeInfo {
    let trimmed = strip_outer_parens(text.trim());
    if trimmed.is_empty() {
        return PyTypeInfo::new(SchemaType::Object);
    }
    if let Some((literal, _)) = element_static_value(trimmed) {
        if literal.is_empty() {
            return PyTypeInfo::new(SchemaType::Object);
        }
        return parse_annotation(&literal);
    }
    let pipe_parts = split_top_level_py(trimmed, b'|');
    if pipe_parts.len() > 1 {
        return parse_union_parts(&pipe_parts);
    }
    if let Some((base, args)) = find_py_generic(trimmed) {
        let last = last_dotted_component(base);
        let first_arg = || {
            split_top_level_py(args, b',')
                .into_iter()
                .next()
                .unwrap_or("")
                .trim()
        };
        match last {
            "Optional" => return parse_annotation(first_arg()).optional(),
            "Annotated" | "Final" | "Required" | "NotRequired" => {
                return parse_annotation(first_arg());
            }
            "Union" => {
                let parts = split_top_level_py(args, b',');
                return parse_union_parts(&parts);
            }
            "tuple" | "Tuple" => {
                let mut ty = PyTypeInfo::new(SchemaType::Array);
                let mut refs: Vec<String> = Vec::new();
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    let parsed = parse_annotation(arg);
                    for name in &parsed.type_refs {
                        if !refs.contains(name) {
                            refs.push(name.clone());
                        }
                    }
                    if ty.items.is_empty() {
                        ty = ty.with_item(parsed);
                    }
                }
                return ty.with_refs(refs);
            }
            "List" | "Sequence" | "MutableSequence" | "Iterable" | "Iterator" | "Collection"
            | "list" | "set" | "Set" | "FrozenSet" | "frozenset" | "deque" | "Deque"
            | "AbstractSet" | "Reversible" => {
                let mut ty = PyTypeInfo::new(SchemaType::Array);
                let arg = first_arg();
                if !arg.is_empty() && arg != "..." {
                    ty = ty.with_item(parse_annotation(arg));
                }
                return ty;
            }
            "Dict" | "dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "OrderedDict"
            | "ChainMap" | "Counter" => {
                let mut refs: Vec<String> = Vec::new();
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    for name in parse_annotation(arg).type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return PyTypeInfo::new(SchemaType::Object).with_refs(refs);
            }
            "Any" => return PyTypeInfo::new(SchemaType::Object),
            "ClassVar" | "InitVar" => return parse_annotation(first_arg()),
            _ => {
                let mut refs: Vec<String> = vec![last.to_owned()];
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    for name in parse_annotation(arg).type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return PyTypeInfo::new(SchemaType::Object)
                    .named(last.to_owned())
                    .with_refs(refs);
            }
        }
    }
    let last = last_dotted_component(trimmed);
    match last {
        "bool" | "StrictBool" => PyTypeInfo::new(SchemaType::Boolean),
        "int" | "PositiveInt" | "NegativeInt" | "NonNegativeInt" | "NonPositiveInt" | "conint"
        | "StrictInt" => PyTypeInfo::new(SchemaType::Integer),
        "float" | "Decimal" | "condecimal" | "PositiveFloat" | "NegativeFloat" | "FiniteFloat"
        | "confloat" | "StrictFloat" => PyTypeInfo::new(SchemaType::Number),
        "str" | "StrictStr" | "EmailStr" | "NameEmail" | "UUID" | "datetime" | "date" | "time"
        | "timedelta" | "HttpUrl" | "AnyHttpUrl" | "AnyUrl" | "FileUrl" | "SecretStr"
        | "SecretBytes" | "IPvAnyAddress" | "IPv4Address" | "IPv6Address" | "Path"
        | "PosixPath" | "bytes" => PyTypeInfo::new(SchemaType::String),
        "None" | "NoneType" => PyTypeInfo::new(SchemaType::Null),
        "Any" => PyTypeInfo::new(SchemaType::Object),
        "list" | "List" => PyTypeInfo::new(SchemaType::Array),
        "dict" | "Dict" | "object" => PyTypeInfo::new(SchemaType::Object),
        _ => PyTypeInfo::new(SchemaType::Object).named(last.to_owned()),
    }
}

pub(super) fn annotation_wrapper_name(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let head = trimmed.split('[').next()?.trim();
    Some(last_dotted_component(head))
}

/// Remove `#` comments while preserving every byte length (comments become
/// spaces), so offsets still index the original line text.
pub(super) fn strip_py_comments_preserve_len(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut state = PyStringState::Code;
    let mut i = 0usize;
    while i < bytes.len() {
        match state {
            PyStringState::Triple(quote) => {
                if bytes[i] == quote
                    && bytes.get(i + 1) == Some(&quote)
                    && bytes.get(i + 2) == Some(&quote)
                {
                    state = PyStringState::Code;
                    i += 3;
                } else {
                    i += 1;
                }
            }
            PyStringState::Single(quote) => {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        i = (i + utf8_width(bytes[i])).min(bytes.len());
                    }
                } else if bytes[i] == quote || bytes[i] == b'\n' {
                    state = PyStringState::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            PyStringState::Code => match bytes[i] {
                b'#' => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        out[i] = b' ';
                        i += 1;
                    }
                }
                quote @ (b'\'' | b'"') => {
                    let triple =
                        bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote);
                    if triple {
                        state = PyStringState::Triple(quote);
                        i += 3;
                    } else {
                        state = PyStringState::Single(quote);
                        i += 1;
                    }
                }
                _ => i += 1,
            },
        }
    }
    String::from_utf8(out).expect("comment stripping preserves UTF-8")
}
