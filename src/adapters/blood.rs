//! Blood (`pkg/http` `RouterBuilder`, `@derive(http.Api)`, `@derive(std.Json)`)
//! discovery adapter.
//!
//! # Scope
//!
//! Blood HTTP services declare routes in two ways:
//!
//! - **Imperative `http.RouterBuilder`:**
//!   ```blood
//!   fn routes(mut b: http.RouterBuilder) fails { http.RouteConflict } {
//!       let disk = http.BodyPlan.Worker {}
//!       b.add_with_plan(.Post, "/jobs", Route.Create.index().to_u32(), disk)?
//!       b.add(.Get, "/jobs/{id}", Route.Show.index().to_u32())?
//!   }
//!   ```
//! - **Declarative `@derive(http.Api)` services:**
//!   ```blood
//!   @derive(http.Api)
//!   pub service GateApi {
//!       @http.get(path: "/healthz")
//!       fn healthz() -> http.Response
//!
//!       @http.post(path: "/jobs", status: 202)
//!       @http.request(req)
//!       fn create(req: http.Request) -> http.Response
//!   }
//!   ```
//!
//! Shared schemas are structs annotated with `@derive(... std.Json ...)`,
//! respecting field-level `@std.Json(rename: ..., name: ..., omit_empty, skip,
//! raw: true)` attributes.
//!
//! # Lexical masking
//!
//! Every `.blood` file is masked with the formally modeled Blood scanner
//! ([`crate::core::lexical::scan_text`] with [`Family::Blood`]) and
//! [`crate::core::lexical::string_spans`] before any structural scan, so
//! comments, multiline strings, and raw strings never produce phantom routes or
//! schemas.
//!
//! # Status symbols and implicit-OK markers
//!
//! Both [`FrameworkAdapter::status_symbols`] and
//! [`FrameworkAdapter::implicit_ok_markers`] return empty slices on purpose.
//! [`crate::io::citation_reader`] already checks Blood's fixed-status
//! `pkg/http` constructors (`http.Response.ok`, `http.ResponseHead.ok`,
//! `http.With.created`, ...) with full qualification, call-parenthesis, and
//! `with_status` override checks; exposing bare strings here would bypass
//! those guards.
//!
//! # Test-code exclusion
//!
//! By default `*_tests.blood`, `*_test.blood`, and `.blood` files under
//! `tests/` or `testdata/` directory segments are excluded as
//! [`AdapterExclusion::test_code`]. `DiscoverOptions { include_tests: true }`
//! includes them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, SchemaType, SourceKind, is_valid_route_path};
use crate::core::lexical::{self, Family};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments_in,
};

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterProperty, AdapterRoute, AdapterSchema,
    DiscoverOptions, FrameworkAdapter, GlobPattern, path_template::normalize_path_template,
    route_key,
};

const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_INVALID_URL: &str = "invalid_url";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";

const DYNAMIC_PATH: &str = "/<dynamic-url>";
const INVALID_PATH: &str = "/<invalid-url>";

const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;
const MAX_CONST_FOLD_DEPTH: usize = 16;

/// Directory names skipped by both detection and discovery.
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "scratch",
    "dist",
    "build",
    "__pycache__",
    ".venv",
];

/// Blood (`pkg/http` `RouterBuilder`, `@derive(http.Api)`, `@derive(std.Json)`)
/// discovery adapter.
#[derive(Debug, Default)]
pub struct BloodAdapter;

impl FrameworkAdapter for BloodAdapter {
    fn id(&self) -> &'static str {
        "blood"
    }

    fn detect(&self, repo: &Path) -> bool {
        repo.is_dir() && detect_walk(repo)
    }

    fn discover_with_options(
        &self,
        repo: &Path,
        includes: &[GlobPattern],
        options: DiscoverOptions,
    ) -> Result<AdapterDiscovery, AdapterError> {
        discover_repo(repo, includes, options)
    }

    fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
        // Handled strictly by `blood_response_has_status` in `citation_reader`.
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        // Handled strictly by `blood_response_has_status` in `citation_reader`.
        &[]
    }
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

struct DetectBudget {
    files: usize,
}

impl DetectBudget {
    fn new() -> Self {
        Self {
            files: MAX_DETECT_FILES,
        }
    }

    fn take(&mut self) -> bool {
        if self.files == 0 {
            return false;
        }
        self.files -= 1;
        true
    }

    fn exhausted(&self) -> bool {
        self.files == 0
    }
}

fn detect_walk(dir: &Path) -> bool {
    let mut budget = DetectBudget::new();
    detect_walk_bounded(dir, 0, &mut budget)
}

fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        if budget.exhausted() {
            return false;
        }
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        if should_skip_name(&name) {
            continue;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            if detect_walk_bounded(&path, depth + 1, budget) {
                return true;
            }
            continue;
        }
        if !metadata.is_file() || metadata.len() > MAX_DETECT_FILE_BYTES || !budget.take() {
            continue;
        }
        if name.ends_with(".blood")
            && let Ok(content) = fs::read_to_string(&path)
            && blood_source_looks_http(&content)
        {
            return true;
        }
    }
    false
}

/// Check masked Blood source code for HTTP route declarations or
/// `@derive(std.Json)` paired with `http.` usage.
fn blood_source_looks_http(source: &str) -> bool {
    let raw_lines = split_lines_no_cr(source);
    let line_refs: Vec<&str> = raw_lines.iter().map(String::as_str).collect();
    let scanned_lines = lexical::scan_text(Family::Blood, &line_refs);
    let scanned = scanned_lines.join("\n");
    let code = mask_string_interiors(&scanned);

    if contains_ident(&code, "RouterBuilder") {
        return true;
    }
    let has_http_api = has_derive_containing(&code, &["http", "Api"]);
    if has_http_api {
        return true;
    }
    has_derive_containing(&code, &["std", "Json"]) && contains_dot_prefix(&code, "http")
}

// ---------------------------------------------------------------------------
// File collection
// ---------------------------------------------------------------------------

type CollectedBloodFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_blood_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedBloodFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_blood_repo(
        repo,
        repo,
        includes,
        include_tests,
        &mut out,
        &mut exclusions,
    )?;
    out.sort_by(|left, right| left.0.cmp(&right.0));
    exclusions.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((out, exclusions))
}

fn is_blood_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    file_name.ends_with("_tests.blood")
        || file_name.ends_with("_test.blood")
        || directories
            .iter()
            .any(|seg| matches!(*seg, "tests" | "testdata"))
}

