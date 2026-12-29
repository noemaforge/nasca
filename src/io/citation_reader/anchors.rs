use super::*;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::fragment::{Constraint, ParameterLocation};
use crate::core::lexical::Family;
use crate::core::param_source::{self, HeaderUse, Syntax};
use crate::core::route_anchor::LiteralSpan;
use crate::core::value_source::{self, Language};

/// Rule-5 anchor for fields, parameters, headers and `$ref` targets.
///
/// Identifier-boundary matching (`\b<name>\b` semantics over Unicode
/// alphanumeric characters and `_`, without a regex crate) is applied to code
/// occurrences outside string literals, so identifiers mentioned only inside
/// ordinary strings (`error!("id")`, log messages) never anchor a field.
/// Inside string literals, a name matches only in explicit serialization
/// positions:
///
/// - dict/JSON key position: `"<name>"` / `'<name>'` followed by `:`; or
/// - Rust `serde` wire-name attribute context: `#[serde(rename = "<name>")]`,
///   `#[serde(tag = "<name>")]`, or `#[serde(content = "<name>")]`
///   (preserved by rule 4's comment stripping); or
/// - Go struct-tag position: `json:"<name>"` / `json:"<name>,omitempty"`
///   inside a raw-string tag; or
/// - Pydantic field alias position: `alias="<name>"` as a keyword argument of
///   a `Field`/`Query`/`Path`/`Header`/`Cookie`/`Body`/`Form`/`File` call.
#[must_use]
pub fn identifier_anchor_matches(text: &str, name: &str) -> bool {
    identifier_anchor_matches_in(text, name, AnchorLanguage::Rust)
}

/// Language-aware [`identifier_anchor_matches`].
#[must_use]
pub fn identifier_anchor_matches_in(text: &str, name: &str, language: AnchorLanguage) -> bool {
    if name.is_empty() {
        return false;
    }
    let strings = find_string_spans(text, language);
    contains_identifier_outside_strings(text, name, &strings, language)
        || contains_serde_wire_name(text, name)
        || contains_quoted_key(text, name, &strings)
        || (language == AnchorLanguage::Go && contains_go_parameter_lookup(text, name, &strings))
        || (language == AnchorLanguage::Go && contains_go_json_tag_wire_name(text, name, &strings))
        || (language == AnchorLanguage::Python
            && contains_python_alias_wire_name(text, name, &strings))
}

/// Whether `text` anchors the parameter `name` in `location`, where
/// `identifier` is what the older rule says of the same text. In a language
/// whose lookups are not known, that answer stands.
#[must_use]
pub fn parameter_anchor_matches_in(
    text: &str,
    name: &str,
    location: ParameterLocation,
    identifier: bool,
    language: AnchorLanguage,
) -> bool {
    let Some(syntax) = lookup_syntax(language) else {
        return identifier;
    };
    if name.is_empty() {
        return false;
    }
    if language == AnchorLanguage::Go
        && location == ParameterLocation::Header
        && go_stdlib_request_header_anchor(text, name)
    {
        return true;
    }
    let literals = literal_spans(text, language);
    let base = param_source::anchors(syntax, text, &literals, name, location, identifier);
    if location == ParameterLocation::Cookie && !base {
        return param_source::cookie_anchors(syntax, text, &literals, name, false);
    }
    base
}

/// Whether `text` anchors a cookie parameter `name`, resolving constant and
/// default-field bindings through `extra` (issue #232).
pub(super) fn cookie_parameter_anchor_matches_with(
    text: &str,
    name: &str,
    identifier: bool,
    language: AnchorLanguage,
    extra: &param_source::ExtractedBindings,
) -> bool {
    let Some(syntax) = lookup_syntax(language) else {
        return identifier;
    };
    if name.is_empty() {
        return false;
    }
    let literals = literal_spans(text, language);
    let base = param_source::anchors(
        syntax,
        text,
        &literals,
        name,
        ParameterLocation::Cookie,
        identifier,
    );
    if base {
        return true;
    }
    let mut merged = param_source::ExtractedBindings::extract(syntax, text, &literals);
    merged.merge(extra.clone());
    let bindings = merged.into_bindings();
    param_source::cookie_anchors_with(syntax, text, &literals, name, false, &bindings)
}

