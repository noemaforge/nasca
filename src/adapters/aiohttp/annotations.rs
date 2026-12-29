//! Handler annotation extraction, framework type filtering, and body-call
//! return-annotation seed augmentation shared by `aiohttp` and `python-ha`.

use std::collections::{HashMap, HashSet};

use crate::io::citation_reader::scan_python_module;

use super::ha_views::ParsedFile;
use super::lexer::{
    MaskedLine, advance_py_string, collect_function_ranges, find_colon_after,
    find_matching_bracket, find_signature_colon, find_top_level_colon, is_ident_byte,
    is_ident_start, keyword_rest, leading_ident, scan_ident_end, skip_ws, source_range,
    split_top_level_py, strip_outer_parens,
};
use super::schemas::parse_annotation;

/// Framework/transport annotation types that are never payload schemas.
pub(crate) fn is_framework_type_name(name: &str) -> bool {
    matches!(
        name,
        "Request"
            | "Response"
            | "StreamResponse"
            | "FileResponse"
            | "WebSocketResponse"
            | "JSONResponse"
            | "HTTPException"
            | "HTTPBadRequest"
            | "NoReturn"
            | "Any"
            | "None"
            | "NoneType"
            | "Awaitable"
            | "Coroutine"
            | "Callable"
            | "Task"
            | "Future"
            | "Queue"
    )
}

pub(crate) fn is_python_framework_module(module: &str) -> bool {
    module == "aiohttp"
        || module.starts_with("aiohttp.")
        || module == "typing"
        || module == "typing_extensions"
        || module == "asyncio"
        || module == "collections.abc"
        || module == "http"
        || module == "homeassistant.components.http"
}

/// Aliases bound by `from <framework module> import <original> [as <alias>]`,
/// keyed by the bound name (the alias when present, otherwise the original
/// name) and mapped to the original imported name. A bound name is a payload
/// candidate only when its original name is not a framework type.
pub(crate) fn python_framework_import_aliases(rel: &str, source: &str) -> HashMap<String, String> {
    scan_python_module(rel, source)
        .imports()
        .filter(|binding| !binding.is_module && is_python_framework_module(&binding.module))
        .map(|binding| (binding.alias.clone(), binding.imported.clone()))
        .collect()
}

/// Whether `annotation` contains a bare (not attribute-qualified) occurrence
/// of identifier `name`: `Request` in `tuple[Request, web.Request]` is bare,
/// while both occurrences in `tuple[web.Request, a.Request]` are qualified.
pub(crate) fn annotation_has_unqualified_ref(annotation: &str, name: &str) -> bool {
    let bytes = annotation.as_bytes();
    let name_bytes = name.as_bytes();
    if name_bytes.is_empty() {
        return false;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(ch) = annotation[i..].chars().next() else {
            break;
        };
        if annotation.is_char_boundary(i)
            && i + name_bytes.len() <= bytes.len()
            && annotation[i..].starts_with(name)
        {
            let end = i + name_bytes.len();
            let left_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let right_ok = end >= bytes.len() || !is_ident_byte(bytes[end]);
            if left_ok && right_ok {
                let mut back = i;
                while back > 0 && bytes[back - 1].is_ascii_whitespace() {
                    back -= 1;
                }
                if back == 0 || bytes[back - 1] != b'.' {
                    return true;
                }
            }
        }
        i += ch.len_utf8();
    }
    false
}

/// Filter framework/transport annotation types: a name that a framework
/// module bound (directly or through an alias) is filtered by its original
/// imported name, and a framework name is otherwise filtered only when every
/// occurrence in the annotation is attribute-qualified (`web.Response`). A
/// bare identifier that may name a user schema is kept.
pub(crate) fn is_filtered_framework_ref(
    name: &str,
    annotation: &str,
    framework_imports: &HashMap<String, String>,
) -> bool {
    let imported_framework = framework_imports.contains_key(name);
    let original = framework_imports.get(name).map_or(name, String::as_str);
    is_framework_type_name(original)
        && (imported_framework || !annotation_has_unqualified_ref(annotation, name))
}

pub(crate) fn push_schema_seed(
    seeds: &mut Vec<String>,
    name: String,
    annotation: &str,
    framework_imports: &HashMap<String, String>,
) {
    if !is_filtered_framework_ref(&name, annotation, framework_imports) && !seeds.contains(&name) {
        seeds.push(name);
    }
}

