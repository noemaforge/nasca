use super::*;
use std::collections::{BTreeSet, HashMap};

use crate::core::lexical::{self, Family};
use crate::core::path_template::normalize_path_template;
use crate::core::route_anchor::{self, LiteralSpan};

/// Rule-5 anchor for [`ElementKind::Operation`]: the span must contain the
/// canonical route path (as the declaration's route-path argument, not an
/// arbitrary string in a handler body) and the HTTP method call syntax
/// (case-insensitive) **within the same route declaration or class block**.
///
/// Scoping rules:
///
/// - When the span contains `.route(...)` declarations, each balanced
///   declaration is checked independently so a path from one route can never
///   combine with a method from another route or from unrelated code. The path
///   is the declaration's first argument: for Rust a string literal, a
///   constant path, or `concat!(...)`; constants declared in the span are
///   resolved exactly and others are opaque operands consistent with the
///   visible literal chunks (see [`route_declaration_path_matches`]). For
///   other languages it is the first string-literal argument (including Rust
///   raw strings). Method calls must be top-level method expressions (paren
///   depth 1 inside `.route(...)`, including chained `.post(`), never calls
///   inside handler closures/bodies. `.route` inside string literals is
///   ignored and malformed declarations with an unterminated `(` are
///   discarded (fail closed).
/// - Otherwise, when the span contains Python `class ...:` blocks, each
///   indentation-scoped class block is checked independently so a path from
///   one `HomeAssistantView` class cannot combine with a method from another.
///   The path is the string assigned to `url =` (plus `extra_urls` entries),
///   never a string in a handler body, and the method must be a handler
///   definition (`def get(` / `async def post(`), not an arbitrary call.
/// - Otherwise the span is split into contiguous indentation blocks and the
///   path and handler definition must share one block. If the span still
///   contains multiple route-path assignments (multiple `url =` declarations
///   or multiple assigned slash-prefixed path literals) without a class
///   header, the fallback fails closed (no anchor).
/// - In Rust, a balanced `.fallback(...)` or `.fallback_service(...)`
///   declaration anchors only the canonical `GET /*` static-fallback
///   operation; any other method or path still requires the normal route or
///   handler rules.
///
/// Example: `.route("/api/runs", get(get_runs).post(post_run))` anchors on
/// path `/api/runs` plus method call syntax `get(` or `.post(`.
#[must_use]
pub fn operation_anchor_matches(text: &str, method: &str, path: &str) -> bool {
    operation_anchor_matches_in(text, method, path, AnchorLanguage::Rust)
}

/// Operation anchor for an emitted OpenAPI path template.
///
/// The assembled document stores the normalized template (`/users/{id}`)
/// while the cited route declaration keeps the framework spelling
/// (`/users/:id`, `/users/<id>`, ...) and, for a mounted router, only the
/// suffix it declares (`/:id`). This matches the exact template first (via
/// [`operation_anchor_matches_in`]), then tries every string literal in the
/// span whose normalized form
/// ([`normalize_path_template`](crate::core::path_template::normalize_path_template))
/// equals `template` or is a non-root suffix of it. The method scoping rules
/// of the exact match still apply to every candidate literal, so a path from
/// one declaration can never combine with a method from another.
#[must_use]
pub fn operation_anchor_matches_template(
    text: &str,
    method: &str,
    template: &str,
    language: AnchorLanguage,
) -> bool {
    if operation_anchor_matches_in(text, method, template, language) {
        return true;
    }
    let mut seen = BTreeSet::new();
    for span in find_string_spans(text, language) {
        let Some(literal) = text.get(span.content_start..span.content_end) else {
            continue;
        };
        if !seen.insert(literal) {
            continue;
        }
        let normalized = normalize_path_template(literal).path;
        // A mounted router declares `/:id` (or `/`) while the assembled
        // document spells the full `/products/{id}` path, so a non-root
        // normalized suffix also anchors the operation.
        let path_matches = normalized == template
            || (normalized.starts_with('/')
                && normalized != "/"
                && template.ends_with(&normalized));
        if path_matches && operation_anchor_matches_in(text, method, literal, language) {
            return true;
        }
    }
    false
}

