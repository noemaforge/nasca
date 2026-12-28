//! Go adapter for `net/http` (`http.ServeMux`) and `chi` routers.
//!
//! # Scope
//!
//! Go HTTP servers register handlers either on the standard library
//! [`http.ServeMux`] or on a `chi` router:
//!
//! ```go
//! mux := http.NewServeMux()
//! mux.HandleFunc("GET /users/{id}", getUser)
//! mux.Handle("POST /users", createUser)
//! http.HandleFunc("/legacy", legacyHandler) // matches every method
//!
//! r := chi.NewRouter()
//! r.Get("/runs/{id}", getRun)
//! r.Route("/items", func(r chi.Router) {
//!     r.Post("/", createItem)
//! })
//! r.Mount("/api", apiRouter())
//! ```
//!
//! The adapter is a deterministic, std-only lexical scanner over `.go` files
//! (sorted by repo-relative path). It masks comments and string/rune literals
//! with the shared Go lexer before any structural match, so a registration
//! inside a comment, an interpreted string or a raw string never becomes a
//! route. Gin is intentionally not handled: issue #118 scopes the adapter to
//! `net/http` and `chi`.
//!
//! ## Route discovery
//!
//! - **`net/http`:** `mux.HandleFunc(pattern, handler)` and
//!   `mux.Handle(pattern, handler)` on a `http.NewServeMux()` value, plus the
//!   package-level `http.HandleFunc` / `http.Handle` (DefaultServeMux).
//!   Go 1.22 patterns `"GET /users/{id}"`, `"POST /users"` and bare
//!   `"/users/{id}"` are parsed: the method prefix selects one operation, a
//!   method-less pattern is emitted as a single `GET` operation (ServeMux
//!   actually matches every method; one predictable operation per handler is
//!   deliberate, documented in `docs/adapters.mdx`). `{id...}` wildcards and
//!   `{$}` end-of-path markers are reported as
//!   `unsupported_path_template` exclusions, host patterns
//!   (`"example.com/x"`) as `unsupported_path`.
//! - **Constant patterns:** pattern and method arguments are folded through
//!   package-level `const`/`var` string bindings (`"GET "+startPath`,
//!   `RouteDeleteAccount`, `paths.Code`) with `+` concatenation, local
//!   bindings in scope, and constants of imported packages through their
//!   import alias. Folding is bounded and cycle-safe; an expression that
//!   cannot be folded is reported as a `dynamic_url` exclusion, never
//!   silently dropped.
//! - **`chi`:** `r.Get` / `Post` / `Put` / `Patch` / `Delete` / `Head` /
//!   `Options` (the seven standard methods Nasca models; `CONNECT` and
//!   `TRACE` registrations are skipped), `r.Handle(pattern, h)`,
//!   `r.HandleFunc(pattern, h)` and `r.Method("GET", path, h)`.
//!   `r.Route("/prefix", func(r chi.Router) { ... })` nests a prefix,
//!   `r.Group(func(r chi.Router) { ... })` inherits the parent prefix, and
//!   `r.Mount("/prefix", subRouter)` mounts another router.
//! - **Nested prefixes:** same-file closures shadow the outer router; mounts
//!   compose through package-level variables and statically returning router
//!   factories, including across files of one package and through static
//!   imports (`pkg.Router()`, `pkg.SubRouter`). A mount target that cannot be
//!   resolved statically fails closed: its routes are reported as
//!   `mounted_router_unresolved` exclusions (at the known prefix plus a
//!   `<mounted-router-unresolved>` segment) instead of being rooted.
//! - **Receiver validation:** a registration must be called on a router:
//!   a value created by `chi.NewRouter()`/`http.NewServeMux()`, mounted,
//!   carrying a prefix edge, or declared as a router type. A router held in
//!   a struct field (`s.mux.HandleFunc`) is resolved through the struct's
//!   declared field type (including embedded structs and named router
//!   aliases). `cache.Get("/k")` and `r.URL.Query().Get("q")` are not
//!   registrations; a selector that could be a router field but cannot be
//!   resolved is a `router_unresolved` exclusion.
//! - **Path templates:** `{id}` (Go 1.22 and chi), `:id` (gin spelling, not
//!   discovered but normalized if it appears), `{id...}` wildcards are
//!   classified by the shared normalizer (issue #99). Expressible forms stay
//!   as declared; wildcard/optional forms become exclusions.
//! - **Handler citations:** receiver- and binding-aware (issue #152): a
//!   method value (`s.publish`) resolves through the receiver's declared type
//!   to the matching method, never to a same-named method on another type;
//!   bare identifiers resolve as locals/parameters, tracing initializers
//!   through `http.HandlerFunc(h)`/middleware wrappers, call-site arguments,
//!   and multi-value factory returns. Imported selectors search only their
//!   package; inline closures fall back to the operation citation while
//!   their bodies are still analyzed for schema seeds, and unresolved
//!   handlers fall back with `schema_seed_unknown`.
//! - **Operation citations:** the smallest deterministic window (at most 16
//!   lines) around the registration that passes the Go operation anchor
//!   (method and path in the same registration). Registrations that cannot be
//!   anchored within the cap emit `operation_citation_exceeds_span_cap`.
//!
//! ## Handler facts
//!
//! The route task payload has no parameter field, so the adapter can only
//! carry what the payload models: `schema_seeds` (named Go types decoded from
//! the request body or encoded into the response), `nearby_schema_spans`, and
//! `schema_seed_unknown` when a decode/encode target's type cannot be
//! determined. Path parameters come from the path template itself (normalized
//! at assembly), while query parameters (`r.URL.Query().Get("x")`) and headers
//! (`r.Header.Get("X")`) are visible to the agent through the handler
//! citation; they are not drafted by the adapter.
//!
//! ## Shared schema discovery
//!
//! `type X struct { ... }` declarations become `deterministic_static` schemas:
//!
//! - `json:"name,omitempty"` sets the wire name and optionality; `json:"-"`
//!   skips a field; a missing tag keeps the Go field name. Multi-name field
//!   lines emit one property per name (a shared explicit tag is last-wins),
//!   unexported fields are skipped unless a `json` tag names them, and
//!   nested anonymous struct fields select only their own brace-depth-zero
//!   tag so inner tags (including `json:"-"`) never leak onto or drop the
//!   outer field (issue #151).
//! - Pointer fields are nullable and optional when tagged `omitempty`.
//! - Slices/arrays map to `array` with `item_type`, maps to `object`,
//!   `time.Time`/`uuid.UUID` to `string`, `[]byte` to `string`, and named
//!   struct references are kept as `type_name`/`type_refs`.
//! - Embedded structs are inlined when discovered in the same run (their own
//!   property spans win), cycles are cut, and embedded fields with a tag stay
//!   one referenced property.
//! - Schemas are deduplicated by name (sorted file order wins) and sorted by
//!   name. Reachable-only selection happens in App (issue #90).
//!
//! ## Test-code exclusion
//!
//! By default `*_test.go` files and `.go` files under `testdata/` directory
//! segments are skipped and reported as [`AdapterExclusion::test_code`]
//! entries; `DiscoverOptions { include_tests: true }` scans them normally.
//!
//! ## Status symbols and implicit-OK markers
//!
//! `status_symbols(code)` returns the `http.Status*` constant spellings
//! (`http.StatusNotFound`, ...). `implicit_ok_markers()` returns body markers
//! (`w.Write(`, `json.NewEncoder(`, `json.Marshal(`, ...) consulted only for an
//! implicit 200.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, SchemaType, SourceKind, is_valid_route_path};
use crate::io::citation_reader::{
    AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in, strip_comments_in,
};
use crate::io::go_lex::lex_go;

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
const REASON_ROUTER_UNRESOLVED: &str = "router_unresolved";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";
const REASON_UNSUPPORTED_METHOD: &str = "unsupported_method";

const DYNAMIC_PATH: &str = "/<dynamic-url>";
const UNSUPPORTED_PATH: &str = "/<unsupported-path>";
const INVALID_PATH: &str = "/<invalid-url>";
const UNRESOLVED_MOUNT_SEGMENT: &str = "/<mounted-router-unresolved>";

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
];

const IMPLICIT_OK_MARKERS: &[&str] = &[
    "w.Write(",
    "json.NewEncoder(",
    "json.Marshal(",
    "io.WriteString(w,",
    "fmt.Fprint(w,",
    "render.Render(",
    "render.JSON(",
    "render.Respond(",
    "render.RenderList(",
    "pprof.Handler(",
    "pprof.Index",
    "pprof.Profile",
    "pprof.Symbol",
    "pprof.Cmdline",
    "pprof.Trace",
    "expvar.Handler(",
];

/// Go (`net/http`, `chi`) discovery adapter.
#[derive(Debug, Default)]
pub struct GoAdapter;

impl FrameworkAdapter for GoAdapter {
    fn id(&self) -> &'static str {
        "go"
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

    fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        go_status_symbols(code)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        IMPLICIT_OK_MARKERS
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
        if name == "go.mod" {
            if let Ok(content) = fs::read_to_string(&path)
                && go_mod_mentions_chi(&content)
            {
                return true;
            }
        } else if name.ends_with(".go")
            && let Ok(content) = fs::read_to_string(&path)
            && go_source_mentions_router(&content)
        {
            return true;
        }
    }
    false
}

fn go_mod_mentions_chi(content: &str) -> bool {
    content.contains("github.com/go-chi/chi")
}

/// Detection reads import paths from string literals: comments are masked,
/// strings are intentionally kept.
fn go_source_mentions_router(content: &str) -> bool {
    let lexed = lex_go(content);
    lexed.no_comments.contains("net/http") || lexed.no_comments.contains("github.com/go-chi/chi")
}

// ---------------------------------------------------------------------------
// File collection
// ---------------------------------------------------------------------------

type CollectedGoFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_go_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedGoFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_go_repo(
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

fn is_go_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    file_name.ends_with("_test.go") || directories.contains(&"testdata")
}

fn walk_go_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "go: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "go: failed to read directory entry in {}: {err}",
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
                "go: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_go_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && name.ends_with(".go") {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_go_test_path(&rel) {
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
// Line map and citation helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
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

fn trim_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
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