/// Return annotation text after the closing `)` up to the signature colon.
pub(crate) fn signature_return_text(
    masked: &[MaskedLine],
    lines: &[String],
    close: (usize, usize),
    sig_end_line: usize,
) -> Option<String> {
    let (colon_line, colon_col) = find_signature_colon(masked, close, sig_end_line)?;
    let mut ret = if colon_line == close.0 {
        lines[close.0].get(close.1 + 1..colon_col)?.to_owned()
    } else {
        let mut text = lines[close.0].get(close.1 + 1..)?.to_owned();
        for line in lines.iter().take(colon_line).skip(close.0 + 1) {
            text.push('\n');
            text.push_str(line);
        }
        text.push('\n');
        text.push_str(&lines[colon_line][..colon_col]);
        text
    };
    if let Some(rest) = ret.trim_start().strip_prefix("->") {
        ret = rest.to_owned();
    }
    let ret = strip_outer_parens(ret.trim());
    (!ret.is_empty()).then(|| ret.to_owned())
}

/// Extract handler parameter/return annotations from a view method or function
/// signature into named schema seeds (issue #90). A handler with no
/// annotations at all is reported unknown so reachable-only discovery fails
/// open.
pub(crate) fn parse_handler_annotations(
    masked: &[MaskedLine],
    lines: &[String],
    def_line: usize,
    open_col: usize,
    close: (usize, usize),
    sig_end_line: usize,
    framework_imports: &HashMap<String, String>,
) -> (Vec<String>, bool) {
    let mut seeds: Vec<String> = Vec::new();
    let mut has_annotation = false;
    // Annotation text comes from the original lines (masked lines blank
    // string literals, which would erase quoted forward references like
    // `-> "RunSummary"`); structural positions still come from masked lines.
    let params = source_range(lines, def_line, open_col + 1, close.0, close.1);
    for part in split_top_level_py(&params, b',') {
        let part = part.trim();
        if part.is_empty() || part == "self" || part == "cls" {
            continue;
        }
        if let Some(colon) = find_top_level_colon(part) {
            let annotation = strip_annotation_default(part[colon + 1..].trim()).trim();
            if annotation.is_empty() {
                continue;
            }
            has_annotation = true;
            let parsed = parse_annotation(annotation);
            for name in parsed.ty.type_refs {
                push_schema_seed(&mut seeds, name, annotation, framework_imports);
            }
        }
    }
    if let Some(ret) = signature_return_text(masked, lines, close, sig_end_line) {
        has_annotation = true;
        let parsed = parse_annotation(&ret);
        for name in parsed.ty.type_refs {
            push_schema_seed(&mut seeds, name, &ret, framework_imports);
        }
    }
    seeds.sort();
    seeds.dedup();
    (seeds, !has_annotation)
}

fn ignored_payload_call_name(name: &str) -> bool {
    matches!(
        name,
        "get"
            | "post"
            | "put"
            | "patch"
            | "delete"
            | "head"
            | "options"
            | "json"
            | "json_message"
            | "json_response"
            | "text"
            | "read"
            | "query"
            | "append"
            | "extend"
            | "items"
            | "keys"
            | "values"
            | "pop"
            | "split"
            | "strip"
            | "lower"
            | "upper"
            | "format"
            | "startswith"
            | "endswith"
            | "replace"
            | "join"
            | "parse_datetime"
            | "as_local"
            | "as_utc"
            | "start_of_local_day"
            | "add_executor_job"
            | "isinstance"
            | "sorted"
            | "cast"
            | "dict"
            | "list"
            | "set"
            | "str"
            | "int"
            | "float"
            | "bool"
            | "len"
            | "range"
            | "enumerate"
            | "zip"
            | "asdict"
            | "context"
            | "permissions"
            | "permission"
            | "check_entity"
            | "get_entity"
    )
}

