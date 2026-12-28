//! Express (JavaScript / TypeScript) adapter.
//!
//! # Scope
//!
//! Express applications declare routes with method calls on an application or
//! router object:
//!
//! ```js
//! const express = require('express');
//! const app = express();
//! const router = express.Router();
//!
//! router.get('/items/:id', getItem);
//! app.use('/api', router);
//! ```
//!
//! The adapter is a deterministic, std-only lexical scanner. It skips `//`
//! line comments, `/* ... */` block comments, `'...'`/`"..."` strings,
//! template literals (`` `...` `` with `${...}` expressions treated as opaque
//! nesting), and recognizable regex literals while preserving byte offsets for
//! exact citations.
//!
//! ## Route discovery
//!
//! - Method calls `.get`, `.post`, `.put`, `.patch`, `.delete`, `.head`, and
//!   `.options` on an in-file router variable (declared as `express()` or
//!   `express.Router()` / `Router()`). `.all(...)` is expanded to the seven
//!   standard methods in deterministic order.
//! - Chained `app.route('/x').get(h).post(h)` declarations are supported.
//! - Mounting via `app.use('/prefix', router)` (including nested mounts,
//!   `app.use(router)` with no prefix, and nested mounts composed across
//!   files) joins mount prefixes onto route paths. A router mounted at
//!   multiple prefixes yields one route per mount prefix.
//! - Cross-file mounts are resolved through static import/export bindings:
//!   `import { productRouter } from './products/product.routes'`,
//!   `const routes = require('./routes')`, `module.exports = router`,
//!   `export default router`, and router factories such as
//!   `export function productRouter(deps) { const router = express.Router();
//!   ...; return router; }`, `export const productRouter = () => { ... }`, or
//!   arrow factories returning a router. Relative specifiers resolve against
//!   the scanned files (a `.js` specifier may name a `.ts` file; directory
//!   imports try `index.*`). Dependency arguments are ignored: only the
//!   router the factory returns is mounted. Resolution is cycle-safe and
//!   depth-bounded.
//! - Unresolved mounts fail closed. A mount whose target cannot be resolved
//!   (missing module, dynamic prefix, computed factory, non-static export)
//!   emits a `mounted_router_unresolved` exclusion for its known prefix (for
//!   example `/products/<mounted-router-unresolved>`). A router that is
//!   exported (directly, or returned by an exported factory) with no resolved
//!   mount prefix is never emitted at the root: its local routes become
//!   `mounted_router_unresolved` exclusions at their local paths. Resolved
//!   mounts become part of the route path, so two routers that declare the
//!   same local path under different mounts stay distinct canonical route
//!   keys.
//! - Dropped mount prefixes are reported, never rooted: a composed prefix
//!   over 256 characters (`mount_prefix_too_long`), global budget exhaustion
//!   (`mount_prefix_budget_exhausted`), the 16-prefix-per-router cap
//!   (`mount_prefix_limit_exceeded`), and router cycles
//!   (`mounted_router_cycle`) each emit an exclusion at the known prefix.
//!   Expansion is path-aware, so a cycle stops at the repeated node instead
//!   of manufacturing phantom `/a/b/a/b/...` operations.
//! - Static paths are single/double-quoted strings or template literals with
//!   no `${...}` interpolation. Template literals with interpolation and
//!   computed path expressions emit `dynamic_url`; regex-literal paths emit
//!   `unsupported_path`. Invalid paths emit `invalid_url`. Optional segments
//!   (`:id?`) and wildcards (`*`, `*name`) cannot be expressed as an OpenAPI
//!   template and emit `unsupported_path_template`; regex parameters
//!   (`:id(\d+)`) normalize to `{id}` at assembly with the regex recorded in
//!   the route payload's `path_constraints`.
//! - Transport is always `http` (the adapter does not classify SSE or
//!   websocket upgrades; those can be registered or adjusted by the agent).
//! - Handler citations resolve same-file `function h`, `async function h`,
//!   and `const h = async (req, res) => ...` declarations. Inline or
//!   unresolved handlers fall back to the operation citation.
//!
//! ## Shared schema discovery
//!
//! TypeScript `interface X { ... }` and `type X = { ... }` declarations are
//! discovered as `deterministic_static` schemas with per-property metadata
//! (`string`, `number`, `boolean`, `array`, `object`, `null`; optional `?`
//! and `| undefined` / `| null` mark properties not required; named types are
//! retained as `type_name`/`type_refs`; interface `extends` chains are
//! merged). Named non-object aliases are resolved first, so a property typed
//! by a union alias (`type OrderStatus = "placed" | "cancelled"`) maps to its
//! underlying primitive (`string`) instead of an opaque object with a
//! dangling `type_name`; a union whose members share a primitive keeps that
//! primitive. Handler annotations `Request<Params, ResBody, ReqBody, Query>`
//! and `Response<Body>` seed the named schemas they reference. Handler bodies
//! are also typed: parameter and local annotations, `as` assertions
//! (`req.body as CreateOrder`), and the declared return types of called
//! functions and class methods (resolved through relative imports) seed the
//! schemas they carry. A handler whose response values cannot be typed sets
//! `schema_seed_unknown` so reachable-only schema selection fails open; a
//! handler whose response is a literal or otherwise fully analyzed is known
//! with no seeds. JSDoc `@typedef` and runtime validators such as zod are not
//! interpreted (documented limitation).
//!
//! ## Test-code exclusion
//!
//! By default files under `tests/`, `test/`, or `__tests__/` directory
//! segments and `*.test.*` / `*.spec.*` files are skipped and reported as
//! [`AdapterExclusion::test_code`] entries (counted in the discovery exclusion
//! total and its per-reason breakdown, but creating no task rows);
//! `DiscoverOptions { include_tests: true }` scans them normally. Hidden
//! names and build/dependency directories (`node_modules`, `vendor`, `dist`,
//! `build`, `coverage`, `target`, `__pycache__`, `.venv`) are skipped by both
//! detection and discovery.
//!
//! ## Status symbols & implicit-OK markers
//!
//! `status_symbols(code)` returns an empty slice: Express statuses are numeric
//! (`res.status(404)`), and the citation gate already anchors numeric literals.
//! `implicit_ok_markers()` returns `res.json(`, `res.send(`,
//! `res.status(200)`, `res.end(`, and `res.sendStatus(200)`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, SchemaType, SourceKind, is_valid_route_path};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments_in,
};
use crate::io::js_lex::JsLexTracker;

use super::{
    AdapterDiscovery, AdapterError, AdapterExclusion, AdapterProperty, AdapterRoute, AdapterSchema,
    DiscoverOptions, FrameworkAdapter, GlobPattern, path_template::normalize_path_template,
    route_key,
};

const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_UNSUPPORTED_PATH: &str = "unsupported_path";
const REASON_INVALID_URL: &str = "invalid_url";
const REASON_MISSING_PATH: &str = "missing_path";
const REASON_MOUNTED_ROUTER_UNRESOLVED: &str = "mounted_router_unresolved";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
/// Route path uses a framework form OpenAPI cannot express faithfully
/// (optional segment, wildcard); reported instead of inventing a path.
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";

const DYNAMIC_PATH: &str = "/<dynamic-url>";
const UNSUPPORTED_PATH: &str = "/<unsupported-path>";
const INVALID_PATH: &str = "/<invalid-url>";
const UNRESOLVED_MOUNT_SEGMENT: &str = "/<mounted-router-unresolved>";

const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Directory names skipped by both detection and discovery.
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "__pycache__",
    ".venv",
    "dist",
    "build",
    "coverage",
    "__mocks__",
];

const IMPLICIT_OK_MARKERS: &[&str] = &[
    "res.json(",
    "res.send(",
    "res.status(200)",
    "res.end(",
    "res.sendStatus(200)",
];

/// Express (JavaScript / TypeScript) adapter.
#[derive(Debug, Default)]
pub struct ExpressAdapter;

impl FrameworkAdapter for ExpressAdapter {
    fn id(&self) -> &'static str {
        "express"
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
        &[]
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        IMPLICIT_OK_MARKERS
    }
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

struct DetectBudget {
    files_read: usize,
}

impl DetectBudget {
    fn new() -> Self {
        Self { files_read: 0 }
    }

    fn exhausted(&self) -> bool {
        self.files_read >= MAX_DETECT_FILES
    }

    fn consume(&mut self) -> bool {
        if self.exhausted() {
            return false;
        }
        self.files_read += 1;
        true
    }
}

fn detect_walk(dir: &Path) -> bool {
    detect_walk_bounded(dir, 0, &mut DetectBudget::new())
}

fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if budget.exhausted() {
            break;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_name(&name) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if detect_walk_bounded(&path, depth + 1, budget) {
                return true;
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let is_js = is_js_source_name(&name);
        let is_package_json = name == "package.json";
        if !is_js && !is_package_json {
            continue;
        }
        let within_size = fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if !within_size || !budget.consume() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if is_package_json {
            if package_json_mentions_express(&content) {
                return true;
            }
        } else if js_file_mentions_express(&content) {
            return true;
        }
    }
    false
}

fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

fn is_js_source_name(name: &str) -> bool {
    matches!(
        Path::new(name).extension().and_then(|ext| ext.to_str()),
        Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts")
    )
}

fn package_json_mentions_express(content: &str) -> bool {
    content.contains("\"express\"") || content.contains("\"@types/express\"")
}

fn js_file_mentions_express(content: &str) -> bool {
    let lex = lex_js(content);
    let code = &lex.masked;
    if lex_imports_express(&lex) {
        return true;
    }
    let has_factory = contains_code_word(code, "express") || contains_code_word(code, "Router");
    if !has_factory {
        return false;
    }
    // `express()` / `Router()` plus at least one route-call-shaped method.
    [
        "get", "post", "put", "patch", "delete", "head", "options", "route",
    ]
    .iter()
    .any(|method| contains_code_method_call(code, method))
}

fn lex_imports_express(lex: &Lexed) -> bool {
    let bytes = lex.masked.as_bytes();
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
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        let word = &lex.masked[start..i];
        if word == "require" {
            let open = skip_ws(&lex.no_comments, i);
            if bytes.get(open) != Some(&b'(') {
                continue;
            }
            let lit_pos = skip_ws(&lex.no_comments, open + 1);
            if lex_literal_at(lex, lit_pos).and_then(|literal| literal.value.as_deref())
                == Some("express")
            {
                return true;
            }
        } else if word == "from" {
            let lit_pos = skip_ws(&lex.no_comments, i);
            if lex_literal_at(lex, lit_pos).and_then(|literal| literal.value.as_deref())
                == Some("express")
            {
                return true;
            }
        }
    }
    false
}

fn contains_code_word(code: &str, word: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find(word) {
        let idx = start + rel;
        let end = idx + word.len();
        let left = idx == 0 || !is_js_ident_byte(bytes[idx - 1]);
        let right = end == bytes.len() || !is_js_ident_byte(bytes[end]);
        if left && right {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn contains_code_method_call(code: &str, method: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find(method) {
        let idx = start + rel;
        let end = idx + method.len();
        let left_ok = idx > 0 && bytes[idx - 1] == b'.';
        let next_nonspace = bytes[end..]
            .iter()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace());
        let right_ok = next_nonspace == Some(b'(');
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

type CollectedFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_js_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_repo(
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

fn is_js_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    if directories
        .iter()
        .any(|dir| matches!(*dir, "tests" | "test" | "__tests__"))
    {
        return true;
    }
    let lower = file_name.to_ascii_lowercase();
    lower.contains(".test.") || lower.contains(".spec.")
}

fn walk_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "express: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "express: failed to read directory entry in {}: {err}",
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
                "express: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && is_js_source_name(&name) {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_js_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Line map and citation helpers
// ---------------------------------------------------------------------------

struct LineMap {
    line_starts: Vec<usize>,
    lines: Vec<String>,
}

impl LineMap {
    fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = Vec::new();
        let mut lines = Vec::new();
        let mut start = 0usize;
        for (idx, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                line_starts.push(start);
                let mut end = idx;
                if end > start && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
                lines.push(source[start..end].to_owned());
                start = idx + 1;
            }
        }
        if start < source.len() {
            line_starts.push(start);
            let mut end = source.len();
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(source[start..end].to_owned());
        }
        Self { line_starts, lines }
    }

    fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let index = self.line_starts.partition_point(|start| *start <= offset);
        index
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }

    fn citation(&self, file: &str, start_line: usize, end_line: usize) -> Citation {
        if self.lines.is_empty() {
            return Citation {
                file: file.to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: String::new(),
            };
        }
        let last = self.lines.len() - 1;
        let start = start_line.min(last);
        let max_end = start + MAX_SPAN_LINE_DIFF as usize;
        let end = end_line.min(max_end).min(last).max(start);
        Citation {
            file: file.to_owned(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet: self.lines[start..=end].join("\n"),
        }
    }
}

// ---------------------------------------------------------------------------
// JavaScript lexical scanner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsStringKind {
    Single,
    Double,
    TemplateStatic,
    TemplateDynamic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct JsString {
    start: usize,
    end: usize,
    content_start: usize,
    content_end: usize,
    kind: JsStringKind,
    /// Decoded literal value; `None` for dynamic templates or unterminated
    /// literals.
    value: Option<String>,
}

#[derive(Debug, Clone)]
struct Lexed {
    /// Source with comments blanked (strings and regexes intact), same bytes.
    no_comments: String,
    /// Source with comments, strings, templates, and regexes blanked (spaces
    /// and preserved newlines), same bytes.
    masked: String,
    strings: Vec<JsString>,
    regexes: Vec<(usize, usize)>,
}

fn is_js_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_js_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn blank_range(bytes: &mut [u8], start: usize, end: usize) {
    let len = bytes.len();
    for byte in &mut bytes[start.min(len)..end.min(len)] {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

fn lex_js(source: &str) -> Lexed {
    let bytes = source.as_bytes();
    let mut masked = bytes.to_vec();
    let mut no_comments = bytes.to_vec();
    let mut strings = Vec::new();
    let mut regexes = Vec::new();
    let mut tracker = JsLexTracker::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let start = i;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                blank_range(&mut masked, start, i);
                blank_range(&mut no_comments, start, i);
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                let end = if i + 1 < bytes.len() {
                    i + 2
                } else {
                    bytes.len()
                };
                blank_range(&mut masked, start, end);
                blank_range(&mut no_comments, start, end);
                i = end;
            }
            quote @ (b'\'' | b'"') => {
                if let Some((close, _)) = scan_js_quote(source, i, quote) {
                    let content_start = i + 1;
                    let content_end = close;
                    let raw = &source[content_start..content_end];
                    strings.push(JsString {
                        start: i,
                        end: close + 1,
                        content_start,
                        content_end,
                        kind: if quote == b'\'' {
                            JsStringKind::Single
                        } else {
                            JsStringKind::Double
                        },
                        value: decode_js_literal(raw, quote),
                    });
                    blank_range(&mut masked, i, close + 1);
                    tracker.on_literal();
                    i = close + 1;
                    continue;
                }
                // Unterminated same-line quote: treat as ordinary code (JSX
                // text like `don't` must not mask the rest of the file).
                tracker.on_operator();
                i += 1;
            }
            b'`' => {
                let (content_end, after_end, dynamic, terminated) = scan_template(source, i);
                let content_start = i + 1;
                let kind = if dynamic {
                    JsStringKind::TemplateDynamic
                } else {
                    JsStringKind::TemplateStatic
                };
                let value = if terminated && !dynamic {
                    decode_js_literal(&source[content_start..content_end], b'`')
                } else {
                    None
                };
                strings.push(JsString {
                    start: i,
                    end: after_end,
                    content_start,
                    content_end,
                    kind,
                    value,
                });
                blank_range(&mut masked, i, after_end);
                tracker.on_literal();
                i = after_end.max(i + 1);
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(end) = scan_js_regex(source, i) {
                    regexes.push((i, end));
                    blank_range(&mut masked, i, end);
                    tracker.on_literal();
                    i = end;
                } else {
                    i = tracker.consume_token(source, i);
                }
            }
            _ => i = tracker.consume_token(source, i),
        }
    }
    Lexed {
        no_comments: String::from_utf8(no_comments).expect("masking preserves UTF-8"),
        masked: String::from_utf8(masked).expect("masking preserves UTF-8"),
        strings,
        regexes,
    }
}
fn scan_js_quote(source: &str, quote_idx: usize, quote: u8) -> Option<(usize, bool)> {
    let bytes = source.as_bytes();
    let mut j = quote_idx + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => {
                if j + 1 >= bytes.len() {
                    return None;
                }
                j += 2;
            }
            b'\n' | b'\r' => return None,
            byte if byte == quote => return Some((j, true)),
            _ => j += 1,
        }
    }
    None
}

/// Scan a template literal starting at the opening backtick, returning
/// `(content_end, after_end, dynamic, terminated)`.
fn scan_template(source: &str, backtick_idx: usize) -> (usize, usize, bool, bool) {
    let (content_end, after_end, dynamic) = scan_template_inner(source, backtick_idx + 1);
    let terminated = content_end < source.len() && after_end > content_end;
    (content_end, after_end, dynamic, terminated)
}

fn scan_template_inner(source: &str, start: usize) -> (usize, usize, bool) {
    let bytes = source.as_bytes();
    let mut i = start;
    let mut dynamic = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i = bytes.len();
                }
            }
            b'`' => return (i, i + 1, dynamic),
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                dynamic = true;
                i = skip_template_expr(source, i + 2);
            }
            _ => i += 1,
        }
    }
    (bytes.len(), bytes.len(), dynamic)
}

fn skip_template_expr(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 1usize;
    let mut tracker = JsLexTracker::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"') => {
                if let Some((close, _)) = scan_js_quote(source, i, quote) {
                    tracker.on_literal();
                    i = close + 1;
                } else {
                    tracker.on_operator();
                    i += 1;
                }
            }
            b'`' => {
                let (_, after_end, _, _) = scan_template(source, i);
                tracker.on_literal();
                i = after_end.max(i + 1);
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'/' if tracker.regex_allowed() => {
                if let Some(after_end) = scan_js_regex(source, i) {
                    tracker.on_literal();
                    i = after_end;
                } else {
                    i = tracker.consume_token(source, i);
                }
            }
            b'{' => {
                depth += 1;
                i = tracker.consume_token(source, i);
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
                tracker.on_close_brace();
            }
            _ => i = tracker.consume_token(source, i),
        }
    }
    bytes.len()
}
fn scan_js_regex(source: &str, slash_idx: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(slash_idx) != Some(&b'/') {
        return None;
    }
    let mut i = slash_idx + 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() || bytes[i + 1] == b'\n' {
                    return None;
                }
                i += 2;
            }
            b'\n' | b'\r' => return None,
            b'[' if !in_class => {
                in_class = true;
                i += 1;
            }
            b']' if in_class => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                return Some(i);
            }
            _ => i += 1,
        }
    }
    None
}

fn decode_js_literal(raw: &str, _quote: u8) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let escaped = chars.next()?;
        match escaped {
            '\n' => {}
            '\r' => {
                if chars.clone().next() == Some('\n') {
                    chars.next();
                }
            }
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000c}'),
            'v' => out.push('\u{000b}'),
            '0' => out.push('\0'),
            'x' => {
                let mut hex = String::new();
                for _ in 0..2 {
                    hex.push(chars.next()?);
                }
                let value = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(value)?);
            }
            'u' => {
                if chars.clone().next() == Some('{') {
                    chars.next();
                    let mut hex = String::new();
                    loop {
                        let next = chars.next()?;
                        if next == '}' {
                            break;
                        }
                        hex.push(next);
                    }
                    let value = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(value)?);
                } else {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        hex.push(chars.next()?);
                    }
                    let value = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(value)?);
                }
            }
            other => out.push(other),
        }
    }
    Some(out)
}