fn is_go_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_go_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Read a Go identifier starting at `idx`, returning `(ident, end)`.
fn ident_at(text: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if !bytes.get(idx).is_some_and(|byte| is_go_ident_start(*byte)) {
        return None;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_go_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((&text[idx..end], end))
}

/// Index of the delimiter closing `open` (`(`/`[`/`{`) in masked text.
fn matching_delim(text: &str, open: usize, open_byte: u8, close_byte: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&open_byte) {
        return None;
    }
    let mut depth = 0usize;
    for (idx, byte) in bytes.iter().enumerate().skip(open) {
        if *byte == open_byte {
            depth += 1;
        } else if *byte == close_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

/// Index of the opening delimiter matching `close` (`)`/`]`/`}`), scanning
/// backwards in masked text.
fn matching_delim_back(text: &str, close: usize, open_byte: u8, close_byte: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(close) != Some(&close_byte) {
        return None;
    }
    let mut depth = 0usize;
    for idx in (0..=close).rev() {
        if bytes[idx] == close_byte {
            depth += 1;
        } else if bytes[idx] == open_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

/// Split `[start, end)` on top-level commas (masked text: no strings or
/// comments to worry about).
fn split_top_level(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let mut i = start;
    while i < end.min(bytes.len()) {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                ranges.push((item, i));
                item = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((item, end));
    ranges
}

/// End of the expression starting at `start`: the next newline or `;` at
/// delimiter depth zero (Go's automatic semicolon insertion is approximated
/// conservatively).
fn expression_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b'\n' | b';' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    i
}

// ---------------------------------------------------------------------------
// Parsed file model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ParamDecl {
    name: String,
    offset: usize,
    type_text: String,
}

#[derive(Debug, Clone)]
struct FuncDecl {
    file: usize,
    name: Option<String>,
    receiver: Option<String>,
    /// Named receiver parameter (`s` in `func (s *Server) routes()`), kept so
    /// selector receivers can resolve the receiver's declared type.
    receiver_param: Option<ParamDecl>,
    params: Vec<ParamDecl>,
    start: usize,
    signature_end: usize,
    body_open: Option<usize>,
    body_close: Option<usize>,
    /// Generic function or method (`func f[T any](...)` /
    /// `func (s *S[T]) m(...)`): handler resolution fails closed.
    generic: bool,
}

#[derive(Debug, Clone)]
struct TopVar {
    name: String,
    offset: usize,
    init: Option<(usize, usize)>,
}

#[derive(Debug, Clone)]
struct BindingEvent {
    offset: usize,
    name: String,
    depth: usize,
    scope_end: usize,
    init: Option<(usize, usize)>,
    /// A plain `=`/compound assignment to an existing binding (as opposed to
    /// a declaration). Writes inherit the target binding's scope.
    is_write: bool,
}

#[derive(Debug, Clone)]
struct ParsedFile {
    rel: String,
    source: String,
    lex: crate::io::go_lex::GoLexed,
    lines: LineMap,
    package: String,
    imports: BTreeMap<String, String>,
    funcs: Vec<FuncDecl>,
    top_vars: Vec<TopVar>,
    /// Package-level `const` specifications (same shape as `var`).
    consts: Vec<TopVar>,
    bindings: Vec<BindingEvent>,
    /// Named struct declarations in this file (fields carry declared types).
    structs: Vec<StructDecl>,
    /// Non-struct `type X ...` declarations: aliases and named types.
    type_aliases: BTreeMap<String, String>,
    /// Names declared as true aliases (`type X = Y`), as opposed to defined
    /// types (`type X Y`).
    true_aliases: BTreeSet<String>,
}

impl ParsedFile {
    fn masked(&self) -> &str {
        &self.lex.masked
    }

    fn citation(&self, start_line: usize, end_line: usize) -> Citation {
        self.lines.citation(&self.rel, start_line, end_line)
    }

    fn line_of(&self, offset: usize) -> usize {
        self.lines.line_index(offset)
    }
}

fn parse_go_file(rel: String, source: String, file_index: usize) -> ParsedFile {
    let lex = lex_go(&source);
    let lines = LineMap::new(&source);
    let package = scan_package(&lex.masked);
    let imports = scan_imports(&lex);
    let funcs = scan_funcs(&lex.masked, file_index);
    let top_vars = scan_top_decls(&lex.masked, "var");
    let consts = scan_top_decls(&lex.masked, "const");
    let mut bindings = scan_bindings(&lex.masked);
    for func in &funcs {
        for param in func.params.iter().chain(func.receiver_param.iter()) {
            if param.name.is_empty() {
                continue;
            }
            bindings.push(BindingEvent {
                offset: param.offset,
                name: param.name.clone(),
                depth: brace_depth_at(&lex.masked, param.offset),
                scope_end: func.body_close.unwrap_or(lex.masked.len()),
                init: None,
                is_write: false,
            });
        }
    }
    bindings.sort_by_key(|event| event.offset);
    apply_plain_write_scopes(&lex.masked, &mut bindings);
    let mut parsed = ParsedFile {
        rel,
        source,
        lex,
        lines,
        package,
        imports,
        funcs,
        top_vars,
        consts,
        bindings,
        structs: Vec::new(),
        type_aliases: BTreeMap::new(),
        true_aliases: BTreeSet::new(),
    };
    let (structs, type_aliases, true_aliases) = scan_structs(file_index, &parsed);
    parsed.structs = structs;
    parsed.type_aliases = type_aliases;
    parsed.true_aliases = true_aliases;
    parsed
}

fn scan_package(masked: &str) -> String {
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < masked.len() {
        if bytes[i..].starts_with(b"package") {
            let after = i + "package".len();
            if masked[..i]
                .chars()
                .next_back()
                .is_none_or(|ch| !is_go_ident_char(ch))
                && masked[after..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
                && let Some((name, _)) = ident_at(masked, skip_ws(masked, after))
            {
                return name.to_owned();
            }
        }
        i += 1;
    }
    String::new()
}

fn is_go_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Brace nesting depth at `offset` in masked text.
fn brace_depth_at(masked: &str, offset: usize) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    for byte in bytes.iter().take(offset.min(bytes.len())) {
        match byte {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

/// Offset of the `}` closing the innermost brace block containing `offset`
/// (or the end of text at top level).
fn enclosing_block_end(masked: &str, offset: usize) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = offset;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Offset where a plain `=`/compound assignment binding at `offset` goes out
/// of scope before target resolution: the close of the enclosing brace block.
/// `apply_plain_write_scopes` then extends unconditional writes to the written
/// binding's own scope.
fn binding_scope_end(masked: &str, offset: usize) -> usize {
    enclosing_block_end(masked, offset)
}

/// A Go assignment writes an existing binding, whose value persists in that
/// variable's scope rather than the assignment's own block. Resolve every
/// unconditional plain write against the target binding and adopt its scope
/// and brace depth, so later uses after the block/case/loop still see the
/// write. Writes directly inside an `if`/`else` branch are conditional (the
/// branch may not run): they stay scoped to their branch so later uses keep
/// the earlier binding instead of citing a value that may never be assigned.
/// A write inside a func literal only propagates when every enclosing literal
/// is invoked synchronously at its site (a plain IIFE): a `defer`/`go` call,
/// a callback passed as an argument, or a stored literal may run later, never,
/// or concurrently, so the write stays local to the literal.
fn apply_plain_write_scopes(masked: &str, bindings: &mut [BindingEvent]) {
    if !bindings.iter().any(|event| event.is_write) {
        return;
    }
    let conditional = conditional_branch_ranges(masked);
    let literals = func_literal_ranges(masked);
    for i in 0..bindings.len() {
        if !bindings[i].is_write {
            continue;
        }
        let offset = bindings[i].offset;
        if conditional
            .iter()
            .any(|&(open, close)| open < offset && offset < close)
        {
            continue;
        }
        if literals.iter().any(|literal| {
            literal.body_open < offset && offset < literal.body_close && !literal.synchronous
        }) {
            continue;
        }
        let name = bindings[i].name.clone();
        let depth = bindings[i].depth;
        let target = bindings[..i]
            .iter()
            .rev()
            .find(|event| {
                event.name == name
                    && event.offset < offset
                    && offset < event.scope_end
                    && event.depth <= depth
            })
            .map(|event| (event.scope_end, event.depth));
        if let Some((scope_end, target_depth)) = target {
            bindings[i].scope_end = scope_end;
            bindings[i].depth = target_depth;
        }
    }
}

/// Brace ranges `(open, close)` of every `if`/`else` body in the file, used to
/// keep writes inside conditional branches branch-local.
fn conditional_branch_ranges(masked: &str) -> Vec<(usize, usize)> {
    let bytes = masked.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_go_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let Some((word, end)) = ident_at(masked, i) else {
            i += 1;
            continue;
        };
        match word {
            "if" => {
                if let Some(open) = find_header_body_open(masked, skip_ws(masked, end))
                    && let Some(close) = matching_delim(masked, open, b'{', b'}')
                {
                    ranges.push((open, close));
                }
                i = end;
            }
            "else" => {
                let after = skip_ws(masked, end);
                if bytes.get(after) == Some(&b'{')
                    && let Some(close) = matching_delim(masked, after, b'{', b'}')
                {
                    ranges.push((after, close));
                    i = close + 1;
                    continue;
                }
                i = end;
            }
            _ => i = end,
        }
    }
    ranges
}

/// A function literal body in masked text. `synchronous` is true only when the
/// literal is immediately invoked (`func() { ... }()`) and is not the operand
/// of `defer`/`go`: only then does its body run before the next statement.
struct FuncLiteralRange {
    body_open: usize,
    body_close: usize,
    synchronous: bool,
}

/// Bodies of func literals in masked text, each flagged as running
/// synchronously at its own site or not. Nested literals are included: a write
/// inside one is only synchronous when every enclosing literal is.
fn func_literal_ranges(masked: &str) -> Vec<FuncLiteralRange> {
    let bytes = masked.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_go_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let Some((word, end)) = ident_at(masked, i) else {
            i += 1;
            continue;
        };
        if word != "func" {
            i = end;
            continue;
        }
        let func_start = i;
        i = end;
        if !func_in_expression_position(masked, func_start) {
            continue;
        }
        let after = skip_ws(masked, end);
        if ident_at(masked, after).is_some() {
            // `func name(...)`: a declaration, not a literal.
            continue;
        }
        if bytes.get(after) == Some(&b'(')
            && let Some(close) = matching_delim(masked, after, b'(', b')')
        {
            let post = skip_ws(masked, close + 1);
            // `func (r T) name(...)` is a method declaration, not a literal.
            if ident_at(masked, post)
                .is_some_and(|(_, name_end)| bytes.get(skip_ws(masked, name_end)) == Some(&b'('))
            {
                i = close + 1;
                continue;
            }
        }
        let Some(body_open) = func_literal_body_open(masked, after) else {
            continue;
        };
        let Some(body_close) = matching_delim(masked, body_open, b'{', b'}') else {
            continue;
        };
        let deferred_or_go = ident_ending_at(masked, skip_ws_back(masked, func_start))
            .is_some_and(|word| word == "defer" || word == "go");
        let after_close = skip_ws(masked, body_close + 1);
        // Go's semicolon insertion ends the statement after a `}` at end of
        // line, so a `(` on the next line cannot invoke this literal.
        let invoked = bytes.get(after_close) == Some(&b'(')
            && !masked[body_close..after_close].contains('\n');
        ranges.push(FuncLiteralRange {
            body_open,
            body_close,
            synchronous: invoked && !deferred_or_go,
        });
    }
    ranges
}

/// Whether the `func` keyword at `offset` starts an expression (a func
/// literal) rather than a declaration or a function type: the preceding token
/// must be able to precede an expression.
fn func_in_expression_position(masked: &str, offset: usize) -> bool {
    let bytes = masked.as_bytes();
    let before = skip_ws_back(masked, offset);
    if before == 0 {
        return true;
    }
    let byte = bytes[before - 1];
    if is_go_ident_byte(byte) {
        return ident_ending_at(masked, before)
            .is_some_and(|word| matches!(word, "return" | "go" | "defer" | "case" | "else"));
    }
    !matches!(byte, b')' | b']' | b'}')
}

/// The identifier ending at `end` in `text`, if one does.
fn ident_ending_at(text: &str, end: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut start = end;
    while start > 0 && is_go_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    (start < end).then(|| &text[start..end])
}

/// Offset of the `{` opening a func literal's body after its signature at
/// `start`, or None when `start` begins a function type (no body). Stops at the
/// end of the expression so a bare `func()` type cannot claim a later block.
fn func_literal_body_open(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' if depth > 0 => depth -= 1,
            b')' | b']' | b',' | b';' | b':' | b'=' | b'\n' | b'}' if depth == 0 => return None,
            b'{' if depth == 0 => {
                // `struct{...}`/`interface{...}` in the return type opens a
                // brace that is not the body.
                if let Some(word) = ident_ending_at(masked, skip_ws_back(masked, i))
                    && matches!(word, "struct" | "interface")
                {
                    i = matching_delim(masked, i, b'{', b'}')? + 1;
                    continue;
                }
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Offset where a declaration binding at `offset` (`:=`, `var`, `const`) goes
/// out of scope. A `:=` in an `if`/`for`/`switch` header (`if h := ...; cond
/// {`) is scoped to that statement's block; a declaration in a `switch`/
/// `select` case-clause body is scoped to its clause; all other declarations
/// end at the close of their enclosing brace block.
fn declaration_scope_end(masked: &str, offset: usize) -> usize {
    control_header_scope_end(masked, offset)
        .or_else(|| case_clause_body_scope_end(masked, offset))
        .unwrap_or_else(|| enclosing_block_end(masked, offset))
}

/// The control keyword starting the statement whose header contains `offset`,
/// skipping `else` prefixes and same-line statement labels (`Loop: for ...`).
fn control_header_keyword(masked: &str, offset: usize) -> Option<(&'static str, usize)> {
    let bytes = masked.as_bytes();
    let offset = offset.min(bytes.len());
    let mut depth = 0usize;
    let mut start = offset;
    while start > 0 {
        let byte = bytes[start - 1];
        match byte {
            b')' | b']' => depth += 1,
            b'(' | b'[' => depth = depth.saturating_sub(1),
            b'\n' if depth == 0 => {
                // A line break directly after a comma continues a multiline
                // LHS list (`if x,\n\th := ...`): keep scanning backwards for
                // the control keyword.
                let mut prev = start - 1;
                while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                if prev == 0 || bytes[prev - 1] != b',' {
                    break;
                }
            }
            b'{' | b'}' | b';' if depth == 0 => break,
            _ => {}
        }
        start -= 1;
    }
    let mut pos = skip_ws(masked, start);
    loop {
        if masked[pos..].starts_with("else") && word_boundary(masked, pos, "else") {
            pos = skip_ws(masked, pos + "else".len());
            continue;
        }
        // Skip same-line statement labels (`Loop: for ...`).
        if let Some((word, end)) = ident_at(masked, pos)
            && !matches!(
                word,
                "if" | "for" | "switch" | "case" | "default" | "select"
            )
        {
            let colon = skip_ws(masked, end);
            if bytes.get(colon) == Some(&b':') && bytes.get(colon + 1) != Some(&b'=') {
                pos = skip_ws(masked, colon + 1);
                continue;
            }
        }
        break;
    }
    let keyword = if masked[pos..].starts_with("if") && word_boundary(masked, pos, "if") {
        "if"
    } else if masked[pos..].starts_with("for") && word_boundary(masked, pos, "for") {
        "for"
    } else if masked[pos..].starts_with("switch") && word_boundary(masked, pos, "switch") {
        "switch"
    } else if masked[pos..].starts_with("case") && word_boundary(masked, pos, "case") {
        "case"
    } else if masked[pos..].starts_with("default") && word_boundary(masked, pos, "default") {
        "default"
    } else {
        return None;
    };
    Some((keyword, pos))
}

fn control_header_scope_end(masked: &str, offset: usize) -> Option<usize> {
    let (keyword, pos) = control_header_keyword(masked, offset)?;
    if matches!(keyword, "case" | "default") {
        // `select`/`switch` case-clause bindings are scoped to their clause.
        return Some(case_clause_scope_end(masked, offset));
    }
    let header_start = skip_ws(masked, pos + keyword.len());
    let body_open = find_header_body_open(masked, header_start)?;
    let body_close = matching_delim(masked, body_open, b'{', b'}')?;
    if keyword == "if" {
        Some(else_chain_end(masked, body_close))
    } else {
        Some(body_close)
    }
}

/// The `{` opening the body of the `if`/`for`/`switch` statement whose header
/// contains `offset` (`None` outside a control header or for `case`/`default`).
fn control_header_body_open(masked: &str, offset: usize) -> Option<usize> {
    let (keyword, pos) = control_header_keyword(masked, offset)?;
    if matches!(keyword, "case" | "default") {
        return None;
    }
    let header_start = skip_ws(masked, pos + keyword.len());
    find_header_body_open(masked, header_start)
}

/// Scope end for a declaration directly inside a `switch`/`select` case-clause
/// body: the next `case`/`default` at the clause's brace level or the closing
/// `}` of the enclosing statement. Returns `None` when `offset` is not directly
/// in a case clause (nested blocks scope on their own).
fn case_clause_body_scope_end(masked: &str, offset: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let offset = offset.min(bytes.len());
    let mut depth = 0usize;
    let mut i = offset;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b'}' => depth += 1,
            b'{' if depth == 0 => {
                let block_open = i;
                let mut clause_seen = false;
                let mut inner = block_open + 1;
                let mut inner_depth = 0usize;
                while inner < offset {
                    match bytes[inner] {
                        b'{' => inner_depth += 1,
                        b'}' => inner_depth = inner_depth.saturating_sub(1),
                        _ => {}
                    }
                    if inner_depth == 0
                        && ((bytes[inner..].starts_with(b"case")
                            && word_boundary(masked, inner, "case"))
                            || (bytes[inner..].starts_with(b"default")
                                && word_boundary(masked, inner, "default")))
                    {
                        clause_seen = true;
                    }
                    inner += 1;
                }
                return clause_seen.then(|| case_clause_scope_end(masked, offset));
            }
            b'{' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// End of a `case`/`default` clause starting at `offset`: the next `case` or
/// `default` at the same brace level, or the closing `}` of the enclosing
/// `select`/`switch`.
fn case_clause_scope_end(masked: &str, offset: usize) -> usize {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = offset.min(bytes.len());
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            _ if depth == 0 => {
                if bytes[i..].starts_with(b"case") && word_boundary(masked, i, "case") {
                    return i;
                }
                if bytes[i..].starts_with(b"default") && word_boundary(masked, i, "default") {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// First `{` at paren/bracket depth zero at or after `start` (the body of a
/// control statement header), skipping brace groups that belong to function
/// literals, composite literals, or inline `struct`/`interface` types.
fn find_header_body_open(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = start.min(bytes.len());
    while i < bytes.len() {
        let byte = bytes[i];
        if depth == 0 {
            match byte {
                b'{' => return Some(i),
                b'}' => return None,
                _ => {}
            }
            if is_go_ident_start(byte) {
                let Some((word, word_end)) = ident_at(masked, i) else {
                    i += 1;
                    continue;
                };
                match word {
                    "func" if word_boundary(masked, i, "func") => {
                        let sig_end = skip_func_signature(masked, i)?;
                        let after = skip_ws(masked, sig_end);
                        if bytes.get(after) == Some(&b'{') {
                            let close = matching_delim(masked, after, b'{', b'}')?;
                            i = close + 1;
                        } else {
                            i = sig_end.max(word_end);
                        }
                        continue;
                    }
                    "struct" | "interface" if word_boundary(masked, i, word) => {
                        let after = skip_ws(masked, word_end);
                        if bytes.get(after) == Some(&b'{') {
                            let close = matching_delim(masked, after, b'{', b'}')?;
                            let after_type = skip_ws(masked, close + 1);
                            if bytes.get(after_type) == Some(&b'{') {
                                let literal_close = matching_delim(masked, after_type, b'{', b'}')?;
                                i = literal_close + 1;
                            } else {
                                i = close + 1;
                            }
                        } else {
                            i = word_end;
                        }
                        continue;
                    }
                    "map" if word_boundary(masked, i, "map") => {
                        if let Some(next) = skip_composite_literal(masked, i) {
                            i = next;
                        } else {
                            i = word_end;
                        }
                        continue;
                    }
                    _ => {
                        i = word_end;
                        continue;
                    }
                }
            }
            if byte == b'['
                && is_type_prefix_position(masked, i)
                && let Some(next) = skip_composite_literal(masked, i)
            {
                i = next;
                continue;
            }
        }
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Whether a `[` at `idx` starts a slice/array type rather than indexing.
fn is_type_prefix_position(masked: &str, idx: usize) -> bool {
    let bytes = masked.as_bytes();
    let mut i = idx.min(bytes.len());
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 {
        return true;
    }
    let prev = bytes[i - 1];
    if is_go_ident_byte(prev) {
        let mut start = i - 1;
        while start > 0 && is_go_ident_byte(bytes[start - 1]) {
            start -= 1;
        }
        let word = &masked[start..i];
        return matches!(
            word,
            "if" | "for"
                | "switch"
                | "range"
                | "else"
                | "case"
                | "return"
                | "go"
                | "defer"
                | "select"
        );
    }
    matches!(
        prev,
        b'(' | b'['
            | b'{'
            | b','
            | b';'
            | b'='
            | b':'
            | b'!'
            | b'&'
            | b'|'
            | b'+'
            | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'^'
            | b'<'
            | b'>'
            | b'~'
    )
}

/// Skip a Go type expression starting at `start`, returning the offset just
/// past it.
fn skip_type_expr(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut i = skip_ws(masked, start);
    loop {
        match bytes.get(i).copied()? {
            b'*' => {
                i = skip_ws(masked, i + 1);
            }
            b'(' => {
                let close = matching_delim(masked, i, b'(', b')')?;
                return Some(close + 1);
            }
            b'[' => {
                let close = matching_delim(masked, i, b'[', b']')?;
                i = skip_ws(masked, close + 1);
            }
            b'<' if bytes.get(i + 1) == Some(&b'-') => {
                i = skip_ws(masked, i + 2);
            }
            _ if masked[i..].starts_with("map") && word_boundary(masked, i, "map") => {
                i = skip_ws(masked, i + 3);
                if bytes.get(i) != Some(&b'[') {
                    return None;
                }
                let close = matching_delim(masked, i, b'[', b']')?;
                i = skip_ws(masked, close + 1);
            }
            _ if masked[i..].starts_with("chan") && word_boundary(masked, i, "chan") => {
                i = skip_ws(masked, i + 4);
                if bytes.get(i) == Some(&b'<') && bytes.get(i + 1) == Some(&b'-') {
                    i = skip_ws(masked, i + 2);
                }
            }
            _ if masked[i..].starts_with("func") && word_boundary(masked, i, "func") => {
                return skip_func_signature(masked, i);
            }
            _ if masked[i..].starts_with("struct") && word_boundary(masked, i, "struct") => {
                let after = skip_ws(masked, i + 6);
                if bytes.get(after) != Some(&b'{') {
                    return None;
                }
                let close = matching_delim(masked, after, b'{', b'}')?;
                return Some(close + 1);
            }
            _ if masked[i..].starts_with("interface") && word_boundary(masked, i, "interface") => {
                let after = skip_ws(masked, i + 9);
                if bytes.get(after) != Some(&b'{') {
                    return None;
                }
                let close = matching_delim(masked, after, b'{', b'}')?;
                return Some(close + 1);
            }
            _ if is_go_ident_start(bytes[i]) => {
                let (_, mut end) = ident_at(masked, i)?;
                loop {
                    let after = skip_ws(masked, end);
                    if bytes.get(after) == Some(&b'.') {
                        let seg = skip_ws(masked, after + 1);
                        let (_, seg_end) = ident_at(masked, seg)?;
                        end = seg_end;
                    } else {
                        break;
                    }
                }
                let after = skip_ws(masked, end);
                if bytes.get(after) == Some(&b'[')
                    && let Some(close) = matching_delim(masked, after, b'[', b']')
                {
                    end = close + 1;
                }
                return Some(end);
            }
            _ => return None,
        }
    }
}

/// End of a Go function type or literal signature (parameters and optional
/// result), not including a following body or composite-literal brace.
fn skip_func_signature(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let after = skip_ws(masked, start + "func".len());
    if bytes.get(after) != Some(&b'(') {
        return None;
    }
    let close = matching_delim(masked, after, b'(', b')')?;
    let end = close + 1;
    let next = skip_ws(masked, end);
    let Some(next_byte) = bytes.get(next).copied() else {
        return Some(end);
    };
    match next_byte {
        b'(' => {
            let result_close = matching_delim(masked, next, b'(', b')')?;
            Some(result_close + 1)
        }
        b'{' | b';' | b',' | b')' | b']' | b'}' => Some(end),
        _ => skip_type_expr(masked, next).map_or(Some(end), Some),
    }
}

/// If a composite literal begins at `start` (an array/slice/map/struct/
/// function type prefix followed by `{...}`), return the offset after its
/// closing brace.
fn skip_composite_literal(masked: &str, start: usize) -> Option<usize> {
    let end = skip_type_expr(masked, start)?;
    let bytes = masked.as_bytes();
    let after = skip_ws(masked, end);
    if bytes.get(after) != Some(&b'{') {
        return None;
    }
    let close = matching_delim(masked, after, b'{', b'}')?;
    Some(close + 1)
}

fn else_chain_end(masked: &str, mut close: usize) -> usize {
    loop {
        let after = skip_ws(masked, close + 1);
        if !(masked[after..].starts_with("else") && word_boundary(masked, after, "else")) {
            return close;
        }
        let mut cursor = skip_ws(masked, after + "else".len());
        if masked[cursor..].starts_with("if") && word_boundary(masked, cursor, "if") {
            cursor = skip_ws(masked, cursor + "if".len());
        }
        let Some(open) = find_header_body_open(masked, cursor) else {
            return close;
        };
        let Some(next_close) = matching_delim(masked, open, b'{', b'}') else {
            return close;
        };
        close = next_close;
    }
}

// ---------------------------------------------------------------------------
// Imports, functions, variables, bindings
// ---------------------------------------------------------------------------

fn scan_imports(lex: &crate::io::go_lex::GoLexed) -> BTreeMap<String, String> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut imports = BTreeMap::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !bytes[i..].starts_with(b"import") {
            i += 1;
            continue;
        }
        let after = i + "import".len();
        if masked[..i]
            .chars()
            .next_back()
            .is_some_and(is_go_ident_char)
            || masked[after..].chars().next().is_some_and(is_go_ident_char)
        {
            i = after;
            continue;
        }
        let mut cursor = skip_ws(masked, after);
        let end = if masked.as_bytes().get(cursor) == Some(&b'(') {
            let close = matching_delim(masked, cursor, b'(', b')').unwrap_or(masked.len());
            cursor += 1;
            close
        } else {
            expression_end(masked, cursor)
        };
        for span in &lex.strings {
            if span.start < cursor || span.start >= end || span.quote != b'"' {
                continue;
            }
            let path = span.content(&lex.no_comments);
            let entry_start = masked[..span.start]
                .rfind(['\n', ';', '(', '\t'])
                .map_or(cursor, |pos| pos + 1);
            let alias_text = masked[entry_start..span.start]
                .trim()
                .trim_end_matches('=')
                .trim();
            let alias_text = alias_text
                .strip_prefix("import")
                .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                .map_or(alias_text, str::trim);
            let alias = if alias_text.is_empty() {
                default_import_alias(path)
            } else {
                alias_text.to_owned()
            };
            imports
                .entry(alias.clone())
                .or_insert_with(|| path.to_owned());
            if alias == "." {
                imports.insert(
                    path.rsplit('/').next().unwrap_or(path).to_owned(),
                    path.to_owned(),
                );
            }
        }
        i = end.saturating_add(1);
    }
    imports
}

fn default_import_alias(path: &str) -> String {
    let mut segments = path.split('/').rev();
    let last = segments.next().unwrap_or(path);
    if last.len() > 1
        && last.starts_with('v')
        && last[1..].bytes().all(|byte| byte.is_ascii_digit())
        && let Some(previous) = segments.next()
    {
        return previous.to_owned();
    }
    last.to_owned()
}

fn scan_funcs(masked: &str, file: usize) -> Vec<FuncDecl> {
    let bytes = masked.as_bytes();
    let mut funcs = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i..].starts_with(b"func") {
            i += 1;
            continue;
        }
        let after = i + "func".len();
        if masked[..i]
            .chars()
            .next_back()
            .is_some_and(is_go_ident_char)
            || masked[after..].chars().next().is_some_and(is_go_ident_char)
        {
            i = after;
            continue;
        }
        if let Some(func) = parse_func_decl(masked, i, file) {
            // Keep scanning inside the body: nested func literals (chi Route
            // closures) declare the router parameters routes use.
            i = func
                .body_open
                .map_or(func.signature_end.max(i + 4), |open| open + 1);
            funcs.push(func);
        } else {
            i = after;
        }
    }
    funcs
}

fn parse_func_decl(masked: &str, start: usize, file: usize) -> Option<FuncDecl> {
    let bytes = masked.as_bytes();
    let mut cursor = skip_ws(masked, start + "func".len());
    let mut receiver = None;
    let mut receiver_param = None;
    let mut name = None;
    let mut params = Vec::new();
    let mut generic = false;
    if bytes.get(cursor) == Some(&b'(') {
        let close = matching_delim(masked, cursor, b'(', b')')?;
        let after = skip_ws(masked, close + 1);
        if let Some((ident, ident_end)) = ident_at(masked, after)
            && masked.as_bytes().get(skip_ws(masked, ident_end)) == Some(&b'(')
        {
            receiver_param = parse_params(masked, cursor).into_iter().next();
            generic = masked[cursor + 1..close].contains('[');
            receiver = receiver_type_name(&masked[cursor + 1..close]);
            name = Some(ident.to_owned());
            cursor = ident_end;
        } else {
            params = parse_params(masked, cursor);
            cursor = close + 1;
        }
    } else if let Some((ident, ident_end)) = ident_at(masked, cursor) {
        name = Some(ident.to_owned());
        cursor = ident_end;
    } else {
        return None;
    }
    if name.is_some() {
        cursor = skip_ws(masked, cursor);
        if bytes.get(cursor) == Some(&b'[') {
            generic = true;
            cursor = matching_delim(masked, cursor, b'[', b']')? + 1;
        }
        cursor = skip_ws(masked, cursor);
        if bytes.get(cursor) == Some(&b'(') {
            params = parse_params(masked, cursor);
            let close = matching_delim(masked, cursor, b'(', b')')?;
            cursor = close + 1;
        }
    }
    // Result list, then the body brace. Go inserts a semicolon at a line end,
    // so a `{` on a later line is not this function's body: `Now func()
    // time.Time` inside a struct is a function *type*, and the next `{` may
    // belong to an unrelated declaration far below.
    let signature_end = skip_ws(masked, cursor);
    let body_open = find_func_body(masked, signature_end);
    if body_open.is_none() && name.is_none() {
        return None;
    }
    let body_close = body_open.and_then(|open| matching_delim(masked, open, b'{', b'}'));
    Some(FuncDecl {
        file,
        name,
        receiver,
        receiver_param,
        params,
        start,
        signature_end: body_open.unwrap_or(cursor),
        body_open,
        body_close,
        generic,
    })
}

fn receiver_type_name(text: &str) -> Option<String> {
    let mut last = None;
    for token in text.split(|ch: char| !(ch.is_alphanumeric() || ch == '_')) {
        if !token.is_empty() {
            last = Some(token.to_owned());
        }
    }
    last
}

/// Offset of the `{` opening a function body at or after `start`, or `None`
/// when a newline (or `;`) at delimiter depth zero comes first: `Now func()
/// time.Time` in a struct is a function type, not a literal with a body.
fn find_func_body(masked: &str, start: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'{' if depth == 0 => return Some(i),
            b'\n' | b';' if depth == 0 => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

#[derive(Debug, Clone)]
struct FieldSpec {
    /// Declared name, or `None` for an unnamed parameter/result type.
    name: Option<String>,
    offset: usize,
    type_text: String,
}

/// Parse a Go parameter or result list (the text between `(` and `)`) into
/// field specs, preserving unnamed types and expanding grouped named fields
/// (`a, b http.Handler` -> two fields sharing `http.Handler`).
fn parse_field_specs(masked: &str, start: usize, end: usize) -> Vec<FieldSpec> {
    let bytes = masked.as_bytes();
    let mut specs = Vec::new();
    let mut pending: Vec<(String, usize)> = Vec::new();
    let flush_pending_as_types =
        |specs: &mut Vec<FieldSpec>, pending: &mut Vec<(String, usize)>| {
            for (name, offset) in pending.drain(..) {
                specs.push(FieldSpec {
                    name: None,
                    offset,
                    type_text: name,
                });
            }
        };
    for (seg_start, seg_end) in split_top_level(masked, start, end) {
        let (seg_start, seg_end) = trim_range(masked, seg_start, seg_end);
        if seg_start >= seg_end {
            continue;
        }
        let mut classified = false;
        let first_byte = bytes[seg_start];
        if !matches!(first_byte, b'*' | b'[' | b'(' | b'&' | b'.')
            && let Some((ident, ident_end)) = ident_at(masked, seg_start)
            && ident_end <= seg_end
        {
            let is_type_keyword = matches!(ident, "map" | "chan" | "func" | "struct" | "interface");
            let immediate = bytes.get(ident_end).copied();
            let qualified_or_generic = immediate == Some(b'.') || immediate == Some(b'[');
            if !is_type_keyword && !qualified_or_generic {
                let after = skip_ws(masked, ident_end);
                if after >= seg_end {
                    // A bare identifier is either a pending name (when a
                    // later segment carries the type) or an unnamed type.
                    pending.push((ident.to_owned(), seg_start));
                    classified = true;
                } else {
                    let type_text = masked[after..seg_end].trim().to_owned();
                    if !type_text.is_empty() {
                        for (pname, poffset) in pending.drain(..) {
                            specs.push(FieldSpec {
                                name: Some(pname),
                                offset: poffset,
                                type_text: type_text.clone(),
                            });
                        }
                        specs.push(FieldSpec {
                            name: Some(ident.to_owned()),
                            offset: seg_start,
                            type_text,
                        });
                        classified = true;
                    }
                }
            }
        }
        if !classified {
            flush_pending_as_types(&mut specs, &mut pending);
            specs.push(FieldSpec {
                name: None,
                offset: seg_start,
                type_text: masked[seg_start..seg_end].trim().to_owned(),
            });
        }
    }
    flush_pending_as_types(&mut specs, &mut pending);
    specs
}

fn parse_params(masked: &str, open: usize) -> Vec<ParamDecl> {
    let Some(close) = matching_delim(masked, open, b'(', b')') else {
        return Vec::new();
    };
    parse_field_specs(masked, open + 1, close)
        .into_iter()
        .map(|spec| ParamDecl {
            name: spec.name.unwrap_or_default(),
            offset: spec.offset,
            type_text: spec.type_text,
        })
        .collect()
}

/// Package-level `var` or `const` specifications (`keyword` is `"var"` or
/// `"const"`), including parenthesized blocks.
fn scan_top_decls(masked: &str, keyword: &str) -> Vec<TopVar> {
    let bytes = masked.as_bytes();
    let keyword_len = keyword.len();
    let mut vars = Vec::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0
            && bytes[i..].starts_with(keyword.as_bytes())
            && masked[..i]
                .chars()
                .next_back()
                .is_none_or(|ch| !is_go_ident_char(ch))
            && masked[i + keyword_len..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_whitespace() || ch == '(')
        {
            let mut cursor = skip_ws(masked, i + keyword_len);
            if bytes.get(cursor) == Some(&b'(') {
                let close = matching_delim(masked, cursor, b'(', b')').unwrap_or(masked.len());
                cursor += 1;
                while cursor < close {
                    let line_end = masked[cursor..close]
                        .find('\n')
                        .map_or(close, |offset| cursor + offset);
                    if let Some(var) = parse_var_spec(masked, cursor, line_end) {
                        vars.push(var);
                    }
                    cursor = line_end + 1;
                }
                i = close + 1;
                continue;
            }
            let end = expression_end(masked, cursor);
            if let Some(var) = parse_var_spec(masked, cursor, end) {
                vars.push(var);
            }
            i = end.saturating_add(1);
            continue;
        }
        i += 1;
    }
    vars
}

fn parse_var_spec(masked: &str, start: usize, end: usize) -> Option<TopVar> {
    let cursor = skip_ws(masked, start);
    let (name, name_end) = ident_at(masked, cursor)?;
    if name_end > end {
        return None;
    }
    let mut i = name_end;
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 && bytes.get(i + 1) != Some(&b'=') => {
                // Do not skip whitespace here: a string initializer is masked
                // to spaces, so the range must start right after `=` for the
                // source-based constant evaluator to see the literal. Every
                // consumer trims its own view of the range.
                let init_start = i + 1;
                return Some(TopVar {
                    name: name.to_owned(),
                    offset: cursor,
                    init: (init_start < end).then_some((init_start, end)),
                });
            }
            _ => {}
        }
        i += 1;
    }
    Some(TopVar {
        name: name.to_owned(),
        offset: cursor,
        init: None,
    })
}

fn scan_bindings(masked: &str) -> Vec<BindingEvent> {
    let bytes = masked.as_bytes();
    let mut events = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_go_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let Some((name, end)) = ident_at(masked, i) else {
            i += 1;
            continue;
        };
        if name == "var" || name == "const" {
            // Declarations without an initializer (`var p string`) still
            // shadow outer names, so every declared name is recorded.
            let mut cursor = skip_ws(masked, end);
            if bytes.get(cursor) == Some(&b'(') {
                let close = matching_delim(masked, cursor, b'(', b')').unwrap_or(masked.len());
                cursor += 1;
                while cursor < close {
                    let line_end = masked[cursor..close]
                        .find('\n')
                        .map_or(close, |offset| cursor + offset);
                    events.extend(decl_spec_bindings(masked, cursor, line_end));
                    cursor = line_end + 1;
                }
                i = close + 1;
            } else {
                let decl_end = expression_end(masked, cursor);
                events.extend(decl_spec_bindings(masked, cursor, decl_end));
                i = decl_end.max(end);
            }
            continue;
        }
        if matches!(
            name,
            "func"
                | "type"
                | "package"
                | "import"
                | "return"
                | "if"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "go"
                | "defer"
                | "struct"
                | "interface"
                | "map"
                | "chan"
                | "select"
        ) {
            i = end;
            continue;
        }
        let after = skip_ws(masked, end);
        if let Some(op_len) = compound_assign_len(masked, after) {
            // `p += "/v1"` is a write: record it with no evaluable
            // initializer so a later use fails closed instead of reusing the
            // value before the write.
            let init_end = expression_end(masked, after + op_len);
            for (offset, lhs_name) in assignment_lhs_names(masked, after) {
                events.push(BindingEvent {
                    offset,
                    name: lhs_name,
                    depth: brace_depth_at(masked, offset),
                    scope_end: binding_scope_end(masked, offset),
                    init: None,
                    is_write: true,
                });
            }
            i = init_end.max(end);
            continue;
        }
        let init_start = if masked[after..].starts_with(":=") {
            Some(after + 2)
        } else if bytes.get(after) == Some(&b'=') && bytes.get(after + 1) != Some(&b'=') {
            Some(after + 1)
        } else {
            None
        };
        if let Some(init_start) = init_start {
            let is_declaration = masked[after..].starts_with(":=");
            // A control header without a `;` separator (`for _, v := range xs
            // {`) would otherwise treat the body `{` as part of the
            // initializer and skip every binding inside the body: stop the
            // initializer at the body and resume scanning inside it.
            let mut init_end = expression_end(masked, init_start);
            let mut resume = None;
            if let Some(body_open) = control_header_body_open(masked, after)
                && init_end > body_open
            {
                init_end = body_open;
                resume = Some(body_open + 1);
            }
            // Keep the raw range: string initializers are masked to spaces and
            // consumers trim against the source.
            let init = (init_start < init_end).then_some((init_start, init_end));
            // `p, err := build()` declares every name before the operator;
            // each shares the same initializer range. Selector/pointer targets
            // on the same LHS (`h, s.handler = ...`) are skipped without
            // dropping the other declared names.
            for (offset, lhs_name) in assignment_lhs_names(masked, after) {
                events.push(BindingEvent {
                    offset,
                    name: lhs_name,
                    depth: brace_depth_at(masked, offset),
                    scope_end: if is_declaration {
                        declaration_scope_end(masked, offset)
                    } else {
                        binding_scope_end(masked, offset)
                    },
                    init,
                    is_write: !is_declaration,
                });
            }
            i = resume.unwrap_or(init_end.max(end));
            continue;
        }
        i = end;
    }
    events
}

/// Length of a Go compound assignment operator at `idx` (`+=`, `<<=`, ...).
fn compound_assign_len(masked: &str, idx: usize) -> Option<usize> {
    [
        "<<=", ">>=", "&^=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    ]
    .iter()
    .find(|op| masked[idx..].starts_with(**op))
    .map(|op| op.len())
}

/// Simple identifier names on the LHS of the assignment operator at
/// `op_offset` (`h, s.handler = ...` -> `h`). Selector, pointer, and index
/// targets are writes to existing values, not bindings.
fn assignment_lhs_names(masked: &str, op_offset: usize) -> Vec<(usize, String)> {
    let bytes = masked.as_bytes();
    let mut end = op_offset.min(bytes.len());
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    let mut depth = 0usize;
    while start > 0 {
        let byte = bytes[start - 1];
        match byte {
            b')' | b']' => depth += 1,
            b'(' | b'[' => depth = depth.saturating_sub(1),
            b'\n' if depth == 0 => {
                // A line break directly after a comma continues the LHS list
                // (`h,\n\ts.handler = ...`): keep scanning backwards.
                let mut prev = start - 1;
                while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                if prev == 0 || bytes[prev - 1] != b',' {
                    break;
                }
            }
            b'{' | b'}' | b';' if depth == 0 => break,
            _ => {}
        }
        start -= 1;
    }
    let mut lhs_start = skip_ws(masked, start);
    loop {
        if masked[lhs_start..].starts_with("else") && word_boundary(masked, lhs_start, "else") {
            lhs_start = skip_ws(masked, lhs_start + "else".len());
            continue;
        }
        if let Some((word, word_end)) = ident_at(masked, lhs_start) {
            let after_word = skip_ws(masked, word_end);
            if bytes.get(after_word) == Some(&b':') && bytes.get(after_word + 1) != Some(&b'=') {
                lhs_start = skip_ws(masked, after_word + 1);
                continue;
            }
            if word == "case" && after_word > word_end {
                // A same-line clause declaration (`case 1: h := ...`): skip
                // the clause expression and its terminating colon. A receive
                // clause (`case x := <-ch:`) has no colon before the operator,
                // so `x` stays as the LHS name.
                let mut depth = 0usize;
                let mut cursor = after_word;
                let mut colon = None;
                while cursor < end {
                    match bytes[cursor] {
                        b'(' | b'[' | b'{' => depth += 1,
                        b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                        b':' if depth == 0 && bytes.get(cursor + 1) != Some(&b'=') => {
                            colon = Some(cursor);
                            break;
                        }
                        _ => {}
                    }
                    cursor += 1;
                }
                lhs_start = skip_ws(masked, colon.map_or(after_word, |pos| pos + 1));
                continue;
            }
            if matches!(word, "if" | "for" | "switch" | "select") && after_word > word_end {
                lhs_start = after_word;
                continue;
            }
        }
        break;
    }
    let mut names = Vec::new();
    for (seg_start, seg_end) in split_top_level(masked, lhs_start, end) {
        let (seg_start, seg_end) = trim_range(masked, seg_start, seg_end);
        if seg_start >= seg_end {
            continue;
        }
        if let Some((name, name_end)) = ident_at(masked, seg_start)
            && name_end == seg_end
        {
            names.push((seg_start, name.to_owned()));
        }
    }
    names
}

/// Binding events for one `var`/`const` specification: every declared name
/// shares the spec's initializer range (or none).
fn decl_spec_bindings(masked: &str, start: usize, end: usize) -> Vec<BindingEvent> {
    let mut events = Vec::new();
    let mut cursor = skip_ws(masked, start);
    let mut names: Vec<(usize, String)> = Vec::new();
    while let Some((name, name_end)) = ident_at(masked, cursor) {
        names.push((cursor, name.to_owned()));
        let after = skip_ws(masked, name_end);
        if masked.as_bytes().get(after) == Some(&b',') {
            cursor = skip_ws(masked, after + 1);
            continue;
        }
        cursor = after;
        break;
    }
    if names.is_empty() {
        return events;
    }
    let bytes = masked.as_bytes();
    let mut depth = 0usize;
    let mut init = None;
    let mut i = cursor;
    while i < end {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 && bytes.get(i + 1) != Some(&b'=') => {
                init = (i + 1 < end).then_some((i + 1, end));
                break;
            }
            _ => {}
        }
        i += 1;
    }
    for (offset, name) in names {
        events.push(BindingEvent {
            offset,
            name,
            depth: brace_depth_at(masked, offset),
            scope_end: declaration_scope_end(masked, offset),
            init,
            is_write: false,
        });
    }
    events
}

// ---------------------------------------------------------------------------
// Call scanning
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReceiverExpr {
    /// Base identifier of the receiver expression (`s` in `s.mux.Handle`).
    base: String,
    /// Selector fields applied to the base, in source order (`s.mux.r` ->
    /// `["mux", "r"]`, each with its own offset).
    fields: Vec<(String, usize)>,
}

#[derive(Debug, Clone)]
struct GoCall {
    callee: String,
    receiver: Option<ReceiverExpr>,
    dot: usize,
    open: usize,
    close: usize,
    args: Vec<(usize, usize)>,
}

impl GoCall {
    fn arg(&self, index: usize) -> Option<(usize, usize)> {
        self.args.get(index).copied()
    }
}

fn scan_calls(masked: &str) -> Vec<GoCall> {
    let bytes = masked.as_bytes();
    let mut calls = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'.' {
            i += 1;
            continue;
        }
        let name_start = skip_ws(masked, i + 1);
        let Some((callee, name_end)) = ident_at(masked, name_start) else {
            i += 1;
            continue;
        };
        let open = skip_ws(masked, name_end);
        if bytes.get(open) != Some(&b'(') {
            i = name_end;
            continue;
        }
        let Some(close) = matching_delim(masked, open, b'(', b')') else {
            i = name_end;
            continue;
        };
        calls.push(GoCall {
            callee: callee.to_owned(),
            receiver: receiver_before(masked, i),
            dot: i,
            open,
            close,
            args: split_top_level(masked, open + 1, close),
        });
        i = open + 1;
    }
    calls
}

/// Receiver expression ending before `dot`: `r.Get` -> base `r`,
/// `s.mux.HandleFunc` -> base `s` with field `mux`, `r.With(mw).Get` -> base
/// `r` (the middleware call chain is skipped).
fn receiver_before(masked: &str, dot: usize) -> Option<ReceiverExpr> {
    let bytes = masked.as_bytes();
    let mut i = dot;
    let mut fields: Vec<(String, usize)> = Vec::new();
    loop {
        i = skip_ws_back(masked, i);
        if i == 0 {
            return None;
        }
        if bytes[i - 1] == b')' {
            let open = matching_delim_back(masked, i - 1, b'(', b')')?;
            let callee_end = skip_ws_back(masked, open);
            let callee_start = {
                let mut start = callee_end;
                while start > 0 && is_go_ident_byte(bytes[start - 1]) {
                    start -= 1;
                }
                start
            };
            if callee_start == callee_end {
                return None;
            }
            let before = skip_ws_back(masked, callee_start);
            if before > 0 && bytes[before - 1] == b'.' {
                i = before - 1;
                continue;
            }
            // A plain function call has no receiver binding.
            return None;
        }
        let end = i;
        let mut start = i;
        while start > 0 && is_go_ident_byte(bytes[start - 1]) {
            start -= 1;
        }
        if start == end {
            return None;
        }
        if start > 0 && bytes[start - 1] == b'.' {
            // Selector segment: keep it and keep walking towards the base.
            fields.push((masked[start..end].to_owned(), start));
            i = start - 1;
            continue;
        }
        fields.reverse();
        return Some(ReceiverExpr {
            base: masked[start..end].to_owned(),
            fields,
        });
    }
}

// ---------------------------------------------------------------------------
// Router graph: bindings, mounts and composed prefixes
// ---------------------------------------------------------------------------

/// Identity of one router binding: a variable, parameter or package-level
/// value declared at a byte offset in a file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct BindingId {
    file: usize,
    offset: usize,
    name: String,
}

impl BindingId {
    fn new(file: usize, offset: usize, name: impl Into<String>) -> Self {
        Self {
            file,
            offset,
            name: name.into(),
        }
    }
}

/// What a router expression statically resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RouterTarget {
    /// An existing router binding.
    Node(BindingId),
    /// A freshly created router (`chi.NewRouter()`, `http.NewServeMux()`)
    /// with no routes registered inside the expression itself.
    Fresh,
    /// Not statically resolvable.
    Unresolved,
}

/// What a registration call's receiver statically resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReceiverOutcome {
    /// A router binding (variable, parameter, or struct field).
    Router(BindingId),
    /// Definitely not a router receiver (method call, non-router type, ...):
    /// not a registration and not an exclusion.
    NotRouter,
    /// A selector that could be a router field but cannot be resolved:
    /// reported fail-closed as a `router_unresolved` exclusion.
    Unresolved,
}

#[derive(Debug, Clone, Default)]
struct RouterInfo {
    /// Incoming prefix edges `(parent router, mount prefix)`.
    edges: Vec<(BindingId, String)>,
    /// Created as a router and never mounted under another one.
    is_root: bool,
    /// Referenced as a mount target (so it must never be rooted implicitly).
    targeted: bool,
    /// Mount prefixes that could not be resolved for this router.
    unresolved_mounts: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
struct PrefixOutcome {
    prefixes: BTreeSet<String>,
    fail_closed: bool,
}

struct RouterGraph<'a> {
    files: &'a [ParsedFile],
    module_path: Option<String>,
    parent: HashMap<BindingId, BindingId>,
    info: HashMap<BindingId, RouterInfo>,
    applied: HashSet<BindingId>,
    factory_memo: HashMap<(usize, usize), RouterTarget>,
    prefix_memo: HashMap<BindingId, PrefixOutcome>,
    prefix_visiting: HashSet<BindingId>,
    budget: usize,
    /// Mounts that could not be resolved, at their known prefix.
    unresolved_mount_exclusions: BTreeSet<String>,
    /// Route prefixes whose path argument was dynamic or invalid.
    dynamic_prefix_exclusions: Vec<(BindingId, String, &'static str)>,
    /// Prefixes dropped by the per-router or global expansion cap, with the
    /// stable exclusion reason.
    prefix_limit_exclusions: BTreeSet<(String, &'static str)>,
}

const MAX_ROUTER_DEPTH: usize = 8;
const MAX_PREFIXES_PER_ROUTER: usize = 16;
const PREFIX_BUDGET: usize = 4096;

/// Prefix budget for this process (a test hook can lower it).
fn prefix_budget() -> usize {
    #[cfg(test)]
    {
        if let Some(budget) = TEST_PREFIX_BUDGET.with(std::cell::Cell::get) {
            return budget;
        }
    }
    PREFIX_BUDGET
}

#[cfg(test)]
thread_local! {
    static TEST_PREFIX_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

impl<'a> RouterGraph<'a> {
    fn new(files: &'a [ParsedFile], module_path: Option<String>) -> Self {
        Self {
            files,
            module_path,
            parent: HashMap::new(),
            info: HashMap::new(),
            applied: HashSet::new(),
            factory_memo: HashMap::new(),
            prefix_memo: HashMap::new(),
            prefix_visiting: HashSet::new(),
            budget: prefix_budget(),
            unresolved_mount_exclusions: BTreeSet::new(),
            dynamic_prefix_exclusions: Vec::new(),
            prefix_limit_exclusions: BTreeSet::new(),
        }
    }

    fn find(&mut self, id: &BindingId) -> BindingId {
        let mut current = id.clone();
        let mut path = Vec::new();
        while let Some(next) = self.parent.get(&current) {
            if next == &current {
                break;
            }
            path.push(current.clone());
            current = next.clone();
        }
        for node in path {
            self.parent.insert(node, current.clone());
        }
        current
    }

    fn union(&mut self, left: &BindingId, right: &BindingId) -> BindingId {
        let left_root = self.find(left);
        let right_root = self.find(right);
        if left_root == right_root {
            return right_root;
        }
        self.parent.insert(left_root.clone(), right_root.clone());
        let old = self.info.remove(&left_root).unwrap_or_default();
        let merged = self.info.entry(right_root.clone()).or_default();
        merged.edges.extend(old.edges);
        merged.is_root |= old.is_root;
        merged.targeted |= old.targeted;
        merged.unresolved_mounts.extend(old.unresolved_mounts);
        right_root
    }

    fn ensure(&mut self, id: &BindingId) -> BindingId {
        let root = self.find(id);
        self.info.entry(root.clone()).or_default();
        root
    }

    /// Resolve a simple identifier at `use_offset` to its binding, searching
    /// the enclosing function first, then the file, then the package.
    fn resolve_binding(&mut self, file: usize, name: &str, use_offset: usize) -> Option<BindingId> {
        let parsed = &self.files[file];
        let use_depth = brace_depth_at(parsed.masked(), use_offset);
        let local = parsed
            .bindings
            .iter()
            .filter(|event| {
                event.name == name
                    && event.offset <= use_offset
                    && use_offset < event.scope_end
                    && event.depth <= use_depth
            })
            .max_by_key(|event| event.offset);
        if let Some(event) = local {
            return Some(BindingId::new(file, event.offset, name));
        }
        if let Some(var) = parsed.top_vars.iter().find(|var| var.name == name) {
            return Some(BindingId::new(file, var.offset, name));
        }
        let dir = parent_dir(&parsed.rel);
        for (other_file, other) in self.files.iter().enumerate() {
            if other_file == file
                || parent_dir(&other.rel) != dir
                || other.package != parsed.package
            {
                continue;
            }
            if let Some(var) = other.top_vars.iter().find(|var| var.name == name) {
                return Some(BindingId::new(other_file, var.offset, name));
            }
        }
        None
    }

    /// Apply every static initializer once: aliases union their routers and
    /// router constructors mark a root.
    fn apply_all_inits(&mut self) {
        let mut inits: Vec<(BindingId, usize, usize)> = Vec::new();
        for (file_index, file) in self.files.iter().enumerate() {
            for event in &file.bindings {
                if let Some((start, end)) = event.init {
                    inits.push((
                        BindingId::new(file_index, event.offset, &event.name),
                        start,
                        end,
                    ));
                }
            }
            for var in &file.top_vars {
                if let Some((start, end)) = var.init {
                    inits.push((
                        BindingId::new(file_index, var.offset, &var.name),
                        start,
                        end,
                    ));
                }
            }
        }
        inits.sort_by(|left, right| left.0.cmp(&right.0));
        for (binding, start, end) in inits {
            self.apply_init(&binding, start, end);
        }
    }

    fn apply_init(&mut self, binding: &BindingId, start: usize, end: usize) {
        if !self.applied.insert(binding.clone()) {
            return;
        }
        let target = self.resolve_router_expr(binding.file, start, end, 0, &mut HashSet::new());
        match target {
            RouterTarget::Node(node) => {
                self.union(binding, &node);
            }
            RouterTarget::Fresh => {
                let root = self.ensure(binding);
                self.info.entry(root).or_default().is_root = true;
            }
            RouterTarget::Unresolved => {}
        }
    }

    /// Static resolution of a router expression.
    fn resolve_router_expr(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        if depth > MAX_ROUTER_DEPTH {
            return RouterTarget::Unresolved;
        }
        let masked = self.files[file].masked().to_owned();
        let (start, end) = trim_range(&masked, start, end);
        if start >= end {
            return RouterTarget::Unresolved;
        }
        let mut text = masked[start..end].trim();
        while text.starts_with('(') && text.ends_with(')') {
            text = text[1..text.len() - 1].trim();
        }
        if text.starts_with("func") {
            return RouterTarget::Unresolved;
        }
        if let Some(rest) = text.strip_prefix('&') {
            let offset = end - rest.len();
            return self.resolve_router_expr(file, offset, end, depth + 1, visiting);
        }
        let bytes = text.as_bytes();
        let Some((first, first_end)) = ident_at(text, 0) else {
            return RouterTarget::Unresolved;
        };
        let after_first = skip_ws(text, first_end);
        if bytes.get(after_first) == Some(&b'.') {
            let second_start = skip_ws(text, after_first + 1);
            let Some((second, second_end)) = ident_at(text, second_start) else {
                return RouterTarget::Unresolved;
            };
            let after_second = skip_ws(text, second_end);
            let is_call = bytes.get(after_second) == Some(&b'(');
            if first == "chi" && second == "NewRouter" {
                return RouterTarget::Fresh;
            }
            if first == "http" && matches!(second, "NewServeMux" | "DefaultServeMux") {
                return RouterTarget::Fresh;
            }
            if matches!(second, "With" | "Group") && is_call {
                return self
                    .resolve_binding(file, first, start)
                    .map_or(RouterTarget::Unresolved, RouterTarget::Node);
            }
            if is_call {
                let dir = self.import_dir(file, first);
                if let Some(dir) = dir {
                    return self.resolve_package_member(&dir, second, depth + 1, visiting);
                }
                return RouterTarget::Unresolved;
            }
            let dir = self.import_dir(file, first);
            if let Some(dir) = dir {
                return self.resolve_package_member(&dir, second, depth + 1, visiting);
            }
            return RouterTarget::Unresolved;
        }
        if bytes.get(after_first) == Some(&b'(') {
            // Local function call: `NewRouter()`.
            let func = self.files[file]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(first) && func.receiver.is_none())
                .cloned();
            if let Some(func) = func {
                return self.analyze_function(&func, depth + 1, visiting);
            }
            return RouterTarget::Unresolved;
        }
        self.resolve_binding(file, first, start)
            .map_or(RouterTarget::Unresolved, RouterTarget::Node)
    }

    /// Directory (repo-relative, `.` for the root) an import alias refers to.
    fn import_dir(&self, file: usize, alias: &str) -> Option<String> {
        let import_path = self.files[file].imports.get(alias)?;
        self.dir_for_import_path(import_path)
    }

    fn dir_for_import_path(&self, import_path: &str) -> Option<String> {
        dir_for_import_path(self.files, self.module_path.as_deref(), import_path)
    }

    fn resolve_package_member(
        &mut self,
        dir: &str,
        name: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        if depth > MAX_ROUTER_DEPTH {
            return RouterTarget::Unresolved;
        }
        let files: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| parent_dir(&file.rel) == dir)
            .map(|(index, _)| index)
            .collect();
        for file_index in &files {
            if let Some(var) = self.files[*file_index]
                .top_vars
                .iter()
                .find(|var| var.name == name)
            {
                return RouterTarget::Node(BindingId::new(*file_index, var.offset, name));
            }
        }
        for file_index in &files {
            if let Some(func) = self.files[*file_index]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(name) && func.receiver.is_none())
            {
                return self.analyze_function(&func.clone(), depth + 1, visiting);
            }
        }
        RouterTarget::Unresolved
    }

    /// Resolve what a factory function statically returns.
    fn analyze_function(
        &mut self,
        func: &FuncDecl,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        let key = (func.file, func.start);
        if let Some(target) = self.factory_memo.get(&key) {
            return target.clone();
        }
        if !visiting.insert(key) {
            return RouterTarget::Unresolved;
        }
        let target = self.compute_function_return(func, depth, visiting);
        visiting.remove(&key);
        self.factory_memo.insert(key, target.clone());
        target
    }

    fn compute_function_return(
        &mut self,
        func: &FuncDecl,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> RouterTarget {
        let (Some(open), Some(close)) = (func.body_open, func.body_close) else {
            return RouterTarget::Unresolved;
        };
        let masked = self.files[func.file].masked().to_owned();
        let body = &masked[open + 1..close];
        let mut results: Vec<RouterTarget> = Vec::new();
        let mut i = 0usize;
        while let Some(offset) = body[i..].find("return") {
            let start = i + offset;
            if !word_boundary(body, start, "return") {
                i = start + "return".len();
                continue;
            }
            let expr_start = skip_ws(body, start + "return".len());
            if expr_start >= body.len() || body.as_bytes()[expr_start] == b'\n' {
                i = expr_start;
                continue;
            }
            let expr_end = expression_end(body, expr_start);
            results.push(self.resolve_router_expr(
                func.file,
                open + 1 + expr_start,
                open + 1 + expr_end,
                depth + 1,
                visiting,
            ));
            i = expr_end;
        }
        results.dedup();
        match results.as_slice() {
            [target] => target.clone(),
            _ => RouterTarget::Unresolved,
        }
    }

    /// Process Route/Group closures and Mount calls into prefix edges.
    fn prepare_prefix_calls(&mut self, calls: &[Vec<GoCall>]) {
        for (file_index, file_calls) in calls.iter().enumerate() {
            for call in file_calls {
                let lower = call.callee.to_ascii_lowercase();
                match lower.as_str() {
                    "route" | "group" => {
                        let Some(receiver) = call.receiver.as_ref() else {
                            continue;
                        };
                        let (parent, receiver_unresolved) = match self.resolve_receiver(
                            file_index,
                            receiver,
                            call.open,
                            &call.callee,
                        ) {
                            ReceiverOutcome::Router(binding) => (Some(binding), false),
                            ReceiverOutcome::Unresolved => (None, true),
                            ReceiverOutcome::NotRouter => continue,
                        };
                        let (prefix, prefix_resolved) = if lower == "group" {
                            (String::new(), true)
                        } else {
                            match call.arg(0) {
                                Some((start, end)) => {
                                    let arg =
                                        ConstResolver::new(self.files, self.module_path.as_deref())
                                            .eval_arg(file_index, start, end);
                                    match arg {
                                        StaticArg::Static(value) => {
                                            (normalize_prefix(&value), true)
                                        }
                                        StaticArg::Dynamic => {
                                            if let Some(parent) = &parent {
                                                self.dynamic_prefix_exclusions.push((
                                                    parent.clone(),
                                                    DYNAMIC_PATH.to_owned(),
                                                    REASON_DYNAMIC_URL,
                                                ));
                                            }
                                            (DYNAMIC_PATH.to_owned(), false)
                                        }
                                        StaticArg::Invalid => {
                                            if let Some(parent) = &parent {
                                                self.dynamic_prefix_exclusions.push((
                                                    parent.clone(),
                                                    INVALID_PATH.to_owned(),
                                                    REASON_INVALID_URL,
                                                ));
                                            }
                                            (INVALID_PATH.to_owned(), false)
                                        }
                                        StaticArg::Missing => (String::new(), true),
                                    }
                                }
                                None => (String::new(), true),
                            }
                        };
                        let closure_index = usize::from(lower == "route");
                        let callback = call
                            .arg(closure_index)
                            .and_then(|(start, end)| self.callback_param(file_index, start, end));
                        match (prefix_resolved && !receiver_unresolved, callback) {
                            (true, Some((param_name, param_offset))) => {
                                let child = BindingId::new(file_index, param_offset, param_name);
                                let parent = parent.expect("resolved receiver");
                                let parent_root = self.ensure(&parent);
                                let child_root = self.ensure(&child);
                                self.info
                                    .entry(child_root)
                                    .or_default()
                                    .edges
                                    .push((parent_root, prefix));
                            }
                            (true, None) => {
                                // The callback cannot be resolved: report the
                                // nested router instead of rooting its routes.
                                let known = parent
                                    .as_ref()
                                    .map_or(String::new(), |parent| self.known_prefix(parent));
                                self.unresolved_mount_exclusions.insert(join_prefix(
                                    &join_prefix(&known, &prefix),
                                    UNRESOLVED_MOUNT_SEGMENT,
                                ));
                            }
                            (false, Some((param_name, param_offset))) => {
                                // Dynamic prefix or unresolved receiver: the
                                // closure's routes must not be served at the root.
                                let child = BindingId::new(file_index, param_offset, param_name);
                                let child_root = self.ensure(&child);
                                self.info.entry(child_root).or_default().targeted = true;
                            }
                            (false, None) => {
                                if receiver_unresolved {
                                    self.unresolved_mount_exclusions
                                        .insert(join_prefix(&prefix, UNRESOLVED_MOUNT_SEGMENT));
                                }
                            }
                        }
                    }
                    "mount" => {
                        let Some(receiver) = call.receiver.as_ref() else {
                            continue;
                        };
                        let (parent, receiver_unresolved) = match self.resolve_receiver(
                            file_index,
                            receiver,
                            call.open,
                            &call.callee,
                        ) {
                            ReceiverOutcome::Router(binding) => (Some(binding), false),
                            ReceiverOutcome::Unresolved => (None, true),
                            ReceiverOutcome::NotRouter => continue,
                        };
                        let (prefix, prefix_resolved) =
                            call.arg(0).map_or((String::new(), true), |(start, end)| {
                                let arg =
                                    ConstResolver::new(self.files, self.module_path.as_deref())
                                        .eval_arg(file_index, start, end);
                                match arg {
                                    StaticArg::Static(value) => (normalize_prefix(&value), true),
                                    StaticArg::Dynamic => (DYNAMIC_PATH.to_owned(), false),
                                    StaticArg::Invalid => (INVALID_PATH.to_owned(), false),
                                    StaticArg::Missing => (String::new(), true),
                                }
                            });
                        let target_range = call.arg(1);
                        let target =
                            target_range.map_or(RouterTarget::Unresolved, |(start, end)| {
                                // A selector target (`s.r`) resolves through the
                                // struct field so the mount edge is created
                                // instead of rooting the field's routes.
                                if let Some(binding) =
                                    self.resolve_selector_binding(file_index, start, end)
                                {
                                    return RouterTarget::Node(binding);
                                }
                                self.resolve_router_expr(
                                    file_index,
                                    start,
                                    end,
                                    0,
                                    &mut HashSet::new(),
                                )
                            });
                        // Whatever the expression statically contains must not
                        // also be served at the root: mark every reachable
                        // router binding as a mount target, even when the mount
                        // itself stays unresolved (fail closed).
                        if let Some((start, end)) = target_range {
                            let mut possible = BTreeSet::new();
                            self.collect_bindings(
                                file_index,
                                start,
                                end,
                                0,
                                &mut HashSet::new(),
                                &mut possible,
                            );
                            for binding in possible {
                                let root = self.ensure(&binding);
                                self.info.entry(root).or_default().targeted = true;
                            }
                        }
                        if !prefix_resolved {
                            // A dynamic/invalid mount prefix is never used as a
                            // literal route prefix; report it at the known
                            // parent prefix and keep the target fail-closed.
                            let known = parent
                                .as_ref()
                                .map_or(String::new(), |parent| self.known_prefix(parent));
                            self.unresolved_mount_exclusions
                                .insert(join_prefix(&known, UNRESOLVED_MOUNT_SEGMENT));
                            continue;
                        }
                        if receiver_unresolved {
                            let known = parent
                                .as_ref()
                                .map_or(String::new(), |parent| self.known_prefix(parent));
                            self.unresolved_mount_exclusions.insert(join_prefix(
                                &join_prefix(&known, &prefix),
                                UNRESOLVED_MOUNT_SEGMENT,
                            ));
                            continue;
                        }
                        match target {
                            RouterTarget::Node(node) => {
                                let node_root = self.ensure(&node);
                                if let Some(parent) = &parent {
                                    let parent_root = self.ensure(parent);
                                    self.info
                                        .entry(node_root.clone())
                                        .or_default()
                                        .edges
                                        .push((parent_root, prefix));
                                } else {
                                    self.unresolved_mount_exclusions
                                        .insert(join_prefix(&prefix, UNRESOLVED_MOUNT_SEGMENT));
                                }
                                self.info.entry(node_root).or_default().targeted = true;
                            }
                            RouterTarget::Fresh => {}
                            RouterTarget::Unresolved => {
                                let known = parent
                                    .as_ref()
                                    .map_or(String::new(), |parent| self.known_prefix(parent));
                                let mount_path = join_prefix(&known, &prefix);
                                self.unresolved_mount_exclusions
                                    .insert(join_prefix(&mount_path, UNRESOLVED_MOUNT_SEGMENT));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Router parameter of a `Route`/`Group` callback: an inline
    /// `func(r chi.Router) { ... }` literal or a named callback function.
    fn callback_param(&mut self, file: usize, start: usize, end: usize) -> Option<(String, usize)> {
        if let Some(param) = closure_param(self.files[file].masked(), start, end) {
            return Some(param);
        }
        let func = self.resolve_callback_func(file, start, end)?;
        func.params
            .first()
            .filter(|param| !param.name.is_empty())
            .map(|param| (param.name.clone(), param.offset))
    }

    /// Resolve a callback argument (`apiRoutes`, `api.Routes`, `s.routes`) to
    /// its function declaration.
    fn resolve_callback_func(&mut self, file: usize, start: usize, end: usize) -> Option<FuncDecl> {
        let masked = self.files[file].masked().to_owned();
        let (start, end) = trim_range(&masked, start, end);
        let text = &masked[start..end];
        let (name, name_start) = trailing_ident(text)?;
        let head = text[..name_start].trim().trim_end_matches('.').trim();
        if !head.is_empty()
            && let Some((alias, _)) = trailing_ident(head)
            && self.files[file].imports.contains_key(&alias)
            && let Some(dir) = self.import_dir(file, &alias)
            && let Some(func) = self.find_package_func(&dir, &name)
        {
            return Some(func);
        }
        if let Some(func) = self.files[file]
            .funcs
            .iter()
            .find(|func| func.name.as_deref() == Some(&name))
        {
            return Some(func.clone());
        }
        let dir = parent_dir(&self.files[file].rel);
        self.find_package_func(&dir, &name)
    }

    fn find_package_func(&self, dir: &str, name: &str) -> Option<FuncDecl> {
        self.files
            .iter()
            .filter(|file| parent_dir(&file.rel) == dir)
            .flat_map(|file| file.funcs.iter())
            .find(|func| func.name.as_deref() == Some(name))
            .cloned()
    }

    /// Whether a receiver binding really is a router: it was created as one,
    /// is mounted somewhere, has a resolved prefix edge, or its declared type
    /// names chi/http router types. `cache.Get(...)` and
    /// `r.URL.Query().Get(...)` fail this check and are not registrations.
    fn binding_is_router(&mut self, binding: &BindingId) -> bool {
        let root = self.find(binding);
        if let Some(info) = self.info.get(&root)
            && (info.is_root || info.targeted || !info.edges.is_empty())
        {
            return true;
        }
        self.binding_type_mentions_router(binding)
    }

    fn binding_type_mentions_router(&self, binding: &BindingId) -> bool {
        let file = &self.files[binding.file];
        for func in &file.funcs {
            for param in func.params.iter().chain(func.receiver_param.iter()) {
                if param.offset == binding.offset
                    && self.type_mentions_router(binding.file, &param.type_text, 0)
                {
                    return true;
                }
            }
        }
        // A struct-field binding (`s.mux`): the declared field type decides.
        for struct_decl in &file.structs {
            for field in &struct_decl.fields {
                if field
                    .names
                    .iter()
                    .any(|(name, offset)| *offset == binding.offset && name == &binding.name)
                    && self.type_mentions_router(binding.file, &field.type_text, 0)
                {
                    return true;
                }
            }
        }
        // Only the binding's own declaration statement counts: a router
        // variable on a nearby line must not leak router-ness onto an
        // unrelated binding. Multi-line declarations continue while a
        // delimiter is still open.
        let start = file.line_of(binding.offset);
        let lines = &file.lines.lines;
        let mut depth = 0i64;
        let mut end = start;
        while end < lines.len() {
            let line = &lines[end];
            if mentions_router_type(line) {
                return true;
            }
            for byte in line.bytes() {
                match byte {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth -= 1,
                    _ => {}
                }
            }
            if depth <= 0 {
                break;
            }
            end += 1;
        }
        false
    }

    /// Files of the same package (same directory and package clause), the
    /// binding's own file first.
    fn package_file_indices(&self, file: usize) -> Vec<usize> {
        let dir = parent_dir(&self.files[file].rel);
        let package = self.files[file].package.clone();
        let mut indices: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, other)| parent_dir(&other.rel) == dir && other.package == package)
            .map(|(index, _)| index)
            .collect();
        if let Some(position) = indices.iter().position(|index| *index == file) {
            indices.swap(0, position);
        }
        indices
    }

    fn find_struct_in_package(&self, file: usize, name: &str) -> Option<&StructDecl> {
        for index in self.package_file_indices(file) {
            if let Some(decl) = self.files[index]
                .structs
                .iter()
                .find(|decl| decl.name == name)
            {
                return Some(decl);
            }
        }
        None
    }

    fn find_type_alias(&self, file: usize, name: &str) -> Option<(usize, &str)> {
        for index in self.package_file_indices(file) {
            if let Some(alias) = self.files[index].type_aliases.get(name) {
                return Some((index, alias.as_str()));
            }
        }
        None
    }

    /// Follow `type X = Y` / `type X Y` aliases to a same-package struct name.
    fn resolve_struct_name(&self, file: usize, name: &str, depth: usize) -> Option<String> {
        if depth > MAX_ROUTER_DEPTH {
            return None;
        }
        if self.find_struct_in_package(file, name).is_some() {
            return Some(name.to_owned());
        }
        let (alias_file, alias) = self.find_type_alias(file, name)?;
        if alias.contains('.') {
            return None;
        }
        let next = leading_type_name(alias)?;
        if next == name {
            return None;
        }
        self.resolve_struct_name(alias_file, &next, depth + 1)
    }

    /// Field of `type_name` (or a promoted field of one of its embedded
    /// structs), with the binding identity of the field declaration.
    fn struct_field_type(
        &self,
        file: usize,
        type_name: &str,
        field: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, String)>,
    ) -> Option<(String, BindingId)> {
        if depth > MAX_ROUTER_DEPTH {
            return None;
        }
        let type_name = self.resolve_struct_name(file, type_name, depth)?;
        let decl = self.find_struct_in_package(file, &type_name)?;
        let key = (decl.file, decl.name.clone());
        if !visiting.insert(key.clone()) {
            return None;
        }
        let mut found = None;
        for raw in &decl.fields {
            if let Some((name, offset)) = raw.names.iter().find(|(name, _)| name == field) {
                found = Some((
                    raw.type_text.clone(),
                    BindingId::new(decl.file, *offset, name.clone()),
                ));
                break;
            }
        }
        if found.is_none() {
            for raw in &decl.fields {
                if !raw.names.is_empty() {
                    continue;
                }
                let Some(base) = leading_type_name(&raw.type_text) else {
                    continue;
                };
                if let Some(hit) = self.struct_field_type(file, &base, field, depth + 1, visiting) {
                    found = Some(hit);
                    break;
                }
            }
        }
        visiting.remove(&key);
        found
    }

    fn struct_has_method(&self, file: usize, type_name: &str, method: &str) -> bool {
        let Some(type_name) = self.resolve_struct_name(file, type_name, 0) else {
            return false;
        };
        self.package_file_indices(file).into_iter().any(|index| {
            self.files[index].funcs.iter().any(|func| {
                func.name.as_deref() == Some(method)
                    && func.receiver.as_deref() == Some(type_name.as_str())
            })
        })
    }

    /// Whether a Go type expression names a router, directly or through a
    /// same-package alias / named type / embedded router.
    fn type_mentions_router(&self, file: usize, text: &str, depth: usize) -> bool {
        if depth > MAX_ROUTER_DEPTH {
            return false;
        }
        if mentions_router_type(text) {
            return true;
        }
        let Some(name) = leading_type_name(text) else {
            return false;
        };
        if let Some((alias_file, alias)) = self.find_type_alias(file, &name)
            && alias != text
            && self.type_mentions_router(alias_file, alias, depth + 1)
        {
            return true;
        }
        if let Some(decl) = self.find_struct_in_package(file, &name) {
            for raw in &decl.fields {
                if raw.names.is_empty()
                    && self.type_mentions_router(file, &raw.type_text, depth + 1)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Declared type of a binding: parameter/receiver type, composite-literal
    /// initializer (`s := &Server{...}`), or a plain `var s *Server` line.
    fn binding_declared_type(&self, binding: &BindingId) -> Option<String> {
        let file = &self.files[binding.file];
        for func in &file.funcs {
            for param in func.params.iter().chain(func.receiver_param.iter()) {
                if param.offset == binding.offset {
                    return Some(param.type_text.clone());
                }
            }
        }
        if let Some(event) = file
            .bindings
            .iter()
            .find(|event| event.offset == binding.offset)
            && let Some((start, _end)) = event.init
            && let Some(name) = leading_composite_type(file.masked(), start)
        {
            return Some(name);
        }
        if let Some(var) = file
            .top_vars
            .iter()
            .find(|var| var.offset == binding.offset)
            && let Some((start, _end)) = var.init
            && let Some(name) = leading_composite_type(file.masked(), start)
        {
            return Some(name);
        }
        line_declared_type(file, binding.offset)
    }

    /// Resolve a call receiver, including struct-field selectors such as
    /// `s.mux`. A selector that could name a router field but cannot be
    /// resolved is [`ReceiverOutcome::Unresolved`], never silently dropped.
    /// `callee` decides what "could name a router" means: router-specific
    /// calls (`Handle`, `HandleFunc`, `Method`, `Route`, `Mount`, `Group`)
    /// fail closed on an uninspectable type, while `Get`/`Post`/... stay
    /// quiet so `r.URL.Query().Get("q")` is not reported.
    fn resolve_receiver(
        &mut self,
        file: usize,
        receiver: &ReceiverExpr,
        use_offset: usize,
        callee: &str,
    ) -> ReceiverOutcome {
        let router_specific = matches!(
            callee.to_ascii_lowercase().as_str(),
            "handle" | "handlefunc" | "method" | "methodfunc" | "route" | "mount" | "group"
        );
        let uninspectable = || {
            if router_specific {
                ReceiverOutcome::Unresolved
            } else {
                ReceiverOutcome::NotRouter
            }
        };
        let base = self.resolve_binding(file, &receiver.base, use_offset);
        // `http.DefaultServeMux.HandleFunc(...)` registers on the standard
        // library's root mux. `http` must not be shadowed by a local binding.
        if receiver.base == "http"
            && base.is_none()
            && receiver.fields.len() == 1
            && receiver.fields[0].0 == "DefaultServeMux"
        {
            return ReceiverOutcome::Router(BindingId::new(
                file,
                receiver.fields[0].1,
                "http.DefaultServeMux",
            ));
        }
        if receiver.fields.is_empty() {
            return match base {
                Some(binding) if self.binding_is_router(&binding) => {
                    ReceiverOutcome::Router(binding)
                }
                _ => ReceiverOutcome::NotRouter,
            };
        }
        let Some(base_binding) = base else {
            return uninspectable();
        };
        let Some(base_type) = self.binding_declared_type(&base_binding) else {
            return uninspectable();
        };
        let mut current_type = base_type;
        for (index, (field, _offset)) in receiver.fields.iter().enumerate() {
            let Some(type_name) = unqualified_type_name(&current_type) else {
                // A selector on an interface or imported type: not a router
                // field we can inspect (`r.URL`, `r.Header`, `s.Mux` from
                // another package).
                return uninspectable();
            };
            let Some(struct_name) = self.resolve_struct_name(file, &type_name, 0) else {
                // Unknown or cyclic alias: fail closed for router calls.
                return uninspectable();
            };
            match self.struct_field_type(file, &struct_name, field, 0, &mut HashSet::new()) {
                Some((field_type, field_binding)) => {
                    if index + 1 == receiver.fields.len() {
                        if self.type_mentions_router(file, &field_type, 0) {
                            return ReceiverOutcome::Router(field_binding);
                        }
                        // A field whose type comes from an unscanned package
                        // (`custom.Router`) cannot be inspected: fail closed
                        // for router-specific calls, stay quiet otherwise.
                        if router_specific && field_type.contains('.') {
                            return ReceiverOutcome::Unresolved;
                        }
                        return ReceiverOutcome::NotRouter;
                    }
                    current_type = field_type;
                }
                None => {
                    if self.struct_has_method(file, &struct_name, field) {
                        return ReceiverOutcome::NotRouter;
                    }
                    return uninspectable();
                }
            }
        }
        ReceiverOutcome::NotRouter
    }

    /// Parse a bare selector expression (`s.r`, `a.b.c`) into a receiver, or
    /// `None` when it has calls, indexing or other non-selector parts.
    fn receiver_expr_from_range(
        &self,
        file: usize,
        start: usize,
        end: usize,
    ) -> Option<ReceiverExpr> {
        let masked = self.files[file].masked();
        let (mut start, end) = trim_range(masked, start, end);
        if masked.as_bytes().get(start) == Some(&b'&') {
            start = skip_ws(masked, start + 1);
        }
        let (base, base_end) = ident_at(masked, start)?;
        let mut fields = Vec::new();
        let mut cursor = base_end;
        loop {
            let dot = skip_ws(masked, cursor);
            if dot >= end {
                break;
            }
            if masked.as_bytes().get(dot) != Some(&b'.') {
                return None;
            }
            let field_start = skip_ws(masked, dot + 1);
            let (field, field_end) = ident_at(masked, field_start)?;
            let after = skip_ws(masked, field_end);
            if after < end && masked.as_bytes().get(after) == Some(&b'(') {
                return None;
            }
            fields.push((field.to_owned(), field_start));
            cursor = field_end;
        }
        if fields.is_empty() || skip_ws(masked, cursor) < end {
            return None;
        }
        Some(ReceiverExpr {
            base: base.to_owned(),
            fields,
        })
    }

    /// Router binding named by a mount-target selector (`s.r`), when the
    /// struct field resolves.
    fn resolve_selector_binding(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
    ) -> Option<BindingId> {
        let expr = self.receiver_expr_from_range(file, start, end)?;
        match self.resolve_receiver(file, &expr, start, "mount") {
            ReceiverOutcome::Router(binding) => Some(binding),
            _ => None,
        }
    }

    /// First known prefix of a router, for exclusion paths.
    fn known_prefix(&mut self, binding: &BindingId) -> String {
        self.prefixes(binding)
            .prefixes
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    fn prefixes(&mut self, binding: &BindingId) -> PrefixOutcome {
        let root = self.find(binding);
        if let Some(outcome) = self.prefix_memo.get(&root) {
            return outcome.clone();
        }
        if !self.prefix_visiting.insert(root.clone()) {
            return PrefixOutcome {
                prefixes: BTreeSet::new(),
                fail_closed: true,
            };
        }
        let outcome = self.compute_prefixes(&root);
        self.prefix_visiting.remove(&root);
        self.prefix_memo.insert(root, outcome.clone());
        outcome
    }

    fn compute_prefixes(&mut self, root: &BindingId) -> PrefixOutcome {
        let info = self.info.get(root).cloned().unwrap_or_default();
        if info.edges.is_empty() {
            if info.targeted {
                return PrefixOutcome {
                    prefixes: BTreeSet::new(),
                    fail_closed: true,
                };
            }
            let mut prefixes = BTreeSet::new();
            prefixes.insert(String::new());
            return PrefixOutcome {
                prefixes,
                fail_closed: false,
            };
        }
        let mut prefixes = BTreeSet::new();
        let mut fail_closed = false;
        for (parent, prefix) in &info.edges {
            let parent_outcome = self.prefixes(parent);
            if parent_outcome.fail_closed || parent_outcome.prefixes.is_empty() {
                fail_closed = true;
                continue;
            }
            for parent_prefix in parent_outcome.prefixes {
                if prefixes.len() >= MAX_PREFIXES_PER_ROUTER || self.budget == 0 {
                    let reason = if prefixes.len() >= MAX_PREFIXES_PER_ROUTER {
                        "mount_prefix_limit_exceeded"
                    } else {
                        "mount_prefix_budget_exhausted"
                    };
                    self.prefix_limit_exclusions
                        .insert((join_prefix(&parent_prefix, prefix), reason));
                    fail_closed = true;
                    break;
                }
                if prefixes.insert(join_prefix(&parent_prefix, prefix)) {
                    self.budget = self.budget.saturating_sub(1);
                }
            }
        }
        if prefixes.is_empty() {
            fail_closed = true;
        }
        PrefixOutcome {
            prefixes,
            fail_closed,
        }
    }
}

/// Router-ish Go type spellings used to validate a call receiver.
fn mentions_router_type(text: &str) -> bool {
    [
        "chi.Router",
        "chi.Mux",
        "http.ServeMux",
        "http.Router",
        "*chi.Mux",
        "*http.ServeMux",
    ]
    .iter()
    .any(|spelling| text.contains(spelling))
}

/// Type name that belongs to the current package: a qualified type
/// (`http.ResponseWriter`, `pkg.Model`) is an imported type we cannot inspect
/// structurally.
fn unqualified_type_name(text: &str) -> Option<String> {
    if text.contains('.') {
        return None;
    }
    leading_type_name(text)
}

/// Type written directly after an identifier on its line (`var s *Server`, or
/// `s *Server` inside a `var (...)` block). `None` for initializers, selectors
/// and comma-separated declarations.
fn line_declared_type(file: &ParsedFile, offset: usize) -> Option<String> {
    let masked = file.masked();
    let line_end = masked[offset..]
        .find('\n')
        .map_or(masked.len(), |index| offset + index);
    let (_name, name_end) = ident_at(masked, offset)?;
    if name_end > line_end {
        return None;
    }
    let rest = masked[name_end..line_end].trim();
    if rest.is_empty() || rest.starts_with(['=', ':', '.', ',', ')']) {
        return None;
    }
    Some(rest.to_owned())
}

fn word_boundary(text: &str, start: usize, word: &str) -> bool {
    let end = start + word.len();
    text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_go_ident_char(ch))
        && text[end..]
            .chars()
            .next()
            .is_none_or(|ch| !is_go_ident_char(ch))
}

fn parent_dir(rel: &str) -> String {
    rel.rsplit_once('/').map_or(".", |(dir, _)| dir).to_owned()
}

/// Repo-relative directory an import path refers to: the `go.mod` module
/// prefix is stripped exactly, otherwise a unique repo-directory suffix match
/// is accepted.
fn dir_for_import_path(
    files: &[ParsedFile],
    module_path: Option<&str>,
    import_path: &str,
) -> Option<String> {
    if let Some(module) = module_path {
        if import_path == module {
            return Some(".".to_owned());
        }
        if let Some(rest) = import_path.strip_prefix(&format!("{module}/")) {
            return Some(rest.trim_end_matches('/').to_owned());
        }
    }
    let mut candidates: Vec<String> = files
        .iter()
        .map(|file| parent_dir(&file.rel))
        .filter(|dir| {
            dir != "."
                && (import_path == dir
                    || import_path.ends_with(&format!("/{dir}"))
                    || dir.ends_with(import_path))
        })
        .collect();
    candidates.sort();
    candidates.dedup();
    match candidates.len() {
        1 => candidates.pop(),
        _ => None,
    }
}

fn normalize_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim();
    if trimmed == "/" || trimmed.is_empty() {
        return String::new();
    }
    trimmed.trim_end_matches('/').to_owned()
}

fn join_prefix(prefix: &str, mount: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    let mount = mount.trim_matches('/');
    match (prefix.is_empty(), mount.is_empty()) {
        (true, true) => String::new(),
        (true, false) => format!("/{mount}"),
        (false, true) => prefix.to_owned(),
        (false, false) => format!("{prefix}/{mount}"),
    }
}

fn join_route_paths(prefix: &str, path: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    let path = path.trim_start_matches('/');
    if path.is_empty() {
        return if prefix.is_empty() {
            "/".to_owned()
        } else {
            format!("{prefix}/")
        };
    }
    if prefix.is_empty() {
        format!("/{path}")
    } else {
        format!("{prefix}/{path}")
    }
}

/// First parameter of a `func(r chi.Router) { ... }` closure argument.
fn closure_param(masked: &str, start: usize, end: usize) -> Option<(String, usize)> {
    let (start, end) = trim_range(masked, start, end);
    if !masked[start..end].starts_with("func") {
        return None;
    }
    let after = skip_ws(masked, start + "func".len());
    if masked.as_bytes().get(after) != Some(&b'(') {
        return None;
    }
    let params = parse_params(masked, after);
    params
        .into_iter()
        .next()
        .filter(|param| !param.name.is_empty())
        .map(|param| (param.name, param.offset))
}

// ---------------------------------------------------------------------------
// Path arguments and route registration classification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum StaticArg {
    Static(String),
    Dynamic,
    Invalid,
    Missing,
}

/// Bounded, cycle-safe folding of Go string constant expressions.
///
/// Resolves string literals, package-level `const`/`var` bindings (same file,
/// then same package), local bindings in scope, `pkg.Name` through an import
/// alias, and `+` concatenation. Anything else is unresolvable and is
/// reported by the caller as a `dynamic_url` exclusion rather than dropped.
struct ConstResolver<'a> {
    files: &'a [ParsedFile],
    module_path: Option<&'a str>,
}

const MAX_CONST_DEPTH: usize = 8;

impl<'a> ConstResolver<'a> {
    fn new(files: &'a [ParsedFile], module_path: Option<&'a str>) -> Self {
        Self { files, module_path }
    }

    fn eval_arg(&self, file: usize, start: usize, end: usize) -> StaticArg {
        let mut visiting = HashSet::new();
        if let Some(value) = self.eval(file, start, end, 0, &mut visiting) {
            return StaticArg::Static(value);
        }
        self.classify_failure(file, start, end)
    }

    /// Keep the historical distinction between a dynamic expression and a
    /// non-string one (a bare number) when folding fails.
    fn classify_failure(&self, file: usize, start: usize, end: usize) -> StaticArg {
        let parsed = &self.files[file];
        let masked = parsed.masked();
        // Trim the source: a masked string literal is all spaces and would be
        // trimmed away, losing the argument.
        let (start, end) = trim_range(&parsed.source, start, end);
        if start >= end {
            return StaticArg::Missing;
        }
        let text = &masked[start..end];
        if text.contains('+')
            || text.contains('(')
            || text.chars().any(|ch| ch.is_ascii_alphabetic())
            || parsed
                .lex
                .strings
                .iter()
                .any(|span| span.start >= start && span.start < end)
        {
            StaticArg::Dynamic
        } else {
            StaticArg::Invalid
        }
    }

    fn eval(
        &self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        if depth > MAX_CONST_DEPTH {
            return None;
        }
        let parsed = &self.files[file];
        let masked = parsed.masked();
        // Trim against the source (not the masked text): masked string
        // literals are spaces and would be trimmed away entirely.
        let (mut start, mut end) = trim_range(&parsed.source, start, end);
        while start < end
            && masked.as_bytes()[start] == b'('
            && matching_delim(masked, start, b'(', b')') == Some(end - 1)
        {
            let (inner_start, inner_end) = trim_range(&parsed.source, start + 1, end - 1);
            start = inner_start;
            end = inner_end;
        }
        if start >= end {
            return None;
        }
        let parts = split_on_top_level_plus(masked, start, end);
        if parts.len() > 1 {
            let mut value = String::new();
            for (part_start, part_end) in parts {
                value.push_str(&self.eval(file, part_start, part_end, depth + 1, visiting)?);
            }
            return Some(value);
        }
        if let Some((literal, after)) = go_string_at(&parsed.source, start) {
            return (after == end).then(|| literal.to_owned());
        }
        let (first, first_end) = ident_at(masked, start)?;
        let after = skip_ws(masked, first_end);
        if after >= end {
            return self.resolve_ident(file, first, start, depth, visiting);
        }
        if masked.as_bytes().get(after) == Some(&b'.') {
            let (second, second_end) = ident_at(masked, skip_ws(masked, after + 1))?;
            if skip_ws(masked, second_end) < end {
                return None;
            }
            return self.resolve_dotted(file, first, second, start, depth, visiting);
        }
        None
    }

    /// Identifier in scope at `use_offset`: the latest local declaration
    /// shadows package-level names, exactly like Go.
    fn resolve_ident(
        &self,
        file: usize,
        name: &str,
        use_offset: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        let parsed = &self.files[file];
        let use_depth = brace_depth_at(parsed.masked(), use_offset);
        let local = parsed
            .bindings
            .iter()
            .filter(|event| {
                event.name == name
                    && event.offset <= use_offset
                    && use_offset < event.scope_end
                    && event.depth <= use_depth
            })
            .max_by_key(|event| event.offset);
        if let Some(event) = local {
            // An intervening declaration/assignment of the same name (for
            // example `if cond { p = "/b" }`) may have executed even though
            // its block is closed at the use: the selected value would be
            // stale, so fail closed instead of emitting a wrong route.
            if parsed.bindings.iter().any(|later| {
                later.name == name && event.offset < later.offset && later.offset <= use_offset
            }) {
                return None;
            }
            let (start, end) = event.init?;
            return self.eval_guarded(file, start, end, depth, visiting);
        }
        self.resolve_package_binding(file, name, depth, visiting)
    }

    fn resolve_package_binding(
        &self,
        file: usize,
        name: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        let dir = parent_dir(&self.files[file].rel);
        let package = self.files[file].package.clone();
        let mut candidates = vec![file];
        for (index, other) in self.files.iter().enumerate() {
            if index != file && parent_dir(&other.rel) == dir && other.package == package {
                candidates.push(index);
            }
        }
        let mut found: Option<(usize, usize, usize)> = None;
        for index in candidates {
            let parsed = &self.files[index];
            for binding in parsed.consts.iter().chain(parsed.top_vars.iter()) {
                if binding.name != name {
                    continue;
                }
                // A declaration without an evaluable initializer (or two
                // declarations, e.g. behind different build tags) is
                // ambiguous: fail closed instead of taking the first.
                let (start, end) = binding.init?;
                if found.is_some() {
                    return None;
                }
                found = Some((index, start, end));
            }
        }
        let (index, start, end) = found?;
        self.eval_guarded(index, start, end, depth, visiting)
    }

    /// `pkg.Name` where `pkg` is an import alias of another scanned package.
    fn resolve_dotted(
        &self,
        file: usize,
        first: &str,
        second: &str,
        use_offset: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        // A local binding with the same name shadows the import.
        let use_depth = brace_depth_at(self.files[file].masked(), use_offset);
        if self.files[file].bindings.iter().any(|event| {
            event.name == first
                && event.offset <= use_offset
                && use_offset < event.scope_end
                && event.depth <= use_depth
        }) {
            return None;
        }
        let import_path = self.files[file].imports.get(first)?;
        let dir = dir_for_import_path(self.files, self.module_path, import_path)?;
        let mut found: Option<(usize, usize, usize)> = None;
        for (index, other) in self.files.iter().enumerate() {
            if parent_dir(&other.rel) != dir {
                continue;
            }
            for binding in other.consts.iter().chain(other.top_vars.iter()) {
                if binding.name != second {
                    continue;
                }
                let (start, end) = binding.init?;
                if found.is_some() {
                    return None;
                }
                found = Some((index, start, end));
            }
        }
        let (index, start, end) = found?;
        self.eval_guarded(index, start, end, depth, visiting)
    }

    fn eval_guarded(
        &self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        if !visiting.insert((file, start)) {
            return None;
        }
        let value = self.eval(file, start, end, depth, visiting);
        visiting.remove(&(file, start));
        value
    }
}

/// Split `[start, end)` on top-level `+` (masked text: strings are blank).
fn split_on_top_level_plus(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let mut i = start;
    while i < end.min(bytes.len()) {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'+' if depth == 0 => {
                ranges.push((item, i));
                item = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((item, end));
    ranges
}

fn go_string_at(source: &str, idx: usize) -> Option<(&str, usize)> {
    use crate::io::go_lex::go_string_literal_at;
    go_string_literal_at(source, idx)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathArg {
    Static(String),
    Dynamic,
    Unsupported,
    Invalid,
    Missing,
}

#[derive(Debug, Clone)]
struct Registration {
    methods: Vec<Method>,
    path: PathArg,
    handler: Option<(usize, usize)>,
    /// Statically evaluated method token that Nasca does not model
    /// (`MethodFunc("LINK", ...)`): reported as `unsupported_method`.
    unsupported_method: Option<String>,
}

fn method_from_token(token: &str) -> Option<Method> {
    match token.to_ascii_uppercase().as_str() {
        "GET" => Some(Method::Get),
        "POST" => Some(Method::Post),
        "PUT" => Some(Method::Put),
        "PATCH" => Some(Method::Patch),
        "DELETE" => Some(Method::Delete),
        "HEAD" => Some(Method::Head),
        "OPTIONS" => Some(Method::Options),
        _ => None,
    }
}

fn method_from_callee(callee: &str) -> Option<Method> {
    method_from_token(callee)
}

/// Split a net/http pattern into `(method, path)`; `None` method means every
/// method. A pattern that does not start with `/` after an optional method is
/// a host pattern, reported as unsupported by the caller.
fn split_http_pattern(pattern: &str) -> (Option<Method>, &str) {
    let trimmed = pattern.trim();
    if trimmed.starts_with('/') {
        return (None, trimmed);
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    match method_from_token(first) {
        Some(method) if rest.starts_with('/') => (Some(method), rest),
        _ => (None, trimmed),
    }
}

fn classify_registration(
    files: &[ParsedFile],
    file_index: usize,
    module_path: Option<&str>,
    call: &GoCall,
) -> Option<Registration> {
    let resolver = ConstResolver::new(files, module_path);
    let lower = call.callee.to_ascii_lowercase();
    if let Some(method) = method_from_callee(&call.callee) {
        return Some(Registration {
            methods: vec![method],
            path: call.arg(0).map_or(PathArg::Missing, |(start, end)| {
                path_arg_from_literal(&resolver, file_index, start, end, false)
            }),
            handler: call.arg(1),
            unsupported_method: None,
        });
    }
    match lower.as_str() {
        "handle" | "handlefunc" => {
            let pattern = call.arg(0).map_or(PathArg::Missing, |(start, end)| {
                path_arg_from_literal(&resolver, file_index, start, end, true)
            });
            match &pattern {
                PathArg::Static(raw) => {
                    let (method, path) = split_http_pattern(raw);
                    let methods = vec![method.unwrap_or(Method::Get)];
                    let path = if path.starts_with('/') {
                        PathArg::Static(path.to_owned())
                    } else {
                        PathArg::Unsupported
                    };
                    Some(Registration {
                        methods,
                        path,
                        handler: call.arg(1),
                        unsupported_method: None,
                    })
                }
                other => Some(Registration {
                    methods: vec![
                        call.arg(0)
                            .and_then(|(start, end)| {
                                method_from_partial_pattern(&resolver, file_index, start, end)
                            })
                            .unwrap_or(Method::Get),
                    ],
                    path: other.clone(),
                    handler: call.arg(1),
                    unsupported_method: None,
                }),
            }
        }
        "method" | "methodfunc" => {
            let method_token = call.arg(0).and_then(|(start, end)| {
                match resolver.eval_arg(file_index, start, end) {
                    StaticArg::Static(value) => Some(value),
                    _ => None,
                }
            });
            let method = method_token.as_deref().and_then(method_from_token);
            let path = call.arg(1).map_or(PathArg::Missing, |(start, end)| {
                path_arg_from_literal(&resolver, file_index, start, end, false)
            });
            // An unresolvable or unmodelled method keeps the registration with
            // no method so discovery reports an exclusion instead of dropping it.
            Some(Registration {
                methods: method.into_iter().collect(),
                path,
                handler: call.arg(2),
                unsupported_method: method_token.filter(|token| method_from_token(token).is_none()),
            })
        }
        _ => None,
    }
}

/// Method named by the leading literal chunk of an unresolvable pattern
/// (`"POST "+path`), so a dynamic-url exclusion carries the right method.
fn method_from_partial_pattern(
    resolver: &ConstResolver<'_>,
    file: usize,
    start: usize,
    end: usize,
) -> Option<Method> {
    let parsed = &resolver.files[file];
    let parts = split_on_top_level_plus(parsed.masked(), start, end);
    let (start, end) = parts.first().copied()?;
    let (start, end) = trim_range(&parsed.source, start, end);
    let (literal, after) = go_string_at(&parsed.source, start)?;
    if after != end {
        return None;
    }
    method_from_token(literal.split_whitespace().next()?)
}

fn path_arg_from_literal(
    resolver: &ConstResolver<'_>,
    file: usize,
    start: usize,
    end: usize,
    pattern: bool,
) -> PathArg {
    match resolver.eval_arg(file, start, end) {
        StaticArg::Static(value) => {
            if pattern || value.starts_with('/') {
                PathArg::Static(value)
            } else {
                PathArg::Invalid
            }
        }
        StaticArg::Dynamic => PathArg::Dynamic,
        StaticArg::Invalid => PathArg::Invalid,
        StaticArg::Missing => PathArg::Missing,
    }
}

// ---------------------------------------------------------------------------
// Handlers and schema seeds
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct HandlerResolution {
    citation: Citation,
    func: Option<FuncDecl>,
    unknown: bool,
    /// Wrapper closures whose delegated handler was resolved; their own
    /// bodies may decode/encode additional payloads.
    wrapper_closures: Vec<FuncDecl>,
}

fn func_index(files: &[ParsedFile]) -> HashMap<String, Vec<(usize, usize)>> {
    let mut index: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (file_index, file) in files.iter().enumerate() {
        for (func_index, func) in file.funcs.iter().enumerate() {
            if let Some(name) = &func.name {
                index
                    .entry(name.clone())
                    .or_default()
                    .push((file_index, func_index));
            }
        }
    }
    index
}

/// Resolve a handler expression to the declaration actually passed to the
/// router registration call (issue #152).
///
/// Resolution is receiver- and binding-aware:
///
/// - a method value `s.publish` resolves through the receiver's declared type
///   (enclosing method receiver, parameter, or local composite literal) to the
///   matching method, never to a same-named method on another type;
/// - a bare identifier resolves as a local variable or parameter first,
///   tracing its initializer (through wrapper calls such as
///   `http.HandlerFunc(h)`) and, for parameters, the arguments passed at its
///   call sites;
/// - a multi-value assignment (`create, err := f(...)`) resolves through the
///   wrapper's handler argument or the callee's matching return expression;
/// - an imported package selector (`api.Get`) only searches that package, and
///   an unresolvable expression falls back to the operation citation.
fn resolve_handler(
    files: &[ParsedFile],
    module_path: Option<&str>,
    index: &HashMap<String, Vec<(usize, usize)>>,
    calls: &[Vec<GoCall>],
    file_index: usize,
    expr: Option<(usize, usize)>,
    operation: &Citation,
) -> HandlerResolution {
    let Some((start, end)) = expr else {
        return HandlerResolution {
            citation: operation.clone(),
            func: None,
            unknown: true,
            wrapper_closures: Vec::new(),
        };
    };
    let mut resolver = HandlerResolver {
        files,
        module_path,
        index,
        calls,
        visiting: HashSet::new(),
        steps: 0,
        param_subst: Vec::new(),
        wrapper_closures: Vec::new(),
    };
    let outcome = resolver.trace(file_index, start, end, 0);
    let wrapper_closures = if matches!(&outcome, HandlerTrace::Unresolved) {
        Vec::new()
    } else {
        std::mem::take(&mut resolver.wrapper_closures)
    };
    match outcome {
        HandlerTrace::Decl(file, func_index) => {
            let decl = &files[file].funcs[func_index];
            HandlerResolution {
                citation: func_citation(&files[file], decl),
                func: Some(decl.clone()),
                unknown: false,
                wrapper_closures,
            }
        }
        HandlerTrace::Closure(func) => HandlerResolution {
            citation: operation.clone(),
            func,
            unknown: false,
            wrapper_closures,
        },
        HandlerTrace::Unresolved => HandlerResolution {
            citation: operation.clone(),
            func: None,
            unknown: true,
            wrapper_closures,
        },
    }
}

const MAX_HANDLER_TRACE_DEPTH: usize = 16;
const MAX_HANDLER_TRACE_STEPS: usize = 4096;

#[derive(Debug, Clone)]
enum HandlerTrace {
    /// Resolved to a declared function or method: `(file index, func index)`.
    Decl(usize, usize),
    /// An inline func literal (or `func`-prefixed expression): cited through
    /// the operation, with the closure kept for schema-seed analysis.
    Closure(Option<FuncDecl>),
    /// Not statically resolvable.
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TraceKey {
    Expr(usize, usize, usize, Vec<ParamFrame>),
    Param(usize, usize, usize, Vec<ParamFrame>),
}

#[derive(Debug, Clone)]
enum LocalRef {
    /// Parameter at `(func index, param index)` of the enclosing function.
    Param(usize, usize),
    /// Local variable binding event.
    Binding(BindingEvent),
    /// The enclosing method's receiver: a value, never a handler reference.
    Receiver,
}

#[derive(Debug, Clone)]
struct CallSite {
    file: usize,
    args: Vec<(usize, usize)>,
}

/// Substitution frame for evaluating a wrapper's return expression in the
/// context of one call site: parameters of `(file, func_index)` map to the
/// argument expressions passed by `caller_file`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ParamFrame {
    file: usize,
    func_index: usize,
    caller_file: usize,
    args: Vec<(usize, usize)>,
}

/// Parsed call expression `callee(args...)` covering a whole handler
/// expression; argument offsets are relative to the expression text.
struct HandlerCall {
    callee_end: usize,
    args: Vec<(usize, usize)>,
}

fn parse_handler_call(text: &str) -> Option<HandlerCall> {
    let bytes = text.as_bytes();
    let (_, first_end) = ident_at(text, 0)?;
    let mut cursor = first_end;
    loop {
        let after = skip_ws(text, cursor);
        if bytes.get(after) != Some(&b'.') {
            break;
        }
        let segment_start = skip_ws(text, after + 1);
        let (_, segment_end) = ident_at(text, segment_start)?;
        cursor = segment_end;
    }
    let callee_end = cursor;
    let open = skip_ws(text, cursor);
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let close = matching_delim(text, open, b'(', b')')?;
    if skip_ws(text, close + 1) != text.len() {
        return None;
    }
    Some(HandlerCall {
        callee_end,
        args: split_top_level(text, open + 1, close),
    })
}

struct HandlerResolver<'a> {
    files: &'a [ParsedFile],
    module_path: Option<&'a str>,
    index: &'a HashMap<String, Vec<(usize, usize)>>,
    calls: &'a [Vec<GoCall>],
    visiting: HashSet<TraceKey>,
    steps: usize,
    param_subst: Vec<ParamFrame>,
    wrapper_closures: Vec<FuncDecl>,
}

impl HandlerResolver<'_> {
    fn trace(&mut self, file_index: usize, start: usize, end: usize, depth: usize) -> HandlerTrace {
        if depth > MAX_HANDLER_TRACE_DEPTH || self.steps >= MAX_HANDLER_TRACE_STEPS {
            return HandlerTrace::Unresolved;
        }
        self.steps += 1;
        let (start, end) = {
            let masked = self.files[file_index].masked();
            trim_range(masked, start, end)
        };
        if start >= end {
            return HandlerTrace::Unresolved;
        }
        let key = TraceKey::Expr(file_index, start, end, self.param_subst.clone());
        if !self.visiting.insert(key.clone()) {
            return HandlerTrace::Unresolved;
        }
        let outcome = self.trace_expr(file_index, start, end, depth);
        self.visiting.remove(&key);
        outcome
    }

    fn trace_expr(
        &mut self,
        file_index: usize,
        start: usize,
        end: usize,
        depth: usize,
    ) -> HandlerTrace {
        let text = self.files[file_index].masked()[start..end]
            .trim()
            .to_owned();
        if text.is_empty() {
            return HandlerTrace::Unresolved;
        }
        if text.starts_with("func") && word_boundary(&text, 0, "func") {
            let closure = self.files[file_index]
                .funcs
                .iter()
                .find(|func| func.start == start && func.name.is_none())
                .cloned();
            return HandlerTrace::Closure(closure);
        }
        if let Some(call) = parse_handler_call(&text) {
            let callee = &text[..call.callee_end];
            let args: Vec<(usize, usize)> = call
                .args
                .iter()
                .map(|(arg_start, arg_end)| (start + arg_start, start + arg_end))
                .collect();
            return self.trace_call(file_index, start, callee, &args, depth);
        }
        if let Some((name, name_start)) = trailing_ident(&text) {
            if name_start > 0 {
                return self.trace_callee(file_index, &text, start, depth);
            }
            let is_ident = ident_at(&text, 0)
                .is_some_and(|(ident, end)| ident == name.as_str() && end == text.len());
            if !is_ident {
                return HandlerTrace::Unresolved;
            }
            if let Some(local) = self.find_local(file_index, &name, start) {
                return match local {
                    LocalRef::Param(func_index, param_index) => {
                        if let Some((caller_file, arg_start, arg_end)) =
                            self.substituted_arg(file_index, func_index, param_index)
                        {
                            self.trace(caller_file, arg_start, arg_end, depth + 1)
                        } else {
                            self.trace_param(file_index, func_index, param_index, depth)
                        }
                    }
                    LocalRef::Binding(event) => self.trace_binding(file_index, &event, depth),
                    LocalRef::Receiver => HandlerTrace::Unresolved,
                };
            }
            return self.lookup_free_func(file_index, &name).map_or(
                HandlerTrace::Unresolved,
                |(file, func)| {
                    if self.files[file].funcs[func].generic {
                        HandlerTrace::Unresolved
                    } else {
                        HandlerTrace::Decl(file, func)
                    }
                },
            );
        }
        HandlerTrace::Unresolved
    }

    fn trace_call(
        &mut self,
        file_index: usize,
        expr_start: usize,
        callee: &str,
        args: &[(usize, usize)],
        depth: usize,
    ) -> HandlerTrace {
        self.trace_call_value(file_index, expr_start, callee, args, depth, 0)
    }

    /// Trace the handler value produced by `callee(args...)`.
    ///
    /// - Explicit handler arguments (converter calls, func literals, function
    ///   or method references) are resolved directly for stdlib converters
    ///   such as `http.HandlerFunc(h)`.
    /// - For a local wrapper taking handler arguments, the wrapper's return
    ///   expression decides which argument (or which handler) is returned; if
    ///   that does not resolve to a unique handler, fail closed instead of
    ///   picking the first argument.
    /// - With no handler-shaped arguments, a callee is cited only when it has
    ///   the standard handler signature; otherwise handler-typed local/param
    ///   arguments are traced, then the callee's return value (factory), and
    ///   finally the expression fails closed.
    fn trace_call_value(
        &mut self,
        file_index: usize,
        call_offset: usize,
        callee: &str,
        args: &[(usize, usize)],
        depth: usize,
        value_index: usize,
    ) -> HandlerTrace {
        let mut candidates = self.explicit_handler_args(file_index, args, depth);
        let callee_decl = self.resolve_callee_decl(file_index, callee, call_offset, depth + 1);
        let callee_func = callee_decl.map(|(file, index)| {
            let func = self.files[file].funcs[index].clone();
            (file, index, func)
        });
        if let Some((_, _, func)) = &callee_func
            && func.generic
        {
            return HandlerTrace::Unresolved;
        }
        if let Some((decl_file, _, func)) = &callee_func {
            if !looks_like_handler(self.files, *decl_file, func) {
                for index in self.handler_typed_arg_indices(file_index, args, Some(func), depth) {
                    if !candidates.contains(&index) {
                        candidates.push(index);
                    }
                }
            }
        } else {
            for index in self.handler_typed_arg_indices(file_index, args, None, depth) {
                if !candidates.contains(&index) {
                    candidates.push(index);
                }
            }
        }
        candidates.sort_unstable();
        if !candidates.is_empty() {
            if let Some((decl_file, decl_index, _)) = callee_func {
                // A local wrapper/adaptor: follow its return value to the
                // argument (or handler) it actually returns, substituting this
                // call's arguments for the wrapper's parameters. Fail closed
                // when that is ambiguous or unresolvable.
                let outcome = self.trace_return_value_for_call(
                    decl_file,
                    decl_index,
                    file_index,
                    args,
                    value_index,
                    depth + 1,
                );
                return match outcome {
                    HandlerTrace::Closure(Some(closure)) => self.trace_wrapper_closure(
                        file_index,
                        decl_index,
                        args,
                        &candidates,
                        closure,
                        depth,
                    ),
                    HandlerTrace::Closure(None) => HandlerTrace::Unresolved,
                    other => other,
                };
            }
            if candidates.len() == 1 {
                let (arg_start, arg_end) = args[candidates[0]];
                return self.trace(file_index, arg_start, arg_end, depth + 1);
            }
            return HandlerTrace::Unresolved;
        }
        if let Some((decl_file, decl_index, func)) = callee_func {
            if looks_like_handler(self.files, decl_file, &func) {
                return HandlerTrace::Decl(decl_file, decl_index);
            }
            let outcome = self.trace_return_value_for_call(
                decl_file,
                decl_index,
                file_index,
                args,
                value_index,
                depth + 1,
            );
            if !matches!(outcome, HandlerTrace::Unresolved) {
                return outcome;
            }
        }
        HandlerTrace::Unresolved
    }

    fn substituted_arg(
        &self,
        file_index: usize,
        func_index: usize,
        param_index: usize,
    ) -> Option<(usize, usize, usize)> {
        for frame in self.param_subst.iter().rev() {
            if frame.file == file_index && frame.func_index == func_index {
                let &(arg_start, arg_end) = frame.args.get(param_index)?;
                return Some((frame.caller_file, arg_start, arg_end));
            }
        }
        None
    }

    fn trace_return_value_for_call(
        &mut self,
        callee_file: usize,
        callee_index: usize,
        caller_file: usize,
        args: &[(usize, usize)],
        value_index: usize,
        depth: usize,
    ) -> HandlerTrace {
        self.param_subst.push(ParamFrame {
            file: callee_file,
            func_index: callee_index,
            caller_file,
            args: args.to_vec(),
        });
        let outcome = self.trace_return_value(callee_file, callee_index, value_index, depth);
        self.param_subst.pop();
        outcome
    }

    /// A wrapper that returns a closure (`return http.HandlerFunc(func(...) {
    /// next.ServeHTTP(...) })`) delegates to one of its captured handler
    /// arguments. Trace that argument instead of analyzing only the wrapper
    /// closure body (which has no direct decode/encode calls). Ambiguous or
    /// unrecognized closures fail closed.
    fn trace_wrapper_closure(
        &mut self,
        caller_file: usize,
        wrapper_index: usize,
        args: &[(usize, usize)],
        candidates: &[usize],
        closure: FuncDecl,
        depth: usize,
    ) -> HandlerTrace {
        let wrapper_file = closure.file;
        let (Some(open), Some(close)) = (closure.body_open, closure.body_close) else {
            return HandlerTrace::Unresolved;
        };
        let masked = self.files[wrapper_file].masked();
        let bytes = masked.as_bytes();
        let end = close.min(bytes.len());
        let mut referenced: Vec<usize> = Vec::new();
        let mut i = open.saturating_add(1);
        while i < end {
            if !is_go_ident_start(bytes[i]) {
                i += 1;
                continue;
            }
            let Some((ident, ident_end)) = ident_at(masked, i) else {
                i += 1;
                continue;
            };
            let mut prev = i;
            while prev > open && bytes[prev - 1].is_ascii_whitespace() {
                prev -= 1;
            }
            if prev > open && bytes[prev - 1] == b'.' {
                i = ident_end;
                continue;
            }
            let after_ident = skip_ws(masked, ident_end);
            if bytes.get(after_ident) == Some(&b':') && bytes.get(after_ident + 1) != Some(&b'=') {
                // A composite-literal field key (`Key{next: 1}`) names a field,
                // not a use of the captured handler parameter.
                i = ident_end;
                continue;
            }
            if let Some(LocalRef::Param(func_index, param_index)) =
                self.find_local(wrapper_file, ident, i)
                && func_index == wrapper_index
                && candidates.contains(&param_index)
                && !referenced.contains(&param_index)
            {
                referenced.push(param_index);
            }
            i = ident_end;
        }
        if referenced.len() == 1 {
            let index = referenced[0];
            if let Some(&(arg_start, arg_end)) = args.get(index) {
                let outcome = self.trace(caller_file, arg_start, arg_end, depth + 1);
                if !matches!(&outcome, HandlerTrace::Unresolved)
                    && !self.wrapper_closures.iter().any(|existing| {
                        existing.file == closure.file && existing.start == closure.start
                    })
                {
                    self.wrapper_closures.push(closure);
                }
                return outcome;
            }
        }
        HandlerTrace::Unresolved
    }

    fn trace_callee(
        &mut self,
        file_index: usize,
        callee: &str,
        offset: usize,
        depth: usize,
    ) -> HandlerTrace {
        self.resolve_callee_decl(file_index, callee, offset, depth)
            .map_or(HandlerTrace::Unresolved, |(file, func)| {
                if self.files[file].funcs[func].generic {
                    HandlerTrace::Unresolved
                } else {
                    HandlerTrace::Decl(file, func)
                }
            })
    }

    fn resolve_callee_decl(
        &self,
        file_index: usize,
        callee: &str,
        offset: usize,
        depth: usize,
    ) -> Option<(usize, usize)> {
        let callee = callee.trim();
        let (name, name_start) = trailing_ident(callee)?;
        if name_start > 0 {
            let head = callee[..name_start].trim().trim_end_matches('.').trim();
            let (receiver, _) = trailing_ident(head)?;
            if head != receiver {
                return None;
            }
            if self.files[file_index].imports.contains_key(&receiver) {
                return resolve_imported_func(
                    self.files,
                    self.module_path,
                    file_index,
                    &receiver,
                    &name,
                );
            }
            let type_name = self.infer_var_type(file_index, &receiver, offset, depth + 1)?;
            return self.lookup_method(file_index, &type_name, &name);
        }
        self.lookup_free_func(file_index, &name)
    }

    /// Arguments of a wrapper call that are themselves explicit handler
    /// values: `http.HandlerFunc(h)`, a func literal, or a function/method
    /// reference. Local variables are not treated as explicit handler
    /// arguments (they may be plain parameters of a handler factory).
    fn explicit_handler_args(
        &self,
        file_index: usize,
        args: &[(usize, usize)],
        depth: usize,
    ) -> Vec<usize> {
        let mut found = Vec::new();
        for (index, &(arg_start, arg_end)) in args.iter().enumerate() {
            let text = {
                let masked = self.files[file_index].masked();
                let (start, end) = trim_range(masked, arg_start, arg_end);
                masked[start..end].trim().to_owned()
            };
            if text.is_empty() {
                continue;
            }
            if text.starts_with("func") && word_boundary(&text, 0, "func") {
                found.push(index);
                continue;
            }
            if let Some(call) = parse_handler_call(&text) {
                let callee = &text[..call.callee_end];
                if let Some((name, name_start)) = trailing_ident(callee)
                    && name_start > 0
                {
                    let head = callee[..name_start].trim().trim_end_matches('.').trim();
                    if let Some((head, _)) = trailing_ident(head)
                        && self.files[file_index].imports.contains_key(&head)
                        && matches!(name.as_str(), "HandlerFunc" | "Handler")
                    {
                        found.push(index);
                    }
                }
                continue;
            }
            if let Some((name, name_start)) = trailing_ident(&text) {
                if name_start == 0 {
                    let is_ident = ident_at(&text, 0)
                        .is_some_and(|(ident, end)| ident == name.as_str() && end == text.len());
                    if is_ident
                        && self.find_local(file_index, &name, arg_start).is_none()
                        && self
                            .lookup_free_func(file_index, &name)
                            .is_some_and(|(file, func)| {
                                looks_like_handler(self.files, file, &self.files[file].funcs[func])
                            })
                    {
                        found.push(index);
                    }
                } else {
                    let head = text[..name_start].trim().trim_end_matches('.').trim();
                    if let Some((receiver, _)) = trailing_ident(head)
                        && head == receiver
                        && !self.files[file_index].imports.contains_key(&receiver)
                        && self
                            .infer_var_type(file_index, &receiver, arg_start, depth)
                            .and_then(|ty| self.lookup_method(file_index, &ty, &name))
                            .is_some_and(|(file, func)| {
                                looks_like_handler(self.files, file, &self.files[file].funcs[func])
                            })
                    {
                        found.push(index);
                    }
                }
            }
        }
        found
    }

    /// Argument indices whose value is handler-shaped, using the callee's
    /// parameter types when known and otherwise inspecting local/parameter
    /// types. Locals and parameters are deliberately excluded from
    /// [`Self::explicit_handler_args`] (they may be plain factory arguments),
    /// so wrappers such as `middleware(localHandler)` need this pass.
    fn handler_typed_arg_indices(
        &self,
        file_index: usize,
        args: &[(usize, usize)],
        callee: Option<&FuncDecl>,
        depth: usize,
    ) -> Vec<usize> {
        let mut found = Vec::new();
        for (index, &(arg_start, arg_end)) in args.iter().enumerate() {
            let param = callee.and_then(|func| func.params.get(index));
            let is_handler = match param {
                Some(param) => is_handler_type_text(&param.type_text),
                None => self.arg_is_handler_typed(file_index, arg_start, arg_end, depth),
            };
            if is_handler {
                found.push(index);
            }
        }
        found
    }

    fn arg_is_handler_typed(
        &self,
        file_index: usize,
        arg_start: usize,
        arg_end: usize,
        depth: usize,
    ) -> bool {
        let masked = self.files[file_index].masked();
        let (start, end) = trim_range(masked, arg_start, arg_end);
        let text = masked[start..end].trim();
        let Some((name, name_end)) = ident_at(text, 0) else {
            return false;
        };
        if name_end != text.len() {
            return false;
        }
        match self.find_local(file_index, name, start) {
            Some(LocalRef::Param(func_index, param_index)) => self.files[file_index]
                .funcs
                .get(func_index)
                .and_then(|func| func.params.get(param_index))
                .is_some_and(|param| is_handler_type_text(&param.type_text)),
            Some(LocalRef::Binding(_)) => self
                .infer_var_type(file_index, name, start, depth + 1)
                .is_some_and(|type_name| is_handler_type_text(&type_name)),
            Some(LocalRef::Receiver) | None => false,
        }
    }

    fn find_local(&self, file_index: usize, name: &str, use_offset: usize) -> Option<LocalRef> {
        let file = &self.files[file_index];
        let enclosing = enclosing_funcs(file, use_offset);
        let use_depth = brace_depth_at(file.masked(), use_offset);
        for &func_index in &enclosing {
            let func = &file.funcs[func_index];
            let Some((body_open, body_close)) = func.body_open.zip(func.body_close) else {
                continue;
            };
            let event = file
                .bindings
                .iter()
                .filter(|event| {
                    event.name == name
                        && event.offset >= body_open
                        && event.offset < body_close
                        && event.offset <= use_offset
                        && use_offset < event.scope_end
                        && event.depth <= use_depth
                })
                .max_by_key(|event| event.offset);
            if let Some(event) = event {
                return Some(LocalRef::Binding(event.clone()));
            }
            if let Some(param_index) = func.params.iter().position(|param| param.name == name) {
                return Some(LocalRef::Param(func_index, param_index));
            }
            if let Some(param) = &func.receiver_param
                && param.name == name
            {
                // The method receiver is a value, never a handler reference.
                return Some(LocalRef::Receiver);
            }
        }
        None
    }

    fn trace_param(
        &mut self,
        file_index: usize,
        func_index: usize,
        param_index: usize,
        depth: usize,
    ) -> HandlerTrace {
        let func = self.files[file_index].funcs[func_index].clone();
        let key = TraceKey::Param(
            file_index,
            func.start,
            param_index,
            self.param_subst.clone(),
        );
        if !self.visiting.insert(key.clone()) {
            return HandlerTrace::Unresolved;
        }
        let outcome = if func.name.is_some() {
            let mut resolved: Option<(usize, usize)> = None;
            // `Some(None)` records a closure with no scanned declaration
            // (`Closure(None)`); `Some(Some(func))` records its identity.
            let mut closure: Option<Option<FuncDecl>> = None;
            let mut conflict = false;
            for site in self.find_call_sites(&func) {
                let Some(&(arg_start, arg_end)) = site.args.get(param_index) else {
                    continue;
                };
                match self.trace(site.file, arg_start, arg_end, depth + 1) {
                    HandlerTrace::Decl(file, func) => {
                        if closure.is_some() {
                            conflict = true;
                            break;
                        }
                        if let Some(existing) = resolved {
                            if existing != (file, func) {
                                conflict = true;
                                break;
                            }
                        } else {
                            resolved = Some((file, func));
                        }
                    }
                    HandlerTrace::Closure(func) => {
                        let identity = func.as_ref().map(|func| (func.file, func.start));
                        match &closure {
                            Some(existing) => {
                                let existing_identity =
                                    existing.as_ref().map(|func| (func.file, func.start));
                                if existing_identity != identity {
                                    conflict = true;
                                    break;
                                }
                            }
                            None => {
                                if resolved.is_some() {
                                    conflict = true;
                                    break;
                                }
                                closure = Some(func);
                            }
                        }
                    }
                    HandlerTrace::Unresolved => {}
                }
            }
            if conflict {
                HandlerTrace::Unresolved
            } else {
                match resolved {
                    Some((file, func)) => HandlerTrace::Decl(file, func),
                    None => closure.flatten().map_or(HandlerTrace::Unresolved, |func| {
                        HandlerTrace::Closure(Some(func))
                    }),
                }
            }
        } else {
            HandlerTrace::Unresolved
        };
        self.visiting.remove(&key);
        outcome
    }

    fn find_call_sites(&self, func: &FuncDecl) -> Vec<CallSite> {
        let Some(name) = &func.name else {
            return Vec::new();
        };
        let mut sites = Vec::new();
        let decl_file = &self.files[func.file];
        let dir = parent_dir(&decl_file.rel);
        let package = &decl_file.package;
        if let Some(receiver_type) = &func.receiver {
            for (file_index, file_calls) in self.calls.iter().enumerate() {
                let file = &self.files[file_index];
                if parent_dir(&file.rel) != dir || &file.package != package {
                    continue;
                }
                for call in file_calls {
                    if call.callee != *name {
                        continue;
                    }
                    let Some(receiver) = &call.receiver else {
                        continue;
                    };
                    if !receiver.fields.is_empty() {
                        continue;
                    }
                    if self
                        .infer_var_type(file_index, &receiver.base, call.dot, 0)
                        .as_deref()
                        == Some(receiver_type.as_str())
                    {
                        sites.push(CallSite {
                            file: file_index,
                            args: call.args.clone(),
                        });
                    }
                }
            }
            return sites;
        }
        for (file_index, file) in self.files.iter().enumerate() {
            if parent_dir(&file.rel) != dir || &file.package != package {
                continue;
            }
            let masked = file.masked();
            let bytes = masked.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                if !bytes[i..].starts_with(name.as_bytes()) {
                    i += 1;
                    continue;
                }
                if !word_boundary(masked, i, name) {
                    i += name.len();
                    continue;
                }
                let after = skip_ws(masked, i + name.len());
                if bytes.get(after) != Some(&b'(') {
                    i += name.len();
                    continue;
                }
                // A function or method declaration (`func name(...)`,
                // `func (r *T) name(...)`) is not a call site.
                if file.funcs.iter().any(|decl| {
                    decl.name.as_deref() == Some(name.as_str())
                        && decl.start <= i
                        && i <= decl.signature_end
                }) {
                    i += name.len();
                    continue;
                }
                // A call shadowed by a local variable or parameter is not a
                // call to the package function.
                if self.find_local(file_index, name, i).is_some() {
                    i += name.len();
                    continue;
                }
                let mut prev = i;
                while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                // A selector method call (`a.register(...)`) is not a
                // package-function call. Do not treat a preceding `)` from a
                // previous statement as attachment: `NewServeMux()\nregister(...)`
                // is still a call to the package function.
                if prev > 0 && bytes[prev - 1] == b'.' {
                    i += name.len();
                    continue;
                }
                if prev > 0 {
                    let mut word_start = prev;
                    while word_start > 0 && is_go_ident_byte(bytes[word_start - 1]) {
                        word_start -= 1;
                    }
                    if word_start < prev && &masked[word_start..prev] == "func" {
                        i += name.len();
                        continue;
                    }
                }
                if let Some(close) = matching_delim(masked, after, b'(', b')') {
                    sites.push(CallSite {
                        file: file_index,
                        args: split_top_level(masked, after + 1, close),
                    });
                    i = close + 1;
                    continue;
                }
                i += name.len();
            }
        }
        sites
    }

    fn trace_binding(
        &mut self,
        file_index: usize,
        event: &BindingEvent,
        depth: usize,
    ) -> HandlerTrace {
        let Some((init_start, init_end)) = event.init else {
            return HandlerTrace::Unresolved;
        };
        let (lhs_index, lhs_count, rhs_multi, selected) = {
            let masked = self.files[file_index].masked();
            let (lhs_index, lhs_count) = binding_lhs_position(masked, event);
            let (start, end) = trim_range(masked, init_start, init_end);
            let parts = split_top_level(masked, start, end);
            let rhs_multi = lhs_count > 1 && parts.len() > 1;
            let selected = if rhs_multi {
                parts
                    .get(lhs_index)
                    .map(|&(part_start, part_end)| trim_range(masked, part_start, part_end))
            } else {
                None
            };
            (lhs_index, lhs_count, rhs_multi, selected)
        };
        if rhs_multi {
            return match selected {
                Some((start, end)) => self.trace(file_index, start, end, depth + 1),
                None => HandlerTrace::Unresolved,
            };
        }
        let init_text = {
            let masked = self.files[file_index].masked();
            let (start, end) = trim_range(masked, init_start, init_end);
            masked[start..end].trim().to_owned()
        };
        if init_text.is_empty() {
            return HandlerTrace::Unresolved;
        }
        if let Some(call) = parse_handler_call(&init_text) {
            let (trim_start, _) = {
                let masked = self.files[file_index].masked();
                trim_range(masked, init_start, init_end)
            };
            let callee = &init_text[..call.callee_end];
            let args: Vec<(usize, usize)> = call
                .args
                .iter()
                .map(|(arg_start, arg_end)| (trim_start + arg_start, trim_start + arg_end))
                .collect();
            let callee_offset = trim_start + call.callee_end;
            let value_index = if lhs_count > 1 { lhs_index } else { 0 };
            return self.trace_call_value(
                file_index,
                callee_offset,
                callee,
                &args,
                depth,
                value_index,
            );
        }
        if lhs_count > 1 {
            return HandlerTrace::Unresolved;
        }
        let (start, end) = {
            let masked = self.files[file_index].masked();
            trim_range(masked, init_start, init_end)
        };
        self.trace(file_index, start, end, depth + 1)
    }

    fn trace_return_value(
        &mut self,
        file_index: usize,
        func_index: usize,
        value_index: usize,
        depth: usize,
    ) -> HandlerTrace {
        let Some((body_open, body_close)) = self.files[file_index].funcs[func_index]
            .body_open
            .zip(self.files[file_index].funcs[func_index].body_close)
        else {
            return HandlerTrace::Unresolved;
        };
        let candidates: Vec<(usize, usize)> = {
            let masked = self.files[file_index].masked();
            let bytes = masked.as_bytes();
            let mut out = Vec::new();
            let mut i = body_open;
            while i < body_close.min(bytes.len()) {
                if !bytes[i..].starts_with(b"return") || !word_boundary(masked, i, "return") {
                    i += 1;
                    continue;
                }
                let after = i + "return".len();
                if enclosing_funcs(&self.files[file_index], i).first() != Some(&func_index) {
                    i = after;
                    continue;
                }
                let expr_start = skip_ws(masked, after);
                let expr_end = expression_end(masked, expr_start);
                let parts = split_top_level(masked, expr_start, expr_end);
                if let Some(&(part_start, part_end)) = parts.get(value_index) {
                    let (part_start, part_end) = trim_range(masked, part_start, part_end);
                    if part_start < part_end && masked[part_start..part_end].trim() != "nil" {
                        out.push((part_start, part_end));
                    }
                }
                i = expr_end.max(after);
            }
            out
        };
        let mut resolved: Option<(usize, usize)> = None;
        let mut closure: Option<Option<FuncDecl>> = None;
        for (start, end) in candidates {
            match self.trace(file_index, start, end, depth + 1) {
                HandlerTrace::Decl(file, func) => {
                    if closure.is_some() {
                        return HandlerTrace::Unresolved;
                    }
                    if let Some(existing) = resolved {
                        if existing != (file, func) {
                            return HandlerTrace::Unresolved;
                        }
                    } else {
                        resolved = Some((file, func));
                    }
                }
                HandlerTrace::Closure(func) => {
                    let identity = func.as_ref().map(|func| (func.file, func.start));
                    match &closure {
                        Some(existing) => {
                            let existing_identity =
                                existing.as_ref().map(|func| (func.file, func.start));
                            if existing_identity != identity {
                                return HandlerTrace::Unresolved;
                            }
                        }
                        None => {
                            if resolved.is_some() {
                                return HandlerTrace::Unresolved;
                            }
                            closure = Some(func);
                        }
                    }
                }
                HandlerTrace::Unresolved => return HandlerTrace::Unresolved,
            }
        }
        match resolved {
            Some((file, func)) => HandlerTrace::Decl(file, func),
            None => closure.flatten().map_or(HandlerTrace::Unresolved, |func| {
                HandlerTrace::Closure(Some(func))
            }),
        }
    }

    fn infer_var_type(
        &self,
        file_index: usize,
        name: &str,
        use_offset: usize,
        depth: usize,
    ) -> Option<String> {
        if depth > MAX_HANDLER_TRACE_DEPTH {
            return None;
        }
        let file = &self.files[file_index];
        let enclosing = enclosing_funcs(file, use_offset);
        let use_depth = brace_depth_at(file.masked(), use_offset);
        for &func_index in &enclosing {
            let func = &file.funcs[func_index];
            let Some((body_open, body_close)) = func.body_open.zip(func.body_close) else {
                continue;
            };
            let event = file
                .bindings
                .iter()
                .filter(|event| {
                    event.name == name
                        && event.offset >= body_open
                        && event.offset < body_close
                        && event.offset <= use_offset
                        && use_offset < event.scope_end
                        && event.depth <= use_depth
                })
                .max_by_key(|event| event.offset);
            if let Some(event) = event {
                let (init_start, init_end) = event.init?;
                return self.infer_init_type(file_index, event, init_start, init_end, depth);
            }
            if let Some(param) = &func.receiver_param
                && param.name == name
            {
                return leading_type_name(&param.type_text);
            }
            if let Some(param) = func.params.iter().find(|param| param.name == name) {
                return leading_type_name(&param.type_text);
            }
        }
        let var = file.top_vars.iter().find(|var| var.name == name)?;
        let (start, end) = var.init?;
        let masked = file.masked();
        let (start, end) = trim_range(masked, start, end);
        if start >= end {
            return None;
        }
        leading_composite_type(masked, start)
    }

    fn infer_init_type(
        &self,
        file_index: usize,
        event: &BindingEvent,
        init_start: usize,
        init_end: usize,
        depth: usize,
    ) -> Option<String> {
        let masked = self.files[file_index].masked();
        let (init_start, init_end) = trim_range(masked, init_start, init_end);
        let text = masked[init_start..init_end].trim().to_owned();
        if text.is_empty() || text.starts_with("func") {
            return None;
        }
        if let Some(call) = parse_handler_call(&text) {
            let (lhs_index, lhs_count) = binding_lhs_position(masked, event);
            let callee = &text[..call.callee_end];
            let value_index = if lhs_count > 1 { lhs_index } else { 0 };
            if let Some((name, name_start)) = trailing_ident(callee)
                && name_start > 0
            {
                let head = callee[..name_start].trim().trim_end_matches('.').trim();
                if let Some((head, _)) = trailing_ident(head)
                    && self.files[file_index].imports.contains_key(&head)
                    && matches!(name.as_str(), "HandlerFunc" | "Handler")
                {
                    return Some(format!("{head}.{name}"));
                }
            }
            let (decl_file, decl_index) = self.resolve_callee_decl(
                file_index,
                callee,
                init_start + call.callee_end,
                depth + 1,
            )?;
            let func = &self.files[decl_file].funcs[decl_index];
            let types = func_result_types(&self.files[decl_file], func);
            return types.get(value_index).and_then(|ty| leading_type_name(ty));
        }
        if let Some(ty) = leading_composite_type(masked, init_start) {
            return Some(ty);
        }
        if let Some((name, name_end)) = ident_at(&text, 0)
            && name_end == text.len()
        {
            return self.infer_var_type(file_index, name, init_start, depth + 1);
        }
        None
    }

    fn lookup_method(
        &self,
        file_index: usize,
        type_name: &str,
        name: &str,
    ) -> Option<(usize, usize)> {
        if type_name.contains('.') {
            // A qualified receiver type (`http.Handler`, `other.Server`)
            // belongs to another package (or is an interface whose concrete
            // type is dynamic): never match a same-named local type.
            return None;
        }
        let candidates = self.index.get(name)?;
        let dir = parent_dir(&self.files[file_index].rel);
        let package = &self.files[file_index].package;
        candidates.iter().copied().find(|(file, func)| {
            self.files[*file].funcs[*func].receiver.as_deref() == Some(type_name)
                && parent_dir(&self.files[*file].rel) == dir
                && &self.files[*file].package == package
        })
    }

    fn lookup_free_func(&self, file_index: usize, name: &str) -> Option<(usize, usize)> {
        let candidates = self.index.get(name)?;
        let dir = parent_dir(&self.files[file_index].rel);
        let package = &self.files[file_index].package;
        candidates.iter().copied().find(|(file, func)| {
            self.files[*file].funcs[*func].receiver.is_none()
                && parent_dir(&self.files[*file].rel) == dir
                && &self.files[*file].package == package
        })
    }
}

/// Enclosing functions of `offset` in `file`, innermost first.
fn enclosing_funcs(file: &ParsedFile, offset: usize) -> Vec<usize> {
    let mut funcs: Vec<(usize, usize)> = file
        .funcs
        .iter()
        .enumerate()
        .filter_map(|(index, func)| {
            let open = func.body_open?;
            let close = func.body_close?;
            (open <= offset && offset <= close).then_some((open, index))
        })
        .collect();
    funcs.sort_by_key(|(open, _)| std::cmp::Reverse(*open));
    funcs.into_iter().map(|(_, index)| index).collect()
}

/// Position and count of a binding's name in a comma-separated assignment or
/// declaration LHS (`a, b := f()` -> `b` is index 1 of 2).
fn binding_lhs_position(masked: &str, event: &BindingEvent) -> (usize, usize) {
    let Some((init_start, _)) = event.init else {
        return (0, 1);
    };
    let bytes = masked.as_bytes();
    let mut i = init_start;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 || bytes[i - 1] != b'=' {
        return (0, 1);
    }
    i -= 1;
    while i > 0 && (bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b':') {
        i -= 1;
    }
    let lhs_end = i;
    let mut lhs_start = lhs_end;
    while lhs_start > 0 {
        let prev = bytes[lhs_start - 1];
        if prev == b'\n' {
            // Continue across a line break directly after a comma
            // (`h,\n\ts.handler = ...`).
            let mut before = lhs_start - 1;
            while before > 0 && bytes[before - 1].is_ascii_whitespace() {
                before -= 1;
            }
            if before > 0 && bytes[before - 1] == b',' {
                lhs_start -= 1;
                continue;
            }
            break;
        }
        if matches!(prev, b';' | b'{' | b'}') {
            break;
        }
        lhs_start -= 1;
    }
    let lhs = &masked[lhs_start..lhs_end];
    let mut index = 0usize;
    let mut count = 0usize;
    for (start, end) in split_top_level(lhs, 0, lhs.len()) {
        let (start, end) = trim_range(lhs, start, end);
        if start >= end {
            continue;
        }
        if lhs_start + start == event.offset {
            index = count;
        }
        count += 1;
    }
    (index, count.max(1))
}

/// Resolve local true type aliases (`type RW = http.ResponseWriter`) used in
/// a handler signature, preserving pointer indirection and staying bounded and
/// cycle-safe. Returns the resolved type spelling together with the file index
/// whose imports qualify it (the alias-defining file, or `file_index` when no
/// alias was followed). Defined types (`type RW http.ResponseWriter`, no `=`)
/// are not aliases and are not resolved.
fn resolve_handler_type_alias(
    files: &[ParsedFile],
    file_index: usize,
    text: &str,
) -> (String, usize) {
    let mut current = strip_outer_parens(text).to_owned();
    let mut defining_file = file_index;
    let dir = parent_dir(&files[file_index].rel);
    let package = &files[file_index].package;
    for _ in 0..8 {
        let trimmed = strip_outer_parens(&current);
        let (stars, core) = split_leading_stars(trimmed);
        let Some((name, end)) = ident_at(core, 0) else {
            break;
        };
        if skip_ws(core, end) != core.len() {
            break;
        }
        let mut found = None;
        for (idx, file) in files.iter().enumerate() {
            if (idx == file_index || (parent_dir(&file.rel) == dir && &file.package == package))
                && file.true_aliases.contains(name)
                && let Some(alias) = file.type_aliases.get(name)
            {
                found = Some((alias.trim().to_owned(), idx));
                break;
            }
        }
        let Some((alias, alias_file)) = found else {
            break;
        };
        if alias == trimmed {
            break;
        }
        defining_file = alias_file;
        let alias = strip_outer_parens(alias.trim());
        let (alias_stars, alias_core) = split_leading_stars(alias);
        current = format!("{}{}", "*".repeat(stars + alias_stars), alias_core);
    }
    (current, defining_file)
}

/// Strip parentheses wrapping the whole type spelling (`(http.ResponseWriter)`
/// -> `http.ResponseWriter`), as permitted in Go type aliases.
fn strip_outer_parens(text: &str) -> &str {
    let mut current = text.trim();
    while current.starts_with('(')
        && matching_delim(current, 0, b'(', b')') == Some(current.len() - 1)
    {
        current = current[1..current.len() - 1].trim();
    }
    current
}

fn split_leading_stars(text: &str) -> (usize, &str) {
    let mut rest = text.trim();
    let mut count = 0usize;
    while let Some(stripped) = rest.strip_prefix('*') {
        count += 1;
        rest = stripped.trim_start();
    }
    (count, rest)
}

fn is_net_http_type(files: &[ParsedFile], file_index: usize, text: &str, type_name: &str) -> bool {
    let (stars, core) = split_leading_stars(text);
    if type_name == "Request" {
        if stars != 1 {
            return false;
        }
    } else if stars != 0 {
        return false;
    }
    let Some((pkg, rest)) = core.split_once('.') else {
        return false;
    };
    if rest.trim() != type_name {
        return false;
    }
    let pkg = pkg.trim();
    match files[file_index].imports.get(pkg) {
        Some(path) => path == "net/http",
        None => pkg == "http",
    }
}

/// Whether a declared function has the standard Go HTTP handler signature
/// `(http.ResponseWriter, *http.Request)` and no results (a function with the
/// handler parameters but a handler result is a factory, not a handler).
fn looks_like_handler(files: &[ParsedFile], file_index: usize, func: &FuncDecl) -> bool {
    if func.generic
        || func.params.len() != 2
        || !func_result_types(&files[file_index], func).is_empty()
    {
        return false;
    }
    let (writer, writer_file) =
        resolve_handler_type_alias(files, file_index, &func.params[0].type_text);
    let (request, request_file) =
        resolve_handler_type_alias(files, file_index, &func.params[1].type_text);
    is_net_http_type(files, writer_file, &writer, "ResponseWriter")
        && is_net_http_type(files, request_file, &request, "Request")
}

/// Whether a declared type spelling names an HTTP handler value
/// (`http.Handler`, `http.HandlerFunc`, a local `Handler` type, or a
/// handler-signature function type).
fn is_handler_type_text(text: &str) -> bool {
    let trimmed = text.trim().trim_start_matches('*').trim();
    let last = trimmed.rsplit('.').next().unwrap_or(trimmed);
    matches!(last, "Handler" | "HandlerFunc") || trimmed.starts_with("func(")
}

/// Declared result types of `func` in source order, with result names
/// stripped (`(*AtlasAPI, http.Handler, error)` -> `["*AtlasAPI",
/// "http.Handler", "error"]`).
fn func_result_types(file: &ParsedFile, func: &FuncDecl) -> Vec<String> {
    let Some(body_open) = func.body_open else {
        return Vec::new();
    };
    let masked = file.masked();
    let bytes = masked.as_bytes();
    let mut cursor = skip_ws(masked, func.start + "func".len());
    if bytes.get(cursor) == Some(&b'(') {
        let Some(close) = matching_delim(masked, cursor, b'(', b')') else {
            return Vec::new();
        };
        cursor = skip_ws(masked, close + 1);
        if let Some((_, name_end)) = ident_at(masked, cursor) {
            cursor = skip_ws(masked, name_end);
            if bytes.get(cursor) == Some(&b'[')
                && let Some(close) = matching_delim(masked, cursor, b'[', b']')
            {
                cursor = skip_ws(masked, close + 1);
            }
            if bytes.get(cursor) == Some(&b'(')
                && let Some(close) = matching_delim(masked, cursor, b'(', b')')
            {
                cursor = skip_ws(masked, close + 1);
            }
        }
    } else if let Some((_, name_end)) = ident_at(masked, cursor) {
        cursor = skip_ws(masked, name_end);
        if bytes.get(cursor) == Some(&b'[')
            && let Some(close) = matching_delim(masked, cursor, b'[', b']')
        {
            cursor = skip_ws(masked, close + 1);
        }
        if bytes.get(cursor) == Some(&b'(')
            && let Some(close) = matching_delim(masked, cursor, b'(', b')')
        {
            cursor = skip_ws(masked, close + 1);
        }
    } else {
        return Vec::new();
    }
    if cursor >= body_open {
        return Vec::new();
    }
    let (result_start, result_end) = trim_range(masked, cursor, body_open);
    if result_start >= result_end {
        return Vec::new();
    }
    let (inner_start, inner_end) = if bytes.get(result_start) == Some(&b'(')
        && let Some(close) = matching_delim(masked, result_start, b'(', b')')
        && skip_ws(masked, close + 1) >= result_end
    {
        (result_start + 1, close)
    } else {
        (result_start, result_end)
    };
    parse_field_specs(masked, inner_start, inner_end)
        .into_iter()
        .map(|spec| spec.type_text)
        .collect()
}

fn trailing_ident(text: &str) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_go_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    (start < end).then(|| (text[start..end].to_owned(), start))
}

/// Resolve `pkg.Name` where `pkg` is an import alias: search the imported
/// package's files only, never unrelated same-named functions elsewhere.
fn resolve_imported_func(
    files: &[ParsedFile],
    module_path: Option<&str>,
    file_index: usize,
    alias: &str,
    name: &str,
) -> Option<(usize, usize)> {
    let import_path = files[file_index].imports.get(alias)?;
    let dir = dir_for_import_path(files, module_path, import_path)?;
    for (other_index, other) in files.iter().enumerate() {
        if parent_dir(&other.rel) != dir {
            continue;
        }
        for (func_index, func) in other.funcs.iter().enumerate() {
            if func.name.as_deref() == Some(name) && func.receiver.is_none() {
                return Some((other_index, func_index));
            }
        }
    }
    None
}

fn func_citation(file: &ParsedFile, func: &FuncDecl) -> Citation {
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
fn leading_type_name(text: &str) -> Option<String> {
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
fn leading_composite_type(text: &str, idx: usize) -> Option<String> {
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

fn analyze_seeds(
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
struct RawField {
    names: Vec<(String, usize)>,
    type_text: String,
    tag: Option<String>,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone)]
struct StructDecl {
    file: usize,
    name: String,
    start: usize,
    brace_open: usize,
    fields: Vec<RawField>,
}

fn scan_structs(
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
    fn new(schema_type: SchemaType) -> Self {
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

struct SchemaSet {
    schemas: Vec<AdapterSchema>,
    spans: BTreeMap<String, Citation>,
}

fn build_schema_set(files: &[ParsedFile]) -> SchemaSet {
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

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

fn read_module_path(repo: &Path) -> Option<String> {
    let content = fs::read_to_string(repo.join("go.mod")).ok()?;
    for line in content.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("module") {
            let module = rest.trim().trim_matches('"');
            if !module.is_empty() {
                return Some(module.to_owned());
            }
        }
    }
    None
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
    file: &ParsedFile,
    call: &GoCall,
    method: Method,
    path: &str,
) -> Option<Citation> {
    let lines = &file.lines;
    let outer_start = lines.line_index(call.dot);
    let outer_end = lines.line_index(call.close);
    let path_line = call
        .arg(0)
        .map_or(outer_start, |(start, _)| lines.line_index(start));
    let method_line = outer_start;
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
        let citation = file.citation(start, end);
        let stripped = strip_comments_in(&citation.snippet, AnchorLanguage::Go);
        if operation_anchor_matches_in(&stripped, method.as_str(), path, AnchorLanguage::Go) {
            return Some(citation);
        }
    }
    None
}

fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_go_files(repo, includes, options.include_tests)?;
    let mut parsed = Vec::with_capacity(files.len());
    for (index, (rel, path)) in files.iter().enumerate() {
        let source = fs::read_to_string(path)
            .map_err(|err| AdapterError::new(format!("go: failed to read {rel}: {err}")))?;
        parsed.push(parse_go_file(rel.clone(), source, index));
    }

    let module_path = read_module_path(repo);
    let mut graph = RouterGraph::new(&parsed, module_path.clone());
    graph.apply_all_inits();
    let calls: Vec<Vec<GoCall>> = parsed
        .iter()
        .map(|file| scan_calls(file.masked()))
        .collect();
    graph.prepare_prefix_calls(&calls);

    let schema_set = build_schema_set(&parsed);
    let schema_spans = schema_set.spans.clone();
    let handlers = func_index(&parsed);

    let mut routes: Vec<AdapterRoute> = Vec::new();
    let mut seen_routes: HashSet<RouteKey> = HashSet::new();
    let mut seen_exclusions: HashSet<RouteKey> = HashSet::new();

    for (file_index, file_calls) in calls.iter().enumerate() {
        let file = &parsed[file_index];
        for call in file_calls {
            let Some(registration) =
                classify_registration(&parsed, file_index, module_path.as_deref(), call)
            else {
                continue;
            };
            if registration.methods.is_empty() {
                // A `Method(<unresolved or unmodelled>, path, h)` registration:
                // report the path instead of silently dropping the route.
                let path = match &registration.path {
                    PathArg::Static(path) => path.clone(),
                    _ => DYNAMIC_PATH.to_owned(),
                };
                let reason = if registration.unsupported_method.is_some() {
                    REASON_UNSUPPORTED_METHOD
                } else {
                    REASON_DYNAMIC_URL
                };
                push_route_exclusion(
                    &mut exclusions,
                    &mut seen_exclusions,
                    Method::Get,
                    &path,
                    reason,
                );
                continue;
            }
            // `http` is the standard-library package unless a local binding
            // shadows it; any other receiver must resolve to a real router.
            let root_http = call
                .receiver
                .as_ref()
                .is_some_and(|receiver| receiver.fields.is_empty() && receiver.base == "http");
            let http_shadowed = root_http
                && graph
                    .resolve_binding(file_index, "http", call.open)
                    .is_some();
            let receiver_outcome = call
                .receiver
                .as_ref()
                .map_or(ReceiverOutcome::NotRouter, |receiver| {
                    graph.resolve_receiver(file_index, receiver, call.open, &call.callee)
                });
            let binding = match receiver_outcome {
                ReceiverOutcome::Router(binding) => Some(binding),
                ReceiverOutcome::NotRouter if root_http && !http_shadowed => None,
                ReceiverOutcome::NotRouter => continue,
                ReceiverOutcome::Unresolved => {
                    // A selector that could be a router field: fail closed with
                    // an exclusion, never a silent zero-route file.
                    for method in &registration.methods {
                        match &registration.path {
                            PathArg::Static(path) => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                path,
                                REASON_ROUTER_UNRESOLVED,
                            ),
                            PathArg::Dynamic => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            ),
                            PathArg::Unsupported => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            ),
                            PathArg::Invalid => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            ),
                            PathArg::Missing => push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_MISSING_PATH,
                            ),
                        }
                    }
                    continue;
                }
            };
            let outcome = match &binding {
                Some(binding) => graph.prefixes(binding),
                None => PrefixOutcome {
                    prefixes: BTreeSet::from([String::new()]),
                    fail_closed: false,
                },
            };
            let local_path = match &registration.path {
                PathArg::Static(path) => Some(path.clone()),
                _ => None,
            };
            if outcome.prefixes.is_empty() {
                if let Some(path) = &local_path {
                    for method in &registration.methods {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_exclusions,
                            *method,
                            path,
                            REASON_MOUNTED_ROUTER_UNRESOLVED,
                        );
                    }
                }
                continue;
            }
            for prefix in &outcome.prefixes {
                let path = match &registration.path {
                    PathArg::Static(local) => {
                        let joined = join_route_paths(prefix, local);
                        if !is_valid_route_path(&joined) {
                            for method in &registration.methods {
                                push_route_exclusion(
                                    &mut exclusions,
                                    &mut seen_exclusions,
                                    *method,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                );
                            }
                            continue;
                        }
                        joined
                    }
                    PathArg::Dynamic => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                DYNAMIC_PATH,
                                REASON_DYNAMIC_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::Unsupported => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                UNSUPPORTED_PATH,
                                REASON_UNSUPPORTED_PATH,
                            );
                        }
                        continue;
                    }
                    PathArg::Invalid => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_INVALID_URL,
                            );
                        }
                        continue;
                    }
                    PathArg::Missing => {
                        for method in &registration.methods {
                            push_route_exclusion(
                                &mut exclusions,
                                &mut seen_exclusions,
                                *method,
                                INVALID_PATH,
                                REASON_MISSING_PATH,
                            );
                        }
                        continue;
                    }
                };
                let template = normalize_path_template(&path);
                if !template.is_expressible() {
                    for method in &registration.methods {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_exclusions,
                            *method,
                            &path,
                            REASON_UNSUPPORTED_PATH_TEMPLATE,
                        );
                    }
                    continue;
                }
                for method in &registration.methods {
                    let Some(operation_citation) =
                        select_operation_citation(file, call, *method, &path)
                    else {
                        push_route_exclusion(
                            &mut exclusions,
                            &mut seen_exclusions,
                            *method,
                            &path,
                            REASON_OPERATION_SPAN_CAP,
                        );
                        continue;
                    };
                    if !seen_routes.insert(route_key(*method, &path)) {
                        continue;
                    }
                    let handler = resolve_handler(
                        &parsed,
                        module_path.as_deref(),
                        &handlers,
                        &calls,
                        file_index,
                        registration.handler,
                        &operation_citation,
                    );
                    let body = handler
                        .func
                        .as_ref()
                        .and_then(|func| Some((func.body_open?, func.body_close?)));
                    let (mut seeds, mut seed_unknown, mut nearby) = analyze_seeds(
                        &parsed[handler.func.as_ref().map_or(file_index, |func| func.file)],
                        handler.func.as_ref(),
                        body,
                        &schema_spans,
                    );
                    for wrapper in &handler.wrapper_closures {
                        let wrapper_body = wrapper.body_open.zip(wrapper.body_close);
                        let (extra_seeds, extra_unknown, extra_nearby) = analyze_seeds(
                            &parsed[wrapper.file],
                            Some(wrapper),
                            wrapper_body,
                            &schema_spans,
                        );
                        seeds.extend(extra_seeds);
                        seed_unknown |= extra_unknown;
                        nearby.extend(extra_nearby);
                    }
                    seeds.sort();
                    seeds.dedup();
                    let mut route = AdapterRoute::new(
                        *method,
                        path.clone(),
                        Transport::Http,
                        operation_citation,
                        handler.citation,
                    )
                    .with_schema_seeds(seeds, seed_unknown || handler.unknown)
                    .with_path_constraints(template.constraints.clone());
                    for (name, span) in nearby {
                        route = route.with_nearby_schema_span(name, span);
                    }
                    routes.push(route);
                }
            }
        }
    }

    for path in graph.unresolved_mount_exclusions.clone() {
        push_route_exclusion(
            &mut exclusions,
            &mut seen_exclusions,
            Method::Get,
            &path,
            REASON_MOUNTED_ROUTER_UNRESOLVED,
        );
    }
    for (binding, path, reason) in graph.dynamic_prefix_exclusions.clone() {
        let prefix = graph.known_prefix(&binding);
        let full = join_prefix(&prefix, &path);
        push_route_exclusion(
            &mut exclusions,
            &mut seen_exclusions,
            Method::Get,
            &full,
            reason,
        );
    }
    for (path, reason) in graph.prefix_limit_exclusions.clone() {
        push_route_exclusion(
            &mut exclusions,
            &mut seen_exclusions,
            Method::Get,
            &path,
            reason,
        );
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
        schemas: schema_set.schemas,
        exclusions,
        ..AdapterDiscovery::empty()
    })
}