/// Whether `text` has a call that reads cookie `name`, where `other` is what
/// the older rule says of the same text.
pub(super) fn cookie_anchor_matches_in(
    text: &str,
    name: &str,
    other: bool,
    language: AnchorLanguage,
) -> bool {
    if other || name.is_empty() {
        return other;
    }
    lookup_syntax(language).is_some_and(|syntax| {
        let literals = literal_spans(text, language);
        param_source::cookie_anchors(syntax, text, &literals, name, other)
    })
}

/// Like [`cookie_anchor_matches_in`], merging repo-confined constant/default
/// bindings extracted from the cited file, same-package siblings, and
/// referenced packages (issue #232).
pub(super) fn cookie_anchor_matches_with(
    text: &str,
    name: &str,
    other: bool,
    language: AnchorLanguage,
    extra: &param_source::ExtractedBindings,
) -> bool {
    if other || name.is_empty() {
        return other;
    }
    lookup_syntax(language).is_some_and(|syntax| {
        let literals = literal_spans(text, language);
        let mut merged = param_source::ExtractedBindings::extract(syntax, text, &literals);
        merged.merge(extra.clone());
        let bindings = merged.into_bindings();
        param_source::cookie_anchors_with(syntax, text, &literals, name, other, &bindings)
    })
}

/// Whether `text` has a call that sets or reads the header `name`, where
/// `other` is what the older rule says of the same text.
pub(super) fn header_anchor_matches_in(
    text: &str,
    name: &str,
    header_use: HeaderUse,
    other: bool,
    language: AnchorLanguage,
) -> bool {
    if other || name.is_empty() {
        return other;
    }
    if language == AnchorLanguage::Go
        && header_use == HeaderUse::Set
        && go_stdlib_response_header_anchor(text, name)
    {
        return true;
    }
    lookup_syntax(language).is_some_and(|syntax| {
        let literals = literal_spans(text, language);
        param_source::header_anchors(syntax, text, &literals, name, header_use, other)
    })
}

/// Like [`header_anchor_matches_in`], merging repo-confined constant/default
/// bindings extracted from the cited file, same-package siblings, and
/// referenced packages (issue #211).
pub(super) fn header_anchor_matches_with(
    text: &str,
    name: &str,
    header_use: HeaderUse,
    other: bool,
    language: AnchorLanguage,
    extra: &param_source::ExtractedBindings,
) -> bool {
    if other || name.is_empty() {
        return other;
    }
    if language == AnchorLanguage::Go
        && header_use == HeaderUse::Set
        && go_stdlib_response_header_anchor(text, name)
    {
        return true;
    }
    lookup_syntax(language).is_some_and(|syntax| {
        let literals = literal_spans(text, language);
        let mut merged = param_source::ExtractedBindings::extract(syntax, text, &literals);
        merged.merge(extra.clone());
        let bindings = merged.into_bindings();
        param_source::header_anchors_with(
            syntax, text, &literals, name, header_use, other, &bindings,
        )
    })
}

/// Bounds for repo-confined header-constant resolution (issue #211).
pub(super) const MAX_HEADER_BINDING_FILES: usize = 32;
pub(super) const MAX_HEADER_BINDING_BYTES: usize = 512 * 1024;
pub(super) const MAX_HEADER_BINDING_PARENT_LEVELS: usize = 4;

pub(super) fn is_test_source_file(file_name: &str) -> bool {
    file_name.ends_with("_test.go")
        || file_name.ends_with("_tests.blood")
        || file_name.ends_with("_test.blood")
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_test.py")
        || file_name.starts_with("test_")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
}

/// Extract declared Blood `namespace a.b.c` names from comment-stripped text.
pub(super) fn blood_declared_namespace(text: &str) -> Option<&str> {
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("namespace ") {
            let ns = rest.split_whitespace().next().unwrap_or("");
            if !ns.is_empty()
                && ns
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
            {
                return Some(ns);
            }
        }
    }
    None
}