fn find_matching_ts_angle_masked(masked: &str, open: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    if bytes.get(open) != Some(&b'<') {
        return None;
    }
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i] == b'>' && i > 0 && bytes[i - 1] == b'=' {
            i += 1;
            continue;
        }
        match bytes[i] {
            b'<' => depth += 1,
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

fn find_matching_masked(masked: &str, open: usize, open_byte: u8, close_byte: u8) -> Option<usize> {
    let bytes = masked.as_bytes();
    if bytes.get(open) != Some(&open_byte) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i] == open_byte {
            depth += 1;
        } else if bytes[i] == close_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn skip_ws(masked: &str, mut idx: usize) -> usize {
    let bytes = masked.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

fn trim_range(masked: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = masked.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.min(bytes.len());
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    (s, e)
}

fn split_top_level_masked(masked: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = masked.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut range_start = start;
    let mut i = start;
    while i < end && i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((range_start, i));
                range_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((range_start, end.min(bytes.len())));
    ranges
}

fn trim_whitespace_slice(text: &str, start: usize, end: usize) -> &str {
    let bytes = text.as_bytes();
    let mut s = start.min(bytes.len());
    let mut e = end.min(bytes.len());
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    &text[s..e]
}

fn is_simple_js_ident(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !is_js_ident_start(bytes[0]) {
        return false;
    }
    bytes.iter().all(|byte| is_js_ident_byte(*byte))
}

// ---------------------------------------------------------------------------
// Phase 1.5 TypeScript schema discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct TsTypeInfo {
    schema_type: SchemaType,
    optional: bool,
    /// Whether a `null` member appears in the type (distinct from
    /// `undefined`, which is only optional).
    nullable: bool,
    item_type: Option<SchemaType>,
    type_name: Option<String>,
    type_refs: Vec<String>,
}

/// Named TypeScript type aliases resolved to their underlying shape
/// (`type OrderStatus = "placed" | "cancelled"` -> string).
type TsAliases = HashMap<String, TsTypeInfo>;

impl TsTypeInfo {
    fn new(schema_type: SchemaType) -> Self {
        Self {
            schema_type,
            optional: false,
            nullable: false,
            item_type: None,
            type_name: None,
            type_refs: Vec::new(),
        }
    }

    fn with_refs(mut self, refs: impl IntoIterator<Item = String>) -> Self {
        for name in refs {
            if !self.type_refs.contains(&name) {
                self.type_refs.push(name);
            }
        }
        self
    }

    fn named(name: impl Into<String>) -> Self {
        let name = name.into();
        let mut info = Self::new(SchemaType::Object);
        info.type_name = Some(name.clone());
        info.type_refs.push(name);
        info
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TsPropertyInfo {
    name: String,
    schema_type: SchemaType,
    required: bool,
    nullable: bool,
    citation: Citation,
    item_type: Option<SchemaType>,
    type_name: Option<String>,
    type_refs: Vec<String>,
    /// File that declared this property, which resolves class names in its
    /// type (not necessarily the file of the derived schema when inherited
    /// from a cross-file base interface).
    declaring_file: usize,
}

impl TsPropertyInfo {
    fn to_metadata(&self) -> AdapterProperty {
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
struct TsSchemaDraft {
    name: String,
    bases: Vec<String>,
    citation: Citation,
    properties: Vec<TsPropertyInfo>,
}

fn scan_ts_schemas(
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

fn parse_interface_decl(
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

fn parse_type_alias_decl(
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

fn starts_with_keyword(text: &str, idx: usize, keyword: &str) -> bool {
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

fn base_type_name(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let before_generic = trimmed.split('<').next().unwrap_or(trimmed);
    let last = before_generic
        .rsplit('.')
        .next()
        .unwrap_or(before_generic)
        .trim();
    is_simple_js_ident(last).then(|| last.to_owned())
}

fn parse_ts_members(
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

fn skip_local_quoted(text: &str, idx: usize) -> Option<usize> {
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

fn parse_ts_member(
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

fn closing_local_quote(text: &str, start: usize, quote: u8) -> Option<usize> {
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

fn strip_outer_parens_ts(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !trimmed.starts_with('(') || !trimmed.ends_with(')') {
            return trimmed;
        }
        let bytes = trimmed.as_bytes();
        let mut depth = 0i32;
        let mut closes_at_end = false;
        let mut i = 0;
        while i < bytes.len() {
            if let Some(after) = skip_local_quoted(trimmed, i) {
                i = after;
                continue;
            }
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        closes_at_end = i == bytes.len() - 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if !closes_at_end {
            return trimmed;
        }
        text = &trimmed[1..trimmed.len() - 1];
    }
}

fn split_top_level_ts(text: &str, separator: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut angle = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        let byte = bytes[i];
        if byte == b'>' && i > 0 && bytes[i - 1] == b'=' {
            i += 1;
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            byte if byte == separator && depth == 0 && angle == 0 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

fn find_ts_generic(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut open = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' if depth == 0 && open.is_none() => {
                open = Some(i);
                depth += 1;
            }
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && let Some(start) = open
                {
                    if i == bytes.len() - 1 {
                        return Some((text[..start].trim(), &text[start + 1..i]));
                    }
                    return None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_ts_union(parts: &[&str], aliases: &TsAliases) -> TsTypeInfo {
    let mut optional = false;
    let mut nullable = false;
    let mut parsed = Vec::new();
    let mut refs = Vec::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part == "null" {
            optional = true;
            nullable = true;
            continue;
        }
        if matches!(part, "undefined" | "void") {
            optional = true;
            continue;
        }
        let ty = parse_ts_type(part, aliases);
        for name in &ty.type_refs {
            if !refs.contains(name) {
                refs.push(name.clone());
            }
        }
        parsed.push(ty);
    }
    let mut result = if parsed.is_empty() {
        TsTypeInfo::new(SchemaType::Null)
    } else if parsed.len() == 1 {
        let mut only = parsed.remove(0);
        only.type_refs.clear();
        only
    } else if parsed
        .iter()
        .all(|ty| ty.schema_type == parsed[0].schema_type)
    {
        let mut merged = TsTypeInfo::new(parsed[0].schema_type);
        if parsed[0].item_type.is_some()
            && parsed.iter().all(|t| t.item_type == parsed[0].item_type)
        {
            merged.item_type = parsed[0].item_type;
        }
        merged
    } else {
        TsTypeInfo::new(SchemaType::Object)
    };
    result.optional |= optional;
    result.nullable |= nullable;
    result.with_refs(refs)
}

fn parse_ts_type(text: &str, aliases: &TsAliases) -> TsTypeInfo {
    let trimmed = strip_outer_parens_ts(text);
    if trimmed.is_empty() {
        return TsTypeInfo::new(SchemaType::Object);
    }
    if matches!(trimmed, "null" | "undefined") {
        let mut info = TsTypeInfo::new(SchemaType::Null);
        info.optional = true;
        info.nullable = trimmed == "null";
        return info;
    }
    let union_parts = split_top_level_ts(trimmed, b'|');
    if union_parts.len() > 1 {
        return parse_ts_union(&union_parts, aliases);
    }
    let intersection_parts = split_top_level_ts(trimmed, b'&');
    if intersection_parts.len() > 1 {
        let mut refs = Vec::new();
        for part in intersection_parts {
            let ty = parse_ts_type(part, aliases);
            for name in ty.type_refs {
                if !refs.contains(&name) {
                    refs.push(name);
                }
            }
        }
        return TsTypeInfo::new(SchemaType::Object).with_refs(refs);
    }
    if let Some(base) = trimmed.strip_suffix("[]") {
        let inner = parse_ts_type(base, aliases);
        let mut info = TsTypeInfo::new(SchemaType::Array);
        info.item_type = Some(inner.schema_type);
        return info.with_refs(inner.type_refs);
    }
    if let Some((base, args)) = find_ts_generic(trimmed) {
        let last = base.rsplit('.').next().unwrap_or(base).trim();
        let generic_args: Vec<&str> = split_top_level_ts(args, b',')
            .into_iter()
            .map(str::trim)
            .filter(|arg| !arg.is_empty())
            .collect();
        match last {
            "Array" | "ReadonlyArray" | "Set" | "ReadonlySet" | "Iterable" | "IterableIterator" => {
                let mut info = TsTypeInfo::new(SchemaType::Array);
                if let Some(first) = generic_args.first() {
                    let inner = parse_ts_type(first, aliases);
                    info.item_type = Some(inner.schema_type);
                    return info.with_refs(inner.type_refs);
                }
                return info;
            }
            "Promise" | "Readonly" | "Partial" | "Required" | "Awaited" => {
                if let Some(first) = generic_args.first() {
                    return parse_ts_type(first, aliases);
                }
                return TsTypeInfo::new(SchemaType::Object);
            }
            "Record" | "Map" | "ReadonlyMap" | "WeakMap" | "Redis" | "Object" => {
                let mut refs = Vec::new();
                for arg in &generic_args {
                    for name in parse_ts_type(arg, aliases).type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return TsTypeInfo::new(SchemaType::Object).with_refs(refs);
            }
            _ => {
                let mut info = TsTypeInfo::named(last.to_owned());
                let mut refs = info.type_refs.clone();
                for arg in &generic_args {
                    for name in parse_ts_type(arg, aliases).type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                info.type_refs = refs;
                return info;
            }
        }
    }
    match trimmed {
        "string" | "String" | "Date" | "RegExp" | "Buffer" | "Uint8Array" => {
            TsTypeInfo::new(SchemaType::String)
        }
        "number" | "Number" | "bigint" | "BigInt" => TsTypeInfo::new(SchemaType::Number),
        "boolean" | "Boolean" => TsTypeInfo::new(SchemaType::Boolean),
        "true" | "false" => TsTypeInfo::new(SchemaType::Boolean),
        "any" | "unknown" | "object" | "Object" | "never" => TsTypeInfo::new(SchemaType::Object),
        _ if trimmed.starts_with('\'') || trimmed.starts_with('"') || trimmed.starts_with('`') => {
            TsTypeInfo::new(SchemaType::String)
        }
        _ if trimmed
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_digit() || byte == b'-')
            && trimmed
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_')) =>
        {
            TsTypeInfo::new(SchemaType::Number)
        }
        _ if is_simple_js_ident(trimmed) => match aliases.get(trimmed) {
            Some(alias) => alias.clone(),
            None => TsTypeInfo::named(trimmed),
        },
        _ => TsTypeInfo::new(SchemaType::Object),
    }
}

/// One raw `type Name = <rhs>` declaration (object aliases excluded: they are
/// discovered as schemas by [`scan_ts_schemas`]).
struct RawTsAlias {
    name: String,
    rhs: String,
}

/// Collect non-object TypeScript type aliases from one file.
///
/// Generic aliases are skipped: their right-hand side may reference type
/// parameters that cannot be resolved without substitution.
fn collect_ts_alias_decls(lex: &Lexed) -> Vec<RawTsAlias> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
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
        if &masked[start..i] != "type" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let name_start = skip_ws(masked, i);
        if name_start >= bytes.len() || !is_js_ident_start(bytes[name_start]) {
            continue;
        }
        let mut name_end = name_start + 1;
        while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
            name_end += 1;
        }
        let name = masked[name_start..name_end].to_owned();
        let mut pos = skip_ws(masked, name_end);
        if bytes.get(pos) == Some(&b'<') {
            // Generic alias: skip the whole declaration.
            let Some(close) = find_matching_ts_angle_masked(masked, pos) else {
                continue;
            };
            pos = skip_ws(masked, close + 1);
            if bytes.get(pos) != Some(&b'=') {
                continue;
            }
            i = skip_ws(masked, pos + 1);
            continue;
        }
        if bytes.get(pos) != Some(&b'=') {
            continue;
        }
        pos = skip_ws(masked, pos + 1);
        if bytes.get(pos) == Some(&b'{') {
            // Object alias: already discovered as a schema.
            continue;
        }
        let rhs_start = pos;
        let mut depth = 0i32;
        while pos < bytes.len() {
            let byte = bytes[pos];
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'<' => depth += 1,
                b'>' if pos > 0 && bytes[pos - 1] == b'=' => {}
                b'>' if depth > 0 => depth -= 1,
                b';' if depth == 0 => break,
                b'\n' | b'\r' if depth == 0 => {
                    let before = trim_whitespace_slice(&lex.no_comments, rhs_start, pos);
                    let mut next = pos;
                    while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                        next += 1;
                    }
                    let continues = before.ends_with('|')
                        || before.ends_with('&')
                        || before.ends_with(',')
                        || before.ends_with('<')
                        || before.ends_with('(')
                        || before.ends_with('[')
                        || matches!(bytes.get(next), Some(b'|' | b'&'));
                    if !continues {
                        break;
                    }
                }
                _ => {}
            }
            pos += 1;
        }
        let rhs = trim_whitespace_slice(&lex.no_comments, rhs_start, pos);
        if !rhs.is_empty() {
            out.push(RawTsAlias {
                name,
                rhs: rhs.to_owned(),
            });
        }
        i = pos.max(i);
    }
    out
}

/// Resolve raw aliases to their parsed shapes, following alias-to-alias
/// references to a fixed point (bounded by the alias count, so cycles simply
/// keep their last named form and terminate).
fn resolve_ts_aliases(raw: &[RawTsAlias]) -> TsAliases {
    // First declaration wins, matching schema dedupe order (files are scanned
    // in sorted order).
    let mut unique: Vec<&RawTsAlias> = Vec::new();
    let mut seen = HashSet::new();
    for alias in raw {
        if seen.insert(alias.name.as_str()) {
            unique.push(alias);
        }
    }
    let mut aliases = TsAliases::new();
    for _ in 0..=unique.len() {
        let mut changed = false;
        for alias in &unique {
            let info = parse_ts_type(&alias.rhs, &aliases);
            if aliases.get(&alias.name) != Some(&info) {
                aliases.insert(alias.name.clone(), info);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // A pure alias cycle (`type F = G; type G = F;`) has no underlying schema:
    // drop the dangling name instead of reporting it as a type_name. Cyclic
    // names are collected before any is cleared, so the result does not depend
    // on map iteration order.
    let names: Vec<String> = aliases.keys().cloned().collect();
    let mut cyclic_names = HashSet::new();
    for name in &names {
        let mut seen = HashSet::new();
        let mut path = Vec::new();
        let mut current = name.clone();
        loop {
            if !seen.insert(current.clone()) {
                cyclic_names.extend(path);
                break;
            }
            path.push(current.clone());
            match aliases
                .get(&current)
                .and_then(|info| info.type_name.clone())
            {
                Some(next) => current = next,
                None => break,
            }
        }
    }
    for name in cyclic_names {
        if let Some(info) = aliases.get_mut(&name) {
            info.type_name = None;
            info.type_refs.clear();
        }
    }
    aliases
}

fn resolve_ts_schema_drafts(drafts: &[TsSchemaDraft]) -> Vec<TsSchemaDraft> {
    let mut by_name: HashMap<&str, &TsSchemaDraft> = HashMap::new();
    for draft in drafts {
        by_name.entry(draft.name.as_str()).or_insert(draft);
    }
    fn collect(
        name: &str,
        by_name: &HashMap<&str, &TsSchemaDraft>,
        visiting: &mut HashSet<String>,
        out: &mut Vec<TsPropertyInfo>,
    ) {
        if !visiting.insert(name.to_owned()) {
            return;
        }
        let Some(draft) = by_name.get(name) else {
            visiting.remove(name);
            return;
        };
        for base in &draft.bases {
            collect(base, by_name, visiting, out);
        }
        for prop in &draft.properties {
            if let Some(existing) = out.iter_mut().find(|p| p.name == prop.name) {
                *existing = prop.clone();
            } else {
                out.push(prop.clone());
            }
        }
        visiting.remove(name);
    }
    let mut resolved = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let mut properties = Vec::new();
        let mut visiting = HashSet::new();
        for base in &draft.bases {
            collect(base, &by_name, &mut visiting, &mut properties);
        }
        for prop in &draft.properties {
            if let Some(existing) = properties.iter_mut().find(|p| p.name == prop.name) {
                *existing = prop.clone();
            } else {
                properties.push(prop.clone());
            }
        }
        resolved.push(TsSchemaDraft {
            name: draft.name.clone(),
            bases: Vec::new(),
            citation: draft.citation.clone(),
            properties,
        });
    }
    resolved
}

impl TsSchemaDraft {
    fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        for property in self.properties {
            schema
                .property_metadata
                .entry(property.name.clone())
                .or_insert_with(|| property.to_metadata());
            schema
                .property_spans
                .entry(property.name.clone())
                .or_insert(property.citation);
        }
        schema
    }
}

// ---------------------------------------------------------------------------
// Declarations, imports, and handler definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeclKind {
    App,
    Router,
    Import,
    Function,
    Other,
}

#[derive(Debug, Clone, Default)]
struct DeclAnalysis {
    decls: HashMap<String, DeclKind>,
    express_names: HashSet<String>,
    router_ctors: HashSet<String>,
    exported_names: HashSet<String>,
}

fn collect_decls(lex: &Lexed) -> DeclAnalysis {
    let mut analysis = DeclAnalysis::default();
    analysis.express_names.insert("express".to_owned());
    analysis.router_ctors.insert("Router".to_owned());
    collect_module_imports(lex, &mut analysis);

    let masked = &lex.masked;
    let bytes = masked.as_bytes();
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
        let word = &masked[start..i];
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        if matches!(word, "const" | "let" | "var") {
            let exported = preceded_by_export(masked, start);
            let name_start = skip_ws(masked, i);
            if name_start >= bytes.len() || !is_js_ident_start(bytes[name_start]) {
                continue;
            }
            let mut name_end = name_start + 1;
            while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
                name_end += 1;
            }
            let name = masked[name_start..name_end].to_owned();
            if let Some(eq) = find_top_level_assign(masked, name_end) {
                let init = skip_ws(masked, eq + 1);
                let kind = classify_initializer(lex, &analysis, init);
                // First declaration wins. A later `router = otherRouter`
                // reassignment is not modelled, so the name keeps the kind of
                // its first binding: a documented over-approximation that can
                // only union mount prefixes, never drop a router.
                analysis.decls.entry(name.clone()).or_insert(kind);
                if exported {
                    analysis.exported_names.insert(name);
                }
            }
            i = name_end;
        } else if word == "function" {
            let name_start = skip_ws(masked, i);
            if name_start < bytes.len() && is_js_ident_start(bytes[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
                    name_end += 1;
                }
                let name = masked[name_start..name_end].to_owned();
                let exported = preceded_by_export(masked, start);
                analysis
                    .decls
                    .entry(name.clone())
                    .or_insert(DeclKind::Function);
                if exported {
                    analysis.exported_names.insert(name);
                }
                i = name_end;
            }
        } else if word == "class" {
            let name_start = skip_ws(masked, i);
            if name_start < bytes.len() && is_js_ident_start(bytes[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
                    name_end += 1;
                }
                let name = masked[name_start..name_end].to_owned();
                analysis.decls.entry(name).or_insert(DeclKind::Other);
                i = name_end;
            }
        }
    }
    collect_exports(lex, &mut analysis);
    analysis
}

fn preceded_by_export(masked: &str, keyword_start: usize) -> bool {
    let bytes = masked.as_bytes();
    let mut j = keyword_start;
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    j < end && &masked[j..end] == "export"
}

fn find_top_level_assign(masked: &str, from: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' if depth > 0 => depth -= 1,
            b';' | b'\n' | b'\r' if depth == 0 => return None,
            b'=' if depth == 0
                && bytes.get(i + 1) != Some(&b'=')
                && bytes.get(i + 1) != Some(&b'>')
                && bytes.get(i.wrapping_sub(1)) != Some(&b'=') =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn add_name_from_assignment_prefix(prefix: &str, analysis: &mut DeclAnalysis) {
    let Some(eq) = prefix.rfind('=') else {
        return;
    };
    let before = prefix[..eq].trim_end();
    if let Some(open) = before.find('{') {
        let Some(close) = before.rfind('}') else {
            return;
        };
        if close > open {
            let inside = &before[open + 1..close];
            for part in inside.split(',') {
                let entry = part.trim();
                if entry.is_empty() {
                    continue;
                }
                let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                let bound = entry
                    .rsplit(" as ")
                    .next()
                    .or_else(|| entry.rsplit(':').next())
                    .unwrap_or(entry)
                    .trim();
                if is_simple_js_ident(bound) {
                    analysis.router_ctors.insert(bound.to_owned());
                    analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                }
            }
        }
        return;
    }
    let bytes = before.as_bytes();
    let mut j = before.len();
    while j > 0 && !is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    if j < end {
        let name = &before[j..end];
        if is_simple_js_ident(name) && !matches!(name, "const" | "let" | "var" | "import") {
            analysis.express_names.insert(name.to_owned());
            analysis.decls.insert(name.to_owned(), DeclKind::Import);
        }
    }
}

fn collect_module_imports(lex: &Lexed, analysis: &mut DeclAnalysis) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    // `require('express')` assignments and destructuring.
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
        if &masked[start..i] != "require" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let open = skip_ws(&lex.no_comments, i);
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let lit_pos = skip_ws(&lex.no_comments, open + 1);
        let Some(lit) = lex_string_at(lex, lit_pos) else {
            continue;
        };
        if lit.value.as_deref() != Some("express") {
            continue;
        }
        let after_lit = skip_ws(masked, lit.end);
        let after_call = if bytes.get(after_lit) == Some(&b')') {
            after_lit + 1
        } else {
            continue;
        };
        let after_call = skip_ws(masked, after_call);
        let is_router_chain = bytes.get(after_call) == Some(&b'.')
            && starts_with_keyword(masked, skip_ws(masked, after_call + 1), "Router");
        let stmt_start = masked[..start]
            .rfind([';', '\n', '\r'])
            .map_or(0, |idx| idx + 1);
        let prefix = &masked[stmt_start..start];
        if !is_router_chain {
            add_name_from_assignment_prefix(prefix, analysis);
        } else if let Some(router_open) = masked[after_call..].find('(') {
            let _ = router_open;
            // `require('express').Router()` assigned to a name.
            add_router_chain_assignment(prefix, analysis);
        }
    }
    // ES import declarations mentioning express.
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
        if &masked[start..i] != "import" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let mut p = skip_ws(masked, i);
        if starts_with_keyword(masked, p, "type") {
            continue;
        }
        let clause_start = p;
        let mut from_pos = None;
        let mut stmt_end = bytes.len();
        while p < bytes.len() {
            if bytes[p] == b';' {
                stmt_end = p + 1;
                break;
            }
            if bytes[p] == b'\n' {
                let next = skip_ws(masked, p + 1);
                if !matches!(
                    bytes.get(next),
                    Some(b'{' | b'*' | b',' | b'}' | b'\'' | b'"')
                ) {
                    stmt_end = p + 1;
                    break;
                }
            }
            if bytes[p].is_ascii_alphabetic() || bytes[p] == b'_' || bytes[p] == b'$' {
                let word_start = p;
                p += 1;
                while p < bytes.len() && is_js_ident_byte(bytes[p]) {
                    p += 1;
                }
                if &masked[word_start..p] == "from" {
                    from_pos = Some(word_start);
                    break;
                }
                continue;
            }
            if matches!(bytes[p], b'\'' | b'"' | b'`')
                && let Some(string) = lex_string_at(lex, p)
            {
                p = string.end;
                continue;
            }
            p += 1;
        }
        let Some(from_pos) = from_pos else {
            i = stmt_end.max(i);
            continue;
        };
        let literal_pos = skip_ws(&lex.no_comments, from_pos + "from".len());
        let Some(lit) = lex_string_at(lex, literal_pos) else {
            i = stmt_end.max(i);
            continue;
        };
        let mut end = lit.end;
        while end < bytes.len() && bytes[end] != b';' && bytes[end] != b'\n' {
            end += 1;
        }
        if bytes.get(end) == Some(&b';') {
            end += 1;
        }
        let clause = &masked[clause_start..from_pos];
        let clause = clause.trim();
        if lit.value.as_deref() != Some("express") {
            if let Some(open) = clause.find('{') {
                let before = clause[..open].trim().trim_end_matches(',').trim();
                if !before.is_empty() {
                    if let Some(rest) = before.strip_prefix('*') {
                        let alias = rest.trim().strip_prefix("as").map(str::trim);
                        if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                            analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                        }
                    } else if is_simple_js_ident(before) {
                        analysis.decls.insert(before.to_owned(), DeclKind::Import);
                    }
                }
                if let Some(close) = clause.rfind('}') {
                    let inside = &clause[open + 1..close];
                    for part in inside.split(',') {
                        let entry = part.trim();
                        if entry.is_empty() {
                            continue;
                        }
                        let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                        let mut pieces = entry.split_whitespace();
                        let imported = pieces.next().unwrap_or("");
                        let bound = if pieces.next() == Some("as") {
                            pieces.next().unwrap_or(imported)
                        } else {
                            imported
                        };
                        if is_simple_js_ident(bound) {
                            analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                        }
                    }
                }
            } else if let Some(rest) = clause.strip_prefix('*') {
                let alias = rest.trim().strip_prefix("as").map(str::trim);
                if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                    analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                }
            } else if let Some(first) = clause.split(',').next() {
                let name = first.trim();
                if is_simple_js_ident(name) {
                    analysis.decls.insert(name.to_owned(), DeclKind::Import);
                }
            }
        } else {
            if let Some(open) = clause.find('{') {
                let before = clause[..open].trim().trim_end_matches(',').trim();
                if !before.is_empty() {
                    if let Some(rest) = before.strip_prefix("*") {
                        let alias = rest.trim().strip_prefix("as").map(str::trim);
                        if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                            analysis.express_names.insert(alias.to_owned());
                            analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                        }
                    } else if is_simple_js_ident(before) {
                        analysis.express_names.insert(before.to_owned());
                        analysis.decls.insert(before.to_owned(), DeclKind::Import);
                    }
                }
                if let Some(close) = clause.rfind('}') {
                    let inside = &clause[open + 1..close];
                    for part in inside.split(',') {
                        let entry = part.trim();
                        if entry.is_empty() {
                            continue;
                        }
                        let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                        let mut pieces = entry.split_whitespace();
                        let imported = pieces.next().unwrap_or("");
                        let bound = if pieces.next() == Some("as") {
                            pieces.next().unwrap_or(imported)
                        } else {
                            imported
                        };
                        if imported == "Router" && is_simple_js_ident(bound) {
                            analysis.router_ctors.insert(bound.to_owned());
                            analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                        } else if is_simple_js_ident(bound) {
                            analysis.decls.insert(bound.to_owned(), DeclKind::Import);
                        }
                    }
                }
            } else if let Some(rest) = clause.strip_prefix("*") {
                let alias = rest.trim().strip_prefix("as").map(str::trim);
                if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
                    analysis.express_names.insert(alias.to_owned());
                    analysis.decls.insert(alias.to_owned(), DeclKind::Import);
                }
            } else if let Some(first) = clause.split(',').next() {
                let name = first.trim();
                if is_simple_js_ident(name) {
                    analysis.express_names.insert(name.to_owned());
                    analysis.decls.insert(name.to_owned(), DeclKind::Import);
                }
            }
        }
        i = end.max(i);
    }
}

fn add_router_chain_assignment(prefix: &str, analysis: &mut DeclAnalysis) {
    let Some(eq) = prefix.rfind('=') else {
        return;
    };
    let before = prefix[..eq].trim_end();
    let bytes = before.as_bytes();
    let mut j = before.len();
    while j > 0 && !is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    if j < end {
        let name = &before[j..end];
        if is_simple_js_ident(name) && !matches!(name, "const" | "let" | "var") {
            analysis.decls.insert(name.to_owned(), DeclKind::Router);
        }
    }
}

fn collect_exports(lex: &Lexed, analysis: &mut DeclAnalysis) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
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
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        match &masked[start..i] {
            "export" => {
                let after = skip_ws(masked, i);
                if starts_with_keyword(masked, after, "default") {
                    let value = skip_ws(masked, after + "default".len());
                    if starts_with_keyword(masked, value, "function")
                        || starts_with_keyword(masked, value, "class")
                    {
                        continue;
                    }
                    record_exported_value(masked, value, analysis);
                } else if bytes.get(after) == Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'>')
                {
                    let value = skip_ws(masked, after + 1);
                    record_exported_value(masked, value, analysis);
                } else if bytes.get(after) == Some(&b'{')
                    && let Some(close) = find_matching_masked(masked, after, b'{', b'}')
                {
                    let inside = &masked[after + 1..close];
                    for part in inside.split(',') {
                        let entry = part.trim();
                        if entry.is_empty() {
                            continue;
                        }
                        let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                        let local = entry.split_whitespace().next().unwrap_or(entry);
                        if is_simple_js_ident(local) {
                            analysis.exported_names.insert(local.to_owned());
                        }
                    }
                    i = close + 1;
                }
            }
            "module" => {
                let after = skip_ws(masked, i);
                if bytes.get(after) == Some(&b'.') {
                    let prop = skip_ws(masked, after + 1);
                    if starts_with_keyword(masked, prop, "exports") {
                        record_export_assignment(masked, prop + "exports".len(), analysis);
                    }
                }
            }
            "exports" => {
                let after = skip_ws(masked, i);
                if bytes.get(after) == Some(&b'.') {
                    let prop = skip_ws(masked, after + 1);
                    if let Some((_, prop_end)) = parse_ident_at(masked, prop) {
                        record_export_assignment(masked, prop_end, analysis);
                    }
                } else if bytes.get(after) == Some(&b'[') {
                    record_export_assignment(masked, after, analysis);
                }
            }
            _ => {}
        }
    }
}

fn record_export_assignment(masked: &str, from: usize, analysis: &mut DeclAnalysis) {
    let bytes = masked.as_bytes();
    let mut pos = skip_ws(masked, from);
    if bytes.get(pos) == Some(&b'[') {
        let Some(close) = find_matching_masked(masked, pos, b'[', b']') else {
            return;
        };
        pos = skip_ws(masked, close + 1);
    }
    if bytes.get(pos) == Some(&b'=')
        && bytes.get(pos + 1) != Some(&b'=')
        && bytes.get(pos + 1) != Some(&b'>')
    {
        let value = skip_ws(masked, pos + 1);
        record_exported_value(masked, value, analysis);
    }
}

fn record_exported_value(masked: &str, value: usize, analysis: &mut DeclAnalysis) {
    let bytes = masked.as_bytes();
    if bytes.get(value) == Some(&b'{') {
        collect_object_export_bindings(masked, value, analysis);
    } else if let Some((name, _)) = parse_ident_at(masked, value) {
        analysis.exported_names.insert(name);
    }
}

fn collect_object_export_bindings(masked: &str, open: usize, analysis: &mut DeclAnalysis) {
    let Some(close) = find_matching_masked(masked, open, b'{', b'}') else {
        return;
    };
    for (start, end) in split_top_level_masked(masked, open + 1, close) {
        let (start, end) = trim_range(masked, start, end);
        if start >= end {
            continue;
        }
        let entry = trim_whitespace_slice(masked, start, end);
        let entry = entry.strip_prefix("...").unwrap_or(entry).trim();
        if entry.is_empty() {
            continue;
        }
        let value = if let Some(colon) = top_level_colon(entry) {
            entry[colon + 1..].trim()
        } else {
            entry
        };
        if is_simple_js_ident(value) {
            analysis.exported_names.insert(value.to_owned());
        }
    }
}