/// Language-aware [`operation_anchor_matches`] using `language` string-scanning
/// rules.
#[must_use]
pub fn operation_anchor_matches_in(
    text: &str,
    method: &str,
    path: &str,
    language: AnchorLanguage,
) -> bool {
    if language == AnchorLanguage::JavaScript {
        return express_operation_anchor_matches(text, method, path);
    }
    if language == AnchorLanguage::Go {
        return go_operation_anchor_matches(text, method, path);
    }
    if language == AnchorLanguage::Rust
        && path == "/*"
        && method.eq_ignore_ascii_case("GET")
        && rust_fallback_declaration_present(text)
    {
        return true;
    }
    if let AnchorLanguage::Other(family) = language {
        return declared_route_matches(text, method, path, language)
            || (family == Family::Gleam && gleam_segment_route_matches(text, method, path));
    }
    if language == AnchorLanguage::Python
        && (fastapi_operation_anchor_matches(text, method, path)
            || declared_route_matches(text, method, path, language)
            || django_inline_route_matches(text, method, path))
    {
        return true;
    }
    let declarations = route_declaration_slices(text, language);
    if !declarations.is_empty() {
        // Rust route paths may be constants; resolve the ones declared in the
        // span once for all declarations.
        let rust_consts = (language == AnchorLanguage::Rust).then(|| rust_visible_consts(text));
        return declarations.iter().any(|declaration| {
            route_declaration_path_matches(declaration, path, language, rust_consts.as_ref())
                && route_declaration_method_matches(declaration, method, language)
        });
    }
    let classes = class_block_slices(text);
    if !classes.is_empty() {
        if language == AnchorLanguage::Python {
            let empty = PythonConstMap::new();
            return classes.iter().any(|block| {
                python_class_body_routes(block, &empty, false).is_some_and(|routes| {
                    routes.paths.iter().any(|candidate| candidate == path)
                        && routes
                            .handler_names
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case(method))
                })
            });
        }
        return classes.iter().any(|block| {
            block_route_paths(block, language)
                .iter()
                .any(|candidate| candidate == path)
                && handler_definition_matches(block, method, language)
        });
    }
    fallback_operation_matches(text, method, path, language)
}

/// Whether one declaration names both `path` and `method`
/// ([`route_anchor`]). Python accepts only `methods=[...]` arguments, as Flask
/// writes them: its other shapes have their own rules.
pub(super) fn declared_route_matches(
    text: &str,
    method: &str,
    path: &str,
    language: AnchorLanguage,
) -> bool {
    let Some(method) = route_anchor::method_id(method) else {
        return false;
    };
    let labelled_only = language == AnchorLanguage::Python;
    let method_labels: &[&str] = if labelled_only {
        &["methods"]
    } else {
        &["method", "methods", "via"]
    };
    let literals: Vec<LiteralSpan> = find_string_spans(text, language)
        .iter()
        .map(|span| literal_span(text, *span))
        .collect();
    // Elsewhere `@name` is a variable (Ruby, Perl) or an attribute read (Elixir).
    let annotations = matches!(
        language,
        AnchorLanguage::Python
            | AnchorLanguage::Other(
                Family::CLike | Family::CNested | Family::CQuoted | Family::Dart | Family::Blood
            )
    );
    let tokens = route_anchor::tokenize(text, &literals, path, method_labels, annotations);
    route_anchor::anchor_matches(labelled_only, method, 1, &tokens)
}

/// The literal around some string content, with its one or three quotes. The
/// content of a JavaScript regex, whose quote is 0, includes its end.
pub(super) fn literal_span(text: &str, span: StringSpan) -> LiteralSpan {
    let StringSpan {
        content_start,
        content_end,
        quote,
    } = span;
    let bytes = text.as_bytes();
    let opening = bytes[content_start - 1];
    let quotes = if content_start >= 3 && bytes[content_start - 3..content_start] == [opening; 3] {
        3
    } else {
        1
    };
    let mut end = if quote == 0 {
        content_end
    } else {
        (content_end + quotes).min(text.len())
    };
    // An unterminated literal has no closing quotes to step over.
    while !text.is_char_boundary(end) {
        end += 1;
    }
    LiteralSpan {
        start: content_start - quotes,
        content_start,
        content_end,
        end,
    }
}