/// Collect dotted package prefixes (e.g. `keel.gate`, `keel.gate.http`) that
/// appear in qualified references inside comment-stripped Blood text.
pub(super) fn blood_referenced_prefixes(text: &str) -> BTreeSet<String> {
    let mut prefixes = BTreeSet::new();
    let bytes = text.as_bytes();
    let is_id = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_id(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        let mut parts: Vec<&str> = Vec::new();
        while i < bytes.len() {
            let pstart = i;
            while i < bytes.len() && is_id(bytes[i]) {
                i += 1;
            }
            if i == pstart {
                break;
            }
            parts.push(&text[pstart..i]);
            if i < bytes.len() && bytes[i] == b'.' && bytes.get(i + 1).is_some_and(|&b| is_id(b)) {
                i += 1;
            } else {
                break;
            }
        }
        // Only record chains with at least 2 segments, adding all proper
        // prefixes of length >= 2 (and skipping the declared namespace line).
        if parts.len() >= 2 {
            let line_start = text[..start].rfind('\n').map_or(0, |pos| pos + 1);
            if text[line_start..start]
                .trim_start()
                .starts_with("namespace")
            {
                continue;
            }
            for len in 2..parts.len() {
                prefixes.insert(parts[..len].join("."));
            }
        }
        if i == start {
            i += 1;
        }
    }
    prefixes
}

/// Collect Go import path strings from comment-stripped Go source.
pub(super) fn go_import_paths(text: &str) -> BTreeSet<String> {
    let mut imports = BTreeSet::new();
    let mut in_block = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("import (") || trimmed == "import(" {
            in_block = true;
            continue;
        }
        if in_block {
            if trimmed.starts_with(')') {
                in_block = false;
                continue;
            }
            if let Some(path) = extract_quoted_go_import(trimmed) {
                imports.insert(path);
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("import ")
            && let Some(path) = extract_quoted_go_import(rest.trim())
        {
            imports.insert(path);
        }
    }
    imports
}

pub(super) fn extract_quoted_go_import(line: &str) -> Option<String> {
    let start = line.find('"')? + 1;
    let end = start + line[start..].find('"')?;
    let path = &line[start..end];
    (!path.is_empty() && !path.contains("..")).then(|| path.to_owned())
}

/// List non-test regular files with extension `ext` directly inside `rel_dir`
/// (repo-relative), sorted deterministically. Never returns escaping paths.
pub(super) fn list_same_ext_siblings(repo_root: &Path, rel_dir: &Path, ext: &str) -> Vec<String> {
    let abs_dir = if rel_dir.as_os_str().is_empty() {
        repo_root.to_path_buf()
    } else {
        repo_root.join(rel_dir)
    };
    let Ok(canonical_dir) = fs::canonicalize(&abs_dir) else {
        return Vec::new();
    };
    if !canonical_dir.starts_with(repo_root) || !canonical_dir.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&canonical_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if is_test_source_file(name_str) {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(OsStr::to_str) != Some(ext) {
            continue;
        }
        let rel = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(name_str)
        } else {
            rel_dir.join(name_str)
        };
        if let Some(rel_str) = rel.to_str() {
            files.push(rel_str.replace('\\', "/"));
        }
    }
    files.sort();
    files
}

/// Whether `text` shows an allowed value, a bound or a pattern of the element
/// that is called one of `names`.
pub(super) fn constraint_anchor_matches_in(
    text: &str,
    constraint: &Constraint,
    names: &[String],
    language: AnchorLanguage,
) -> bool {
    let literals = literal_spans(text, language);
    let language = value_language(language);
    match constraint {
        Constraint::Value(value) => value_source::value_anchors(language, text, &literals, value),
        Constraint::Pattern(pattern) => {
            value_source::pattern_anchors(language, text, &literals, pattern)
        }
        Constraint::Bound(bound, value) => {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            value_source::bound_anchors(language, text, &literals, &names, *bound, value)
        }
    }
}

/// The language as [`crate::core::value_source`] knows it.
pub(super) const fn value_language(language: AnchorLanguage) -> Language {
    match language {
        AnchorLanguage::Rust => Language::Rust,
        AnchorLanguage::Python => Language::Python,
        AnchorLanguage::JavaScript => Language::JavaScript,
        AnchorLanguage::Go => Language::Go,
        AnchorLanguage::Other(Family::CLike) => Language::Java,
        AnchorLanguage::Other(Family::CNested) => Language::Kotlin,
        AnchorLanguage::Other(Family::Csharp) => Language::Csharp,
        AnchorLanguage::Other(Family::Swift) => Language::Swift,
        AnchorLanguage::Other(Family::Php) => Language::Php,
        AnchorLanguage::Other(Family::Ruby) => Language::Ruby,
        AnchorLanguage::Other(_) => Language::Other,
    }
}