// ---------------------------------------------------------------------------
// Status symbols
// ---------------------------------------------------------------------------

fn go_status_symbols(code: u16) -> &'static [&'static str] {
    match code {
        100 => &["http.StatusContinue"],
        101 => &["http.StatusSwitchingProtocols"],
        102 => &["http.StatusProcessing"],
        103 => &["http.StatusEarlyHints"],
        200 => &["http.StatusOK"],
        201 => &["http.StatusCreated"],
        202 => &["http.StatusAccepted"],
        203 => &["http.StatusNonAuthoritativeInfo"],
        204 => &["http.StatusNoContent"],
        205 => &["http.StatusResetContent"],
        206 => &["http.StatusPartialContent"],
        207 => &["http.StatusMultiStatus"],
        208 => &["http.StatusAlreadyReported"],
        226 => &["http.StatusIMUsed"],
        300 => &["http.StatusMultipleChoices"],
        301 => &["http.StatusMovedPermanently"],
        302 => &["http.StatusFound"],
        303 => &["http.StatusSeeOther"],
        304 => &["http.StatusNotModified"],
        305 => &["http.StatusUseProxy"],
        // 306 is reserved/unused in net/http and has no Status constant.
        307 => &["http.StatusTemporaryRedirect"],
        308 => &["http.StatusPermanentRedirect"],
        400 => &["http.StatusBadRequest"],
        401 => &["http.StatusUnauthorized"],
        402 => &["http.StatusPaymentRequired"],
        403 => &["http.StatusForbidden"],
        404 => &["http.StatusNotFound"],
        405 => &["http.StatusMethodNotAllowed"],
        406 => &["http.StatusNotAcceptable"],
        407 => &["http.StatusProxyAuthRequired"],
        408 => &["http.StatusRequestTimeout"],
        409 => &["http.StatusConflict"],
        410 => &["http.StatusGone"],
        411 => &["http.StatusLengthRequired"],
        412 => &["http.StatusPreconditionFailed"],
        413 => &["http.StatusRequestEntityTooLarge"],
        414 => &["http.StatusRequestURITooLong"],
        415 => &["http.StatusUnsupportedMediaType"],
        416 => &["http.StatusRequestedRangeNotSatisfiable"],
        417 => &["http.StatusExpectationFailed"],
        418 => &["http.StatusTeapot"],
        421 => &["http.StatusMisdirectedRequest"],
        422 => &["http.StatusUnprocessableEntity"],
        423 => &["http.StatusLocked"],
        424 => &["http.StatusFailedDependency"],
        425 => &["http.StatusTooEarly"],
        426 => &["http.StatusUpgradeRequired"],
        428 => &["http.StatusPreconditionRequired"],
        429 => &["http.StatusTooManyRequests"],
        431 => &["http.StatusRequestHeaderFieldsTooLarge"],
        451 => &["http.StatusUnavailableForLegalReasons"],
        500 => &["http.StatusInternalServerError"],
        501 => &["http.StatusNotImplemented"],
        502 => &["http.StatusBadGateway"],
        503 => &["http.StatusServiceUnavailable"],
        504 => &["http.StatusGatewayTimeout"],
        505 => &["http.StatusHTTPVersionNotSupported"],
        506 => &["http.StatusVariantAlsoNegotiates"],
        507 => &["http.StatusInsufficientStorage"],
        508 => &["http.StatusLoopDetected"],
        510 => &["http.StatusNotExtended"],
        511 => &["http.StatusNetworkAuthenticationRequired"],
        _ => &[],
    }
}