/// Whether `text` contains a balanced Rust `.fallback(...)` or
/// `.fallback_service(...)` declaration outside string literals and block
/// comments.
pub(super) fn rust_fallback_declaration_present(text: &str) -> bool {
    let spans = find_string_spans(text, AnchorLanguage::Rust);
    let bytes = text.as_bytes();
    let mut search = 0usize;
    while search < text.len() {
        // Skip block comments: the citation gate strips line comments only,
        // so a commented-out declaration must not anchor.
        let block = text[search..].find("/*").map(|rel| search + rel);
        let fallback = text[search..].find(".fallback").map(|rel| search + rel);
        let start = match (block, fallback) {
            (Some(open), Some(call)) if open < call => match text[open + 2..].find("*/") {
                Some(close) => {
                    search = open + 2 + close + 2;
                    continue;
                }
                None => break,
            },
            (_, Some(call)) => call,
            _ => break,
        };
        let token_end = start + ".fallback".len();
        if occurrence_in_string(&spans, start, token_end) {
            search = next_char_boundary(text, start);
            continue;
        }
        let mut open = token_end;
        if text[open..].starts_with("_service") {
            open += "_service".len();
        }
        while open < bytes.len() && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if bytes.get(open) == Some(&b'(')
            && matching_paren(text, open, AnchorLanguage::Rust).is_some()
        {
            return true;
        }
        search = next_char_boundary(text, start);
    }
    false
}

/// Extract the first string-literal argument of a `.route(...)` declaration
/// slice (the route path argument, including Rust raw strings).
pub(super) fn route_declaration_path(declaration: &str, language: AnchorLanguage) -> Option<&str> {
    let bytes = declaration.as_bytes();
    let open = declaration.find('(')?;
    let mut i = open + 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    string_literal_at(declaration, i, language).map(|(content, _)| content)
}

/// Whether the path argument of a `.route(...)` declaration matches `path`.
///
/// Rust registrations may spell the path as a constant (`MCP_PATH`), a
/// qualified constant (`crate::api::MCP_PATH`), a parenthesized expression or
/// `concat!(...)`. A constant whose declaration is visible in the span
/// (`rust_consts`, collected from the whole span) is resolved to its string
/// value and compared exactly; a constant that is not visible is an opaque
/// operand that only has to be consistent with the literal chunks around it
/// (the same rule the Go anchor applies). Call operands and other
/// non-constant expressions fail closed.
pub(super) fn route_declaration_path_matches(
    declaration: &str,
    path: &str,
    language: AnchorLanguage,
    rust_consts: Option<&HashMap<String, String>>,
) -> bool {
    if language != AnchorLanguage::Rust {
        return route_declaration_path(declaration, language) == Some(path);
    }
    let Some(open) = declaration.find('(') else {
        return false;
    };
    let Some(close) = matching_paren(declaration, open, language) else {
        return false;
    };
    let start = open + 1;
    let end = first_top_level_comma(declaration, start, close, language).unwrap_or(close);
    let empty = HashMap::new();
    let consts = rust_consts.unwrap_or(&empty);
    let mut parts = Vec::new();
    rust_path_parts(declaration, start, end, consts, &mut parts)
        && rust_path_parts_match(&parts, path)
}

/// Extract route-path string values assigned in a class or fallback block:
/// the value assigned to `url =` plus any static entries in an
/// `extra_urls = [...]` list or tuple. Handler-body strings are never
/// considered.
///
/// Python applies the same static-only rule as the class-body anchor: the
/// whole RHS is evaluated with no module constants, so a literal fragment of
/// a concatenated or dynamic expression (`url = "/api/real" + suffix`) never
/// anchors. Other languages read the first string literal of the assignment,
/// matching their historical span anchors.
pub(super) fn block_route_paths(block: &str, language: AnchorLanguage) -> Vec<String> {
    let spans = find_string_spans(block, language);
    let mut paths = Vec::new();
    if language == AnchorLanguage::Python {
        if let Some(value) = python_assignment_url_path(block, &spans) {
            paths.push(value);
        }
        paths.extend(python_assignment_extra_url_paths(block, &spans));
        return paths;
    }
    if let Some(value) = assignment_string_value(block, "url", &spans, language) {
        paths.push(value.to_owned());
    }
    for value in assignment_string_list_values(block, "extra_urls", &spans, language) {
        paths.push(value.to_owned());
    }
    paths
}