/// Call names appearing in masked Python code (dotted calls contribute their
/// last component).
pub(crate) fn scan_python_call_names(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i = scan_ident_end(text, i);
        let mut last = &text[start..i];
        loop {
            let dot = skip_ws(text, i);
            if bytes.get(dot) != Some(&b'.') {
                break;
            }
            let next = skip_ws(text, dot + 1);
            if !bytes.get(next).is_some_and(|byte| is_ident_start(*byte)) {
                break;
            }
            let end = scan_ident_end(text, next);
            last = &text[next..end];
            i = end;
        }
        let open = skip_ws(text, i);
        if bytes.get(open) == Some(&b'(') && !ignored_payload_call_name(last) {
            out.push(last.to_owned());
        }
        if i <= start {
            i = start + 1;
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Index return-annotation seeds of top-level and class-level functions by
/// name (nested functions are skipped to avoid unrelated closure returns).
pub(crate) fn collect_return_seed_index(files: &[ParsedFile]) -> HashMap<String, Vec<String>> {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    for file in files {
        let functions = collect_function_ranges(&file.masked);
        for function in &functions {
            let nested = functions.iter().any(|other| {
                other.def_line != function.def_line
                    && other.body_start <= function.def_line
                    && function.def_line < other.body_end
            });
            if nested {
                continue;
            }
            let line_idx = function.def_line;
            let text = &file.masked[line_idx].text;
            let Some(def_pos) = text.find("def") else {
                continue;
            };
            let name_start = skip_ws(text, def_pos + "def".len());
            let name_end = scan_ident_end(text, name_start);
            if name_end <= name_start {
                continue;
            }
            let Some(rel_open) = text[name_end..].find('(') else {
                continue;
            };
            let open_col = name_end + rel_open;
            let Some(close) = find_matching_bracket(&file.masked, line_idx, open_col, b'(', b')')
            else {
                continue;
            };
            let Some(sig_end) = find_colon_after(&file.masked, close) else {
                continue;
            };
            let Some(ret) = signature_return_text(&file.masked, &file.lines, close, sig_end) else {
                continue;
            };
            let mut seeds = Vec::new();
            for name in parse_annotation(&ret).ty.type_refs {
                push_schema_seed(&mut seeds, name, &ret, &file.framework_imports);
            }
            if seeds.is_empty() {
                continue;
            }
            let entry = index.entry(function.name.clone()).or_default();
            for seed in seeds {
                if !entry.contains(&seed) {
                    entry.push(seed);
                }
            }
        }
    }
    for seeds in index.values_mut() {
        seeds.sort();
        seeds.dedup();
    }
    index
}

/// Collect schema seeds discovered from calls and local annotations inside one
/// handler body (`sig_end_line + 1..body_end_line`).
pub(crate) fn collect_body_schema_seeds(
    file: &ParsedFile,
    sig_end_line: usize,
    body_end_line: usize,
    return_index: &HashMap<String, Vec<String>>,
    schema_names: &HashSet<String>,
) -> Vec<String> {
    let start = sig_end_line + 1;
    let end = body_end_line.min(file.lines.len());
    if start >= end {
        return Vec::new();
    }
    let body_masked: String = file.masked[start..end]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let mut added = Vec::new();
    for call in scan_python_call_names(&body_masked) {
        if let Some(refs) = return_index.get(&call) {
            for name in refs {
                if schema_names.contains(name) && !added.contains(name) {
                    added.push(name.clone());
                }
            }
        }
    }
    for line in &file.lines[start..end] {
        let trimmed = line.trim_start();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with('@')
            || keyword_rest(trimmed, "if").is_some()
            || keyword_rest(trimmed, "elif").is_some()
            || keyword_rest(trimmed, "else").is_some()
            || keyword_rest(trimmed, "for").is_some()
            || keyword_rest(trimmed, "while").is_some()
            || keyword_rest(trimmed, "with").is_some()
            || keyword_rest(trimmed, "return").is_some()
            || keyword_rest(trimmed, "raise").is_some()
            || keyword_rest(trimmed, "yield").is_some()
            || keyword_rest(trimmed, "assert").is_some()
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
        {
            continue;
        }
        let name = leading_ident(trimmed);
        if name.is_empty() {
            continue;
        }
        let after_name = trimmed[name.len()..].trim_start();
        let Some(rest) = after_name.strip_prefix(':') else {
            continue;
        };
        let annotation = strip_annotation_default(rest.trim()).trim();
        if annotation.is_empty() {
            continue;
        }
        for seed in parse_annotation(annotation).ty.type_refs {
            if schema_names.contains(&seed)
                && !is_filtered_framework_ref(&seed, annotation, &file.framework_imports)
                && !added.contains(&seed)
            {
                added.push(seed);
            }
        }
    }
    added
}

/// Follow payload return annotations from calls and local annotations in view
/// handler bodies, adding discovered schema names to the route seeds.
pub(crate) fn augment_handler_schema_seeds(
    files: &mut [ParsedFile],
    schema_names: &HashSet<String>,
) {
    if schema_names.is_empty() {
        return;
    }
    let return_index = collect_return_seed_index(files);
    let mut updates: Vec<(usize, usize, usize, Vec<String>)> = Vec::new();
    for (file_idx, file) in files.iter().enumerate() {
        for (class_idx, class) in file.classes.iter().enumerate() {
            for (method_idx, method) in class.methods.iter().enumerate() {
                let added = collect_body_schema_seeds(
                    file,
                    method.sig_end_line,
                    method.body_end_line,
                    &return_index,
                    schema_names,
                );
                if !added.is_empty() {
                    updates.push((file_idx, class_idx, method_idx, added));
                }
            }
        }
    }
    for (file_idx, class_idx, method_idx, added) in updates {
        let method = &mut files[file_idx].classes[class_idx].methods[method_idx];
        method.schema_seeds.extend(added);
        method.schema_seeds.sort();
        method.schema_seeds.dedup();
    }
}

/// Strip a parameter default (`Foo = None`) at top-level `=`.
pub(crate) fn strip_annotation_default(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                i = advance_py_string(text, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { 0 };
                let next = bytes.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>' | b':') && next != b'=' {
                    return &text[..i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    text
}