fn top_level_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_ident_at(text: &str, idx: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if idx >= bytes.len() || !is_js_ident_start(bytes[idx]) {
        return None;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_js_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((text[idx..end].to_owned(), end))
}

fn lex_string_at(lex: &Lexed, idx: usize) -> Option<&JsString> {
    lex.strings
        .iter()
        .find(|literal| literal.start == idx && literal.value.is_some())
}

fn find_dotted_call(masked: &str, start: usize) -> Option<(Vec<String>, usize)> {
    let bytes = masked.as_bytes();
    let mut pos = skip_ws(masked, start);
    let (first, mut end) = parse_ident_at(masked, pos)?;
    let mut parts = vec![first];
    loop {
        let dot = skip_ws(masked, end);
        if bytes.get(dot) != Some(&b'.') {
            break;
        }
        let next = skip_ws(masked, dot + 1);
        let Some((part, part_end)) = parse_ident_at(masked, next) else {
            break;
        };
        parts.push(part);
        end = part_end;
    }
    pos = skip_ws(masked, end);
    if bytes.get(pos) == Some(&b'(') {
        Some((parts, pos))
    } else {
        None
    }
}

fn classify_initializer(lex: &Lexed, analysis: &DeclAnalysis, init: usize) -> DeclKind {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    if init >= bytes.len() {
        return DeclKind::Other;
    }
    let pos = skip_ws(masked, init);
    if starts_with_keyword(masked, pos, "require") {
        let open = skip_ws(masked, pos + "require".len());
        if bytes.get(open) == Some(&b'(')
            && let lit_pos = skip_ws(&lex.no_comments, open + 1)
            && let Some(lit) = lex_string_at(lex, lit_pos)
            && lit.value.as_deref() == Some("express")
            && let Some(close) = find_matching_masked(masked, open, b'(', b')')
        {
            let mut after = skip_ws(masked, close + 1);
            if bytes.get(after) == Some(&b'.') {
                let prop = skip_ws(masked, after + 1);
                if starts_with_keyword(masked, prop, "Router") {
                    return DeclKind::Router;
                }
                if let Some((name, end)) = parse_ident_at(masked, prop)
                    && name == "default"
                {
                    after = skip_ws(masked, end);
                }
            }
            if bytes.get(after) == Some(&b'(') {
                return DeclKind::App;
            }
        }
        return DeclKind::Import;
    }
    // Function/class/arrow expressions are checked before dotted calls: for
    // `const pick = function () { ... }` the word `function` is followed by
    // `(`, which `find_dotted_call` would otherwise read as a call to a
    // non-router and classify as `Other`.
    if starts_with_keyword(masked, pos, "function")
        || starts_with_keyword(masked, pos, "class")
        || starts_arrow_function(masked, pos).is_some()
        || starts_with_keyword(masked, pos, "async")
            && starts_with_keyword(masked, skip_ws(masked, pos + "async".len()), "function")
    {
        return DeclKind::Function;
    }
    if let Some((parts, _call_pos)) = find_dotted_call(masked, pos) {
        if parts.len() == 1 {
            if analysis.express_names.contains(&parts[0]) {
                return DeclKind::App;
            }
            if analysis.router_ctors.contains(&parts[0]) {
                return DeclKind::Router;
            }
        } else if parts.last().is_some_and(|part| part == "Router")
            && parts
                .first()
                .is_some_and(|first| analysis.express_names.contains(first))
        {
            return DeclKind::Router;
        } else if parts.last().is_some_and(|part| part == "default")
            && parts
                .first()
                .is_some_and(|first| analysis.express_names.contains(first))
        {
            return DeclKind::App;
        }
        return DeclKind::Other;
    }
    if starts_with_keyword(masked, pos, "require") {
        return DeclKind::Import;
    }
    DeclKind::Other
}

fn starts_arrow_function(masked: &str, init: usize) -> Option<(usize, usize)> {
    let bytes = masked.as_bytes();
    let mut p = skip_ws(masked, init);
    if starts_with_keyword(masked, p, "async") {
        p = skip_ws(masked, p + "async".len());
    }
    if p >= bytes.len() {
        return None;
    }
    let param_close = if bytes[p] == b'(' {
        p = find_matching_masked(masked, p, b'(', b')')?;
        p
    } else if is_js_ident_start(bytes[p]) {
        let (_, end) = parse_ident_at(masked, p)?;
        end - 1
    } else {
        return None;
    };
    let mut q = skip_ws(masked, param_close + 1);
    if bytes.get(q) == Some(&b':') {
        q = find_arrow_after_type(masked, q + 1)?;
    }
    if masked.get(q..q + 2) == Some("=>") {
        Some((q, q + 2))
    } else {
        None
    }
}

fn find_arrow_after_type(masked: &str, from: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if bytes[i + 1] == b'>' && depth == 0 => return Some(i),
            b';' if depth == 0 => return None,
            b'\n' if depth == 0 => {
                let next = skip_ws(masked, i + 1);
                if !matches!(
                    bytes.get(next),
                    Some(b'|' | b'&' | b')' | b']' | b'}' | b'=')
                ) {
                    return None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_body_end(masked: &str, arrow_end: usize) -> usize {
    let bytes = masked.as_bytes();
    let body_start = skip_ws(masked, arrow_end);
    if bytes.get(body_start) == Some(&b'{')
        && let Some(close) = find_matching_masked(masked, body_start, b'{', b'}')
    {
        return close + 1;
    }
    let mut depth = 0i32;
    let mut i = body_start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => return i + 1,
            b'\n' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

#[derive(Clone)]
struct HandlerDecl {
    start: usize,
    /// First byte of the function body: the `{` for block bodies, or the
    /// expression start for concise arrow bodies.
    body_open: usize,
    body_end: usize,
    /// True when the body is a braced block (returns are scanned inside it);
    /// false for a concise arrow body whose whole expression is returned.
    block_body: bool,
    citation: Citation,
}

fn scan_handler_decls(lex: &Lexed, lines: &LineMap, rel: &str) -> HashMap<String, HandlerDecl> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut handlers = HashMap::new();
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
        let word = &masked[start..i];
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        if word == "function" {
            let mut p = skip_ws(masked, i);
            if bytes.get(p) == Some(&b'*') {
                p = skip_ws(masked, p + 1);
            }
            let Some((name, name_end)) = parse_ident_at(masked, p) else {
                continue;
            };
            let mut q = skip_ws(masked, name_end);
            if bytes.get(q) == Some(&b'<')
                && let Some(close) = find_matching_ts_angle_masked(masked, q)
            {
                q = skip_ws(masked, close + 1);
            }
            if bytes.get(q) != Some(&b'(') {
                continue;
            }
            let Some(param_close) = find_matching_masked(masked, q, b'(', b')') else {
                continue;
            };
            let Some(body_open) = find_body_open(masked, param_close + 1) else {
                continue;
            };
            let Some(body_close) = find_matching_masked(masked, body_open, b'{', b'}') else {
                continue;
            };
            let citation =
                lines.citation(rel, lines.line_index(start), lines.line_index(body_open));
            handlers.entry(name).or_insert(HandlerDecl {
                start,
                body_open,
                body_end: body_close + 1,
                block_body: true,
                citation,
            });
            i = body_close + 1;
            continue;
        }
        if matches!(word, "const" | "let" | "var") {
            let name_start = skip_ws(masked, i);
            let Some((name, name_end)) = parse_ident_at(masked, name_start) else {
                continue;
            };
            let mut q = name_end;
            // Skip an optional TypeScript type annotation before `=`.
            if bytes.get(skip_ws(masked, q)) == Some(&b':') {
                q = skip_ws(masked, q) + 1;
                let mut depth = 0i32;
                while q < bytes.len() {
                    match bytes[q] {
                        b'(' | b'[' | b'{' => depth += 1,
                        b')' | b']' | b'}' => depth -= 1,
                        b'<' => depth += 1,
                        b'>' if q > 0 && bytes[q - 1] == b'=' => {}
                        b'>' if depth > 0 => depth -= 1,
                        b'=' if depth == 0 && bytes.get(q + 1) == Some(&b'>') => {}
                        b'=' if depth == 0 => break,
                        b';' | b'\n' if depth == 0 => break,
                        _ => {}
                    }
                    q += 1;
                }
            }
            let Some(eq) = find_top_level_assign(masked, name_end) else {
                continue;
            };
            let init = skip_ws(masked, eq + 1);
            let parsed = if starts_with_keyword(masked, init, "function")
                || starts_with_keyword(masked, init, "async")
                    && starts_with_keyword(
                        masked,
                        skip_ws(masked, skip_ws(masked, init) + "async".len()),
                        "function",
                    ) {
                parse_named_function_expr(masked, init).map(
                    |(sig_start, body_open, body_end, cite_end)| {
                        (sig_start, cite_end, body_open, body_end, true)
                    },
                )
            } else {
                starts_arrow_function(masked, init).map(|(arrow_start, arrow_end)| {
                    let body_open = skip_ws(masked, arrow_end);
                    let block_body = bytes.get(body_open) == Some(&b'{');
                    let body_end = find_body_end(masked, arrow_end);
                    (arrow_start, arrow_end, body_open, body_end, block_body)
                })
            };
            if let Some((sig_start, cite_end, body_open, body_end, block_body)) = parsed {
                let citation = lines.citation(
                    rel,
                    lines.line_index(start),
                    lines.line_index(cite_end.saturating_sub(1).max(sig_start)),
                );
                handlers.entry(name).or_insert(HandlerDecl {
                    start,
                    body_open,
                    body_end,
                    block_body,
                    citation,
                });
                i = body_end.max(i);
                continue;
            }
        }
    }
    handlers
}

fn parse_named_function_expr(masked: &str, init: usize) -> Option<(usize, usize, usize, usize)> {
    let bytes = masked.as_bytes();
    let mut p = skip_ws(masked, init);
    if starts_with_keyword(masked, p, "async") {
        p = skip_ws(masked, p + "async".len());
    }
    if !starts_with_keyword(masked, p, "function") {
        return None;
    }
    p = skip_ws(masked, p + "function".len());
    if bytes.get(p) == Some(&b'*') {
        p = skip_ws(masked, p + 1);
    }
    if let Some((_, end)) = parse_ident_at(masked, p) {
        p = skip_ws(masked, end);
    }
    if bytes.get(p) == Some(&b'<')
        && let Some(close) = find_matching_ts_angle_masked(masked, p)
    {
        p = skip_ws(masked, close + 1);
    }
    if bytes.get(p) != Some(&b'(') {
        return None;
    }
    let close = find_matching_masked(masked, p, b'(', b')')?;
    let body_open = find_body_open(masked, close + 1)?;
    let body_close = find_matching_masked(masked, body_open, b'{', b'}')?;
    Some((init, body_open, body_close + 1, body_open))
}

fn find_body_open(masked: &str, from: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' if depth <= 0 => return Some(i),
            b';' if depth <= 0 => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Module import/export bindings (cross-file router resolution)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum ImportedName {
    Default,
    Named(String),
    Namespace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ImportBinding {
    specifier: String,
    imported: ImportedName,
}

/// What an exported name refers to inside its defining module.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExportBinding {
    /// A local declaration (`export default router`, `module.exports = router`).
    Local(String),
    /// An object export (`module.exports = { router, api: other }`); the
    /// values are local names and the object itself is ambiguous as a router.
    Object(Vec<String>),
    /// An inline expression (arrow factory, function expression, call).
    Inline(usize),
    /// `export { x } from './module'`.
    ReExport {
        specifier: String,
        imported: ImportedName,
    },
    /// Recognized but not statically resolvable.
    Unresolved,
}

#[derive(Debug, Clone, Default)]
struct ModuleExports {
    default: Option<ExportBinding>,
    named: HashMap<String, ExportBinding>,
    /// Every local name an export can reach (fail-closed bookkeeping).
    exported_locals: HashSet<String>,
}

fn collect_import_bindings(lex: &Lexed) -> HashMap<String, ImportBinding> {
    let mut bindings = HashMap::new();
    collect_require_bindings(lex, &mut bindings);
    collect_esm_import_bindings(lex, &mut bindings);
    bindings
}

fn collect_require_bindings(lex: &Lexed, out: &mut HashMap<String, ImportBinding>) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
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
        if &masked[start..i] != "require" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let open = skip_ws(&lex.no_comments, i);
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let lit_pos = skip_ws(&lex.no_comments, open + 1);
        let Some(literal) = lex_string_at(lex, lit_pos) else {
            continue;
        };
        let Some(specifier) = literal.value.clone() else {
            continue;
        };
        if !(specifier.starts_with("./") || specifier.starts_with("../")) {
            continue;
        }
        let Some(close) = find_matching_masked(masked, open, b'(', b')') else {
            continue;
        };
        let mut after = skip_ws(masked, close + 1);
        let mut prop: Option<String> = None;
        if bytes.get(after) == Some(&b'.')
            && let Some((name, end)) = parse_ident_at(masked, skip_ws(masked, after + 1))
        {
            prop = Some(name);
            after = end;
        }
        let _ = after;
        let stmt_start = masked[..start]
            .rfind([';', '\n', '\r'])
            .map_or(0, |idx| idx + 1);
        let prefix = &masked[stmt_start..start];
        let Some(eq) = prefix.rfind('=') else {
            continue;
        };
        if prefix.as_bytes().get(eq + 1) == Some(&b'=') {
            continue;
        }
        let pattern = strip_decl_keyword(prefix[..eq].trim());
        if let Some(prop) = prop {
            if let Some(name) = simple_pattern_name(pattern) {
                out.entry(name).or_insert(ImportBinding {
                    specifier,
                    imported: ImportedName::Named(prop),
                });
            }
            i = close + 1;
            continue;
        }
        if let Some(inside) = object_pattern_inside(pattern) {
            for entry in inside.split(',') {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }
                let entry = entry.trim_start_matches("...").trim();
                let (imported, bound) = match entry.split_once(':') {
                    Some((key, value)) => (key.trim(), value.trim()),
                    None => (entry, entry),
                };
                let bound = simple_pattern_name(bound).unwrap_or_default();
                if is_simple_js_ident(imported) && !bound.is_empty() {
                    out.entry(bound).or_insert(ImportBinding {
                        specifier: specifier.clone(),
                        imported: ImportedName::Named(imported.to_owned()),
                    });
                }
            }
            i = close + 1;
            continue;
        }
        if let Some(name) = simple_pattern_name(pattern) {
            out.entry(name).or_insert(ImportBinding {
                specifier,
                imported: ImportedName::Default,
            });
        }
        i = close + 1;
    }
}

fn strip_decl_keyword(pattern: &str) -> &str {
    let pattern = pattern.trim();
    for keyword in ["const", "let", "var"] {
        if let Some(rest) = pattern.strip_prefix(keyword)
            && rest.starts_with(char::is_whitespace)
        {
            return rest.trim();
        }
    }
    pattern
}

fn simple_pattern_name(pattern: &str) -> Option<String> {
    let pattern = pattern.trim();
    let name = pattern
        .split([':', '?', '='])
        .next()
        .unwrap_or(pattern)
        .trim();
    is_simple_js_ident(name).then(|| name.to_owned())
}

fn object_pattern_inside(pattern: &str) -> Option<&str> {
    let pattern = pattern.trim();
    if !pattern.starts_with('{') {
        return None;
    }
    let close = pattern.find('}')?;
    Some(&pattern[1..close])
}

fn collect_esm_import_bindings(lex: &Lexed, out: &mut HashMap<String, ImportBinding>) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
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
        if &masked[start..i] != "import" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let clause_start = skip_ws(masked, i);
        if matches!(bytes.get(clause_start), Some(b'(' | b'.')) {
            continue; // dynamic import / import.meta
        }
        let mut p = clause_start;
        let mut from_pos = None;
        while p < bytes.len() {
            if matches!(bytes[p], b';' | b'\n') {
                break;
            }
            if is_js_ident_start(bytes[p]) {
                let word_start = p;
                p += 1;
                while p < bytes.len() && is_js_ident_byte(bytes[p]) {
                    p += 1;
                }
                if &masked[word_start..p] == "from" {
                    from_pos = Some(word_start);
                    break;
                }
                continue;
            }
            if matches!(bytes[p], b'\'' | b'"' | b'`')
                && let Some(string) = lex_string_at(lex, p)
            {
                p = string.end;
                continue;
            }
            p += 1;
        }
        let Some(from_pos) = from_pos else {
            continue;
        };
        let lit_pos = skip_ws(&lex.no_comments, from_pos + "from".len());
        let Some(literal) = lex_string_at(lex, lit_pos) else {
            continue;
        };
        let Some(specifier) = literal.value.clone() else {
            continue;
        };
        if !(specifier.starts_with("./") || specifier.starts_with("../")) {
            continue;
        }
        let clause = masked[clause_start..from_pos].trim();
        parse_esm_import_clause(clause, &specifier, out);
    }
}

fn parse_esm_import_clause(
    clause: &str,
    specifier: &str,
    out: &mut HashMap<String, ImportBinding>,
) {
    let mut rest = clause.trim();
    // `import type { Foo } from ...` / `import type Foo from ...`: the
    // declaration-level `type` modifier applies to every binding.
    if let Some(after) = rest.strip_prefix("type")
        && after.starts_with(char::is_whitespace)
    {
        rest = after.trim();
    }
    if rest.is_empty() {
        return;
    }
    if !rest.starts_with('{') && !rest.starts_with('*') {
        let (first, tail) = split_first_import_clause(rest);
        let name = first.trim();
        let name = name.strip_prefix("type ").unwrap_or(name).trim();
        if is_simple_js_ident(name) {
            out.entry(name.to_owned()).or_insert(ImportBinding {
                specifier: specifier.to_owned(),
                imported: ImportedName::Default,
            });
        }
        rest = tail.trim();
    }
    if let Some(namespace) = rest.strip_prefix('*') {
        let alias = namespace.trim().strip_prefix("as").map(str::trim);
        if let Some(alias) = alias.filter(|name| is_simple_js_ident(name)) {
            out.entry(alias.to_owned()).or_insert(ImportBinding {
                specifier: specifier.to_owned(),
                imported: ImportedName::Namespace,
            });
        }
        return;
    }
    if rest.starts_with('{') {
        let inside = rest.trim_start_matches('{').trim_end_matches('}');
        for entry in inside.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
            let mut pieces = entry.split_whitespace();
            let imported = pieces.next().unwrap_or("");
            let bound = if pieces.next() == Some("as") {
                pieces.next().unwrap_or(imported)
            } else {
                imported
            };
            if is_simple_js_ident(imported) && is_simple_js_ident(bound) {
                out.entry(bound.to_owned()).or_insert(ImportBinding {
                    specifier: specifier.to_owned(),
                    imported: ImportedName::Named(imported.to_owned()),
                });
            }
        }
    }
}

fn split_first_import_clause(clause: &str) -> (&str, &str) {
    let bytes = clause.as_bytes();
    let mut depth = 0i32;
    for (idx, byte) in bytes.iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b',' if depth == 0 => return (&clause[..idx], &clause[idx + 1..]),
            _ => {}
        }
    }
    (clause, "")
}

fn collect_export_bindings(lex: &Lexed, analysis: &DeclAnalysis) -> ModuleExports {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut exports = ModuleExports::default();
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
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        match &masked[start..i] {
            "export" => {
                let after = skip_ws(masked, i);
                if starts_with_keyword(masked, after, "default") {
                    let value = skip_ws(masked, after + "default".len());
                    let binding = classify_export_value(lex, value);
                    record_export_locals(&binding, &mut exports.exported_locals);
                    exports.default = Some(binding);
                } else if bytes.get(after) == Some(&b'{') {
                    if let Some(close) = find_matching_masked(masked, after, b'{', b'}') {
                        let reexport = export_clause_source(lex, close + 1);
                        let inside = &masked[after + 1..close];
                        for entry in inside.split(',') {
                            let entry = entry.trim();
                            if entry.is_empty() {
                                continue;
                            }
                            let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
                            let mut pieces = entry.split_whitespace();
                            let local = pieces.next().unwrap_or("");
                            let name = if pieces.next() == Some("as") {
                                pieces.next().unwrap_or(local)
                            } else {
                                local
                            };
                            if !is_simple_js_ident(name) || !is_simple_js_ident(local) {
                                continue;
                            }
                            let binding = match &reexport {
                                Some(specifier) => ExportBinding::ReExport {
                                    specifier: specifier.clone(),
                                    imported: ImportedName::Named(local.to_owned()),
                                },
                                None => {
                                    exports.exported_locals.insert(local.to_owned());
                                    ExportBinding::Local(local.to_owned())
                                }
                            };
                            exports.named.insert(name.to_owned(), binding);
                        }
                        i = close + 1;
                    }
                } else if bytes.get(after) == Some(&b'*') {
                    // `export * from './m'`: named imports through the star
                    // are not resolved and fail closed at the import site.
                } else if bytes.get(after) == Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'=')
                    && bytes.get(after + 1) != Some(&b'>')
                {
                    let value = skip_ws(masked, after + 1);
                    let binding = classify_export_value(lex, value);
                    record_export_locals(&binding, &mut exports.exported_locals);
                    exports.default = Some(binding);
                } else if bytes
                    .get(after)
                    .is_some_and(|byte| is_js_ident_start(*byte))
                {
                    record_keyword_export(masked, bytes, after, &mut exports);
                }
            }
            "module" => {
                let after = skip_ws(masked, i);
                if bytes.get(after) == Some(&b'.') {
                    let prop = skip_ws(masked, after + 1);
                    if starts_with_keyword(masked, prop, "exports") {
                        record_module_export(lex, prop + "exports".len(), &mut exports);
                    }
                }
            }
            "exports" => record_module_export(lex, i, &mut exports),
            _ => {}
        }
    }
    for name in &analysis.exported_names {
        exports.exported_locals.insert(name.clone());
        exports
            .named
            .entry(name.clone())
            .or_insert_with(|| ExportBinding::Local(name.clone()));
    }
    exports
}

fn export_clause_source(lex: &Lexed, from: usize) -> Option<String> {
    let masked = &lex.masked;
    let after = skip_ws(masked, from);
    if !starts_with_keyword(masked, after, "from") {
        return None;
    }
    let lit_pos = skip_ws(&lex.no_comments, after + "from".len());
    lex_string_at(lex, lit_pos).and_then(|literal| literal.value.clone())
}

fn record_keyword_export(masked: &str, bytes: &[u8], after: usize, exports: &mut ModuleExports) {
    let mut p = after;
    if starts_with_keyword(masked, p, "async") {
        p = skip_ws(masked, p + "async".len());
    }
    let Some((word, word_end)) = parse_ident_at(masked, p) else {
        return;
    };
    if !matches!(
        word.as_str(),
        "const" | "let" | "var" | "function" | "class" | "interface" | "type" | "enum"
    ) {
        return;
    }
    let mut name_pos = skip_ws(masked, word_end);
    if bytes.get(name_pos) == Some(&b'*') {
        name_pos = skip_ws(masked, name_pos + 1);
    }
    if let Some((name, _)) = parse_ident_at(masked, name_pos) {
        exports.exported_locals.insert(name.clone());
        exports
            .named
            .insert(name.clone(), ExportBinding::Local(name));
    }
}

fn record_module_export(lex: &Lexed, from: usize, exports: &mut ModuleExports) {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut pos = skip_ws(masked, from);
    let mut name: Option<String> = None;
    if bytes.get(pos) == Some(&b'.') {
        let Some((prop, end)) = parse_ident_at(masked, skip_ws(masked, pos + 1)) else {
            return;
        };
        name = Some(prop);
        pos = skip_ws(masked, end);
    } else if bytes.get(pos) == Some(&b'[') {
        let Some(close) = find_matching_masked(masked, pos, b'[', b']') else {
            return;
        };
        let lit_pos = skip_ws(&lex.no_comments, pos + 1);
        name = lex_string_at(lex, lit_pos).and_then(|literal| literal.value.clone());
        pos = skip_ws(masked, close + 1);
    }
    if bytes.get(pos) != Some(&b'=')
        || bytes.get(pos + 1) == Some(&b'=')
        || bytes.get(pos + 1) == Some(&b'>')
    {
        return;
    }
    let value = skip_ws(masked, pos + 1);
    let binding = classify_export_value(lex, value);
    record_export_locals(&binding, &mut exports.exported_locals);
    match name {
        Some(name) => {
            exports.named.insert(name, binding);
        }
        None => exports.default = Some(binding),
    }
}

fn classify_export_value(lex: &Lexed, value: usize) -> ExportBinding {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    if value >= bytes.len() {
        return ExportBinding::Unresolved;
    }
    if bytes[value] == b'{' {
        let Some(close) = find_matching_masked(masked, value, b'{', b'}') else {
            return ExportBinding::Unresolved;
        };
        let mut locals = Vec::new();
        for (start, end) in split_top_level_masked(masked, value + 1, close) {
            let (start, end) = trim_range(masked, start, end);
            if start >= end {
                continue;
            }
            let entry = trim_whitespace_slice(masked, start, end);
            let entry = entry.strip_prefix("...").unwrap_or(entry).trim();
            if entry.is_empty() {
                continue;
            }
            let target = if let Some(colon) = top_level_colon(entry) {
                entry[colon + 1..].trim()
            } else {
                entry
            };
            if is_simple_js_ident(target) {
                locals.push(target.to_owned());
            }
        }
        return ExportBinding::Object(locals);
    }
    if let Some((name, end)) = parse_ident_at(masked, value) {
        let after = skip_ws(masked, end);
        if after == bytes.len() || matches!(bytes.get(after), Some(b';' | b'\n' | b'\r' | b',')) {
            return ExportBinding::Local(name);
        }
        return ExportBinding::Inline(value);
    }
    if starts_with_keyword(masked, value, "function") || starts_with_keyword(masked, value, "async")
    {
        let mut p = value;
        if starts_with_keyword(masked, p, "async") {
            p = skip_ws(masked, p + "async".len());
        }
        p = skip_ws(masked, p + "function".len());
        if bytes.get(p) == Some(&b'*') {
            p = skip_ws(masked, p + 1);
        }
        if let Some((name, _)) = parse_ident_at(masked, p) {
            return ExportBinding::Local(name);
        }
        return ExportBinding::Inline(value);
    }
    if bytes.get(value) == Some(&b'(') {
        return ExportBinding::Inline(value);
    }
    ExportBinding::Unresolved
}

fn record_export_locals(binding: &ExportBinding, locals: &mut HashSet<String>) {
    match binding {
        ExportBinding::Local(name) => {
            locals.insert(name.clone());
        }
        ExportBinding::Object(values) => {
            locals.extend(values.iter().cloned());
        }
        ExportBinding::Inline(_) | ExportBinding::ReExport { .. } | ExportBinding::Unresolved => {}
    }
}

// ---------------------------------------------------------------------------
// Handler schema seeds
// ---------------------------------------------------------------------------

/// Outcome of the legacy `Request<...>`/`Response<...>` generic scan.
struct LegacyHandlerSeeds {
    seeds: Vec<String>,
    /// A typed `Request<...>`/`Response<...>` generic was actually seen.
    saw_typed_generic: bool,
    /// One of that generic's type arguments could not be resolved.
    unresolved: bool,
}

#[cfg(test)]
fn extract_handler_seeds(text: &str, known_schemas: &HashSet<String>) -> (Vec<String>, bool) {
    let legacy = scan_handler_seeds(text, known_schemas);
    (legacy.seeds, legacy.saw_typed_generic && !legacy.unresolved)
}