/// The language as [`crate::core::param_source`] knows it.
pub(super) const fn lookup_syntax(language: AnchorLanguage) -> Option<Syntax> {
    Some(match language {
        AnchorLanguage::Rust => Syntax::Rust,
        AnchorLanguage::Python => Syntax::Python,
        AnchorLanguage::JavaScript => Syntax::JavaScript,
        AnchorLanguage::Go => Syntax::Go,
        AnchorLanguage::Other(Family::CLike) => Syntax::Java,
        AnchorLanguage::Other(Family::CNested) => Syntax::Kotlin,
        AnchorLanguage::Other(Family::Csharp) => Syntax::Csharp,
        AnchorLanguage::Other(Family::Php) => Syntax::Php,
        AnchorLanguage::Other(Family::Ruby) => Syntax::Ruby,
        AnchorLanguage::Other(Family::Blood) => Syntax::Blood,
        AnchorLanguage::Other(_) => return None,
    })
}

pub(super) fn literal_spans(text: &str, language: AnchorLanguage) -> Vec<LiteralSpan> {
    find_string_spans(text, language)
        .iter()
        .map(|span| literal_span(text, *span))
        .collect()
}

/// Match a plain identifier outside string literals, without the serialization
/// and quoted-key exceptions used by element anchors. The input should already
/// have comments removed (for example by [`anchor_text_for_span`]).
#[must_use]
pub fn identifier_occurs_in_code(text: &str, name: &str, language: AnchorLanguage) -> bool {
    let strings = find_string_spans(text, language);
    contains_identifier_outside_strings(text, name, &strings, language)
}

/// Go parameter lookup in a string position: `URLParam(r, "id")`,
/// `r.PathValue("id")`, `Vars(r)["id"]`, `r.URL.Query().Get("q")`,
/// `r.Header.Get("X-Token")`, `r.FormValue("f")`.
///
/// This is the Go analogue of a serialization rename: the parameter name is
/// code evidence only when the literal is the lookup key of a recognized
/// router/request accessor. Arbitrary strings mentioning the name still never
/// anchor.
pub(super) fn contains_go_parameter_lookup(text: &str, name: &str, spans: &[StringSpan]) -> bool {
    if name.is_empty() {
        return false;
    }
    spans.iter().any(|span| {
        (span.quote == b'"' || span.quote == b'`')
            && &text[span.content_start..span.content_end] == name
            && {
                let before = &text[..span.content_start.saturating_sub(1)];
                let callee = enclosing_callee(before, spans).unwrap_or("");
                match callee {
                    "URLParam" | "PathValue" | "FormValue" | "PostFormValue" => true,
                    "Get" => {
                        before.contains("Query()")
                            || before.contains("Header")
                            || before.contains("Form")
                    }
                    _ => false,
                }
            }
    })
}

/// Rust hand-parsed `key=value` lookup: `kv.strip_prefix("max=")`.
///
/// Handlers that take axum's `RawQuery` split the query string themselves, so
/// the wire name exists only inside this literal. It anchors a *parameter*
/// (never a schema field) when the whole literal is `<name>=` and it is the
/// sole argument of a `.strip_prefix(...)` method call. Any other string that
/// mentions the name still never anchors.
pub(super) fn contains_rust_key_value_lookup(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    find_string_spans(text, AnchorLanguage::Rust)
        .iter()
        .any(|span| {
            let is_key = span.quote == b'"'
                && text[span.content_start..span.content_end].strip_suffix('=') == Some(name);
            if !is_key {
                return false;
            }
            let receiver = text[..span.content_start]
                .strip_suffix('"')
                .and_then(|before| before.trim_end().strip_suffix('('))
                .and_then(|before| before.trim_end().strip_suffix("strip_prefix"))
                .is_some_and(|before| before.trim_end().ends_with('.'));
            let sole_argument = text[span.content_end..]
                .strip_prefix('"')
                .map(str::trim_start)
                .map(|after| after.strip_prefix(',').map_or(after, str::trim_start))
                .is_some_and(|after| after.starts_with(')'));
            receiver && sole_argument
        })
}