/// Fully static `url =` value in a Python block (no module constants):
/// the whole RHS must evaluate, mirroring [`python_bare_url_literal`].
pub(super) fn python_assignment_url_path(block: &str, spans: &[StringSpan]) -> Option<String> {
    let empty = PythonConstMap::new();
    let mut start = 0;
    while let Some(rel) = block[start..].find("url") {
        let idx = start + rel;
        let end = idx + "url".len();
        if left_ident_boundary(block, idx)
            && right_ident_boundary(block, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(block, end)
        {
            let stmt_end = python_logical_statement_end(block, eq + 1);
            let expr = block[eq + 1..stmt_end].trim();
            if let Some(value) = eval_python_const_expr(expr, &empty) {
                return Some(value);
            }
        }
        start = next_char_boundary(block, idx);
        if start >= block.len() {
            break;
        }
    }
    None
}

/// Static `extra_urls = [...]` entries in a Python block, mirroring
/// [`python_extra_url_literal_paths`].
pub(super) fn python_assignment_extra_url_paths(block: &str, spans: &[StringSpan]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut start = 0;
    while let Some(rel) = block[start..].find("extra_urls") {
        let idx = start + rel;
        let end = idx + "extra_urls".len();
        if left_ident_boundary(block, idx)
            && right_ident_boundary(block, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(block, end)
        {
            let stmt_end = python_logical_statement_end(block, eq + 1);
            paths.extend(python_extra_url_literal_paths(
                block[eq + 1..stmt_end].trim(),
            ));
        }
        start = next_char_boundary(block, idx);
        if start >= block.len() {
            break;
        }
    }
    paths
}

/// Position of the `=` following an identifier, skipping an optional Python
/// annotation (`url: str = ...`, `url: dict[str, str] = ...`) and whitespace.
pub(super) fn assignment_eq_position(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) == Some(&b':') && bytes.get(i + 1) != Some(&b':') {
        i += 1;
        let mut depth = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b'=' if depth == 0 && bytes.get(i + 1) != Some(&b'=') => return Some(i),
                _ => {}
            }
            i += 1;
        }
        return None;
    }
    (bytes.get(i) == Some(&b'=') && bytes.get(i + 1) != Some(&b'=')).then_some(i)
}

/// Find the string literal value assigned to `ident = "..."` (or
/// `ident: annotation = "..."`) outside strings.
pub(super) fn assignment_string_value<'a>(
    text: &'a str,
    ident: &str,
    spans: &[StringSpan],
    language: AnchorLanguage,
) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        if left_ident_boundary(text, idx)
            && right_ident_boundary(text, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(text, end)
        {
            let mut i = eq + 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if let Some((value, _)) = string_literal_at(text, i, language) {
                return Some(value);
            }
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    None
}

/// Find string literal entries in an `ident = [ "..." , ... ]` list or
/// `ident = ( "...", )` tuple outside strings.
pub(super) fn assignment_string_list_values<'a>(
    text: &'a str,
    ident: &str,
    spans: &[StringSpan],
    language: AnchorLanguage,
) -> Vec<&'a str> {
    let mut values = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        if left_ident_boundary(text, idx)
            && right_ident_boundary(text, end)
            && !occurrence_in_string(spans, idx, end)
            && let Some(eq) = assignment_eq_position(text, end)
        {
            let mut i = eq + 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let close_delim = match bytes.get(i) {
                Some(b'[') => Some(b']'),
                Some(b'(') => Some(b')'),
                _ => None,
            };
            if let Some(close_delim) = close_delim {
                let mut j = i + 1;
                while j < bytes.len() {
                    if bytes[j] == close_delim {
                        break;
                    }
                    if let Some((value, after)) = string_literal_at(text, j, language) {
                        values.push(value);
                        j = after;
                        continue;
                    }
                    j = next_char_boundary(text, j);
                }
            }
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    values
}

/// Fallback for spans with no `.route(...)` declarations and no `class ...:`
/// headers: require path and handler definition in the same contiguous
/// indentation block, and fail closed when the span carries multiple
/// route-path assignments (ambiguous multi-view content).
pub(super) fn fallback_operation_matches(
    text: &str,
    method: &str,
    path: &str,
    language: AnchorLanguage,
) -> bool {
    if count_url_assignments(text, language) > 1 || count_assigned_path_literals(text, language) > 1
    {
        return false;
    }
    let blocks = indentation_block_slices(text);
    if blocks.is_empty() {
        return false;
    }
    blocks.iter().any(|block| {
        block_route_paths(block, language)
            .iter()
            .any(|candidate| candidate == path)
            && handler_definition_matches(block, method, language)
    })
}

