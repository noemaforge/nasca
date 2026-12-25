//! FastAPI adapter for Python API applications.
//!
//! # Scope
//!
//! Scans `--include`-scoped `.py` files for FastAPI route declarations and
//! Pydantic models. The scanner is token-aware: comments and string contents
//! are masked before any structural match, so a decorator inside a docstring or
//! a comment never becomes a route.
//!
//! - **Route decorators:** `@app.get(...)`, `@router.post(...)`,
//!   `@api_v1.delete(...)`, ... for the seven standard HTTP methods, plus
//!   `@router.api_route(path, methods=["GET", "POST"])` when the methods list is
//!   a static list of string literals. `@app.websocket(...)` is reported as an
//!   exclusion: a websocket endpoint is not an HTTP operation and OpenAPI
//!   cannot express it. A path spelled as an f-string resolves when every
//!   interpolation is static (`f"{API_PREFIX}/health"` with `API_PREFIX =
//!   "/api/v1"`); doubled braces unescape to a path parameter
//!   (`f"{API_PREFIX}/projects/{{project_id}}"` -> `/api/v1/projects/{project_id}`).
//! - **Path prefixes:** `APIRouter(prefix="/x")` and
//!   `include_router(router, prefix="/y")` compose transitively across nested
//!   routers (`/x/y/...` from the route outward). Prefixes follow the FastAPI
//!   order: route path, own router prefix, include prefix, parent router
//!   prefix, ..., app. Include and router declarations resolve across files
//!   through static `import` / `from ... import ...` bindings, and a binding
//!   assigned from a factory (`app = create_app()`) follows the factory's
//!   static `return` statements to the router it returns.
//! - **Static prefixes:** a prefix expression that is a string literal, `None`,
//!   an f-string whose interpolations are all static, or a dotted name bound to
//!   exactly one string literal in the scanned tree (a module constant or a
//!   settings/class attribute such as `settings.API_V1_STR = "/api/v1"`)
//!   resolves to that literal. Anything else is a dynamic prefix and fails
//!   closed as an exclusion.
//! - **Handler citations:** the `def` / `async def` declaration through the end
//!   of its signature colon.
//! - **Operation citations:** the widest window around the route decorator
//!   and handler that fits the 16-line cap and passes the Python operation
//!   anchor, narrowed only when the anchor rejects it. Decorators mounted
//!   under a router prefix anchor on the decorator path as a suffix of the
//!   emitted path.
//!
//! # Parameters, bodies and responses
//!
//! Handler signatures are parsed for `Query` / `Path` / `Header` / `Cookie` /
//! `Body` / `Form` / `File` parameters, defaults and requiredness, `Depends`
//! dependencies, Pydantic body models, `response_model=...`, `responses={...}`
//! models and return annotations. The route task payload has no parameter
//! field the adapter could fill, so these facts feed the outputs it *can*
//! carry:
//!
//! - `schema_seeds` (and the reachability closure, issue #90) from every model
//!   referenced by a body parameter, `response_model`, `responses` models, a
//!   query-model parameter, or the return annotation; `schema_seed_unknown` is
//!   set when the handler carries no annotation at all.
//! - `nearby_schema_spans` for every discovered Pydantic model referenced by
//!   the handler, so a drafter can `$ref` them from the claim.
//! - `security` ([`SecurityHint`]): `requires_auth` when a `Depends(...)` /
//!   `Security(...)` / decorator dependency looks like an auth guard
//!   (`HTTPBearer`, `OAuth2PasswordBearer`, `get_current_user`, ...), including
//!   router- and app-level dependencies. Every `Security(...)` dependency
//!   counts, as does any dependency name containing an auth-ish fragment
//!   (`auth`, `token`, `require`, `parent`, `current_user`, `get_current`,
//!   `login`, `permission`); plain data dependencies such as `get_db` do not.
//! - `path_constraints` from a `Path(..., pattern="...")` path parameter.
//!
//! `status_code=`, `responses=` statuses and `HTTPException` statuses are not
//! stored on the route claim: the claim's source spans already contain them and
//! the agent drafts the responses, with `status_symbols` providing the
//! `status.HTTP_...` anchor spellings.
//!
//! # Pydantic schemas (Phase 1.5)
//!
//! `class X(BaseModel):` (and `SQLModel`, which is Pydantic underneath) becomes
//! one shared schema. Each field exposes [`AdapterProperty`] metadata keyed by
//! wire name: `rust_name` is the declaration name, `wire_name` is the
//! `Field(alias=...)` alias when present, `schema_type` comes from the
//! annotation, `required` is false for an `Optional` annotation or any default,
//! `nullable` is true for `Optional[T]` / `T | None`, `item_type` for arrays,
//! and `type_name`/`type_refs` for nested models. The members of an `Enum`,
//! `StrEnum` or `IntEnum` class are recorded as its allowed values
//! ([`AdapterEnumValue`]), provided that every one of them can be read.
//!
//! Not interpreted: `Config`/`model_config` `alias_generator`, validators,
//! computed fields, discriminated unions and Pydantic generic specialization.
//! Such a field keeps its declaration name and mapped annotation type.
//!
//! # Exclusions
//!
//! Route exclusions use stable reasons: `dynamic_url` (computed decorator
//! path that could not be resolved), `invalid_url`, `unsupported_path_template`
//! (wildcards/optional segments), `router_unresolved` (decorator owner cannot
//! be resolved), `router_prefix_unresolved` (dynamic prefix or unresolved
//! include chain; the known prefix is kept with a `<router-prefix-unresolved>`
//! segment), `hidden_from_schema` (`include_in_schema=False` on the route,
//! its router, or an `include_router` along the mount path), and
//! `operation_citation_exceeds_span_cap` /
//! `operation_anchor_unavailable` / `handler_citation_exceeds_span_cap` for
//! citation failures. `websocket_route` marks a websocket decorator.
//!
//! # App metadata
//!
//! `FastAPI(title=..., version=...)` (dotted, annotated, or via a variable)
//! seeds the assembled OpenAPI `info.title` / `info.version`. Values resolve
//! through the tree-wide constant index (a literal, a uniquely bound dotted
//! constant such as `__version__` or `settings.TITLE`, or a static f-string);
//! dynamic, blank, or ambiguous values are dropped and disagreeing
//! declarations cancel. Seeds are carried on [`AdapterDiscovery::title`] /
//! [`AdapterDiscovery::version`] and only fill empty workspace metadata at
//! the App layer, so `assemble --title` / `--api-version` always win.
//!
//! By default (issue #86) `.py` files under any `tests/` directory segment and
//! files named `test_*.py`, `*_test.py`, or `conftest.py` are skipped and
//! reported as [`AdapterExclusion::test_code`] entries; `DiscoverOptions
//! { include_tests: true }` scans them normally.
//!
//! # Implementation notes
//!
//! The scanner is std-only: no Python parser dependency. Its masking, literal,
//! and annotation helpers mirror `python_ha.rs` (each adapter keeps its own
//! copy so they stay self-contained), with the schema mapping extended for
//! Pydantic field metadata.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, RouteKey, Transport};
use crate::core::fragment::{Citation, EnumValue, SchemaType, SourceKind, is_valid_route_path};
use crate::core::value_source::python_text;
use crate::io::citation_reader::{AnchorLanguage, MAX_SPAN_LINE_DIFF, operation_anchor_matches_in};

use super::{
    AdapterDiscovery, AdapterEnumValue, AdapterError, AdapterExclusion, AdapterProperty,
    AdapterRoute, AdapterSchema, DiscoverOptions, FrameworkAdapter, GlobPattern, SecurityHint,
    path_template::normalize_path_template, route_key,
};

// ---------------------------------------------------------------------------
// Stable reasons and sentinels
// ---------------------------------------------------------------------------

const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_INVALID_URL: &str = "invalid_url";
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";
const REASON_ROUTER_UNRESOLVED: &str = "router_unresolved";
const REASON_ROUTER_PREFIX_UNRESOLVED: &str = "router_prefix_unresolved";
const REASON_WEBSOCKET_ROUTE: &str = "websocket_route";
const REASON_DYNAMIC_METHODS: &str = "dynamic_methods";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_OPERATION_ANCHOR: &str = "operation_anchor_unavailable";
const REASON_HANDLER_SPAN_CAP: &str = "handler_citation_exceeds_span_cap";
const REASON_HIDDEN_FROM_SCHEMA: &str = "hidden_from_schema";

/// Wildcard exclusion path used when nothing better is known.
const UNKNOWN_PATH: &str = "/*";
/// Sentinel exclusion path for computed decorator paths.
///
/// The hyphen keeps it a non-simple-identifier segment, so
/// [`super::canonical_route_path`] leaves it literal instead of collapsing it
/// to `{}` (it cannot collide with a real `/{id}` route).
const DYNAMIC_PATH: &str = "/<dynamic-url>";
/// Sentinel segment for a router chain whose prefix cannot be resolved.
const UNRESOLVED_PREFIX_SEGMENT: &str = "/<router-prefix-unresolved>";
/// Sentinel segment for a decorator owner that cannot be resolved at all.
const UNRESOLVED_ROUTER_PATH: &str = "/<router-unresolved>";

/// HTTP methods in deterministic report order.
const METHOD_ORDER: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];

/// Sort method lists into deterministic report order.
fn order_methods(methods: &mut [Method]) {
    methods.sort_by_key(|method| {
        METHOD_ORDER
            .iter()
            .position(|candidate| candidate == method)
            .unwrap_or(METHOD_ORDER.len())
    });
}

/// Bounds for cheap `detect` repository probing.
const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Directory names skipped by detection and discovery.
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "__pycache__",
    ".venv",
    "venv",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    "dist",
    "build",
    "site-packages",
];

/// Python's tab stop for indentation columns.
const TAB_WIDTH: usize = 8;

/// Bounds for router prefix propagation.
const MAX_ROUTER_RESOLVE_DEPTH: usize = 8;
const MAX_MOUNT_DEPTH: usize = 32;
const MAX_MOUNTS_PER_ROUTER: usize = 16;
const MAX_PREFIX_BYTES: usize = 512;
const MAX_PROPAGATION_VISITS: usize = 4096;

// ---------------------------------------------------------------------------
// Adapter
// ---------------------------------------------------------------------------

/// FastAPI adapter.
#[derive(Debug, Default)]
pub struct FastApiAdapter;

impl FrameworkAdapter for FastApiAdapter {
    fn id(&self) -> &'static str {
        "fastapi"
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
        status_symbols_for(code)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        IMPLICIT_OK_MARKERS
    }
}

/// Implicit-200 return-expression markers for FastAPI handlers.
///
/// The bare `return ` marker is Python-only evidence (see
/// [`crate::io::citation_reader::implicit_ok_marker_applies`]): a plain
/// `return x` is FastAPI's default 200 success response, while `return`
/// statements in Rust or JavaScript handlers are unrelated.
const IMPLICIT_OK_MARKERS: &[&str] = &[
    "JSONResponse(",
    "ORJSONResponse(",
    "PlainTextResponse(",
    "Response(",
    "return {",
    "return [",
    "return ",
];

/// Starlette/FastAPI `status` module spellings accepted for `code`.
fn status_symbols_for(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["status.HTTP_200_OK"],
        201 => &["status.HTTP_201_CREATED"],
        202 => &["status.HTTP_202_ACCEPTED"],
        204 => &["status.HTTP_204_NO_CONTENT"],
        400 => &["status.HTTP_400_BAD_REQUEST"],
        401 => &["status.HTTP_401_UNAUTHORIZED"],
        403 => &["status.HTTP_403_FORBIDDEN"],
        404 => &["status.HTTP_404_NOT_FOUND"],
        405 => &["status.HTTP_405_METHOD_NOT_ALLOWED"],
        409 => &["status.HTTP_409_CONFLICT"],
        422 => &["status.HTTP_422_UNPROCESSABLE_ENTITY"],
        429 => &["status.HTTP_429_TOO_MANY_REQUESTS"],
        500 => &["status.HTTP_500_INTERNAL_SERVER_ERROR"],
        502 => &["status.HTTP_502_BAD_GATEWAY"],
        503 => &["status.HTTP_503_SERVICE_UNAVAILABLE"],
        504 => &["status.HTTP_504_GATEWAY_TIMEOUT"],
        _ => &[],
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
        let is_py = path.extension().and_then(|ext| ext.to_str()) == Some("py");
        let is_hint = matches!(
            name.as_ref(),
            "pyproject.toml" | "setup.py" | "setup.cfg" | "Pipfile" | "poetry.lock"
        ) || (name.starts_with("requirements") && name.ends_with(".txt"));
        if !is_py && !is_hint {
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
        if is_hint {
            if content.to_ascii_lowercase().contains("fastapi") {
                return true;
            }
        } else if py_imports_module(&content, "fastapi") || py_mentions_fastapi_decorators(&content)
        {
            return true;
        }
    }
    false
}

fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

/// Whether `content` has an `import <module>` / `from <module>...` line.
fn py_imports_module(content: &str, module: &str) -> bool {
    content.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        let rest = if let Some(rest) = line.strip_prefix("import ") {
            rest
        } else if let Some(rest) = line.strip_prefix("from ") {
            rest
        } else {
            return false;
        };
        rest.split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|part| !part.is_empty())
            .any(|part| part == module || part.starts_with(&format!("{module}.")))
    })
}

/// Whether `content` looks like FastAPI route code even without an import
/// (for example a router module that imports only from a local package).
fn py_mentions_fastapi_decorators(content: &str) -> bool {
    if content.contains("APIRouter(") || content.contains("include_router(") {
        return true;
    }
    content.lines().any(|line| {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix('@') else {
            return false;
        };
        let end = rest
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.'))
            .unwrap_or(rest.len());
        let callee = &rest[..end];
        let Some((owner, method)) = callee.rsplit_once('.') else {
            return false;
        };
        let owner_last = owner.rsplit('.').next().unwrap_or(owner);
        let fastapi_owner = owner_last == "app"
            || owner_last == "api"
            || owner_last == "router"
            || owner_last.ends_with("router")
            || owner_last.ends_with("_api");
        fastapi_owner
            && matches!(
                method,
                "get"
                    | "post"
                    | "put"
                    | "patch"
                    | "delete"
                    | "head"
                    | "options"
                    | "api_route"
                    | "websocket"
            )
    })
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

type CollectedPyFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_py_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedPyFiles, AdapterError> {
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

/// Whether a repo-relative Python path is test code: under a `tests/`
/// directory, or a `test_*.py`, `*_test.py`, or `conftest.py` file.
fn is_python_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    if directories.contains(&"tests") {
        return true;
    }
    (*file_name).ends_with(".py")
        && ((*file_name).starts_with("test_")
            || (*file_name).ends_with("_test.py")
            || *file_name == "conftest.py")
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
            "fastapi: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "fastapi: failed to read directory entry in {}: {err}",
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
                "fastapi: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("py")
        {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_python_test_path(&rel) {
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
// Citation helpers
// ---------------------------------------------------------------------------

/// Build a citation for the 0-based inclusive line range `start..=end`,
/// clamping to the file and to the anti-gaming span cap.
fn build_citation(lines: &[String], rel: &str, start: usize, end: usize) -> Citation {
    if lines.is_empty() {
        return Citation {
            file: rel.to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: String::new(),
        };
    }
    let last = lines.len() - 1;
    let start = start.min(last);
    let end = end
        .min(start + MAX_SPAN_LINE_DIFF as usize)
        .min(last)
        .max(start);
    Citation {
        file: rel.to_owned(),
        start_line: (start + 1) as u32,
        end_line: (end + 1) as u32,
        snippet: lines[start..=end].join("\n"),
    }
}

fn span_fits(start: usize, end: usize) -> bool {
    start.abs_diff(end) <= MAX_SPAN_LINE_DIFF as usize
}

// ---------------------------------------------------------------------------
// Python masking (strings + comments)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum PyStringState {
    Code,
    Single(u8),
    Triple(u8),
}

/// One source line with string contents and comments blanked out.
///
/// `text` has exactly the same byte length as the original line, so byte
/// positions found in the masked text index the original line directly.
struct MaskedLine {
    text: String,
    indent: usize,
    /// Whether the line starts a logical statement at bracket depth 0 (not a
    /// continuation line or a blank/comment-only line).
    statement: bool,
}

/// Indentation width in columns, expanding tabs to Python's 8-column stops.
fn indent_width(text: &str) -> usize {
    let mut width = 0usize;
    for byte in text.bytes() {
        match byte {
            b' ' => width += 1,
            b'\t' => width = (width / TAB_WIDTH + 1) * TAB_WIDTH,
            b'\x0c' => width = 0,
            _ => break,
        }
    }
    width
}

fn utf8_width(byte: u8) -> usize {
    if byte < 0x80 {
        1
    } else if byte < 0xe0 {
        2
    } else if byte < 0xf0 {
        3
    } else {
        4
    }
}

fn mask_source(source: &str) -> Vec<MaskedLine> {
    let mut state = PyStringState::Code;
    let mut depth = 0usize;
    let mut continued = false;
    let mut out = Vec::new();
    for line in source.lines() {
        let depth_start = depth;
        let mut bytes = line.as_bytes().to_vec();
        let mut i = 0usize;
        while i < bytes.len() {
            match state {
                PyStringState::Triple(quote) => {
                    if bytes[i] == quote
                        && bytes.get(i + 1) == Some(&quote)
                        && bytes.get(i + 2) == Some(&quote)
                    {
                        bytes[i..i + 3].fill(b' ');
                        state = PyStringState::Code;
                        i += 3;
                    } else {
                        bytes[i] = b' ';
                        i += 1;
                    }
                }
                PyStringState::Single(quote) => {
                    if bytes[i] == b'\\' {
                        bytes[i] = b' ';
                        let next = i + 1;
                        if next < bytes.len() {
                            let end = (next + utf8_width(bytes[next])).min(bytes.len());
                            bytes[next..end].fill(b' ');
                            i = end;
                        } else {
                            i += 1;
                        }
                    } else if bytes[i] == quote {
                        bytes[i] = b' ';
                        state = PyStringState::Code;
                        i += 1;
                    } else {
                        bytes[i] = b' ';
                        i += 1;
                    }
                }
                PyStringState::Code => match bytes[i] {
                    b'#' => {
                        bytes[i..].fill(b' ');
                        i = bytes.len();
                    }
                    quote @ (b'\'' | b'"') => {
                        let triple =
                            bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote);
                        if triple {
                            bytes[i..i + 3].fill(b' ');
                            state = PyStringState::Triple(quote);
                            i += 3;
                        } else {
                            bytes[i] = b' ';
                            state = PyStringState::Single(quote);
                            i += 1;
                        }
                    }
                    b'(' | b'[' | b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b')' | b']' | b'}' => {
                        depth = depth.saturating_sub(1);
                        i += 1;
                    }
                    _ => i += 1,
                },
            }
        }
        let ends_with_backslash = line.trim_end().ends_with('\\');
        if matches!(state, PyStringState::Single(_)) && !ends_with_backslash {
            // Invalid Python (unterminated single-line string): fail safe by
            // treating the rest of the file as code again.
            state = PyStringState::Code;
        }
        let text = String::from_utf8(bytes).expect("masking preserves UTF-8");
        let indent = indent_width(&text);
        let statement = depth_start == 0 && !text.trim().is_empty() && !continued;
        out.push(MaskedLine {
            text,
            indent,
            statement,
        });
        continued = ends_with_backslash;
    }
    out
}

// ---------------------------------------------------------------------------
// Small lexical helpers
// ---------------------------------------------------------------------------

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn scan_ident_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    end
}

fn leading_ident(text: &str) -> &str {
    let bytes = text.as_bytes();
    if bytes.first().copied().is_none_or(|b| !is_ident_start(b)) {
        return "";
    }
    &text[..scan_ident_end(text, 0)]
}

fn keyword_rest<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(keyword)?;
    if rest.is_empty() || rest.starts_with(|ch: char| ch.is_whitespace()) {
        Some(rest)
    } else {
        None
    }
}

fn skip_ws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

/// Position of the bracket matching the one at `(start_line, start_col)`.
fn find_matching_bracket(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
    open: u8,
    close: u8,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(start_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            if byte == open {
                depth += 1;
            } else if byte == close {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some((line_idx, col));
                }
            }
        }
    }
    None
}

/// Position of the first `:` at bracket depth 0 at or after `(start_line,
/// start_col)`, returning both line and column.
fn find_statement_colon_pos(
    masked: &[MaskedLine],
    start_line: usize,
    start_col: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (line_idx, line) in masked.iter().enumerate().skip(start_line) {
        let bytes = line.text.as_bytes();
        let from = if line_idx == start_line { start_col } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b':' if depth == 0 => return Some((line_idx, col)),
                _ => {}
            }
        }
    }
    None
}

fn masked_joined_offset(
    masked: &[MaskedLine],
    base_line: usize,
    line_idx: usize,
    col: usize,
) -> usize {
    let mut offset = 0usize;
    for line in masked.iter().take(line_idx).skip(base_line) {
        offset += line.text.len() + 1;
    }
    offset + col
}

fn line_for_joined_offset(base_line: usize, joined: &str, offset: usize) -> usize {
    base_line + joined[..offset.min(joined.len())].matches('\n').count()
}