fn scan_handler_seeds(text: &str, known_schemas: &HashSet<String>) -> LegacyHandlerSeeds {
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

fn is_ts_builtin_type(word: &str) -> bool {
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
fn scan_ts_type_arg(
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

fn split_top_level_ts_ranges(text: &str, base: usize) -> Vec<(usize, usize)> {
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

fn find_matching_angle_ts(text: &str, open: usize) -> Option<usize> {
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

// ---------------------------------------------------------------------------
// Handler type inference (issue #157)
//
// The handler seed pass resolves named types through the project's own
// declarations instead of only reading `Request<...>`/`Response<...>`
// generics: parameter and local annotations, `as` assertions, and the
// declared return types of functions and class methods called from the
// handler. Resolution is static and bounded; anything it cannot follow fails
// open as `schema_seed_unknown`.
// ---------------------------------------------------------------------------

const MAX_TYPE_INFER_DEPTH: usize = 8;

/// Declared parameter/return types of one function, method, or arrow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TypeSig {
    params: Vec<(String, String)>,
    ret: Option<String>,
}

/// Methods and fields declared by one class, plus its base classes.
#[derive(Debug, Clone, Default)]
struct ClassTypes {
    bases: Vec<String>,
    /// Declared type parameters (`class Repository<Order>` -> `["Order"]`).
    type_params: Vec<String>,
    methods: HashMap<String, Vec<TypeSig>>,
    fields: HashMap<String, Vec<String>>,
}

/// Typed parameter pairs `(name, type text)`.
type TypedParams = Vec<(String, String)>;

/// `(body start, body end, params)` of a function or block-arrow scope.
type TypeScope = (usize, usize, TypedParams);

/// `(declaring file, type_name, type_refs)` of one schema property.
type SchemaFieldShape = (usize, Option<String>, Vec<String>);

/// Property shapes of every discovered schema, keyed by schema then property.
type SchemaFields = HashMap<String, HashMap<String, SchemaFieldShape>>;

/// Type declarations of one scanned file.
#[derive(Debug, Clone, Default)]
struct FileTypes {
    functions: HashMap<String, Vec<TypeSig>>,
    classes: HashMap<String, ClassTypes>,
    /// Every function or block arrow body scope.
    scopes: Vec<TypeScope>,
}

/// A value's statically inferred shape: the schema names it can carry, the
/// nominal type used to resolve member calls, and whether it was understood.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TypeBinding {
    refs: BTreeSet<String>,
    nominal: Option<String>,
    known: bool,
    /// Generic arguments of a nominal annotation, e.g.
    /// `Request<Params, ResBody, ReqBody, Query>` keeps all four parts.
    type_args: Vec<String>,
    /// File whose module scope resolves `nominal` and `type_args`. Member
    /// types carried across files keep the declaring file rather than the
    /// handler file so their imports resolve where they were written.
    origin_file: Option<usize>,
}

impl TypeBinding {
    fn known_no_schema() -> Self {
        Self {
            known: true,
            ..Self::default()
        }
    }

    fn known_nominal(name: &str) -> Self {
        Self {
            nominal: Some(name.to_owned()),
            known: true,
            ..Self::default()
        }
    }

    fn unknown() -> Self {
        Self::default()
    }

    fn merge(&mut self, other: &TypeBinding) {
        self.refs.extend(other.refs.iter().cloned());
        if self.nominal.is_none() {
            self.nominal = other.nominal.clone();
            if other.nominal.is_some() {
                self.origin_file = other.origin_file;
            }
        }
        if self.type_args.is_empty() {
            self.type_args = other.type_args.clone();
            if self.origin_file.is_none() {
                self.origin_file = other.origin_file;
            }
        }
        self.known &= other.known;
    }
}

/// One `const`/`let`/`var` declaration inside a handler body, with the block
/// scope it belongs to and its position in the handler text.
struct LocalDecl {
    name: String,
    annotation: Option<String>,
    init: String,
    pos: usize,
    scope: (usize, usize),
    /// Property key bound by an unannotated object destructuring
    /// (`const { cache } = store`), so its type can be looked up on the
    /// initializer's nominal class/schema instead of binding the whole object.
    property: Option<String>,
}

/// A local binding active only inside its enclosing block scope.
struct ScopedBinding {
    name: String,
    scope: (usize, usize),
    pos: usize,
    binding: TypeBinding,
}

/// Environment visible at `pos`: base bindings overlaid with local
/// declarations already made in an enclosing block.
fn scoped_env(
    base: &HashMap<String, TypeBinding>,
    bindings: &[ScopedBinding],
    pos: usize,
) -> HashMap<String, TypeBinding> {
    let mut env = base.clone();
    for binding in bindings {
        if binding.pos < pos && binding.scope.0 <= pos && pos < binding.scope.1 {
            env.insert(binding.name.clone(), binding.binding.clone());
        }
    }
    env
}

/// Memoized state for one class-reference traversal.
///
/// `done` caches completed subtrees keyed by `(declaring file, class, depth)`.
/// A subtree whose result depended on an active cycle ancestor (or on this
/// class being blocked by a descendant back-edge) is not cached, so a later
/// path that does not share that ancestor recomputes it correctly. Direct
/// self-edges are safe to cache, keeping dense DAGs with self-fields linear.
#[derive(Default)]
struct ClassRefTraversal {
    active: Vec<(usize, String)>,
    done: HashMap<(usize, String, usize), (BTreeSet<String>, bool)>,
}

/// Lowest active-stack position reached by a cycle edge in a subtree, and
/// whether every cycle edge at that position was a direct self-edge of the
/// class sitting there (rather than a back-edge from a descendant).
#[derive(Clone, Copy)]
struct CycleHit {
    min_pos: usize,
    min_direct_self: bool,
}

impl CycleHit {
    fn merge_opt(current: Option<CycleHit>, next: Option<CycleHit>) -> Option<CycleHit> {
        match (current, next) {
            (None, other) | (other, None) => other,
            (Some(left), Some(right)) => Some(left.merge(right)),
        }
    }

    fn merge(self, other: CycleHit) -> CycleHit {
        if other.min_pos < self.min_pos {
            other
        } else if other.min_pos > self.min_pos {
            self
        } else {
            CycleHit {
                min_pos: self.min_pos,
                min_direct_self: self.min_direct_self && other.min_direct_self,
            }
        }
    }
}

/// Project-wide type information used to seed Express handler schemas.
struct HandlerTypeIndex<'a> {
    files: &'a [ScannedFile],
    file_types: &'a [FileTypes],
    models: &'a [FileModel],
    by_path: &'a HashMap<String, usize>,
    known_schemas: &'a HashSet<String>,
    aliases: &'a TsAliases,
    /// Names the scanner can resolve to a declaration (schemas, aliases,
    /// classes, functions); anything else in a type position is unresolved.
    resolvable: &'a HashSet<String>,
    /// Every class name declared anywhere in the project.
    known_classes: &'a HashSet<String>,
    /// Property shapes of discovered interface/object schemas.
    schema_fields: &'a SchemaFields,
}

impl HandlerTypeIndex<'_> {
    /// Analyze one handler source slice and return its seed set with whether
    /// the analysis was complete.
    fn infer_handler(&self, file: usize, start: usize, end: usize) -> (BTreeSet<String>, bool) {
        let text = &self.files[file].lex.no_comments;
        let end = end.min(text.len());
        if start >= end {
            return (BTreeSet::new(), false);
        }
        let handler = &text[start..end];
        let masked_handler = &self.files[file].lex.masked[start..end];
        // Only a function or arrow expression itself can be analyzed. A
        // handler that merely names one (`controller.list`,
        // `asyncHandler(controller.list)`) or wraps a body inside call
        // arguments (`decorate(controller, () => 1)`) does not show the real
        // handler body: fail open instead of claiming an empty known result
        // (issue #157).
        let Some((handler, masked_handler)) = handler_function_view(handler, masked_handler) else {
            return (BTreeSet::new(), false);
        };
        let params = parse_leading_params(handler).unwrap_or_default();
        // A typed `Request<...>`/`Response<...>` generic keeps the handler
        // known (the legacy pass seeds its type arguments), including handlers
        // whose only write is a redirect/sendFile/write with no JSON body.
        let has_typed_generic = params.iter().any(|(_, ty)| {
            matches!(
                nominal_type_name(ty).as_deref(),
                Some("Request" | "Response")
            ) && !nominal_type_args(ty).is_empty()
        });
        let mut base_env: HashMap<String, TypeBinding> = HashMap::new();
        let mut unknown = false;
        for (name, ty) in params {
            let binding = self.binding_from_type(file, &ty);
            // A `Request`/`Response` annotation is structural: it says
            // nothing about the response value, so a bare name is not itself
            // a reason to give up. An unresolved argument type still is.
            if !binding.known {
                unknown = true;
            }
            base_env.insert(name, binding);
        }
        if let Some(params) = self.enclosing_scope(file, start, end) {
            for (name, ty) in params {
                let binding = self.binding_from_type(file, ty);
                if !binding.known {
                    unknown = true;
                }
                base_env.entry(name.clone()).or_insert(binding);
            }
        }
        // Keep a typed Request/Response parameter binding (it carries the
        // generic arguments for `req.body`/`req.query`/`req.params` and the
        // Response nominal); only fill in defaults for untyped/any params.
        let req_binding = base_env
            .get("req")
            .filter(|binding| binding.nominal.as_deref() == Some("Request"))
            .cloned()
            .unwrap_or_else(|| TypeBinding::known_nominal("Request"));
        base_env.insert("req".to_owned(), req_binding);
        let res_binding = base_env
            .get("res")
            .filter(|binding| binding.nominal.as_deref() == Some("Response"))
            .cloned()
            .unwrap_or_else(|| TypeBinding::known_nominal("Response"));
        base_env.insert("res".to_owned(), res_binding);
        base_env.insert("next".to_owned(), TypeBinding::known_no_schema());

        let mut sink = BTreeSet::new();
        let mut bindings: Vec<ScopedBinding> = Vec::new();
        for decl in local_decls(handler, masked_handler) {
            let env = scoped_env(&base_env, &bindings, decl.pos);
            let binding = if let Some(annotation) = &decl.annotation {
                let binding = self.binding_from_type(file, annotation);
                if !binding.known {
                    unknown = true;
                }
                sink.extend(binding.refs.iter().cloned());
                binding
            } else if let Some(key) = decl.property.as_deref() {
                // Type the bound property from the initializer's nominal
                // class/schema; do not seed every field of the whole object.
                let mut init_sink = BTreeSet::new();
                let inferred = self.infer_expr(file, &decl.init, &env, &mut init_sink, 0);
                let binding = self.destructured_member_binding(file, &inferred, key, &mut sink);
                if !binding.known {
                    unknown = true;
                }
                sink.extend(binding.refs.iter().cloned());
                binding
            } else {
                let binding = self.infer_expr(file, &decl.init, &env, &mut sink, 0);
                sink.extend(binding.refs.iter().cloned());
                binding
            };
            bindings.push(ScopedBinding {
                name: decl.name,
                scope: decl.scope,
                pos: decl.pos,
                binding,
            });
        }
        let mut saw_response_write = false;
        for (receiver, arg, type_args, call_pos, method) in response_calls(handler) {
            let env = scoped_env(&base_env, &bindings, call_pos);
            // Only a call on the response object is a response write: a
            // `.send(...)` on some other receiver (a mailer, a queue) must not
            // seed the route (issue #157).
            let mut receiver_sink = BTreeSet::new();
            let receiver_binding = self.infer_expr(file, receiver, &env, &mut receiver_sink, 0);
            if !is_response_receiver(&receiver_binding, receiver) {
                continue;
            }
            // `redirect`/`sendFile`/`write` are recognized writes for a typed
            // Request/Response handler (preserving the legacy-known generic
            // contract); an untyped handler with only those still fails open.
            let is_aux_write = matches!(method, "redirect" | "sendFile" | "write");
            if is_aux_write && !has_typed_generic {
                continue;
            }
            saw_response_write = true;
            if let Some(type_args) = type_args {
                let binding = self.binding_from_type(file, type_args);
                sink.extend(binding.refs.iter().cloned());
                if !binding.known {
                    unknown = true;
                }
            }
            if !arg.is_empty() {
                let binding = self.infer_expr(file, arg, &env, &mut sink, 0);
                sink.extend(binding.refs.iter().cloned());
                // A redirect target / sendFile path / write chunk is not a
                // schema-bearing JSON body: a typed handler stays known.
                if !binding.known && !is_aux_write {
                    unknown = true;
                }
            }
        }
        // An inline body with no recognized response write (delegating to a
        // helper, `res.write`, `res.render`, ...) does not show what the route
        // returns: fail open instead of claiming an empty known result.
        if !saw_response_write {
            unknown = true;
        }
        (sink, !unknown)
    }

    fn enclosing_scope(
        &self,
        file: usize,
        start: usize,
        end: usize,
    ) -> Option<&Vec<(String, String)>> {
        self.file_types[file]
            .scopes
            .iter()
            .filter(|(scope_start, scope_end, _)| *scope_start <= start && end <= *scope_end)
            .min_by_key(|(scope_start, scope_end, _)| scope_end - scope_start)
            .map(|(_, _, params)| params)
    }

    /// Parse a type annotation into a binding, collecting schema names.
    fn binding_from_type(&self, file: usize, ty: &str) -> TypeBinding {
        let mut refs = BTreeSet::new();
        let known = self.collect_type_refs_following_classes(file, ty, &mut refs);
        let nominal = nominal_type_name(ty);
        let type_args = nominal_type_args(ty);
        TypeBinding {
            refs,
            nominal,
            known,
            type_args,
            origin_file: Some(file),
        }
    }

    /// Follow one user class name into the schema refs its declared fields and
    /// constructor parameters carry. A class in scope shadows a same-named
    /// schema or alias; known schema/alias names are a no-op returning true;
    /// false means the name could not be resolved or the class could not be
    /// followed completely (unresolved type or bound).
    fn follow_class_refs(&self, file: usize, name: &str, refs: &mut BTreeSet<String>) -> bool {
        if self.resolve_class(file, name).is_none() {
            return self.known_schemas.contains(name) || self.aliases.contains_key(name);
        }
        let mut traversal = ClassRefTraversal::default();
        let (child_refs, known, _) = self.collect_class_refs(file, name, &mut traversal, 0);
        refs.extend(child_refs);
        known
    }

    /// Collect schema refs from a type annotation and follow any user classes
    /// it names (its nominal type, generic arguments, and base applications)
    /// into the schemas those classes carry, instead of claiming a known empty
    /// result (issue #157).
    fn collect_type_refs_following_classes(
        &self,
        file: usize,
        ty: &str,
        out: &mut BTreeSet<String>,
    ) -> bool {
        let mut traversal = ClassRefTraversal::default();
        self.collect_type_refs_following_classes_inner(file, ty, out, &mut traversal, 0)
            .0
    }

    /// Returns `(known, cycle)`: `cycle` reports the lowest active-stack
    /// position reached by a cycle edge in this subtree, used to decide
    /// whether a class result may be memoized.
    fn collect_type_refs_following_classes_inner(
        &self,
        file: usize,
        ty: &str,
        out: &mut BTreeSet<String>,
        traversal: &mut ClassRefTraversal,
        depth: usize,
    ) -> (bool, Option<CycleHit>) {
        let mut known = self.collect_type_refs(file, ty, out);
        let mut cycle: Option<CycleHit> = None;
        for ident in type_identifier_names(ty) {
            if is_ts_builtin_type(&ident) {
                continue;
            }
            if self.resolve_class(file, &ident).is_some() {
                // A class in scope shadows a same-named schema or alias.
                let (child_refs, child_known, child_cycle) =
                    self.collect_class_refs(file, &ident, traversal, depth + 1);
                out.extend(child_refs);
                known &= child_known;
                cycle = CycleHit::merge_opt(cycle, child_cycle);
            } else if self.known_schemas.contains(&ident) || self.aliases.contains_key(&ident) {
                continue;
            } else if self.known_classes.contains(&ident) {
                // A class declared elsewhere but not imported in this file is
                // not followable here: fail open instead of claiming known.
                known = false;
            }
        }
        (known, cycle)
    }

    /// Collect schema refs reachable through a user class's declared fields
    /// (constructor parameter properties are recorded as fields) and bases.
    /// Returns `(refs, known, cycle)`; `known` is false when a referenced
    /// type could not be resolved or the recursion bound was reached, and
    /// `cycle` reports cycle edges back to the active stack so results that
    /// depend on an external ancestor are not memoized.
    fn collect_class_refs(
        &self,
        file: usize,
        class: &str,
        traversal: &mut ClassRefTraversal,
        depth: usize,
    ) -> (BTreeSet<String>, bool, Option<CycleHit>) {
        let Some((class_file, class_types)) = self.resolve_class(file, class) else {
            return (BTreeSet::new(), false, None);
        };
        let key = (class_file, class.to_owned());
        if let Some(pos) = traversal.active.iter().position(|active| active == &key) {
            let direct_self = traversal.active.last() == Some(&key);
            return (
                BTreeSet::new(),
                true,
                Some(CycleHit {
                    min_pos: pos,
                    min_direct_self: direct_self,
                }),
            );
        }
        if depth > MAX_TYPE_INFER_DEPTH {
            return (BTreeSet::new(), false, None);
        }
        let memo_key = (class_file, class.to_owned(), depth);
        if let Some((refs, known)) = traversal.done.get(&memo_key) {
            return (refs.clone(), *known, None);
        }
        let entry_depth = traversal.active.len();
        traversal.active.push(key);
        let mut out = BTreeSet::new();
        let mut known = true;
        let mut cycle: Option<CycleHit> = None;
        let type_params = class_types.type_params.clone();
        let field_types: Vec<String> = class_types.fields.values().flatten().cloned().collect();
        let bases = class_types.bases.clone();
        for ty in field_types {
            let mentions_param = type_params
                .iter()
                .any(|param| mentions_ident(&ty, std::slice::from_ref(param)));
            let mut field_refs = BTreeSet::new();
            let field_known = self.collect_type_refs(class_file, &ty, &mut field_refs);
            out.extend(field_refs);
            if !mentions_param && !field_known {
                known = false;
            }
            for ident in type_identifier_names(&ty) {
                if type_params.iter().any(|param| param == &ident) || is_ts_builtin_type(&ident) {
                    continue;
                }
                if self.resolve_class(class_file, &ident).is_some() {
                    // A class in scope shadows a same-named schema or alias.
                    let (child_refs, child_known, child_cycle) =
                        self.collect_class_refs(class_file, &ident, traversal, depth + 1);
                    out.extend(child_refs);
                    known &= child_known;
                    cycle = CycleHit::merge_opt(cycle, child_cycle);
                } else if self.known_schemas.contains(&ident) || self.aliases.contains_key(&ident) {
                    continue;
                } else if self.known_classes.contains(&ident) {
                    known = false;
                }
            }
        }
        for base in bases {
            let (base_known, base_cycle) = self.collect_type_refs_following_classes_inner(
                class_file, &base, &mut out, traversal, depth,
            );
            known &= base_known;
            cycle = CycleHit::merge_opt(cycle, base_cycle);
        }
        traversal.active.pop();
        // A result is context-independent unless a cycle edge targets an
        // external ancestor (or a descendant returns to this class, meaning
        // this class is in a nontrivial SCC). A direct self-edge does not make
        // the result depend on the caller, so self-recursive classes memoize.
        let memoize = match cycle {
            None => true,
            Some(hit) => {
                hit.min_pos > entry_depth || (hit.min_pos == entry_depth && hit.min_direct_self)
            }
        };
        if memoize {
            traversal.done.insert(memo_key, (out.clone(), known));
        }
        (out, known, cycle)
    }

    /// Resolve a member access (`req.body`, `store.cache`, `order.totals`)
    /// against a binding's nominal type. `None` means the member's type could
    /// not be followed and the caller should fail open.
    fn member_binding(
        &self,
        file: usize,
        base: &TypeBinding,
        field: &str,
        sink: &mut BTreeSet<String>,
    ) -> Option<TypeBinding> {
        let nominal = base.nominal.as_deref()?;
        let context_file = base.origin_file.unwrap_or(file);
        if let Some(ty) = request_member_type(base, field) {
            let binding = self.binding_from_type(context_file, ty);
            sink.extend(binding.refs.iter().cloned());
            return Some(binding);
        }
        if let Some((class_file, ty)) = self.field_type(context_file, nominal, field) {
            let binding = self.binding_from_type(class_file, &ty);
            sink.extend(binding.refs.iter().cloned());
            return Some(binding);
        }
        // A resolved class fully shadows a same-named schema: member access on
        // the class must not fall through to the unrelated schema's fields.
        if self.resolve_class(context_file, nominal).is_none()
            && let Some(fields) = self.schema_fields.get(nominal)
            && let Some((schema_file, type_name, type_refs)) = fields.get(field)
        {
            let mut refs = BTreeSet::new();
            let mut names: Vec<&str> = Vec::new();
            if let Some(name) = type_name.as_deref() {
                names.push(name);
            }
            for reference in type_refs {
                if !names.contains(&reference.as_str()) {
                    names.push(reference.as_str());
                }
            }
            // The member's type may name user classes (directly, as generic
            // arguments, or inside arrays): follow every name from the
            // schema's declaring file so the member does not claim a known
            // empty result, and fail open on any unresolved name (issue #157).
            let mut known = true;
            for name in names {
                // A class in scope shadows a same-named schema or alias: do not
                // seed the shadowed schema/alias name before following the
                // class.
                if self.resolve_class(*schema_file, name).is_none() {
                    self.expand_alias_ref(name, &mut refs, &mut HashSet::new());
                }
                if !self.follow_class_refs(*schema_file, name, &mut refs) {
                    known = false;
                }
            }
            sink.extend(refs.iter().cloned());
            return Some(TypeBinding {
                refs,
                nominal: type_name.clone(),
                known,
                origin_file: Some(*schema_file),
                ..TypeBinding::default()
            });
        }
        None
    }

    /// Type a destructured property from the initializer's nominal class,
    /// schema, or typed Request. When property typing is unavailable on a
    /// nominal value, fail open rather than binding the whole object.
    fn destructured_member_binding(
        &self,
        file: usize,
        base: &TypeBinding,
        key: &str,
        sink: &mut BTreeSet<String>,
    ) -> TypeBinding {
        if let Some(binding) = self.member_binding(file, base, key, sink) {
            return binding;
        }
        if base.nominal.is_some() {
            return TypeBinding::unknown();
        }
        base.clone()
    }

    /// Collect schema names referenced by a type annotation; returns false
    /// when an unresolvable name appears. A class in scope shadows a
    /// same-named schema or alias, so its name is not seeded here.
    fn collect_type_refs(&self, file: usize, ty: &str, out: &mut BTreeSet<String>) -> bool {
        let mut names = BTreeSet::new();
        let unresolved = scan_ts_type_arg(ty, self.resolvable, &mut names, true);
        for name in names {
            if self.resolve_class(file, &name).is_some() {
                continue;
            }
            self.expand_alias_ref(&name, out, &mut HashSet::new());
        }
        !unresolved
    }

    fn expand_alias_ref(
        &self,
        name: &str,
        out: &mut BTreeSet<String>,
        visiting: &mut HashSet<String>,
    ) {
        if self.known_schemas.contains(name) {
            out.insert(name.to_owned());
        }
        if !visiting.insert(name.to_owned()) {
            return;
        }
        if let Some(alias) = self.aliases.get(name) {
            for reference in &alias.type_refs {
                self.expand_alias_ref(reference, out, visiting);
            }
        }
        visiting.remove(name);
    }

    fn resolve_module_import(&self, file: usize, name: &str) -> Option<(usize, ImportedName)> {
        let binding = self.models[file].imports.get(name)?;
        let target = resolve_module_path(self.by_path, &self.files[file].rel, &binding.specifier)?;
        Some((target, binding.imported.clone()))
    }

    fn resolve_function(&self, file: usize, name: &str) -> Option<(usize, TypeSig)> {
        if let Some(sig) = self.file_types[file]
            .functions
            .get(name)
            .and_then(|sigs| sigs.first())
        {
            return Some((file, sig.clone()));
        }
        let (target, imported) = self.resolve_module_import(file, name)?;
        let imported_name = match imported {
            ImportedName::Named(imported) => imported,
            ImportedName::Default => name.to_owned(),
            ImportedName::Namespace => return None,
        };
        self.file_types[target]
            .functions
            .get(&imported_name)
            .and_then(|sigs| sigs.first())
            .map(|sig| (target, sig.clone()))
    }

    fn resolve_class(&self, file: usize, name: &str) -> Option<(usize, &ClassTypes)> {
        self.resolve_class_inner(file, name, 0)
    }

    fn resolve_class_inner(
        &self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> Option<(usize, &ClassTypes)> {
        if depth > MAX_TYPE_INFER_DEPTH {
            return None;
        }
        resolve_class_decl(
            self.file_types,
            self.files,
            self.models,
            self.by_path,
            file,
            name,
        )
    }

    /// Declared signature of `method`, with the type parameters of the class
    /// that declared it (a return type mentioning one of them cannot be
    /// resolved without substituting the receiver's type arguments).
    fn method_sig(
        &self,
        file: usize,
        class: &str,
        method: &str,
        depth: usize,
    ) -> Option<(usize, TypeSig, Vec<String>)> {
        if depth > MAX_TYPE_INFER_DEPTH {
            return None;
        }
        let (class_file, class_types) = self.resolve_class(file, class)?;
        if let Some(sig) = class_types
            .methods
            .get(method)
            .and_then(|sigs| sigs.first())
        {
            return Some((class_file, sig.clone(), class_types.type_params.clone()));
        }
        for base in &class_types.bases {
            let Some(base_name) = base_type_name(base) else {
                continue;
            };
            if let Some(found) = self.method_sig(class_file, &base_name, method, depth + 1) {
                return Some(found);
            }
        }
        None
    }

    fn field_type(&self, file: usize, class: &str, field: &str) -> Option<(usize, String)> {
        self.field_type_inner(file, class, field, 0)
    }

    fn field_type_inner(
        &self,
        file: usize,
        class: &str,
        field: &str,
        depth: usize,
    ) -> Option<(usize, String)> {
        if depth > MAX_TYPE_INFER_DEPTH {
            return None;
        }
        let (class_file, class_types) = self.resolve_class(file, class)?;
        if let Some(types) = class_types.fields.get(field) {
            return types.first().cloned().map(|ty| (class_file, ty));
        }
        for base in &class_types.bases {
            let Some(base_name) = base_type_name(base) else {
                continue;
            };
            if let Some(ty) = self.field_type_inner(class_file, &base_name, field, depth + 1) {
                return Some(ty);
            }
        }
        None
    }

    fn infer_expr(
        &self,
        file: usize,
        text: &str,
        env: &HashMap<String, TypeBinding>,
        sink: &mut BTreeSet<String>,
        depth: usize,
    ) -> TypeBinding {
        if depth > MAX_TYPE_INFER_DEPTH {
            return TypeBinding::unknown();
        }
        let text = strip_outer_parens_ts(text);
        if let Some((inner, asserted)) = split_top_level_as(text) {
            let mut binding = self.infer_expr(file, inner, env, sink, depth + 1);
            if asserted == "const" {
                return binding;
            }
            if matches!(asserted, "any" | "unknown") {
                // Asserting `any`/`unknown` erases the type: fail open.
                return TypeBinding::unknown();
            }
            // The assertion supplies the value's type: follow classes it names
            // (not just collect their bare names) and let its known-ness be
            // authoritative, so an unresolved asserted type fails open even
            // when the inner value was known (issue #157).
            let asserted_binding = self.binding_from_type(file, asserted);
            sink.extend(asserted_binding.refs.iter().cloned());
            binding.refs.extend(asserted_binding.refs);
            if asserted_binding.nominal.is_some() {
                binding.nominal = asserted_binding.nominal;
                binding.type_args = asserted_binding.type_args;
            }
            binding.known = asserted_binding.known;
            return binding;
        }
        if text.is_empty() {
            return TypeBinding::unknown();
        }
        if starts_with_keyword(text, 0, "await") {
            return self.infer_expr(file, &text["await".len()..], env, sink, depth + 1);
        }
        if let Some(inner) = text.strip_suffix('!') {
            return self.infer_expr(file, inner, env, sink, depth + 1);
        }
        let bytes = text.as_bytes();
        if matches!(bytes[0], b'\'' | b'"' | b'`') && skip_local_quoted(text, 0) == Some(text.len())
        {
            return TypeBinding::known_no_schema();
        }
        if matches!(text, "true" | "false" | "null" | "undefined")
            || bytes[0].is_ascii_digit()
            || (bytes[0] == b'-' && bytes.get(1).is_some_and(|b| b.is_ascii_digit()))
        {
            return TypeBinding::known_no_schema();
        }
        if bytes[0] == b'{' && find_matching_masked(text, 0, b'{', b'}') == Some(text.len() - 1) {
            let mut binding = TypeBinding {
                known: true,
                ..TypeBinding::default()
            };
            for entry in split_top_level_ts(&text[1..text.len() - 1], b',') {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }
                let value = if let Some(rest) = entry.strip_prefix("...") {
                    rest.trim()
                } else if let Some(colon) = top_level_colon(entry) {
                    entry[colon + 1..].trim()
                } else {
                    entry
                };
                let inferred = self.infer_expr(file, value, env, sink, depth + 1);
                binding.merge(&inferred);
            }
            return binding;
        }
        if bytes[0] == b'[' && find_matching_masked(text, 0, b'[', b']') == Some(text.len() - 1) {
            let mut binding = TypeBinding {
                known: true,
                ..TypeBinding::default()
            };
            for entry in split_top_level_ts(&text[1..text.len() - 1], b',') {
                let inferred = self.infer_expr(file, entry, env, sink, depth + 1);
                binding.merge(&inferred);
            }
            return binding;
        }
        if starts_with_keyword(text, 0, "new") {
            let rest_start = skip_ws(text, "new".len());
            let rest = &text[rest_start..];
            let name_end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(rest.len());
            let name = &rest[..name_end];
            let mut after_name = rest_start + name_end;
            let maybe_angle = skip_ws(text, after_name);
            let mut constructor_type_args = None;
            if bytes.get(maybe_angle) == Some(&b'<')
                && let Some(angle_close) = find_matching_angle_ts(text, maybe_angle)
            {
                constructor_type_args = Some(&text[maybe_angle + 1..angle_close]);
                after_name = angle_close + 1;
            }
            let open = skip_ws(text, after_name);
            if bytes.get(open) == Some(&b'(')
                && let Some(close) = find_matching_masked(text, open, b'(', b')')
                && skip_ws(text, close + 1) == text.len()
            {
                // An unresolved constructor must not claim a known result; a
                // class constructor keeps the schemas carried by its type
                // arguments and constructor arguments (issue #157).
                let mut binding = self.binding_from_type(file, name);
                if let Some(type_args) = constructor_type_args {
                    let mut arg_refs = BTreeSet::new();
                    let args_known =
                        self.collect_type_refs_following_classes(file, type_args, &mut arg_refs);
                    binding.refs.extend(arg_refs);
                    binding.known &= args_known;
                }
                let args_text = &text[open + 1..close];
                if !args_text.trim().is_empty() {
                    for arg in split_top_level_ts(args_text, b',') {
                        if arg.trim().is_empty() {
                            continue;
                        }
                        let arg_binding = self.infer_expr(file, arg, env, sink, depth + 1);
                        binding.refs.extend(arg_binding.refs.iter().cloned());
                        binding.known &= arg_binding.known;
                    }
                }
                sink.extend(binding.refs.iter().cloned());
                return binding;
            }
            // `new X().method()`: the constructor call is the receiver of a
            // trailing member access, not the whole expression.
        }
        if let Some((callee, args)) = top_level_call(text) {
            let arg_texts = if args.trim().is_empty() {
                Vec::new()
            } else {
                split_top_level_ts(args, b',')
            };
            let mut arg_bindings = Vec::new();
            for arg in &arg_texts {
                arg_bindings.push(self.infer_expr(file, arg, env, sink, depth + 1));
            }
            if let Some(dot) = callee.rfind('.') {
                // `res?.json(...)` / `res!.json(...)`: the chain operator is
                // not part of the receiver expression.
                let receiver = callee[..dot].trim().trim_end_matches(['?', '!']);
                let method = callee[dot + 1..].trim();
                let receiver_binding = self.infer_expr(file, receiver, env, sink, depth + 1);
                if let Some(class) = receiver_binding.nominal.as_deref() {
                    let context_file = receiver_binding.origin_file.unwrap_or(file);
                    if let Some((decl_file, sig, type_params)) =
                        self.method_sig(context_file, class, method, 0)
                    {
                        // A generic class resolves its method return without
                        // substituting the receiver's type arguments
                        // (`Repository<Item>.find(): Order`): the declared
                        // parameter name says nothing about the result.
                        if sig
                            .ret
                            .as_deref()
                            .is_some_and(|ret| mentions_ident(ret, &type_params))
                        {
                            return TypeBinding::unknown();
                        }
                        return self.binding_from_sig(decl_file, &sig, &arg_bindings, sink);
                    }
                    if matches!(class, "Request" | "Response") {
                        let mut binding = TypeBinding::known_nominal("Response");
                        for arg in &arg_bindings {
                            binding.refs.extend(arg.refs.iter().cloned());
                        }
                        return binding;
                    }
                }
                // The result type of a call is the method's return type, not
                // the receiver's: an unresolved method on an otherwise known
                // receiver is still unresolved (issue #157).
                return TypeBinding::unknown();
            }
            let name = callee.trim();
            if let Some((target, sig)) = self.resolve_function(file, name) {
                return self.binding_from_sig(target, &sig, &arg_bindings, sink);
            }
            if matches!(
                name,
                "Number" | "String" | "Boolean" | "parseInt" | "parseFloat" | "require"
            ) {
                let mut binding = TypeBinding::known_no_schema();
                for arg in arg_bindings {
                    binding.refs.extend(arg.refs);
                }
                return binding;
            }
            let mut binding = TypeBinding::unknown();
            for arg in arg_bindings {
                binding.refs.extend(arg.refs);
            }
            return binding;
        }
        if is_simple_js_ident(text) {
            if let Some(binding) = env.get(text) {
                return binding.clone();
            }
            if matches!(text, "req" | "res" | "next") {
                return TypeBinding::known_nominal(text);
            }
            return TypeBinding::unknown();
        }
        if let Some(dot) = top_level_member_dot(text) {
            let base = text[..dot].trim().trim_end_matches(['?', '!']);
            let field = text[dot + 1..].trim();
            let base_binding = self.infer_expr(file, base, env, sink, depth + 1);
            if let Some(binding) = self.member_binding(file, &base_binding, field, sink) {
                return binding;
            }
            return TypeBinding::unknown();
        }
        TypeBinding::unknown()
    }

    fn binding_from_sig(
        &self,
        file: usize,
        sig: &TypeSig,
        arg_bindings: &[TypeBinding],
        sink: &mut BTreeSet<String>,
    ) -> TypeBinding {
        let mut binding = match &sig.ret {
            Some(ret) => self.binding_from_type(file, ret),
            // A function with no declared return type cannot be followed:
            // fail open instead of claiming it returns nothing (issue #157).
            None => TypeBinding::unknown(),
        };
        for ((_, param_type), arg_binding) in sig.params.iter().zip(arg_bindings.iter()) {
            binding.refs.extend(arg_binding.refs.iter().cloned());
            if !param_type.is_empty() && !matches!(param_type.as_str(), "any" | "unknown") {
                let param_binding = self.binding_from_type(file, param_type);
                binding.refs.extend(param_binding.refs);
            }
        }
        sink.extend(binding.refs.iter().cloned());
        binding
    }
}

/// Leading parameter list of a handler expression (`(req, res) => ...`,
/// `async (req: Request) => ...`, `function h(req, res)`); `Some` (possibly
/// with zero parameters) means the text really was a function or arrow header.
fn parse_leading_params(handler: &str) -> Option<Vec<(String, String)>> {
    let bytes = handler.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let close = find_matching_masked(handler, i, b'(', b')')?;
            let after = skip_ws(handler, close + 1);
            if bytes.get(after) == Some(&b':')
                || bytes.get(after) == Some(&b'=')
                || bytes.get(after) == Some(&b'{')
                || handler[after..].starts_with("=>")
            {
                return Some(parse_type_params(handler, i, close));
            }
            return None;
        }
        if !is_js_ident_byte(bytes[i]) && !bytes[i].is_ascii_whitespace() {
            return None;
        }
        i += 1;
    }
    None
}