/// Identifier of the call/index whose opening delimiter encloses the end of
/// `text`: `URLParam(r, ` -> `URLParam`, `r.PathValue(` -> `PathValue`.
/// String literals are skipped so delimiters inside them (`"a ( b"`) are not
/// mistaken for the enclosing call's delimiters.
pub(super) fn enclosing_callee<'a>(text: &'a str, spans: &[StringSpan]) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if let Some(span) = spans
            .iter()
            .find(|span| i >= span.content_start.saturating_sub(1) && i <= span.content_end)
        {
            i = span.content_start.saturating_sub(1);
            continue;
        }
        match bytes[i] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth == 0 {
                    let mut start = i;
                    while start > 0 && bytes[start - 1].is_ascii_whitespace() {
                        start -= 1;
                    }
                    let end = start;
                    while start > 0 && is_ident_byte(bytes[start - 1]) {
                        start -= 1;
                    }
                    return (start < end).then(|| &text[start..end]);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// Rule-5 anchor for [`ElementKind::StatusCode`].
///
/// Numeric literals, adapter status symbols and implicit-OK markers are only
/// matched outside string literals, so status text inside ordinary strings
/// (`"404 not found"`, `"StatusCode::NOT_FOUND"`, `"Json("`) never anchors.
///
/// - `200`: explicit numeric literal `200`, an adapter status symbol for 200
///   (e.g. `StatusCode::OK`), or any adapter implicit-OK marker (`Json(`,
///   `self.json(`, `IntoResponse`, ...).
/// - Any other code: explicit numeric literal or an adapter-declared status
///   symbol for that exact code. Implicit-OK markers are never accepted for
///   non-200 codes.
#[must_use]
pub fn status_code_anchor_matches(text: &str, code: u16, rules: &AnchorRules<'_>) -> bool {
    status_code_anchor_matches_in(text, code, rules, AnchorLanguage::Rust)
}

/// Language-aware [`status_code_anchor_matches`].
#[must_use]
pub fn status_code_anchor_matches_in(
    text: &str,
    code: u16,
    rules: &AnchorRules<'_>,
    language: AnchorLanguage,
) -> bool {
    if contains_number_literal(text, code, language) {
        return true;
    }
    for symbol in rules.status_symbols(code) {
        if contains_bounded_token(text, symbol, language) {
            return true;
        }
    }
    if language == AnchorLanguage::Other(Family::Blood) && blood_response_has_status(text, code) {
        return true;
    }
    if language == AnchorLanguage::Go && go_stdlib_status_anchor(text, code) {
        return true;
    }
    if code == 200 {
        for marker in rules.implicit_ok_markers() {
            if implicit_ok_marker_applies(marker, language)
                && contains_bounded_token(text, marker, language)
            {
                return true;
            }
        }
    }
    false
}

/// The functions of Blood's `pkg/http` that make a response with one status. The
/// others take the status, so it is in the call.
pub(super) const BLOOD_RESPONSES: [(&str, &str, u16); 8] = [
    ("ResponseHead", "ok", 200),
    ("ResponseHead", "sse", 200),
    ("Response", "ok", 200),
    ("With", "ok", 200),
    ("With", "created", 201),
    ("Response", "no_content", 204),
    ("Response", "wrong_method", 405),
    ("Response", "wrong_method_json", 405),
];

/// Whether Blood code calls one of [`BLOOD_RESPONSES`] with this status by its
/// full name, as in `http.ResponseHead.ok()`. In Blood `.ok()` alone turns a
/// `Result` into an `Option`.
pub(super) fn blood_response_has_status(text: &str, code: u16) -> bool {
    let language = AnchorLanguage::Other(Family::Blood);
    let spans = find_string_spans(text, language);
    // The name after the `.` at `at`: where it starts and ends.
    let member = |at: usize| {
        let rest = text[at..].trim_start().strip_prefix('.')?.trim_start();
        let len = rest
            .find(|c| !is_ident_char_in(c, language))
            .unwrap_or(rest.len());
        let start = text.len() - rest.len();
        Some((start, start + len))
    };
    text.match_indices("http").any(|(at, http)| {
        let end = at + http.len();
        if !left_ident_boundary_in(text, at, language)
            || text[..at].trim_end().ends_with('.')
            || occurrence_in_string(&spans, at, end)
        {
            return false;
        }
        let Some((owner_at, owner_end)) = member(end) else {
            return false;
        };
        let Some((name_at, name_end)) = member(owner_end) else {
            return false;
        };
        let (owner, name) = (&text[owner_at..owner_end], &text[name_at..name_end]);
        BLOOD_RESPONSES.contains(&(owner, name, code))
            && opens_blood_call(&text[name_end..])
            // `http.With.ok(body).with_status(202)`, and also
            // `http.With.with_status(http.With.ok(body), 202)`.
            && !(owner == "With" && contains_bounded_token(text, "with_status", language))
    })
}

/// Whether `text` starts with the `(` of a call, after any type arguments.
pub(super) fn opens_blood_call(text: &str) -> bool {
    let text = text.trim_start();
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '<' => depth += 1,
            '>' if depth == 1 => return text[at + 1..].trim_start().starts_with('('),
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => return c == '(',
            '{' | '}' | ';' | '"' => return false,
            _ => {}
        }
    }
    false
}