/// Count `url = ...` assignments outside string literals.
pub(super) fn count_url_assignments(text: &str, language: AnchorLanguage) -> usize {
    let spans = find_string_spans(text, language);
    let mut count = 0;
    let mut start = 0;
    while let Some(rel) = text[start..].find("url") {
        let idx = start + rel;
        let end = idx + "url".len();
        if left_ident_boundary(text, idx)
            && right_ident_boundary(text, end)
            && !occurrence_in_string(&spans, idx, end)
            && assignment_eq_position(text, end).is_some()
        {
            count += 1;
        }
        start = next_char_boundary(text, idx);
        if start >= text.len() {
            break;
        }
    }
    count
}

/// Count string literals starting with `/` that are directly assigned with `=`.
pub(super) fn count_assigned_path_literals(text: &str, language: AnchorLanguage) -> usize {
    let spans = find_string_spans(text, language);
    let bytes = text.as_bytes();
    let mut count = 0;
    for span in &spans {
        if !text[span.content_start..span.content_end].starts_with('/') {
            continue;
        }
        let Some(quote_idx) = span.content_start.checked_sub(1) else {
            continue;
        };
        let mut i = quote_idx;
        while i > 0 && bytes[i - 1].is_ascii_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let eq = i - 1;
            if bytes[eq] == b'=' && (eq == 0 || !matches!(bytes[eq - 1], b'=' | b'!' | b'<' | b'>'))
            {
                count += 1;
            }
        }
    }
    count
}