impl<'a> RouterGraph<'a> {
    /// Every router binding a mount-target expression can statically reach
    /// (used to fail those routers closed when the mount itself is unresolved).
    fn collect_bindings(
        &mut self,
        file: usize,
        start: usize,
        end: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
        out: &mut BTreeSet<BindingId>,
    ) {
        if depth > MAX_ROUTER_DEPTH {
            return;
        }
        let masked = self.files[file].masked().to_owned();
        let (start, end) = trim_range(&masked, start, end);
        if start >= end {
            return;
        }
        let mut text = masked[start..end].trim();
        while text.starts_with('(') && text.ends_with(')') {
            text = text[1..text.len() - 1].trim();
        }
        if let Some(rest) = text.strip_prefix('&') {
            let offset = end - rest.len();
            self.collect_bindings(file, offset, end, depth + 1, visiting, out);
            return;
        }
        let bytes = text.as_bytes();
        let Some((first, first_end)) = ident_at(text, 0) else {
            return;
        };
        let after = skip_ws(text, first_end);
        if bytes.get(after) == Some(&b'.') {
            let second_start = skip_ws(text, after + 1);
            let Some((second, second_end)) = ident_at(text, second_start) else {
                return;
            };
            let is_call = bytes.get(skip_ws(text, second_end)) == Some(&b'(');
            if first == "chi" && second == "NewRouter" {
                return;
            }
            if matches!(second, "With" | "Group") {
                if let Some(binding) = self.resolve_binding(file, first, start) {
                    out.insert(binding);
                }
                return;
            }
            if !is_call
                && let Some(expr) = self.receiver_expr_from_range(file, start, end)
                && let ReceiverOutcome::Router(binding) =
                    self.resolve_receiver(file, &expr, start, "mount")
            {
                out.insert(binding);
                return;
            }
            if let Some(dir) = self.import_dir(file, first) {
                self.collect_package_member(&dir, second, depth + 1, visiting, out);
            }
            let _ = is_call;
            return;
        }
        if bytes.get(after) == Some(&b'(') {
            let func = self.files[file]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(first) && func.receiver.is_none())
                .cloned();
            if let Some(func) = func {
                self.collect_function_returns(&func, depth + 1, visiting, out);
            }
            return;
        }
        if let Some(binding) = self.resolve_binding(file, first, start) {
            out.insert(binding);
        }
    }

    fn collect_package_member(
        &mut self,
        dir: &str,
        name: &str,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
        out: &mut BTreeSet<BindingId>,
    ) {
        let files: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| parent_dir(&file.rel) == dir)
            .map(|(index, _)| index)
            .collect();
        for file_index in &files {
            if let Some(var) = self.files[*file_index]
                .top_vars
                .iter()
                .find(|var| var.name == name)
            {
                out.insert(BindingId::new(*file_index, var.offset, name));
                return;
            }
        }
        for file_index in &files {
            if let Some(func) = self.files[*file_index]
                .funcs
                .iter()
                .find(|func| func.name.as_deref() == Some(name) && func.receiver.is_none())
            {
                let func = func.clone();
                self.collect_function_returns(&func, depth + 1, visiting, out);
                return;
            }
        }
    }

    fn collect_function_returns(
        &mut self,
        func: &FuncDecl,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
        out: &mut BTreeSet<BindingId>,
    ) {
        let key = (func.file, func.start);
        if !visiting.insert(key) {
            return;
        }
        for (start, end) in self.function_return_ranges(func) {
            self.collect_bindings(func.file, start, end, depth + 1, visiting, out);
        }
        visiting.remove(&key);
    }

    /// Expression ranges of every `return <expr>` in a function body.
    fn function_return_ranges(&self, func: &FuncDecl) -> Vec<(usize, usize)> {
        let (Some(open), Some(close)) = (func.body_open, func.body_close) else {
            return Vec::new();
        };
        let masked = self.files[func.file].masked();
        let body = &masked[open + 1..close];
        let mut ranges = Vec::new();
        let mut i = 0usize;
        while let Some(offset) = body[i..].find("return") {
            let start = i + offset;
            if !word_boundary(body, start, "return") {
                i = start + "return".len();
                continue;
            }
            let expr_start = skip_ws(body, start + "return".len());
            if expr_start >= body.len() || body.as_bytes()[expr_start] == b'\n' {
                i = expr_start;
                continue;
            }
            let expr_end = expression_end(body, expr_start);
            ranges.push((open + 1 + expr_start, open + 1 + expr_end));
            i = expr_end;
        }
        ranges
    }
}

#[cfg(test)]
mod tests;