/// The bare `return ` statement is Python return-position evidence
/// (FastAPI's default 200 success response); it is not a response-body marker
/// in Rust or JavaScript, where `return` appears in unrelated handlers.
pub const PYTHON_RETURN_MARKER: &str = "return ";

/// Whether an adapter-declared implicit-OK marker applies to `language`.
///
/// Call and shape markers (`Json(`, `res.json(`, `JSONResponse(`, ...) apply in
/// every language; the bare [`PYTHON_RETURN_MARKER`] applies only to Python.
#[must_use]
pub fn implicit_ok_marker_applies(marker: &str, language: AnchorLanguage) -> bool {
    marker != PYTHON_RETURN_MARKER || language == AnchorLanguage::Python
}

/// Rule-5 anchor for [`ElementKind::Security`]: token presence of an auth
/// guard (`require_*`, `authenticate`, `auth_guard`, `check_auth`,
/// `verify_auth`), a `middleware` call, or a `requires_auth` declaration.
///
/// Occurrences inside ordinary string literals are ignored, so log/error
/// messages mentioning `requires_auth` or `authenticate` never anchor.
#[must_use]
pub fn security_anchor_matches(text: &str) -> bool {
    security_anchor_matches_in(text, AnchorLanguage::Rust)
}

/// Language-aware [`security_anchor_matches`].
#[must_use]
pub fn security_anchor_matches_in(text: &str, language: AnchorLanguage) -> bool {
    if contains_bounded_token(text, "requires_auth", language)
        || contains_bounded_token(text, "middleware", language)
        || contains_bounded_token(text, "authenticate", language)
        || contains_bounded_token(text, "auth_guard", language)
        || contains_bounded_token(text, "check_auth", language)
        || contains_bounded_token(text, "verify_auth", language)
    {
        return true;
    }
    if language == AnchorLanguage::JavaScript {
        for token in [
            "authMiddleware",
            "requireAuth",
            "requireLogin",
            "authenticateToken",
            "verifyToken",
            "isAuthenticated",
            "passport",
        ] {
            if contains_bounded_token(text, token, language) {
                return true;
            }
        }
    }
    if language == AnchorLanguage::Go {
        for token in [
            "AuthMiddleware",
            "authMiddleware",
            "RequireAuth",
            "requireAuth",
            "ValidateToken",
            "ParseToken",
            "BearerToken",
            "jwtMiddleware",
            "JWTMiddleware",
        ] {
            if contains_bounded_token(text, token, language) {
                return true;
            }
        }
    }
    if matches!(language, AnchorLanguage::Python | AnchorLanguage::Other(_)) {
        for token in [
            "get_current_user",
            "get_current_active_user",
            "get_current_active_superuser",
            "current_user",
            "OAuth2PasswordBearer",
            "HTTPBearer",
            "HTTPBasic",
            "APIKeyHeader",
            "APIKeyQuery",
            "APIKeyCookie",
            "oauth2_scheme",
        ] {
            if contains_bounded_token(text, token, language) {
                return true;
            }
        }
    }
    let spans = find_string_spans(text, language);
    // Any identifier token starting with `require_` (e.g. `require_write_gate`).
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let is_start = bytes[i].is_ascii_alphabetic()
            || bytes[i] == b'_'
            || (language == AnchorLanguage::JavaScript && bytes[i] == b'$');
        if is_start {
            let start = i;
            while i < bytes.len()
                && (is_ident_byte(bytes[i])
                    || (language == AnchorLanguage::JavaScript && bytes[i] == b'$'))
            {
                i += 1;
            }
            if left_ident_boundary_in(text, start, language)
                && text[start..i].starts_with("require_")
                && !occurrence_in_string(&spans, start, i)
            {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}