/// Split comment-stripped text into contiguous indentation blocks: blank lines
/// stay inside the open block, nested lines extend the block, and a dedent to
/// a shallower indentation starts a new block.
pub(super) fn indentation_block_slices(text: &str) -> Vec<&str> {
    let lines = line_ranges(text);
    let mut blocks = Vec::new();
    let mut block_start: Option<usize> = None;
    let mut block_end = 0usize;
    let mut prev_indent: Option<usize> = None;
    for &(start, end) in &lines {
        let line = &text[start..end];
        if line.trim().is_empty() {
            continue;
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some(prev) = prev_indent
            && indent < prev
            && let Some(bs) = block_start
        {
            blocks.push(&text[bs..block_end]);
            block_start = Some(start);
        } else if block_start.is_none() {
            block_start = Some(start);
        }
        block_end = end;
        prev_indent = Some(indent);
    }
    if let Some(bs) = block_start {
        blocks.push(&text[bs..block_end]);
    }
    blocks
}

/// Extract balanced `.route(...)` declaration slices from comment-stripped
/// text. `.route` tokens inside quoted string literals are ignored,
/// parentheses inside quoted strings are ignored, and malformed declarations
/// whose `(` never closes are discarded (fail closed) rather than extended to
/// the end of the span.
pub(super) fn route_declaration_slices(text: &str, language: AnchorLanguage) -> Vec<&str> {
    let mut slices = Vec::new();
    let bytes = text.as_bytes();
    let strings = find_string_spans(text, language);
    let mut search = 0;
    while search < text.len() {
        let Some(rel) = text[search..].find(".route") else {
            break;
        };
        let start = search + rel;
        let token_end = start + ".route".len();
        if occurrence_in_string(&strings, start, token_end) {
            search = next_char_boundary(text, start);
            continue;
        }
        let mut open = token_end;
        while open < bytes.len() && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if bytes.get(open) == Some(&b'(') {
            let Some(close) = matching_paren(text, open, language) else {
                // Malformed declaration: discard it and keep scanning.
                search = open + 1;
                continue;
            };
            let end = close + 1;
            slices.push(&text[start..end]);
            search = end;
        } else {
            search = token_end;
        }
    }
    slices
}

/// Byte index of the `)` matching the `(` at `open_idx`.
///
/// Quoted literals are skipped using the language-aware scanner: Rust raw
/// strings/char literals and double-quoted strings are skipped, lifetimes are
/// ordinary characters; Python single-quoted strings are skipped whole.
/// Unterminated double/raw strings fail closed (`None`).
pub(super) fn matching_paren(
    text: &str,
    open_idx: usize,
    language: AnchorLanguage,
) -> Option<usize> {
    if language == AnchorLanguage::JavaScript {
        return js_matching_paren(text, open_idx);
    }
    if language == AnchorLanguage::Go {
        return go_matching_paren(text, open_idx);
    }
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        if let AnchorLanguage::Other(family) = language
            && lexical::string_span_at(family, text, i).is_some()
        {
            i = closed_literal_at(text, i, family)?.1;
            continue;
        }
        if language == AnchorLanguage::Rust
            && let Some((content_start, hashes)) = rust_raw_string_prefix(text, i)
        {
            let (_, after_end) = find_raw_string_close(text, content_start, hashes)?;
            i = after_end;
            continue;
        }
        if language == AnchorLanguage::Rust
            && bytes[i] == b'/'
            && matches!(bytes.get(i + 1), Some(b'/' | b'*'))
        {
            i = skip_rust_trivia(text, i, bytes.len());
            continue;
        }
        match bytes[i] {
            b'"' => {
                let close = closing_double_quote(text, i + 1)?;
                i = close + 1;
                continue;
            }
            b'\'' => {
                if let Some(close) = closing_single_quote_on_line(text, i + 1, language) {
                    i = close + 1;
                    continue;
                }
            }
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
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

/// Whether a `.route(...)` declaration contains a top-level method expression
/// for `method`: the method token must be outside strings and at paren depth 1
/// inside the declaration (so chained `.post(` after `get(...)` counts, while
/// calls inside handler closures/bodies at deeper depth do not).
pub(super) fn route_declaration_method_matches(
    declaration: &str,
    method: &str,
    language: AnchorLanguage,
) -> bool {
    if method.is_empty() {
        return false;
    }
    let Some(open) = declaration.find('(') else {
        return false;
    };
    let bytes = declaration.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(after) = skip_string_literal_at(declaration, i, language) {
            i = after;
            continue;
        }
        // Rust comments are trivia: a quote, `#` or `//` inside one is not
        // code and must not mask the method expression after it.
        if language == AnchorLanguage::Rust
            && bytes[i] == b'/'
            && matches!(bytes.get(i + 1), Some(b'/' | b'*'))
        {
            i = skip_rust_trivia(declaration, i, bytes.len());
            continue;
        }
        match bytes[i] {
            b'(' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth == 1 && method_token_at(declaration, i, method) {
            return true;
        }
        i = next_char_boundary(declaration, i);
    }
    false
}

/// Whether a Python class/fallback block defines a handler for `method`:
/// `def get(`, `async def post(`, etc. Arbitrary calls in handler bodies
/// (`post(event)`) do not count.
pub(super) fn handler_definition_matches(
    block: &str,
    method: &str,
    language: AnchorLanguage,
) -> bool {
    if method.is_empty() {
        return false;
    }
    let spans = find_string_spans(block, language);
    let lower_text = block.to_ascii_lowercase();
    let lower_method = method.to_ascii_lowercase();
    let mut start = 0;
    while let Some(rel) = lower_text[start..].find(&lower_method) {
        let idx = start + rel;
        let end = idx + lower_method.len();
        if !occurrence_in_string(&spans, idx, end)
            && method_token_at(block, idx, method)
            && preceded_by_def_keyword(block, idx)
        {
            return true;
        }
        start = next_char_boundary(&lower_text, idx);
        if start >= lower_text.len() {
            break;
        }
    }
    false
}

/// Whether the method token at `idx` has token boundaries and call/turbofish
/// syntax (`(` or `::<` after optional whitespace).
pub(super) fn method_token_at(text: &str, idx: usize, method: &str) -> bool {
    let end = idx + method.len();
    let Some(slice) = text.get(idx..end) else {
        return false;
    };
    if !slice.eq_ignore_ascii_case(method) {
        return false;
    }
    let is_boundary = |ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '/');
    let left_ok = text[..idx].chars().next_back().is_none_or(is_boundary);
    let right_ok = text[end..].chars().next().is_none_or(is_boundary);
    left_ok && right_ok && has_method_call_syntax(text, end)
}

/// Whether the identifier ending at `idx` is immediately preceded (ignoring
/// ASCII whitespace) by the `def` keyword.
pub(super) fn preceded_by_def_keyword(text: &str, idx: usize) -> bool {
    let bytes = text.as_bytes();
    let mut i = idx;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let end = i;
    while i > 0 && is_ident_byte(bytes[i - 1]) {
        i -= 1;
    }
    i < end && &text[i..end] == "def" && left_ident_boundary(text, i)
}

/// Extract Python `class ...:` indentation-scoped blocks from comment-stripped
/// text. A block runs from the `class` line through the last non-blank line
/// indented deeper than the `class` line.
pub(super) fn class_block_slices(text: &str) -> Vec<&str> {
    python_class_blocks(text)
        .into_iter()
        .map(|block| block.text)
        .collect()
}

pub(super) fn line_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push((start, idx));
            start = idx + 1;
        }
    }
    if start <= text.len() {
        ranges.push((start, text.len()));
    }
    ranges
}