/// Parse `(name: Type, ...)` into typed parameter pairs. Parameters without an
/// annotation keep an empty type string.
fn parse_type_params(text: &str, open: usize, close: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in split_top_level_ts(&text[open + 1..close], b',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some(colon) = top_level_colon(part) else {
            let name = part.trim_start_matches("...").trim();
            if is_simple_js_ident(name.trim_end_matches('?')) {
                out.push((name.trim_end_matches('?').to_owned(), String::new()));
            }
            continue;
        };
        let mut name = part[..colon].trim();
        for modifier in [
            "public",
            "private",
            "protected",
            "readonly",
            "override",
            "static",
        ] {
            if let Some(rest) = name.strip_prefix(modifier)
                && rest.starts_with(char::is_whitespace)
            {
                name = rest.trim();
            }
        }
        let name = name.trim_start_matches("...").trim().trim_end_matches('?');
        let ty = part[colon + 1..].trim();
        if is_simple_js_ident(name) {
            out.push((name.to_owned(), ty.to_owned()));
        }
    }
    out
}

/// End of a type expression starting at `start`: stops at a top-level body
/// brace, arrow, semicolon, comma, initializer `=`, or non-continued newline.
fn scan_type_text_end(masked: &str, text: &str, start: usize) -> usize {
    scan_type_text_end_in(masked, text, start, true)
}

/// [`scan_type_text_end`] with control over a top-level `=>`: a return
/// annotation ends there (an expression body follows), while a declaration
/// annotation keeps it (a function type) and ends at the initializer `=`.
fn scan_type_text_end_in(masked: &str, text: &str, start: usize, stop_at_arrow: bool) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b'{' if depth == 0 => {
                // A type may itself start with an object literal
                // (`): { items: Product[] } {`): only the leading balanced
                // group is part of the type, a later brace starts the body.
                if i == start
                    && let Some(close) = find_matching_masked(masked, i, b'{', b'}')
                {
                    i = close + 1;
                    continue;
                }
                break;
            }
            b'}' if depth == 0 => break,
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' if depth > 0 => depth -= 1,
            b'=' if depth == 0 => {
                let next = bytes.get(i + 1);
                if next == Some(&b'>') {
                    if stop_at_arrow {
                        break;
                    }
                } else if next != Some(&b'=') {
                    // A plain `=` starts an initializer, not a type.
                    break;
                }
            }
            b';' | b',' if depth == 0 => break,
            b'\n' | b'\r' if depth == 0 => {
                let before = trim_whitespace_slice(text, start, i);
                let mut next = i;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                let continues = before.ends_with('|')
                    || before.ends_with('&')
                    || before.ends_with(',')
                    || before.ends_with('<')
                    || before.ends_with('(')
                    || before.ends_with('[')
                    || matches!(bytes.get(next), Some(b'|' | b'&'));
                if !continues {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    trim_range(text, start, i).1
}

/// Return annotation after a parameter list: `: Type`, or nothing.
fn parse_return_annotation(text: &str, masked: &str, from: usize) -> (Option<String>, usize) {
    let p = skip_ws(masked, from);
    if masked.as_bytes().get(p) != Some(&b':') {
        return (None, from);
    }
    let start = skip_ws(masked, p + 1);
    let end = scan_type_text_end(masked, text, start);
    (Some(text[start..end].trim().to_owned()), end)
}

/// Parse a `class Name ... { ... }` declaration starting after the `class`
/// keyword; fills `types` and returns the body brace range.
fn scan_class_decl(lex: &Lexed, types: &mut FileTypes, from: usize) -> Option<(usize, usize)> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut p = skip_ws(masked, from);
    let (name, name_end) = parse_ident_at(masked, p)?;
    p = skip_ws(masked, name_end);
    let mut type_params = Vec::new();
    if bytes.get(p) == Some(&b'<')
        && let Some(close) = find_matching_ts_angle_masked(masked, p)
    {
        for part in split_top_level_ts(&masked[p + 1..close], b',') {
            let part = part.trim();
            let param_end = part
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(part.len());
            let param = part[..param_end].trim();
            if is_simple_js_ident(param) {
                type_params.push(param.to_owned());
            }
        }
        p = skip_ws(masked, close + 1);
    }
    let mut bases = Vec::new();
    let heritage_len = if starts_with_keyword(masked, p, "extends") {
        Some("extends".len())
    } else if starts_with_keyword(masked, p, "implements") {
        Some("implements".len())
    } else {
        None
    };
    if let Some(kw_len) = heritage_len {
        let ext_start = skip_ws(masked, p + kw_len);
        let mut depth = 0i32;
        let mut i = ext_start;
        while i < bytes.len() {
            match bytes[i] {
                b'<' | b'(' | b'[' => depth += 1,
                b'>' | b')' | b']' => depth -= 1,
                b'{' if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        for part in split_top_level_ts(&masked[ext_start..i], b',') {
            let part = part.trim();
            if !part.is_empty() {
                // Keep the full base application (`Base<Store>`) so class
                // reference following can see its type arguments; consumers
                // that need a bare class name apply `base_type_name`.
                bases.push(part.to_owned());
            }
        }
        p = i;
    }
    if bytes.get(p) != Some(&b'{') {
        return None;
    }
    let close = find_matching_masked(masked, p, b'{', b'}')?;
    let class = types.classes.entry(name).or_default();
    class.bases = bases;
    class.type_params = type_params;
    scan_class_body(lex, class, p + 1, close);
    Some((p, close))
}

fn scan_class_body(lex: &Lexed, class: &mut ClassTypes, start: usize, end: usize) {
    let text = &lex.no_comments;
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut i = start;
    while i < end {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let word_start = i;
        i += 1;
        while i < end && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        let word = &masked[word_start..i];
        if matches!(
            word,
            "public"
                | "private"
                | "protected"
                | "readonly"
                | "static"
                | "async"
                | "abstract"
                | "override"
                | "declare"
                | "accessor"
        ) {
            continue;
        }
        let mut after = skip_ws(masked, i);
        if bytes.get(after) == Some(&b'<')
            && let Some(close) = find_matching_ts_angle_masked(masked, after)
        {
            after = skip_ws(masked, close + 1);
        }
        if bytes.get(after) == Some(&b'(') {
            let Some(close) = find_matching_masked(masked, after, b'(', b')') else {
                i = after + 1;
                continue;
            };
            let params = parse_type_params(text, after, close);
            let (ret, next) = parse_return_annotation(text, masked, close + 1);
            if word == "constructor" {
                for (name, ty) in params {
                    if !ty.is_empty() {
                        class.fields.entry(name).or_default().push(ty);
                    }
                }
            } else {
                class
                    .methods
                    .entry(word.to_owned())
                    .or_default()
                    .push(TypeSig { params, ret });
            }
            i = next;
            if let Some(body_open) = find_body_open(masked, next)
                && let Some(body_close) = find_matching_masked(masked, body_open, b'{', b'}')
            {
                i = body_close + 1;
            }
            continue;
        }
        if bytes.get(after) == Some(&b':') {
            let type_start = skip_ws(masked, after + 1);
            // A field annotation may be a function type (`(x: A) => B`), so
            // only the initializer `=` ends it.
            let type_end = scan_type_text_end_in(masked, text, type_start, false);
            if type_end > type_start {
                class
                    .fields
                    .entry(word.to_owned())
                    .or_default()
                    .push(text[type_start..type_end].trim().to_owned());
            }
            i = type_end;
            continue;
        }
        if bytes.get(after) == Some(&b'=') {
            // Field initializer: skip to the statement end at depth zero.
            i = return_expr_range(masked, after + 1, end).2;
            continue;
        }
        i = after;
    }
}

/// Index type declarations of one file: functions, classes, and block scopes.
fn scan_file_types(lex: &Lexed) -> FileTypes {
    let mut types = FileTypes::default();
    let text = &lex.no_comments;
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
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
        let word = &masked[start..i];
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        match word {
            "class" => {
                if let Some((_, close)) = scan_class_decl(lex, &mut types, i) {
                    i = close + 1;
                }
            }
            "function" => {
                let mut p = skip_ws(masked, i);
                if bytes.get(p) == Some(&b'*') {
                    p = skip_ws(masked, p + 1);
                }
                let Some((name, name_end)) = parse_ident_at(masked, p) else {
                    continue;
                };
                p = skip_ws(masked, name_end);
                if bytes.get(p) == Some(&b'<')
                    && let Some(close) = find_matching_ts_angle_masked(masked, p)
                {
                    p = skip_ws(masked, close + 1);
                }
                if bytes.get(p) != Some(&b'(') {
                    continue;
                }
                let Some(close) = find_matching_masked(masked, p, b'(', b')') else {
                    continue;
                };
                let params = parse_type_params(text, p, close);
                let (ret, next) = parse_return_annotation(text, masked, close + 1);
                types.functions.entry(name).or_default().push(TypeSig {
                    params: params.clone(),
                    ret,
                });
                if let Some(body_open) = find_body_open(masked, next)
                    && let Some(body_close) = find_matching_masked(masked, body_open, b'{', b'}')
                {
                    types.scopes.push((body_open, body_close + 1, params));
                    i = body_close + 1;
                    continue;
                }
                i = next;
            }
            "const" | "let" | "var" => {
                let Some((name, name_end)) = parse_ident_at(masked, skip_ws(masked, i)) else {
                    continue;
                };
                let mut p = skip_ws(masked, name_end);
                if bytes.get(p) == Some(&b':') {
                    let type_start = skip_ws(masked, p + 1);
                    let type_end = scan_type_text_end_in(masked, text, type_start, false);
                    p = skip_ws(masked, type_end);
                }
                if bytes.get(p) != Some(&b'=') {
                    i = p;
                    continue;
                }
                let init = skip_ws(masked, p + 1);
                let mut is_function = false;
                let mut params = Vec::new();
                let mut ret = None;
                let mut body = None;
                let mut q = init;
                if starts_with_keyword(masked, q, "async") {
                    q = skip_ws(masked, q + "async".len());
                }
                if bytes.get(q) == Some(&b'(')
                    && let Some(close) = find_matching_masked(masked, q, b'(', b')')
                {
                    let after = skip_ws(masked, close + 1);
                    let (parsed_ret, next) = parse_return_annotation(text, masked, after);
                    let arrow_pos = skip_ws(masked, next);
                    if masked[arrow_pos..].starts_with("=>") || bytes.get(arrow_pos) == Some(&b'{')
                    {
                        is_function = true;
                        params = parse_type_params(text, q, close);
                        ret = parsed_ret;
                        let arrow = skip_ws(masked, next).max(next);
                        let body_start = if masked[arrow..].starts_with("=>") {
                            skip_ws(masked, arrow + 2)
                        } else {
                            arrow
                        };
                        if bytes.get(body_start) == Some(&b'{')
                            && let Some(body_close) =
                                find_matching_masked(masked, body_start, b'{', b'}')
                        {
                            body = Some((body_start, body_close + 1));
                        }
                    }
                } else if starts_with_keyword(masked, q, "function") {
                    let mut r = skip_ws(masked, q + "function".len());
                    if let Some((_, end)) = parse_ident_at(masked, r) {
                        r = skip_ws(masked, end);
                    }
                    if bytes.get(r) == Some(&b'(')
                        && let Some(close) = find_matching_masked(masked, r, b'(', b')')
                    {
                        let (parsed_ret, _) = parse_return_annotation(text, masked, close + 1);
                        is_function = true;
                        params = parse_type_params(text, r, close);
                        ret = parsed_ret;
                        if let Some(body_open) = find_body_open(masked, close + 1)
                            && let Some(body_close) =
                                find_matching_masked(masked, body_open, b'{', b'}')
                        {
                            body = Some((body_open, body_close + 1));
                        }
                    }
                }
                if is_function {
                    types.functions.entry(name).or_default().push(TypeSig {
                        params: params.clone(),
                        ret,
                    });
                    if let Some((body_start, body_end)) = body {
                        types.scopes.push((body_start, body_end, params));
                        i = body_end;
                    }
                }
            }
            _ => {}
        }
    }
    types
}

/// Top-level `callee(args)` at the end of an expression.
fn top_level_call(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut candidate: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' => {
                if depth == 0 {
                    candidate = Some(i);
                }
                depth += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    if i == bytes.len() - 1 {
                        let open = candidate?;
                        return Some((text[..open].trim(), &text[open + 1..i]));
                    }
                    candidate = None;
                }
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Dot of the last top-level member access (`a.b.c` -> dot before `c`).
fn top_level_member_dot(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut last = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'.' if depth == 0 => last = Some(i),
            _ => {}
        }
        i += 1;
    }
    last
}