fn logical_statement_end(masked: &[MaskedLine], start: usize) -> usize {
    let mut depth = 0usize;
    for (idx, line) in masked.iter().enumerate().skip(start) {
        for &byte in line.text.as_bytes() {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        let continued = line.text.trim_end().ends_with('\\');
        if depth == 0 && !continued {
            return idx;
        }
    }
    masked.len().saturating_sub(1)
}

fn find_assignment_eq(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0
                && bytes.get(i + 1) != Some(&b'=')
                && (i == 0 || !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>')) =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Advance past a Python string literal starting at `start` (the opening
/// quote).
fn advance_py_string(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    if start >= bytes.len() {
        return start;
    }
    let quote = bytes[start];
    let triple = bytes.get(start + 1) == Some(&quote) && bytes.get(start + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let mut i = start + delim;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i = (i + utf8_width(bytes[i])).min(bytes.len());
            }
            continue;
        }
        if bytes[i] == quote {
            if triple {
                if bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote) {
                    return i + 3;
                }
                i += 1;
            } else {
                return i + 1;
            }
        } else if !triple && bytes[i] == b'\n' {
            return i;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// Find the matching delimiter for `open_idx` in a string expression,
/// ignoring delimiters inside string literals.
fn matching_py_delim(text: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == open {
            depth += 1;
        } else if byte == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Find the first `target` byte at bracket depth 0 outside string literals.
fn find_top_level_byte(text: &str, target: u8) -> Option<usize> {
    find_top_level_byte_from(text, 0, target)
}

fn find_top_level_byte_from(text: &str, from: usize, target: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = from.min(bytes.len());
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == target && depth == 0 {
            return Some(i);
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split `text` on `separator` at bracket depth 0 outside string literals.
fn split_top_level_py(text: &str, separator: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        if byte == separator && depth == 0 {
            parts.push(&text[start..i]);
            start = i + 1;
        } else {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

/// Strip balanced outer parentheses around a type/validator expression.
fn strip_outer_parens(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !trimmed.starts_with('(') {
            return trimmed;
        }
        if matching_py_delim(trimmed, 0, b'(', b')') == Some(trimmed.len() - 1) {
            text = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

fn is_simple_py_identifier(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    is_ident_start(first) && bytes.iter().skip(1).all(|byte| is_ident_byte(*byte))
}

fn is_dotted_identifier(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed
        .split('.')
        .all(|part| is_simple_py_identifier(part.trim()))
}

fn last_dotted_component(text: &str) -> &str {
    text.rsplit('.').next().unwrap_or(text).trim()
}

/// Parse a simple `callee(args)` expression, returning the dotted callee and
/// the raw argument text when the matching `)` closes the whole expression.
fn parse_python_call(expr: &str) -> Option<(&str, &str)> {
    let trimmed = expr.trim();
    let open = find_top_level_byte(trimmed, b'(')?;
    let close = matching_py_delim(trimmed, open, b'(', b')')?;
    if close != trimmed.len() - 1 {
        return None;
    }
    let callee = trimmed[..open].trim();
    if !is_dotted_identifier(callee) {
        return None;
    }
    Some((callee, &trimmed[open + 1..close]))
}

fn find_py_generic(text: &str) -> Option<(&str, &str)> {
    let open = find_top_level_byte(text, b'[')?;
    let close = matching_py_delim(text, open, b'[', b']')?;
    if close != text.len() - 1 {
        return None;
    }
    let base = text[..open].trim();
    if base.is_empty() {
        return None;
    }
    Some((base, text[open + 1..close].trim()))
}

fn source_range(
    lines: &[String],
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> String {
    if start_line == end_line {
        return lines[start_line][start_col..end_col].to_owned();
    }
    let mut text = lines[start_line][start_col..].to_owned();
    for line in lines.iter().take(end_line).skip(start_line + 1) {
        text.push('\n');
        text.push_str(line);
    }
    text.push('\n');
    text.push_str(&lines[end_line][..end_col]);
    text
}

// ---------------------------------------------------------------------------
// Python string-literal scanning
// ---------------------------------------------------------------------------

/// One string literal found in source text.
struct PyLiteral {
    /// Literal content, or `None` for an f-string (dynamic).
    value: Option<String>,
    start: usize,
    end: usize,
}

fn is_py_string_prefix(ident: &str) -> bool {
    !ident.is_empty()
        && ident.len() <= 2
        && ident
            .bytes()
            .all(|byte| matches!(byte, b'r' | b'R' | b'b' | b'B' | b'u' | b'U' | b'f' | b'F'))
}

fn parse_py_literal(text: &str, quote_idx: usize, quote: u8) -> (PyLiteral, usize) {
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
fn scan_py_literals(text: &str) -> Vec<PyLiteral> {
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
fn is_ignorable_gap(gap: &str) -> bool {
    gap.split('\n').all(|line| {
        let code = line.split('#').next().unwrap_or("");
        code.trim().is_empty()
    })
}

/// Static value of one expression that consists solely of string literals
/// (implicit concatenation is joined). Returns the value and the offset of the
/// first literal within `element`.
fn element_static_value(element: &str) -> Option<(String, usize)> {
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
struct PyTypeInfo {
    schema_type: SchemaType,
    optional: bool,
    items: Vec<PyTypeInfo>,
    type_name: Option<String>,
    type_refs: Vec<String>,
}

impl PyTypeInfo {
    fn new(schema_type: SchemaType) -> Self {
        Self {
            schema_type,
            optional: false,
            items: Vec::new(),
            type_name: None,
            type_refs: Vec::new(),
        }
    }

    fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    fn with_item(mut self, item: PyTypeInfo) -> Self {
        for name in &item.type_refs {
            if !self.type_refs.contains(name) {
                self.type_refs.push(name.clone());
            }
        }
        self.items.push(item);
        self
    }

    fn named(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        if !self.type_refs.contains(&name) {
            self.type_refs.push(name.clone());
        }
        self.type_name = Some(name);
        self
    }

    fn with_refs(mut self, refs: impl IntoIterator<Item = String>) -> Self {
        for name in refs {
            if !self.type_refs.contains(&name) {
                self.type_refs.push(name);
            }
        }
        self
    }

    fn first_item(&self) -> Option<&PyTypeInfo> {
        self.items.first()
    }
}

fn is_none_type(text: &str) -> bool {
    matches!(last_dotted_component(text.trim()), "None" | "NoneType")
}

fn parse_union_parts(parts: &[&str]) -> PyTypeInfo {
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
fn parse_annotation(text: &str) -> PyTypeInfo {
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

fn annotation_wrapper_name(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let head = trimmed.split('[').next()?.trim();
    Some(last_dotted_component(head))
}

/// Remove `#` comments while preserving every byte length (comments become
/// spaces), so offsets still index the original line text.
fn strip_py_comments_preserve_len(source: &str) -> String {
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

// ---------------------------------------------------------------------------
// Parsed file model
// ---------------------------------------------------------------------------

/// A resolved or unresolved path prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PrefixValue {
    Static(String),
    Dynamic,
}

impl PrefixValue {
    fn known(&self) -> &str {
        match self {
            Self::Static(prefix) => prefix,
            Self::Dynamic => "",
        }
    }

    fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }
}

/// What a `FastAPI(...)` / `APIRouter(...)` assignment declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouterKind {
    App,
    Router,
}

#[derive(Debug, Clone)]
struct RouterDecl {
    name: String,
    kind: RouterKind,
    prefix_expr: Option<String>,
    prefix: PrefixValue,
    dependencies: Vec<String>,
    /// `title=` expression (`FastAPI(title=...)`), resolved after the
    /// tree-wide constant index exists.
    title_expr: Option<String>,
    /// Resolved `title=` value, when statically known.
    title: Option<String>,
    /// `version=` expression (`FastAPI(version=__version__)`).
    version_expr: Option<String>,
    /// Resolved `version=` value, when statically known.
    version: Option<String>,
    /// `include_in_schema=` on the router constructor (`None` when absent or
    /// not statically known).
    include_in_schema: Option<bool>,
}

#[derive(Debug, Clone)]
struct IncludeCall {
    owner: String,
    target: String,
    prefix_expr: Option<String>,
    prefix: PrefixValue,
    dependencies: Vec<String>,
    /// `include_in_schema=` on the `include_router` call (`None` when absent
    /// or not statically known). Inherited by every route below the mount.
    include_in_schema: Option<bool>,
}

/// One `<owner>.add_api_route(...)` registration.
///
/// Only hidden registrations are reported (as [`REASON_HIDDEN_FROM_SCHEMA`]
/// exclusions): `include_in_schema=False` on the call, on the owner router, or
/// on an `include_router` along the mount path. Visible `add_api_route` calls
/// are not part of the supported discovery surface and produce no task.
#[derive(Debug, Clone)]
struct ApiRouteCall {
    owner: String,
    path: PathArg,
    methods: Vec<Method>,
    include_in_schema: Option<bool>,
}

/// One static or dynamic route path from a decorator.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PathArg {
    Static {
        value: String,
        line: usize,
    },
    /// Not statically known at parse time. `expr` is kept so the expression can
    /// be re-evaluated once the tree-wide constant index exists (an f-string
    /// such as `f"{API_PREFIX}/health"` is resolvable even though it is not a
    /// plain literal).
    Dynamic {
        line: usize,
        expr: String,
    },
    Missing {
        line: usize,
    },
}

impl PathArg {
    fn line(&self) -> usize {
        match self {
            Self::Static { line, .. } | Self::Dynamic { line, .. } | Self::Missing { line } => {
                *line
            }
        }
    }
}

/// One route decorator, already expanded per HTTP method.
#[derive(Debug, Clone)]
struct DecoratorRoute {
    method: Method,
    decorator_start: usize,
    decorator_end: usize,
    owner: String,
    path: PathArg,
    response_models: Vec<String>,
    response_schema_refs: Vec<String>,
    dependencies: Vec<String>,
    name: Option<String>,
    /// `include_in_schema=` on the decorator (`None` when absent or not
    /// statically known). `Some(false)` hides the operation from the schema.
    include_in_schema: Option<bool>,
}

/// One handler parameter with its annotation and default text.
#[derive(Debug, Clone)]
struct ParamInfo {
    name: String,
    annotation: Option<String>,
    default: Option<String>,
}

#[derive(Debug, Clone)]
struct HandlerInfo {
    name: String,
    def_line: usize,
    sig_end_line: usize,
    params: Vec<ParamInfo>,
    return_refs: Vec<String>,
    has_annotation: bool,
}

#[derive(Debug, Clone)]
struct RouteDecl {
    route: DecoratorRoute,
    handler: HandlerInfo,
}

#[derive(Debug, Clone)]
enum ImportKind {
    Module {
        module: String,
        alias: Option<String>,
    },
    From {
        module: String,
        level: usize,
        names: Vec<(String, Option<String>)>,
    },
}

#[derive(Debug, Clone)]
struct ImportDecl {
    kind: ImportKind,
}

struct ParsedFile {
    rel: String,
    module: String,
    is_package: bool,
    lines: Vec<String>,
    masked: Vec<MaskedLine>,
    imports: Vec<ImportDecl>,
    routers: Vec<RouterDecl>,
    includes: Vec<IncludeCall>,
    api_route_calls: Vec<ApiRouteCall>,
    routes: Vec<RouteDecl>,
    route_exclusions: Vec<AdapterExclusion>,
    schemas: Vec<SchemaClassDecl>,
    /// Module-level `Name = Annotated[...]` aliases, expanded in handler
    /// annotations (bounded, cycle-safe).
    aliases: HashMap<String, String>,
    /// Variables bound to an auth scheme constructor (`security =
    /// HTTPBearer()`), recognized as auth guards when used in `Depends(...)`.
    auth_names: HashSet<String>,
    /// `name = callee(...)` call bindings that are not router declarations
    /// (`app = create_app()`), followed to the router a factory returns.
    /// `None` when one name is bound to different callees.
    factory_bindings: HashMap<String, Option<String>>,
    /// Dotted expressions returned by each function (nested functions
    /// excluded).
    function_returns: HashMap<String, Vec<String>>,
}

// ---------------------------------------------------------------------------
// File parsing
// ---------------------------------------------------------------------------

const HTTP_METHOD_NAMES: &[(&str, Method)] = &[
    ("get", Method::Get),
    ("post", Method::Post),
    ("put", Method::Put),
    ("patch", Method::Patch),
    ("delete", Method::Delete),
    ("head", Method::Head),
    ("options", Method::Options),
];

fn method_for_decorator(name: &str) -> Option<Method> {
    HTTP_METHOD_NAMES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, method)| *method)
}

fn parse_file(rel: &str, source: &str) -> ParsedFile {
    let lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let masked = mask_source(source);
    let is_package = rel.ends_with("/__init__.py") || rel == "__init__.py";
    let module = module_name_for(rel);
    let imports = scan_imports(&masked);
    let routers = scan_routers(&masked, &lines);
    let includes = scan_includes(&masked, &lines);
    let api_route_calls = scan_api_route_calls(&masked, &lines);
    let (routes, route_exclusions) = scan_route_decorators(&masked, &lines);
    let aliases = scan_annotation_aliases(&masked, &lines);
    let auth_names = scan_auth_names(&masked, &lines);
    let factory_bindings = scan_factory_bindings(&masked, &lines);
    let function_returns = scan_function_returns(&masked, &lines);
    let mut parsed = ParsedFile {
        rel: rel.to_owned(),
        module,
        is_package,
        lines,
        masked,
        imports,
        routers,
        includes,
        api_route_calls,
        routes,
        route_exclusions,
        schemas: Vec::new(),
        aliases,
        auth_names,
        factory_bindings,
        function_returns,
    };
    parsed.schemas = scan_schemas_in_file(&parsed);
    parsed
}

/// Module-level `Name = Annotated[...]` / `Name: TypeAlias = Annotated[...]`
/// aliases used to expand handler annotations.
fn scan_annotation_aliases(masked: &[MaskedLine], lines: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
            || keyword_rest(trimmed, "if").is_some()
        {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined_masked = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = lines[i..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        if let Some(eq) = find_assignment_eq(&joined_masked, 0) {
            let left = joined_masked[..eq].trim();
            let name = left
                .split(':')
                .next()
                .unwrap_or(left)
                .trim()
                .rsplit('.')
                .next()
                .unwrap_or("")
                .trim();
            let value = clean_orig[eq + 1..].trim();
            if is_simple_py_identifier(name) && value.starts_with("Annotated[") {
                out.entry(name.to_owned())
                    .or_insert_with(|| value.to_owned());
            }
        }
        i = end + 1;
    }
    out
}

/// Variables assigned an auth scheme constructor (`security = HTTPBearer()`),
/// so `Depends(security)` is recognized as an auth guard.
fn scan_auth_names(masked: &[MaskedLine], lines: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let text = &line.text;
        let Some(eq) = find_assignment_eq(text, 0) else {
            continue;
        };
        let left = text[..eq].trim();
        let name = left
            .split(':')
            .next()
            .unwrap_or(left)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim();
        if !is_simple_py_identifier(name) {
            continue;
        }
        let end = logical_statement_end(masked, line_idx);
        let joined_orig = lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let rhs = clean_orig[eq + 1..].trim();
        if !extract_security_schemes(rhs).is_empty() {
            out.insert(name.to_owned());
        }
    }
    out
}

/// Simple call bindings (`name = callee(...)`), used to follow `app =
/// create_app()` to the router a factory returns.
fn scan_factory_bindings(
    masked: &[MaskedLine],
    lines: &[String],
) -> HashMap<String, Option<String>> {
    let mut out: HashMap<String, Option<String>> = HashMap::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        if trimmed.starts_with('@') {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined_masked = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = lines[i..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let Some(eq) = find_assignment_eq(&joined_masked, 0) else {
            i = end + 1;
            continue;
        };
        let left = joined_masked[..eq].trim();
        let name = left
            .split(':')
            .next()
            .unwrap_or(left)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim();
        if !is_simple_py_identifier(name) {
            i = end + 1;
            continue;
        }
        let rhs = clean_orig[eq + 1..].trim();
        let Some((callee, _args)) = parse_python_call(rhs) else {
            i = end + 1;
            continue;
        };
        // Router declarations are handled by `scan_routers`.
        if matches!(last_dotted_component(callee), "FastAPI" | "APIRouter") {
            i = end + 1;
            continue;
        }
        let callee = callee.to_owned();
        match out.get(name) {
            None => {
                out.insert(name.to_owned(), Some(callee));
            }
            Some(Some(existing)) if *existing == callee => {}
            Some(_) => {
                // Rebound to a different callee: not statically resolvable.
                out.insert(name.to_owned(), None);
            }
        }
        i = end + 1;
    }
    out
}

/// Dotted expressions returned by each function, keyed by function name.
///
/// Returns inside nested `def` bodies belong to the nested function and are
/// skipped. Only simple dotted identifiers are recorded: a factory returning a
/// router (`return app`) is the pattern this feeds.
fn scan_function_returns(masked: &[MaskedLine], lines: &[String]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let Some((name, def_indent)) = function_header(line.text.trim_start(), line.indent) else {
            continue;
        };
        let mut nested_indent: Option<usize> = None;
        let mut i = line_idx + 1;
        while i < masked.len() {
            let candidate = &masked[i];
            if candidate.statement {
                if candidate.indent <= def_indent {
                    break;
                }
                if let Some(nested) = nested_indent {
                    if candidate.indent <= nested {
                        nested_indent = None;
                    } else {
                        i += 1;
                        continue;
                    }
                }
                let text = candidate.text.trim_start();
                if function_header(text, candidate.indent).is_some() {
                    nested_indent = Some(candidate.indent);
                    i += 1;
                    continue;
                }
                if keyword_rest(text, "return").is_some() {
                    let end = logical_statement_end(masked, i);
                    let joined_orig = lines[i..=end].join("\n");
                    let clean = strip_py_comments_preserve_len(&joined_orig);
                    let expr = clean
                        .trim_start()
                        .strip_prefix("return")
                        .unwrap_or("")
                        .trim();
                    let expr = strip_outer_parens(expr);
                    if is_dotted_identifier(expr) {
                        let entries = out.entry(name.clone()).or_default();
                        if !entries.iter().any(|existing| existing == expr) {
                            entries.push(expr.to_owned());
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

/// `(function name, indent)` when `trimmed` starts a `def` / `async def`.
fn function_header(trimmed: &str, indent: usize) -> Option<(String, usize)> {
    let rest = if let Some(rest) = keyword_rest(trimmed, "def") {
        rest
    } else {
        let rest = keyword_rest(trimmed, "async")?;
        keyword_rest(rest.trim_start(), "def")?
    };
    let name = leading_ident(rest.trim_start());
    (!name.is_empty()).then(|| (name.to_owned(), indent))
}

/// Annotation aliases indexed across files: a name defined to the same
/// `Annotated[...]` text everywhere resolves globally, a name with conflicting
/// definitions only resolves in its own file.
struct AliasIndex {
    global: HashMap<String, Option<String>>,
}

impl AliasIndex {
    fn new(files: &[ParsedFile]) -> Self {
        let mut global: HashMap<String, Option<String>> = HashMap::new();
        for file in files {
            for (name, value) in &file.aliases {
                match global.get(name) {
                    None => {
                        global.insert(name.clone(), Some(value.clone()));
                    }
                    Some(Some(existing)) if existing == value => {}
                    Some(_) => {
                        global.insert(name.clone(), None);
                    }
                }
            }
        }
        Self { global }
    }

    /// Expand a simple annotation alias to its `Annotated[...]` text, bounded
    /// and cycle-safe: the file's own aliases win, then a unique global one.
    fn expand(&self, file_aliases: &HashMap<String, String>, annotation: &str) -> String {
        let mut current = annotation.trim();
        for _ in 0..4 {
            if !is_simple_py_identifier(current) {
                break;
            }
            if let Some(next) = file_aliases.get(current) {
                current = next.trim();
                continue;
            }
            match self.global.get(current) {
                Some(Some(next)) => current = next.trim(),
                _ => break,
            }
        }
        current.to_owned()
    }
}

/// Dotted module path of a repo-relative Python file (`app/api/main.py` ->
/// `app.api.main`, `app/api/__init__.py` -> `app.api`).
fn module_name_for(rel: &str) -> String {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let file = parts.pop().unwrap_or("");
    let stem = file.strip_suffix(".py").unwrap_or(file);
    if stem != "__init__" {
        parts.push(stem);
    }
    parts.join(".")
}

// ---------------------------------------------------------------------------
// Imports
// ---------------------------------------------------------------------------

fn scan_imports(masked: &[MaskedLine]) -> Vec<ImportDecl> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = masked[i].text.trim_start();
        if keyword_rest(trimmed, "import").is_none() && keyword_rest(trimmed, "from").is_none() {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined = strip_py_comments_preserve_len(&joined);
        if let Some(rest) = keyword_rest(joined.trim_start(), "import") {
            for part in rest.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let (module, alias) = match part.split_once(" as ") {
                    Some((module, alias)) => (module.trim(), Some(alias.trim().to_owned())),
                    None => (part, None),
                };
                if module.is_empty() {
                    continue;
                }
                out.push(ImportDecl {
                    kind: ImportKind::Module {
                        module: module.to_owned(),
                        alias,
                    },
                });
            }
        } else if let Some(rest) = keyword_rest(joined.trim_start(), "from") {
            let rest = rest.trim_start();
            let level = rest.bytes().take_while(|byte| *byte == b'.').count();
            let rest = rest[level..].trim_start();
            let Some((module, names_text)) = rest.split_once(" import ") else {
                i = end + 1;
                continue;
            };
            let module = module.trim().to_owned();
            let names_text = names_text.trim();
            let names_text = strip_outer_parens(names_text);
            let mut names = Vec::new();
            for entry in names_text.split(',') {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }
                let (name, alias) = match entry.split_once(" as ") {
                    Some((name, alias)) => (name.trim(), Some(alias.trim().to_owned())),
                    None => (entry, None),
                };
                if name.is_empty() {
                    continue;
                }
                names.push((name.to_owned(), alias));
            }
            out.push(ImportDecl {
                kind: ImportKind::From {
                    module,
                    level,
                    names,
                },
            });
        }
        i = end + 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Router and include declarations
// ---------------------------------------------------------------------------

fn scan_routers(masked: &[MaskedLine], lines: &[String]) -> Vec<RouterDecl> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let text = &masked[i].text;
        let trimmed = text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
            || keyword_rest(trimmed, "if").is_some()
            || keyword_rest(trimmed, "for").is_some()
            || keyword_rest(trimmed, "while").is_some()
            || keyword_rest(trimmed, "with").is_some()
        {
            i += 1;
            continue;
        }
        let end = logical_statement_end(masked, i);
        let joined_masked = masked[i..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = lines[i..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let Some(eq) = find_assignment_eq(&joined_masked, 0) else {
            i = end + 1;
            continue;
        };
        let left = joined_masked[..eq].trim();
        let name = left
            .split(':')
            .next()
            .unwrap_or(left)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim();
        if !is_simple_py_identifier(name) {
            i = end + 1;
            continue;
        }
        let rhs = clean_orig[eq + 1..].trim();
        let Some((callee, args)) = parse_python_call(rhs) else {
            i = end + 1;
            continue;
        };
        let last = last_dotted_component(callee);
        let kind = match last {
            "FastAPI" => RouterKind::App,
            "APIRouter" => RouterKind::Router,
            _ => {
                i = end + 1;
                continue;
            }
        };
        let (prefix_expr, dependencies) = parse_router_constructor_args(args);
        let keywords = call_keywords(args);
        out.push(RouterDecl {
            name: name.to_owned(),
            kind,
            prefix_expr,
            prefix: PrefixValue::Static(String::new()),
            dependencies,
            title_expr: keyword_value(&keywords, "title").map(str::to_owned),
            title: None,
            version_expr: keyword_value(&keywords, "version").map(str::to_owned),
            version: None,
            include_in_schema: static_bool_arg(&keywords, "include_in_schema"),
        });
        i = end + 1;
    }
    out
}

/// Top-level `key=value` keywords of a call argument list.
fn call_keywords(args: &str) -> Vec<(String, String)> {
    let mut keywords = Vec::new();
    for arg in split_top_level_py(args, b',') {
        let arg = arg.trim();
        if arg.is_empty() {
            continue;
        }
        if let Some(eq) = find_top_level_byte(arg, b'=') {
            keywords.push((arg[..eq].trim().to_owned(), arg[eq + 1..].trim().to_owned()));
        }
    }
    keywords
}

/// Static `True`/`False` keyword value (`None` when absent or dynamic).
fn static_bool_arg(keywords: &[(String, String)], key: &str) -> Option<bool> {
    match keyword_value(keywords, key)?.trim() {
        "True" => Some(true),
        "False" => Some(false),
        _ => None,
    }
}

/// Extract `prefix=` and `dependencies=` from a `FastAPI(...)`/`APIRouter(...)`
/// argument list.
fn parse_router_constructor_args(args: &str) -> (Option<String>, Vec<String>) {
    let mut prefix = None;
    let mut dependencies = Vec::new();
    for (key, value) in call_keywords(args) {
        match key.as_str() {
            "prefix" => prefix = Some(value),
            "dependencies" => dependencies.extend(extract_depends(&value)),
            _ => {}
        }
    }
    (prefix, dependencies)
}

/// Every `Depends(...)`/`Security(...)` argument in an expression.
fn extract_depends(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut search = 0usize;
    while let Some(offset) = value[search..].find("Depends") {
        let idx = search + offset;
        let end = idx + "Depends".len();
        if !is_simple_boundary(value, idx, end) {
            search = end;
            continue;
        }
        let open = skip_ws(value, end);
        if value.as_bytes().get(open) != Some(&b'(') {
            search = end;
            continue;
        }
        let Some(close) = matching_py_delim(value, open, b'(', b')') else {
            break;
        };
        out.push(value[open + 1..close].trim().to_owned());
        search = close + 1;
    }
    let mut search = 0usize;
    while let Some(offset) = value[search..].find("Security") {
        let idx = search + offset;
        let end = idx + "Security".len();
        if !is_simple_boundary(value, idx, end) {
            search = end;
            continue;
        }
        let open = skip_ws(value, end);
        if value.as_bytes().get(open) != Some(&b'(') {
            search = end;
            continue;
        }
        let Some(close) = matching_py_delim(value, open, b'(', b')') else {
            break;
        };
        // Keep the `Security(...)` wrapper: unlike `Depends(...)`, a Security
        // dependency is a security scheme by definition, and callers use the
        // wrapper to tell the two apart.
        out.push(format!("Security({})", value[open + 1..close].trim()));
        search = close + 1;
    }
    out
}

fn is_simple_boundary(text: &str, start: usize, end: usize) -> bool {
    let left = text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
    let right = text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
    left && right
}

fn scan_includes(masked: &[MaskedLine], lines: &[String]) -> Vec<IncludeCall> {
    let mut out = Vec::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        let mut search = 0usize;
        while let Some(offset) = line.text[search..].find(".include_router") {
            let dot = search + offset;
            let token_end = dot + ".include_router".len();
            // Receiver: dotted chain immediately before the dot.
            let receiver_start = scan_dotted_chain_start(&line.text, dot);
            let owner = line.text[receiver_start..dot].trim().to_owned();
            let open = skip_ws(&line.text, token_end);
            let Some((close_line, close_col)) =
                find_matching_bracket(masked, line_idx, open, b'(', b')')
            else {
                break;
            };
            let joined_orig = lines[line_idx..=close_line].join("\n");
            let clean_orig = strip_py_comments_preserve_len(&joined_orig);
            let start_off = masked_joined_offset(masked, line_idx, line_idx, open + 1);
            let end_off = masked_joined_offset(masked, line_idx, close_line, close_col);
            let args_text = &clean_orig[start_off..end_off];
            let mut target = None;
            let mut prefix_expr = None;
            let mut dependencies = Vec::new();
            for (arg_idx, arg) in split_top_level_py(args_text, b',').into_iter().enumerate() {
                let arg = arg.trim();
                if arg.is_empty() {
                    continue;
                }
                match find_top_level_byte(arg, b'=') {
                    Some(eq) => {
                        let key = arg[..eq].trim();
                        let value = arg[eq + 1..].trim();
                        match key {
                            "prefix" => prefix_expr = Some(value.to_owned()),
                            "dependencies" => dependencies.extend(extract_depends(value)),
                            _ => {}
                        }
                    }
                    None if arg_idx == 0 => target = Some(arg.to_owned()),
                    None => {}
                }
            }
            if let Some(target) = target
                && !owner.is_empty()
            {
                let keywords = call_keywords(args_text);
                out.push(IncludeCall {
                    owner,
                    target,
                    prefix_expr,
                    prefix: PrefixValue::Static(String::new()),
                    dependencies,
                    include_in_schema: static_bool_arg(&keywords, "include_in_schema"),
                });
            }
            search = if close_line == line_idx {
                close_col + 1
            } else {
                line.text.len()
            };
        }
    }
    out
}

/// `<owner>.add_api_route(...)` / `<owner>.add_route(...)` registrations.
///
/// Unlike decorators, these are only surfaced when they hide an operation
/// (`include_in_schema=False`, or a hidden owner router/mount): visible
/// registrations are outside the supported discovery surface and produce no
/// task. Hidden ones become `hidden_from_schema` exclusions in
/// [`discover_repo`].
fn scan_api_route_calls(masked: &[MaskedLine], lines: &[String]) -> Vec<ApiRouteCall> {
    let mut out = Vec::new();
    for (line_idx, line) in masked.iter().enumerate() {
        if !line.statement {
            continue;
        }
        for token in [".add_api_route", ".add_route"] {
            let mut search = 0usize;
            while let Some(offset) = line.text[search..].find(token) {
                let dot = search + offset;
                let token_end = dot + token.len();
                if line
                    .text
                    .as_bytes()
                    .get(token_end)
                    .is_some_and(|byte| is_ident_byte(*byte))
                {
                    search = token_end;
                    continue;
                }
                let receiver_start = scan_dotted_chain_start(&line.text, dot);
                let owner = line.text[receiver_start..dot].trim().to_owned();
                let open = skip_ws(&line.text, token_end);
                if line.text.as_bytes().get(open) != Some(&b'(') {
                    search = token_end;
                    continue;
                }
                let Some((close_line, close_col)) =
                    find_matching_bracket(masked, line_idx, open, b'(', b')')
                else {
                    break;
                };
                let joined_orig = lines[line_idx..=close_line].join("\n");
                let clean_orig = strip_py_comments_preserve_len(&joined_orig);
                let start_off = masked_joined_offset(masked, line_idx, line_idx, open + 1);
                let end_off = masked_joined_offset(masked, line_idx, close_line, close_col);
                let args_text = &clean_orig[start_off..end_off];
                let keywords = call_keywords(args_text);
                let positional: Vec<&str> = split_top_level_py(args_text, b',')
                    .into_iter()
                    .map(str::trim)
                    .filter(|arg| !arg.is_empty() && find_top_level_byte(arg, b'=').is_none())
                    .collect();
                let path_text = keyword_value(&keywords, "path")
                    .or_else(|| positional.first().copied())
                    .unwrap_or("");
                let path = parse_path_arg(path_text, &joined_orig, line_idx, 0);
                let methods = match keyword_value(&keywords, "methods") {
                    Some(methods_text) => static_methods_list(methods_text),
                    None => vec![Method::Get],
                };
                if !owner.is_empty() {
                    out.push(ApiRouteCall {
                        owner,
                        path,
                        methods,
                        include_in_schema: static_bool_arg(&keywords, "include_in_schema"),
                    });
                }
                search = if close_line == line_idx {
                    close_col + 1
                } else {
                    line.text.len()
                };
            }
        }
    }
    out
}

/// Start of the dotted identifier chain ending at `end` (exclusive).
fn scan_dotted_chain_start(text: &str, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut start = end;
    while start > 0 {
        let byte = bytes[start - 1];
        if is_ident_byte(byte) || (byte == b'.' && start >= 2 && is_ident_byte(bytes[start - 2])) {
            start -= 1;
        } else {
            break;
        }
    }
    start
}

// ---------------------------------------------------------------------------
// Route decorators and handlers
// ---------------------------------------------------------------------------

struct PendingDecorator {
    decorator_indent: usize,
    routes: Vec<DecoratorRoute>,
}

type ScannedRoutes = (Vec<RouteDecl>, Vec<AdapterExclusion>);

fn scan_route_decorators(masked: &[MaskedLine], lines: &[String]) -> ScannedRoutes {
    let mut out = Vec::new();
    let mut exclusions: Vec<AdapterExclusion> = Vec::new();
    let mut pending: Option<PendingDecorator> = None;
    let mut i = 0usize;
    while i < masked.len() {
        if !masked[i].statement {
            i += 1;
            continue;
        }
        let text = &masked[i].text;
        let trimmed = text.trim_start();
        let indent = masked[i].indent;
        if trimmed.starts_with('@') {
            let end = logical_statement_end(masked, i);
            let (routes, mut route_exclusions) = parse_route_decorator(masked, lines, i, end);
            exclusions.append(&mut route_exclusions);
            if !routes.is_empty() {
                match &mut pending {
                    Some(pending) if pending.decorator_indent == indent => {
                        pending.routes.extend(routes);
                    }
                    _ => {
                        pending = Some(PendingDecorator {
                            decorator_indent: indent,
                            routes,
                        });
                    }
                }
            }
            i = end + 1;
            continue;
        }
        if keyword_rest(trimmed, "def").is_some() || keyword_rest(trimmed, "async").is_some() {
            if let Some(handler) = parse_handler(masked, lines, i)
                && let Some(pending) = pending.take()
                && pending.decorator_indent == indent
            {
                for route in pending.routes {
                    out.push(RouteDecl {
                        route,
                        handler: handler.clone(),
                    });
                }
            }
            i += 1;
            continue;
        }
        // A non-decorator, non-def statement at the decorator's indentation
        // ends the pending group.
        if pending
            .as_ref()
            .is_some_and(|p| p.decorator_indent >= indent)
        {
            pending = None;
        }
        i += 1;
    }
    (out, exclusions)
}

/// Parse one decorator statement into route declarations and parse-level
/// exclusions.
fn parse_route_decorator(
    masked: &[MaskedLine],
    lines: &[String],
    start: usize,
    end: usize,
) -> (Vec<DecoratorRoute>, Vec<AdapterExclusion>) {
    let mut exclusions = Vec::new();
    let joined_masked = masked[start..=end]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let joined_orig = lines[start..=end].join("\n");
    let clean_orig = strip_py_comments_preserve_len(&joined_orig);
    let trimmed_start = joined_masked.trim_start();
    let leading = joined_masked.len() - trimmed_start.len();
    let Some(rest) = trimmed_start.strip_prefix('@') else {
        return (Vec::new(), exclusions);
    };
    let callee_start = leading + 1;
    let Some(open_rel) = find_top_level_byte(rest, b'(') else {
        return (Vec::new(), exclusions);
    };
    let callee = rest[..open_rel].trim();
    if !is_dotted_identifier(callee) {
        return (Vec::new(), exclusions);
    }
    let open = callee_start + open_rel;
    let Some(close) = matching_py_delim(&joined_masked, open, b'(', b')') else {
        return (Vec::new(), exclusions);
    };
    let args_orig = &clean_orig[open + 1..close];
    let args_base = open + 1;
    let mut positional: Vec<(usize, String)> = Vec::new();
    let mut keywords: Vec<(String, String)> = Vec::new();
    for arg in split_top_level_py(args_orig, b',') {
        let offset = args_base + (arg.as_ptr() as usize - args_orig.as_ptr() as usize);
        let arg = arg.trim();
        if arg.is_empty() {
            continue;
        }
        match find_top_level_byte(arg, b'=') {
            Some(eq) => {
                keywords.push((arg[..eq].trim().to_owned(), arg[eq + 1..].trim().to_owned()))
            }
            None => positional.push((offset, arg.to_owned())),
        }
    }
    let path = match positional.first() {
        Some((offset, text)) => parse_path_arg(text, &joined_orig, start, *offset),
        None => match keyword_value(&keywords, "path") {
            Some(text) => {
                let offset = joined_orig.find(text).unwrap_or(0);
                parse_path_arg(text, &joined_orig, start, offset)
            }
            None => PathArg::Missing { line: start },
        },
    };
    let owner = callee
        .rsplit_once('.')
        .map(|(owner, _)| owner)
        .unwrap_or("");
    if owner.is_empty() {
        return (Vec::new(), exclusions);
    }
    let last = last_dotted_component(callee);
    let mut methods: Vec<Method> = Vec::new();
    if let Some(method) = method_for_decorator(last) {
        methods.push(method);
    } else if last == "api_route" {
        if let Some(methods_text) = keyword_value(&keywords, "methods") {
            methods = static_methods_list(methods_text);
        }
        order_methods(&mut methods);
        if methods.is_empty() {
            exclusions.push(AdapterExclusion::new(
                Method::Get,
                declared_known(&path),
                REASON_DYNAMIC_METHODS,
            ));
        }
    } else if last == "websocket" {
        exclusions.push(AdapterExclusion::new(
            Method::Get,
            declared_known(&path),
            REASON_WEBSOCKET_ROUTE,
        ));
        return (Vec::new(), exclusions);
    } else {
        return (Vec::new(), exclusions);
    }
    let response_models = keyword_value(&keywords, "response_model")
        .map(collect_type_refs)
        .unwrap_or_default();
    let response_schema_refs = keyword_value(&keywords, "responses")
        .map(collect_response_models)
        .unwrap_or_default();
    let dependencies = keyword_value(&keywords, "dependencies")
        .map(extract_depends)
        .unwrap_or_default();
    let name = keyword_value(&keywords, "name").map(|text| {
        element_static_value(text)
            .map(|(value, _)| value)
            .unwrap_or_else(|| text.to_owned())
    });
    let include_in_schema = static_bool_arg(&keywords, "include_in_schema");
    let mut routes = Vec::new();
    for method in methods {
        routes.push(DecoratorRoute {
            method,
            decorator_start: start,
            decorator_end: end,
            owner: owner.to_owned(),
            path: path.clone(),
            response_models: response_models.clone(),
            response_schema_refs: response_schema_refs.clone(),
            dependencies: dependencies.clone(),
            name: name.clone(),
            include_in_schema,
        });
    }
    (routes, exclusions)
}

fn keyword_value<'a>(keywords: &'a [(String, String)], key: &str) -> Option<&'a str> {
    keywords
        .iter()
        .find(|(candidate, _)| candidate == key)
        .map(|(_, value)| value.as_str())
}

/// Static HTTP methods of an `api_route(methods=[...])` list.
fn static_methods_list(text: &str) -> Vec<Method> {
    let trimmed = text.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed);
    let mut out = Vec::new();
    for entry in inner.split(',') {
        let entry = entry.trim();
        let Some((value, _)) = element_static_value(entry) else {
            continue;
        };
        if let Some((_, method)) = HTTP_METHOD_NAMES
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&value))
            && !out.contains(method)
        {
            out.push(*method);
        }
    }
    out
}

fn parse_path_arg(text: &str, joined: &str, base_line: usize, offset: usize) -> PathArg {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return PathArg::Missing { line: base_line };
    }
    match element_static_value(trimmed) {
        Some((value, first)) => PathArg::Static {
            value,
            line: line_for_joined_offset(base_line, joined, offset + first),
        },
        None => PathArg::Dynamic {
            line: base_line,
            expr: trimmed.to_owned(),
        },
    }
}

/// Every named type referenced by a type expression.
fn collect_type_refs(text: &str) -> Vec<String> {
    parse_annotation(text).type_refs
}

/// Model names referenced from a `responses={...}` mapping (`"model": X`).
fn collect_response_models(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut search = 0usize;
    while let Some(offset) = text[search..].find("model") {
        let idx = search + offset;
        let end = idx + "model".len();
        if !is_simple_boundary(text, idx, end) {
            search = end;
            continue;
        }
        // The key may be quoted (`{"model": Message}`) or bare
        // (`{model: Message}`): skip one optional closing quote before `:`.
        let mut after = skip_ws(text, end);
        if matches!(text.as_bytes().get(after), Some(b'"' | b'\'')) {
            after = skip_ws(text, after + 1);
        }
        if text.as_bytes().get(after) != Some(&b':') {
            search = end;
            continue;
        }
        let value_start = skip_ws(text, after + 1);
        let value_end = scan_expression_end(text, value_start);
        let value = text[value_start..value_end].trim();
        if !value.is_empty() {
            for name in collect_type_refs(value) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        search = value_end;
    }
    out
}

/// End of a value expression: the next top-level `,` or closing bracket.
fn scan_expression_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = start;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\'' || byte == b'"' {
            i = advance_py_string(text, i);
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
            }
            b',' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Security scheme constructor names referenced by a dependency expression.
fn extract_security_schemes(text: &str) -> Vec<String> {
    const SCHEMES: &[&str] = &[
        "HTTPBearer",
        "HTTPBasic",
        "HTTPDigest",
        "APIKeyHeader",
        "APIKeyQuery",
        "APIKeyCookie",
        "OAuth2PasswordBearer",
        "OAuth2AuthorizationCodeBearer",
        "OpenIdConnect",
    ];
    let mut out = Vec::new();
    for scheme in SCHEMES {
        if text.contains(scheme) {
            out.push((*scheme).to_owned());
        }
    }
    out
}

fn parse_handler(masked: &[MaskedLine], lines: &[String], line_idx: usize) -> Option<HandlerInfo> {
    let text = &masked[line_idx].text;
    let def_pos = text.find("def")?;
    if def_pos > 0 && is_ident_byte(text.as_bytes()[def_pos - 1]) {
        return None;
    }
    let name_start = skip_ws(text, def_pos + "def".len());
    let name_end = scan_ident_end(text, name_start);
    let name = &text[name_start..name_end];
    if name.is_empty() {
        return None;
    }
    let open_col = name_end + text[name_end..].find('(')?;
    let close = find_matching_bracket(masked, line_idx, open_col, b'(', b')')?;
    let sig_end_line = find_statement_colon_pos(masked, close.0, close.1)
        .map(|(line, _)| line)
        .unwrap_or(close.0);

    let params_text = source_range(lines, line_idx, open_col + 1, close.0, close.1);
    let mut params = Vec::new();
    let mut has_annotation = false;
    for part in split_top_level_py(&params_text, b',') {
        let part = part.trim();
        if part.is_empty() || part == "self" || part == "cls" || part == "*" || part == "/" {
            continue;
        }
        let colon = find_top_level_byte(part, b':');
        let eq = find_assignment_eq(part, colon.map_or(0, |colon| colon + 1));
        let name_text = match (colon, eq) {
            (Some(colon), Some(eq)) => &part[..colon.min(eq)],
            (Some(colon), None) => &part[..colon],
            (None, Some(eq)) => &part[..eq],
            (None, None) => part,
        };
        let name = name_text.trim().trim_start_matches('*').trim();
        if name.is_empty() {
            continue;
        }
        let annotation = colon.map(|colon| {
            let end = eq.unwrap_or(part.len());
            part[colon + 1..end].trim().to_owned()
        });
        let default = eq.map(|eq| part[eq + 1..].trim().to_owned());
        if annotation.is_some() {
            has_annotation = true;
        }
        params.push(ParamInfo {
            name: name.to_owned(),
            annotation,
            default,
        });
    }

    let return_annotation =
        find_signature_colon(masked, close, sig_end_line).and_then(|(colon_line, colon_col)| {
            let mut ret = if colon_line == close.0 {
                lines[close.0][close.1 + 1..colon_col].to_owned()
            } else {
                let mut text = lines[close.0][close.1 + 1..].to_owned();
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
            let ret = strip_outer_parens(ret.trim()).to_owned();
            (!ret.is_empty()).then_some(ret)
        });
    let return_refs = return_annotation
        .as_deref()
        .map(collect_type_refs)
        .unwrap_or_default();
    if return_annotation.is_some() {
        has_annotation = true;
    }
    Some(HandlerInfo {
        name: name.to_owned(),
        def_line: line_idx,
        sig_end_line,
        params,
        return_refs,
        has_annotation,
    })
}

fn find_signature_colon(
    masked: &[MaskedLine],
    close: (usize, usize),
    sig_end_line: usize,
) -> Option<(usize, usize)> {
    let mut depth = 0isize;
    for (line_idx, line) in masked
        .iter()
        .enumerate()
        .take(sig_end_line + 1)
        .skip(close.0)
    {
        let bytes = line.text.as_bytes();
        let from = if line_idx == close.0 { close.1 + 1 } else { 0 };
        for (col, &byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b':' if depth == 0 => return Some((line_idx, col)),
                _ => {}
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Constants and module resolution
// ---------------------------------------------------------------------------

/// String constants declared anywhere in the scanned tree, keyed by their last
/// dotted component.
#[derive(Default)]
struct ConstIndex {
    by_name: HashMap<String, BTreeSet<String>>,
}

impl ConstIndex {
    fn collect(files: &[ParsedFile]) -> Self {
        let mut index = Self::default();
        for file in files {
            for (line_idx, line) in file.masked.iter().enumerate() {
                if !line.statement {
                    continue;
                }
                let text = &line.text;
                let trimmed = text.trim_start();
                if trimmed.starts_with('@')
                    || keyword_rest(trimmed, "def").is_some()
                    || keyword_rest(trimmed, "async").is_some()
                    || keyword_rest(trimmed, "class").is_some()
                    || keyword_rest(trimmed, "if").is_some()
                    || keyword_rest(trimmed, "return").is_some()
                {
                    continue;
                }
                let end = logical_statement_end(&file.masked, line_idx);
                let joined_masked = file.masked[line_idx..=end]
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let joined_orig = file.lines[line_idx..=end].join("\n");
                let clean_orig = strip_py_comments_preserve_len(&joined_orig);
                let Some(eq) = find_assignment_eq(&joined_masked, 0) else {
                    continue;
                };
                let left = joined_masked[..eq].trim();
                let name = left
                    .split(':')
                    .next()
                    .unwrap_or(left)
                    .trim()
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !is_simple_py_identifier(name) {
                    continue;
                }
                let Some((value, _)) = element_static_value(clean_orig[eq + 1..].trim()) else {
                    continue;
                };
                index
                    .by_name
                    .entry(name.to_owned())
                    .or_default()
                    .insert(value);
            }
        }
        index
    }

    /// Resolve a prefix expression to a static string when it is a literal,
    /// `None`, a dotted name bound to exactly one literal in the tree, or an
    /// f-string whose interpolations all resolve that way.
    fn resolve_prefix(&self, expr: &str) -> PrefixValue {
        let trimmed = expr.trim();
        if trimmed == "None" {
            return PrefixValue::Static(String::new());
        }
        if let Some(value) = static_string_expr(trimmed, self, &[]) {
            return PrefixValue::Static(value);
        }
        if let Some(value) = self.resolve_name(trimmed) {
            return PrefixValue::Static(value);
        }
        PrefixValue::Dynamic
    }

    /// Resolve one expression (a string literal, or a dotted name bound to
    /// exactly one literal in the tree) to its static string value.
    fn resolve_name(&self, expr: &str) -> Option<String> {
        let trimmed = expr.trim();
        if trimmed == "None" {
            return Some(String::new());
        }
        if let Some((value, _)) = element_static_value(trimmed) {
            return Some(value);
        }
        if is_dotted_identifier(trimmed) {
            let last = last_dotted_component(trimmed);
            if let Some(values) = self.by_name.get(last)
                && values.len() == 1
            {
                return values.iter().next().cloned();
            }
        }
        None
    }
}

/// Statically evaluate a Python string expression: plain string literals,
/// f-strings whose interpolations resolve through `consts`, and implicit
/// concatenation of both.
///
/// `locals` names are runtime values (handler parameters) and never resolve to
/// a tree constant, even when a same-named constant exists elsewhere.
fn static_string_expr(element: &str, consts: &ConstIndex, locals: &[&str]) -> Option<String> {
    let literals = scan_py_literals(element);
    if literals.is_empty() {
        return None;
    }
    let mut value = String::new();
    let mut cursor = 0usize;
    for literal in &literals {
        if !is_ignorable_gap(&element[cursor..literal.start]) {
            return None;
        }
        match &literal.value {
            Some(text) => value.push_str(text),
            None => {
                let raw = &element[literal.start..literal.end];
                value.push_str(&evaluate_fstring(raw, consts, locals)?);
            }
        }
        cursor = literal.end;
    }
    if !is_ignorable_gap(&element[cursor..]) {
        return None;
    }
    Some(value)
}

/// Evaluate one f-string literal (`f"..."`, `rf'...'`, triple-quoted included)
/// when every interpolation is statically resolvable.
///
/// Doubled braces are unescaped (`{{id}}` -> `{id}`). A single-brace
/// interpolation must resolve through [`ConstIndex::resolve_name`] and must
/// not carry a conversion (`!r`) or format spec (`:...`); anything else keeps
/// the whole expression dynamic.
fn evaluate_fstring(raw: &str, consts: &ConstIndex, locals: &[&str]) -> Option<String> {
    let quote_idx = raw.find(['\'', '"'])?;
    let prefix = raw[..quote_idx].to_ascii_lowercase();
    if !prefix.contains('f') {
        return None;
    }
    let quote = raw.as_bytes()[quote_idx];
    let triple = raw.as_bytes().get(quote_idx + 1) == Some(&quote)
        && raw.as_bytes().get(quote_idx + 2) == Some(&quote);
    let delim = if triple { 3 } else { 1 };
    let content_start = quote_idx + delim;
    let content_end = raw.len().checked_sub(delim)?;
    if content_end < content_start {
        return None;
    }
    let content = &raw[content_start..content_end];
    let bytes = content.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                out.push('{');
                i += 2;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => {
                out.push('}');
                i += 2;
            }
            b'{' => {
                let close = fstring_expr_end(content, i + 1)?;
                let inner = content[i + 1..close].trim();
                if inner.is_empty()
                    || find_top_level_byte(inner, b':').is_some()
                    || find_top_level_byte(inner, b'!').is_some()
                {
                    return None;
                }
                let head = inner.split('.').next().unwrap_or(inner).trim();
                if locals.contains(&head) {
                    return None;
                }
                out.push_str(&consts.resolve_name(inner)?);
                i = close + 1;
            }
            b'}' => return None,
            _ => {
                let ch = content[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    Some(out)
}

/// Offset of the `}` closing the f-string interpolation whose expression starts
/// at `start`, honoring nested brackets and quoted strings.
fn fstring_expr_end(content: &str, start: usize) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => i = advance_py_string(content, i),
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' => {
                depth = depth.checked_sub(1)?;
                i += 1;
            }
            b'}' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Re-evaluate decorator paths that were not plain literals once the
/// tree-wide constant index is available: `f"{API_PREFIX}/health"` resolves
/// when `API_PREFIX` is bound to exactly one static string.
fn resolve_route_paths(parsed: &mut [ParsedFile], consts: &ConstIndex) {
    for file in parsed {
        // A name bound anywhere in the file (parameter, assignment, loop or
        // with target) may shadow a module constant, so it is never resolved
        // from the tree-wide index. Over-blocking only makes a path dynamic.
        let shadowed = shadowed_names(file);
        for decl in &mut file.routes {
            let mut locals: Vec<&str> = decl
                .handler
                .params
                .iter()
                .map(|param| param.name.as_str())
                .collect();
            locals.extend(shadowed.iter().map(String::as_str));
            let resolved = match &decl.route.path {
                PathArg::Dynamic { line, expr } => {
                    static_string_expr(expr, consts, &locals).map(|value| (value, *line))
                }
                _ => None,
            };
            if let Some((value, line)) = resolved {
                decl.route.path = PathArg::Static { value, line };
            }
        }
    }
}

/// Identifiers bound as locals anywhere in one file: `def` parameters and the
/// left-hand side of `=`, `:=`, `+=`-style, `for` and `with`/`except ... as`.
///
/// A conservative superset is fine: every extra name only makes a route path
/// stay dynamic instead of risking a wrong static path.
fn shadowed_names(file: &ParsedFile) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    // Indents of the enclosing `def` bodies; a binding only shadows a
    // module constant when it is local to a function.
    let mut fn_indents: Vec<usize> = Vec::new();
    for line in &file.masked {
        let text = line.text.as_str();
        let indent = line.indent;
        let def = text.find("def ");
        if let Some(def) = def
            && line.statement
        {
            while fn_indents.last().is_some_and(|depth| *depth >= indent) {
                fn_indents.pop();
            }
            if let Some(open) = text[def..].find('(').map(|offset| def + offset)
                && let Some(close) = matching_py_paren(text, open)
            {
                for part in text[open + 1..close].split(',') {
                    let part = part.trim().trim_start_matches(['*', '/']);
                    if let Some(name) = leading_identifier(part) {
                        names.insert(name.to_owned());
                    }
                }
            }
            fn_indents.push(indent);
            continue;
        }
        if line.statement {
            while fn_indents.last().is_some_and(|depth| *depth >= indent) {
                fn_indents.pop();
            }
        }
        if !fn_indents.last().is_some_and(|depth| *depth < indent) {
            continue;
        }
        if let Some(for_pos) = text.find("for ")
            && let Some(in_pos) = text[for_pos..].find(" in ").map(|offset| for_pos + offset)
        {
            for part in text[for_pos + 4..in_pos].split(',') {
                if let Some(name) = leading_identifier(part.trim()) {
                    names.insert(name.to_owned());
                }
            }
        }
        let bytes = text.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte != b'=' || bytes.get(index + 1) == Some(&b'=') {
                continue;
            }
            let mut start = index;
            while start > 0
                && (is_py_ident_byte(bytes[start - 1])
                    || matches!(
                        bytes[start - 1],
                        b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' | b' ' | b'\t'
                    ))
            {
                start -= 1;
            }
            for part in text[start..index].split(',') {
                let part = part
                    .trim()
                    .trim_end_matches(['+', '-', '*', '/', '%', '&', '|', '^'])
                    .trim();
                let part = part.split(':').next().unwrap_or("").trim();
                if let Some(name) = leading_identifier(part) {
                    names.insert(name.to_owned());
                }
            }
        }
        if let Some(as_pos) = text.rfind(" as ")
            && let Some(name) = leading_identifier(text[as_pos + 4..].trim())
        {
            names.insert(name.to_owned());
        }
    }
    names
}

/// First identifier of `text`, if it starts with one.
fn leading_identifier(text: &str) -> Option<&str> {
    let end = text
        .char_indices()
        .take_while(|(_, ch)| ch.is_alphanumeric() || *ch == '_')
        .map(|(index, ch)| index + ch.len_utf8())
        .last()?;
    let name = &text[..end];
    name.starts_with(|ch: char| ch.is_alphabetic() || ch == '_')
        .then_some(name)
}

fn is_py_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Offset of the `)` closing the `(` at `open` on one line, if any.
fn matching_py_paren(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Repo-relative Python modules indexed by dotted module path.
struct ModuleIndex {
    by_module: HashMap<String, Vec<usize>>,
    /// Indices of `__init__.py` files (package modules).
    packages: HashSet<usize>,
}

impl ModuleIndex {
    fn new(files: &[ParsedFile]) -> Self {
        let mut by_module: HashMap<String, Vec<usize>> = HashMap::new();
        let mut packages = HashSet::new();
        for (idx, file) in files.iter().enumerate() {
            by_module.entry(file.module.clone()).or_default().push(idx);
            if file.is_package {
                packages.insert(idx);
            }
        }
        for entries in by_module.values_mut() {
            entries.sort_unstable();
        }
        Self {
            by_module,
            packages,
        }
    }

    /// Resolve a module name exactly, then by unique path suffix (a `src/`
    /// layout means the computed module has an extra leading component).
    ///
    /// When `foo.py` and `foo/__init__.py` share a module name, Python imports
    /// the package first, so the `__init__.py` wins; remaining ambiguity
    /// resolves to nothing rather than an arbitrary first file.
    fn resolve(&self, module: &str) -> Option<usize> {
        if module.is_empty() {
            return None;
        }
        if let Some(entries) = self.by_module.get(module) {
            return self.disambiguate(entries);
        }
        let mut matches: Vec<usize> = Vec::new();
        for (candidate, entries) in &self.by_module {
            if candidate == module
                || candidate.ends_with(&format!(".{module}"))
                || module.ends_with(&format!(".{candidate}"))
            {
                matches.extend(entries.iter().copied());
            }
        }
        matches.sort_unstable();
        matches.dedup();
        self.disambiguate(&matches)
    }

    fn disambiguate(&self, entries: &[usize]) -> Option<usize> {
        match entries {
            [] => None,
            [only] => Some(*only),
            many => {
                let mut packages = many
                    .iter()
                    .copied()
                    .filter(|idx| self.packages.contains(idx));
                match (packages.next(), packages.next()) {
                    (Some(package), None) => Some(package),
                    _ => None,
                }
            }
        }
    }
}

fn resolve_relative_module(importer: &ParsedFile, level: usize, module: &str) -> String {
    if level == 0 {
        return module.to_owned();
    }
    let mut base: Vec<&str> = importer
        .module
        .split('.')
        .filter(|s| !s.is_empty())
        .collect();
    if !importer.is_package {
        base.pop();
    }
    for _ in 1..level {
        base.pop();
    }
    if !module.is_empty() {
        base.extend(module.split('.').filter(|s| !s.is_empty()));
    }
    base.join(".")
}

/// Resolve a router reference expression (`router`, `items.router`,
/// `app.api.router`) to a router declaration, following static imports.
fn resolve_router_ref(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
) -> Option<(usize, usize)> {
    let mut visiting = HashSet::new();
    resolve_router_ref_guarded(files, modules, file_idx, expr, 0, &mut visiting)
}

/// Resolve a router reference, following static imports and re-exports.
///
/// A package that re-exports a router (`app/api/__init__.py` containing
/// `from app.api.routes.items import router`) resolves through the target
/// module's own import bindings: when the name is not declared there, the same
/// name is resolved in that file. Resolution is depth-bounded and cycle-safe.
fn resolve_router_ref_guarded(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
) -> Option<(usize, usize)> {
    if depth > MAX_ROUTER_RESOLVE_DEPTH {
        return None;
    }
    let key = (file_idx, expr.to_owned());
    if !visiting.insert(key.clone()) {
        return None;
    }
    let result = resolve_router_ref_once(files, modules, file_idx, expr, depth, visiting);
    visiting.remove(&key);
    result
}

fn find_router(files: &[ParsedFile], file: usize, name: &str) -> Option<(usize, usize)> {
    files[file]
        .routers
        .iter()
        .position(|router| router.name == name)
        .map(|index| (file, index))
}

fn resolve_router_ref_once(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
) -> Option<(usize, usize)> {
    let segments: Vec<&str> = expr.split('.').filter(|s| !s.is_empty()).collect();
    let first = *segments.first()?;
    if segments.len() == 1
        && let Some(found) = find_router(files, file_idx, first)
    {
        return Some(found);
    }
    for (module, name) in symbol_candidates(files, file_idx, expr) {
        if name.is_empty() {
            continue;
        }
        let Some(file) = modules.resolve(&module) else {
            continue;
        };
        if let Some(found) = find_router(files, file, &name) {
            return Some(found);
        }
        if let Some(found) =
            resolve_router_ref_guarded(files, modules, file, &name, depth + 1, visiting)
        {
            return Some(found);
        }
    }
    // `app = create_app()`: the owner is not a router declaration or import,
    // but a factory whose returned router is the real object.
    if segments.len() == 1
        && let Some(Some(callee)) = files[file_idx].factory_bindings.get(first)
        && let Some(found) = resolve_factory_ref(files, modules, file_idx, callee, depth, visiting)
    {
        return Some(found);
    }
    None
}

/// `(module, symbol)` candidates for a dotted reference, following static
/// imports (`from app import create_app`, `import app.api as api`).
fn symbol_candidates(files: &[ParsedFile], file_idx: usize, expr: &str) -> Vec<(String, String)> {
    let segments: Vec<&str> = expr.split('.').filter(|s| !s.is_empty()).collect();
    let Some(first) = segments.first().copied() else {
        return Vec::new();
    };
    let mut candidates: Vec<(String, String)> = Vec::new();
    for import in &files[file_idx].imports {
        match &import.kind {
            ImportKind::Module { module, alias } => {
                if let Some(alias) = alias {
                    if alias != first || segments.len() < 2 {
                        continue;
                    }
                    push_module_candidate(&mut candidates, module, &segments[1..]);
                } else {
                    let module_parts: Vec<&str> = module.split('.').collect();
                    if segments.len() <= module_parts.len()
                        || segments[..module_parts.len()] != module_parts
                    {
                        continue;
                    }
                    push_module_candidate(&mut candidates, module, &segments[module_parts.len()..]);
                }
            }
            ImportKind::From {
                module,
                level,
                names,
            } => {
                let base = resolve_relative_module(&files[file_idx], *level, module);
                for (name, alias) in names {
                    let bound = alias.as_deref().unwrap_or(name);
                    if bound != first {
                        continue;
                    }
                    if segments.len() == 1 {
                        candidates.push((base.clone(), name.clone()));
                    } else {
                        let sub = if base.is_empty() {
                            name.clone()
                        } else {
                            format!("{base}.{name}")
                        };
                        push_module_candidate(&mut candidates, &sub, &segments[1..]);
                    }
                }
            }
        }
    }
    candidates
}

/// Resolve a factory callee (`create_app`) to the router its function returns.
///
/// Every statically known return of the function is resolved; the factory is
/// only trusted when exactly one router results, so a factory with branches
/// returning different routers fails closed.
fn resolve_factory_ref(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    expr: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
) -> Option<(usize, usize)> {
    if depth > MAX_ROUTER_RESOLVE_DEPTH {
        return None;
    }
    let mut outcomes: Vec<(usize, usize)> = Vec::new();
    collect_factory_outcomes(
        files,
        modules,
        file_idx,
        expr,
        depth,
        visiting,
        &mut outcomes,
    );
    for (module, symbol) in symbol_candidates(files, file_idx, expr) {
        let Some(file) = modules.resolve(&module) else {
            continue;
        };
        collect_factory_outcomes(
            files,
            modules,
            file,
            &symbol,
            depth,
            visiting,
            &mut outcomes,
        );
    }
    outcomes.sort_unstable();
    outcomes.dedup();
    match outcomes.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

fn collect_factory_outcomes(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file: usize,
    function: &str,
    depth: usize,
    visiting: &mut HashSet<(usize, String)>,
    outcomes: &mut Vec<(usize, usize)>,
) {
    let Some(returns) = files[file].function_returns.get(function) else {
        return;
    };
    for expr in returns {
        if let Some(found) =
            resolve_router_ref_guarded(files, modules, file, expr, depth + 1, visiting)
        {
            outcomes.push(found);
        }
    }
}

/// Push the `(module, router name)` candidate for a `rest` chain below a
/// module (`items.router` -> (`...items`, `router`)).
fn push_module_candidate(candidates: &mut Vec<(String, String)>, module: &str, rest: &[&str]) {
    let Some(router_name) = rest.last() else {
        return;
    };
    let target_module = if rest.len() == 1 {
        module.to_owned()
    } else {
        format!("{module}.{}", rest[..rest.len() - 1].join("."))
    };
    candidates.push((target_module, (*router_name).to_owned()));
}

// ---------------------------------------------------------------------------
// Mount propagation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NodeId {
    file: usize,
    router: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Mount {
    prefix: String,
    resolved: bool,
    /// Whether every `include_in_schema` flag along the mount path (router
    /// constructors and `include_router` calls) is true. FastAPI hides a
    /// route when any of them is false.
    include_in_schema: bool,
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

/// One `include_router` mount edge: the child router, the include prefix
/// (`None` when dynamic), the include-level dependencies, and the
/// `include_in_schema` argument (`None` when absent or not static).
type MountEdge = (NodeId, Option<String>, Vec<String>, Option<bool>);

struct PrefixGraph {
    /// Parent router -> mount edges.
    edges: Vec<Vec<MountEdge>>,
    seeds: Vec<(NodeId, String, bool)>,
    nodes: Vec<NodeId>,
}

fn build_prefix_graph(
    files: &[ParsedFile],
    modules: &ModuleIndex,
) -> (PrefixGraph, Vec<AdapterExclusion>) {
    let mut nodes = Vec::new();
    for (file_idx, file) in files.iter().enumerate() {
        for router_idx in 0..file.routers.len() {
            nodes.push(NodeId {
                file: file_idx,
                router: router_idx,
            });
        }
    }
    let mut edges: Vec<Vec<MountEdge>> = vec![Vec::new(); nodes.len()];
    let mut seeds: Vec<(NodeId, String, bool)> = Vec::new();
    let mut exclusions: Vec<AdapterExclusion> = Vec::new();
    let node_index: HashMap<(usize, usize), usize> = nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();
    for node in &nodes {
        if files[node.file].routers[node.router].kind == RouterKind::App {
            seeds.push((node.clone(), String::new(), true));
        }
    }
    for (file_idx, file) in files.iter().enumerate() {
        for include in &file.includes {
            let owner = resolve_router_ref(files, modules, file_idx, &include.owner);
            let target = resolve_router_ref(files, modules, file_idx, &include.target);
            let prefix = match &include.prefix {
                PrefixValue::Static(prefix) => Some(prefix.clone()),
                PrefixValue::Dynamic => None,
            };
            let Some(target) = target else {
                // The included router cannot be resolved: report the known
                // mount and move on.
                let known = prefix.clone().unwrap_or_default();
                exclusions.push(AdapterExclusion::new(
                    Method::Get,
                    exclusion_path_for_prefix(&known),
                    REASON_ROUTER_UNRESOLVED,
                ));
                continue;
            };
            match owner {
                Some(owner) => {
                    let owner_idx = node_index[&(owner.0, owner.1)];
                    edges[owner_idx].push((
                        NodeId {
                            file: target.0,
                            router: target.1,
                        },
                        prefix,
                        include.dependencies.clone(),
                        include.include_in_schema,
                    ));
                }
                None => {
                    // Unknown parent: fail closed at the known prefix.
                    seeds.push((
                        NodeId {
                            file: target.0,
                            router: target.1,
                        },
                        prefix.clone().unwrap_or_default(),
                        false,
                    ));
                }
            }
        }
    }
    (
        PrefixGraph {
            edges,
            seeds,
            nodes,
        },
        exclusions,
    )
}

fn exclusion_path_for_prefix(prefix: &str) -> String {
    join_route_paths(prefix, UNRESOLVED_PREFIX_SEGMENT)
}

/// Propagate mount prefixes from roots over the router graph.
fn propagate_mounts(files: &[ParsedFile], graph: &PrefixGraph) -> Vec<Vec<Mount>> {
    let index: HashMap<(usize, usize), usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();
    let mut mounts: Vec<Vec<Mount>> = vec![Vec::new(); graph.nodes.len()];
    let mut visits = 0usize;

    #[allow(clippy::too_many_arguments)]
    fn walk(
        files: &[ParsedFile],
        graph: &PrefixGraph,
        index: &HashMap<(usize, usize), usize>,
        node_idx: usize,
        prefix: &str,
        resolved: bool,
        include_in_schema: bool,
        depth: usize,
        visiting: &mut HashSet<usize>,
        mounts: &mut Vec<Vec<Mount>>,
        visits: &mut usize,
    ) {
        if depth > MAX_MOUNT_DEPTH || *visits > MAX_PROPAGATION_VISITS {
            push_mount(
                &mut mounts[node_idx],
                Mount {
                    prefix: prefix.to_owned(),
                    resolved: false,
                    include_in_schema,
                },
            );
            return;
        }
        *visits += 1;
        push_mount(
            &mut mounts[node_idx],
            Mount {
                prefix: prefix.to_owned(),
                resolved,
                include_in_schema,
            },
        );
        let node = &graph.nodes[node_idx];
        let own_prefix = &files[node.file].routers[node.router].prefix;
        let own_known = own_prefix.known();
        for (child, edge_prefix, _, edge_include) in &graph.edges[node_idx] {
            let child_idx = index[&(child.file, child.router)];
            let child_prefix = match edge_prefix {
                Some(edge) => join_route_paths(&join_route_paths(prefix, own_known), edge),
                None => join_route_paths(prefix, own_known),
            };
            let child_resolved = resolved && edge_prefix.is_some() && own_prefix.is_static();
            let child_include = include_in_schema
                && edge_include.unwrap_or(true)
                && files[child.file].routers[child.router]
                    .include_in_schema
                    .unwrap_or(true);
            if child_prefix.len() > MAX_PREFIX_BYTES {
                // Truncate on a character boundary: the prefix can contain
                // multi-byte characters and slicing at a fixed byte would
                // panic inside one.
                let mut cut = MAX_PREFIX_BYTES;
                while cut > 0 && !child_prefix.is_char_boundary(cut) {
                    cut -= 1;
                }
                push_mount(
                    &mut mounts[child_idx],
                    Mount {
                        prefix: child_prefix[..cut].to_owned(),
                        resolved: false,
                        include_in_schema: child_include,
                    },
                );
                continue;
            }
            if !visiting.insert(child_idx) {
                push_mount(
                    &mut mounts[child_idx],
                    Mount {
                        prefix: child_prefix,
                        resolved: false,
                        include_in_schema: child_include,
                    },
                );
                continue;
            }
            walk(
                files,
                graph,
                index,
                child_idx,
                &child_prefix,
                child_resolved,
                child_include,
                depth + 1,
                visiting,
                mounts,
                visits,
            );
            visiting.remove(&child_idx);
        }
    }

    for (seed_node, seed_prefix, seed_resolved) in &graph.seeds {
        let node_idx = index[&(seed_node.file, seed_node.router)];
        let seed_include = files[seed_node.file].routers[seed_node.router]
            .include_in_schema
            .unwrap_or(true);
        let mut visiting = HashSet::new();
        visiting.insert(node_idx);
        walk(
            files,
            graph,
            &index,
            node_idx,
            seed_prefix,
            *seed_resolved,
            seed_include,
            0,
            &mut visiting,
            &mut mounts,
            &mut visits,
        );
    }

    for node_mounts in mounts.iter_mut() {
        if node_mounts.is_empty() {
            // A router that is never mounted is never served at the root:
            // fail closed instead of guessing.
            node_mounts.push(Mount {
                prefix: String::new(),
                resolved: false,
                include_in_schema: true,
            });
        }
        node_mounts.sort();
        node_mounts.dedup();
        if node_mounts.len() > MAX_MOUNTS_PER_ROUTER {
            node_mounts.truncate(MAX_MOUNTS_PER_ROUTER);
            node_mounts.push(Mount {
                prefix: String::new(),
                resolved: false,
                include_in_schema: true,
            });
            node_mounts.sort();
            node_mounts.dedup();
        }
    }
    mounts
}

/// Union of router-level and include-level dependencies inherited by every
/// router along the mount graph.
///
/// Sets only grow and are bounded by the dependencies declared in the tree, so
/// the fixpoint terminates even with mount cycles; the iteration cap is a
/// belt-and-braces bound.
fn propagate_dependencies(files: &[ParsedFile], graph: &PrefixGraph) -> Vec<Vec<String>> {
    let index: HashMap<(usize, usize), usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();
    let mut deps: Vec<BTreeSet<String>> = graph
        .nodes
        .iter()
        .map(|node| {
            files[node.file].routers[node.router]
                .dependencies
                .iter()
                .cloned()
                .collect()
        })
        .collect();
    let max_rounds = graph.nodes.len().saturating_mul(2).max(1);
    for _ in 0..max_rounds {
        let mut changed = false;
        for (parent_idx, edges) in graph.edges.iter().enumerate() {
            for (child, _, edge_deps, _) in edges {
                let child_idx = index[&(child.file, child.router)];
                let incoming: Vec<String> = deps[parent_idx]
                    .iter()
                    .chain(edge_deps.iter())
                    .cloned()
                    .collect();
                for dep in incoming {
                    if deps[child_idx].insert(dep) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    deps.into_iter()
        .map(|set| set.into_iter().collect())
        .collect()
}

fn push_mount(mounts: &mut Vec<Mount>, mount: Mount) {
    if !mounts.contains(&mount) {
        mounts.push(mount);
    }
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

fn discover_repo(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> Result<AdapterDiscovery, AdapterError> {
    let (files, mut exclusions) = collect_py_files(repo, includes, options.include_tests)?;
    let mut parsed = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let source = fs::read_to_string(&path)
            .map_err(|err| AdapterError::new(format!("fastapi: failed to read {rel}: {err}")))?;
        parsed.push(parse_file(&rel, &source));
    }

    let consts = ConstIndex::collect(&parsed);
    for file in &mut parsed {
        for router in &mut file.routers {
            if let Some(expr) = &router.prefix_expr {
                router.prefix = consts.resolve_prefix(expr);
            }
            if let Some(expr) = &router.title_expr {
                router.title = resolve_static_string(expr, &consts);
            }
            if let Some(expr) = &router.version_expr {
                router.version = resolve_static_string(expr, &consts);
            }
        }
        for include in &mut file.includes {
            if let Some(expr) = &include.prefix_expr {
                include.prefix = consts.resolve_prefix(expr);
            }
        }
    }
    let (title, version) = declared_app_metadata(&parsed);
    resolve_route_paths(&mut parsed, &consts);
    let modules = ModuleIndex::new(&parsed);
    let aliases = AliasIndex::new(&parsed);
    // Auth-scheme variables are module-scoped but usually defined once in a
    // shared `deps` module and imported everywhere, so the hint recognizes
    // the union of every name bound to a security scheme in the tree.
    let auth_names: HashSet<String> = parsed
        .iter()
        .flat_map(|file| file.auth_names.iter().cloned())
        .collect();

    let schema_classes = scan_schema_classes(&parsed);
    let schema_citations: HashMap<String, Citation> = schema_classes
        .iter()
        .map(|class| (class.name.clone(), class.citation.clone()))
        .collect();
    let known_schemas: HashSet<String> = schema_citations.keys().cloned().collect();
    let mut schemas: Vec<AdapterSchema> = schema_classes
        .into_iter()
        .map(SchemaClassDecl::into_adapter_schema)
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));

    let (graph, prefix_exclusions) = build_prefix_graph(&parsed, &modules);
    exclusions.extend(prefix_exclusions);
    let mounts = propagate_mounts(&parsed, &graph);
    // Dependencies declared on an app, a parent router, or an include call
    // apply to every route below them, so the security hint sees the union
    // inherited along the mount graph (bounded fixpoint, cycle-safe).
    let inherited_dependencies = propagate_dependencies(&parsed, &graph);
    let node_index: HashMap<(usize, usize), usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| ((node.file, node.router), idx))
        .collect();

    let mut routes = Vec::new();
    let mut seen_routes: HashSet<RouteKey> = HashSet::new();
    let mut seen_exclusions: HashSet<RouteKey> = HashSet::new();

    for file in &parsed {
        exclusions.extend(file.route_exclusions.iter().cloned());
    }

    // Deterministic file/decorator order is the parse order already.
    for (file_idx, file) in parsed.iter().enumerate() {
        for decl in &file.routes {
            let owner = resolve_router_ref(&parsed, &modules, file_idx, &decl.route.owner);
            let Some(owner) = owner else {
                let path =
                    join_route_paths(UNRESOLVED_ROUTER_PATH, declared_known(&decl.route.path));
                push_exclusion(
                    &mut exclusions,
                    &mut seen_exclusions,
                    decl.route.method,
                    &path,
                    REASON_ROUTER_UNRESOLVED,
                );
                continue;
            };
            let owner_idx = node_index[&(owner.0, owner.1)];
            let owner_router = &parsed[owner.0].routers[owner.1];
            collect_decl_routes(
                &parsed,
                file_idx,
                &mounts[owner_idx],
                owner_router,
                decl,
                &known_schemas,
                &schema_citations,
                &aliases,
                &auth_names,
                &inherited_dependencies[owner_idx],
                &mut routes,
                &mut exclusions,
                &mut seen_routes,
                &mut seen_exclusions,
            );
        }
    }

    // `add_api_route` / `add_route` registrations: only hidden ones surface,
    // as `hidden_from_schema` exclusions.
    for (file_idx, file) in parsed.iter().enumerate() {
        for call in &file.api_route_calls {
            collect_api_route_exclusions(
                &parsed,
                &modules,
                file_idx,
                &mounts,
                &node_index,
                call,
                &mut exclusions,
                &mut seen_exclusions,
            );
        }
    }

    // A discovered route wins over a route exclusion for the same canonical
    // key; test-code source exclusions are path records, not route keys.
    exclusions.retain(|exclusion| {
        exclusion.is_test_code()
            || !seen_routes.contains(&route_key(exclusion.method, &exclusion.path))
    });

    Ok(AdapterDiscovery {
        routes,
        schemas,
        exclusions,
        title,
        version,
    })
}

/// OpenAPI title/version declared by `FastAPI(...)` constructors.
///
/// Only values that are statically known, non-blank, and unambiguous survive:
/// a value is dropped when it is dynamic, blank (`title=""`, `title=None`), or
/// when different app declarations disagree, so the assembled spec never
/// guesses (and a blank seed can never poison persisted metadata, which
/// assemble rejects). Returns `(title, version)`.
fn declared_app_metadata(files: &[ParsedFile]) -> (Option<String>, Option<String>) {
    let mut titles = BTreeSet::new();
    let mut versions = BTreeSet::new();
    for file in files {
        for router in &file.routers {
            if router.kind != RouterKind::App {
                continue;
            }
            if let Some(title) = &router.title
                && !title.trim().is_empty()
            {
                titles.insert(title.clone());
            }
            if let Some(version) = &router.version
                && !version.trim().is_empty()
            {
                versions.insert(version.clone());
            }
        }
    }
    let unique = |values: BTreeSet<String>| match values.len() {
        1 => values.into_iter().next(),
        _ => None,
    };
    (unique(titles), unique(versions))
}

/// Resolve a metadata expression (a literal, a unique dotted constant such as
/// `settings.TITLE` or `__version__`, or a static f-string).
fn resolve_static_string(expr: &str, consts: &ConstIndex) -> Option<String> {
    static_string_expr(expr.trim(), consts, &[]).or_else(|| consts.resolve_name(expr))
}

/// Report `hidden_from_schema` exclusions for `add_api_route` / `add_route`
/// registrations the OpenAPI schema does not include.
///
/// The registration is hidden when it sets `include_in_schema=False`, when
/// its owner router was constructed with `include_in_schema=False`, or when
/// every mount of its owner router is hidden by an `include_router` edge (or
/// ancestor router). Visible registrations are ignored: Nasca discovers
/// routes from decorators, so a visible `add_api_route` call produces neither
/// a task nor an exclusion (its path or owner are not validated either).
#[allow(clippy::too_many_arguments)]
fn collect_api_route_exclusions(
    files: &[ParsedFile],
    modules: &ModuleIndex,
    file_idx: usize,
    mounts: &[Vec<Mount>],
    node_index: &HashMap<(usize, usize), usize>,
    call: &ApiRouteCall,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let methods = if call.methods.is_empty() {
        vec![Method::Get]
    } else {
        call.methods.clone()
    };
    let owner = resolve_router_ref(files, modules, file_idx, &call.owner);
    let hidden = match owner {
        Some(owner) => {
            let owner_router = &files[owner.0].routers[owner.1];
            call.include_in_schema == Some(false)
                || owner_router.include_in_schema == Some(false)
                || !mounts[node_index[&owner]]
                    .iter()
                    .any(|mount| mount.include_in_schema)
        }
        // Without a resolved owner only the call's own flag can hide it.
        None => call.include_in_schema == Some(false),
    };
    if !hidden {
        return;
    }
    let declared = match &call.path {
        PathArg::Static { value, .. } => value.clone(),
        PathArg::Dynamic { .. } => {
            for method in methods {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method,
                    DYNAMIC_PATH,
                    REASON_DYNAMIC_URL,
                );
            }
            return;
        }
        PathArg::Missing { .. } => {
            for method in methods {
                push_exclusion(
                    exclusions,
                    seen_exclusions,
                    method,
                    UNKNOWN_PATH,
                    REASON_INVALID_URL,
                );
            }
            return;
        }
    };
    if !declared.is_empty() && !is_valid_route_path(&declared) {
        for method in methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &declared,
                REASON_INVALID_URL,
            );
        }
        return;
    }
    let Some(owner) = resolve_router_ref(files, modules, file_idx, &call.owner) else {
        let path = join_route_paths(UNRESOLVED_ROUTER_PATH, &declared);
        for method in methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &path,
                REASON_ROUTER_UNRESOLVED,
            );
        }
        return;
    };
    let owner_router = &files[owner.0].routers[owner.1];
    for mount in &mounts[node_index[&owner]] {
        let base = join_route_paths(&mount.prefix, owner_router.prefix.known());
        let mut full = join_route_paths(&base, &declared);
        if full.is_empty() {
            full = "/".to_owned();
        }
        for &method in &methods {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &full,
                REASON_HIDDEN_FROM_SCHEMA,
            );
        }
    }
}

fn declared_known(path: &PathArg) -> &str {
    match path {
        PathArg::Static { value, .. } => value,
        PathArg::Dynamic { .. } | PathArg::Missing { .. } => "",
    }
}

fn push_exclusion(
    exclusions: &mut Vec<AdapterExclusion>,
    seen: &mut HashSet<RouteKey>,
    method: Method,
    path: &str,
    reason: &str,
) {
    let (path, reason) = if is_valid_route_path(path) {
        (path, reason)
    } else {
        (UNKNOWN_PATH, REASON_INVALID_URL)
    };
    if seen.insert(route_key(method, path)) {
        exclusions.push(AdapterExclusion::new(method, path, reason));
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_decl_routes(
    files: &[ParsedFile],
    file_idx: usize,
    mounts: &[Mount],
    owner_router: &RouterDecl,
    decl: &RouteDecl,
    known_schemas: &HashSet<String>,
    schema_citations: &HashMap<String, Citation>,
    aliases: &AliasIndex,
    auth_names: &HashSet<String>,
    inherited_dependencies: &[String],
    routes: &mut Vec<AdapterRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_routes: &mut HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let method = decl.route.method;
    let declared = match &decl.route.path {
        PathArg::Static { value, .. } => value.clone(),
        PathArg::Dynamic { .. } => {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                DYNAMIC_PATH,
                REASON_DYNAMIC_URL,
            );
            return;
        }
        PathArg::Missing { .. } => {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                UNKNOWN_PATH,
                REASON_INVALID_URL,
            );
            return;
        }
    };
    if !declared.is_empty() && !is_valid_route_path(&declared) {
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            &declared,
            REASON_INVALID_URL,
        );
        return;
    }
    let template = normalize_path_template(&declared);
    if !template.is_expressible() {
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            &declared,
            REASON_UNSUPPORTED_PATH_TEMPLATE,
        );
        return;
    }

    let own = &owner_router.prefix;
    // FastAPI hides an operation from the OpenAPI schema when the route
    // decorator, its router, or any `include_router`/router constructor along
    // the mount path sets `include_in_schema=False`.
    let hidden = decl.route.include_in_schema == Some(false);
    for mount in mounts {
        let base = join_route_paths(&mount.prefix, own.known());
        let mut full = join_route_paths(&base, &declared);
        if full.is_empty() {
            full = "/".to_owned();
        }
        if hidden || !mount.include_in_schema {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &full,
                REASON_HIDDEN_FROM_SCHEMA,
            );
            continue;
        }
        if !mount.resolved || !own.is_static() {
            let sentinel_base = join_route_paths(&base, UNRESOLVED_PREFIX_SEGMENT);
            let exclusion_path = join_route_paths(&sentinel_base, &declared);
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &exclusion_path,
                REASON_ROUTER_PREFIX_UNRESOLVED,
            );
            continue;
        }
        if !is_valid_route_path(&full) {
            push_exclusion(
                exclusions,
                seen_exclusions,
                method,
                &full,
                REASON_INVALID_URL,
            );
            continue;
        }
        emit_route(
            files,
            file_idx,
            decl,
            owner_router,
            method,
            &full,
            &template,
            known_schemas,
            schema_citations,
            aliases,
            auth_names,
            inherited_dependencies,
            routes,
            exclusions,
            seen_routes,
            seen_exclusions,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_route(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    owner_router: &RouterDecl,
    method: Method,
    path: &str,
    template: &super::path_template::PathTemplate,
    known_schemas: &HashSet<String>,
    schema_citations: &HashMap<String, Citation>,
    aliases: &AliasIndex,
    auth_names: &HashSet<String>,
    inherited_dependencies: &[String],
    routes: &mut Vec<AdapterRoute>,
    exclusions: &mut Vec<AdapterExclusion>,
    seen_routes: &mut HashSet<RouteKey>,
    seen_exclusions: &mut HashSet<RouteKey>,
) {
    let file = &files[file_idx];
    let handler_fits = span_fits(decl.handler.def_line, decl.handler.sig_end_line);
    if !handler_fits {
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            path,
            REASON_HANDLER_SPAN_CAP,
        );
        return;
    }
    let handler_citation = build_citation(
        &file.lines,
        &file.rel,
        decl.handler.def_line,
        decl.handler.sig_end_line,
    );
    let Some(operation_citation) = select_operation_citation(files, file_idx, decl, method, path)
    else {
        let span_too_wide = decl.route.decorator_start.abs_diff(decl.handler.def_line)
            > MAX_SPAN_LINE_DIFF as usize;
        push_exclusion(
            exclusions,
            seen_exclusions,
            method,
            path,
            if span_too_wide {
                REASON_OPERATION_SPAN_CAP
            } else {
                REASON_OPERATION_ANCHOR
            },
        );
        return;
    };
    let key = route_key(method, path);
    if !seen_routes.insert(key) {
        return;
    }
    let (seeds, seed_unknown) = handler_seeds(files, file_idx, decl, aliases);
    let seed_set: HashSet<String> = seeds.iter().cloned().collect();
    let mut route = AdapterRoute::new(
        method,
        path,
        Transport::Http,
        operation_citation,
        handler_citation,
    )
    .with_security_hint(SecurityHint {
        requires_auth: decl_requires_auth(files, file_idx, decl, aliases, auth_names)
            || inherited_dependencies
                .iter()
                .chain(owner_router.dependencies.iter())
                .any(|dep| dependency_is_auth(dep, auth_names)),
    })
    .with_view_name(
        decl.route
            .name
            .clone()
            .unwrap_or_else(|| decl.handler.name.clone()),
    )
    .with_path_constraints(handler_path_constraints(
        files, file_idx, decl, template, aliases,
    ))
    .with_schema_seeds(seeds, seed_unknown);
    for schema in known_schemas {
        if seed_set.contains(schema.as_str())
            && let Some(citation) = schema_citations.get(schema)
        {
            route = route.with_nearby_schema_span(schema.clone(), citation.clone());
        }
    }
    routes.push(route);
}

/// Path-template constraints plus any `Path(..., pattern=...)` recorded on a
/// path parameter (the template constraint wins when both exist).
fn handler_path_constraints(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    template: &super::path_template::PathTemplate,
    aliases: &AliasIndex,
) -> BTreeMap<String, String> {
    let mut constraints = template.constraints.clone();
    for param in &decl.handler.params {
        if !template.parameters.contains(&param.name) {
            continue;
        }
        let combined = format!(
            "{} {}",
            param.annotation.as_deref().unwrap_or(""),
            param.default.as_deref().unwrap_or("")
        );
        let expanded = aliases.expand(&files[file_idx].aliases, &combined);
        let mut search = 0usize;
        while let Some(offset) = expanded[search..].find("pattern") {
            let idx = search + offset;
            let end = idx + "pattern".len();
            if !is_simple_boundary(&expanded, idx, end) {
                search = end;
                continue;
            }
            let after = skip_ws(&expanded, end);
            if expanded.as_bytes().get(after) != Some(&b'=') {
                search = end;
                continue;
            }
            let value_start = skip_ws(&expanded, after + 1);
            let value_end = scan_expression_end(&expanded, value_start);
            if let Some((value, _)) = element_static_value(&expanded[value_start..value_end]) {
                constraints.entry(param.name.clone()).or_insert(value);
            }
            search = value_end;
        }
    }
    constraints
}

// ---------------------------------------------------------------------------
// Handler facts: seeds, security, nearby schemas
// ---------------------------------------------------------------------------

/// Type refs and unknown flag derived from the handler signature and the
/// decorator's model arguments.
fn handler_seeds(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    aliases: &AliasIndex,
) -> (Vec<String>, bool) {
    let file_aliases = &files[file_idx].aliases;
    let mut seeds: Vec<String> = Vec::new();
    for param in &decl.handler.params {
        if let Some(annotation) = &param.annotation {
            let expanded = aliases.expand(file_aliases, annotation);
            for name in collect_type_refs(&expanded) {
                if !seeds.contains(&name) {
                    seeds.push(name);
                }
            }
        }
    }
    for name in &decl.handler.return_refs {
        if !seeds.contains(name) {
            seeds.push(name.clone());
        }
    }
    for name in decl
        .route
        .response_models
        .iter()
        .chain(decl.route.response_schema_refs.iter())
    {
        if !seeds.contains(name) {
            seeds.push(name.clone());
        }
    }
    seeds.sort();
    seeds.dedup();
    let unknown = !decl.handler.has_annotation
        && decl.route.response_models.is_empty()
        && decl.route.response_schema_refs.is_empty();
    (seeds, unknown)
}

/// Auth-like dependency markers recognized in a dependency expression.
const AUTH_MARKERS: &[&str] = &[
    "HTTPBearer",
    "HTTPBasic",
    "HTTPDigest",
    "APIKeyHeader",
    "APIKeyQuery",
    "APIKeyCookie",
    "OAuth2PasswordBearer",
    "OAuth2AuthorizationCodeBearer",
    "OpenIdConnect",
    "get_current_user",
    "get_current_active_user",
    "get_current_active_superuser",
    "get_current_superuser",
    "require_auth",
    "requires_auth",
    "verify_token",
    "auth_guard",
    "check_auth",
    "verify_auth",
];

/// Name fragments that mark a dependency as an auth guard, matched
/// case-insensitively anywhere in the dependency expression.
///
/// Deliberately narrow: a plain data dependency (`get_db`, `get_settings`,
/// `common_parameters`) contains none of these. `require` and `parent` cover
/// guards named for the resource they gate (`require_parent`,
/// `require_admin`); `auth`, `token`, `current_user`, `get_current`, `login`
/// and `permission` cover the common guard spellings.
const AUTH_NAME_MARKERS: &[&str] = &[
    "auth",
    "token",
    "require",
    "parent",
    "current_user",
    "get_current",
    "login",
    "permission",
];

/// Whether a dependency expression looks like an auth guard.
///
/// Recognized evidence, in order: a `Security(...)` dependency (FastAPI uses
/// `Security` only for security schemes); a known security-scheme constructor
/// or guard name ([`AUTH_MARKERS`]); a variable bound to a security scheme
/// elsewhere in the tree (`auth_names`); or an auth-ish name fragment
/// ([`AUTH_NAME_MARKERS`]). Plain data dependencies match none of these.
fn dependency_is_auth(expr: &str, auth_names: &HashSet<String>) -> bool {
    let trimmed = expr.trim();
    if trimmed.starts_with("Security(") {
        return true;
    }
    if AUTH_MARKERS.iter().any(|marker| trimmed.contains(marker)) {
        return true;
    }
    if auth_names.iter().any(|name| {
        trimmed
            .match_indices(name.as_str())
            .any(|(idx, _)| is_simple_boundary(trimmed, idx, idx + name.len()))
    }) {
        return true;
    }
    let lowered = trimmed.to_ascii_lowercase();
    AUTH_NAME_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
}

/// Whether a route requires authentication according to dependency
/// heuristics (route decorator and handler parameters).
fn decl_requires_auth(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    aliases: &AliasIndex,
    auth_names: &HashSet<String>,
) -> bool {
    let file = &files[file_idx];
    if decl
        .route
        .dependencies
        .iter()
        .any(|dep| dependency_is_auth(dep, auth_names))
    {
        return true;
    }
    for param in &decl.handler.params {
        let default = param.default.as_deref().unwrap_or("");
        let annotation = param.annotation.as_deref().unwrap_or("");
        let combined_text = format!("{annotation} {default}");
        let combined = aliases.expand(&file.aliases, &combined_text);
        if combined.contains("Depends(") || combined.contains("Security(") {
            for dep in extract_depends(&combined) {
                if dependency_is_auth(&dep, auth_names) {
                    return true;
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Operation citation selection
// ---------------------------------------------------------------------------

fn select_operation_citation(
    files: &[ParsedFile],
    file_idx: usize,
    decl: &RouteDecl,
    method: Method,
    path: &str,
) -> Option<Citation> {
    let file = &files[file_idx];
    let decorator_start = decl.route.decorator_start;
    let decorator_end = decl.route.decorator_end;
    let path_line = decl.route.path.line().max(decorator_start);
    let def_line = decl.handler.def_line;
    let sig_end = decl.handler.sig_end_line;
    let mut windows = vec![
        // Prefer a span carrying both the decorator and the handler, then
        // shrink only when the preferred window fails the anchor or the cap.
        (decorator_start, sig_end),
        (decorator_start, def_line),
        (decorator_start, decorator_end),
        (path_line, sig_end),
        (path_line, def_line),
        (decorator_start, path_line),
        (def_line, sig_end),
    ];
    windows.retain(|(start, end)| span_fits(*start, *end));
    let mut seen = HashSet::new();
    windows.retain(|window| seen.insert(*window));
    for (start, end) in windows {
        let citation = build_citation(&file.lines, &file.rel, start, end);
        if operation_anchor_matches_in(
            &citation.snippet,
            method.as_str(),
            path,
            AnchorLanguage::Python,
        ) {
            return Some(citation);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Pydantic schema discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaProperty {
    name: String,
    rust_name: String,
    schema_type: SchemaType,
    required: bool,
    nullable: bool,
    citation: Citation,
    item_type: Option<SchemaType>,
    type_name: Option<String>,
    type_refs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaOrigin {
    Pydantic,
    Enum,
}

#[derive(Debug, Clone)]
struct SchemaClassDecl {
    name: String,
    /// Resolved by [`scan_schema_classes`] from the base chain: `None` when the
    /// class is not a Pydantic model or enum.
    origin: Option<SchemaOrigin>,
    /// Directly inherits `Enum`, `StrEnum` or `IntEnum`.
    is_enum: bool,
    /// Directly inherits `BaseModel`/`SQLModel`.
    direct_pydantic: bool,
    bases: Vec<String>,
    citation: Citation,
    properties: Vec<SchemaProperty>,
    /// The members of an enum, empty unless all of them could be read.
    enum_values: Vec<AdapterEnumValue>,
}

impl SchemaClassDecl {
    fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        schema.enum_values = self.enum_values;
        for property in self.properties {
            let metadata = AdapterProperty {
                rust_name: property.rust_name,
                wire_name: property.name.clone(),
                schema_type: property.schema_type,
                required: property.required,
                nullable: Some(property.nullable),
                item_type: property.item_type,
                type_name: property.type_name,
                type_refs: property.type_refs,
            };
            schema
                .property_metadata
                .entry(property.name.clone())
                .or_insert(metadata);
            schema
                .property_spans
                .entry(property.name)
                .or_insert(property.citation);
        }
        schema
    }
}

fn scan_schema_classes(files: &[ParsedFile]) -> Vec<SchemaClassDecl> {
    let mut all: Vec<SchemaClassDecl> = Vec::new();
    for file in files {
        all.extend(file.schemas.iter().cloned());
    }
    let mut index: HashMap<String, usize> = HashMap::new();
    for (idx, class) in all.iter().enumerate() {
        index.entry(class.name.clone()).or_insert(idx);
    }
    // Resolve the origin of every class through its base chain: a class that
    // (transitively) inherits `BaseModel`/`SQLModel` is Pydantic, a class that
    // inherits `Enum` is an enum projection.
    let mut origin_memo: Vec<Option<Option<SchemaOrigin>>> = vec![None; all.len()];
    for idx in 0..all.len() {
        let origin =
            resolve_schema_origin(idx, &all, &index, &mut origin_memo, &mut HashSet::new());
        all[idx].origin = origin;
    }
    all.retain(|class| class.origin.is_some());
    let mut index: HashMap<String, usize> = HashMap::new();
    for (idx, class) in all.iter().enumerate() {
        index.entry(class.name.clone()).or_insert(idx);
    }
    let mut memo: Vec<Option<Vec<SchemaProperty>>> = vec![None; all.len()];
    for idx in 0..all.len() {
        let properties =
            resolve_schema_properties(idx, &all, &index, &mut memo, &mut HashSet::new(), 0);
        all[idx].properties = properties;
    }
    let mut out: Vec<SchemaClassDecl> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for class in all {
        if seen.insert(class.name.clone()) {
            out.push(class);
        }
    }
    out.sort_by(|left, right| left.name.cmp(&right.name));
    out
}

/// Resolve whether `idx` is a Pydantic model or enum through its base chain.
fn resolve_schema_origin(
    idx: usize,
    all: &[SchemaClassDecl],
    index: &HashMap<String, usize>,
    memo: &mut [Option<Option<SchemaOrigin>>],
    visiting: &mut HashSet<usize>,
) -> Option<SchemaOrigin> {
    if let Some(cached) = memo[idx] {
        return cached;
    }
    if !visiting.insert(idx) {
        return None;
    }
    let class = &all[idx];
    let origin = if class.is_enum {
        Some(SchemaOrigin::Enum)
    } else if class.direct_pydantic {
        Some(SchemaOrigin::Pydantic)
    } else {
        let mut found = None;
        for base in &class.bases {
            if let Some(base_idx) = index.get(base)
                && resolve_schema_origin(*base_idx, all, index, memo, visiting)
                    == Some(SchemaOrigin::Pydantic)
            {
                found = Some(SchemaOrigin::Pydantic);
                break;
            }
        }
        found
    };
    visiting.remove(&idx);
    memo[idx] = Some(origin);
    origin
}

/// Merge a Pydantic model's inherited properties with its own (own wins,
/// base order first). Cycle-safe and depth-bounded.
fn resolve_schema_properties(
    idx: usize,
    all: &[SchemaClassDecl],
    index: &HashMap<String, usize>,
    memo: &mut [Option<Vec<SchemaProperty>>],
    visiting: &mut HashSet<usize>,
    depth: usize,
) -> Vec<SchemaProperty> {
    if let Some(cached) = &memo[idx] {
        return cached.clone();
    }
    if depth > 32 || !visiting.insert(idx) {
        return all[idx].properties.clone();
    }
    let class = &all[idx];
    let mut properties: Vec<SchemaProperty> = Vec::new();
    if class.origin == Some(SchemaOrigin::Pydantic) {
        for base in &class.bases {
            let Some(base_idx) = index.get(base) else {
                continue;
            };
            if all[*base_idx].origin != Some(SchemaOrigin::Pydantic) {
                continue;
            }
            for property in
                resolve_schema_properties(*base_idx, all, index, memo, visiting, depth + 1)
            {
                push_unique_property(&mut properties, property);
            }
        }
    }
    for property in &class.properties {
        replace_or_push_property(&mut properties, property.clone());
    }
    visiting.remove(&idx);
    memo[idx] = Some(properties.clone());
    properties
}

fn push_unique_property(properties: &mut Vec<SchemaProperty>, property: SchemaProperty) {
    if properties
        .iter()
        .any(|existing| existing.name == property.name)
    {
        return;
    }
    properties.push(property);
}

fn replace_or_push_property(properties: &mut Vec<SchemaProperty>, property: SchemaProperty) {
    if let Some(existing) = properties
        .iter_mut()
        .find(|existing| existing.name == property.name)
    {
        *existing = property;
    } else {
        properties.push(property);
    }
}

/// Clamped citation that keeps `anchor` inside the span.
fn clamped_citation(
    lines: &[String],
    rel: &str,
    start: usize,
    end: usize,
    anchor: usize,
) -> Citation {
    if lines.is_empty() {
        return build_citation(lines, rel, 0, 0);
    }
    let cap = MAX_SPAN_LINE_DIFF as usize;
    let last = lines.len() - 1;
    let anchor = anchor.min(last);
    let mut start = start.min(anchor);
    let mut end = end.max(anchor).min(last);
    if anchor.saturating_sub(start) > cap {
        start = anchor;
    }
    if end.saturating_sub(start) > cap {
        end = start + cap;
    }
    build_citation(lines, rel, start, end)
}

fn base_last_component(part: &str) -> String {
    let head = part.split('[').next().unwrap_or(part).trim();
    last_dotted_component(head).to_owned()
}

fn scan_schemas_in_file(file: &ParsedFile) -> Vec<SchemaClassDecl> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < file.masked.len() {
        if !file.masked[i].statement {
            i += 1;
            continue;
        }
        let trimmed = file.masked[i].text.trim_start();
        if keyword_rest(trimmed, "class").is_none() {
            i += 1;
            continue;
        }
        let Some((name, header_end, bases)) = parse_class_header(file, i) else {
            i += 1;
            continue;
        };
        let class_indent = file.masked[i].indent;
        let body_start = header_end + 1;
        let body_end = file.masked[body_start..]
            .iter()
            .position(|line| line.statement && line.indent <= class_indent)
            .map_or(file.masked.len(), |offset| body_start + offset);
        let body_indent = file.masked[body_start..body_end]
            .iter()
            .find(|line| line.statement && line.indent > class_indent)
            .map(|line| line.indent);
        let base_names: Vec<String> = bases.iter().map(|base| base_last_component(base)).collect();
        let is_enum = base_names
            .iter()
            .any(|base| matches!(base.as_str(), "Enum" | "StrEnum" | "IntEnum"));
        let direct_pydantic = base_names
            .iter()
            .any(|base| base == "BaseModel" || base == "SQLModel");
        let citation = clamped_citation(&file.lines, &file.rel, i, header_end, i);
        let mut properties = Vec::new();
        let mut enum_values = Vec::new();
        if let Some(body_indent) = body_indent {
            if is_enum {
                enum_values =
                    parse_enum_members(file, body_start, body_end, body_indent, &base_names)
                        .unwrap_or_default();
            } else {
                properties = parse_pydantic_fields(file, body_start, body_end, body_indent);
            }
        }
        out.push(SchemaClassDecl {
            name,
            origin: None,
            is_enum,
            direct_pydantic,
            bases: base_names,
            citation,
            properties,
            enum_values,
        });
        i = header_end + 1;
    }
    out
}

/// Parse `class Name(bases):` at `line_idx`, returning the name, header end
/// line, and base expressions.
fn parse_class_header(file: &ParsedFile, line_idx: usize) -> Option<(String, usize, Vec<String>)> {
    let text = &file.masked[line_idx].text;
    let trimmed = text.trim_start();
    let rest = keyword_rest(trimmed, "class")?;
    let leading = text.len() - trimmed.len();
    let class_end = trimmed.len() - rest.len();
    let ws = rest.len() - rest.trim_start().len();
    let name_start = class_end + ws;
    let name = leading_ident(&trimmed[name_start..]);
    if name.is_empty() {
        return None;
    }
    let name_end_col = leading + name_start + name.len();
    let (header_end, colon_col) = find_statement_colon_pos(&file.masked, line_idx, name_end_col)?;
    let joined_masked = file.masked[line_idx..=header_end]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let start_off = masked_joined_offset(&file.masked, line_idx, line_idx, name_end_col);
    let end_off = masked_joined_offset(&file.masked, line_idx, header_end, colon_col);
    let region = &joined_masked[start_off.min(end_off)..end_off];
    let mut bases = Vec::new();
    if let Some(open_rel) = find_top_level_byte(region, b'(')
        && let Some(close_rel) = matching_py_delim(region, open_rel, b'(', b')')
    {
        let args = &region[open_rel + 1..close_rel];
        for part in split_top_level_py(args, b',') {
            let part = part.trim();
            if part.is_empty() || find_top_level_byte(part, b'=').is_some() {
                continue;
            }
            bases.push(part.to_owned());
        }
    }
    Some((name.to_owned(), header_end, bases))
}

fn parse_pydantic_fields(
    file: &ParsedFile,
    body_start: usize,
    body_end: usize,
    body_indent: usize,
) -> Vec<SchemaProperty> {
    let mut out: Vec<SchemaProperty> = Vec::new();
    let mut line_idx = body_start;
    while line_idx < body_end {
        let line = &file.masked[line_idx];
        if !line.statement || line.indent != body_indent {
            line_idx += 1;
            continue;
        }
        let text = &line.text;
        let trimmed = text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
        {
            line_idx += 1;
            continue;
        }
        let leading = text.len() - trimmed.len();
        let name = leading_ident(trimmed);
        if name.is_empty() || name.starts_with('_') {
            line_idx += 1;
            continue;
        }
        let end = logical_statement_end(&file.masked, line_idx).min(body_end.saturating_sub(1));
        let joined_masked = file.masked[line_idx..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let joined_orig = file.lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let name_end = leading + name.len();
        let Some(colon) = find_top_level_byte_from(&joined_masked, name_end, b':') else {
            line_idx = end + 1;
            continue;
        };
        if !joined_masked[name_end..colon].trim().is_empty() {
            line_idx = end + 1;
            continue;
        }
        let eq = find_assignment_eq(&joined_masked, colon + 1);
        let ann_end = eq.unwrap_or(joined_masked.len());
        let annotation = clean_orig[colon + 1..ann_end].trim();
        if annotation.is_empty() {
            line_idx = end + 1;
            continue;
        }
        if matches!(
            annotation_wrapper_name(annotation),
            Some("ClassVar" | "InitVar")
        ) {
            line_idx = end + 1;
            continue;
        }
        let default_text = eq.map(|eq| clean_orig[eq + 1..].trim().to_owned());
        let (mut has_default, mut alias) = pydantic_default_facts(default_text.as_deref());
        // `Annotated[T, Field(alias=..., default=...)]` carries the same field
        // metadata as an `= Field(...)` default; merge it (the `=` form wins).
        if let Some((annotated_default, annotated_alias)) = annotated_field_facts(annotation) {
            has_default |= annotated_default;
            if alias.is_none() {
                alias = annotated_alias;
            }
        }
        let ty = parse_annotation(annotation);
        let required = !has_default && !ty.optional;
        let citation = clamped_citation(&file.lines, &file.rel, line_idx, end, line_idx);
        let property = SchemaProperty {
            name: alias.clone().unwrap_or_else(|| name.to_owned()),
            rust_name: name.to_owned(),
            schema_type: ty.schema_type,
            required,
            nullable: ty.optional,
            citation,
            item_type: ty.first_item().map(|item| item.schema_type),
            type_name: ty.type_name,
            type_refs: ty.type_refs,
        };
        if !out.iter().any(|existing| existing.name == property.name) {
            out.push(property);
        }
        line_idx = end + 1;
    }
    out
}

/// Requiredness and alias carried by `Annotated[T, Field(...)]` (or `Query`,
/// `Path`, `Header`, `Cookie`, `Body`, `Form`, `File`) metadata arguments.
fn annotated_field_facts(annotation: &str) -> Option<(bool, Option<String>)> {
    let (base, args) = find_py_generic(annotation.trim())?;
    if last_dotted_component(base) != "Annotated" {
        return None;
    }
    let parts = split_top_level_py(args, b',');
    let mut has_default = false;
    let mut alias = None;
    for part in parts.iter().skip(1) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((callee, call_args)) = parse_python_call(part) else {
            continue;
        };
        if !matches!(
            last_dotted_component(callee),
            "Field" | "Query" | "Path" | "Header" | "Cookie" | "Body" | "Form" | "File"
        ) {
            continue;
        }
        let (arg_default, arg_alias) =
            pydantic_default_facts(Some(&format!("{callee}({call_args})")));
        has_default |= arg_default;
        if alias.is_none() {
            alias = arg_alias;
        }
    }
    (has_default || alias.is_some()).then_some((has_default, alias))
}

/// Requiredness and alias of a Pydantic field default.
fn pydantic_default_facts(default: Option<&str>) -> (bool, Option<String>) {
    let Some(default) = default else {
        return (false, None);
    };
    let trimmed = default.trim();
    if trimmed.is_empty() {
        return (false, None);
    }
    if let Some((callee, args)) = parse_python_call(trimmed)
        && matches!(
            last_dotted_component(callee),
            "Field" | "Query" | "Path" | "Header" | "Cookie" | "Body" | "Form" | "File"
        )
    {
        let mut has_default = false;
        let mut alias = None;
        for (idx, arg) in split_top_level_py(args, b',').into_iter().enumerate() {
            let arg = arg.trim();
            if arg.is_empty() {
                continue;
            }
            match find_top_level_byte(arg, b'=') {
                Some(eq) => {
                    let key = arg[..eq].trim();
                    let value = arg[eq + 1..].trim();
                    match key {
                        "default" | "default_factory" => has_default = true,
                        "alias" => {
                            alias = element_static_value(value).map(|(value, _)| value);
                        }
                        _ => {}
                    }
                }
                None => {
                    if idx == 0 {
                        // `Field(...)` (Ellipsis) means required; any other
                        // positional value is the default.
                        has_default = arg != "...";
                    }
                }
            }
        }
        return (has_default, alias);
    }
    (true, None)
}

/// [`element_static_value`] with the escapes resolved.
fn resolved_text(element: &str) -> Option<String> {
    element_static_value(element)?;
    let mut value = String::new();
    for literal in scan_py_literals(element) {
        let own = &element[literal.start..literal.end];
        let quote = own.find(['"', '\''])?;
        let (prefix, own) = own.split_at(quote);
        let triple = own.starts_with("\"\"\"") || own.starts_with("'''");
        let delimiter = if triple { 3 } else { 1 };
        let content = own.get(delimiter..own.len().checked_sub(delimiter)?)?;
        value.push_str(&python_text(prefix, content)?);
    }
    Some(value)
}

/// The members of an enum with what is sent for them, or `None` if one of them
/// cannot be read: a list with a gap would look like a complete one.
fn parse_enum_members(
    file: &ParsedFile,
    body_start: usize,
    body_end: usize,
    body_indent: usize,
    bases: &[String],
) -> Option<Vec<AdapterEnumValue>> {
    let has = |name: &str| bases.iter().any(|base| base == name);
    let mut out: Vec<AdapterEnumValue> = Vec::new();
    let mut line_idx = body_start;
    while line_idx < body_end {
        let line = &file.masked[line_idx];
        if !line.statement || line.indent != body_indent {
            line_idx += 1;
            continue;
        }
        let trimmed = line.text.trim_start();
        let leading = line.text.len() - trimmed.len();
        let end = logical_statement_end(&file.masked, line_idx).min(body_end.saturating_sub(1));
        let name = leading_ident(trimmed);
        let after = trimmed[name.len()..].trim_start();
        // `_ignore_` names members that are none, and `__new__` makes values.
        if name == "_ignore_" || (name == "def" && after.starts_with("__new__")) {
            return None;
        }
        if matches!(name, "def" | "async" | "class") {
            line_idx += 1;
            continue;
        }
        let special = name.len() > 2 && name.starts_with('_') && name.ends_with('_');
        if special
            || name.starts_with("__")
            || name == "pass"
            || trimmed.is_empty()
            || trimmed.starts_with(['@', '"', '\'', ')', ']', '}', '.'])
        {
            line_idx = end + 1;
            continue;
        }
        let joined_orig = file.lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        // `label: str` declares no member.
        let eq = find_assignment_eq(&file.masked[line_idx].text, leading + name.len());
        if eq.is_none() && !name.is_empty() && after.starts_with(':') {
            line_idx = end + 1;
            continue;
        }
        let eq = eq.filter(|_| !name.is_empty() && after.starts_with(['=', ':']))?;
        let value_text = clean_orig[eq + 1..].trim();
        let mut start = line_idx;
        let value = if let Some(value) = resolved_text(value_text) {
            EnumValue::Text(value)
        } else if let Ok(number) = value_text.replace('_', "").parse::<serde_json::Number>()
            // A larger integer would lose digits.
            && (!number.is_f64() || value_text.contains(['.', 'e', 'E']))
            && !has("str")
            && !has("StrEnum")
        {
            EnumValue::Number(number)
        } else if has("StrEnum")
            && !file.masked[body_start..body_end]
                .iter()
                .any(|line| line.text.contains("_generate_next_value_"))
            && parse_python_call(value_text)
                .is_some_and(|(callee, _)| last_dotted_component(callee) == "auto")
        {
            // Only the class says what `auto()` makes, so it is cited too.
            while start > 0
                && (file.masked[start].indent >= body_indent
                    || keyword_rest(file.masked[start].text.trim_start(), "class").is_none())
            {
                start -= 1;
            }
            if end - start > MAX_SPAN_LINE_DIFF as usize {
                return None;
            }
            EnumValue::Text(name.to_lowercase())
        } else {
            return None;
        };
        // A second name for the same value is an alias.
        if !out.iter().any(|member| member.value.same(&value)) {
            out.push(AdapterEnumValue {
                name: name.to_owned(),
                value,
                citation: clamped_citation(&file.lines, &file.rel, start, end, line_idx),
            });
        }
        line_idx = end + 1;
    }
    let texts = out
        .iter()
        .filter(|member| matches!(member.value, EnumValue::Text(_)))
        .count();
    (texts == 0 || texts == out.len()).then_some(out)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::tempdir;

    use super::*;
    use crate::core::discovery::DiscoverySource;
    use crate::core::evidence::ElementKind;
    use crate::core::fragment::SourceKind;
    use crate::io::citation_reader::{AnchorRules, AnchorTarget, CitationReader, ElementRequest};

    fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempdir().expect("tempdir");
        for (rel, content) in files {
            let path = dir.path().join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&path, content).expect("write fixture");
        }
        let root = dir.path().to_path_buf();
        (dir, root)
    }

    fn discover(repo: &Path, includes: &[GlobPattern]) -> AdapterDiscovery {
        FastApiAdapter
            .discover(repo, includes)
            .expect("discover fixture")
    }

    fn find_route<'a>(
        discovery: &'a AdapterDiscovery,
        method: Method,
        path: &str,
    ) -> &'a AdapterRoute {
        discovery
            .routes
            .iter()
            .find(|route| route.method == method && route.path == path)
            .unwrap_or_else(|| {
                let found: Vec<String> = discovery
                    .routes
                    .iter()
                    .map(|route| format!("{} {}", route.method.as_str(), route.path))
                    .collect();
                panic!("missing route {} {path}; found {found:?}", method.as_str())
            })
    }

    fn find_exclusion<'a>(
        discovery: &'a AdapterDiscovery,
        method: Method,
        path: &str,
    ) -> &'a AdapterExclusion {
        discovery
            .exclusions
            .iter()
            .find(|exclusion| exclusion.method == method && exclusion.path == path)
            .unwrap_or_else(|| {
                let found: Vec<String> = discovery
                    .exclusions
                    .iter()
                    .map(|exclusion| {
                        format!(
                            "{} {} ({})",
                            exclusion.method.as_str(),
                            exclusion.path,
                            exclusion.reason
                        )
                    })
                    .collect();
                panic!(
                    "missing exclusion {} {path}; found {found:?}",
                    method.as_str()
                )
            })
    }

    fn assert_citation_matches(repo: &Path, citation: &Citation) {
        let content = fs::read_to_string(repo.join(&citation.file)).expect("read cited file");
        let lines: Vec<&str> = content
            .lines()
            .map(|line| line.trim_end_matches('\r'))
            .collect();
        let start = citation.start_line as usize;
        let end = citation.end_line as usize;
        assert!(start >= 1, "start_line must be 1-based: {citation:?}");
        assert!(end >= start, "end_line < start_line: {citation:?}");
        assert!(
            end - start <= MAX_SPAN_LINE_DIFF as usize,
            "span exceeds cap: {citation:?}"
        );
        assert!(end <= lines.len(), "span beyond file: {citation:?}");
        let expected = lines[start - 1..end].join("\n");
        assert_eq!(
            citation.snippet, expected,
            "snippet must match source lines exactly: {citation:?}"
        );
    }

    fn assert_operation_citation_passes_gate(repo: &Path, route: &AdapterRoute) {
        let reader = CitationReader::new(repo).expect("citation reader");
        let rules = AnchorRules::empty();
        let request = ElementRequest::new(
            route.task_id(),
            ElementKind::Operation,
            "/paths",
            SourceKind::LlmDraft,
            route.operation_citation.clone(),
            AnchorTarget::operation(route.method.as_str(), &route.path),
        );
        let result = reader.verify_element_citation(&request, &rules);
        assert!(
            result.is_kept(),
            "operation citation must pass gate for {} {}: {result:?}",
            route.method.as_str(),
            route.path
        );
    }

    fn assert_all_citations(repo: &Path, discovery: &AdapterDiscovery) {
        for route in &discovery.routes {
            assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
            assert_citation_matches(repo, &route.operation_citation);
            assert_citation_matches(repo, &route.handler_citation);
            assert_operation_citation_passes_gate(repo, route);
        }
    }

    const APP_MAIN: &str = r#"from fastapi import FastAPI

app = FastAPI()


@app.get("/health")
async def health() -> dict:
    return {"ok": True}


@app.post("/items")
def create_item() -> dict:
    return {}
"#;

    #[test]
    fn detect_finds_fastapi_markers() {
        let (_dir, empty) = write_repo(&[("README.md", "nothing here")]);
        assert!(!FastApiAdapter.detect(&empty));

        let (_dir, requirements) = write_repo(&[("requirements.txt", "fastapi==0.115\nuvicorn\n")]);
        assert!(FastApiAdapter.detect(&requirements));

        let (_dir, pyproject) = write_repo(&[(
            "backend/pyproject.toml",
            "[project]\ndependencies = [\"fastapi>=0.110\"]\n",
        )]);
        assert!(FastApiAdapter.detect(&pyproject));

        let (_dir, imports) = write_repo(&[(
            "app/main.py",
            "from fastapi import FastAPI\napp = FastAPI()\n",
        )]);
        assert!(FastApiAdapter.detect(&imports));

        let (_dir, decorators) = write_repo(&[(
            "app/routes.py",
            "from .deps import APIRouter\nrouter = APIRouter()\n",
        )]);
        assert!(FastApiAdapter.detect(&decorators));

        // A bare `@router.get(...)` decorator (no fastapi import in the file)
        // still identifies a FastAPI router module.
        let (_dir, bare) = write_repo(&[(
            "app/items.py",
            "from .deps import router\n\n\n@router.get(\"/items\")\nasync def items() -> dict:\n    return {}\n",
        )]);
        assert!(FastApiAdapter.detect(&bare));

        // A Flask blueprint's `@bp.get(...)` is not a FastAPI marker.
        let (_dir, flask) = write_repo(&[(
            "app/views.py",
            "from flask import Blueprint\nbp = Blueprint(\"bp\", __name__)\n\n\n@bp.get(\"/items\")\ndef items():\n    return {}\n",
        )]);
        assert!(!FastApiAdapter.detect(&flask));

        let (_dir, unrelated) =
            write_repo(&[("app/main.py", "import flask\napp = flask.Flask(__name__)\n")]);
        assert!(!FastApiAdapter.detect(&unrelated));

        // Non-repository paths never detect.
        assert!(!FastApiAdapter.detect(Path::new("/nonexistent/nasca-fastapi")));
    }

    #[test]
    fn discovers_basic_app_decorators() {
        let (_dir, repo) = write_repo(&[("app/main.py", APP_MAIN)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 2, "{:?}", discovery.routes);
        let get = find_route(&discovery, Method::Get, "/health");
        assert_eq!(get.transport, Transport::Http);
        assert_eq!(
            get.security,
            Some(SecurityHint {
                requires_auth: false
            })
        );
        assert!(get.handler_citation.snippet.contains("async def health("));
        assert!(
            get.operation_citation
                .snippet
                .contains("@app.get(\"/health\")")
        );
        assert!(get.operation_citation.snippet.contains("async def health("));
        let post = find_route(&discovery, Method::Post, "/items");
        assert!(post.handler_citation.snippet.contains("def create_item("));
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn router_prefix_composes_with_include_router() {
        let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(prefix="/items")


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}


app.include_router(router)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1);
        let route = find_route(&discovery, Method::Get, "/items/{item_id}");
        // The decorator path is a suffix of the emitted path; the anchor
        // still passes.
        assert!(
            !route
                .operation_citation
                .snippet
                .contains("/items/{item_id}")
        );
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn nested_include_router_prefixes_compose() {
        let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
api = APIRouter(prefix="/v1")
items = APIRouter(prefix="/items")

api.include_router(items)
app.include_router(api, prefix="/api")


@items.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        find_route(&discovery, Method::Get, "/api/v1/items/{item_id}");
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn cross_file_router_imports_resolve() {
        let router = r#"from fastapi import APIRouter

router = APIRouter(prefix="/items")


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
        let main = r#"from fastapi import FastAPI

from app.routers.items import router as items_router

app = FastAPI()
app.include_router(items_router, prefix="/api")
"#;
        let (_dir, repo) = write_repo(&[
            ("app/main.py", main),
            ("app/routers/__init__.py", ""),
            ("app/routers/items.py", router),
        ]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        find_route(&discovery, Method::Get, "/api/items/{item_id}");
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn re_exported_router_resolves_through_package_init() {
        let items = r#"from fastapi import APIRouter

router = APIRouter(prefix="/items")


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
        let package = "from app.api.routes.items import router\n";
        let main = r#"from fastapi import FastAPI

from app.api import router

app = FastAPI()
app.include_router(router, prefix="/api")
"#;
        let (_dir, repo) = write_repo(&[
            ("app/main.py", main),
            ("app/api/__init__.py", package),
            ("app/api/routes/__init__.py", ""),
            ("app/api/routes/items.py", items),
        ]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        find_route(&discovery, Method::Get, "/api/items/{item_id}");
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn same_named_module_and_package_prefer_the_package() {
        // `app/routers/items.py` and `app/routers/items/__init__.py` share the
        // module name `app.routers.items`; Python imports the package first.
        let module_file = r#"from fastapi import APIRouter

router = APIRouter(prefix="/from-module")


@router.get("/x")
async def from_module() -> dict:
    return {}
"#;
        let package_file = r#"from fastapi import APIRouter

router = APIRouter(prefix="/from-package")


@router.get("/y")
async def from_package() -> dict:
    return {}
"#;
        let main = r#"from fastapi import FastAPI

from app.routers.items import router

app = FastAPI()
app.include_router(router)
"#;
        let (_dir, repo) = write_repo(&[
            ("app/main.py", main),
            ("app/routers/__init__.py", ""),
            ("app/routers/items.py", module_file),
            ("app/routers/items/__init__.py", package_file),
        ]);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/from-package/y"], "{:?}", discovery.routes);
    }

    #[test]
    fn unresolved_router_import_is_excluded() {
        let source = r#"from fastapi import APIRouter

from app.missing import router


@router.get("/items")
async def read_items() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/routes.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(
            &discovery,
            Method::Get,
            &join_route_paths(UNRESOLVED_ROUTER_PATH, "/items"),
        );
        assert_eq!(exclusion.reason, REASON_ROUTER_UNRESOLVED);
    }

    #[test]
    fn dynamic_include_prefix_is_excluded_at_known_prefix() {
        let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(prefix="/items")
settings = object()

app.include_router(router, prefix=settings.api_prefix)


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let expected = "/items/<router-prefix-unresolved>/{item_id}";
        let exclusion = find_exclusion(&discovery, Method::Get, expected);
        assert_eq!(exclusion.reason, REASON_ROUTER_PREFIX_UNRESOLVED);
    }

    #[test]
    fn unique_static_constant_resolves_as_prefix() {
        let source = r#"from fastapi import APIRouter, FastAPI

API_V1_STR = "/api/v1"

app = FastAPI()
router = APIRouter()


@router.get("/items")
async def read_items() -> dict:
    return {}


app.include_router(router, prefix=API_V1_STR)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        find_route(&discovery, Method::Get, "/api/v1/items");
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn ambiguous_constant_prefix_stays_dynamic() {
        let source = r#"from fastapi import APIRouter, FastAPI

PREFIX = "/api"
app = FastAPI()
router = APIRouter()

app.include_router(router, prefix=PREFIX)


@router.get("/items")
async def read_items() -> dict:
    return {}
"#;
        let other = "PREFIX = \"/v2\"\n";
        let (_dir, repo) = write_repo(&[("app/main.py", source), ("app/other.py", other)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        find_exclusion(&discovery, Method::Get, "/<router-prefix-unresolved>/items");
    }

    const MODELS: &str = r#"from enum import Enum
from typing import Annotated, Optional

from pydantic import BaseModel, Field


class Color(str, Enum):
    RED = "red"
    GREEN = "green"


class Address(BaseModel):
    street: str
    zip_code: Optional[str] = None


class User(BaseModel):
    id: int
    name: str = Field(alias="fullName")
    age: Optional[int]
    address: Address
    colors: list[Color] = []
    nickname: Annotated[str, Field(alias="nickName")]
    score: Annotated[int, Field(default=0)]
    email: pydantic.EmailStr
    created: datetime.datetime
    price: decimal.Decimal
    uid: uuid.UUID
    link: pydantic.HttpUrl
"#;

    #[test]
    fn pydantic_models_discovered_with_property_metadata() {
        let (_dir, repo) = write_repo(&[("app/models.py", MODELS)]);
        let discovery = discover(&repo, &[]);
        let names: Vec<&str> = discovery.schemas.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Address", "Color", "User"]);

        let user = discovery
            .schemas
            .iter()
            .find(|schema| schema.name == "User")
            .expect("User schema");
        let name = &user.property_metadata["fullName"];
        assert_eq!(name.rust_name, "name");
        assert_eq!(name.wire_name, "fullName");
        assert_eq!(name.schema_type, SchemaType::String);
        assert!(name.required);
        assert_eq!(user.property_spans["fullName"].start_line, 19);

        let age = &user.property_metadata["age"];
        assert_eq!(age.schema_type, SchemaType::Integer);
        assert!(!age.required, "Optional fields are not required");
        assert_eq!(age.nullable, Some(true));

        let address = &user.property_metadata["address"];
        assert_eq!(address.schema_type, SchemaType::Object);
        assert_eq!(address.type_name.as_deref(), Some("Address"));
        assert_eq!(address.type_refs, ["Address"]);

        let colors = &user.property_metadata["colors"];
        assert_eq!(colors.schema_type, SchemaType::Array);
        assert_eq!(colors.item_type, Some(SchemaType::Object));
        assert!(colors.type_refs.contains(&"Color".to_owned()));

        // `Annotated[T, Field(...)]` metadata is merged like `= Field(...)`.
        let nickname = &user.property_metadata["nickName"];
        assert_eq!(nickname.rust_name, "nickname");
        assert_eq!(nickname.schema_type, SchemaType::String);
        assert!(
            nickname.required,
            "alias metadata alone keeps the field required"
        );
        let score = &user.property_metadata["score"];
        assert_eq!(score.schema_type, SchemaType::Integer);
        assert!(
            !score.required,
            "Field(default=...) makes the field optional"
        );

        // Common scalar types map to their JSON Schema primitive instead of
        // an opaque object.
        assert_eq!(
            user.property_metadata["email"].schema_type,
            SchemaType::String
        );
        assert_eq!(
            user.property_metadata["created"].schema_type,
            SchemaType::String
        );
        assert_eq!(
            user.property_metadata["price"].schema_type,
            SchemaType::Number
        );
        assert_eq!(
            user.property_metadata["uid"].schema_type,
            SchemaType::String
        );
        assert_eq!(
            user.property_metadata["link"].schema_type,
            SchemaType::String
        );

        let color = discovery
            .schemas
            .iter()
            .find(|schema| schema.name == "Color")
            .expect("Color enum");
        assert!(color.property_metadata.is_empty() && color.property_spans.is_empty());
        let members: Vec<(&str, String)> = color
            .enum_values
            .iter()
            .map(|member| (member.name.as_str(), member.value.to_string()))
            .collect();
        assert_eq!(members[0], ("RED", "\"red\"".to_owned()));
        assert_eq!(members[1], ("GREEN", "\"green\"".to_owned()));
    }

    #[test]
    fn pydantic_inheritance_merges_base_fields() {
        let source = r#"from typing import Optional

from pydantic import BaseModel


class UserBase(BaseModel):
    email: str
    full_name: Optional[str] = None


class UserCreate(UserBase):
    password: str


class UserPublic(UserBase):
    id: int
"#;
        let (_dir, repo) = write_repo(&[("app/schemas.py", source)]);
        let discovery = discover(&repo, &[]);
        let names: Vec<&str> = discovery.schemas.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["UserBase", "UserCreate", "UserPublic"]);
        let create = discovery
            .schemas
            .iter()
            .find(|schema| schema.name == "UserCreate")
            .expect("UserCreate");
        assert!(create.property_metadata.contains_key("email"));
        assert!(create.property_metadata.contains_key("full_name"));
        assert!(create.property_metadata.contains_key("password"));
        assert!(!create.property_metadata["full_name"].required);
    }

    #[test]
    fn handler_seeds_cover_body_response_and_return_models() {
        let models = r#"from pydantic import BaseModel


class ItemIn(BaseModel):
    name: str


class ItemOut(BaseModel):
    id: int
    name: str
"#;
        let routes = r#"from fastapi import APIRouter, Body, Depends, FastAPI

from app.models import ItemIn, ItemOut

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.post("/items", response_model=ItemOut)
async def create_item(item: ItemIn = Body(...)) -> ItemOut:
    return ItemOut(id=1, name=item.name)


@router.get("/items", response_model=list[ItemOut])
async def list_items() -> list[ItemOut]:
    return []
"#;
        let (_dir, repo) = write_repo(&[("app/models.py", models), ("app/routes.py", routes)]);
        let discovery = discover(&repo, &[]);
        let create = find_route(&discovery, Method::Post, "/items");
        assert!(create.schema_seeds.contains(&"ItemIn".to_owned()));
        assert!(create.schema_seeds.contains(&"ItemOut".to_owned()));
        assert!(!create.schema_seed_unknown);
        assert!(create.nearby_schema_spans.contains_key("ItemIn"));
        assert!(create.nearby_schema_spans.contains_key("ItemOut"));
        assert_citation_matches(&repo, &create.nearby_schema_spans["ItemIn"]);
        let list = find_route(&discovery, Method::Get, "/items");
        assert!(list.schema_seeds.contains(&"ItemOut".to_owned()));
    }

    #[test]
    fn responses_mapping_models_are_seeded() {
        let models = r#"from pydantic import BaseModel


class Message(BaseModel):
    message: str


class ItemOut(BaseModel):
    id: int
"#;
        let routes = r#"from fastapi import APIRouter, FastAPI

from app.models import ItemOut, Message

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get(
    "/items",
    response_model=list[ItemOut],
    responses={
        404: {"model": Message},
        409: {"model": Message, "description": "conflict"},
        410: {"model": str},
    },
)
async def list_items() -> list[ItemOut]:
    return []
"#;
        let (_dir, repo) = write_repo(&[("app/models.py", models), ("app/routes.py", routes)]);
        let discovery = discover(&repo, &[]);
        let route = find_route(&discovery, Method::Get, "/items");
        assert!(route.schema_seeds.contains(&"Message".to_owned()));
        assert!(route.schema_seeds.contains(&"ItemOut".to_owned()));
        assert!(route.nearby_schema_spans.contains_key("Message"));
    }

    #[test]
    fn unannotated_handler_marks_seed_unknown() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.get("/ping")
def ping():
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let route = find_route(&discovery, Method::Get, "/ping");
        assert!(route.schema_seeds.is_empty());
        assert!(route.schema_seed_unknown);
    }

    #[test]
    fn auth_dependency_sets_security_hint() {
        let source = r#"from fastapi import APIRouter, Depends, FastAPI
from fastapi.security import HTTPBearer

app = FastAPI()
router = APIRouter()
app.include_router(router)
bearer = HTTPBearer()


@router.get("/public")
async def public() -> dict:
    return {}


@router.get("/private", dependencies=[Depends(bearer)])
async def private() -> dict:
    return {}


@router.get("/me")
async def me(user: dict = Depends(get_current_user)) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            find_route(&discovery, Method::Get, "/public").security,
            Some(SecurityHint {
                requires_auth: false
            })
        );
        assert_eq!(
            find_route(&discovery, Method::Get, "/private").security,
            Some(SecurityHint {
                requires_auth: true
            })
        );
        assert_eq!(
            find_route(&discovery, Method::Get, "/me").security,
            Some(SecurityHint {
                requires_auth: true
            })
        );
    }

    #[test]
    fn ancestor_router_and_app_dependencies_set_security_hint() {
        let source = r#"from fastapi import APIRouter, Depends, FastAPI

app = FastAPI(dependencies=[Depends(verify_token)])
parent = APIRouter(dependencies=[Depends(get_current_user)])
child = APIRouter(prefix="/child")
public_child = APIRouter(prefix="/public")

parent.include_router(child)
app.include_router(parent, prefix="/api")
app.include_router(public_child)


@child.get("/items")
async def items() -> dict:
    return {}


@public_child.get("/open")
async def open_route() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            find_route(&discovery, Method::Get, "/api/child/items").security,
            Some(SecurityHint {
                requires_auth: true
            })
        );
        assert_eq!(
            find_route(&discovery, Method::Get, "/public/open").security,
            Some(SecurityHint {
                requires_auth: true
            }),
            "the app-level dependency applies to every mounted router"
        );
    }

    #[test]
    fn path_parameter_pattern_is_recorded_as_constraint() {
        let source = r#"from fastapi import FastAPI, Path

app = FastAPI()


@app.get("/users/{user_id}")
async def read_user(user_id: str = Path(..., pattern="^[0-9a-f]{8}$")) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let route = find_route(&discovery, Method::Get, "/users/{user_id}");
        assert_eq!(
            route.path_constraints.get("user_id").map(String::as_str),
            Some("^[0-9a-f]{8}$")
        );
    }

    #[test]
    fn api_route_expands_static_methods() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.api_route("/items", methods=["GET", "POST", "DELETE"])
async def items() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let pairs: Vec<(Method, &str)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (Method::Get, "/items"),
                (Method::Post, "/items"),
                (Method::Delete, "/items")
            ]
        );
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn stacked_decorators_emit_each_method() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.get("/items")
@app.post("/items")
async def items() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let methods: Vec<Method> = discovery.routes.iter().map(|route| route.method).collect();
        assert_eq!(methods, [Method::Get, Method::Post]);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn path_template_forms_normalize_and_record_constraints() {
        let source = r#"from fastapi import FastAPI, APIRouter

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get("/items/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}


@router.get("/files/{path:path}")
async def read_file(path: str) -> dict:
    return {}


@router.get("/numbers/{value:\d+}")
async def read_number(value: int) -> dict:
    return {}


@router.get("/wild/{*rest}")
async def read_wild() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let pairs: Vec<(Method, &str)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (Method::Get, "/items/{item_id}"),
                (Method::Get, "/files/{path:path}"),
                (Method::Get, r"/numbers/{value:\d+}"),
            ]
        );
        let path = find_route(&discovery, Method::Get, "/files/{path:path}");
        assert_eq!(
            path.path_constraints.get("path").map(String::as_str),
            Some("path")
        );
        let number = find_route(&discovery, Method::Get, r"/numbers/{value:\d+}");
        assert_eq!(
            number.path_constraints.get("value").map(String::as_str),
            Some(r"\d+")
        );
        let wild = find_exclusion(&discovery, Method::Get, "/wild/{*rest}");
        assert_eq!(wild.reason, REASON_UNSUPPORTED_PATH_TEMPLATE);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn websocket_routes_are_excluded() {
        let source = r#"from fastapi import FastAPI, WebSocket

app = FastAPI()


@app.websocket("/ws")
async def websocket_endpoint(websocket: WebSocket) -> None:
    await websocket.accept()
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/ws");
        assert_eq!(exclusion.reason, REASON_WEBSOCKET_ROUTE);
    }

    #[test]
    fn dynamic_decorator_path_is_excluded() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()
BASE = "/items"


@app.get(BASE + "/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn oversized_prefix_truncates_on_a_char_boundary() {
        // 510 ASCII bytes then `é` (2 bytes): the 512-byte cap falls inside
        // the `é`, so the prefix must be cut back to 511 bytes, not panic.
        let long_prefix = format!("/{}{}", "a".repeat(510), "é");
        assert_eq!(long_prefix.len(), 513);
        assert!(!long_prefix.is_char_boundary(MAX_PREFIX_BYTES));
        let source = format!(
            "from fastapi import APIRouter, FastAPI\n\napp = FastAPI()\nbig = APIRouter(prefix=\"{long_prefix}\")\nchild = APIRouter()\nbig.include_router(child)\napp.include_router(big)\n\n\n@child.get(\"/x\")\nasync def x() -> dict:\n    return {{}}\n"
        );
        let (_dir, repo) = write_repo(&[("app/main.py", &source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let truncated = "/".to_owned() + &"a".repeat(510);
        let expected = format!("{truncated}{UNRESOLVED_PREFIX_SEGMENT}/x");
        let exclusion = find_exclusion(&discovery, Method::Get, &expected);
        assert_eq!(exclusion.reason, REASON_ROUTER_PREFIX_UNRESOLVED);
    }

    #[test]
    fn test_code_excluded_by_default_and_included_on_request() {
        let test_file = |path: &str| {
            format!(
                "from fastapi import FastAPI\n\napp = FastAPI()\n\n\n@app.get(\"{path}\")\nasync def from_test() -> dict:\n    return {{}}\n"
            )
        };
        let routes_file = test_file("/from-test");
        let conftest_file = test_file("/from-conftest");
        let items_file = test_file("/from-items-test");
        let (_dir, repo) = write_repo(&[
            ("app/main.py", APP_MAIN),
            ("tests/test_routes.py", &routes_file),
            ("app/conftest.py", &conftest_file),
            ("app/items_test.py", &items_file),
        ]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 2);
        let test_paths: Vec<&str> = discovery
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(
            test_paths,
            [
                "app/conftest.py",
                "app/items_test.py",
                "tests/test_routes.py"
            ]
        );

        let included = FastApiAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover with tests");
        assert_eq!(included.routes.len(), 5);
        assert!(
            included
                .exclusions
                .iter()
                .all(|exclusion| !exclusion.is_test_code())
        );
    }

    #[test]
    fn comments_strings_and_docstrings_do_not_create_routes() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()

# @app.get("/commented")
DOC = """
@app.get("/docstring")
async def fake() -> dict:
    return {}
"""


@app.get("/real")
async def real() -> dict:
    text = '@app.post("/string")'
    return {"text": text}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let routes: Vec<&str> = discovery.routes.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(routes, ["/real"]);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn dedupes_canonical_route_spellings() {
        let source = r#"from fastapi import FastAPI, APIRouter

app = FastAPI()
router = APIRouter()


@app.get("/runs/{run_id}")
async def by_id(run_id: int) -> dict:
    return {}


@router.get("/runs/{other_id}")
async def by_other(other_id: int) -> dict:
    return {}


app.include_router(router)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        assert_eq!(discovery.routes[0].path, "/runs/{run_id}");
    }

    #[test]
    fn route_order_is_deterministic() {
        let source = r#"from fastapi import FastAPI, APIRouter

app = FastAPI()
router = APIRouter(prefix="/z")


@router.post("/b")
async def zeb() -> dict:
    return {}


@app.get("/a")
async def first() -> dict:
    return {}


@router.get("/b")
async def zeb_get() -> dict:
    return {}


app.include_router(router)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let pairs: Vec<(Method, &str)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (Method::Post, "/z/b"),
                (Method::Get, "/a"),
                (Method::Get, "/z/b")
            ]
        );
        let again = discover(&repo, &[]);
        assert_eq!(again.routes, discovery.routes);
    }

    #[test]
    fn anchor_rules_integration_uses_python_language() {
        let rules = AnchorRules::new(
            |code| FastApiAdapter.status_symbols(code),
            FastApiAdapter.implicit_ok_markers(),
        );
        let snippet = "@router.get(\"/items/{item_id}\", status_code=status.HTTP_200_OK)\nasync def read_item(item_id: int) -> dict:\n    return {}\n";
        assert!(rules.matches_in(
            ElementKind::Operation,
            &AnchorTarget::operation("GET", "/items/{item_id}"),
            snippet,
            AnchorLanguage::Python,
        ));
        assert!(rules.matches_in(
            ElementKind::StatusCode,
            &AnchorTarget::status_code(200),
            snippet,
            AnchorLanguage::Python,
        ));
        assert!(!rules.matches_in(
            ElementKind::Operation,
            &AnchorTarget::operation("POST", "/items/{item_id}"),
            snippet,
            AnchorLanguage::Python,
        ));
        assert!(!rules.matches_in(
            ElementKind::StatusCode,
            &AnchorTarget::status_code(404),
            snippet,
            AnchorLanguage::Python,
        ));
        assert!(rules.matches_in(
            ElementKind::StatusCode,
            &AnchorTarget::status_code(200),
            "return JSONResponse(content={})",
            AnchorLanguage::Python,
        ));
    }

    #[test]
    fn crlf_sources_produce_matching_citations() {
        let source = "from fastapi import FastAPI\r\n\r\napp = FastAPI()\r\n\r\n\r\n@app.get(\"/crlf\")\r\nasync def crlf() -> dict:\r\n    return {}\r\n";
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn include_globs_scope_files() {
        let (_dir, repo) = write_repo(&[
            ("app/api/main.py", APP_MAIN),
            ("app/other/main.py", APP_MAIN),
        ]);
        let includes = [GlobPattern::new("app/api/**")];
        let discovery = discover(&repo, &includes);
        assert_eq!(discovery.routes.len(), 2);
        assert!(
            discovery
                .routes
                .iter()
                .all(|route| route.handler_citation.file == "app/api/main.py")
        );
    }

    #[test]
    fn fstring_route_paths_resolve_through_module_constants() {
        let source = r#"from fastapi import APIRouter, FastAPI

API_PREFIX = "/api/v1"

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get(f"{API_PREFIX}/health")
async def health() -> dict:
    return {}


@router.get(f"{API_PREFIX}/projects/{{project_id}}")
async def project(project_id: str) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.routes.len(), 2, "{:?}", discovery.routes);
        find_route(&discovery, Method::Get, "/api/v1/health");
        // `{{project_id}}` unescapes to a path parameter, not an interpolation.
        find_route(&discovery, Method::Get, "/api/v1/projects/{project_id}");
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn ambiguous_fstring_constant_stays_dynamic() {
        let source = r#"from fastapi import FastAPI

API_PREFIX = "/api/v1"
app = FastAPI()


@app.get(f"{API_PREFIX}/items")
async def items() -> dict:
    return {}
"#;
        let other = "API_PREFIX = \"/v2\"\n";
        let (_dir, repo) = write_repo(&[("app/main.py", source), ("app/other.py", other)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn fstring_handler_parameter_stays_dynamic_even_with_same_named_constant() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()
item_id = "/constant"


@app.get(f"/items/{item_id}")
async def read_item(item_id: str) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn factory_returned_app_resolves_include_owner_and_keeps_other_routers_out_of_root() {
        let app = r#"from fastapi import FastAPI

API_PREFIX = "/api/v1"


def create_app() -> FastAPI:
    app = FastAPI()

    @app.get(f"{API_PREFIX}/health")
    def health() -> dict:
        return {}

    return app
"#;
        let dashboard = r#"from fastapi import APIRouter

router = APIRouter()


@router.api_route("/", methods=["GET", "HEAD"])
def dashboard() -> dict:
    return {}


@router.api_route("/{path:path}", methods=["GET", "HEAD"])
def spa(path: str) -> dict:
    return {}
"#;
        let unmounted = r#"from fastapi import APIRouter

router = APIRouter()


@router.get("/leak")
async def leak() -> dict:
    return {}
"#;
        let main = r#"from app.api.app import create_app
from app.api.dashboard import router as dashboard_router

app = create_app()
app.include_router(dashboard_router)
"#;
        let (_dir, repo) = write_repo(&[
            ("app/api/__init__.py", ""),
            ("app/api/app.py", app),
            ("app/api/dashboard.py", dashboard),
            ("app/api/main.py", main),
            ("app/api/unmounted.py", unmounted),
        ]);
        let discovery = discover(&repo, &[]);
        let pairs: Vec<(Method, &str)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (Method::Get, "/api/v1/health"),
                (Method::Get, "/"),
                (Method::Head, "/"),
                (Method::Get, "/{path:path}"),
                (Method::Head, "/{path:path}"),
            ],
            "{:?}",
            discovery.routes
        );
        // The unmounted router is reported, never emitted at the root.
        let exclusion = find_exclusion(
            &discovery,
            Method::Get,
            &join_route_paths(UNRESOLVED_PREFIX_SEGMENT, "/leak"),
        );
        assert_eq!(exclusion.reason, REASON_ROUTER_PREFIX_UNRESOLVED);
        assert!(
            !discovery.routes.iter().any(|route| route.path == "/leak"),
            "unmounted router leaked at the root: {:?}",
            discovery.routes
        );
        assert_all_citations(&repo, &discovery);
    }

    #[test]
    fn auth_name_heuristic_distinguishes_guards_from_data_dependencies() {
        let source = r#"from fastapi import APIRouter, Depends, FastAPI, Security
from fastapi.security import HTTPBearer

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get("/parent", dependencies=[Depends(require_parent)])
async def parent() -> dict:
    return {}


@router.get("/db")
async def db(session=Depends(get_db)) -> dict:
    return {}


@router.get("/security")
async def security(creds=Security(HTTPBearer())) -> dict:
    return {}


@router.get("/settings")
async def settings(settings=Depends(get_settings)) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let requires_auth = |path: &str| {
            find_route(&discovery, Method::Get, path)
                .security
                .expect("security hint")
                .requires_auth
        };
        assert!(
            requires_auth("/parent"),
            "Depends(require_parent) is a guard"
        );
        assert!(
            !requires_auth("/db"),
            "Depends(get_db) is a data dependency"
        );
        assert!(requires_auth("/security"), "Security(...) is a scheme");
        assert!(
            !requires_auth("/settings"),
            "Depends(get_settings) is a data dependency"
        );
    }

    #[test]
    fn app_title_and_version_are_discovered_from_fastapi_constructor() {
        let source = r#"from fastapi import FastAPI

app = FastAPI(title="Poocha API", version="0.5.0")


@app.get("/")
async def root() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("proxy/app.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title.as_deref(), Some("Poocha API"));
        assert_eq!(discovery.version.as_deref(), Some("0.5.0"));
    }

    #[test]
    fn app_version_and_title_resolve_through_unique_constants() {
        let init = "__version__ = \"0.5.0\"\n";
        let settings = r#"class Settings:
    TITLE = "Poocha API"


settings = Settings()
"#;
        let main = r#"from fastapi import FastAPI

from app import __version__
from app.config import settings

app = FastAPI(title=settings.TITLE, version=__version__)
"#;
        let (_dir, repo) = write_repo(&[
            ("app/__init__.py", init),
            ("app/config.py", settings),
            ("app/main.py", main),
        ]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title.as_deref(), Some("Poocha API"));
        assert_eq!(discovery.version.as_deref(), Some("0.5.0"));
    }

    #[test]
    fn ambiguous_app_metadata_constants_stay_unresolved() {
        let main = r#"from fastapi import FastAPI

app = FastAPI(title=APP_TITLE, version=__version__)
"#;
        let (_dir, repo) = write_repo(&[
            ("app/main.py", main),
            ("app/a.py", "APP_TITLE = \"One\"\n__version__ = \"1.0.0\"\n"),
            ("app/b.py", "APP_TITLE = \"Two\"\n__version__ = \"2.0.0\"\n"),
        ]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title, None);
        assert_eq!(discovery.version, None);
    }

    #[test]
    fn dotted_fastapi_constructor_metadata_is_discovered() {
        let source = r#"import fastapi

app: fastapi.FastAPI = fastapi.FastAPI(title="Dotted API", version="2.0.0")
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title.as_deref(), Some("Dotted API"));
        assert_eq!(discovery.version.as_deref(), Some("2.0.0"));
    }

    #[test]
    fn include_in_schema_false_decorator_is_excluded() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.get("/")
async def root() -> dict:
    return {}


@app.get("/hidden", include_in_schema=False)
async def hidden() -> dict:
    return {}


@app.get("/shown", include_in_schema=True)
async def shown() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/", "/shown"], "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/hidden");
        assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
    }

    #[test]
    fn include_router_include_in_schema_false_hides_child_routes() {
        let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(prefix="/items")
app.include_router(router, include_in_schema=False)


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/items/{item_id}");
        assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
    }

    #[test]
    fn api_router_include_in_schema_false_hides_its_routes() {
        let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(include_in_schema=False)
app.include_router(router)


@router.get("/internal")
async def internal() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/internal");
        assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
    }

    #[test]
    fn add_api_route_include_in_schema_false_is_excluded() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()


def internal_endpoint() -> dict:
    return {}


app.add_api_route("/internal", internal_endpoint, methods=["GET", "POST"], include_in_schema=False)
app.add_api_route("/visible", internal_endpoint, include_in_schema=True)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        find_exclusion(&discovery, Method::Get, "/internal");
        find_exclusion(&discovery, Method::Post, "/internal");
        assert_eq!(
            discovery
                .exclusions
                .iter()
                .find(|exclusion| exclusion.path == "/internal")
                .expect("internal exclusion")
                .reason,
            REASON_HIDDEN_FROM_SCHEMA
        );
        assert!(
            !discovery
                .exclusions
                .iter()
                .any(|exclusion| exclusion.path == "/visible"),
            "visible add_api_route registrations are not reported: {:?}",
            discovery.exclusions
        );
    }

    #[test]
    fn app_metadata_resolves_static_fstrings() {
        let source = r#"from fastapi import FastAPI

NAME = "Poocha"
MAJOR = "0"
MINOR = "5"

app = FastAPI(title=f"{NAME} API", version=f"{MAJOR}.{MINOR}.0")
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title.as_deref(), Some("Poocha API"));
        assert_eq!(discovery.version.as_deref(), Some("0.5.0"));
    }

    #[test]
    fn dynamic_app_metadata_is_dropped() {
        let source = r#"import os
from fastapi import FastAPI

app = FastAPI(title=os.environ.get("TITLE"), version=compute_version())
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title, None);
        assert_eq!(discovery.version, None);
    }

    #[test]
    fn blank_app_metadata_is_dropped() {
        let source = r#"from fastapi import FastAPI

app = FastAPI(title="", version=None)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title, None);
        assert_eq!(discovery.version, None);
    }

    #[test]
    fn disagreeing_app_metadata_declarations_cancel() {
        let source = r#"from fastapi import FastAPI

app = FastAPI(title="One", version="1.0.0")
other = FastAPI(title="Two", version="2.0.0")
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title, None);
        assert_eq!(discovery.version, None);
    }

    #[test]
    fn factory_local_fastapi_metadata_is_discovered() {
        let source = r#"from fastapi import FastAPI


def create_app() -> FastAPI:
    app = FastAPI(title="Factory API", version="3.0.0")
    return app
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(discovery.title.as_deref(), Some("Factory API"));
        assert_eq!(discovery.version.as_deref(), Some("3.0.0"));
    }

    #[test]
    fn fastapi_include_in_schema_false_hides_routes() {
        let source = r#"from fastapi import FastAPI

app = FastAPI(include_in_schema=False)


@app.get("/hidden")
async def hidden() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/hidden");
        assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
    }

    #[test]
    fn add_route_include_in_schema_false_is_excluded() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()


def endpoint() -> dict:
    return {}


app.add_route("/internal", endpoint, include_in_schema=False)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
        let exclusion = find_exclusion(&discovery, Method::Get, "/internal");
        assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
    }

    #[test]
    fn visible_add_route_registrations_create_no_exclusions() {
        let source = r#"from fastapi import FastAPI

app = FastAPI()
other = object()


def handler() -> dict:
    return {}


app.add_api_route(make_path(), handler)
other.add_route("/not-a-router", handler)
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        assert!(
            discovery.exclusions.is_empty(),
            "visible registrations must not be reported: {:?}",
            discovery.exclusions
        );
    }

    #[test]
    fn visible_mount_wins_over_hidden_mount_of_the_same_router() {
        let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter()

app.include_router(router)
app.include_router(router, include_in_schema=False)


@router.get("/items")
async def items() -> dict:
    return {}
"#;
        let (_dir, repo) = write_repo(&[("app/main.py", source)]);
        let discovery = discover(&repo, &[]);
        find_route(&discovery, Method::Get, "/items");
        assert!(
            !discovery
                .exclusions
                .iter()
                .any(|exclusion| exclusion.path == "/items"),
            "a visible mount keeps the route: {:?}",
            discovery.exclusions
        );
    }
}
