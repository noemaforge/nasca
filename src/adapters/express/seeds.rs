//! Legacy handler schema seed extraction from TypeScript annotations.

use super::*;

// ---------------------------------------------------------------------------
// Handler schema seeds
// ---------------------------------------------------------------------------

/// Outcome of the legacy `Request<...>`/`Response<...>` generic scan.
pub(super) struct LegacyHandlerSeeds {
    pub(super) seeds: Vec<String>,
    /// A typed `Request<...>`/`Response<...>` generic was actually seen.
    pub(super) saw_typed_generic: bool,
    /// One of that generic's type arguments could not be resolved.
    pub(super) unresolved: bool,
}

#[cfg(test)]
pub(super) fn extract_handler_seeds(
    text: &str,
    known_schemas: &HashSet<String>,
) -> (Vec<String>, bool) {
    let legacy = scan_handler_seeds(text, known_schemas);
    (legacy.seeds, legacy.saw_typed_generic && !legacy.unresolved)
}

pub(super) fn scan_handler_seeds(
    text: &str,
    known_schemas: &HashSet<String>,
) -> LegacyHandlerSeeds {
    let bytes = text.as_bytes();
    let mut seeds = BTreeSet::new();
    let mut saw_typed_generic = false;
    let mut unresolved = false;
    let mut tracker = JsLexTracker::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            tracker.on_literal();
            i = after;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'/'
            && tracker.regex_allowed()
            && let Some(after) = scan_js_regex(text, i)
        {
            tracker.on_literal();
            i = after;
            continue;
        }
        if !is_js_ident_start(bytes[i]) {
            i = tracker.consume_token(text, i);
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &text[start..i];
        if word != "Request" && word != "Response" {
            tracker.on_identifier(word);
            continue;
        }
        let open = skip_ws(text, i);
        if bytes.get(open) != Some(&b'<') {
            tracker.on_identifier(word);
            continue;
        }
        let Some(close) = find_matching_angle_ts(text, open) else {
            tracker.on_identifier(word);
            continue;
        };
        saw_typed_generic = true;
        let args_text = &text[open + 1..close];
        let arg_ranges = split_top_level_ts_ranges(args_text, 0);
        let arg_parts: Vec<&str> = arg_ranges
            .iter()
            .map(|&(s, e)| args_text[s..e].trim())
            .collect();
        let take = if word == "Response" { 1 } else { 4 };
        for (index, arg) in arg_parts.iter().enumerate() {
            if scan_ts_type_arg(arg, known_schemas, &mut seeds, index < take) {
                unresolved = true;
            }
        }
        i = close + 1;
        tracker.on_literal();
    }
    LegacyHandlerSeeds {
        seeds: seeds.into_iter().collect(),
        saw_typed_generic,
        unresolved,
    }
}

pub(super) fn is_ts_builtin_type(word: &str) -> bool {
    matches!(
        word,
        "any"
            | "unknown"
            | "never"
            | "void"
            | "undefined"
            | "null"
            | "string"
            | "String"
            | "number"
            | "Number"
            | "boolean"
            | "Boolean"
            | "object"
            | "Object"
            | "symbol"
            | "bigint"
            | "Array"
            | "ReadonlyArray"
            | "Record"
            | "Partial"
            | "Required"
            | "Readonly"
            | "Pick"
            | "Omit"
            | "Exclude"
            | "Extract"
            | "NonNullable"
            | "Parameters"
            | "ReturnType"
            | "Promise"
            | "Map"
            | "ReadonlyMap"
            | "WeakMap"
            | "Set"
            | "ReadonlySet"
            | "WeakSet"
            | "Date"
            | "RegExp"
            | "Error"
            | "Buffer"
            | "Uint8Array"
            | "Function"
            | "Request"
            | "Response"
            | "NextFunction"
            | "RequestHandler"
            | "ResponseHandler"
            | "ErrorRequestHandler"
            | "ParamsDictionary"
            | "Query"
            | "Locals"
            | "Express"
            | "keyof"
            | "typeof"
            | "infer"
            | "extends"
            | "readonly"
            | "is"
            | "asserts"
            | "in"
            | "out"
            | "const"
            | "import"
            | "true"
            | "false"
    )
}

/// Scan one generic type argument, collecting known schema names as seeds and
/// reporting whether an unresolved named type (not a built-in and not a
/// discovered schema) appears.
pub(super) fn scan_ts_type_arg(
    text: &str,
    known_schemas: &HashSet<String>,
    seeds: &mut BTreeSet<String>,
    collect_seeds: bool,
) -> bool {
    let bytes = text.as_bytes();
    let mut unresolved = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &text[start..i];
        let next = skip_ws(text, i);
        let after_optional = if bytes.get(next) == Some(&b'?') {
            skip_ws(text, next + 1)
        } else {
            next
        };
        // Object-literal property keys and function parameter names are not
        // type references.
        if bytes.get(after_optional) == Some(&b':') {
            continue;
        }
        // Namespace segment (`models.Foo`): skip the segment that is followed
        // by `.` and resolve the final type name.
        if bytes.get(next) == Some(&b'.') {
            continue;
        }
        if known_schemas.contains(word) {
            if collect_seeds {
                seeds.insert(word.to_owned());
            }
        } else if !is_ts_builtin_type(word) {
            unresolved = true;
        }
    }
    unresolved
}

pub(super) fn split_top_level_ts_ranges(text: &str, base: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut angle = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => angle += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' if angle > 0 => angle -= 1,
            b',' if depth == 0 && angle == 0 => {
                out.push((base + start, base + i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push((base + start, base + bytes.len()));
    out
}

pub(super) fn find_matching_angle_ts(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