/// Byte index of the `as` keyword of a top-level `expr as Type`.
fn top_level_as_index(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0
            && i > 0
            && (bytes[i - 1].is_ascii_whitespace() || matches!(bytes[i - 1], b')' | b']' | b'}'))
            && starts_with_keyword(text, i, "as")
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Split `expr as Type` at the top level into `(expr, Type)`. Chained
/// assertions (`x as unknown as Order`) split at the last `as`, so the final
/// asserted type is the one that names the value.
fn split_top_level_as(text: &str) -> Option<(&str, &str)> {
    let mut last = None;
    let mut offset = 0usize;
    let mut rest = text;
    while let Some(i) = top_level_as_index(rest) {
        last = Some(offset + i);
        offset += i + 2;
        rest = &text[offset..];
    }
    let i = last?;
    let asserted = text[i + 2..].trim();
    if asserted.is_empty() {
        return None;
    }
    Some((text[..i].trim(), asserted))
}

/// Whether the handler expression itself is a function or arrow (possibly
/// wrapped in balanced parentheses or a trailing `as` assertion). Returns the
/// unwrapped handler and masked handler slices. Tokens inside call arguments
/// do not count: `decorate(controller, () => 1)` is not function-shaped.
fn handler_function_view<'a, 'b>(handler: &'a str, masked: &'b str) -> Option<(&'a str, &'b str)> {
    let mut handler = strip_outer_parens_ts(handler);
    let mut masked = strip_outer_parens_ts(masked);
    loop {
        if parse_leading_params(handler).is_some()
            || starts_with_keyword(masked, 0, "function")
            || is_async_function_prefix(masked)
            || has_top_level_arrow(masked)
        {
            return Some((handler, masked));
        }
        let as_idx = top_level_as_index(masked)?;
        handler = strip_outer_parens_ts(&handler[..as_idx]);
        masked = strip_outer_parens_ts(&masked[..as_idx]);
    }
}

fn is_async_function_prefix(masked: &str) -> bool {
    if !starts_with_keyword(masked, 0, "async") {
        return false;
    }
    let after = skip_ws(masked, "async".len());
    starts_with_keyword(masked, after, "function")
}

/// Whether a `=>` appears at top level (not inside call arguments, blocks, or
/// parentheses).
fn has_top_level_arrow(masked: &str) -> bool {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 && bytes.get(i + 1) == Some(&b'>') => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Range of one local declarator initializer starting at `from`: stops at a
/// top-level comma, semicolon, or non-continued newline. Returns
/// `(start, end, next, comma_terminated)`.
fn local_init_range(masked: &str, from: usize, end: usize) -> (usize, usize, usize, bool) {
    let bytes = masked.as_bytes();
    let mut i = skip_ws(masked, from);
    let start = i;
    let mut depth = 0i32;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b',' if depth == 0 => {
                return (start, i, skip_ws(masked, i + 1), true);
            }
            b';' if depth == 0 => {
                return (start, i, skip_ws(masked, i + 1), false);
            }
            b'\n' | b'\r' if depth == 0 => {
                let next = skip_ws(masked, i + 1);
                let continues = bytes.get(next).is_some_and(|byte| {
                    matches!(
                        *byte,
                        b'.' | b'?'
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'/'
                            | b'|'
                            | b'&'
                            | b','
                            | b')'
                            | b']'
                            | b'}'
                    )
                });
                if !continues {
                    return (start, i, i, false);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (start, i, i, false)
}

/// Type of property `key` in an object-literal type annotation
/// (`{ cache: Order }` -> `Order`).
fn extract_object_type_property(ty: &str, key: &str) -> Option<String> {
    let trimmed = ty.trim();
    let bytes = trimmed.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let close = find_matching_masked(trimmed, 0, b'{', b'}')?;
    if close != trimmed.len() - 1 {
        return None;
    }
    let inner = &trimmed[1..close];
    let ib = inner.as_bytes();
    let mut members = Vec::new();
    let mut depth = 0i32;
    let mut angle = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < ib.len() {
        if let Some(after) = skip_local_quoted(inner, i) {
            i = after;
            continue;
        }
        match ib[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => angle += 1,
            b'>' if i > 0 && ib[i - 1] == b'=' => {}
            b'>' if angle > 0 => angle -= 1,
            b';' | b',' if depth == 0 && angle == 0 => {
                members.push(&inner[start..i]);
                start = i + 1;
            }
            b'\n' | b'\r' if depth == 0 && angle == 0 => {
                members.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    members.push(&inner[start..]);
    for member in members {
        let mut member = member.trim();
        if member.is_empty() {
            continue;
        }
        if starts_with_keyword(member, 0, "readonly") {
            member = member["readonly".len()..].trim_start();
        }
        let member_bytes = member.as_bytes();
        let (member_key, rest) = match member_bytes.first().copied() {
            Some(quote @ (b'\'' | b'"')) => {
                let close = closing_local_quote(member, 1, quote)?;
                (member[1..close].to_owned(), &member[close + 1..])
            }
            Some(byte) if is_js_ident_start(byte) => {
                let (name, end) = parse_ident_at(member, 0)?;
                (name, &member[end..])
            }
            _ => continue,
        };
        let mut rest = rest.trim_start();
        if let Some(after_optional) = rest.strip_prefix('?') {
            rest = after_optional.trim_start();
        }
        if let Some(type_text) = rest.strip_prefix(':')
            && member_key.as_str() == key
        {
            return Some(type_text.trim().to_owned());
        }
    }
    None
}

/// Parse one `const`/`let`/`var` declarator (possibly a destructuring pattern)
/// and its initializer; returns the declarations, next position, and whether
/// a top-level comma continues the declaration list.
fn parse_local_declarator(
    text: &str,
    masked: &str,
    start: usize,
    pos: usize,
    scope: (usize, usize),
) -> Option<(Vec<LocalDecl>, usize, bool)> {
    let bytes = text.as_bytes();
    let pattern_start = skip_ws(text, start);
    if pattern_start >= bytes.len() {
        return None;
    }
    if matches!(bytes.get(pattern_start), Some(b'{' | b'[')) {
        let open = bytes[pattern_start];
        let close_byte = if open == b'{' { b'}' } else { b']' };
        let close = find_matching_masked(text, pattern_start, open, close_byte)?;
        let mut q = skip_ws(text, close + 1);
        let mut annotation = None;
        if bytes.get(q) == Some(&b':') {
            let type_start = skip_ws(text, q + 1);
            let type_end = scan_type_text_end_in(masked, text, type_start, false);
            annotation = Some(text[type_start..type_end].trim().to_owned());
            q = skip_ws(text, type_end);
        }
        if bytes.get(q) != Some(&b'=') {
            return Some((Vec::new(), q, false));
        }
        let (init_start, init_end, next, comma) = local_init_range(masked, q + 1, text.len());
        let init = text[init_start..init_end].trim().to_owned();
        let mut decls = Vec::new();
        for raw_entry in split_top_level_ts(&text[pattern_start + 1..close], b',') {
            let raw = raw_entry.trim();
            if raw.is_empty() {
                continue;
            }
            let rest = raw.starts_with("...");
            let entry = raw.trim_start_matches("...").trim();
            if entry.is_empty() {
                continue;
            }
            let (key, bound_part) = match top_level_colon(entry) {
                Some(colon) => (entry[..colon].trim(), entry[colon + 1..].trim()),
                None => (entry, entry),
            };
            let bound = bound_part
                .split_once('=')
                .map_or(bound_part, |(name, _)| name)
                .trim();
            if !is_simple_js_ident(bound) {
                continue;
            }
            let property = if annotation.is_none() && open == b'{' && !rest {
                Some(key.to_owned())
            } else {
                None
            };
            let decl_annotation = annotation.as_ref().map(|annotation| {
                if open == b'{' && !rest {
                    extract_object_type_property(annotation, key)
                        .unwrap_or_else(|| annotation.clone())
                } else {
                    annotation.clone()
                }
            });
            decls.push(LocalDecl {
                name: bound.to_owned(),
                annotation: decl_annotation,
                init: init.clone(),
                pos,
                scope,
                property,
            });
        }
        return Some((decls, next, comma));
    }
    let (name, name_end) = parse_ident_at(text, pattern_start)?;
    let mut p = skip_ws(text, name_end);
    let mut annotation = None;
    if bytes.get(p) == Some(&b':') {
        let type_start = skip_ws(text, p + 1);
        let type_end = scan_type_text_end_in(masked, text, type_start, false);
        annotation = Some(text[type_start..type_end].trim().to_owned());
        p = skip_ws(text, type_end);
    }
    if bytes.get(p) != Some(&b'=') {
        return Some((Vec::new(), p, false));
    }
    let (init_start, init_end, next, comma) = local_init_range(masked, p + 1, text.len());
    let decl = LocalDecl {
        name,
        annotation,
        init: text[init_start..init_end].trim().to_owned(),
        pos,
        scope,
        property: None,
    };
    Some((vec![decl], next, comma))
}

/// Local `const`/`let`/`var` declarations with an optional annotation.
/// `masked` is the same slice with strings/templates/regexes blanked, used to
/// find annotation ends without stopping at a `=` inside a literal.
fn local_decls(text: &str, masked: &str) -> Vec<LocalDecl> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut block_stack: Vec<usize> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'{' => {
                block_stack.push(i);
                i += 1;
                continue;
            }
            b'}' => {
                block_stack.pop();
                i += 1;
                continue;
            }
            _ => {}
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
        if !matches!(&text[start..i], "const" | "let" | "var") {
            continue;
        }
        let scope = if let Some(&open) = block_stack.last() {
            let end = find_matching_masked(masked, open, b'{', b'}')
                .map(|close| close + 1)
                .unwrap_or(text.len());
            (open, end)
        } else {
            (0, text.len())
        };
        let mut p = skip_ws(text, i);
        loop {
            let Some((decls, next, comma)) = parse_local_declarator(text, masked, p, start, scope)
            else {
                i = p.max(start + 1);
                break;
            };
            out.extend(decls);
            if comma {
                p = next;
                continue;
            }
            i = next;
            break;
        }
    }
    out
}

/// `(receiver, argument, explicit type arguments, call position, method)` of
/// response-write calls anywhere in a handler.
type ResponseCall<'a> = (&'a str, &'a str, Option<&'a str>, usize, &'a str);

/// Member access at `i`: `.json` or `['json']`, returning
/// `(method, end of access, start of access)`.
fn response_member_at(text: &str, i: usize) -> Option<(&str, usize, usize)> {
    let bytes = text.as_bytes();
    match bytes.get(i)? {
        b'.' => {
            let mut p = i + 1;
            while p < bytes.len() && is_js_ident_byte(bytes[p]) {
                p += 1;
            }
            (p > i + 1).then(|| (&text[i + 1..p], p, i))
        }
        b'[' => {
            let q = skip_ws(text, i + 1);
            let quote = *bytes.get(q)?;
            if quote != b'\'' && quote != b'"' {
                return None;
            }
            let close_quote = closing_local_quote(text, q + 1, quote)?;
            let after = skip_ws(text, close_quote + 1);
            if bytes.get(after) != Some(&b']') {
                return None;
            }
            Some((&text[q + 1..close_quote], after + 1, i))
        }
        _ => None,
    }
}

fn response_calls(text: &str) -> Vec<ResponseCall<'_>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        if let Some((method, method_end, access_pos)) = response_member_at(text, i) {
            if matches!(
                method,
                "json" | "send" | "end" | "sendStatus" | "redirect" | "sendFile" | "write"
            ) {
                let mut open = skip_ws(text, method_end);
                // Optional call: `res.json?.(value)` / `res.json?.<T>(value)`.
                if text[open..].starts_with("?.") {
                    open = skip_ws(text, open + 2);
                }
                let mut type_args = None;
                // `res.json<T>(value)` / `res.json <T>(value)`: record and
                // skip an explicit type argument list.
                if bytes.get(open) == Some(&b'<')
                    && let Some(close) = find_matching_angle_ts(text, open)
                {
                    type_args = Some(&text[open + 1..close]);
                    open = skip_ws(text, close + 1);
                }
                if bytes.get(open) == Some(&b'(')
                    && let Some(close) = find_matching_masked(text, open, b'(', b')')
                {
                    let arg = text[open + 1..close].trim();
                    // `res!.json` / `res?.json`: the chain operator is not
                    // part of the receiver.
                    let dot = if access_pos > 0 && matches!(bytes[access_pos - 1], b'?' | b'!') {
                        access_pos - 1
                    } else {
                        access_pos
                    };
                    let start = call_receiver_start(text, dot);
                    out.push((text[start..dot].trim(), arg, type_args, dot, method));
                    i = close + 1;
                    continue;
                }
            }
            i = method_end.max(i + 1);
            continue;
        }
        i += 1;
    }
    out
}

/// Start of the receiver expression that ends at the member dot `dot`.
fn call_receiver_start(text: &str, dot: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = dot;
    while i > 0 {
        match bytes[i - 1] {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b';' | b',' | b'=' | b'!' | b'?' | b':' | b'&' | b'|' | b'+' | b'-' | b'*' | b'/'
            | b'%' | b'<' | b'>'
                if depth == 0 =>
            {
                // A chain operator next to the dot (`res?.json`,
                // `res!.json`) is part of the receiver expression.
                if !(matches!(bytes[i - 1], b'?' | b'!') && bytes.get(i) == Some(&b'.')) {
                    break;
                }
            }
            b'\n' | b'\r' if depth == 0 => break,
            b' ' | b'\t' if depth == 0 => {
                // Whitespace only continues a member chain next to a dot
                // (`res . json`); otherwise it ends the receiver.
                let left_is_dot = bytes[..i]
                    .iter()
                    .rposition(|b| !b.is_ascii_whitespace())
                    .is_some_and(|pos| bytes[pos] == b'.');
                let right_is_dot = bytes.get(i) == Some(&b'.');
                if !left_is_dot && !right_is_dot {
                    break;
                }
            }
            _ => {}
        }
        i -= 1;
    }
    while i < dot && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Whether a call receiver is the Express response: either its inferred type
/// is the `Response` nominal, or it is a bare conventional response name.
/// Compound receivers (`client.res`, `response.body`) are not the response.
fn is_response_receiver(binding: &TypeBinding, receiver: &str) -> bool {
    if binding.nominal.as_deref() == Some("Response") {
        return true;
    }
    // A known non-response type wins over the conventional name: a
    // block-shadowed `const res = new Mailer()` is not the Express response.
    if binding.nominal.is_some() {
        return false;
    }
    let receiver = receiver.trim();
    is_simple_js_ident(receiver) && matches!(receiver, "res" | "reply" | "response")
}

/// Whether `ty` mentions one of `names` as a whole identifier.
fn mentions_ident(ty: &str, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let bytes = ty.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(ty, i) {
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
        if names.iter().any(|name| name == &ty[start..i]) {
            return true;
        }
    }
    false
}

/// Generic arguments of a nominal annotation (`Request<A, B, C, D>` ->
/// `["A", "B", "C", "D"]`); empty when the annotation is not generic.
fn nominal_type_args(ty: &str) -> Vec<String> {
    let trimmed = ty.trim();
    for part in split_top_level_ts(trimmed, b'|') {
        let part = part.trim();
        if matches!(part, "null" | "undefined" | "void") {
            continue;
        }
        if let Some((base, args)) = find_ts_generic(part)
            && is_simple_js_ident(base)
            && !is_non_nominal_builtin(base)
        {
            return split_top_level_ts(args, b',')
                .into_iter()
                .map(|arg| arg.trim().to_owned())
                .collect();
        }
    }
    Vec::new()
}

/// The generic argument type of a `Request<Params, ResBody, ReqBody, Query>`
/// member (`params`, `body`, `query`).
fn request_member_type<'a>(base: &'a TypeBinding, field: &str) -> Option<&'a str> {
    if base.nominal.as_deref() != Some("Request") {
        return None;
    }
    let index = match field {
        "params" => 0,
        "body" => 2,
        "query" => 3,
        _ => return None,
    };
    base.type_args
        .get(index)
        .map(String::as_str)
        .filter(|ty| !ty.trim().is_empty())
}

/// Identifiers appearing in a type annotation (used to follow class fields
/// that name another user class, including through arrays/unions).
fn type_identifier_names(ty: &str) -> Vec<String> {
    let bytes = ty.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(ty, i) {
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
        out.push(ty[start..i].to_owned());
    }
    out
}

/// First simple type name of an annotation (`Order | undefined` -> `Order`,
/// `Repository<Order>` -> `Repository`).
fn nominal_type_name(ty: &str) -> Option<String> {
    let trimmed = ty.trim();
    for part in split_top_level_ts(trimmed, b'|') {
        let part = part.trim();
        if matches!(part, "null" | "undefined" | "void") {
            continue;
        }
        if is_simple_js_ident(part) {
            if is_non_nominal_builtin(part) {
                continue;
            }
            return Some(part.to_owned());
        }
        // A generic application names its base type; the arguments are
        // resolved separately as schema references.
        if let Some(open) = part.find('<') {
            let base = part[..open].trim();
            if is_simple_js_ident(base)
                && find_matching_ts_angle_masked(part, open) == Some(part.len() - 1)
            {
                if is_non_nominal_builtin(base) {
                    continue;
                }
                return Some(base.to_owned());
            }
        }
    }
    None
}

/// TypeScript builtin names that are not nominal types (`any`, `unknown`,
/// primitives, utility types, ...). `Request`/`Response` stay nominal because
/// the handler pass recognizes them as the Express response receiver.
fn is_non_nominal_builtin(name: &str) -> bool {
    is_ts_builtin_type(name) && !matches!(name, "Request" | "Response")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathArg {
    Static { value: String, pos: usize },
    Dynamic { pos: usize },
    RegexUnsupported { pos: usize },
    Missing { pos: usize },
}

impl PathArg {
    fn pos(&self) -> usize {
        match self {
            Self::Static { pos, .. }
            | Self::Dynamic { pos }
            | Self::RegexUnsupported { pos }
            | Self::Missing { pos } => *pos,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteMethod {
    One(Method),
    All,
}

#[derive(Debug, Clone)]
struct RawRoute {
    receiver: String,
    method: RouteMethod,
    path: PathArg,
    call_start: usize,
    method_dot: usize,
    call_close: usize,
    handler: Option<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Prefix {
    Static(String),
    Dynamic,
    Invalid,
    Unsupported,
}

/// One `use(...)` mount edge before cross-file resolution.
#[derive(Debug, Clone)]
struct MountAttempt {
    parent: String,
    prefix: Prefix,
    target: MountTarget,
}

/// The value expression passed to `use(prefix, target)`.
#[derive(Debug, Clone)]
enum MountTarget {
    /// A bare identifier (`router`, `productRouter`, `imported`).
    Ident(String),
    /// A call whose callee is a bare identifier (`productRouter(deps)`).
    Call { callee: String },
    /// `require('./routes')` or `require('./routes').api` / `['api']`.
    Require {
        specifier: String,
        prop: Option<String>,
    },
    /// A member expression with a bare-identifier base (`ns.router`).
    Member { base: String, prop: String },
    /// Anything else; `router_ish` records whether the expression looks like a
    /// router by name or embeds a relative module literal.
    Unknown { router_ish: bool },
}

struct CallScan {
    routes: Vec<RawRoute>,
    mounts: Vec<MountAttempt>,
    /// Synthetic receivers created for router chains whose receiver is the
    /// result of an inline `express.Router()` / `Router()` / `express()` call
    /// (`const r = express.Router().get(...)`, `return express.Router().get(...)`).
    synthetic_routers: BTreeSet<String>,
}

fn lex_literal_at(lex: &Lexed, pos: usize) -> Option<&JsString> {
    lex.strings.iter().find(|literal| literal.start == pos)
}

fn lex_literal_any_at(lex: &Lexed, pos: usize) -> Option<&JsString> {
    lex_literal_at(lex, pos)
}

fn regex_at(lex: &Lexed, pos: usize) -> Option<(usize, usize)> {
    lex.regexes.iter().copied().find(|(start, _)| *start == pos)
}

fn parse_path_arg(lex: &Lexed, masked: &str, start: usize, end: usize) -> PathArg {
    let (s, e) = trim_range(&lex.no_comments, start, end);
    if s >= e {
        return PathArg::Missing { pos: s };
    }
    if let Some(literal) = lex_literal_any_at(lex, s) {
        if literal.end <= e && lex.no_comments[literal.end..e].trim().is_empty() {
            if let Some(value) = &literal.value {
                return PathArg::Static {
                    value: value.clone(),
                    pos: s,
                };
            }
            return PathArg::Dynamic { pos: s };
        }
        return PathArg::Dynamic { pos: s };
    }
    let _ = masked;
    if let Some((_, re_end)) = regex_at(lex, s)
        && re_end <= e
        && lex.no_comments[re_end..e].trim().is_empty()
    {
        return PathArg::RegexUnsupported { pos: s };
    }
    PathArg::Dynamic { pos: s }
}

fn prefix_from_path_arg(arg: &PathArg) -> Prefix {
    match arg {
        PathArg::Static { value, .. } => {
            if is_valid_route_path(value) {
                Prefix::Static(value.clone())
            } else {
                Prefix::Invalid
            }
        }
        PathArg::Dynamic { .. } => Prefix::Dynamic,
        PathArg::RegexUnsupported { .. } => Prefix::Unsupported,
        PathArg::Missing { .. } => Prefix::Invalid,
    }
}

fn receiver_ident(masked: &str, dot_pos: usize) -> Option<String> {
    let bytes = masked.as_bytes();
    let mut j = dot_pos;
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 || !is_js_ident_byte(bytes[j - 1]) {
        return None;
    }
    let end = j;
    while j > 0 && is_js_ident_byte(bytes[j - 1]) {
        j -= 1;
    }
    Some(masked[j..end].to_owned())
}

fn relative_module_literal_in_range(lex: &Lexed, start: usize, end: usize) -> bool {
    lex.strings.iter().any(|literal| {
        literal.start >= start
            && literal.start < end
            && literal
                .value
                .as_deref()
                .is_some_and(|value| value.starts_with("./") || value.starts_with("../"))
    })
}

fn route_method_from_ident(ident: &str) -> Option<RouteMethod> {
    match ident {
        "get" => Some(RouteMethod::One(Method::Get)),
        "post" => Some(RouteMethod::One(Method::Post)),
        "put" => Some(RouteMethod::One(Method::Put)),
        "patch" => Some(RouteMethod::One(Method::Patch)),
        "delete" => Some(RouteMethod::One(Method::Delete)),
        "head" => Some(RouteMethod::One(Method::Head)),
        "options" => Some(RouteMethod::One(Method::Options)),
        "all" => Some(RouteMethod::All),
        _ => None,
    }
}

fn last_nonempty_arg(masked: &str, args: &[(usize, usize)]) -> Option<(usize, usize)> {
    args.iter().rev().find_map(|&(s, e)| {
        let (s, e) = trim_range(masked, s, e);
        (s < e).then_some((s, e))
    })
}

fn scan_calls(file: &ScannedFile, analysis: &DeclAnalysis) -> CallScan {
    let masked = &file.lex.masked;
    let bytes = masked.as_bytes();
    let mut scan = CallScan {
        routes: Vec::new(),
        mounts: Vec::new(),
        synthetic_routers: BTreeSet::new(),
    };
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' {
            i += 1;
            continue;
        }
        let dot = i;
        let ident_start = skip_ws(masked, dot + 1);
        if ident_start >= bytes.len() || !is_js_ident_start(bytes[ident_start]) {
            i += 1;
            continue;
        }
        let mut ident_end = ident_start + 1;
        while ident_end < bytes.len() && is_js_ident_byte(bytes[ident_end]) {
            ident_end += 1;
        }
        let ident = &masked[ident_start..ident_end];
        let is_use = ident == "use";
        let route_method = route_method_from_ident(ident);
        let is_route = ident == "route";
        if !is_use && route_method.is_none() && !is_route {
            i = ident_end;
            continue;
        }
        let open = skip_ws(masked, ident_end);
        if bytes.get(open) != Some(&b'(') {
            i = ident_end;
            continue;
        }
        let Some(close) = find_matching_masked(masked, open, b'(', b')') else {
            i = ident_end;
            continue;
        };
        let receiver = receiver_ident(masked, dot);
        if is_use {
            if let Some(receiver) = receiver {
                parse_use_call(file, analysis, &receiver, open, close, &mut scan);
            }
            i = close + 1;
            continue;
        }
        // `express.Router().get(...)`: the dot follows a call, so there is no
        // bare receiver identifier; take the inline router chain instead.
        let inline_creation = if receiver.is_none() {
            call_callee_before(masked, dot).filter(|(_, last, base)| {
                analysis.router_ctors.contains(last)
                    || analysis.express_names.contains(last)
                    || base
                        .as_deref()
                        .is_some_and(|base| analysis.express_names.contains(base))
            })
        } else {
            None
        };
        let receiver = match receiver {
            Some(receiver)
                if matches!(
                    analysis.decls.get(&receiver),
                    Some(DeclKind::App | DeclKind::Router)
                ) =>
            {
                receiver
            }
            Some(receiver)
                if analysis.router_ctors.contains(&receiver)
                    || analysis.express_names.contains(&receiver) =>
            {
                // `express.Router().get(...)` / `Router().get(...)`: attribute
                // the chained calls to the variable the chain is assigned to,
                // to the enclosing factory return, or to a synthetic inline
                // router.
                let Some(synthetic) = inline_chain_receiver(masked, dot, &receiver) else {
                    i = close + 1;
                    continue;
                };
                scan.synthetic_routers.insert(synthetic.clone());
                synthetic
            }
            None if inline_creation.is_some() => {
                let (chain_start, _, _) = inline_creation.expect("filtered");
                let synthetic = synthetic_chain_name(masked, chain_start);
                scan.synthetic_routers.insert(synthetic.clone());
                synthetic
            }
            _ => {
                i = close + 1;
                continue;
            }
        };
        if is_route {
            let args = split_top_level_masked(masked, open + 1, close);
            let path = match args.first().copied() {
                Some((s, e)) => parse_path_arg(&file.lex, masked, s, e),
                None => PathArg::Missing { pos: close },
            };
            let mut chain_end = close + 1;
            let mut k = skip_ws(masked, close + 1);
            while bytes.get(k) == Some(&b'.') {
                let m_start = skip_ws(masked, k + 1);
                let Some((m_name, m_end)) = parse_ident_at(masked, m_start) else {
                    break;
                };
                let Some(method) = route_method_from_ident(&m_name) else {
                    break;
                };
                let m_open = skip_ws(masked, m_end);
                if bytes.get(m_open) != Some(&b'(') {
                    break;
                }
                let Some(m_close) = find_matching_masked(masked, m_open, b'(', b')') else {
                    break;
                };
                let method_args = split_top_level_masked(masked, m_open + 1, m_close);
                let handler = last_nonempty_arg(masked, &method_args);
                scan.routes.push(RawRoute {
                    receiver: receiver.clone(),
                    method,
                    path: path.clone(),
                    call_start: dot,
                    method_dot: k,
                    call_close: m_close,
                    handler,
                });
                chain_end = m_close + 1;
                k = skip_ws(masked, m_close + 1);
            }
            i = chain_end.max(close + 1);
            continue;
        }
        if let Some(method) = route_method {
            let args = split_top_level_masked(masked, open + 1, close);
            let path = match args.first().copied() {
                Some((s, e)) => parse_path_arg(&file.lex, masked, s, e),
                None => PathArg::Missing { pos: close },
            };
            let handler = if args.len() > 1 {
                last_nonempty_arg(masked, &args[1..])
            } else {
                None
            };
            scan.routes.push(RawRoute {
                receiver,
                method,
                path,
                call_start: dot,
                method_dot: dot,
                call_close: close,
                handler,
            });
        }
        i = close + 1;
    }
    scan
}

/// Name a chained call on an inline router creation.
///
/// For `const r = express.Router().get(...)` this returns `r`; for
/// `return express.Router().get(...)` it returns `@return:<chain start>`; and
/// for a standalone `express.Router().get(...)` it returns
/// `@inline:<chain start>`. The synthetic names are registered on the scan so
/// the resolver can treat them as router nodes.
fn inline_chain_receiver(masked: &str, dot: usize, receiver: &str) -> Option<String> {
    let bytes = masked.as_bytes();
    let mut ident_end = dot;
    while ident_end > 0 && bytes[ident_end - 1].is_ascii_whitespace() {
        ident_end -= 1;
    }
    let ident_start = ident_end.checked_sub(receiver.len())?;
    let mut chain_start = ident_start;
    let mut before = ident_start;
    while before > 0 && bytes[before - 1].is_ascii_whitespace() {
        before -= 1;
    }
    if before > 0 && bytes[before - 1] == b'.' {
        let mut p = before - 1;
        while p > 0 && bytes[p - 1].is_ascii_whitespace() {
            p -= 1;
        }
        let end = p;
        while p > 0 && is_js_ident_byte(bytes[p - 1]) {
            p -= 1;
        }
        if p < end {
            chain_start = p;
        }
    }
    Some(synthetic_chain_name(masked, chain_start))
}

/// Name for the router created by an inline `express.Router()` / `Router()` /
/// `express()` chain starting at `chain_start`: the assigned variable, the
/// enclosing factory return (`@return:<start>`), or `@inline:<start>`.
fn synthetic_chain_name(masked: &str, chain_start: usize) -> String {
    let bytes = masked.as_bytes();
    let mut q = chain_start;
    while q > 0 && bytes[q - 1].is_ascii_whitespace() {
        q -= 1;
    }
    if q > 0
        && bytes[q - 1] == b'='
        && (q < 2 || !matches!(bytes[q - 2], b'=' | b'!' | b'<' | b'>'))
        && let Some(name) = assignment_name_before(masked, q - 1)
    {
        return name;
    }
    let end = q;
    while q > 0 && is_js_ident_byte(bytes[q - 1]) {
        q -= 1;
    }
    if &masked[q..end] == "return" {
        format!("@return:{chain_start}")
    } else {
        format!("@inline:{chain_start}")
    }
}

/// Start of the callee chain of a call ending at `dot` (`.method(...)` on the
/// result of another call): for `express.Router().get(` it returns the start
/// of `express` and the last callee segment `Router`.
fn call_callee_before(masked: &str, dot: usize) -> Option<(usize, String, Option<String>)> {
    let bytes = masked.as_bytes();
    let mut j = dot;
    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 || bytes[j - 1] != b')' {
        return None;
    }
    let mut depth = 0i32;
    let mut k = j - 1;
    loop {
        match bytes[k] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        if k == 0 {
            return None;
        }
        k -= 1;
    }
    let mut seg_end = k;
    while seg_end > 0 && bytes[seg_end - 1].is_ascii_whitespace() {
        seg_end -= 1;
    }
    let mut p = seg_end;
    while p > 0 && is_js_ident_byte(bytes[p - 1]) {
        p -= 1;
    }
    if p == seg_end {
        return None;
    }
    let last = masked[p..seg_end].to_owned();
    let mut chain_start = p;
    let mut base = None;
    let mut q = p;
    loop {
        let mut r = q;
        while r > 0 && bytes[r - 1].is_ascii_whitespace() {
            r -= 1;
        }
        if r == 0 || bytes[r - 1] != b'.' {
            break;
        }
        let mut s = r - 1;
        while s > 0 && bytes[s - 1].is_ascii_whitespace() {
            s -= 1;
        }
        let end = s;
        while s > 0 && is_js_ident_byte(bytes[s - 1]) {
            s -= 1;
        }
        if s == end {
            break;
        }
        base = Some(masked[s..end].to_owned());
        chain_start = s;
        q = s;
    }
    Some((chain_start, last, base))
}

/// The identifier declared by the nearest `const`/`let`/`var` statement that
/// contains the assignment operator at `eq`.
fn assignment_name_before(masked: &str, eq: usize) -> Option<String> {
    let bytes = masked.as_bytes();
    let stmt_start = masked[..eq]
        .rfind([';', '\n', '\r', '{', '}'])
        .map_or(0, |idx| idx + 1);
    let mut i = stmt_start;
    while i < eq {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < eq && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        if matches!(&masked[start..i], "const" | "let" | "var") {
            let mut p = skip_ws(masked, i);
            if p < eq && is_js_ident_start(bytes[p]) {
                let name_start = p;
                p += 1;
                while p < eq && is_js_ident_byte(bytes[p]) {
                    p += 1;
                }
                return Some(masked[name_start..p].to_owned());
            }
        }
    }
    None
}

fn parse_use_call(
    file: &ScannedFile,
    analysis: &DeclAnalysis,
    receiver: &str,
    open: usize,
    close: usize,
    scan: &mut CallScan,
) {
    let masked = &file.lex.masked;
    let args = split_top_level_masked(masked, open + 1, close);
    if args.is_empty() {
        return;
    }
    let (first_s, first_e) = trim_range(&file.lex.no_comments, args[0].0, args[0].1);
    let first_expr = trim_whitespace_slice(masked, first_s, first_e);
    let first_is_literal =
        lex_literal_any_at(&file.lex, first_s).is_some() || regex_at(&file.lex, first_s).is_some();
    // `app.use(prefix, router)` with a non-router first argument is a dynamic
    // mount prefix, not a middleware target.
    let first_is_dynamic_prefix = !first_is_literal
        && args.len() > 1
        && is_simple_js_ident(first_expr)
        && !routerish_name(first_expr)
        && !matches!(
            analysis.decls.get(first_expr),
            Some(DeclKind::App | DeclKind::Router | DeclKind::Import | DeclKind::Function)
        );
    let (prefix, target_start) = if first_is_literal {
        let path_arg = parse_path_arg(&file.lex, masked, first_s, first_e);
        (prefix_from_path_arg(&path_arg), 1)
    } else if first_is_dynamic_prefix {
        (Prefix::Dynamic, 1)
    } else {
        (Prefix::Static(String::new()), 0)
    };
    let mut target: Option<MountTarget> = None;
    for &(s, e) in args.iter().skip(target_start) {
        let (s, e) = trim_range(masked, s, e);
        if s >= e {
            continue;
        }
        target = Some(classify_mount_target(file, s, e));
    }
    if let Some(target) = target {
        scan.mounts.push(MountAttempt {
            parent: receiver.to_owned(),
            prefix,
            target,
        });
    }
}

fn classify_mount_target(file: &ScannedFile, start: usize, end: usize) -> MountTarget {
    let masked = &file.lex.masked;
    let bytes = masked.as_bytes();
    let expr = trim_whitespace_slice(masked, start, end);
    if is_simple_js_ident(expr) {
        return MountTarget::Ident(expr.to_owned());
    }
    if starts_with_keyword(masked, start, "require") {
        let open = skip_ws(masked, start + "require".len());
        if bytes.get(open) == Some(&b'(')
            && let lit_pos = skip_ws(&file.lex.no_comments, open + 1)
            && let Some(literal) = lex_string_at(&file.lex, lit_pos)
            && let Some(value) = literal.value.as_deref()
            && (value.starts_with("./") || value.starts_with("../"))
            && let Some(close) = find_matching_masked(masked, open, b'(', b')')
        {
            // `require('./routes').api` / `require('./routes')['api']` mount
            // that named export; a bare require mounts the default export.
            let mut after = skip_ws(masked, close + 1);
            let mut prop: Option<String> = None;
            if bytes.get(after) == Some(&b'.') {
                match parse_ident_at(masked, skip_ws(masked, after + 1)) {
                    Some((name, end)) => {
                        prop = Some(name);
                        after = end;
                    }
                    None => return MountTarget::Unknown { router_ish: true },
                }
            } else if bytes.get(after) == Some(&b'[') {
                let bracket_end = find_matching_masked(masked, after, b'[', b']');
                let lit_pos = skip_ws(&file.lex.no_comments, after + 1);
                match bracket_end
                    .zip(lex_string_at(&file.lex, lit_pos))
                    .and_then(|(_, literal)| literal.value.clone())
                {
                    Some(name) => {
                        prop = Some(name);
                        after = bracket_end.unwrap_or(after);
                    }
                    None => return MountTarget::Unknown { router_ish: true },
                }
            }
            // A trailing `(...)` calls the export (factory); resolution of the
            // named/default export handles that.
            let _ = after;
            return MountTarget::Require {
                specifier: value.to_owned(),
                prop,
            };
        }
        return MountTarget::Unknown { router_ish: false };
    }
    if let Some((callee, callee_end)) = parse_ident_at(masked, start) {
        let after = skip_ws(masked, callee_end);
        if bytes.get(after) == Some(&b'(') {
            return MountTarget::Call { callee };
        }
        if bytes.get(after) == Some(&b'.')
            && let Some((prop, prop_end)) = parse_ident_at(masked, skip_ws(masked, after + 1))
            && skip_ws(masked, prop_end) == end
        {
            return MountTarget::Member { base: callee, prop };
        }
    }
    let lower = expr.to_ascii_lowercase();
    let router_ish = relative_module_literal_in_range(&file.lex, start, end)
        || lower.contains("router")
        || lower.contains("routes");
    MountTarget::Unknown { router_ish }
}

fn combine_prefix(parent: &Prefix, edge: &Prefix) -> Option<Prefix> {
    if matches!(parent, Prefix::Dynamic) || matches!(edge, Prefix::Dynamic) {
        return Some(Prefix::Dynamic);
    }
    if matches!(parent, Prefix::Invalid) || matches!(edge, Prefix::Invalid) {
        return Some(Prefix::Invalid);
    }
    if matches!(parent, Prefix::Unsupported) || matches!(edge, Prefix::Unsupported) {
        return Some(Prefix::Unsupported);
    }
    let (Prefix::Static(a), Prefix::Static(b)) = (parent, edge) else {
        return None;
    };
    let joined = if b.is_empty() {
        a.clone()
    } else if a.is_empty() {
        b.clone()
    } else {
        join_route_paths(a, b)
    };
    if joined.len() > 256 {
        return None;
    }
    Some(Prefix::Static(joined))
}

fn join_route_paths(prefix: &str, path: &str) -> String {
    if path.is_empty() {
        return prefix.to_owned();
    }
    if prefix.is_empty() || prefix == "/" {
        return path.to_owned();
    }
    let base = prefix.trim_end_matches('/');
    if path == "/" {
        format!("{base}/")
    } else if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

// ---------------------------------------------------------------------------
// Cross-file router resolution
// ---------------------------------------------------------------------------
//
// A node is one router/app value: `(file, local name)`. Mount edges connect a
// parent node to a child node with a prefix; edges may cross files through
// import/export bindings and through router factories (`export function
// productRouter(deps) { const router = Router(); ...; return router; }`).
// Prefixes propagate from roots (applications and standalone routers) over the
// graph, composing nested mounts (`app.use("/api", v1)` + `v1.use("/users",
// users)` -> `/api/users`).
//
// Fail-closed policy: a router that is exported (directly or through an
// exported factory) and has no resolved mount prefix is never emitted at the
// root. Its local routes become `mounted_router_unresolved` exclusions, and
// the unresolved mount itself is recorded with its known prefix (for example
// `/products/<mounted-router-unresolved>`).

const MAX_RESOLVE_DEPTH: usize = 24;
const MAX_MOUNT_PREFIXES: usize = 16;
const MOUNT_PREFIX_BUDGET: usize = 4096;
/// Module extensions in Node's JavaScript-first resolution order, then the
/// TypeScript ones. A `.js` specifier therefore prefers a real `.js` file over
/// a sibling `.ts`, while TypeScript's `./x.js` -> `x.ts` mapping still works
/// when no `.js` exists.
const JS_MODULE_EXTENSIONS: &[&str] = &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct NodeId {
    file: usize,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct MountEdge {
    parent: NodeId,
    child: NodeId,
    prefix: Prefix,
}

#[derive(Debug, Clone, Default)]
struct FactoryOutcome {
    nodes: BTreeSet<NodeId>,
    unresolved: bool,
}

#[derive(Debug, Clone)]
enum ResolveOutcome {
    Nodes(BTreeSet<NodeId>),
    NotRouter,
    Unresolved,
}

fn factory_outcome_to_resolve(outcome: FactoryOutcome) -> ResolveOutcome {
    // A factory with any unresolved return is ambiguous even when another
    // return resolved: fail closed rather than emit the resolvable branch at
    // the root and silently discard the other.
    if outcome.unresolved {
        ResolveOutcome::Unresolved
    } else if !outcome.nodes.is_empty() {
        ResolveOutcome::Nodes(outcome.nodes)
    } else {
        ResolveOutcome::NotRouter
    }
}

/// Whether `pos` ends a standalone expression (end of input, statement
/// terminator, or closing delimiter).
fn expression_terminator(masked: &str, pos: usize) -> bool {
    matches!(
        masked.as_bytes().get(pos),
        None | Some(b';' | b'\n' | b'\r' | b',' | b')' | b']' | b'}')
    )
}

/// JS keywords that can never be a callee or router identifier.
fn is_js_reserved_word(word: &str) -> bool {
    matches!(
        word,
        "function"
            | "async"
            | "class"
            | "if"
            | "else"
            | "for"
            | "while"
            | "switch"
            | "try"
            | "catch"
            | "finally"
            | "return"
            | "new"
            | "typeof"
            | "await"
            | "yield"
            | "delete"
            | "void"
            | "in"
            | "instanceof"
            | "throw"
    )
}

fn routerish_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("router")
        || lower.contains("route")
        || lower.contains("api")
        || lower.contains("controller")
}

/// Resolve a class declared in `file` or imported by it from another scanned
/// module. Shared by handler type inference and schema property parsing, which
/// needs to know whether a class shadows a same-named global type alias.
fn resolve_class_decl<'a>(
    file_types: &'a [FileTypes],
    files: &[ScannedFile],
    models: &[FileModel],
    by_path: &HashMap<String, usize>,
    file: usize,
    name: &str,
) -> Option<(usize, &'a ClassTypes)> {
    if let Some(class) = file_types[file].classes.get(name) {
        return Some((file, class));
    }
    let binding = models[file].imports.get(name)?;
    let target = resolve_module_path(by_path, &files[file].rel, &binding.specifier)?;
    let imported_name = match &binding.imported {
        ImportedName::Named(imported) => imported.as_str(),
        ImportedName::Default => name,
        ImportedName::Namespace => return None,
    };
    file_types[target]
        .classes
        .get(imported_name)
        .map(|class| (target, class))
}

/// Resolve a relative module specifier against the scanned repo files.
///
/// TypeScript ESM commonly imports `./routes.js` for `routes.ts`, so a
/// specifier with an extension also tries every other JS/TS extension.
fn resolve_module_path(
    by_path: &HashMap<String, usize>,
    importer: &str,
    specifier: &str,
) -> Option<usize> {
    if !(specifier.starts_with("./") || specifier.starts_with("../")) {
        return None;
    }
    let dir = importer.rsplit_once('/').map_or("", |(dir, _)| dir);
    let joined = if dir.is_empty() {
        specifier.to_owned()
    } else {
        format!("{dir}/{specifier}")
    };
    let normalized = normalize_module_path(&joined)?;
    let mut candidates = Vec::new();
    candidates.push(normalized.clone());
    match split_module_ext(&normalized) {
        Some((stem, ext)) => {
            for alt in JS_MODULE_EXTENSIONS {
                if *alt != ext {
                    candidates.push(format!("{stem}.{alt}"));
                }
            }
        }
        None => {
            for ext in JS_MODULE_EXTENSIONS {
                candidates.push(format!("{normalized}.{ext}"));
            }
        }
    }
    for ext in JS_MODULE_EXTENSIONS {
        candidates.push(format!("{normalized}/index.{ext}"));
    }
    candidates
        .iter()
        .find_map(|candidate| by_path.get(candidate).copied())
}

fn normalize_module_path(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn split_module_ext(path: &str) -> Option<(&str, &str)> {
    let slash = path.rfind('/').map_or(0, |idx| idx + 1);
    let dot = path[slash..].rfind('.')? + slash;
    Some((&path[..dot], &path[dot + 1..]))
}

struct FileModel {
    analysis: DeclAnalysis,
    handlers: HashMap<String, HandlerDecl>,
    scan: CallScan,
    imports: HashMap<String, ImportBinding>,
    exports: ModuleExports,
}

struct Resolver<'a> {
    files: &'a [ScannedFile],
    models: &'a [FileModel],
    by_path: &'a HashMap<String, usize>,
    factory_cache: HashMap<(usize, String), FactoryOutcome>,
    factory_visiting: HashSet<(usize, String)>,
    import_cache: HashMap<(usize, String), ResolveOutcome>,
    import_visiting: HashSet<(usize, String)>,
    /// Counts cycle/depth cut-offs. A resolution computed while this counter
    /// advanced is context-dependent and is not memoized: caching it would
    /// poison later resolutions that start outside the cycle.
    cycle_hits: usize,
}

impl<'a> Resolver<'a> {
    fn new(
        files: &'a [ScannedFile],
        models: &'a [FileModel],
        by_path: &'a HashMap<String, usize>,
    ) -> Self {
        Self {
            files,
            models,
            by_path,
            factory_cache: HashMap::new(),
            factory_visiting: HashSet::new(),
            import_cache: HashMap::new(),
            import_visiting: HashSet::new(),
            cycle_hits: 0,
        }
    }

    fn resolve_local(&mut self, file: usize, name: &str, depth: usize) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        if self.models[file].scan.synthetic_routers.contains(name) {
            return ResolveOutcome::Nodes(BTreeSet::from([NodeId {
                file,
                name: name.to_owned(),
            }]));
        }
        match self.models[file].analysis.decls.get(name).copied() {
            Some(DeclKind::App | DeclKind::Router) => {
                ResolveOutcome::Nodes(BTreeSet::from([NodeId {
                    file,
                    name: name.to_owned(),
                }]))
            }
            Some(DeclKind::Function) => self.factory_returns(file, name, depth),
            Some(DeclKind::Import) => self.resolve_import(file, name, depth),
            Some(DeclKind::Other) => ResolveOutcome::NotRouter,
            None => {
                // `require`/`import` bindings outside express are not recorded
                // as declarations by `collect_decls`, but the import table has
                // them.
                if self.models[file].imports.contains_key(name) {
                    self.resolve_import(file, name, depth)
                } else {
                    ResolveOutcome::NotRouter
                }
            }
        }
    }

    fn resolve_import(&mut self, file: usize, name: &str, depth: usize) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let key = (file, name.to_owned());
        if let Some(cached) = self.import_cache.get(&key) {
            return cached.clone();
        }
        if !self.import_visiting.insert(key.clone()) {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let before = self.cycle_hits;
        let outcome = self.resolve_import_inner(file, name, depth);
        self.import_visiting.remove(&key);
        // Only memoize context-free results: a resolution cut by a cycle or
        // depth limit depends on the visiting stack that produced it.
        if self.cycle_hits == before {
            self.import_cache.insert(key, outcome.clone());
        }
        outcome
    }

    fn resolve_import_inner(&mut self, file: usize, name: &str, depth: usize) -> ResolveOutcome {
        let Some(binding) = self.models[file].imports.get(name).cloned() else {
            return ResolveOutcome::NotRouter;
        };
        let Some(target) =
            resolve_module_path(self.by_path, &self.files[file].rel, &binding.specifier)
        else {
            return ResolveOutcome::Unresolved;
        };
        match binding.imported {
            ImportedName::Default => self.resolve_export(target, "default", depth + 1),
            ImportedName::Named(imported) => self.resolve_export(target, &imported, depth + 1),
            ImportedName::Namespace => ResolveOutcome::Unresolved,
        }
    }

    fn resolve_export(&mut self, file: usize, name: &str, depth: usize) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let binding = if name == "default" {
            self.models[file]
                .exports
                .default
                .clone()
                .or_else(|| self.models[file].exports.named.get("default").cloned())
        } else {
            self.models[file].exports.named.get(name).cloned()
        };
        let Some(binding) = binding else {
            return ResolveOutcome::Unresolved;
        };
        match binding {
            ExportBinding::Local(local) => self.resolve_local(file, &local, depth + 1),
            ExportBinding::Object(_) => ResolveOutcome::Unresolved,
            ExportBinding::Inline(start) => self.resolve_inline(file, start, depth + 1),
            ExportBinding::ReExport {
                specifier,
                imported,
            } => {
                let Some(target) =
                    resolve_module_path(self.by_path, &self.files[file].rel, &specifier)
                else {
                    return ResolveOutcome::Unresolved;
                };
                match imported {
                    ImportedName::Default => self.resolve_export(target, "default", depth + 1),
                    ImportedName::Named(name) => self.resolve_export(target, &name, depth + 1),
                    ImportedName::Namespace => ResolveOutcome::Unresolved,
                }
            }
            ExportBinding::Unresolved => ResolveOutcome::Unresolved,
        }
    }

    fn resolve_inline(&mut self, file: usize, start: usize, depth: usize) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let start = {
            let masked = &self.files[file].lex.masked;
            skip_ws(masked, start)
        };
        enum InlineShape {
            Synthetic(String),
            Ident(String),
            Call(String),
            FunctionBody(usize, usize, bool),
            InlineRouter,
            Other,
        }
        let shape = {
            let masked = &self.files[file].lex.masked;
            let bytes = masked.as_bytes();
            let scan = &self.models[file].scan;
            let return_name = format!("@return:{start}");
            let inline_name = format!("@inline:{start}");
            if scan.synthetic_routers.contains(&return_name) {
                InlineShape::Synthetic(return_name)
            } else if scan.synthetic_routers.contains(&inline_name) {
                InlineShape::Synthetic(inline_name)
            } else if starts_with_keyword(masked, start, "function")
                || starts_with_keyword(masked, start, "async")
                    && starts_with_keyword(
                        masked,
                        skip_ws(masked, start + "async".len()),
                        "function",
                    )
            {
                // Function expressions are tested before the bare-identifier
                // branch: `function` is a keyword, never a callee.
                match parse_named_function_expr(masked, start) {
                    Some((_, body_open, body_end, _)) => {
                        InlineShape::FunctionBody(body_open, body_end, true)
                    }
                    None => InlineShape::Other,
                }
            } else if let Some((_, arrow_end)) = starts_arrow_function(masked, start) {
                let body_open = skip_ws(masked, arrow_end);
                let block = bytes.get(body_open) == Some(&b'{');
                let body_end = find_body_end(masked, arrow_end);
                InlineShape::FunctionBody(body_open, body_end, block)
            } else if let Some((name, end)) = parse_ident_at(masked, start) {
                if is_js_reserved_word(&name) {
                    InlineShape::Other
                } else {
                    let after = skip_ws(masked, end);
                    if bytes.get(after) == Some(&b'(') {
                        InlineShape::Call(name)
                    } else if bytes.get(after) == Some(&b'.') {
                        InlineShape::InlineRouter
                    } else if expression_terminator(masked, after) {
                        InlineShape::Ident(name)
                    } else {
                        // Computed or mixed expression (`flag ? a : b`,
                        // `a || b`, `a && b`): which router is exported is not
                        // static, so fail closed instead of guessing one.
                        InlineShape::Other
                    }
                }
            } else {
                InlineShape::Other
            }
        };
        match shape {
            InlineShape::Synthetic(name) => {
                ResolveOutcome::Nodes(BTreeSet::from([NodeId { file, name }]))
            }
            InlineShape::Ident(name) => self.resolve_local(file, &name, depth + 1),
            InlineShape::Call(callee) => self.resolve_local(file, &callee, depth + 1),
            InlineShape::FunctionBody(body_open, body_end, block) => {
                let outcome = if block {
                    self.factory_block_returns(file, body_open, body_end, depth + 1)
                } else {
                    self.factory_expr_return(file, body_open, body_end, depth + 1)
                };
                factory_outcome_to_resolve(outcome)
            }
            InlineShape::InlineRouter => ResolveOutcome::NotRouter,
            InlineShape::Other => ResolveOutcome::Unresolved,
        }
    }

    fn factory_returns(&mut self, file: usize, name: &str, depth: usize) -> ResolveOutcome {
        if depth > MAX_RESOLVE_DEPTH {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let key = (file, name.to_owned());
        if let Some(cached) = self.factory_cache.get(&key) {
            return factory_outcome_to_resolve(cached.clone());
        }
        if !self.factory_visiting.insert(key.clone()) {
            self.cycle_hits += 1;
            return ResolveOutcome::Unresolved;
        }
        let before = self.cycle_hits;
        let outcome = match self.models[file].handlers.get(name).cloned() {
            Some(decl) => {
                if decl.block_body {
                    self.factory_block_returns(file, decl.body_open, decl.body_end, depth + 1)
                } else {
                    self.factory_expr_return(file, decl.body_open, decl.body_end, depth + 1)
                }
            }
            None => {
                // A function whose body could not be parsed is only treated as
                // an unresolvable router when its name looks router-ish;
                // ordinary middleware/handlers are not mount targets.
                if routerish_name(name) {
                    FactoryOutcome {
                        nodes: BTreeSet::new(),
                        unresolved: true,
                    }
                } else {
                    FactoryOutcome::default()
                }
            }
        };
        self.factory_visiting.remove(&key);
        // Only memoize context-free results (see `cycle_hits`).
        if self.cycle_hits == before {
            self.factory_cache.insert(key, outcome.clone());
        }
        factory_outcome_to_resolve(outcome)
    }

    fn factory_block_returns(
        &mut self,
        file: usize,
        open: usize,
        end: usize,
        depth: usize,
    ) -> FactoryOutcome {
        let mut outcome = FactoryOutcome::default();
        let returns = {
            let masked = &self.files[file].lex.masked;
            let bytes = masked.as_bytes();
            let mut returns = Vec::new();
            let mut stack: Vec<bool> = vec![false];
            let mut pending_fn = false;
            let mut i = open.saturating_add(1);
            while i < end && i < bytes.len() {
                if is_js_ident_start(bytes[i]) {
                    let start = i;
                    i += 1;
                    while i < end && is_js_ident_byte(bytes[i]) {
                        i += 1;
                    }
                    let word = &masked[start..i];
                    if matches!(word, "function" | "class") {
                        // Skip a nested function/class body entirely: its
                        // returns belong to that declaration, not the factory.
                        if let Some(body_open) = find_body_open(masked, i)
                            && let Some(body_close) =
                                find_matching_masked(masked, body_open, b'{', b'}')
                        {
                            i = body_close + 1;
                        }
                        continue;
                    }
                    if word == "return" && !stack.iter().any(|is_fn| *is_fn) {
                        let (expr_start, expr_end, next) = return_expr_range(masked, i, end);
                        returns.push((expr_start, expr_end));
                        i = next;
                    }
                    continue;
                }
                match bytes[i] {
                    b'=' if bytes.get(i + 1) == Some(&b'>') => {
                        pending_fn = true;
                        i += 2;
                    }
                    b';' => {
                        // A concise arrow body without a brace ends here.
                        pending_fn = false;
                        i += 1;
                    }
                    b'{' => {
                        stack.push(pending_fn);
                        pending_fn = false;
                        i += 1;
                    }
                    b'}' => {
                        stack.pop();
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            returns
        };
        for (start, end) in returns {
            self.resolve_return_expr(file, start, end, depth, &mut outcome);
        }
        outcome
    }

    fn factory_expr_return(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
    ) -> FactoryOutcome {
        let mut outcome = FactoryOutcome::default();
        self.resolve_return_expr(file, start, end, depth, &mut outcome);
        outcome
    }

    fn resolve_return_expr(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        outcome: &mut FactoryOutcome,
    ) {
        let (start, end) = {
            let masked = &self.files[file].lex.masked;
            trim_range(masked, start, end)
        };
        if start >= end {
            return;
        }
        enum ReturnShape {
            Synthetic(String),
            Ident(String),
            Call(String),
            Text(String),
        }
        let shape = {
            let masked = &self.files[file].lex.masked;
            let bytes = masked.as_bytes();
            let scan = &self.models[file].scan;
            let return_name = format!("@return:{start}");
            let inline_name = format!("@inline:{start}");
            if scan.synthetic_routers.contains(&return_name) {
                ReturnShape::Synthetic(return_name)
            } else if scan.synthetic_routers.contains(&inline_name) {
                ReturnShape::Synthetic(inline_name)
            } else if let Some((name, ident_end)) = parse_ident_at(masked, start) {
                let after = skip_ws(masked, ident_end);
                if after >= end || matches!(bytes.get(after), Some(b';' | b'\n' | b'\r' | b',')) {
                    ReturnShape::Ident(name)
                } else if bytes.get(after) == Some(&b'(') {
                    ReturnShape::Call(name)
                } else {
                    ReturnShape::Text(trim_whitespace_slice(masked, start, end).to_owned())
                }
            } else {
                ReturnShape::Text(trim_whitespace_slice(masked, start, end).to_owned())
            }
        };
        match shape {
            ReturnShape::Synthetic(name) => {
                outcome.nodes.insert(NodeId { file, name });
            }
            ReturnShape::Ident(name) => match self.resolve_local(file, &name, depth + 1) {
                ResolveOutcome::Nodes(nodes) => outcome.nodes.extend(nodes),
                ResolveOutcome::Unresolved => outcome.unresolved = true,
                ResolveOutcome::NotRouter => {}
            },
            ReturnShape::Call(callee) => match self.resolve_local(file, &callee, depth + 1) {
                ResolveOutcome::Nodes(nodes) => outcome.nodes.extend(nodes),
                ResolveOutcome::Unresolved => outcome.unresolved = true,
                ResolveOutcome::NotRouter => {
                    if routerish_name(&callee) {
                        outcome.unresolved = true;
                    }
                }
            },
            ReturnShape::Text(text) => {
                let lower = text.to_ascii_lowercase();
                // Inline-created routers/apps are represented by the synthetic
                // node `@return:<start>`; chained route calls were attributed
                // to the same node by `scan_calls`.
                let inline_router = text.starts_with("express") || text.starts_with("Router");
                if inline_router {
                    outcome.nodes.insert(NodeId {
                        file,
                        name: format!("@return:{start}"),
                    });
                    return;
                }
                // A return we cannot reduce to one static value (router-named
                // text, a conditional, or a logical combination) is ambiguous.
                let ambiguous = lower.contains("router")
                    || lower.contains("routes")
                    || text.contains('?')
                    || text.contains("||")
                    || text.contains("&&");
                if ambiguous {
                    outcome.unresolved = true;
                }
            }
        }
    }

    fn resolve_mount_target(
        &mut self,
        file: usize,
        target: &MountTarget,
        depth: usize,
    ) -> ResolveOutcome {
        match target {
            MountTarget::Ident(name) => {
                let outcome = self.resolve_local(file, name, depth);
                match outcome {
                    ResolveOutcome::NotRouter
                        if !self.models[file].analysis.decls.contains_key(name)
                            && routerish_name(name) =>
                    {
                        ResolveOutcome::Unresolved
                    }
                    other => other,
                }
            }
            MountTarget::Call { callee } => {
                let outcome = self.resolve_local(file, callee, depth);
                match outcome {
                    ResolveOutcome::NotRouter if routerish_name(callee) => {
                        ResolveOutcome::Unresolved
                    }
                    other => other,
                }
            }
            MountTarget::Require { specifier, prop } => {
                let Some(target) =
                    resolve_module_path(self.by_path, &self.files[file].rel, specifier)
                else {
                    return ResolveOutcome::Unresolved;
                };
                self.resolve_export(target, prop.as_deref().unwrap_or("default"), depth + 1)
            }
            MountTarget::Member { base, prop } => {
                if let Some(binding) = self.models[file].imports.get(base).cloned() {
                    match binding.imported {
                        ImportedName::Namespace => {
                            let Some(target) = resolve_module_path(
                                self.by_path,
                                &self.files[file].rel,
                                &binding.specifier,
                            ) else {
                                return ResolveOutcome::Unresolved;
                            };
                            return self.resolve_export(target, prop, depth + 1);
                        }
                        _ => {
                            return match self.resolve_import(file, base, depth) {
                                ResolveOutcome::NotRouter => ResolveOutcome::Unresolved,
                                other => other,
                            };
                        }
                    }
                }
                match self.resolve_local(file, base, depth) {
                    ResolveOutcome::Unresolved => ResolveOutcome::Unresolved,
                    _ => ResolveOutcome::NotRouter,
                }
            }
            MountTarget::Unknown { router_ish } => {
                if *router_ish {
                    ResolveOutcome::Unresolved
                } else {
                    ResolveOutcome::NotRouter
                }
            }
        }
    }

    fn resolve_mounts(&mut self) -> (Vec<MountEdge>, Vec<AdapterExclusion>) {
        let mut edges: BTreeSet<MountEdge> = BTreeSet::new();
        let mut unresolved = Vec::new();
        for file in 0..self.files.len() {
            let mounts = self.models[file].scan.mounts.clone();
            for mount in mounts {
                let parents = match self.resolve_local(file, &mount.parent, 0) {
                    ResolveOutcome::Nodes(nodes) => nodes,
                    ResolveOutcome::NotRouter | ResolveOutcome::Unresolved => continue,
                };
                match self.resolve_mount_target(file, &mount.target, 0) {
                    ResolveOutcome::Nodes(children) => {
                        for parent in &parents {
                            for child in &children {
                                edges.insert(MountEdge {
                                    parent: parent.clone(),
                                    child: child.clone(),
                                    prefix: mount.prefix.clone(),
                                });
                            }
                        }
                    }
                    ResolveOutcome::Unresolved => {
                        let (method, path, reason) = exclusion_for_mount(&mount.prefix);
                        unresolved.push(AdapterExclusion::new(method, path, reason));
                    }
                    ResolveOutcome::NotRouter => {}
                }
            }
        }
        (edges.into_iter().collect(), unresolved)
    }

    fn is_app_node(&self, node: &NodeId) -> bool {
        matches!(
            self.models[node.file].analysis.decls.get(&node.name),
            Some(DeclKind::App)
        )
    }

    /// Local names that are exported directly or reachable from an exported
    /// factory (per file).
    fn compute_exported_nodes(&mut self) -> Vec<HashSet<String>> {
        let mut out: Vec<HashSet<String>> = self
            .models
            .iter()
            .map(|model| model.exports.exported_locals.clone())
            .collect();
        let mut unresolved_factory_export = vec![false; self.files.len()];
        for (file, unresolved_flag) in unresolved_factory_export.iter_mut().enumerate() {
            let mut export_names: Vec<String> =
                self.models[file].exports.named.keys().cloned().collect();
            export_names.sort();
            if self.models[file].exports.default.is_some()
                && !export_names.iter().any(|name| name == "default")
            {
                export_names.push("default".to_owned());
            }
            for name in export_names {
                let binding = if name == "default" {
                    self.models[file]
                        .exports
                        .default
                        .clone()
                        .or_else(|| self.models[file].exports.named.get("default").cloned())
                } else {
                    self.models[file].exports.named.get(&name).cloned()
                };
                match self.resolve_export(file, &name, 0) {
                    ResolveOutcome::Nodes(nodes) => {
                        for node in nodes {
                            out[node.file].insert(node.name);
                        }
                    }
                    ResolveOutcome::Unresolved
                        if matches!(
                            binding,
                            Some(
                                ExportBinding::Local(_)
                                    | ExportBinding::Inline(_)
                                    | ExportBinding::ReExport { .. }
                            )
                        ) =>
                    {
                        // An exported value we cannot resolve might be any
                        // local router: fail every router in the file closed
                        // rather than emit unprefixed paths.
                        *unresolved_flag = true;
                    }
                    ResolveOutcome::Unresolved | ResolveOutcome::NotRouter => {}
                }
            }
        }
        for (file, unresolved) in unresolved_factory_export.into_iter().enumerate() {
            if !unresolved {
                continue;
            }
            for (name, kind) in &self.models[file].analysis.decls {
                if *kind == DeclKind::Router {
                    out[file].insert(name.clone());
                }
            }
        }
        out
    }

    fn propagate_prefixes(
        &self,
        edges: &[MountEdge],
        exported_nodes: &[HashSet<String>],
    ) -> MountPropagation {
        let mut nodes: BTreeSet<NodeId> = BTreeSet::new();
        let mut incoming_count: HashMap<NodeId, usize> = HashMap::new();
        let mut outgoing: BTreeMap<NodeId, Vec<(NodeId, Prefix)>> = BTreeMap::new();
        for edge in edges {
            nodes.insert(edge.parent.clone());
            nodes.insert(edge.child.clone());
            if edge.parent == edge.child {
                continue;
            }
            *incoming_count.entry(edge.child.clone()).or_insert(0) += 1;
            outgoing
                .entry(edge.parent.clone())
                .or_default()
                .push((edge.child.clone(), edge.prefix.clone()));
        }
        let mut roots = Vec::new();
        for node in &nodes {
            if incoming_count.get(node).copied().unwrap_or(0) > 0 {
                continue;
            }
            let exported = exported_nodes
                .get(node.file)
                .is_some_and(|names| names.contains(&node.name));
            if self.is_app_node(node) || !exported {
                roots.push(node.clone());
            }
        }
        let mut propagation =
            propagate_mount_prefixes(&outgoing, &roots, MOUNT_PREFIX_BUDGET, MAX_MOUNT_PREFIXES);
        propagation.incoming = nodes
            .into_iter()
            .filter(|node| incoming_count.get(node).copied().unwrap_or(0) > 0)
            .collect();
        propagation
    }

    fn fail_closed_nodes(
        &self,
        edges: &[MountEdge],
        propagation: &MountPropagation,
        exported_nodes: &[HashSet<String>],
    ) -> HashSet<NodeId> {
        let mut nodes: BTreeSet<NodeId> = BTreeSet::new();
        for (file, model) in self.models.iter().enumerate() {
            for (name, kind) in &model.analysis.decls {
                if matches!(kind, DeclKind::App | DeclKind::Router | DeclKind::Function) {
                    nodes.insert(NodeId {
                        file,
                        name: name.clone(),
                    });
                }
            }
            for name in &model.scan.synthetic_routers {
                nodes.insert(NodeId {
                    file,
                    name: name.clone(),
                });
            }
        }
        for edge in edges {
            nodes.insert(edge.parent.clone());
            nodes.insert(edge.child.clone());
        }
        let has_prefix = |node: &NodeId| {
            propagation
                .prefixes
                .get(node)
                .is_some_and(|set| !set.is_empty())
        };
        let mut fail_closed: HashSet<NodeId> = HashSet::new();
        for node in &nodes {
            // An application is an entry point even when it is returned from
            // an exported factory (`export function createApp() { ... }`).
            if !self.is_app_node(node)
                && !has_prefix(node)
                && exported_nodes
                    .get(node.file)
                    .is_some_and(|names| names.contains(&node.name))
            {
                fail_closed.insert(node.clone());
            }
        }
        loop {
            let mut changed = false;
            for edge in edges {
                if fail_closed.contains(&edge.parent)
                    && !has_prefix(&edge.child)
                    && fail_closed.insert(edge.child.clone())
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        fail_closed
    }
}

/// Return-expression range for a `return` at `from`: `(start, end, next)`.
fn return_expr_range(masked: &str, from: usize, end: usize) -> (usize, usize, usize) {
    let bytes = masked.as_bytes();
    let mut i = skip_ws(masked, from);
    let start = i;
    let mut depth = 0i32;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b';' if depth == 0 => break,
            b'\n' | b'\r' if depth == 0 => {
                let next = skip_ws(masked, i + 1);
                let continues = bytes.get(next).is_some_and(|byte| {
                    matches!(
                        *byte,
                        b'.' | b'?'
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'/'
                            | b'|'
                            | b'&'
                            | b','
                            | b')'
                            | b']'
                            | b'}'
                    )
                });
                if !continues {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    (
        start,
        i,
        if bytes.get(i) == Some(&b';') {
            i + 1
        } else {
            i
        },
    )
}

/// Why a mount prefix was not recorded for a router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MountIssue {
    PrefixTooLong,
    PrefixBudgetExhausted,
    PrefixLimitExceeded,
    CyclicMount,
}

#[derive(Debug, Default)]
struct MountPropagation {
    prefixes: HashMap<NodeId, BTreeSet<Prefix>>,
    /// Nodes that are the child of at least one mount edge: they must never
    /// fall back to the root when prefix propagation produced nothing.
    incoming: HashSet<NodeId>,
    /// Every dropped mount prefix with its reason, so nothing is silent.
    issues: BTreeSet<(NodeId, MountIssue, Prefix)>,
}

/// Propagate mount prefixes from `roots` through `outgoing`.
///
/// Expansion is path-aware: a child already on the current mount chain is a
/// cycle and is not expanded again (otherwise a router cycle reachable from an
/// app would manufacture `/x/b/a/b/a/...` phantom operations). Prefixes are
/// capped per node and a global budget bounds total work; every dropped prefix
/// is recorded in [`MountPropagation::issues`] instead of being silent.
fn propagate_mount_prefixes(
    outgoing: &BTreeMap<NodeId, Vec<(NodeId, Prefix)>>,
    roots: &[NodeId],
    budget: usize,
    max_prefixes: usize,
) -> MountPropagation {
    let mut propagation = MountPropagation::default();
    let mut queue: VecDeque<(NodeId, Vec<NodeId>)> = VecDeque::new();
    for root in roots {
        if propagation
            .prefixes
            .entry(root.clone())
            .or_default()
            .insert(Prefix::Static(String::new()))
        {
            queue.push_back((root.clone(), vec![root.clone()]));
        }
    }
    let mut budget = budget;
    while let Some((node, path)) = queue.pop_front() {
        let Some(parent_prefixes) = propagation.prefixes.get(&node).cloned() else {
            continue;
        };
        let edges = outgoing.get(&node).cloned().unwrap_or_default();
        for (child, edge_prefix) in edges {
            for parent_prefix in &parent_prefixes {
                let attempted = combine_prefix(parent_prefix, &edge_prefix);
                if let Some(combined) = &attempted
                    && propagation
                        .prefixes
                        .get(&child)
                        .is_some_and(|set| set.contains(combined))
                {
                    continue; // already discovered through another path
                }
                if path.contains(&child) {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::CyclicMount,
                        attempted.unwrap_or_else(|| parent_prefix.clone()),
                    ));
                    continue;
                }
                if budget == 0 {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::PrefixBudgetExhausted,
                        attempted.unwrap_or_else(|| parent_prefix.clone()),
                    ));
                    continue;
                }
                let Some(combined) = attempted else {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::PrefixTooLong,
                        parent_prefix.clone(),
                    ));
                    continue;
                };
                let set = propagation.prefixes.entry(child.clone()).or_default();
                if set.len() >= max_prefixes && !set.contains(&combined) {
                    propagation.issues.insert((
                        child.clone(),
                        MountIssue::PrefixLimitExceeded,
                        combined,
                    ));
                    continue;
                }
                if set.insert(combined.clone()) {
                    budget = budget.saturating_sub(1);
                    let mut child_path = path.clone();
                    child_path.push(child.clone());
                    queue.push_back((child.clone(), child_path));
                }
            }
        }
    }
    propagation
}

fn mount_issue_reason(issue: MountIssue) -> &'static str {
    match issue {
        MountIssue::PrefixTooLong => "mount_prefix_too_long",
        MountIssue::PrefixBudgetExhausted => "mount_prefix_budget_exhausted",
        MountIssue::PrefixLimitExceeded => "mount_prefix_limit_exceeded",
        MountIssue::CyclicMount => "mounted_router_cycle",
    }
}

/// Exclusion for a mount prefix that was dropped, keeping the known prefix in
/// the reported path (`/api/<mounted-router-unresolved>`).
fn mount_issue_exclusion(issue: MountIssue, prefix: &Prefix) -> AdapterExclusion {
    let (method, path, _) = exclusion_for_mount(prefix);
    AdapterExclusion::new(method, path, mount_issue_reason(issue))
}

struct ScannedFile {
    rel: String,
    lex: Lexed,
    lines: LineMap,
}

fn expand_methods(method: RouteMethod) -> Vec<Method> {
    match method {
        RouteMethod::One(method) => vec![method],
        RouteMethod::All => METHOD_ORDER.to_vec(),
    }
}

fn push_route_exclusion(
    exclusions: &mut Vec<AdapterExclusion>,
    seen: &mut HashSet<RouteKey>,
    method: Method,
    path: &str,
    reason: &str,
) {
    let (path, reason) = if is_valid_route_path(path) {
        (path, reason)
    } else {
        (INVALID_PATH, REASON_INVALID_URL)
    };
    if seen.insert(route_key(method, path)) {
        exclusions.push(AdapterExclusion::new(method, path, reason));
    }
}

fn select_operation_citation(
    file: &ScannedFile,
    raw: &RawRoute,
    method: Method,
    path: &str,
) -> Option<Citation> {
    let lines = &file.lines;
    let outer_start = lines.line_index(raw.call_start);
    let outer_end = lines.line_index(raw.call_close);
    let method_line = lines.line_index(raw.method_dot);
    let path_line = lines.line_index(raw.path.pos());
    let mut windows = vec![
        (outer_start, outer_end),
        (path_line.min(method_line), path_line.max(method_line)),
        (path_line, outer_end),
        (outer_start, path_line),
        (method_line, outer_end),
        (method_line, method_line),
        (path_line, path_line),
    ];
    windows.sort_by_key(|&(start, end)| (end.saturating_sub(start), start, end));
    windows.dedup();
    for (start, end) in windows {
        if end < start || end - start > MAX_SPAN_LINE_DIFF as usize {
            continue;
        }
        let citation = lines.citation(&file.rel, start, end);
        let stripped = strip_comments_in(&citation.snippet, AnchorLanguage::JavaScript);
        if operation_anchor_matches_in(&stripped, method.as_str(), path, AnchorLanguage::JavaScript)
        {
            return Some(citation);
        }
    }
    None
}

fn resolve_handler(
    file: &ScannedFile,
    file_index: usize,
    raw: &RawRoute,
    handlers: &HashMap<String, HandlerDecl>,
    known_schemas: &HashSet<String>,
    operation: &Citation,
    types: &HandlerTypeIndex<'_>,
) -> (Citation, Vec<String>, bool) {
    let Some((s, e)) = raw.handler else {
        return (operation.clone(), Vec::new(), true);
    };
    let (s, e) = trim_range(&file.lex.no_comments, s, e);
    let expr = trim_whitespace_slice(&file.lex.no_comments, s, e);
    if is_simple_js_ident(expr) {
        if let Some(decl) = handlers.get(expr) {
            let slice = file
                .lex
                .no_comments
                .get(decl.start..decl.body_end.min(file.lex.no_comments.len()))
                .unwrap_or("");
            let legacy = scan_handler_seeds(slice, known_schemas);
            let (inferred, inferred_known) =
                types.infer_handler(file_index, decl.start, decl.body_end);
            let unknown = handler_unknown(&legacy, inferred_known);
            return (
                decl.citation.clone(),
                merge_handler_seeds(legacy.seeds, inferred),
                unknown,
            );
        }
        return (operation.clone(), Vec::new(), true);
    }
    let slice = file
        .lex
        .no_comments
        .get(s..e.min(file.lex.no_comments.len()))
        .unwrap_or("");
    let legacy = scan_handler_seeds(slice, known_schemas);
    let (inferred, inferred_known) = types.infer_handler(file_index, s, e);
    let unknown = handler_unknown(&legacy, inferred_known);
    (
        operation.clone(),
        merge_handler_seeds(legacy.seeds, inferred),
        unknown,
    )
}

/// Combine the legacy generic scan with the typed inference pass: an unknown
/// from either wins. The legacy scan only has an opinion when it actually saw
/// a typed `Request`/`Response` generic; with none it neither confirms nor
/// denies (issue #157).
fn handler_unknown(legacy: &LegacyHandlerSeeds, inferred_known: bool) -> bool {
    !inferred_known || (legacy.saw_typed_generic && legacy.unresolved)
}

fn merge_handler_seeds(seeds: Vec<String>, inferred: BTreeSet<String>) -> Vec<String> {
    let mut merged: BTreeSet<String> = seeds.into_iter().collect();
    merged.extend(inferred);
    merged.into_iter().collect()
}

fn exclusion_for_mount(prefix: &Prefix) -> (Method, String, &'static str) {
    match prefix {
        Prefix::Dynamic => (Method::Get, DYNAMIC_PATH.to_owned(), REASON_DYNAMIC_URL),
        Prefix::Invalid => (Method::Get, INVALID_PATH.to_owned(), REASON_INVALID_URL),
        Prefix::Unsupported => (
            Method::Get,
            UNSUPPORTED_PATH.to_owned(),
            REASON_UNSUPPORTED_PATH,
        ),
        Prefix::Static(prefix) => {
            if prefix.is_empty() || prefix == "/" {
                (
                    Method::Get,
                    UNRESOLVED_MOUNT_SEGMENT.to_owned(),
                    REASON_MOUNTED_ROUTER_UNRESOLVED,
                )
            } else if is_valid_route_path(prefix) {
                (
                    Method::Get,
                    join_route_paths(prefix.trim_end_matches('/'), UNRESOLVED_MOUNT_SEGMENT),
                    REASON_MOUNTED_ROUTER_UNRESOLVED,
                )
            } else {
                (Method::Get, INVALID_PATH.to_owned(), REASON_INVALID_URL)
            }
        }
    }
}

fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_js_files(repo, includes, options.include_tests)?;
    let mut scanned = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("express: failed to read {rel}: {err}")))?;
        let lines = LineMap::new(&source);
        let lex = lex_js(&source);
        scanned.push(ScannedFile { rel, lex, lines });
    }

    // Index per-file declarations first: schema property parsing needs class
    // declarations and imports to tell when a class shadows a same-named alias.
    let mut models = Vec::with_capacity(scanned.len());
    for file in &scanned {
        let analysis = collect_decls(&file.lex);
        let handlers = scan_handler_decls(&file.lex, &file.lines, &file.rel);
        let scan = scan_calls(file, &analysis);
        let imports = collect_import_bindings(&file.lex);
        let exports = collect_export_bindings(&file.lex, &analysis);
        models.push(FileModel {
            analysis,
            handlers,
            scan,
            imports,
            exports,
        });
    }
    let by_path: HashMap<String, usize> = scanned
        .iter()
        .enumerate()
        .map(|(index, file)| (file.rel.clone(), index))
        .collect();
    let file_types: Vec<FileTypes> = scanned
        .iter()
        .map(|file| scan_file_types(&file.lex))
        .collect();

    // Phase 1.5 schemas first so handler seed extraction can filter by
    // discovered interface/type names.
    // Named type aliases (string-literal unions and other non-object aliases)
    // are resolved first so interface properties can map them to their
    // underlying schema type instead of an opaque object (issue #157).
    let mut raw_aliases = Vec::new();
    for file in &scanned {
        raw_aliases.extend(collect_ts_alias_decls(&file.lex));
    }
    let aliases = resolve_ts_aliases(&raw_aliases);
    // A class in the declaring file shadows a same-named global alias, so
    // schema property parsing uses a per-file alias map with those names
    // suppressed (issue #157).
    let file_aliases: Vec<TsAliases> = (0..scanned.len())
        .map(|file_index| {
            let mut scoped = aliases.clone();
            scoped.retain(|name, _| {
                resolve_class_decl(&file_types, &scanned, &models, &by_path, file_index, name)
                    .is_none()
            });
            scoped
        })
        .collect();
    let mut raw_drafts = Vec::new();
    let mut seen_schema_names = HashSet::new();
    for (file_index, file) in scanned.iter().enumerate() {
        for draft in scan_ts_schemas(
            &file.lex,
            &file.lines,
            &file.rel,
            &file_aliases[file_index],
            file_index,
        ) {
            if seen_schema_names.insert(draft.name.clone()) {
                raw_drafts.push(draft);
            }
        }
    }
    let resolved_drafts = resolve_ts_schema_drafts(&raw_drafts);
    let known_schemas: HashSet<String> = resolved_drafts
        .iter()
        .map(|draft| draft.name.clone())
        .collect();
    // Field shapes keyed by schema name, for member access on a typed value
    // (`order.totals`). Each property keeps the file that declared its schema
    // so class names in its type resolve through that file's imports.
    let schema_fields: SchemaFields = resolved_drafts
        .iter()
        .map(|draft| {
            (
                draft.name.clone(),
                draft
                    .properties
                    .iter()
                    .map(|prop| {
                        (
                            prop.name.clone(),
                            (
                                prop.declaring_file,
                                prop.type_name.clone(),
                                prop.type_refs.clone(),
                            ),
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    let mut schemas: Vec<AdapterSchema> = resolved_drafts
        .into_iter()
        .map(TsSchemaDraft::into_adapter_schema)
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));

    let mut resolvable = known_schemas.clone();
    resolvable.extend(aliases.keys().cloned());
    let mut known_classes = HashSet::new();
    for types in &file_types {
        resolvable.extend(types.functions.keys().cloned());
        resolvable.extend(types.classes.keys().cloned());
        known_classes.extend(types.classes.keys().cloned());
    }
    let type_index = HandlerTypeIndex {
        files: &scanned,
        file_types: &file_types,
        models: &models,
        by_path: &by_path,
        known_schemas: &known_schemas,
        aliases: &aliases,
        resolvable: &resolvable,
        known_classes: &known_classes,
        schema_fields: &schema_fields,
    };

    let mut routes = Vec::new();
    let mut seen_routes = HashSet::new();
    let mut seen_route_exclusions = HashSet::new();
    let (unresolved_exclusions, propagation, fail_closed) = {
        let mut resolver = Resolver::new(&scanned, &models, &by_path);
        let (edges, unresolved) = resolver.resolve_mounts();
        let exported_nodes = resolver.compute_exported_nodes();
        let propagation = resolver.propagate_prefixes(&edges, &exported_nodes);
        let fail_closed = resolver.fail_closed_nodes(&edges, &propagation, &exported_nodes);
        (unresolved, propagation, fail_closed)
    };
    for exclusion in unresolved_exclusions {
        if seen_route_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
            exclusions.push(exclusion);
        }
    }
    // Dropped mount prefixes (too long, global budget, per-node cap, or a
    // mount cycle) are reported instead of silently rooting the child.
    for (_, issue, prefix) in &propagation.issues {
        let exclusion = mount_issue_exclusion(*issue, prefix);
        if seen_route_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
            exclusions.push(exclusion);
        }
    }

    for (file_index, file) in scanned.iter().enumerate() {
        let handlers = &models[file_index].handlers;
        for raw in &models[file_index].scan.routes {
            let methods = expand_methods(raw.method);
            let node = NodeId {
                file: file_index,
                name: raw.receiver.clone(),
            };
            let local_static = match &raw.path {
                PathArg::Static { value, .. } if is_valid_route_path(value) => Some(value.clone()),
                _ => None,
            };
            let mut receiver_prefixes: Vec<Prefix> = propagation
                .prefixes
                .get(&node)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            if receiver_prefixes.is_empty() {
                if fail_closed.contains(&node) || propagation.incoming.contains(&node) {
                    // Fail closed: an exported router with no resolved mount
                    // is never emitted at the root. Report the same reason a
                    // prefixed route would report for its path shape.
                    match &raw.path {
                        PathArg::Dynamic { .. } => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    DYNAMIC_PATH,
                                    REASON_DYNAMIC_URL,
                                );
                            }
                        }
                        PathArg::RegexUnsupported { .. } => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    UNSUPPORTED_PATH,
                                    REASON_UNSUPPORTED_PATH,
                                );
                            }
                        }
                        PathArg::Missing { .. } => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_MISSING_PATH,
                                );
                            }
                        }
                        PathArg::Static { .. } if local_static.is_none() => {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                );
                            }
                        }
                        PathArg::Static { .. } => {
                            let path = local_static.as_deref().unwrap_or(INVALID_PATH);
                            let reason = propagation
                                .issues
                                .iter()
                                .find(|(issue_node, _, _)| issue_node == &node)
                                .map_or(REASON_MOUNTED_ROUTER_UNRESOLVED, |(_, issue, _)| {
                                    mount_issue_reason(*issue)
                                });
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    path,
                                    reason,
                                );
                            }
                        }
                    }
                    continue;
                }
                receiver_prefixes.push(Prefix::Static(String::new()));
            }
            for prefix in &receiver_prefixes {
                match &raw.path {
                    PathArg::Dynamic { .. } => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::RegexUnsupported { .. } => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            );
                        }
                        continue;
                    }
                    PathArg::Missing { .. } => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_MISSING_PATH,
                            );
                        }
                        continue;
                    }
                    PathArg::Static { .. } if local_static.is_none() => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::Static { .. } => {}
                }
                let path = match prefix {
                    Prefix::Static(prefix) => {
                        let joined =
                            join_route_paths(prefix, local_static.as_deref().unwrap_or("/"));
                        if is_valid_route_path(&joined) {
                            joined
                        } else {
                            for method in &methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_route_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                );
                            }
                            continue;
                        }
                    }
                    Prefix::Dynamic => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            );
                        }
                        continue;
                    }
                    Prefix::Invalid => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            );
                        }
                        continue;
                    }
                    Prefix::Unsupported => {
                        for method in &methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_route_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            );
                        }
                        continue;
                    }
                };
                // Optional segments and wildcards cannot be expressed as an
                // OpenAPI path template; report them instead of emitting the
                // raw Express syntax.
                let template = normalize_path_template(&path);
                if !template.is_expressible() {
                    for method in &methods {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_route_exclusions,
                            *method,
                            &path,
                            REASON_UNSUPPORTED_PATH_TEMPLATE,
                        );
                    }
                    continue;
                }
                for method in &methods {
                    let Some(operation_citation) =
                        select_operation_citation(file, raw, *method, &path)
                    else {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_route_exclusions,
                            *method,
                            &path,
                            REASON_OPERATION_SPAN_CAP,
                        );
                        continue;
                    };
                    if !seen_routes.insert(route_key(*method, &path)) {
                        continue;
                    }
                    let (handler_citation, seeds, seed_unknown) = resolve_handler(
                        file,
                        file_index,
                        raw,
                        handlers,
                        &known_schemas,
                        &operation_citation,
                        &type_index,
                    );
                    routes.push(
                        AdapterRoute::new(
                            *method,
                            path.clone(),
                            Transport::Http,
                            operation_citation,
                            handler_citation,
                        )
                        .with_schema_seeds(seeds, seed_unknown)
                        .with_path_constraints(template.constraints.clone()),
                    );
                }
            }
        }
    }

    exclusions.retain(|exclusion| {
        exclusion.is_test_code()
            || !seen_routes.contains(&route_key(exclusion.method, &exclusion.path))
    });
    exclusions.sort_by(|left, right| {
        (left.path.as_str(), left.reason.as_str(), left.method.rank()).cmp(&(
            right.path.as_str(),
            right.reason.as_str(),
            right.method.rank(),
        ))
    });

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions,
        ..AdapterDiscovery::empty()
    })
}

#[cfg(test)]
mod tests;