fn walk_blood_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "blood: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "blood: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_name(&name) {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            AdapterError::new(format!(
                "blood: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_blood_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && name.ends_with(".blood") {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_blood_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

// ---------------------------------------------------------------------------
// Line mapping & lexical masking
// ---------------------------------------------------------------------------

fn split_lines_no_cr(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            let mut end = idx;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(source[start..end].to_owned());
            start = idx + 1;
        }
    }
    if start < source.len() {
        let mut end = source.len();
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        lines.push(source[start..end].to_owned());
    }
    lines
}

fn mask_string_interiors(scanned: &str) -> String {
    let spans = lexical::string_spans(Family::Blood, scanned);
    let mut out = scanned.as_bytes().to_vec();
    for span in spans {
        let start = span.content_start.min(out.len());
        let end = span.content_end.min(out.len());
        for byte in &mut out[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    // Safety: we only replaced bytes inside string spans with ASCII spaces.
    String::from_utf8(out).expect("masked Blood source remains valid UTF-8")
}

struct ParsedFile {
    rel: String,
    namespace: Option<String>,
    raw_lines: Vec<String>,
    scanned: String,
    code: String,
    string_spans: Vec<lexical::Span>,
    line_starts: Vec<usize>,
}

impl ParsedFile {
    fn parse(rel: String, source: &str) -> Self {
        let raw_lines = split_lines_no_cr(source);
        let line_refs: Vec<&str> = raw_lines.iter().map(String::as_str).collect();
        let scanned_lines = lexical::scan_text(Family::Blood, &line_refs);
        let scanned = scanned_lines.join("\n");
        let string_spans = lexical::string_spans(Family::Blood, &scanned);

        let mut code_bytes = scanned.as_bytes().to_vec();
        for span in &string_spans {
            let start = span.content_start.min(code_bytes.len());
            let end = span.content_end.min(code_bytes.len());
            for byte in &mut code_bytes[start..end] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
        let code = String::from_utf8(code_bytes).expect("masked Blood source remains valid UTF-8");

        let mut line_starts = Vec::with_capacity(scanned_lines.len());
        let mut offset = 0usize;
        for (idx, line) in scanned_lines.iter().enumerate() {
            line_starts.push(offset);
            offset += line.len();
            if idx + 1 < scanned_lines.len() {
                offset += 1; // '\n'
            }
        }

        let namespace = parse_namespace(&code);
        Self {
            rel,
            namespace,
            raw_lines,
            scanned,
            code,
            string_spans,
            line_starts,
        }
    }

    fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let idx = self.line_starts.partition_point(|start| *start <= offset);
        idx.saturating_sub(1)
            .min(self.raw_lines.len().saturating_sub(1))
    }

    fn citation(&self, start_line: usize, end_line: usize) -> Citation {
        if self.raw_lines.is_empty() {
            return Citation {
                file: self.rel.clone(),
                start_line: 1,
                end_line: 1,
                snippet: String::new(),
            };
        }
        let last = self.raw_lines.len() - 1;
        let start = start_line.min(last);
        let max_end = start + MAX_SPAN_LINE_DIFF as usize;
        let end = end_line.min(max_end).min(last).max(start);
        Citation {
            file: self.rel.clone(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet: self.raw_lines[start..=end].join("\n"),
        }
    }

    fn snippet(&self, start_line: usize, end_line: usize) -> String {
        if self.raw_lines.is_empty() {
            return String::new();
        }
        let last = self.raw_lines.len() - 1;
        let start = start_line.min(last);
        let end = end_line.min(last).max(start);
        self.raw_lines[start..=end].join("\n")
    }

    /// Read a string literal whose opening quote (or `r` prefix) starts at `pos`.
    fn string_literal_at(&self, pos: usize) -> Option<(String, usize)> {
        let bytes = self.code.as_bytes();
        let (quote_pos, is_raw) = if bytes.get(pos) == Some(&b'"') {
            (pos, false)
        } else if bytes.get(pos) == Some(&b'r') && bytes.get(pos + 1) == Some(&b'"') {
            (pos + 1, true)
        } else {
            return None;
        };
        let span = self
            .string_spans
            .iter()
            .find(|span| span.quote == b'"' && span.content_start == quote_pos + 1)?;
        let raw_content = &self.scanned[span.content_start..span.content_end];
        let decoded = if is_raw {
            raw_content.to_owned()
        } else {
            decode_blood_string(raw_content)
        };
        let end = (span.content_end + 1).min(self.scanned.len());
        Some((decoded, end))
    }
}

fn decode_blood_string(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('0') => out.push('\0'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Character / token helpers over masked Blood code
// ---------------------------------------------------------------------------

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn skip_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

fn skip_ws_back(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
        idx -= 1;
    }
    idx
}

fn read_ident(text: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if start >= bytes.len() || !is_ident_start(bytes[start]) {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((&text[start..end], end))
}

fn read_dotted_path(text: &str, start: usize) -> Option<(String, usize)> {
    let (first, mut end) = read_ident(text, start)?;
    let mut path = first.to_owned();
    loop {
        let after_ws = skip_ws(text, end);
        if text.as_bytes().get(after_ws) != Some(&b'.') {
            break;
        }
        let next = skip_ws(text, after_ws + 1);
        let Some((seg, seg_end)) = read_ident(text, next) else {
            break;
        };
        path.push('.');
        path.push_str(seg);
        end = seg_end;
    }
    Some((path, end))
}

fn is_word_boundary_before(text: &str, pos: usize) -> bool {
    pos == 0 || !is_ident_byte(text.as_bytes()[pos - 1])
}

fn is_word_boundary_after(text: &str, end: usize) -> bool {
    end >= text.len() || !is_ident_byte(text.as_bytes()[end])
}

fn contains_ident(code: &str, needle: &str) -> bool {
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find(needle) {
        let start = offset + rel;
        let end = start + needle.len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn contains_dot_prefix(code: &str, prefix: &str) -> bool {
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find(prefix) {
        let start = offset + rel;
        let end = start + prefix.len();
        if is_word_boundary_before(code, start) && code.as_bytes().get(end) == Some(&b'.') {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn find_matching(text: &str, open_pos: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_pos) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    for (idx, byte) in bytes.iter().enumerate().skip(open_pos) {
        if *byte == open {
            depth += 1;
        } else if *byte == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn split_top_level(text: &str, sep: u8) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        match *byte {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => {
                // Skip `=>` arrow.
                if idx == 0 || bytes[idx - 1] != b'=' {
                    angle = angle.saturating_sub(1);
                }
            }
            b if b == sep && paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                parts.push(&text[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= text.len() {
        parts.push(&text[start..]);
    }
    parts
}

fn split_top_level_offsets(text: &str, base: usize, sep: u8) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        match *byte {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => {
                if idx == 0 || bytes[idx - 1] != b'=' {
                    angle = angle.saturating_sub(1);
                }
            }
            b if b == sep && paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                parts.push((base + start, base + idx));
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= text.len() {
        parts.push((base + start, base + text.len()));
    }
    parts
}

fn parse_namespace(code: &str) -> Option<String> {
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("namespace") {
        let start = offset + rel;
        let end = start + "namespace".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            if code[line_start..start].trim().is_empty() {
                let path_start = skip_ws(code, end);
                if let Some((ns, _)) = read_dotted_path(code, path_start) {
                    return Some(ns);
                }
            }
        }
        offset = start + 1;
    }
    None
}

fn has_derive_containing(code: &str, target: &[&str]) -> bool {
    let needle = "@derive";
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find(needle) {
        let start = offset + rel;
        let end = start + needle.len();
        if is_word_boundary_after(code, end) {
            let after = skip_ws(code, end);
            if code.as_bytes().get(after) == Some(&b'(')
                && let Some(close) = find_matching(code, after, b'(', b')')
            {
                let inner = &code[after + 1..close];
                let expected = target.join(".");
                if split_top_level(inner, b',')
                    .iter()
                    .any(|item| item.trim() == expected)
                {
                    return true;
                }
                offset = close + 1;
                continue;
            }
        }
        offset = start + 1;
    }
    false
}

/// Skip optional `pub` / `priv` visibility prefix.
fn skip_visibility(code: &str, mut pos: usize) -> usize {
    loop {
        pos = skip_ws(code, pos);
        if let Some((word, end)) = read_ident(code, pos)
            && matches!(word, "pub" | "priv" | "mut")
        {
            pos = end;
            continue;
        }
        return pos;
    }
}

/// Skip an optional `@name(...)` or `@name` attribute starting at `@`.
fn skip_attribute(code: &str, at: usize) -> Option<usize> {
    if code.as_bytes().get(at) != Some(&b'@') {
        return None;
    }
    let (_, after_path) = read_dotted_path(code, at + 1)?;
    let after_ws = skip_ws(code, after_path);
    if code.as_bytes().get(after_ws) == Some(&b'(') {
        let close = find_matching(code, after_ws, b'(', b')')?;
        Some(close + 1)
    } else {
        Some(after_path)
    }
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum ConstValue {
    Lit(String),
    Expr(String),
}

struct ConstIndex {
    by_file: Vec<HashMap<String, ConstValue>>,
    by_namespace: HashMap<String, HashMap<String, Option<ConstValue>>>,
    global: HashMap<String, Option<ConstValue>>,
}

impl ConstIndex {
    fn collect(files: &[ParsedFile]) -> Self {
        let mut by_file: Vec<HashMap<String, ConstValue>> = Vec::with_capacity(files.len());
        let mut by_namespace: HashMap<String, HashMap<String, Option<ConstValue>>> = HashMap::new();
        let mut global: HashMap<String, Option<ConstValue>> = HashMap::new();

        for file in files {
            let local = scan_file_consts(file);
            for (name, val) in &local {
                if let Some(ns) = &file.namespace {
                    insert_unique(
                        by_namespace.entry(ns.clone()).or_default(),
                        name.clone(),
                        val.clone(),
                    );
                }
                insert_unique(&mut global, name.clone(), val.clone());
            }
            by_file.push(local);
        }

        Self {
            by_file,
            by_namespace,
            global,
        }
    }

    fn resolve_expr(&self, files: &[ParsedFile], file_idx: usize, expr: &str) -> Option<String> {
        let mut visiting = HashSet::new();
        self.fold_expr(files, file_idx, expr.trim(), &mut visiting, 0)
    }

    fn fold_expr(
        &self,
        files: &[ParsedFile],
        file_idx: usize,
        expr: &str,
        visiting: &mut HashSet<String>,
        depth: usize,
    ) -> Option<String> {
        if depth > MAX_CONST_FOLD_DEPTH {
            return None;
        }
        let expr = expr.trim();
        if expr.is_empty() {
            return None;
        }
        // Single string literal (check before splitting on `+` so `"/a+b"` stays intact).
        if let Some(lit) = unquote_blood_literal(expr) {
            return Some(lit);
        }
        let parts = split_plus_outside_quotes(expr);
        if parts.len() > 1 {
            let mut out = String::new();
            for part in parts {
                let piece = self.fold_expr(files, file_idx, part, visiting, depth + 1)?;
                out.push_str(&piece);
            }
            return Some(out);
        }
        // Parenthesized expression.
        if expr.starts_with('(')
            && let Some(close) = find_matching(expr, 0, b'(', b')')
            && close + 1 == expr.len()
        {
            return self.fold_expr(files, file_idx, &expr[1..close], visiting, depth + 1);
        }
        // Identifier or dotted const name.
        let (path, end) = read_dotted_path(expr, 0)?;
        if end != expr.len() {
            return None;
        }
        if !visiting.insert(path.clone()) {
            return None; // cycle
        }
        let result = self
            .lookup_const(files, file_idx, &path)
            .and_then(|val| match val {
                ConstValue::Lit(s) => Some(s),
                ConstValue::Expr(inner) => {
                    self.fold_expr(files, file_idx, &inner, visiting, depth + 1)
                }
            });
        visiting.remove(&path);
        result
    }

    fn lookup_const(
        &self,
        files: &[ParsedFile],
        file_idx: usize,
        path: &str,
    ) -> Option<ConstValue> {
        if let Some((ns, name)) = path.rsplit_once('.') {
            return self
                .by_namespace
                .get(ns)
                .and_then(|map| map.get(name))
                .and_then(Clone::clone);
        }
        if let Some(local) = self.by_file.get(file_idx).and_then(|m| m.get(path)) {
            return Some(local.clone());
        }
        if let Some(ns) = &files[file_idx].namespace
            && let Some(Some(val)) = self.by_namespace.get(ns).and_then(|m| m.get(path))
        {
            return Some(val.clone());
        }
        self.global.get(path).and_then(Clone::clone)
    }
}

fn insert_unique(map: &mut HashMap<String, Option<ConstValue>>, key: String, val: ConstValue) {
    match map.get(&key) {
        None => {
            map.insert(key, Some(val));
        }
        Some(Some(existing)) => {
            let same = match (existing, &val) {
                (ConstValue::Lit(a), ConstValue::Lit(b)) => a == b,
                (ConstValue::Expr(a), ConstValue::Expr(b)) => a == b,
                _ => false,
            };
            if !same {
                map.insert(key, None); // ambiguous
            }
        }
        Some(None) => {}
    }
}

fn split_plus_outside_quotes(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    let mut paren = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_str = false;
            }
            continue;
        }
        match *byte {
            b'"' => in_str = true,
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'+' if paren == 0 => {
                parts.push(&text[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= text.len() {
        parts.push(&text[start..]);
    }
    parts
}

fn unquote_blood_literal(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(inner) = raw.strip_prefix("r\"").and_then(|s| s.strip_suffix('"'))
        && !inner.contains('"')
    {
        return Some(inner.to_owned());
    }
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        // Reject unescaped internal quotes (e.g. `"a" "b"`).
        let bytes = inner.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                return None;
            }
            i += 1;
        }
        return Some(decode_blood_string(inner));
    }
    None
}

fn scan_file_consts(file: &ParsedFile) -> HashMap<String, ConstValue> {
    let mut out = HashMap::new();
    let code = &file.code;
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("const") {
        let start = offset + rel;
        let end = start + "const".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            let prefix = code[line_start..start].trim();
            if prefix.is_empty() || prefix == "pub" || prefix == "priv" {
                let name_start = skip_ws(code, end);
                if let Some((name, after_name)) = read_ident(code, name_start) {
                    let mut pos = skip_ws(code, after_name);
                    if code.as_bytes().get(pos) == Some(&b':') {
                        pos = skip_ws(code, pos + 1);
                        while pos < code.len()
                            && !matches!(code.as_bytes()[pos], b'=' | b'\n' | b';')
                        {
                            pos += 1;
                        }
                    }
                    if code.as_bytes().get(pos) == Some(&b'=') {
                        let rhs_start = skip_ws(code, pos + 1);
                        if let Some((lit, after_lit)) = file.string_literal_at(rhs_start) {
                            let line_end = code[after_lit..]
                                .find('\n')
                                .map_or(code.len(), |p| after_lit + p);
                            if code[after_lit..line_end].trim().is_empty() {
                                out.insert(name.to_owned(), ConstValue::Lit(lit));
                                offset = after_lit;
                                continue;
                            }
                        }
                        let line_end = code[rhs_start..]
                            .find('\n')
                            .map_or(code.len(), |p| rhs_start + p);
                        let raw_rhs = file.scanned[rhs_start..line_end].trim();
                        if !raw_rhs.is_empty() {
                            out.insert(name.to_owned(), ConstValue::Expr(raw_rhs.to_owned()));
                        }
                    }
                }
            }
        }
        offset = start + 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Functions, layers, and Route.of dispatch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FnDecl {
    file_idx: usize,
    name: String,
    layer_service: Option<String>,
    decl_start_line: usize,
    decl_end_line: usize,
    sig_start: usize,
    sig_end: usize,
    body_open: Option<usize>,
    body_close: Option<usize>,
}

#[derive(Debug, Clone)]
struct DispatchTarget {
    file_idx: usize,
    enum_name: String,
    variant: String,
    callees: Vec<String>,
    arm_line: usize,
    arm_end_line: usize,
    arm_start: usize,
    arm_end: usize,
    is_delegation: bool,
}

fn scan_functions_and_layers(file_idx: usize, file: &ParsedFile) -> Vec<FnDecl> {
    let mut fns = Vec::new();
    let code = &file.code;

    // Collect layer body ranges and their service interface name.
    let mut layer_ranges: Vec<(usize, usize, Option<String>)> = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("layer") {
        let start = offset + rel;
        let end = start + "layer".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            let prefix = code[line_start..start].trim();
            if (prefix.is_empty() || matches!(prefix, "pub" | "priv"))
                && let Some((body_open, body_close, service)) = parse_layer_header(code, end)
            {
                layer_ranges.push((body_open, body_close, service));
                offset = end;
                continue;
            }
        }
        offset = start + 1;
    }

    // Collect `fn` declarations across the file (including inside layers).
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("fn") {
        let start = offset + rel;
        let end = start + "fn".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let line_start = code[..start].rfind('\n').map_or(0, |p| p + 1);
            let prefix = code[line_start..start].trim();
            if (prefix.is_empty() || matches!(prefix, "pub" | "priv"))
                && let Some(decl) = parse_fn_decl(file_idx, file, start, end, &layer_ranges)
            {
                fns.push(decl);
                offset = end;
                continue;
            }
        }
        offset = start + 1;
    }

    fns
}

fn parse_layer_header(code: &str, after_kw: usize) -> Option<(usize, usize, Option<String>)> {
    let mut pos = skip_ws(code, after_kw);
    let (_layer_name, after_name) = read_dotted_path(code, pos)?;
    pos = skip_ws(code, after_name);

    // Optional constructor parameter list `(...)`.
    if code.as_bytes().get(pos) == Some(&b'(') {
        let close = find_matching(code, pos, b'(', b')')?;
        pos = skip_ws(code, close + 1);
    }

    // Optional `: ServiceInterface`.
    let service = if code.as_bytes().get(pos) == Some(&b':') {
        pos = skip_ws(code, pos + 1);
        let (svc_path, after_svc) = read_dotted_path(code, pos)?;
        pos = skip_ws(code, after_svc);
        // Strip optional generic args on interface.
        if code.as_bytes().get(pos) == Some(&b'<') {
            let close = find_matching(code, pos, b'<', b'>')?;
            pos = skip_ws(code, close + 1);
        }
        let simple = svc_path.rsplit('.').next().unwrap_or(&svc_path).to_owned();
        Some(simple)
    } else {
        None
    };

    // Skip optional `needs { ... }` / `fails { ... }` clauses before body `{`.
    let body_open = skip_effects_to_body_brace(code, pos)?;
    let body_close = find_matching(code, body_open, b'{', b'}')?;
    Some((body_open, body_close, service))
}

fn skip_effects_to_body_brace(code: &str, mut pos: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    loop {
        pos = skip_ws(code, pos);
        if pos >= bytes.len() {
            return None;
        }
        if bytes[pos] == b'{' {
            return Some(pos);
        }
        if let Some((word, end)) = read_ident(code, pos) {
            if matches!(word, "needs" | "fails" | "where") {
                pos = skip_ws(code, end);
                if bytes.get(pos) == Some(&b'{') {
                    let close = find_matching(code, pos, b'{', b'}')?;
                    pos = close + 1;
                    continue;
                }
            }
            pos = end;
            continue;
        }
        if bytes[pos] == b';' {
            return None;
        }
        pos += 1;
    }
}

fn parse_fn_decl(
    file_idx: usize,
    file: &ParsedFile,
    kw_start: usize,
    after_kw: usize,
    layer_ranges: &[(usize, usize, Option<String>)],
) -> Option<FnDecl> {
    let code = &file.code;
    let bytes = code.as_bytes();
    let name_start = skip_ws(code, after_kw);
    let (raw_name, mut pos) = read_dotted_path(code, name_start)?;
    let name = raw_name.rsplit('.').next().unwrap_or(&raw_name).to_owned();

    pos = skip_ws(code, pos);
    if bytes.get(pos) == Some(&b'<') {
        let close = find_matching(code, pos, b'<', b'>')?;
        pos = skip_ws(code, close + 1);
    }
    if bytes.get(pos) != Some(&b'(') {
        return None;
    }
    let params_close = find_matching(code, pos, b'(', b')')?;
    pos = skip_ws(code, params_close + 1);

    // Walk return type / effects clauses up to `{` or newline (service method decl).
    let mut body_open = None;
    let mut body_close = None;
    let mut sig_end = params_close + 1;
    let mut scan = pos;
    let mut expecting_clause_brace = false;
    loop {
        let ws_end = skip_ws(code, scan);
        if ws_end >= bytes.len() {
            break;
        }
        // If we hit a newline without a trailing clause opener (`needs`, `fails`, `{`, `,`), stop.
        let saw_newline = code[scan..ws_end].contains('\n');
        if saw_newline && !expecting_clause_brace && bytes[ws_end] != b'{' {
            let trimmed_prev = code[..scan].trim_end();
            if !trimmed_prev.ends_with("->")
                && !trimmed_prev.ends_with(',')
                && !trimmed_prev.ends_with('{')
            {
                break;
            }
        }
        scan = ws_end;
        match bytes[scan] {
            b'{' => {
                if expecting_clause_brace {
                    let close = find_matching(code, scan, b'{', b'}')?;
                    sig_end = close + 1;
                    scan = close + 1;
                    expecting_clause_brace = false;
                } else {
                    body_open = Some(scan);
                    body_close = find_matching(code, scan, b'{', b'}');
                    sig_end = scan;
                    break;
                }
            }
            b'(' => {
                let close = find_matching(code, scan, b'(', b')')?;
                sig_end = close + 1;
                scan = close + 1;
            }
            b'<' => {
                let close = find_matching(code, scan, b'<', b'>')?;
                sig_end = close + 1;
                scan = close + 1;
            }
            b'[' => {
                let close = find_matching(code, scan, b'[', b']')?;
                sig_end = close + 1;
                scan = close + 1;
            }
            b';' | b'@' => break,
            _ => {
                if let Some((word, end)) = read_ident(code, scan) {
                    if matches!(word, "needs" | "fails") {
                        expecting_clause_brace = true;
                        sig_end = end;
                        scan = end;
                        continue;
                    }
                    sig_end = end;
                    scan = end;
                } else {
                    if bytes[scan] == b'-' && bytes.get(scan + 1) == Some(&b'>') {
                        sig_end = scan + 2;
                        scan += 2;
                        continue;
                    }
                    sig_end = scan + 1;
                    scan += 1;
                }
            }
        }
    }

    let decl_start_line = file.line_index(kw_start);
    let decl_end_line = file.line_index(sig_end.saturating_sub(1).max(kw_start));

    let layer_service = layer_ranges
        .iter()
        .filter(|(open, close, _)| kw_start > *open && kw_start < *close)
        .min_by_key(|(open, close, _)| close - open)
        .and_then(|(_, _, svc)| svc.clone());

    Some(FnDecl {
        file_idx,
        name,
        layer_service,
        decl_start_line,
        decl_end_line,
        sig_start: kw_start,
        sig_end,
        body_open,
        body_close,
    })
}

fn scan_enum_dispatches(file_idx: usize, file: &ParsedFile) -> Vec<DispatchTarget> {
    let mut targets = Vec::new();
    let code = &file.code;
    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("match") {
        let start = offset + rel;
        let end = start + "match".len();
        if is_word_boundary_before(code, start) && is_word_boundary_after(code, end) {
            let expr_start = skip_ws(code, end);
            if let Some((path, after_path)) = read_dotted_path(code, expr_start)
                && let Some((enum_name, _)) = path.rsplit_once('.')
                && path.ends_with(".of")
            {
                let simple_enum = enum_name.rsplit('.').next().unwrap_or(enum_name);
                let after_ws = skip_ws(code, after_path);
                if code.as_bytes().get(after_ws) == Some(&b'(')
                    && let Some(arg_close) = find_matching(code, after_ws, b'(', b')')
                {
                    let brace_pos = skip_ws(code, arg_close + 1);
                    if code.as_bytes().get(brace_pos) == Some(&b'{')
                        && let Some(brace_close) = find_matching(code, brace_pos, b'{', b'}')
                    {
                        parse_match_arms(
                            file_idx,
                            file,
                            simple_enum,
                            brace_pos + 1,
                            brace_close,
                            &mut targets,
                        );
                        offset = brace_close + 1;
                        continue;
                    }
                }
            }
        }
        offset = start + 1;
    }
    targets
}

fn parse_match_arms(
    file_idx: usize,
    file: &ParsedFile,
    enum_name: &str,
    start: usize,
    end: usize,
    out: &mut Vec<DispatchTarget>,
) {
    let code = &file.code;
    let bytes = code.as_bytes();
    let mut arm_starts: Vec<(usize, usize, Vec<String>)> = Vec::new();

    let mut pos = start;
    let mut depth_paren = 0usize;
    let mut depth_brace = 0usize;
    let mut depth_bracket = 0usize;
    let mut at_line_start = true;

    while pos < end {
        let b = bytes[pos];
        if at_line_start && depth_paren == 0 && depth_brace == 0 && depth_bracket == 0 {
            if b == b'.' {
                if let Some((variants, body_start)) = parse_arm_pattern(code, pos, end) {
                    arm_starts.push((pos, body_start, variants));
                    at_line_start = false;
                    pos = body_start;
                    continue;
                }
            } else if !b.is_ascii_whitespace() {
                at_line_start = false;
            }
        }
        match b {
            b'\n' => at_line_start = true,
            b'(' => depth_paren += 1,
            b')' => depth_paren = depth_paren.saturating_sub(1),
            b'{' => depth_brace += 1,
            b'}' => depth_brace = depth_brace.saturating_sub(1),
            b'[' => depth_bracket += 1,
            b']' => depth_bracket = depth_bracket.saturating_sub(1),
            _ => {}
        }
        pos += 1;
    }

    for (idx, (pat_start, body_start, variants)) in arm_starts.iter().enumerate() {
        let arm_end = arm_starts
            .get(idx + 1)
            .map_or(end, |(next_start, _, _)| *next_start);
        let body = &code[*body_start..arm_end];
        let is_delegation = body.contains("WorkerHandler.handle");
        let callees = extract_arm_callees(body);
        let arm_line = file.line_index(*pat_start);
        let arm_end_line = file.line_index(arm_end.saturating_sub(1).max(*pat_start));
        for variant in variants {
            out.push(DispatchTarget {
                file_idx,
                enum_name: enum_name.to_owned(),
                variant: variant.clone(),
                callees: callees.clone(),
                arm_line,
                arm_end_line,
                arm_start: *body_start,
                arm_end,
                is_delegation,
            });
        }
    }
}

fn parse_arm_pattern(code: &str, start: usize, end: usize) -> Option<(Vec<String>, usize)> {
    let mut pos = start;
    let mut variants = Vec::new();
    loop {
        pos = skip_ws(code, pos);
        if pos >= end || code.as_bytes()[pos] != b'.' {
            return None;
        }
        let (variant, after_var) = read_ident(code, pos + 1)?;
        variants.push(variant.to_owned());
        pos = skip_ws(code, after_var);
        if code.as_bytes().get(pos) == Some(&b'|') {
            pos += 1;
            continue;
        }
        if code[pos..].starts_with("=>") {
            return Some((variants, pos + 2));
        }
        return None;
    }
}

fn extract_arm_callees(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if is_ident_start(bytes[pos]) && is_word_boundary_before(body, pos) {
            let Some((ident, end)) = read_ident(body, pos) else {
                pos += 1;
                continue;
            };
            let prev = skip_ws_back(body, pos);
            let is_member = prev > 0 && bytes[prev - 1] == b'.';
            let after = skip_ws(body, end);
            if !is_member
                && bytes.get(after) == Some(&b'(')
                && !matches!(
                    ident,
                    "if" | "match"
                        | "while"
                        | "for"
                        | "return"
                        | "refuse"
                        | "plain_err"
                        | "catch"
                        | "try"
                        | "fail"
                )
            {
                out.push(ident.to_owned());
            }
            pos = end;
            continue;
        }
        pos += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Shared schema discovery (`@derive(... std.Json ...)`)
// ---------------------------------------------------------------------------

struct SchemaDraft {
    name: String,
    declaration_span: Citation,
    property_spans: BTreeMap<String, Citation>,
    property_metadata: BTreeMap<String, AdapterProperty>,
}

fn scan_schemas(file: &ParsedFile) -> Vec<SchemaDraft> {
    let mut out = Vec::new();
    let code = &file.code;
    let mut offset = 0usize;

    while let Some(rel) = code[offset..].find("@derive") {
        let derive_start = offset + rel;
        let after_kw = derive_start + "@derive".len();
        if !is_word_boundary_after(code, after_kw) {
            offset = derive_start + 1;
            continue;
        }
        let open_paren = skip_ws(code, after_kw);
        if code.as_bytes().get(open_paren) != Some(&b'(') {
            offset = derive_start + 1;
            continue;
        }
        let Some(close_paren) = find_matching(code, open_paren, b'(', b')') else {
            offset = derive_start + 1;
            continue;
        };
        let derive_args = &code[open_paren + 1..close_paren];
        let has_std_json = split_top_level(derive_args, b',')
            .iter()
            .any(|item| item.trim() == "std.Json");
        if !has_std_json {
            offset = close_paren + 1;
            continue;
        }

        // Skip stacked `@attr(...)` attributes and visibility modifiers.
        let mut pos = close_paren + 1;
        loop {
            pos = skip_ws(code, pos);
            if code.as_bytes().get(pos) == Some(&b'@')
                && let Some(after_attr) = skip_attribute(code, pos)
            {
                pos = after_attr;
                continue;
            }
            break;
        }
        pos = skip_visibility(code, pos);
        let Some((kw, after_struct)) = read_ident(code, pos) else {
            offset = close_paren + 1;
            continue;
        };
        if kw != "struct" {
            offset = close_paren + 1;
            continue;
        }
        let name_start = skip_ws(code, after_struct);
        let Some((name, after_name)) = read_ident(code, name_start) else {
            offset = after_struct;
            continue;
        };
        let mut header_end = skip_ws(code, after_name);
        if code.as_bytes().get(header_end) == Some(&b'<')
            && let Some(close_gen) = find_matching(code, header_end, b'<', b'>')
        {
            header_end = skip_ws(code, close_gen + 1);
        }
        if code.as_bytes().get(header_end) != Some(&b'{') {
            offset = after_name;
            continue;
        }
        let Some(body_close) = find_matching(code, header_end, b'{', b'}') else {
            offset = header_end + 1;
            continue;
        };

        let decl_start_line = file.line_index(derive_start);
        let decl_end_line = file.line_index(body_close);
        let declaration_span = file.citation(decl_start_line, decl_end_line);
        let (property_spans, property_metadata) =
            parse_struct_fields(file, header_end + 1, body_close);

        out.push(SchemaDraft {
            name: name.to_owned(),
            declaration_span,
            property_spans,
            property_metadata,
        });
        offset = body_close + 1;
    }

    out
}

#[derive(Debug, Default)]
struct JsonFieldAttr {
    rename: Option<String>,
    omit_empty: bool,
    skip: bool,
    raw: bool,
}

fn parse_struct_fields(
    file: &ParsedFile,
    body_start: usize,
    body_end: usize,
) -> (
    BTreeMap<String, Citation>,
    BTreeMap<String, AdapterProperty>,
) {
    let mut spans = BTreeMap::new();
    let mut metadata = BTreeMap::new();
    let code = &file.code;
    let bytes = code.as_bytes();

    let mut pos = body_start;
    let mut pending_attr = JsonFieldAttr::default();
    let mut pending_attr_start: Option<usize> = None;

    while pos < body_end {
        pos = skip_ws(code, pos);
        if pos >= body_end {
            break;
        }
        if bytes[pos] == b',' {
            pos += 1;
            continue;
        }
        if bytes[pos] == b'@' {
            let attr_start = pos;
            if let Some((attr_path, after_path)) = read_dotted_path(code, pos + 1) {
                let after_ws = skip_ws(code, after_path);
                let attr_end = if bytes.get(after_ws) == Some(&b'(') {
                    if let Some(close) = find_matching(code, after_ws, b'(', b')') {
                        if attr_path == "std.Json" {
                            parse_std_json_attr(file, after_ws + 1, close, &mut pending_attr);
                            if pending_attr_start.is_none() {
                                pending_attr_start = Some(attr_start);
                            }
                        }
                        close + 1
                    } else {
                        break;
                    }
                } else {
                    after_path
                };
                pos = attr_end;
                continue;
            }
            pos += 1;
            continue;
        }

        let field_start = pos;
        let ident_start = skip_visibility(code, pos);
        let Some((field_name, after_name)) = read_ident(code, ident_start) else {
            pos += 1;
            continue;
        };
        let colon_pos = skip_ws(code, after_name);
        if bytes.get(colon_pos) != Some(&b':') {
            pending_attr = JsonFieldAttr::default();
            pending_attr_start = None;
            pos = after_name;
            continue;
        }

        // Scan type expression (and optional `= default`) until top-level `,`, `\n`, or `body_end`.
        let type_start = skip_ws(code, colon_pos + 1);
        let (type_end, field_end) = scan_field_type_and_end(code, type_start, body_end);
        let type_raw = code[type_start..type_end].trim();

        let attr = std::mem::take(&mut pending_attr);
        let attr_start_offset = pending_attr_start.take();

        if !attr.skip && !type_raw.is_empty() {
            let wire_name = attr.rename.unwrap_or_else(|| field_name.to_owned());
            let mapped = map_blood_type(type_raw);
            let required = !attr.omit_empty && !mapped.is_option;
            let _ = attr.raw;

            let span_start_offset = attr_start_offset.unwrap_or(field_start);
            let span_start_line = file.line_index(span_start_offset);
            let span_end_line = file.line_index(field_end.saturating_sub(1).max(field_start));
            // Keep field span within the citation cap; prefer field line if attr pushes it past cap.
            let citation =
                if span_end_line.saturating_sub(span_start_line) > MAX_SPAN_LINE_DIFF as usize {
                    let fs_line = file.line_index(field_start);
                    file.citation(fs_line, span_end_line)
                } else {
                    file.citation(span_start_line, span_end_line)
                };

            let prop = AdapterProperty::new(
                field_name.to_owned(),
                wire_name.clone(),
                mapped.schema_type,
                required,
            )
            .with_nullable(mapped.is_option)
            .with_item_type(mapped.item_type)
            .with_type_name(mapped.type_name)
            .with_type_refs(mapped.type_refs);

            spans.insert(wire_name.clone(), citation);
            metadata.insert(wire_name, prop);
        }

        pos = field_end;
        if pos < body_end && bytes[pos] == b',' {
            pos += 1;
        }
    }

    (spans, metadata)
}

fn parse_std_json_attr(file: &ParsedFile, start: usize, end: usize, attr: &mut JsonFieldAttr) {
    let code = &file.code;
    for (part_start, part_end) in split_top_level_offsets(&code[start..end], start, b',') {
        let trimmed_start = skip_ws(code, part_start);
        let trimmed_end = skip_ws_back(code, part_end);
        if trimmed_start >= trimmed_end {
            continue;
        }
        let Some((key, after_key)) = read_ident(code, trimmed_start) else {
            continue;
        };
        let sep = skip_ws(code, after_key);
        if sep >= trimmed_end {
            match key {
                "omit_empty" => attr.omit_empty = true,
                "skip" => attr.skip = true,
                "raw" => attr.raw = true,
                _ => {}
            }
            continue;
        }
        if matches!(code.as_bytes().get(sep), Some(b':' | b'=')) {
            let val_start = skip_ws(code, sep + 1);
            match key {
                "rename" | "name" => {
                    if let Some((lit, _)) = file.string_literal_at(val_start) {
                        attr.rename = Some(lit);
                    }
                }
                "omit_empty" => {
                    let val = code[val_start..trimmed_end].trim();
                    attr.omit_empty = val != "false";
                }
                "skip" => {
                    let val = code[val_start..trimmed_end].trim();
                    attr.skip = val != "false";
                }
                "raw" => {
                    let val = code[val_start..trimmed_end].trim();
                    attr.raw = val != "false";
                }
                _ => {}
            }
        }
    }
}

fn scan_field_type_and_end(code: &str, type_start: usize, body_end: usize) -> (usize, usize) {
    let bytes = code.as_bytes();
    let mut pos = type_start;
    let mut type_end = None;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;

    while pos < body_end {
        let b = bytes[pos];
        match b {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => {
                if pos == 0 || bytes[pos - 1] != b'=' {
                    angle = angle.saturating_sub(1);
                }
            }
            b'=' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                if type_end.is_none() {
                    type_end = Some(skip_ws_back(code, pos));
                }
            }
            b',' | b'\n' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                let te = type_end.unwrap_or_else(|| skip_ws_back(code, pos));
                return (te, pos);
            }
            _ => {}
        }
        pos += 1;
    }
    let te = type_end.unwrap_or_else(|| skip_ws_back(code, body_end));
    (te, body_end)
}

#[derive(Debug, Clone)]
struct MappedType {
    schema_type: SchemaType,
    is_option: bool,
    item_type: Option<SchemaType>,
    type_name: Option<String>,
    type_refs: Vec<String>,
}

fn map_blood_type(raw: &str) -> MappedType {
    let mut ty = raw.trim();
    for prefix in ["view ", "mut ", "&"] {
        while let Some(rest) = ty.strip_prefix(prefix) {
            ty = rest.trim();
        }
    }

    // Slice/array syntax `[T]` or `[T; N]`.
    if let Some(inner) = ty.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let elem = split_top_level(inner, b';').first().copied().unwrap_or("");
        let mapped_elem = map_blood_type(elem);
        return MappedType {
            schema_type: SchemaType::Array,
            is_option: false,
            item_type: Some(mapped_elem.schema_type),
            type_name: None,
            type_refs: mapped_elem.type_refs,
        };
    }

    if ty == "()" {
        return MappedType {
            schema_type: SchemaType::Null,
            is_option: false,
            item_type: None,
            type_name: None,
            type_refs: Vec::new(),
        };
    }

    // Split outer type name and optional generic args `<...>`.
    let (base, args) = if let Some(lt) = ty.find('<')
        && let Some(gt) = find_matching(ty, lt, b'<', b'>')
        && gt + 1 == ty.len()
    {
        (ty[..lt].trim(), Some(&ty[lt + 1..gt]))
    } else {
        (ty, None)
    };
    let simple = base.rsplit('.').next().unwrap_or(base);

    match simple {
        "Option" => {
            if let Some(args) = args {
                let mut inner = map_blood_type(args);
                inner.is_option = true;
                return inner;
            }
        }
        "Vec" => {
            if let Some(args) = args {
                let mapped_elem = map_blood_type(args);
                return MappedType {
                    schema_type: SchemaType::Array,
                    is_option: false,
                    item_type: Some(mapped_elem.schema_type),
                    type_name: None,
                    type_refs: mapped_elem.type_refs,
                };
            }
            return MappedType {
                schema_type: SchemaType::Array,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "Map" => {
            let mut refs = Vec::new();
            if let Some(args) = args {
                for arg in split_top_level(args, b',') {
                    refs.extend(map_blood_type(arg).type_refs);
                }
            }
            refs.sort();
            refs.dedup();
            return MappedType {
                schema_type: SchemaType::Object,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: refs,
            };
        }
        "str" => {
            return MappedType {
                schema_type: SchemaType::String,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "bool" => {
            return MappedType {
                schema_type: SchemaType::Boolean,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" => {
            return MappedType {
                schema_type: SchemaType::Integer,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "f32" | "f64" => {
            return MappedType {
                schema_type: SchemaType::Number,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        "Value" if base == "std.json.Value" => {
            return MappedType {
                schema_type: SchemaType::Object,
                is_option: false,
                item_type: None,
                type_name: None,
                type_refs: Vec::new(),
            };
        }
        _ => {}
    }

    let mut refs = Vec::new();
    let type_name = if is_valid_type_name(simple) {
        refs.push(simple.to_owned());
        Some(simple.to_owned())
    } else {
        None
    };
    if let Some(args) = args {
        for arg in split_top_level(args, b',') {
            refs.extend(map_blood_type(arg).type_refs);
        }
    }
    refs.sort();
    refs.dedup();
    MappedType {
        schema_type: SchemaType::Object,
        is_option: false,
        item_type: None,
        type_name,
        type_refs: refs,
    }
}

fn is_valid_type_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    is_ident_start(first) && bytes.all(is_ident_byte)
}

// ---------------------------------------------------------------------------
// Route discovery: RouterBuilder & @derive(http.Api)
// ---------------------------------------------------------------------------

struct RawRoute {
    file_idx: usize,
    method: Method,
    path: String,
    operation_citation: Citation,
    handler_target: HandlerTarget,
    path_constraints: BTreeMap<String, String>,
}

enum HandlerTarget {
    EnumVariant {
        enum_name: String,
        variant: String,
    },
    FunctionName {
        name: String,
    },
    ServiceMethod {
        service: String,
        method_name: String,
        fallback: Citation,
    },
    Inline {
        start: usize,
        end: usize,
    },
}

fn scan_router_builder_routes(
    files: &[ParsedFile],
    file_idx: usize,
    fns: &[FnDecl],
    consts: &ConstIndex,
) -> (Vec<RawRoute>, Vec<AdapterExclusion>) {
    let file = &files[file_idx];
    let code = &file.code;
    let mut routes = Vec::new();
    let mut exclusions = Vec::new();

    for decl in fns.iter().filter(|d| d.file_idx == file_idx) {
        let (Some(body_open), Some(body_close)) = (decl.body_open, decl.body_close) else {
            continue;
        };
        let receivers = collect_router_receivers(
            &code[decl.sig_start..decl.sig_end],
            &code[body_open + 1..body_close],
        );
        if receivers.is_empty() {
            continue;
        }
        for recv in &receivers {
            for method_call in [".add_with_plan", ".add"] {
                let needle = format!("{recv}{method_call}");
                let mut offset = body_open + 1;
                while offset < body_close
                    && let Some(rel) = code[offset..body_close].find(&needle)
                {
                    let call_start = offset + rel;
                    let after_call = call_start + needle.len();
                    if !is_word_boundary_before(code, call_start) {
                        offset = call_start + 1;
                        continue;
                    }
                    let open_paren = skip_ws(code, after_call);
                    if code.as_bytes().get(open_paren) != Some(&b'(') {
                        offset = after_call;
                        continue;
                    }
                    let Some(close_paren) = find_matching(code, open_paren, b'(', b')') else {
                        offset = open_paren + 1;
                        continue;
                    };
                    let args = split_top_level_offsets(
                        &code[open_paren + 1..close_paren],
                        open_paren + 1,
                        b',',
                    );
                    if args.len() < 2 {
                        offset = close_paren + 1;
                        continue;
                    }
                    let method_raw = code[args[0].0..args[0].1].trim();
                    let Some(method) = parse_blood_method(method_raw) else {
                        offset = close_paren + 1;
                        continue;
                    };
                    let path_expr = file.scanned[args[1].0..args[1].1].trim();
                    let path = match resolve_path_expr(files, consts, file_idx, path_expr) {
                        PathResolution::Ok(path) => path,
                        PathResolution::Dynamic => {
                            exclusions.push(AdapterExclusion::new(
                                method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            ));
                            offset = close_paren + 1;
                            continue;
                        }
                        PathResolution::Invalid => {
                            exclusions.push(AdapterExclusion::new(
                                method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            ));
                            offset = close_paren + 1;
                            continue;
                        }
                    };
                    let template = normalize_path_template(&path);
                    if !template.is_expressible() {
                        exclusions.push(AdapterExclusion::new(
                            method,
                            &path,
                            REASON_UNSUPPORTED_PATH_TEMPLATE,
                        ));
                        offset = close_paren + 1;
                        continue;
                    }
                    let call_start_line = file.line_index(call_start);
                    let call_end_line = file.line_index(close_paren);
                    let Some(operation_citation) = select_operation_citation(
                        file,
                        call_start_line,
                        call_end_line,
                        method,
                        &path,
                    ) else {
                        exclusions.push(AdapterExclusion::new(
                            method,
                            &path,
                            REASON_OPERATION_SPAN_CAP,
                        ));
                        offset = close_paren + 1;
                        continue;
                    };

                    let handler_target = if let Some((h_start, h_end)) = args.get(2).copied() {
                        parse_router_handler_arg(code, h_start, h_end)
                    } else {
                        HandlerTarget::Inline {
                            start: call_start,
                            end: close_paren + 1,
                        }
                    };

                    routes.push(RawRoute {
                        file_idx,
                        method,
                        path,
                        operation_citation,
                        handler_target,
                        path_constraints: template.constraints,
                    });
                    offset = close_paren + 1;
                }
            }
        }
    }

    (routes, exclusions)
}

fn collect_router_receivers(sig: &str, body: &str) -> BTreeSet<String> {
    let mut receivers = BTreeSet::new();
    // Parameters typed `http.RouterBuilder` or `RouterBuilder` (including `mut b: http.RouterBuilder`).
    if let Some(open) = sig.find('(')
        && let Some(close) = find_matching(sig, open, b'(', b')')
    {
        for param in split_top_level(&sig[open + 1..close], b',') {
            let Some((lhs, rhs)) = param.split_once(':') else {
                continue;
            };
            let ty = rhs.trim();
            if ty == "http.RouterBuilder" || ty == "RouterBuilder" {
                let name = lhs.split_whitespace().last().unwrap_or("").trim();
                if is_valid_type_name(name) {
                    receivers.insert(name.to_owned());
                }
            }
        }
    }
    // Local bindings `let [mut] r = [http.]RouterBuilder.new()` or `let [mut] r: [http.]RouterBuilder = ...`.
    let mut offset = 0usize;
    while let Some(rel) = body[offset..].find("let") {
        let start = offset + rel;
        let end = start + "let".len();
        if is_word_boundary_before(body, start) && is_word_boundary_after(body, end) {
            let line_end = body[end..].find('\n').map_or(body.len(), |p| end + p);
            let rest = body[end..line_end].trim();
            let rest = rest.strip_prefix("mut ").unwrap_or(rest).trim();
            if let Some((name, after_name)) = read_ident(rest, 0) {
                let after = rest[after_name..].trim();
                let typed = after.starts_with(": http.RouterBuilder")
                    || after.starts_with(": RouterBuilder");
                let created = after.contains("RouterBuilder.new()");
                if typed || created {
                    receivers.insert(name.to_owned());
                }
            }
        }
        offset = start + 1;
    }
    receivers
}

fn parse_blood_method(raw: &str) -> Option<Method> {
    match raw {
        ".Get" | "Method.Get" | "http.Method.Get" => Some(Method::Get),
        ".Post" | "Method.Post" | "http.Method.Post" => Some(Method::Post),
        ".Put" | "Method.Put" | "http.Method.Put" => Some(Method::Put),
        ".Patch" | "Method.Patch" | "http.Method.Patch" => Some(Method::Patch),
        ".Delete" | "Method.Delete" | "http.Method.Delete" => Some(Method::Delete),
        ".Head" | "Method.Head" | "http.Method.Head" => Some(Method::Head),
        ".Options" | "Method.Options" | "http.Method.Options" => Some(Method::Options),
        _ => None,
    }
}

fn parse_router_handler_arg(code: &str, start: usize, end: usize) -> HandlerTarget {
    let trimmed = code[start..end].trim();
    if let Some((path, after_path)) = read_dotted_path(trimmed, 0) {
        let parts: Vec<&str> = path.split('.').collect();
        if parts.len() >= 2 && (parts.contains(&"index") || after_path == trimmed.len()) {
            let enum_name = parts[0];
            let variant = parts[1];
            if parts.len() >= 3 && parts[2] == "index"
                || parts.len() == 2 && variant.starts_with(|c: char| c.is_ascii_uppercase())
            {
                return HandlerTarget::EnumVariant {
                    enum_name: enum_name.to_owned(),
                    variant: variant.to_owned(),
                };
            }
        }
        if after_path == trimmed.len() {
            let name = path.rsplit('.').next().unwrap_or(&path).to_owned();
            return HandlerTarget::FunctionName { name };
        }
    }
    HandlerTarget::Inline { start, end }
}

fn scan_http_api_routes(
    files: &[ParsedFile],
    file_idx: usize,
    consts: &ConstIndex,
) -> (Vec<RawRoute>, Vec<AdapterExclusion>) {
    let file = &files[file_idx];
    let code = &file.code;
    let bytes = code.as_bytes();
    let mut routes = Vec::new();
    let mut exclusions = Vec::new();

    let mut offset = 0usize;
    while let Some(rel) = code[offset..].find("@derive") {
        let derive_start = offset + rel;
        let after_kw = derive_start + "@derive".len();
        if !is_word_boundary_after(code, after_kw) {
            offset = derive_start + 1;
            continue;
        }
        let open_paren = skip_ws(code, after_kw);
        if bytes.get(open_paren) != Some(&b'(') {
            offset = derive_start + 1;
            continue;
        }
        let Some(close_paren) = find_matching(code, open_paren, b'(', b')') else {
            offset = derive_start + 1;
            continue;
        };
        let args = &code[open_paren + 1..close_paren];
        let is_http_api = split_top_level(args, b',')
            .iter()
            .any(|item| item.trim() == "http.Api");
        if !is_http_api {
            offset = close_paren + 1;
            continue;
        }
        let mut pos = close_paren + 1;
        loop {
            pos = skip_ws(code, pos);
            if bytes.get(pos) == Some(&b'@')
                && let Some(after_attr) = skip_attribute(code, pos)
            {
                pos = after_attr;
                continue;
            }
            break;
        }
        pos = skip_visibility(code, pos);
        let Some((kw, after_service)) = read_ident(code, pos) else {
            offset = close_paren + 1;
            continue;
        };
        if kw != "service" {
            offset = close_paren + 1;
            continue;
        }
        let name_start = skip_ws(code, after_service);
        let Some((service_name, after_name)) = read_ident(code, name_start) else {
            offset = after_service;
            continue;
        };
        let brace_open = skip_ws(code, after_name);
        if bytes.get(brace_open) != Some(&b'{') {
            offset = after_name;
            continue;
        }
        let Some(brace_close) = find_matching(code, brace_open, b'{', b'}') else {
            offset = brace_open + 1;
            continue;
        };

        parse_http_api_service(
            files,
            consts,
            file_idx,
            service_name,
            brace_open + 1,
            brace_close,
            &mut routes,
            &mut exclusions,
        );
        offset = brace_close + 1;
    }

    (routes, exclusions)
}

#[allow(clippy::too_many_arguments)]
fn parse_http_api_service(
    files: &[ParsedFile],
    consts: &ConstIndex,
    file_idx: usize,
    service_name: &str,
    body_start: usize,
    body_end: usize,
    routes: &mut Vec<RawRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
) {
    let file = &files[file_idx];
    let code = &file.code;
    let bytes = code.as_bytes();
    let mut pos = body_start;
    let mut pending: Option<(Method, String, usize, usize)> = None;

    while pos < body_end {
        pos = skip_ws(code, pos);
        if pos >= body_end {
            break;
        }
        if bytes[pos] == b'@' {
            let attr_start = pos;
            if let Some((attr_path, after_path)) = read_dotted_path(code, pos + 1) {
                let after_ws = skip_ws(code, after_path);
                let attr_end = if bytes.get(after_ws) == Some(&b'(') {
                    if let Some(close) = find_matching(code, after_ws, b'(', b')') {
                        if let Some(method) = parse_http_api_attr(&attr_path) {
                            let path_expr = extract_attr_path_arg(file, after_ws + 1, close);
                            match path_expr {
                                Some(expr) => {
                                    match resolve_path_expr(files, consts, file_idx, &expr) {
                                        PathResolution::Ok(path) => {
                                            pending = Some((method, path, attr_start, close));
                                        }
                                        PathResolution::Dynamic => {
                                            exclusions.push(AdapterExclusion::new(
                                                method,
                                                DYNAMIC_PATH,
                                                REASON_DYNAMIC_URL,
                                            ));
                                            pending = None;
                                        }
                                        PathResolution::Invalid => {
                                            exclusions.push(AdapterExclusion::new(
                                                method,
                                                INVALID_PATH,
                                                REASON_INVALID_URL,
                                            ));
                                            pending = None;
                                        }
                                    }
                                }
                                None => {
                                    exclusions.push(AdapterExclusion::new(
                                        method,
                                        DYNAMIC_PATH,
                                        REASON_DYNAMIC_URL,
                                    ));
                                    pending = None;
                                }
                            }
                        }
                        close + 1
                    } else {
                        break;
                    }
                } else {
                    after_path
                };
                pos = attr_end;
                continue;
            }
            pos += 1;
            continue;
        }

        if let Some((word, after_word)) = read_ident(code, pos) {
            if matches!(word, "pub" | "priv") {
                pos = after_word;
                continue;
            }
            if word == "fn"
                && let Some((method, path, attr_start, attr_end)) = pending.take()
            {
                let name_start = skip_ws(code, after_word);
                let Some((method_name, after_name)) = read_ident(code, name_start) else {
                    pos = after_word;
                    continue;
                };
                let template = normalize_path_template(&path);
                if !template.is_expressible() {
                    exclusions.push(AdapterExclusion::new(
                        method,
                        &path,
                        REASON_UNSUPPORTED_PATH_TEMPLATE,
                    ));
                    pos = after_name;
                    continue;
                }
                let op_start_line = file.line_index(attr_start);
                let op_end_line = file.line_index(attr_end);
                let Some(operation_citation) =
                    select_operation_citation(file, op_start_line, op_end_line, method, &path)
                else {
                    exclusions.push(AdapterExclusion::new(
                        method,
                        &path,
                        REASON_OPERATION_SPAN_CAP,
                    ));
                    pos = after_name;
                    continue;
                };
                let line_end = code[pos..]
                    .find('\n')
                    .map_or(body_end, |p| (pos + p).min(body_end));
                let fallback = file.citation(
                    file.line_index(pos),
                    file.line_index(line_end.saturating_sub(1).max(pos)),
                );
                routes.push(RawRoute {
                    file_idx,
                    method,
                    path,
                    operation_citation,
                    handler_target: HandlerTarget::ServiceMethod {
                        service: service_name.to_owned(),
                        method_name: method_name.to_owned(),
                        fallback,
                    },
                    path_constraints: template.constraints,
                });
                pos = line_end;
                continue;
            }
            pos = after_word;
            continue;
        }
        pos += 1;
    }
}

fn parse_http_api_attr(attr: &str) -> Option<Method> {
    match attr {
        "http.get" => Some(Method::Get),
        "http.post" => Some(Method::Post),
        "http.put" => Some(Method::Put),
        "http.patch" => Some(Method::Patch),
        "http.delete" => Some(Method::Delete),
        "http.head" => Some(Method::Head),
        "http.options" => Some(Method::Options),
        _ => None,
    }
}

fn extract_attr_path_arg(file: &ParsedFile, start: usize, end: usize) -> Option<String> {
    let code = &file.code;
    for (part_start, part_end) in split_top_level_offsets(&code[start..end], start, b',') {
        let s = skip_ws(code, part_start);
        let e = skip_ws_back(code, part_end);
        if s >= e {
            continue;
        }
        let Some((key, after_key)) = read_ident(code, s) else {
            continue;
        };
        if key != "path" {
            continue;
        }
        let sep = skip_ws(code, after_key);
        if matches!(code.as_bytes().get(sep), Some(b':' | b'=')) {
            let val_start = skip_ws(code, sep + 1);
            let expr = file.scanned[val_start..e].trim();
            if !expr.is_empty() {
                return Some(expr.to_owned());
            }
        }
    }
    None
}

enum PathResolution {
    Ok(String),
    Dynamic,
    Invalid,
}

fn resolve_path_expr(
    files: &[ParsedFile],
    consts: &ConstIndex,
    file_idx: usize,
    expr: &str,
) -> PathResolution {
    let Some(path) = consts.resolve_expr(files, file_idx, expr) else {
        return PathResolution::Dynamic;
    };
    if is_valid_route_path(&path) {
        PathResolution::Ok(path)
    } else {
        PathResolution::Invalid
    }
}

fn select_operation_citation(
    file: &ParsedFile,
    call_start_line: usize,
    call_end_line: usize,
    method: Method,
    path: &str,
) -> Option<Citation> {
    if call_end_line.saturating_sub(call_start_line) > MAX_SPAN_LINE_DIFF as usize {
        return None;
    }
    let snippet = file.snippet(call_start_line, call_end_line);
    let stripped = strip_comments_in(&snippet, AnchorLanguage::Other(Family::Blood));
    if operation_anchor_matches_in(
        &stripped,
        method.as_str(),
        path,
        AnchorLanguage::Other(Family::Blood),
    ) {
        return Some(file.citation(call_start_line, call_end_line));
    }
    None
}

// ---------------------------------------------------------------------------
// Handler resolution & schema seed extraction
// ---------------------------------------------------------------------------

struct ResolvedHandler {
    citation: Citation,
    seeds: Vec<String>,
    seed_unknown: bool,
    nearby_schema_spans: BTreeMap<String, Citation>,
}

fn resolve_handler(
    files: &[ParsedFile],
    fns: &[FnDecl],
    dispatches: &[DispatchTarget],
    schema_spans: &HashMap<String, Citation>,
    known_schemas: &HashSet<String>,
    route: &RawRoute,
) -> ResolvedHandler {
    let file = &files[route.file_idx];
    let matched_fn: Option<&FnDecl> = match &route.handler_target {
        HandlerTarget::ServiceMethod {
            service,
            method_name,
            fallback,
        } => {
            let found = find_service_layer_fn(files, fns, route.file_idx, service, method_name);
            if let Some(decl) = found {
                Some(decl)
            } else {
                let mut seeds = Vec::new();
                for type_ref in
                    map_blood_type(fallback.snippet.split("->").nth(1).unwrap_or("")).type_refs
                {
                    if known_schemas.contains(&type_ref) {
                        seeds.push(type_ref);
                    }
                }
                seeds.sort();
                seeds.dedup();
                let nearby_schema_spans = collect_nearby(&seeds, schema_spans);
                let seed_unknown = seeds.is_empty();
                return ResolvedHandler {
                    citation: fallback.clone(),
                    seeds,
                    seed_unknown,
                    nearby_schema_spans,
                };
            }
        }
        HandlerTarget::FunctionName { name } => find_fn_by_name(files, fns, route.file_idx, name),
        HandlerTarget::EnumVariant { enum_name, variant } => {
            match find_dispatch(files, dispatches, route.file_idx, enum_name, variant) {
                Some(target) => {
                    let mut found = None;
                    for callee in &target.callees {
                        if let Some(decl) = find_fn_by_name(files, fns, target.file_idx, callee) {
                            found = Some(decl);
                            break;
                        }
                    }
                    if found.is_none() {
                        // Match arm exists (e.g., SSE `.Events` / `.Snapshot`) but calls no local handler fn.
                        let arm_file = &files[target.file_idx];
                        let (mut seeds, opaque) = extract_seeds_from_slice(
                            &arm_file.code[target.arm_start..target.arm_end],
                            known_schemas,
                        );
                        seeds.sort();
                        seeds.dedup();
                        let nearby = collect_nearby(&seeds, schema_spans);
                        let seed_unknown = seeds.is_empty() && (opaque || !target.is_delegation);
                        return ResolvedHandler {
                            citation: arm_file.citation(target.arm_line, target.arm_end_line),
                            seeds,
                            seed_unknown,
                            nearby_schema_spans: nearby,
                        };
                    }
                    found
                }
                None => None,
            }
        }
        HandlerTarget::Inline { start, end } => {
            let (mut seeds, opaque) =
                extract_seeds_from_slice(&file.code[*start..*end], known_schemas);
            seeds.sort();
            seeds.dedup();
            let nearby = collect_nearby(&seeds, schema_spans);
            let seed_unknown = opaque && seeds.is_empty();
            return ResolvedHandler {
                citation: route.operation_citation.clone(),
                seeds,
                seed_unknown,
                nearby_schema_spans: nearby,
            };
        }
    };

    let Some(decl) = matched_fn else {
        return ResolvedHandler {
            citation: route.operation_citation.clone(),
            seeds: Vec::new(),
            seed_unknown: true,
            nearby_schema_spans: BTreeMap::new(),
        };
    };

    let hfile = &files[decl.file_idx];
    let citation = hfile.citation(decl.decl_start_line, decl.decl_end_line);
    let mut seeds = Vec::new();
    let mut opaque = false;

    let (sig_seeds, sig_opaque) =
        extract_seeds_from_slice(&hfile.code[decl.sig_start..decl.sig_end], known_schemas);
    seeds.extend(sig_seeds);
    opaque |= sig_opaque;

    if let (Some(open), Some(close)) = (decl.body_open, decl.body_close) {
        let (body_seeds, body_opaque) =
            extract_seeds_from_slice(&hfile.code[open + 1..close], known_schemas);
        seeds.extend(body_seeds);
        opaque |= body_opaque;
    } else {
        opaque = true;
    }

    seeds.sort();
    seeds.dedup();
    let nearby_schema_spans = collect_nearby(&seeds, schema_spans);
    let seed_unknown = opaque && seeds.is_empty();
    ResolvedHandler {
        citation,
        seeds,
        seed_unknown,
        nearby_schema_spans,
    }
}

fn find_service_layer_fn<'a>(
    files: &[ParsedFile],
    fns: &'a [FnDecl],
    origin_file: usize,
    service: &str,
    method_name: &str,
) -> Option<&'a FnDecl> {
    let origin_ns = files[origin_file].namespace.as_deref();
    // Same file first.
    if let Some(decl) = fns.iter().find(|d| {
        d.file_idx == origin_file
            && d.layer_service.as_deref() == Some(service)
            && d.name == method_name
    }) {
        return Some(decl);
    }
    // Same namespace next.
    if let Some(ns) = origin_ns
        && let Some(decl) = fns.iter().find(|d| {
            files[d.file_idx].namespace.as_deref() == Some(ns)
                && d.layer_service.as_deref() == Some(service)
                && d.name == method_name
        })
    {
        return Some(decl);
    }
    // Anywhere in repo.
    fns.iter()
        .find(|d| d.layer_service.as_deref() == Some(service) && d.name == method_name)
}

fn find_fn_by_name<'a>(
    files: &[ParsedFile],
    fns: &'a [FnDecl],
    origin_file: usize,
    name: &str,
) -> Option<&'a FnDecl> {
    let origin_ns = files[origin_file].namespace.as_deref();
    if let Some(decl) = fns
        .iter()
        .find(|d| d.file_idx == origin_file && d.layer_service.is_none() && d.name == name)
    {
        return Some(decl);
    }
    if let Some(ns) = origin_ns
        && let Some(decl) = fns.iter().find(|d| {
            files[d.file_idx].namespace.as_deref() == Some(ns)
                && d.layer_service.is_none()
                && d.name == name
        })
    {
        return Some(decl);
    }
    fns.iter()
        .find(|d| d.layer_service.is_none() && d.name == name)
}

fn find_dispatch<'a>(
    files: &[ParsedFile],
    dispatches: &'a [DispatchTarget],
    origin_file: usize,
    enum_name: &str,
    variant: &str,
) -> Option<&'a DispatchTarget> {
    let origin_ns = files[origin_file].namespace.as_deref();
    // Prefer non-delegating arm in same file.
    if let Some(target) = dispatches.iter().find(|d| {
        d.file_idx == origin_file
            && d.enum_name == enum_name
            && d.variant == variant
            && !d.is_delegation
    }) {
        return Some(target);
    }
    // Prefer non-delegating arm in same namespace.
    if let Some(ns) = origin_ns
        && let Some(target) = dispatches.iter().find(|d| {
            files[d.file_idx].namespace.as_deref() == Some(ns)
                && d.enum_name == enum_name
                && d.variant == variant
                && !d.is_delegation
        })
    {
        return Some(target);
    }
    // Fallback to any matching arm (including delegation).
    dispatches
        .iter()
        .find(|d| d.file_idx == origin_file && d.enum_name == enum_name && d.variant == variant)
        .or_else(|| {
            dispatches
                .iter()
                .find(|d| d.enum_name == enum_name && d.variant == variant)
        })
}

fn collect_nearby(
    seeds: &[String],
    schema_spans: &HashMap<String, Citation>,
) -> BTreeMap<String, Citation> {
    let mut nearby = BTreeMap::new();
    for seed in seeds {
        if let Some(span) = schema_spans.get(seed) {
            nearby.insert(seed.clone(), span.clone());
        }
    }
    nearby
}

fn extract_seeds_from_slice(code: &str, known_schemas: &HashSet<String>) -> (Vec<String>, bool) {
    let mut seeds = Vec::new();
    let mut opaque = false;
    let bytes = code.as_bytes();

    // 1. Struct literal constructions `TypeName { ... }` matching known `@derive(std.Json)` structs.
    //    Also catch explicit generic type arguments `decode<TypeName>(`, `encode_json<TypeName>(`,
    //    `json_line<TypeName>(`, and `Vec<TypeName>`.
    let mut pos = 0usize;
    while pos < bytes.len() {
        if is_ident_start(bytes[pos]) && is_word_boundary_before(code, pos) {
            let Some((ident, end)) = read_ident(code, pos) else {
                pos += 1;
                continue;
            };
            let after = skip_ws(code, end);
            // Struct literal `TypeName {` (skipping control keywords).
            if bytes.get(after) == Some(&b'{')
                && known_schemas.contains(ident)
                && !matches!(
                    ident,
                    "if" | "else"
                        | "while"
                        | "for"
                        | "match"
                        | "loop"
                        | "try"
                        | "catch"
                        | "fn"
                        | "struct"
                        | "enum"
                        | "layer"
                        | "service"
                        | "needs"
                        | "fails"
                        | "provide"
                        | "scope"
                        | "all"
                        | "fork"
                        | "move"
                        | "let"
                        | "return"
                )
            {
                seeds.push(ident.to_owned());
            }
            // Explicit generic argument `<T>` on decode/encode/json_line/Vec.
            if bytes.get(after) == Some(&b'<')
                && matches!(
                    ident,
                    "decode" | "encode" | "encode_json" | "json_line" | "Vec"
                )
                && let Some(close) = find_matching(code, after, b'<', b'>')
            {
                let inner = code[after + 1..close].trim();
                for type_ref in map_blood_type(inner).type_refs {
                    if known_schemas.contains(&type_ref) {
                        seeds.push(type_ref);
                    }
                }
            }
            // Opaque JSON call without direct inline type info.
            if bytes.get(after) == Some(&b'(')
                && (matches!(ident, "json_line" | "encode_json")
                    || (matches!(ident, "decode" | "encode")
                        && code[..pos].trim_end().ends_with("std.json.")))
            {
                opaque = true;
            }
            pos = end;
            continue;
        }
        pos += 1;
    }

    // 2. Named return types matching known schemas (`-> TypeName` / `-> Vec<TypeName>`).
    let mut arrow_off = 0usize;
    while let Some(rel) = code[arrow_off..].find("->") {
        let after = skip_ws(code, arrow_off + rel + 2);
        let end = code[after..]
            .find(['{', '\n', ',', ')', ';'])
            .map_or(code.len(), |p| after + p);
        let ty = code[after..end].trim();
        for type_ref in map_blood_type(ty).type_refs {
            if known_schemas.contains(&type_ref) {
                seeds.push(type_ref);
            }
        }
        arrow_off = arrow_off + rel + 2;
    }

    (seeds, opaque)
}

// ---------------------------------------------------------------------------
// Top-level discovery driver
// ---------------------------------------------------------------------------

fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (collected, mut exclusions) = collect_blood_files(repo, includes, options.include_tests)?;
    let mut files = Vec::with_capacity(collected.len());
    for (rel, path) in collected {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("blood: failed to read {rel}: {err}")))?;
        files.push(ParsedFile::parse(rel, &source));
    }

    let consts = ConstIndex::collect(&files);
    let mut fns = Vec::new();
    let mut dispatches = Vec::new();
    let mut drafts = Vec::new();
    let mut seen_schema_names = HashSet::new();

    for (file_idx, file) in files.iter().enumerate() {
        fns.extend(scan_functions_and_layers(file_idx, file));
        dispatches.extend(scan_enum_dispatches(file_idx, file));
        for draft in scan_schemas(file) {
            if seen_schema_names.insert(draft.name.clone()) {
                drafts.push(draft);
            }
        }
    }

    let schema_spans: HashMap<String, Citation> = drafts
        .iter()
        .map(|draft| (draft.name.clone(), draft.declaration_span.clone()))
        .collect();
    let known_schemas: HashSet<String> = drafts.iter().map(|draft| draft.name.clone()).collect();

    let mut raw_routes = Vec::new();
    for file_idx in 0..files.len() {
        let (rb_routes, rb_exclusions) =
            scan_router_builder_routes(&files, file_idx, &fns, &consts);
        raw_routes.extend(rb_routes);
        exclusions.extend(rb_exclusions);

        let (api_routes, api_exclusions) = scan_http_api_routes(&files, file_idx, &consts);
        raw_routes.extend(api_routes);
        exclusions.extend(api_exclusions);
    }

    let mut routes = Vec::new();
    let mut seen_routes: HashSet<RouteKey> = HashSet::new();
    for raw in raw_routes {
        if !seen_routes.insert(route_key(raw.method, &raw.path)) {
            continue;
        }
        let resolved = resolve_handler(
            &files,
            &fns,
            &dispatches,
            &schema_spans,
            &known_schemas,
            &raw,
        );
        let mut route = AdapterRoute::new(
            raw.method,
            raw.path,
            Transport::Http,
            raw.operation_citation,
            resolved.citation,
        )
        .with_schema_seeds(resolved.seeds, resolved.seed_unknown)
        .with_path_constraints(raw.path_constraints);
        for (name, span) in resolved.nearby_schema_spans {
            route = route.with_nearby_schema_span(name, span);
        }
        routes.push(route);
    }

    // Deduplicate route exclusions deterministically.
    let mut seen_route_exclusions: HashSet<RouteKey> = HashSet::new();
    let mut deduped_exclusions = Vec::with_capacity(exclusions.len());
    for exclusion in exclusions {
        if exclusion.is_test_code()
            || seen_route_exclusions.insert(route_key(exclusion.method, &exclusion.path))
        {
            deduped_exclusions.push(exclusion);
        }
    }
    deduped_exclusions.sort_by(|left, right| {
        (left.path.as_str(), left.reason.as_str(), left.method.rank()).cmp(&(
            right.path.as_str(),
            right.reason.as_str(),
            right.method.rank(),
        ))
    });

    let mut schemas: Vec<AdapterSchema> = drafts
        .into_iter()
        .map(|draft| {
            let mut schema = AdapterSchema::new(
                draft.name,
                SourceKind::DeterministicStatic,
                draft.declaration_span,
            );
            schema.property_spans = draft.property_spans;
            schema.property_metadata = draft.property_metadata;
            schema
        })
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions: deduped_exclusions,
        ..AdapterDiscovery::empty()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_blood_types_cleanly() {
        let s = map_blood_type("str");
        assert_eq!(s.schema_type, SchemaType::String);
        assert!(!s.is_option);

        let b = map_blood_type("bool");
        assert_eq!(b.schema_type, SchemaType::Boolean);

        for int_ty in [
            "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
        ] {
            assert_eq!(
                map_blood_type(int_ty).schema_type,
                SchemaType::Integer,
                "{int_ty}"
            );
        }
        assert_eq!(map_blood_type("f32").schema_type, SchemaType::Number);
        assert_eq!(map_blood_type("f64").schema_type, SchemaType::Number);

        let opt = map_blood_type("Option<i64>");
        assert_eq!(opt.schema_type, SchemaType::Integer);
        assert!(opt.is_option);

        let vec_ref = map_blood_type("Vec<JobAttempt>");
        assert_eq!(vec_ref.schema_type, SchemaType::Array);
        assert_eq!(vec_ref.item_type, Some(SchemaType::Object));
        assert_eq!(vec_ref.type_refs, ["JobAttempt"]);

        let slice_ref = map_blood_type("[str]");
        assert_eq!(slice_ref.schema_type, SchemaType::Array);
        assert_eq!(slice_ref.item_type, Some(SchemaType::String));

        let map_ref = map_blood_type("Map<str, ErrorBody>");
        assert_eq!(map_ref.schema_type, SchemaType::Object);
        assert_eq!(map_ref.type_refs, ["ErrorBody"]);

        let named = map_blood_type("keel.wire.ErrorBody");
        assert_eq!(named.schema_type, SchemaType::Object);
        assert_eq!(named.type_name.as_deref(), Some("ErrorBody"));
        assert_eq!(named.type_refs, ["ErrorBody"]);
    }

    #[test]
    fn blood_source_detection_ignores_comments_and_strings() {
        assert!(!blood_source_looks_http("// RouterBuilder\nfn main() {}\n"));
        assert!(!blood_source_looks_http(
            "fn main() { let s = \"@derive(http.Api)\" }\n"
        ));
        assert!(!blood_source_looks_http(
            "@derive(std.Json)\npub struct Foo { pub x: i64 }\n"
        ));
        assert!(blood_source_looks_http(
            "fn routes(mut b: http.RouterBuilder) { b.add(.Get, \"/x\", 1) }\n"
        ));
        assert!(blood_source_looks_http(
            "@derive(http.Api)\npub service Api {}\n"
        ));
        assert!(blood_source_looks_http(
            "@derive(std.Json)\npub struct Foo { pub x: i64 }\nfn f() { http.Response.ok(\"hi\") }\n"
        ));
    }

    #[test]
    fn test_path_filter_matches_blood_conventions() {
        assert!(is_blood_test_path("pkg/wire/wire_tests.blood"));
        assert!(is_blood_test_path("pkg/wire/wire_test.blood"));
        assert!(is_blood_test_path("tests/integration.blood"));
        assert!(is_blood_test_path("pkg/foo/testdata/sample.blood"));
        assert!(!is_blood_test_path("hosts/blood/jobhost/routes.blood"));
        assert!(!is_blood_test_path("pkg/wire/error.blood"));
    }
}
