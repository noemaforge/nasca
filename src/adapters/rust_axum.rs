//! Rust `axum` + `serde` adapter (primary target: Kindread).
//!
//! T3.6 owns route and transport discovery: a balanced-token scanner for
//! `.route(...)`, `.fallback(...)`, `.fallback_service(...)`, `.route_service(...)`
//! and `.merge(...)` plus transport classification from handler definitions
//! (`Sse<...>` / `text/event-stream` -> `sse`, `WebSocketUpgrade` / `WebSocket`
//! / `extract::ws` -> `websocket`, fallback -> `static_fallback`).
//!
//! T3.7 owns Phase 1.5 shared schema discovery and the status/OK anchor
//! tables. Serde structs and enums are found from `#[derive(...)]` attributes
//! that include `Serialize` or `Deserialize`; `#[serde(...)]` container and
//! field attributes (`rename`, `rename_all`, `rename_all_fields`, `default`,
//! `skip`, `skip_serializing_if`, `flatten`, `tag`, `content`, `untagged`) are
//! honored. `AdapterSchema` carries declaration plus per-property spans and
//! typed [`AdapterProperty`] metadata, both keyed by the effective wire name.
//! Each property metadata entry keeps the Rust declaration identifier
//! (`rust_name`), effective wire/OpenAPI name (`wire_name`), mapped
//! `schema_type`, `required`, optional array `item_type`, and optional
//! referenced `type_name`; each span is the exact field declaration window.
//!
//! # Serde to `SchemaType` mapping
//!
//! | Rust type | `SchemaType` |
//! | --- | --- |
//! | `String`, `&str`, `char`, `Cow<_, str>`, `Uuid`, `PathBuf`, date/time types | `string` |
//! | `u8`..`u128`, `usize`, `i8`..`i128`, `isize` | `integer` |
//! | `f32`, `f64` | `number` |
//! | `bool` | `boolean` |
//! | `Vec<T>`, `[T]`, `[T; N]`, sets, tuples | `array` (every tuple element type is retained internally; the contract records the first) |
//! | `HashMap<K, V>`, `BTreeMap<K, V>`, `serde_json::Value`, `serde_json::Map` | `object` |
//! | `std::time::Duration` | `object` (`serde` emits `{ "secs": u64, "nanos": u32 }`) |
//! | `()` and `PhantomData<T>` | `null` |
//! | `Option<T>` | `T` with `optional = true` and `required = false` |
//! | any other named type | `object` with the type name recorded as a `$ref`-like target |
//!
//! Tuple structs and `#[serde(transparent)]` structs project their single
//! inner type transparently: a named serde type expands into that schema's
//! properties, while a scalar contributes no synthetic `0` object property.
//! Multi-field tuple structs are arrays and keep one property per element.
//!
//! `required` is true only when a field is not `Option`, has no
//! `#[serde(default)]` (field or container), and has no `skip_serializing_if`
//! / directional skip: a property that can be omitted from either direction of
//! the wire representation is treated as optional because one shared schema
//! serves both requests and responses. Directional serde forms
//! (`rename(serialize = "...", deserialize = "...")`, likewise
//! `rename_all` / `rename_all_fields`) deterministically pick the
//! `serialize` spelling (the name the server emits), falling back to
//! `deserialize`.
//!
//! `#[serde(flatten)]` is resolved in a second pass over all scanned files:
//! when the flattened type is a serde schema discovered in the same run, its
//! properties are inlined with their own exact citations (transitively, with
//! cycles cut). External shapes (`serde_json::Value`, `HashMap`, types from
//! other crates) have no discoverable named fields and therefore contribute no
//! property; this is a documented limitation of static discovery.
//!
//! Macro invocation token trees (`quote! { ... }`, `json!(...)`, ...) are
//! skipped like `macro_rules!` templates so they cannot produce phantom
//! schemas. A documented allowlist of item-defining macros (`cfg_if`,
//! `pin_project`, `pin_project_lite`, `paste`, `bitflags`) is transparent
//! instead: their brace bodies are scanned for real items.
//!
//! An externally tagged enum (serde's default) with only unit variants is a
//! string, and its variants are recorded as the allowed values
//! ([`AdapterEnumValue`]). Other enums are projected into the property map
//! because the schema contract has no `oneOf`; this is a documented limitation
//! of the flat property model:
//!
//! - Externally tagged enums with a payload keep one property per variant
//!   keyed by wire name: unit variants as `string`, newtype variants with the
//!   inner mapping, tuple variants as `array`, struct variants as `object`.
//!   That is exact for payload variants (`{ "Variant": payload }`).
//! - `#[serde(tag = "...")]` (internally tagged) enums expose the tag as a
//!   required string. Struct-variant fields and newtype payloads that resolve
//!   to a discovered struct are inlined as *optional* properties: a field only
//!   applies while its tag is selected, so the flat map never claims it is
//!   always present.
//! - `#[serde(tag = "...", content = "...")]` (adjacently tagged) enums expose
//!   the tag (required string) and content (optional object) properties. The
//!   content shape depends on the tag; its referenced types are unioned.
//! - `#[serde(untagged)]` enums fall back to the Rust variant name as a
//!   payload-shape inventory because there is no wire discriminator.
//!
//! A flat property map cannot state that a field is impossible under another
//! tag, so every tagged union is over-approximated: all variant fields are
//! allowed and none is required. A faithful representation needs a
//! `oneOf`/`discriminator` element in the schema contract.
//!
//! Unsupported or unanchorable forms are reported as [`AdapterExclusion`]s
//! rather than silently dropped: `.route_service(...)` (`route_service`),
//! method-router expressions or `let`-bound variables that are not inline
//! method calls (`unresolved_method_router` / `method_router_variable`),
//! wildcard/catch-all paths such as `*rest` or `{*rest}`
//! (`unsupported_path_template`, issue #99), and
//! route declarations whose complete `.route(...)` span exceeds the 16-line
//! citation cap (`operation_citation_exceeds_span_cap`). The last case is
//! fail-closed because a truncated declaration cannot pass the operation anchor
//! gate. Kindread's NDJSON replay stream (`application/x-ndjson`) therefore
//! remains `http`; its server surface yields 21 operations plus the fallback,
//! and MCP router files are scanned independently.
//!
//! Route path arguments are constant-folded (issue #155): a string literal,
//! a `const`/`static` binding, enclosing parentheses, and `concat!(...)` of
//! literals. An unqualified constant resolves lexically in the route's own
//! file (the innermost block containing the reference wins, so a binding in a
//! nested module or another function never shadows an outer one), then a
//! binding in another file; a qualified one (`crate::api::PATH`,
//! `super::auth::PATH`) maps to that module's file first. Otherwise
//! equal-valued bindings anywhere in the scanned tree resolve, and ambiguity
//! or any candidate that cannot fold fails closed. A path expression that
//! cannot be folded is reported as a `dynamic_url` exclusion at
//! `/<dynamic-url>`, and one that folds to an invalid path as `invalid_url` at
//! `/<invalid-url>`, instead of being dropped. A path expression the anchor
//! gate's comment stripper would truncate (a hashed raw string or a raw
//! identifier, anywhere in the expression) is reported as
//! `operation_anchor_unavailable` rather than emitted as a route that can
//! never anchor. The operation anchor accepts constant path operands: a
//! constant declared in the citation span is compared exactly, an out-of-span
//! one is opaque but must stay consistent with the literal chunks, so a
//! folded registration is not doomed at submission. `any(...)`/all-method
//! registrations have no `Method` variant in this contract; they stay a
//! single `GET` `unresolved_method_router` exclusion rather than being
//! expanded into seven operations.
//!
//! # Test-code exclusion
//!
//! By default (issue #86) files under any `tests/`, `benches/`, or `examples/`
//! directory segment are skipped, and `#[cfg(test)]` / `#![cfg(test)]` /
//! `#[cfg(all(test, ...))]` items (including `mod tests { ... }` blocks) are
//! masked out lexically before route, function, and serde schema scanning
//! while preserving offsets and line numbers for citations. Each skipped
//! source is reported as an [`AdapterExclusion::test_code`] entry rather than
//! silently dropped. `DiscoverOptions { include_tests: true }` (CLI
//! `--include-tests`, MCP `include_tests`) disables both filters.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{Citation, EnumValue, SchemaType, SourceKind, is_valid_route_path};
use crate::io::citation_reader::{MAX_SPAN_LINE_DIFF, operation_anchor_matches, strip_comments};

use super::{
    AdapterDiscovery, AdapterEnumValue, AdapterError, AdapterExclusion, AdapterProperty,
    AdapterRoute, AdapterSchema, DiscoverOptions, FrameworkAdapter, GlobPattern,
    path_template::normalize_path_template, route_key,
};

/// Canonical catch-all path used for `.fallback(...)` / `.fallback_service(...)`
/// routes. The registry validates adapter paths as starting with `/` and free
/// of whitespace.
const FALLBACK_PATH: &str = "/*";
const REASON_ROUTE_SERVICE: &str = "route_service";
const REASON_UNRESOLVED_METHOD_ROUTER: &str = "unresolved_method_router";
const REASON_METHOD_ROUTER_VARIABLE: &str = "method_router_variable";
const REASON_OPERATION_SPAN_CAP: &str = "operation_citation_exceeds_span_cap";
const REASON_OPERATION_ANCHOR_UNAVAILABLE: &str = "operation_anchor_unavailable";
const REASON_DYNAMIC_URL: &str = "dynamic_url";
const REASON_INVALID_URL: &str = "invalid_url";
/// Route path expression that cannot be folded statically; reported instead
/// of dropping the registration.
const DYNAMIC_PATH: &str = "/<dynamic-url>";
/// Route path that folded to a statically known but invalid path; reported
/// instead of dropping the registration.
const INVALID_PATH: &str = "/<invalid-url>";
/// Route path uses a framework form OpenAPI cannot express faithfully
/// (wildcard/catch-all); reported instead of inventing a path.
const REASON_UNSUPPORTED_PATH_TEMPLATE: &str = "unsupported_path_template";

/// Bounds for cheap `detect` repository probing.
const MAX_DETECT_FILES: usize = 256;
const MAX_DETECT_DEPTH: usize = 8;
const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Rust `axum` + `serde` adapter: deterministic route, transport, and shared
/// schema discovery over `axum` routers and serde types.
#[derive(Debug, Default)]
pub struct RustAxumAdapter;

impl FrameworkAdapter for RustAxumAdapter {
    fn id(&self) -> &'static str {
        "rust-axum"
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
        let (files, mut exclusions) = collect_rs_files(repo, includes, options.include_tests)?;
        let mut sources: Vec<(String, String)> = Vec::with_capacity(files.len());
        for (rel, path) in files {
            let source = fs::read_to_string(&path).map_err(|err| {
                AdapterError::new(format!("rust-axum: failed to read {rel}: {err}"))
            })?;
            sources.push((rel, source));
        }
        if !options.include_tests {
            let (module_files, module_dirs) = cfg_test_module_targets(repo, &sources);
            let mut kept = Vec::with_capacity(sources.len());
            for (rel, source) in sources {
                let excluded = module_files.contains(&rel)
                    || module_dirs.iter().any(|dir| under_repo_dir(&rel, dir));
                if excluded {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    kept.push((rel, source));
                }
            }
            sources = kept;
        }
        let mut scanned = Vec::with_capacity(sources.len());
        for (rel, source) in sources {
            let lines = LineMap::new(&source);
            let (scan_source, skipped_cfg_test) = if options.include_tests {
                (source, false)
            } else {
                let (masked, skipped) = mask_cfg_test_items(&source);
                (masked, skipped)
            };
            if skipped_cfg_test {
                exclusions.push(AdapterExclusion::test_code(rel.clone()));
            }
            let fns = scan_fns(&scan_source, &lines, &rel);
            scanned.push(FileData {
                rel,
                source: scan_source,
                lines,
                fns,
            });
        }

        let fn_index = build_fn_index(&scanned);
        let consts = ConstIndex::collect(&scanned);
        let mut routes = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_exclusions = HashSet::new();
        for exclusion in &exclusions {
            if !exclusion.is_test_code() {
                seen_exclusions.insert(route_key(exclusion.method, &exclusion.path));
            }
        }
        for (file_idx, _) in scanned.iter().enumerate() {
            let scan = scan_route_calls(&scanned, &consts, file_idx);
            for exclusion in scan.exclusions {
                if seen_exclusions.insert(route_key(exclusion.method, &exclusion.path)) {
                    exclusions.push(exclusion);
                }
            }
            for call in scan.routes {
                if !seen.insert(route_key(call.method, &call.path)) {
                    continue;
                }
                let (transport, handler_citation, seeds, seed_unknown) =
                    resolve_handler(&scanned, &fn_index, file_idx, &call);
                routes.push(
                    AdapterRoute::new(
                        call.method,
                        call.path,
                        transport,
                        call.operation_citation,
                        handler_citation,
                    )
                    .with_schema_seeds(seeds, seed_unknown),
                );
            }
        }

        exclusions.sort_by(|left, right| {
            (left.path.as_str(), left.reason.as_str(), left.method.rank()).cmp(&(
                right.path.as_str(),
                right.reason.as_str(),
                right.method.rank(),
            ))
        });

        let mut drafts = Vec::new();
        let mut seen_schemas = HashSet::new();
        for file in &scanned {
            for draft in scan_schema_items(&file.source, &file.lines, &file.rel) {
                if seen_schemas.insert(draft.name.clone()) {
                    drafts.push(draft);
                }
            }
        }
        resolve_flattened(&mut drafts);
        let mut schemas: Vec<AdapterSchema> = drafts
            .into_iter()
            .map(SchemaDraft::into_adapter_schema)
            .collect();
        schemas.sort_by(|left, right| left.name.cmp(&right.name));

        Ok(AdapterDiscovery {
            routes,
            schemas,
            exclusions,
            ..AdapterDiscovery::empty()
        })
    }

    fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        status_symbols_for(code)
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
    let cargo = dir.join("Cargo.toml");
    if cargo.is_file() {
        let within_size = fs::metadata(&cargo)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if within_size
            && budget.consume()
            && let Ok(content) = fs::read_to_string(&cargo)
            && cargo_toml_has_axum(&content)
        {
            return true;
        }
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
        if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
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
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
        {
            let within_size = fs::metadata(&path)
                .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
            if !within_size || !budget.consume() {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path)
                && rs_uses_axum(&content)
            {
                return true;
            }
        }
    }
    false
}

fn cargo_toml_has_axum(content: &str) -> bool {
    content.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return false;
        }
        let table = line.trim_start_matches('[').trim_end_matches(']').trim();
        if matches!(
            table,
            "dependencies.axum"
                | "workspace.dependencies.axum"
                | "dev-dependencies.axum"
                | "build-dependencies.axum"
        ) {
            return true;
        }
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        key == "axum" || key.starts_with("axum.")
    })
}

fn rs_uses_axum(content: &str) -> bool {
    rust_imports_axum(content)
        || (contains_code_path(content, &["Router", "new"])
            && contains_code_substring(content, ".route("))
}

fn rust_imports_axum(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    let mut last_ident: Option<&str> = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(content, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(content, i);
            let ident = &content[i..end];
            if ident == "axum" {
                let after = skip_trivia_until(content, end, bytes.len());
                if content[after..].starts_with("::") || last_ident == Some("use") {
                    return true;
                }
            }
            last_ident = Some(ident);
            i = end;
            continue;
        }
        if !bytes[i].is_ascii_whitespace() {
            last_ident = None;
        }
        i = advance_char(content, i);
    }
    false
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

type CollectedRsFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

fn collect_rs_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedRsFiles, AdapterError> {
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
    out.sort_by(|a, b| a.0.cmp(&b.0));
    exclusions.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((out, exclusions))
}

/// Whether a repo-relative Rust source path lives in a test/bench/example
/// directory (`tests/`, `benches/`, `examples/` at any depth).
fn is_rust_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((_, directories)) = segments.split_last() else {
        return false;
    };
    directories
        .iter()
        .any(|segment| matches!(*segment, "tests" | "benches" | "examples"))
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
            "rust-axum: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "rust-axum: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            AdapterError::new(format!(
                "rust-axum: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs")
        {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_rust_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

/// One inline module scope enclosing an out-of-line declaration.
#[derive(Debug, Clone)]
struct InlineModuleScope {
    name: String,
    path_attr: Option<String>,
}

/// One out-of-line `mod name;` declaration (optionally with `#[path = "..."]`)
/// together with its enclosing inline-module scopes.
struct OutOfLineModuleDecl {
    name: String,
    path_attr: Option<String>,
    inline_scopes: Vec<InlineModuleScope>,
}

/// Find out-of-line module declarations in `source`. When `require_cfg_test`
/// is true only declarations that are effectively test code (their own
/// `cfg(test)` attribute, an enclosing inline module's `cfg(test)`, or an
/// enclosing test module scope) are returned; otherwise every out-of-line
/// module is returned (used to follow modules whose parent is already test
/// code). Inline `mod name { ... }` bodies are traversed recursively so child
/// module paths and inherited `cfg(test)` attributes are respected.
fn scan_out_of_line_module_decls(source: &str, require_cfg_test: bool) -> Vec<OutOfLineModuleDecl> {
    let mut decls = Vec::new();
    scan_module_items(
        source,
        0,
        source.len(),
        &[],
        false,
        require_cfg_test,
        &mut decls,
    );
    decls
}

fn scan_module_items(
    source: &str,
    start: usize,
    end: usize,
    scopes: &[InlineModuleScope],
    inherited_cfg_test: bool,
    require_cfg_test: bool,
    decls: &mut Vec<OutOfLineModuleDecl>,
) {
    let bytes = source.as_bytes();
    let mut attrs: Vec<AttrBlock> = Vec::new();
    let mut scope_inherited_cfg_test = inherited_cfg_test;
    let mut i = start;
    while i < end {
        let next = skip_trivia_until(source, i, end);
        if next != i {
            i = next;
            continue;
        }
        if i >= end {
            break;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                let block_end = block.end.min(end);
                if block.inner {
                    if attr_requires_test(source, &block) {
                        scope_inherited_cfg_test = true;
                    }
                    attrs.clear();
                } else {
                    attrs.push(block);
                }
                i = block_end;
                continue;
            }
            attrs.clear();
            i = advance_char(source, i).min(end);
            continue;
        }
        if !is_ident_start(bytes[i]) {
            attrs.clear();
            if let Some(next) = skip_noncode_at(source, i) {
                i = next.min(end);
                continue;
            }
            match bytes[i] {
                b'{' => {
                    if let Some(close) = find_matching_delim(source, i, b'{', b'}') {
                        i = (close + 1).min(end);
                    } else {
                        i = advance_char(source, i).min(end);
                    }
                }
                _ => i = advance_char(source, i).min(end),
            }
            continue;
        }
        let ident_end = scan_ident_end(source, i).min(end);
        let word = &source[i..ident_end];
        if word == "pub" && !attrs.is_empty() {
            let after = skip_trivia_until(source, ident_end, end);
            if bytes.get(after) == Some(&b'(')
                && let Some(close) = find_matching_delim(source, after, b'(', b')')
            {
                i = (close + 1).min(end);
            } else {
                i = ident_end;
            }
            continue;
        }
        if word == "mod" {
            let name_start = skip_trivia_until(source, ident_end, end);
            if name_start < end && is_ident_start(bytes[name_start]) {
                let (name_end, name) = scan_logical_ident(source, name_start);
                let after_name = skip_trivia_until(source, name_end, end);
                let path_attr = attrs
                    .iter()
                    .rev()
                    .find(|attr| attr_path_last(&attr.path) == "path")
                    .and_then(|attr| attr_path_value(source, attr));
                let decl_cfg_test = attrs.iter().any(|attr| attr_requires_test(source, attr));
                let effective_cfg_test = scope_inherited_cfg_test || decl_cfg_test;
                if bytes.get(after_name) == Some(&b';') {
                    if !require_cfg_test || effective_cfg_test {
                        decls.push(OutOfLineModuleDecl {
                            name,
                            path_attr,
                            inline_scopes: scopes.to_vec(),
                        });
                    }
                    attrs.clear();
                    i = (after_name + 1).min(end);
                    continue;
                }
                if bytes.get(after_name) == Some(&b'{') {
                    if let Some(close) = find_matching_delim(source, after_name, b'{', b'}') {
                        let mut child_scopes = scopes.to_vec();
                        child_scopes.push(InlineModuleScope { name, path_attr });
                        scan_module_items(
                            source,
                            after_name + 1,
                            close.min(end),
                            &child_scopes,
                            effective_cfg_test,
                            require_cfg_test,
                            decls,
                        );
                        attrs.clear();
                        i = (close + 1).min(end);
                        continue;
                    }
                    attrs.clear();
                    i = (after_name + 1).min(end);
                    continue;
                }
            }
        }
        attrs.clear();
        i = ident_end;
    }
}

/// Extract the string literal of a `#[path = "..."]` attribute.
fn attr_path_value(source: &str, block: &AttrBlock) -> Option<String> {
    if attr_path_last(&block.path) != "path" {
        return None;
    }
    let bytes = source.as_bytes();
    let mut i = block.start;
    while i < block.end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(block.end);
            continue;
        }
        if i >= block.end {
            break;
        }
        if bytes[i] == b'=' {
            let value = skip_trivia_until(source, i + 1, block.end);
            return parse_string_literal_at(source, value, block.end).map(|(value, _)| value);
        }
        i = advance_char(source, i);
    }
    None
}

/// Normalize a repo-relative child path against a repo-relative directory,
/// resolving `.` and `..` lexically and rejecting paths that escape the repo.
fn normalize_repo_rel(base: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<String> = base
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(part) => {
                parts.push(part.to_string_lossy().into_owned());
            }
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

fn join_repo_rel(base: &str, child: &str) -> Option<String> {
    normalize_repo_rel(base, child)
}

fn under_repo_dir(rel: &str, dir: &str) -> bool {
    rel.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Resolve one out-of-line module declaration to candidate repo-relative
/// module files and child-module directory prefixes.
fn resolve_out_of_line_module(
    repo: &Path,
    source_rel: &str,
    decl: &OutOfLineModuleDecl,
) -> (Vec<String>, Vec<String>) {
    let (parent, file_name) = source_rel
        .rsplit_once('/')
        .map_or((String::new(), source_rel.to_owned()), |(parent, name)| {
            (parent.to_owned(), name.to_owned())
        });
    let stem = file_name.strip_suffix(".rs").unwrap_or(&file_name);
    let root_base = if matches!(stem, "lib" | "main" | "mod") {
        parent.clone()
    } else {
        join_repo_rel(&parent, stem).unwrap_or_else(|| stem.to_owned())
    };
    let mut module_dir = Some(root_base.clone());
    for scope in &decl.inline_scopes {
        module_dir = module_dir.and_then(|dir| match scope.path_attr.as_deref() {
            Some(path_attr) => normalize_repo_rel(&dir, path_attr),
            None => join_repo_rel(&dir, &scope.name),
        });
    }
    let Some(module_dir) = module_dir else {
        return (Vec::new(), Vec::new());
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    if let Some(path_attr) = decl.path_attr.as_deref() {
        // Rust resolves `#[path]` on a root-level declaration in a non-root
        // module file (e.g. `src/foo.rs`) relative to the directory containing
        // the source file (`src/`), not the module's child directory
        // (`src/foo/`). Inside an inline module, `#[path]` resolves relative
        // to that inline module's directory instead.
        let path_base = if decl.inline_scopes.is_empty() {
            parent.as_str()
        } else {
            module_dir.as_str()
        };
        if let Some(target) = normalize_repo_rel(path_base, path_attr) {
            if let Some(dir) = target.strip_suffix("/mod.rs") {
                dirs.push(dir.to_owned());
            } else if let Some(dir) = target.strip_suffix(".rs") {
                dirs.push(dir.to_owned());
            }
            files.push(target);
        }
    } else {
        let mut found_base = false;
        for candidate in [
            join_repo_rel(&module_dir, &format!("{}.rs", decl.name)),
            join_repo_rel(&module_dir, &format!("{}/mod.rs", decl.name)),
        ]
        .into_iter()
        .flatten()
        {
            if repo.join(&candidate).is_file() {
                files.push(candidate);
                found_base = true;
            }
        }
        let mut found_sibling = false;
        if decl.inline_scopes.is_empty() && !found_base && root_base != parent {
            for candidate in [
                join_repo_rel(&parent, &format!("{}.rs", decl.name)),
                join_repo_rel(&parent, &format!("{}/mod.rs", decl.name)),
            ]
            .into_iter()
            .flatten()
            {
                if repo.join(&candidate).is_file() {
                    files.push(candidate);
                    found_sibling = true;
                }
            }
        }
        if found_base
            && let Some(dir) = join_repo_rel(&module_dir, &decl.name)
            && repo.join(&dir).is_dir()
        {
            dirs.push(dir);
        }
        if found_sibling
            && let Some(dir) = join_repo_rel(&parent, &decl.name)
            && repo.join(&dir).is_dir()
        {
            dirs.push(dir);
        }
    }
    dirs.retain(|dir| repo.join(dir).is_dir());
    (files, dirs)
}

/// Resolve every out-of-line `#[cfg(test)] mod ...;` declaration to the test
/// source files/directories it owns. Child modules under an already excluded
/// test module are followed recursively.
fn cfg_test_module_targets(
    repo: &Path,
    sources: &[(String, String)],
) -> (HashSet<String>, Vec<String>) {
    let source_map: HashMap<&str, &str> = sources
        .iter()
        .map(|(rel, source)| (rel.as_str(), source.as_str()))
        .collect();
    let mut target_files = HashSet::new();
    let mut target_dirs: Vec<String> = Vec::new();
    let mut queue: Vec<(String, bool)> =
        sources.iter().map(|(rel, _)| (rel.clone(), true)).collect();
    let mut processed: HashSet<(String, bool)> = HashSet::new();
    while let Some((rel, require_cfg_test)) = queue.pop() {
        if !processed.insert((rel.clone(), require_cfg_test)) {
            continue;
        }
        let Some(source) = source_map.get(rel.as_str()) else {
            continue;
        };
        for decl in scan_out_of_line_module_decls(source, require_cfg_test) {
            let (files, dirs) = resolve_out_of_line_module(repo, &rel, &decl);
            for dir in dirs {
                if target_dirs.contains(&dir) {
                    continue;
                }
                for (other_rel, _) in sources {
                    if under_repo_dir(other_rel, &dir) {
                        queue.push((other_rel.clone(), false));
                    }
                }
                target_dirs.push(dir);
            }
            for file in files {
                if file == rel || !source_map.contains_key(file.as_str()) {
                    continue;
                }
                if target_files.insert(file.clone()) {
                    queue.push((file, false));
                }
            }
        }
    }
    (target_files, target_dirs)
}

/// Whether a parsed attribute is `#[cfg(test)]` or an `all(...)` predicate
/// that requires `test` (for example `#[cfg(all(test, feature = "x"))]`).
fn attr_requires_test(source: &str, block: &AttrBlock) -> bool {
    if attr_path_last(&block.path) != "cfg" {
        return false;
    }
    let Some((start, end)) = block.body else {
        return false;
    };
    let raw = source[start..end].trim();
    let compact: String = raw.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact == "test" {
        return true;
    }
    if compact.starts_with("all(")
        && compact.ends_with(')')
        && let Some(inner) = raw
            .split_once('(')
            .map(|(_, rest)| rest.trim_end().strip_suffix(')').unwrap_or(rest))
    {
        return split_top_level(inner, ',')
            .into_iter()
            .any(|part| part.split_whitespace().collect::<String>() == "test");
    }
    false
}

/// Find the end (one past the closing brace or semicolon) of the item or
/// statement annotated by the attributes ending at `attr_end`.
fn find_cfg_test_item_end(source: &str, attr_end: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = skip_trivia_until(source, attr_end, len);
    while pos < len && bytes[pos] == b'#' {
        let block = parse_attr_block(source, pos)?;
        if block.inner {
            break;
        }
        pos = skip_trivia_until(source, block.end, len);
    }
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut angle = 0usize;
    while pos < len {
        if let Some(next) = skip_noncode_at(source, pos) {
            pos = next;
            continue;
        }
        if pos >= len {
            break;
        }
        match bytes[pos] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'<' if bytes.get(pos.wrapping_sub(1)) != Some(&b'-') => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            b'{' if paren == 0 && bracket == 0 && angle == 0 => {
                let close = find_matching_delim(source, pos, b'{', b'}')?;
                return Some(close + 1);
            }
            b';' | b',' if paren == 0 && bracket == 0 && angle == 0 => return Some(pos + 1),
            b'}' if paren == 0 && bracket == 0 && angle == 0 => return Some(pos),
            _ => {}
        }
        pos = advance_char(source, pos);
    }
    None
}

/// Mask `#[cfg(test)]` (and `#![cfg(test)]` / `all(test, ...)`) attributed
/// items out of `source` for all scanners, preserving byte offsets and line
/// breaks so citations still line up with the original source.
///
/// Outer attributes are masked together with the whole contiguous attribute
/// group preceding the item: an item such as
/// `#[derive(Serialize)] #[cfg(test)] struct TestOnly;` must not leave the
/// derive attached to the following production item. Inner `#![cfg(test)]`
/// attributes are masked only through the closing brace of their enclosing
/// module/block; a file-level inner attribute masks to EOF.
fn mask_cfg_test_items(source: &str) -> (String, bool) {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut masked: Option<Vec<u8>> = None;
    let mut changed = false;
    let mut attr_group_start: Option<usize> = None;
    let mut brace_stack: Vec<usize> = Vec::new();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'\n' || bytes[i] == b'\r' || bytes[i] == b' ' || bytes[i] == b'\t' {
            i += 1;
            continue;
        }
        if bytes[i] == b'/' {
            if bytes.get(i + 1) == Some(&b'/') {
                i = skip_line_comment(source, i);
                continue;
            }
            if bytes.get(i + 1) == Some(&b'*') {
                i = skip_block_comment(source, i);
                continue;
            }
        }
        if bytes[i] == b'#'
            && let Some(block) = parse_attr_block(source, i)
        {
            if block.inner {
                attr_group_start = None;
                if attr_requires_test(source, &block) {
                    let end = match brace_stack.last().copied() {
                        Some(open) => find_matching_delim(source, open, b'{', b'}')
                            .unwrap_or_else(|| len.saturating_sub(1)),
                        None => len,
                    };
                    let buf = masked.get_or_insert_with(|| bytes.to_vec());
                    for byte in &mut buf[block.start..end] {
                        if *byte != b'\n' && *byte != b'\r' {
                            *byte = b' ';
                        }
                    }
                    changed = true;
                    i = end;
                    continue;
                }
                i = block.end;
                continue;
            }
            if attr_group_start.is_none() {
                attr_group_start = Some(block.start);
            }
            if attr_requires_test(source, &block) {
                match find_cfg_test_item_end(source, block.end) {
                    Some(end) => {
                        let start = attr_group_start.unwrap_or(block.start);
                        let buf = masked.get_or_insert_with(|| bytes.to_vec());
                        for byte in &mut buf[start..end] {
                            if *byte != b'\n' && *byte != b'\r' {
                                *byte = b' ';
                            }
                        }
                        changed = true;
                        attr_group_start = None;
                        i = end;
                        continue;
                    }
                    None => {
                        attr_group_start = None;
                        i = block.end;
                        continue;
                    }
                }
            }
            i = block.end;
            continue;
        }
        // Any non-trivia token ends a contiguous outer-attribute group.
        attr_group_start = None;
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'{' => {
                brace_stack.push(i);
                i += 1;
            }
            b'}' => {
                brace_stack.pop();
                i += 1;
            }
            _ => i = advance_char(source, i),
        }
    }
    match masked {
        Some(buf) => (
            String::from_utf8(buf).expect("masking preserves UTF-8 byte boundaries"),
            changed,
        ),
        None => (source.to_owned(), false),
    }
}

// ---------------------------------------------------------------------------
// Line mapping and citations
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
// Function-definition index
// ---------------------------------------------------------------------------

struct FnDef {
    name: String,
    def_start: usize,
    sig_end: usize,
    def_end: usize,
    citation: Citation,
}

struct FileData {
    rel: String,
    source: String,
    lines: LineMap,
    fns: Vec<FnDef>,
}

#[derive(Clone, Copy)]
struct FnKey {
    file_idx: usize,
    fn_idx: usize,
}

fn build_fn_index(files: &[FileData]) -> HashMap<String, Vec<FnKey>> {
    let mut index: HashMap<String, Vec<FnKey>> = HashMap::new();
    for (file_idx, file) in files.iter().enumerate() {
        for (fn_idx, def) in file.fns.iter().enumerate() {
            index
                .entry(def.name.clone())
                .or_default()
                .push(FnKey { file_idx, fn_idx });
        }
    }
    index
}

fn scan_fns(source: &str, lines: &LineMap, rel: &str) -> Vec<FnDef> {
    let bytes = source.as_bytes();
    let mut defs = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "fn" {
                let name_start = skip_trivia_until(source, end, bytes.len());
                if name_start < bytes.len() && is_ident_start(bytes[name_start]) {
                    let name_end = scan_ident_end(source, name_start);
                    let name = source[name_start..name_end].to_owned();
                    let mut k = name_end;
                    let mut paren_depth = 0usize;
                    let mut bracket_depth = 0usize;
                    let mut open_brace = None;
                    while k < bytes.len() {
                        if let Some(next) = skip_noncode_at(source, k) {
                            k = next;
                            continue;
                        }
                        if k >= bytes.len() {
                            break;
                        }
                        match bytes[k] {
                            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                                open_brace = Some(k);
                                break;
                            }
                            b';' if paren_depth == 0 && bracket_depth == 0 => break,
                            b'(' => paren_depth += 1,
                            b')' => paren_depth = paren_depth.saturating_sub(1),
                            b'[' => bracket_depth += 1,
                            b']' => bracket_depth = bracket_depth.saturating_sub(1),
                            _ => {}
                        }
                        k = advance_char(source, k);
                    }
                    if let Some(open) = open_brace
                        && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                    {
                        let start_line = lines.line_index(i);
                        let end_line = lines.line_index(open);
                        let citation = lines.citation(rel, start_line, end_line);
                        defs.push(FnDef {
                            name,
                            def_start: i,
                            sig_end: open,
                            def_end: close + 1,
                            citation,
                        });
                        i = close + 1;
                        continue;
                    }
                    i = name_end;
                    continue;
                }
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    defs
}

// ---------------------------------------------------------------------------
// Route scanning
// ---------------------------------------------------------------------------

enum HandlerRef {
    Function(String),
    Inline(String),
    Unknown,
}

struct RouteCall {
    method: Method,
    path: String,
    is_fallback: bool,
    operation_citation: Citation,
    handler: HandlerRef,
}

struct RouteScan {
    routes: Vec<RouteCall>,
    exclusions: Vec<AdapterExclusion>,
}

impl RouteScan {
    fn new() -> Self {
        Self {
            routes: Vec::new(),
            exclusions: Vec::new(),
        }
    }
}

struct MethodCall {
    method: Method,
    handler: HandlerRef,
    start: usize,
    end: usize,
}

// ---------------------------------------------------------------------------
// Constant folding for route path expressions
// ---------------------------------------------------------------------------

/// Bound on identifier chains followed while folding a path expression.
const MAX_CONST_DEPTH: usize = 8;

/// One `const`/`static` declaration's initializer and lexical scope.
struct ConstBinding {
    file_idx: usize,
    expr_start: usize,
    expr_end: usize,
    /// Byte range of the block the declaration lives in (the whole file for a
    /// module-scope item). A binding only shadows a reference inside it.
    scope_start: usize,
    scope_end: usize,
}

/// One name imported by a `use` declaration, with the block it is visible in.
///
/// `use` items are items: like `const`, they are in scope for the whole block
/// that contains them, and an inner block's import shadows an outer binding.
struct UseBinding {
    file_idx: usize,
    /// Offset of the `use` keyword (for cycle bookkeeping and scope checks
    /// when the imported path is itself resolved).
    use_offset: usize,
    /// Byte range of the block the declaration lives in.
    scope_start: usize,
    scope_end: usize,
    /// The imported path's segments (`crate::api::PATH`).
    segments: Vec<String>,
}

/// String constants and imported names declared across the scanned tree,
/// keyed by the last path segment.
///
/// Lookup is qualifier-aware ([`ConstIndex::resolve_path`]): an unqualified
/// name resolves lexically within the route's own file (the innermost block
/// containing the reference, then an imported binding from another file), a
/// qualified path (`crate::api::PATH`, `super::auth::PATH`) maps to that
/// module's file, and otherwise several distinct values for one name are
/// ambiguous and fail closed (no route is invented).
#[derive(Default)]
struct ConstIndex {
    by_name: HashMap<String, Vec<ConstBinding>>,
    uses: HashMap<String, Vec<UseBinding>>,
    /// Inline `mod NAME { ... }` bodies per file, indexed like `files`, so a
    /// `super::` inside an inline module can leave that module first.
    inline_mods: Vec<Vec<InlineMod>>,
}

impl ConstIndex {
    fn collect(files: &[FileData]) -> Self {
        let mut index = Self::default();
        for (file_idx, file) in files.iter().enumerate() {
            collect_const_bindings(&file.source, file_idx, &mut index.by_name);
            collect_use_bindings(&file.source, file_idx, &mut index.uses);
            index.inline_mods.push(collect_inline_mods(&file.source));
        }
        index
    }

    /// Resolve a constant path as seen from `file_idx` at `use_offset` to a
    /// unique string value.
    ///
    /// An unqualified name resolves lexically: the innermost same-file
    /// binding whose block contains the reference wins (a `mod` or function
    /// body is a block, so a nested declaration never shadows an outer one
    /// from outside). With no same-file binding in scope, a binding declared
    /// in another file (an imported name) is used. A qualified path
    /// (`crate::api::PATH`, `super::auth::PATH`) resolves the qualifier to the
    /// module's file(s) first, so a same-file shadow cannot win. Without a
    /// resolvable qualifier only a tree-wide unique value resolves. Every
    /// selected candidate must fold: a candidate that fails (cycle,
    /// non-string initializer) makes the whole lookup fail closed rather
    /// than being skipped in favour of another value.
    fn resolve_path(
        &self,
        files: &[FileData],
        file_idx: usize,
        use_offset: usize,
        segments: &[String],
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        if depth > MAX_CONST_DEPTH {
            return None;
        }
        let name = segments.last()?;
        let candidates: Vec<&ConstBinding> =
            if segments.len() == 1 {
                let bindings = self.by_name.get(name);
                let in_scope: Vec<&ConstBinding> = bindings
                    .into_iter()
                    .flatten()
                    .filter(|binding| {
                        binding.file_idx == file_idx
                            && binding.scope_start <= use_offset
                            && use_offset < binding.scope_end
                    })
                    .collect();
                let in_scope_uses: Vec<&UseBinding> = self
                    .uses
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter(|binding| {
                        binding.file_idx == file_idx
                            && binding.scope_start <= use_offset
                            && use_offset < binding.scope_end
                    })
                    .collect();
                let innermost_const = in_scope.iter().map(|binding| binding.scope_start).max();
                let innermost_use = in_scope_uses
                    .iter()
                    .map(|binding| binding.scope_start)
                    .max();
                match (innermost_const, innermost_use) {
                    // An import in a narrower block wins over an outer constant,
                    // exactly as rustc resolves the name.
                    (Some(const_scope), Some(use_scope)) if use_scope > const_scope => {
                        return self.resolve_use(files, &in_scope_uses, use_scope, depth, visiting);
                    }
                    // A constant declared in a narrower block wins over an outer
                    // import, exactly as rustc resolves the name.
                    (Some(const_scope), Some(use_scope)) if const_scope > use_scope => in_scope
                        .into_iter()
                        .filter(|binding| binding.scope_start == const_scope)
                        .collect(),
                    // A `const` and a `use` of one name in the same block is a
                    // Rust name conflict: fail closed.
                    (Some(_), Some(_)) => return None,
                    (Some(_), None) => {
                        // The innermost enclosing block wins; ties (cfg
                        // alternatives) must agree on one value.
                        let innermost = innermost_const.unwrap_or(0);
                        in_scope
                            .into_iter()
                            .filter(|binding| binding.scope_start == innermost)
                            .collect()
                    }
                    (None, Some(use_scope)) => {
                        return self.resolve_use(files, &in_scope_uses, use_scope, depth, visiting);
                    }
                    (None, None) => {
                        let other_file: Vec<&ConstBinding> = bindings
                            .into_iter()
                            .flatten()
                            .filter(|binding| binding.file_idx != file_idx)
                            .collect();
                        if other_file.is_empty() {
                            return None;
                        }
                        other_file
                    }
                }
            } else {
                let qualifier = &segments[..segments.len() - 1];
                let inline_mods = self
                    .inline_mods
                    .get(file_idx)
                    .map_or(&[][..], Vec::as_slice);
                match qualified_module_files(files, file_idx, use_offset, inline_mods, qualifier) {
                    Some(target) => {
                        let filtered: Vec<&ConstBinding> =
                            self.by_name
                                .get(name)
                                .into_iter()
                                .flatten()
                                .filter(|binding| {
                                    target.files.contains(files[binding.file_idx].rel.as_str())
                                })
                                .filter(|binding| match target.inline_scope {
                                    Some((open, close)) => {
                                        binding.scope_start == open && binding.scope_end == close
                                    }
                                    // A binding declared directly in an inline module
                                    // body is a member of that submodule, not of the
                                    // file module: `super::P` from inside `mod a` must
                                    // not see `a`'s `P`.
                                    None => !self.inline_mods.get(binding.file_idx).is_some_and(
                                        |modules| {
                                            modules.iter().any(|module| {
                                                module.open == binding.scope_start
                                                    && module.close == binding.scope_end
                                            })
                                        },
                                    ),
                                })
                                .collect();
                        if filtered.is_empty() {
                            return None;
                        }
                        filtered
                    }
                    None => self.by_name.get(name).into_iter().flatten().collect(),
                }
            };
        let mut value: Option<String> = None;
        for binding in candidates {
            if !visiting.insert((binding.file_idx, binding.expr_start)) {
                // A cycle cannot resolve: fail closed.
                return None;
            }
            let candidate = eval_const_expr(
                files,
                self,
                binding.file_idx,
                binding.expr_start,
                binding.expr_end,
                depth + 1,
                true,
                visiting,
            );
            visiting.remove(&(binding.file_idx, binding.expr_start));
            let candidate = candidate?;
            match &value {
                Some(existing) if *existing != candidate => return None,
                Some(_) => {}
                None => value = Some(candidate),
            }
        }
        value
    }

    /// Resolve the import selected at the innermost `scope` by resolving the
    /// path it renames. Several imports at one scope (cfg alternatives) must
    /// name the same path.
    fn resolve_use(
        &self,
        files: &[FileData],
        in_scope: &[&UseBinding],
        scope: usize,
        depth: usize,
        visiting: &mut HashSet<(usize, usize)>,
    ) -> Option<String> {
        let mut chosen: Option<&UseBinding> = None;
        for binding in in_scope
            .iter()
            .filter(|binding| binding.scope_start == scope)
        {
            match chosen {
                Some(existing) if existing.segments != binding.segments => return None,
                Some(_) => {}
                None => chosen = Some(binding),
            }
        }
        let chosen = chosen?;
        if !visiting.insert((chosen.file_idx, chosen.use_offset)) {
            // A cycle cannot resolve: fail closed.
            return None;
        }
        let value = self.resolve_path(
            files,
            chosen.file_idx,
            chosen.use_offset,
            &chosen.segments,
            depth + 1,
            visiting,
        );
        visiting.remove(&(chosen.file_idx, chosen.use_offset));
        value
    }
}

/// Where a Rust path qualifier points: candidate files, and the inline module
/// body when the qualifier names one.
struct ModuleTarget {
    files: HashSet<String>,
    /// `(open, close)` of the named inline module body: only bindings declared
    /// directly in it are members.
    inline_scope: Option<(usize, usize)>,
}

/// One inline `mod NAME { ... }` body in a file.
struct InlineMod {
    name: String,
    /// Byte range of the module body (between the braces).
    open: usize,
    close: usize,
    /// Byte range of the block the `mod` item is declared in. Items are in
    /// scope for their whole block, so the name is visible at every offset in
    /// this range, including before the declaration.
    scope_start: usize,
    scope_end: usize,
}

/// Result of looking up one path segment among inline `mod` declarations.
enum InlineLookup<'a> {
    /// No inline `mod` of that name is in scope.
    Absent,
    /// One inline `mod` is in scope (or several cfg alternatives agree on the
    /// same body).
    Found(&'a InlineMod),
    /// Several cfg alternatives disagree on the body: fail closed.
    Ambiguous,
}

/// Files that may declare a module named by a Rust path qualifier.
///
/// `crate::api::X` resolves to `src/api.rs` or `src/api/mod.rs` (the crate
/// root is the directory of `main.rs`/`lib.rs`); `super::auth::X` resolves
/// relative to the parent module of the route's file. Inline `mod` bodies are
/// walked first: `super` inside `mod a { mod b { ... } }` names `a`, whose
/// items live in the same file, not the file-based parent that a directory
/// mapping alone would pick. A qualifier that names a module itself (`self`,
/// `super`, `crate`) resolves to that module's own file(s), never to every
/// file in the directory. A plain first segment is a name in the current
/// module's scope (Rust 2018 uniform paths): an inline `mod` declared in an
/// enclosing block of the reference shadows a same-named file module (items
/// are in scope for their whole block), so it is entered instead, and a name
/// declared inline is never resolved to a file module. When no module file
/// matches, the caller fails closed instead of guessing from tree-wide name
/// uniqueness.
fn qualified_module_files(
    files: &[FileData],
    file_idx: usize,
    ref_offset: usize,
    inline_mods: &[InlineMod],
    qualifier: &[String],
) -> Option<ModuleTarget> {
    let rel = files.get(file_idx)?.rel.as_str();
    let base_dir = module_dir(rel).to_owned();
    // Directory of the module `rel` defines, before any inline modules:
    // `src/server.rs` defines module `server` in `src/server`, a module root
    // file (`mod.rs`/`lib.rs`/`main.rs`) already sits in its own directory.
    let module_own_dir = if is_module_file(rel) {
        base_dir
    } else {
        let stem = rel
            .rsplit('/')
            .next()
            .unwrap_or(rel)
            .trim_end_matches(".rs");
        if base_dir.is_empty() {
            stem.to_owned()
        } else {
            format!("{base_dir}/{stem}")
        }
    };
    // Inline `mod` bodies enclosing the reference, outermost first.
    let mut chain: Vec<&InlineMod> = inline_mods
        .iter()
        .filter(|module| module.open < ref_offset && ref_offset < module.close)
        .collect();
    chain.sort_by_key(|module| module.open);
    // Directory of the module the reference sits in: inline modules add path
    // components to the directory of their file-based children.
    let mut dir = chain.iter().fold(module_own_dir, |dir, module| {
        format!("{dir}/{}", module.name)
    });
    let mut remaining = qualifier;
    // The inline module the qualifier names, when it ends in one.
    let mut inline_target: Option<&InlineMod> = None;
    // Whether the path starts with a plain name, resolved lexically at the
    // reference. `crate`/`self`/`super` start from a module, so only module
    // members resolve there.
    let mut plain_start = false;
    match remaining.first().map(String::as_str) {
        Some("crate") => {
            dir = crate_root_dir(files);
            remaining = &remaining[1..];
        }
        Some("self") => {
            inline_target = chain.last().copied();
            remaining = &remaining[1..];
        }
        Some("super") => {
            // `super` leaves the innermost module: inline modules first, then
            // the file-based parent directory.
            let mut inline_depth = chain.len();
            while remaining.first().map(String::as_str) == Some("super") {
                dir = parent_dir(&dir);
                inline_depth = inline_depth.saturating_sub(1);
                remaining = &remaining[1..];
            }
            inline_target = (inline_depth > 0).then(|| chain[inline_depth - 1]);
        }
        // A plain first segment is a child of the current module.
        _ => plain_start = true,
    }
    if remaining.is_empty() {
        // The qualifier names a module itself.
        if let Some(module) = inline_target {
            // Inline modules live in the reference's own file; only bindings
            // declared directly in the body are members.
            return Some(ModuleTarget {
                files: HashSet::from([rel.to_owned()]),
                inline_scope: Some((module.open, module.close)),
            });
        }
        if qualifier.first().map(String::as_str) == Some("self") {
            return Some(ModuleTarget {
                files: HashSet::from([rel.to_owned()]),
                inline_scope: None,
            });
        }
        let root = crate_root_dir(files);
        if dir == root || dir.is_empty() {
            return Some(ModuleTarget {
                files: ["lib.rs", "main.rs"]
                    .into_iter()
                    .map(|name| {
                        if root.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{root}/{name}")
                        }
                    })
                    .collect(),
                inline_scope: None,
            });
        }
        return Some(ModuleTarget {
            files: HashSet::from([format!("{dir}.rs"), format!("{dir}/mod.rs")]),
            inline_scope: None,
        });
    }
    // Walk the remaining segments. A segment naming an inline `mod` reachable
    // from the reference is that module, never a same-named file module: an
    // unqualified path resolves through the innermost block-scoped `mod` at
    // the reference (a fn-local `mod a` shadows a file `mod a;`), and inside
    // an inline module only its direct members resolve.
    let mut context: Option<&InlineMod> = inline_target;
    for (pos, segment) in remaining.iter().enumerate() {
        let lookup = match context {
            Some(parent) => inline_member(inline_mods, parent, segment),
            None if pos == 0 && plain_start => inline_in_scope(inline_mods, segment, ref_offset),
            None => InlineLookup::Absent,
        };
        let module = match lookup {
            InlineLookup::Found(module) => module,
            // Contradictory cfg alternatives: fail closed rather than pick a
            // body (and never fall back to a file module of that name).
            InlineLookup::Ambiguous => return None,
            InlineLookup::Absent => {
                let joined = remaining[pos..].join("/");
                let base = if dir.is_empty() {
                    joined
                } else {
                    format!("{dir}/{joined}")
                };
                return Some(ModuleTarget {
                    files: HashSet::from([format!("{base}.rs"), format!("{base}/mod.rs")]),
                    inline_scope: None,
                });
            }
        };
        dir = if dir.is_empty() {
            segment.clone()
        } else {
            format!("{dir}/{segment}")
        };
        if pos + 1 == remaining.len() {
            // Inline modules live in the reference's own file; only bindings
            // declared directly in the body are members.
            return Some(ModuleTarget {
                files: HashSet::from([rel.to_owned()]),
                inline_scope: Some((module.open, module.close)),
            });
        }
        context = Some(module);
    }
    None
}

/// Innermost inline `mod` named `name` declared in a block containing
/// `offset`, if any.
fn inline_in_scope<'a>(
    inline_mods: &'a [InlineMod],
    name: &str,
    offset: usize,
) -> InlineLookup<'a> {
    pick_inline(
        inline_mods
            .iter()
            .filter(|module| {
                module.name == name && module.scope_start <= offset && offset < module.scope_end
            })
            .collect(),
    )
}

/// Inline `mod` named `name` declared directly in `parent`'s body, if any.
fn inline_member<'a>(
    inline_mods: &'a [InlineMod],
    parent: &InlineMod,
    name: &str,
) -> InlineLookup<'a> {
    pick_inline(
        inline_mods
            .iter()
            .filter(|module| {
                module.name == name
                    && module.scope_start == parent.open
                    && module.scope_end == parent.close
            })
            .collect(),
    )
}

/// Keep the innermost candidates; cfg alternatives must agree on one body.
fn pick_inline<'a>(candidates: Vec<&'a InlineMod>) -> InlineLookup<'a> {
    let Some(innermost) = candidates.iter().map(|module| module.scope_start).max() else {
        return InlineLookup::Absent;
    };
    let mut candidates = candidates
        .into_iter()
        .filter(|module| module.scope_start == innermost);
    let Some(first) = candidates.next() else {
        return InlineLookup::Absent;
    };
    if candidates.all(|module| module.open == first.open && module.close == first.close) {
        InlineLookup::Found(first)
    } else {
        InlineLookup::Ambiguous
    }
}

/// Directory of the module a file defines (`src/mcp/http.rs` -> `src/mcp`).
fn module_dir(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Whether a file is a module root (`mod.rs`, `lib.rs`, `main.rs`).
fn is_module_file(rel: &str) -> bool {
    matches!(
        rel.rsplit('/').next().unwrap_or(rel),
        "mod.rs" | "lib.rs" | "main.rs"
    )
}

fn parent_dir(dir: &str) -> String {
    dir.rsplit_once('/')
        .map_or(String::new(), |(parent, _)| parent.to_owned())
}

/// Directory of the crate root (`src` for a `src/main.rs` project).
fn crate_root_dir(files: &[FileData]) -> String {
    for file in files {
        if matches!(file.rel.as_str(), "src/main.rs" | "src/lib.rs") {
            return module_dir(&file.rel).to_owned();
        }
    }
    if files.iter().any(|file| file.rel.starts_with("src/")) {
        "src".to_owned()
    } else {
        String::new()
    }
}

/// One open brace while collecting constants: a real block (bindings are
/// lexically scoped to it) or a transparent item-macro body (never a scope).
enum ConstBlock {
    Scope { open: usize, members: Vec<usize> },
    Transparent,
}

/// Collect `const`/`static` initializers from one source file.
///
/// Macro invocation token trees (including `macro_rules! name { ... }`
/// templates) are skipped like the schema scanner does (item-defining macros
/// stay transparent), and `const` generic parameters (`impl<const N: usize>`)
/// are rejected by their preceding `<`/`,` token. Each binding records the
/// byte range of the block it lives in so resolution can respect lexical
/// scope.
///
/// Limitation: a brace block inside a transparent item macro is still modeled
/// as a scope, so a constant declared in a `cfg_if!` branch body is not
/// visible at module scope; the route then fails closed to an exclusion
/// instead of resolving.
fn collect_const_bindings(
    source: &str,
    file_idx: usize,
    by_name: &mut HashMap<String, Vec<ConstBinding>>,
) {
    let bytes = source.as_bytes();
    let mut prev: Option<u8> = None;
    let mut i = 0usize;
    let mut pending: Vec<(String, ConstBinding)> = Vec::new();
    let mut blocks: Vec<ConstBlock> = Vec::new();
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                blocks.push(ConstBlock::Scope {
                    open: i,
                    members: Vec::new(),
                });
                prev = Some(b'{');
                i += 1;
                continue;
            }
            b'}' => {
                if let Some(ConstBlock::Scope { open, members }) = blocks.pop() {
                    for member in members {
                        pending[member].1.scope_start = open;
                        pending[member].1.scope_end = i;
                    }
                }
                prev = Some(b'}');
                i += 1;
                continue;
            }
            _ => {}
        }
        if !is_ident_start(bytes[i]) {
            prev = Some(bytes[i]);
            i = advance_char(source, i);
            continue;
        }
        let end = scan_ident_end(source, i);
        let word = &source[i..end];
        let bang = skip_trivia_until(source, end, bytes.len());
        if bytes.get(bang) == Some(&b'!') {
            let mut open = skip_trivia_until(source, bang + 1, bytes.len());
            // `macro_rules! name { ... }` (and any `name! ident ...` spelling)
            // puts the macro name between `!` and the token tree. The tree is
            // a template, never live code, so skip it like `scan_route_calls`.
            if open < bytes.len() && is_ident_start(bytes[open]) {
                let name_end = scan_ident_end(source, open);
                open = skip_trivia_until(source, name_end, bytes.len());
            }
            if let Some(&delimiter) = bytes.get(open) {
                if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                    blocks.push(ConstBlock::Transparent);
                    prev = Some(b'{');
                    i = open + 1;
                    continue;
                }
                let close_byte = match delimiter {
                    b'{' => Some(b'}'),
                    b'(' => Some(b')'),
                    b'[' => Some(b']'),
                    _ => None,
                };
                if let Some(close_byte) = close_byte
                    && let Some(close) = find_matching_delim(source, open, delimiter, close_byte)
                {
                    prev = Some(close_byte);
                    i = close + 1;
                    continue;
                }
            }
        }
        if (word == "const" || word == "static")
            // `&'static str` is a lifetime, not a `static` declaration.
            && !(word == "static" && prev == Some(b'\''))
            && !matches!(prev, Some(b'<' | b','))
            && let Some((name, expr_start, expr_end)) = parse_const_binding(source, end)
        {
            let member = pending.len();
            pending.push((
                name,
                ConstBinding {
                    file_idx,
                    expr_start,
                    expr_end,
                    scope_start: 0,
                    scope_end: source.len(),
                },
            ));
            if let Some(ConstBlock::Scope { members, .. }) = blocks
                .iter_mut()
                .rev()
                .find(|block| matches!(block, ConstBlock::Scope { .. }))
            {
                members.push(member);
            }
        }
        prev = Some(bytes[end - 1]);
        i = end;
    }
    // Unbalanced source: keep the bindings inside the unclosed block scoped.
    for block in blocks {
        if let ConstBlock::Scope { open, members } = block {
            for member in members {
                pending[member].1.scope_start = open;
                pending[member].1.scope_end = source.len();
            }
        }
    }
    for (name, binding) in pending {
        by_name.entry(name).or_default().push(binding);
    }
}

/// Parse `NAME: Type = <expr>;` after a `const`/`static` keyword, returning the
/// name and the initializer range.
fn parse_const_binding(source: &str, keyword_end: usize) -> Option<(String, usize, usize)> {
    let bytes = source.as_bytes();
    let pos = skip_trivia_until(source, keyword_end, bytes.len());
    if bytes.get(pos) == Some(&b'{') {
        // Inline `const { ... }` block, not an item.
        return None;
    }
    let (name_end, name) = scan_logical_ident(source, pos);
    if name == "mut" {
        // `static mut` can be reassigned: its initializer is not the value.
        return None;
    }
    if name == "_"
        || matches!(
            name.as_str(),
            "fn" | "unsafe" | "extern" | "impl" | "trait" | "async" | "move" | "where"
        )
    {
        return None;
    }

    // Type annotation up to the initializer `=`; an item without one ends at
    // `;`/`}` (trait associated const) and is not a binding.
    let mut i = name_end;
    let mut depth = 0usize;
    let mut eq = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'{' | b'}' | b';' if depth == 0 => return None,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { 0 };
                let next = bytes.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    eq = Some(i);
                    break;
                }
            }
            _ => {}
        }
        i = advance_char(source, i);
    }
    let eq = eq?;

    // Initializer ends at the top-level `;` of the item.
    let expr_start = eq + 1;
    let mut j = expr_start;
    let mut depth = 0usize;
    while j < bytes.len() {
        if let Some(next) = skip_noncode_at(source, j) {
            j = next;
            continue;
        }
        match bytes[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b';' if depth == 0 => {
                let start = skip_trivia_until(source, expr_start, j);
                return (start < j).then_some((name, expr_start, j));
            }
            _ => {}
        }
        j = advance_char(source, j);
    }
    None
}

/// Collect `use` imports from one source file, with their block scope.
///
/// Named imports (`use a::b::NAME;`, `use a::b::{NAME, OTHER as X};`) are
/// recorded; glob imports are not modeled. Macro token trees are skipped like
/// [`collect_const_bindings`] does, so a template's `use` is never live code.
fn collect_use_bindings(
    source: &str,
    file_idx: usize,
    by_name: &mut HashMap<String, Vec<UseBinding>>,
) {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut pending: Vec<(String, UseBinding)> = Vec::new();
    let mut blocks: Vec<ConstBlock> = Vec::new();
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                blocks.push(ConstBlock::Scope {
                    open: i,
                    members: Vec::new(),
                });
                i += 1;
                continue;
            }
            b'}' => {
                if let Some(ConstBlock::Scope { open, members }) = blocks.pop() {
                    for member in members {
                        pending[member].1.scope_start = open;
                        pending[member].1.scope_end = i;
                    }
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        if !is_ident_start(bytes[i]) {
            i = advance_char(source, i);
            continue;
        }
        let end = scan_ident_end(source, i);
        let word = &source[i..end];
        let bang = skip_trivia_until(source, end, bytes.len());
        if bytes.get(bang) == Some(&b'!') {
            let mut open = skip_trivia_until(source, bang + 1, bytes.len());
            if open < bytes.len() && is_ident_start(bytes[open]) {
                let name_end = scan_ident_end(source, open);
                open = skip_trivia_until(source, name_end, bytes.len());
            }
            if let Some(&delimiter) = bytes.get(open) {
                if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                    blocks.push(ConstBlock::Transparent);
                    i = open + 1;
                    continue;
                }
                let close_byte = match delimiter {
                    b'{' => Some(b'}'),
                    b'(' => Some(b')'),
                    b'[' => Some(b']'),
                    _ => None,
                };
                if let Some(close_byte) = close_byte
                    && let Some(close) = find_matching_delim(source, open, delimiter, close_byte)
                {
                    i = close + 1;
                    continue;
                }
            }
        }
        if word == "use"
            && let Some((bindings, after)) = parse_use_item(source, end)
        {
            for (name, segments) in bindings {
                let member = pending.len();
                pending.push((
                    name,
                    UseBinding {
                        file_idx,
                        use_offset: i,
                        scope_start: 0,
                        scope_end: source.len(),
                        segments,
                    },
                ));
                if let Some(ConstBlock::Scope { members, .. }) = blocks
                    .iter_mut()
                    .rev()
                    .find(|block| matches!(block, ConstBlock::Scope { .. }))
                {
                    members.push(member);
                }
            }
            i = after;
            continue;
        }
        i = end;
    }
    // Unbalanced source: keep the bindings inside the unclosed block scoped.
    for block in blocks {
        if let ConstBlock::Scope { open, members } = block {
            for member in members {
                pending[member].1.scope_start = open;
                pending[member].1.scope_end = source.len();
            }
        }
    }
    for (name, binding) in pending {
        by_name.entry(name).or_default().push(binding);
    }
}

/// Collect inline `mod NAME { ... }` bodies from one source file.
///
/// Out-of-line `mod NAME;` declarations are not recorded (their modules are
/// other files). Each module records the block it is declared in, because an
/// item is in scope for its whole block (so a fn-local `mod a` shadows a
/// file `mod a;` at every offset of the fn, including before the `mod`).
/// Macro token trees are skipped like [`collect_const_bindings`] does, except
/// transparent item macros (`cfg_if!`), whose bodies are live code.
fn collect_inline_mods(source: &str) -> Vec<InlineMod> {
    let bytes = source.as_bytes();
    let mut mods = Vec::new();
    // Open braces of the enclosing blocks; `None` is a transparent item-macro
    // body, which is not a scope.
    let mut blocks: Vec<Option<usize>> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                blocks.push(Some(i));
                i += 1;
                continue;
            }
            b'}' => {
                blocks.pop();
                i += 1;
                continue;
            }
            _ => {}
        }
        if !is_ident_start(bytes[i]) {
            i = advance_char(source, i);
            continue;
        }
        let end = scan_ident_end(source, i);
        let word = &source[i..end];
        let bang = skip_trivia_until(source, end, bytes.len());
        if bytes.get(bang) == Some(&b'!') {
            let mut open = skip_trivia_until(source, bang + 1, bytes.len());
            if open < bytes.len() && is_ident_start(bytes[open]) {
                let name_end = scan_ident_end(source, open);
                open = skip_trivia_until(source, name_end, bytes.len());
            }
            if let Some(&delimiter) = bytes.get(open) {
                if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                    blocks.push(None);
                    i = open + 1;
                    continue;
                }
                let close_byte = match delimiter {
                    b'{' => Some(b'}'),
                    b'(' => Some(b')'),
                    b'[' => Some(b']'),
                    _ => None,
                };
                if let Some(close_byte) = close_byte
                    && let Some(close) = find_matching_delim(source, open, delimiter, close_byte)
                {
                    i = close + 1;
                    continue;
                }
            }
        }
        if word == "mod" {
            let name_start = skip_trivia_until(source, end, bytes.len());
            if name_start < bytes.len() && is_ident_start(bytes[name_start]) {
                let (name_end, name) = scan_logical_ident(source, name_start);
                let open = skip_trivia_until(source, name_end, bytes.len());
                if bytes.get(open) == Some(&b'{')
                    && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                {
                    let scope_start = blocks.iter().rev().flatten().next().copied().unwrap_or(0);
                    let scope_end = if scope_start == 0 {
                        source.len()
                    } else {
                        find_matching_delim(source, scope_start, b'{', b'}').unwrap_or(source.len())
                    };
                    mods.push(InlineMod {
                        name,
                        open,
                        close,
                        scope_start,
                        scope_end,
                    });
                    // Keep scanning inside for nested inline modules; the body
                    // is a block of its own.
                    blocks.push(Some(open));
                    i = open + 1;
                    continue;
                }
                i = name_end;
                continue;
            }
        }
        i = end;
    }
    mods
}

/// One name imported by a `use` tree: the local name and the imported path.
type UseImport = (String, Vec<String>);

/// Parse a `use` item after its keyword: the names it binds and the offset
/// after the terminating `;`.
fn parse_use_item(source: &str, keyword_end: usize) -> Option<(Vec<UseImport>, usize)> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = keyword_end;
    let mut end = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => {
                end = Some(i);
                break;
            }
            _ => {}
        }
        i = advance_char(source, i);
    }
    let end = end?;
    let mut bindings = Vec::new();
    parse_use_tree(source, keyword_end, end, &mut Vec::new(), &mut bindings);
    Some((bindings, end + 1))
}

/// Flatten one `use` tree in `[start, end)` into `(local name, segments)`.
///
/// Handles nested groups (`a::{b, c::{d, e as f}}`), aliases, `self` inside a
/// group and leading `::`. Glob imports are dropped (not modeled).
fn parse_use_tree(
    source: &str,
    start: usize,
    end: usize,
    prefix: &mut Vec<String>,
    out: &mut Vec<UseImport>,
) {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_until(source, start, end);
    if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
        pos = skip_trivia_until(source, pos + 2, end);
    }
    loop {
        if pos >= end {
            return;
        }
        if bytes[pos] == b'{' {
            let Some(close) = find_matching_delim(source, pos, b'{', b'}') else {
                return;
            };
            // Each item of a group resolves from the prefix that led to the
            // group: a sibling's own path segments must not leak into it.
            let group_len = prefix.len();
            for (item_start, item_end) in split_top_level_ranges(source, pos + 1, close, b',') {
                let item_start = skip_trivia_until(source, item_start, item_end);
                let item_end = trim_trivia_end(source, item_start, item_end);
                if item_start < item_end {
                    prefix.truncate(group_len);
                    parse_use_tree(source, item_start, item_end, prefix, out);
                }
            }
            prefix.truncate(group_len);
            return;
        }
        if bytes[pos] == b'*' {
            // Glob import: not modeled.
            return;
        }
        let (segment_end, raw_segment) = scan_logical_ident(source, pos);
        if raw_segment.is_empty() {
            return;
        }
        // `use a::{self, ...}` imports `a` itself.
        let self_in_group = raw_segment == "self" && !prefix.is_empty();
        let segment = if self_in_group {
            prefix.last().cloned().unwrap_or_default()
        } else {
            raw_segment
        };
        pos = skip_trivia_until(source, segment_end, end);
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            prefix.push(segment);
            pos = skip_trivia_until(source, pos + 2, end);
            continue;
        }
        // Optional `as alias`.
        let mut local = segment.clone();
        if pos < end && is_ident_start(bytes[pos]) {
            let (as_end, word) = scan_logical_ident(source, pos);
            if word == "as" {
                let alias_pos = skip_trivia_until(source, as_end, end);
                let (_, alias) = scan_logical_ident(source, alias_pos);
                if alias.is_empty() {
                    return;
                }
                local = alias;
            }
        }
        let mut segments = prefix.clone();
        if !self_in_group {
            segments.push(segment);
        }
        out.push((local, segments));
        return;
    }
}

/// Fold one Rust string expression: literals, constant identifiers, enclosing
/// parentheses, and `concat!(...)`.
///
/// `allow_consts` is false inside `concat!(...)`: Rust's `concat!` only
/// accepts literals, so a constant operand there is not folded.
#[allow(clippy::too_many_arguments)] // source span plus folding context and cycle guard
fn eval_const_expr(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    start: usize,
    end: usize,
    depth: usize,
    allow_consts: bool,
    visiting: &mut HashSet<(usize, usize)>,
) -> Option<String> {
    if depth > MAX_CONST_DEPTH {
        return None;
    }
    let source = &files[file_idx].source;
    let mut start = skip_trivia_until(source, start, end);
    let mut end = trim_trivia_end(source, start, end);
    if start >= end {
        return None;
    }
    // Strip balanced enclosing parentheses.
    while source.as_bytes()[start] == b'(' {
        let close = find_matching_delim(source, start, b'(', b')')?;
        if skip_trivia_until(source, close + 1, end) != end {
            break;
        }
        start = skip_trivia_until(source, start + 1, close);
        end = trim_trivia_end(source, start, close);
        if start >= end {
            return None;
        }
    }
    if let Some((value, after)) = parse_string_literal_at(source, start, end)
        && skip_trivia_until(source, after, end) == end
    {
        return Some(value);
    }
    let (segments, after) = parse_const_path(source, start, end)?;
    let after = skip_trivia_until(source, after, end);
    if after == end {
        if !allow_consts {
            return None;
        }
        return consts.resolve_path(files, file_idx, start, &segments, depth, visiting);
    }
    // `concat!(...)` of foldable arguments.
    if segments.len() == 1 && segments[0] == "concat" && source.as_bytes().get(after) == Some(&b'!')
    {
        let open = skip_trivia_until(source, after + 1, end);
        if source.as_bytes().get(open) == Some(&b'(') {
            let close = find_matching_delim(source, open, b'(', b')')?;
            if skip_trivia_until(source, close + 1, end) != end {
                return None;
            }
            let mut value = String::new();
            for (part_start, part_end) in split_top_level_ranges(source, open + 1, close, b',') {
                if skip_trivia_until(source, part_start, part_end) >= part_end {
                    continue;
                }
                value.push_str(&eval_const_expr(
                    files,
                    consts,
                    file_idx,
                    part_start,
                    part_end,
                    depth + 1,
                    false,
                    visiting,
                )?);
            }
            return Some(value);
        }
    }
    None
}

/// Parse a Rust path (`MCP_PATH`, `super::auth::MCP_PATH`, `crate::x::Y`)
/// and return its segments plus the offset after the path.
fn parse_const_path(source: &str, start: usize, end: usize) -> Option<(Vec<String>, usize)> {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_until(source, start, end);
    if bytes.get(pos) == Some(&b':') && bytes.get(pos + 1) == Some(&b':') {
        pos += 2;
    }
    let mut segments = Vec::new();
    loop {
        pos = skip_trivia_until(source, pos, end);
        if pos >= end || !is_ident_start(bytes[pos]) {
            return None;
        }
        let (ident_end, ident) = scan_logical_ident(source, pos);
        segments.push(ident);
        pos = skip_trivia_until(source, ident_end.min(end), end);
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            pos += 2;
            continue;
        }
        return Some((segments, pos));
    }
}

fn trim_trivia_end(source: &str, start: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    let mut end = end;
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end
}

/// Split `[start, end)` on a top-level separator byte, skipping strings and
/// comments.
fn split_top_level_ranges(
    source: &str,
    start: usize,
    end: usize,
    separator: u8,
) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut item = start;
    let mut i = start;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            byte if byte == separator && depth == 0 => {
                ranges.push((item, i));
                item = i + 1;
            }
            _ => {}
        }
        i = advance_char(source, i);
    }
    ranges.push((item, end));
    ranges
}

/// First comma at top level in `[start, end)`, delimiting the path argument of
/// `.route(path, method_router)` / `.route_service(path, service)`.
fn find_top_level_comma(source: &str, start: usize, end: usize) -> Option<usize> {
    split_top_level_ranges(source, start, end, b',')
        .first()
        .and_then(|&(_, item_end)| (item_end < end).then_some(item_end))
}

/// Resolve a path expression to a static string (literal or folded constant).
fn resolve_path_expr(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    start: usize,
    end: usize,
) -> Option<String> {
    let mut visiting = HashSet::new();
    eval_const_expr(files, consts, file_idx, start, end, 0, true, &mut visiting)
}

fn scan_route_calls(files: &[FileData], consts: &ConstIndex, file_idx: usize) -> RouteScan {
    let file = &files[file_idx];
    let source = file.source.as_str();
    let lines = &file.lines;
    let rel = file.rel.as_str();
    let method_router_vars = scan_method_router_vars(source);
    let bytes = source.as_bytes();
    let mut scan = RouteScan::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i);
            if &source[i..ident_end] == "macro_rules" {
                // A `macro_rules!` token tree is a template, not routes.
                let bang = skip_trivia_until(source, ident_end, bytes.len());
                if bytes.get(bang) == Some(&b'!') {
                    let name_end =
                        scan_ident_end(source, skip_trivia_until(source, bang + 1, bytes.len()));
                    let open = skip_trivia_until(source, name_end, bytes.len());
                    if bytes.get(open) == Some(&b'{')
                        && let Some(close) = find_matching_delim(source, open, b'{', b'}')
                    {
                        i = close + 1;
                        continue;
                    }
                }
            }
            i = ident_end;
            continue;
        }
        if bytes[i] == b'.' {
            let ident_start = i + 1;
            let ident_end = scan_ident_end(source, ident_start);
            let ident = &source[ident_start..ident_end];
            if matches!(
                ident,
                "route" | "route_service" | "fallback" | "fallback_service" | "merge"
            ) {
                let after = skip_trivia_until(source, ident_end, bytes.len());
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                {
                    match ident {
                        "route" => {
                            let parsed = parse_route_call(
                                files,
                                consts,
                                file_idx,
                                i,
                                after,
                                close,
                                &method_router_vars,
                            );
                            scan.routes.extend(parsed.routes);
                            scan.exclusions.extend(parsed.exclusions);
                            i = close + 1;
                            continue;
                        }
                        "route_service" => {
                            let start = skip_trivia_until(source, after + 1, close);
                            let end = find_top_level_comma(source, start, close).unwrap_or(close);
                            match classify_path_expr(files, consts, file_idx, start, end) {
                                StaticPath::Valid(path) => scan.exclusions.push(
                                    AdapterExclusion::new(Method::Get, path, REASON_ROUTE_SERVICE),
                                ),
                                StaticPath::Invalid => scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    INVALID_PATH,
                                    REASON_INVALID_URL,
                                )),
                                StaticPath::Dynamic => scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    DYNAMIC_PATH,
                                    REASON_DYNAMIC_URL,
                                )),
                            }
                            i = close + 1;
                            continue;
                        }
                        "fallback" | "fallback_service" => {
                            if let Some(call) =
                                parse_fallback_call(source, lines, rel, i, after, close)
                            {
                                scan.routes.push(call);
                            } else {
                                scan.exclusions.push(AdapterExclusion::new(
                                    Method::Get,
                                    FALLBACK_PATH,
                                    REASON_OPERATION_SPAN_CAP,
                                ));
                            }
                            i = close + 1;
                            continue;
                        }
                        "merge" => {
                            // Keep scanning inside the merged router expression so
                            // inline `Router::new().route(...)` arguments are seen;
                            // routes in separately defined merged routers are found
                            // by their own file scans and deduped by route_key.
                            i = after + 1;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            i = if ident_end > ident_start {
                ident_end
            } else {
                i + 1
            };
            continue;
        }
        i = advance_char(source, i);
    }
    scan
}

/// How a route path expression resolved statically.
enum StaticPath {
    /// Folded to a valid route path.
    Valid(String),
    /// Folded to a string that is not a valid route path.
    Invalid,
    /// Could not be folded (runtime value).
    Dynamic,
}

/// Classify a path argument: valid literal/constant, statically invalid, or
/// not statically known.
fn classify_path_expr(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    start: usize,
    end: usize,
) -> StaticPath {
    match resolve_path_expr(files, consts, file_idx, start, end) {
        Some(path) if is_valid_route_path(&path) => StaticPath::Valid(path),
        Some(_) => StaticPath::Invalid,
        None => StaticPath::Dynamic,
    }
}

fn parse_route_call(
    files: &[FileData],
    consts: &ConstIndex,
    file_idx: usize,
    dot_start: usize,
    open: usize,
    close: usize,
    method_router_vars: &HashMap<String, Vec<Method>>,
) -> RouteScan {
    let file = &files[file_idx];
    let source = file.source.as_str();
    let lines = &file.lines;
    let rel = file.rel.as_str();
    let mut result = RouteScan::new();
    let args_end = close;
    let path_pos = skip_trivia_until(source, open + 1, args_end);
    let Some(comma) = find_top_level_comma(source, path_pos, args_end) else {
        return result;
    };
    let path_end = comma;
    let methods_start = comma + 1;
    let method_calls = parse_method_calls(source, methods_start, args_end);

    let path = match classify_path_expr(files, consts, file_idx, path_pos, path_end) {
        StaticPath::Valid(path) => path,
        resolved => {
            // A path expression that cannot be folded (or is not a route
            // path) is reported instead of being silently dropped.
            let (path, reason) = match resolved {
                StaticPath::Invalid => (INVALID_PATH, REASON_INVALID_URL),
                _ => (DYNAMIC_PATH, REASON_DYNAMIC_URL),
            };
            if method_calls.is_empty() {
                result
                    .exclusions
                    .push(AdapterExclusion::new(Method::Get, path, reason));
            } else {
                for call in method_calls {
                    result
                        .exclusions
                        .push(AdapterExclusion::new(call.method, path, reason));
                }
            }
            return result;
        }
    };

    if method_calls.is_empty() {
        let expr_start = skip_trivia_until(source, methods_start, args_end);
        if expr_start >= args_end {
            return result;
        }
        if let Some(methods) = parse_simple_ident(source, expr_start, args_end)
            .and_then(|name| method_router_vars.get(&name).cloned())
        {
            for method in methods {
                result.exclusions.push(AdapterExclusion::new(
                    method,
                    path.clone(),
                    REASON_METHOD_ROUTER_VARIABLE,
                ));
            }
        } else {
            result.exclusions.push(AdapterExclusion::new(
                Method::Get,
                path,
                REASON_UNRESOLVED_METHOD_ROUTER,
            ));
        }
        return result;
    }
    // A path form OpenAPI cannot express faithfully (axum catch-all `*rest`
    // or `{*rest}`) is reported as an exclusion instead of being emitted as a
    // literal path segment.
    let template = normalize_path_template(&path);
    if !template.is_expressible() {
        for call in method_calls {
            result.exclusions.push(AdapterExclusion::new(
                call.method,
                path.clone(),
                REASON_UNSUPPORTED_PATH_TEMPLATE,
            ));
        }
        return result;
    }
    // A spelling the anchor gate's fail-closed comment stripper cuts at `#`
    // (a hashed raw string `r#"..."#` or a raw identifier `r#type`),
    // anywhere in the path expression including inside `concat!` or
    // parentheses, can never anchor.
    let unanchorable_path = path_expr_unanchorable(source, path_pos, path_end);
    for call in method_calls {
        if unanchorable_path {
            result.exclusions.push(AdapterExclusion::new(
                call.method,
                path.clone(),
                REASON_OPERATION_ANCHOR_UNAVAILABLE,
            ));
            continue;
        }
        let operation_citation =
            match select_operation_citation(lines, rel, dot_start, close, path_pos, &call, &path) {
                OperationCitation::Selected(citation) => citation,
                OperationCitation::AnchorUnavailable => {
                    result.exclusions.push(AdapterExclusion::new(
                        call.method,
                        path.clone(),
                        REASON_OPERATION_ANCHOR_UNAVAILABLE,
                    ));
                    continue;
                }
                OperationCitation::SpanCap => {
                    result.exclusions.push(AdapterExclusion::new(
                        call.method,
                        path.clone(),
                        REASON_OPERATION_SPAN_CAP,
                    ));
                    continue;
                }
            };
        result.routes.push(RouteCall {
            method: call.method,
            path: path.clone(),
            is_fallback: false,
            operation_citation,
            handler: call.handler,
        });
    }
    result
}

/// Outcome of picking the operation citation for one method call.
enum OperationCitation {
    /// The citation spans the declaration (and passes the anchor gate).
    Selected(Citation),
    /// The only citation the span cap allows cannot pass the anchor gate, so
    /// the route must be reported as an exclusion instead of being emitted
    /// doomed.
    AnchorUnavailable,
    /// No candidate span was short enough.
    SpanCap,
}

fn select_operation_citation(
    lines: &LineMap,
    rel: &str,
    dot_start: usize,
    close: usize,
    path_pos: usize,
    call: &MethodCall,
    path: &str,
) -> OperationCitation {
    let dot_line = lines.line_index(dot_start);
    let close_line = lines.line_index(close);
    if close_line.saturating_sub(dot_line) <= MAX_SPAN_LINE_DIFF as usize {
        let citation = lines.citation(rel, dot_line, close_line);
        if citation_anchors(&citation, call.method, path) {
            return OperationCitation::Selected(citation);
        }
        return OperationCitation::AnchorUnavailable;
    }
    let path_line = lines.line_index(path_pos);
    let method_start_line = lines.line_index(call.start);
    let method_end_line = lines.line_index(call.end.saturating_sub(1));
    let candidates = [
        (dot_line, method_end_line),
        (path_line, method_end_line),
        (path_line, close_line),
        (method_start_line, method_end_line),
        (method_start_line, close_line),
    ];
    for (start, end) in candidates {
        if end >= start && end - start <= MAX_SPAN_LINE_DIFF as usize {
            let citation = lines.citation(rel, start, end);
            if citation_anchors(&citation, call.method, path) {
                return OperationCitation::Selected(citation);
            }
        }
    }
    OperationCitation::SpanCap
}

/// Whether `text` starts with a raw-string prefix carrying `#` delimiters
/// (`r#"`, `br##"`, ...). Such paths are cut by the fail-closed comment
/// stripper and can never pass the operation anchor gate.
fn hashed_raw_string_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    if matches!(bytes.get(i), Some(b'b' | b'c')) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return false;
    }
    i += 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    hashes > 0 && bytes.get(i) == Some(&b'"')
}

/// Whether `[start, end)` contains a hashed raw string (`r#"..."#`) or a raw
/// identifier (`r#type`) anywhere, not only as the first token: the anchor
/// gate's comment stripper cuts at `#`, so such a path can never anchor even
/// when nested in `concat!` or parentheses.
fn path_expr_unanchorable(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end {
        if hashed_raw_string_prefix(&source[i..]) {
            return true;
        }
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if bytes[i] == b'r'
            && bytes.get(i + 1) == Some(&b'#')
            && bytes.get(i + 2).is_some_and(|byte| is_ident_start(*byte))
        {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}

fn citation_anchors(citation: &Citation, method: Method, path: &str) -> bool {
    let stripped = strip_comments(&citation.snippet, true);
    operation_anchor_matches(&stripped, method.as_str(), path)
}

fn parse_fallback_call(
    source: &str,
    lines: &LineMap,
    rel: &str,
    dot_start: usize,
    open: usize,
    close: usize,
) -> Option<RouteCall> {
    let operation_citation =
        lines.citation(rel, lines.line_index(dot_start), lines.line_index(close));
    if !citation_anchors(&operation_citation, Method::Get, FALLBACK_PATH) {
        return None;
    }
    Some(RouteCall {
        method: Method::Get,
        path: FALLBACK_PATH.to_owned(),
        is_fallback: true,
        operation_citation,
        handler: parse_handler(source, open + 1, close),
    })
}

fn parse_simple_ident(source: &str, start: usize, end: usize) -> Option<String> {
    let start = skip_trivia_until(source, start, end);
    if start >= end || !is_ident_start(source.as_bytes()[start]) {
        return None;
    }
    let ident_end = scan_ident_end(source, start).min(end);
    let rest = skip_trivia_until(source, ident_end, end);
    (rest == end).then(|| source[start..ident_end].to_owned())
}

fn scan_method_router_vars(source: &str) -> HashMap<String, Vec<Method>> {
    let bytes = source.as_bytes();
    let mut vars = HashMap::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "let"
                && let Some((name, expr_start, expr_end)) = parse_let_binding(source, end)
            {
                let calls = parse_method_calls(source, expr_start, expr_end);
                if !calls.is_empty() {
                    let mut methods = Vec::new();
                    for call in calls {
                        if !methods.contains(&call.method) {
                            methods.push(call.method);
                        }
                    }
                    vars.insert(name, methods);
                }
                i = expr_end.saturating_add(1).max(end);
                continue;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    vars
}

fn parse_let_binding(source: &str, let_end: usize) -> Option<(String, usize, usize)> {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_until(source, let_end, bytes.len());
    if pos >= bytes.len() || !is_ident_start(bytes[pos]) {
        return None;
    }
    let mut name_end = scan_ident_end(source, pos);
    if &source[pos..name_end] == "mut" {
        pos = skip_trivia_until(source, name_end, bytes.len());
        if pos >= bytes.len() || !is_ident_start(bytes[pos]) {
            return None;
        }
        name_end = scan_ident_end(source, pos);
    }
    let name = source[pos..name_end].to_owned();

    let mut k = name_end;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut eq_pos = None;
    while k < bytes.len() {
        if let Some(next) = skip_noncode_at(source, k) {
            k = next;
            continue;
        }
        if k >= bytes.len() {
            break;
        }
        match bytes[k] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b';' if paren == 0 && bracket == 0 && brace == 0 => break,
            b'=' if paren == 0 && bracket == 0 && brace == 0 => {
                let prev = if k > 0 { bytes[k - 1] } else { 0 };
                let next = bytes.get(k + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    eq_pos = Some(k);
                    break;
                }
            }
            _ => {}
        }
        k = advance_char(source, k);
    }
    let eq_pos = eq_pos?;
    let expr_start = eq_pos + 1;
    let mut m = expr_start;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut expr_end = bytes.len();
    while m < bytes.len() {
        if let Some(next) = skip_noncode_at(source, m) {
            m = next;
            continue;
        }
        if m >= bytes.len() {
            break;
        }
        match bytes[m] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => {
                if brace == 0 {
                    expr_end = m;
                    break;
                }
                brace -= 1;
            }
            b';' if paren == 0 && bracket == 0 && brace == 0 => {
                expr_end = m;
                break;
            }
            _ => {}
        }
        m = advance_char(source, m);
    }
    Some((name, expr_start, expr_end))
}

fn parse_method_calls(source: &str, start: usize, end: usize) -> Vec<MethodCall> {
    let bytes = source.as_bytes();
    let mut calls = Vec::new();
    let mut i = start;
    let mut depth = 0usize;
    while i < end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(end);
            continue;
        }
        if i >= end {
            break;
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
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i).min(end);
            let ident = &source[i..ident_end];
            if depth == 0
                && let Some(method) = routing_method(ident)
            {
                let after = skip_trivia_until(source, ident_end, end);
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                    && close < end
                {
                    calls.push(MethodCall {
                        method,
                        handler: parse_handler(source, after + 1, close),
                        start: i,
                        end: close + 1,
                    });
                    i = close + 1;
                    continue;
                }
            }
            i = ident_end;
            continue;
        }
        i = advance_char(source, i);
    }
    calls
}

fn routing_method(name: &str) -> Option<Method> {
    match name {
        "get" => Some(Method::Get),
        "post" => Some(Method::Post),
        "put" => Some(Method::Put),
        "patch" => Some(Method::Patch),
        "delete" => Some(Method::Delete),
        "head" => Some(Method::Head),
        "options" => Some(Method::Options),
        _ => None,
    }
}

fn parse_handler(source: &str, start: usize, end: usize) -> HandlerRef {
    let bytes = source.as_bytes();
    let start = skip_trivia_until(source, start, end);
    if start >= end {
        return HandlerRef::Unknown;
    }
    if bytes[start] == b'|'
        || starts_with_keyword(source, start, end, "move")
        || starts_with_keyword(source, start, end, "async")
    {
        return HandlerRef::Inline(source[start..end].to_owned());
    }
    if !is_ident_start(bytes[start]) {
        return HandlerRef::Unknown;
    }
    let first_end = scan_ident_end(source, start).min(end);
    let mut last = source[start..first_end].to_owned();
    let mut pos = skip_trivia_until(source, first_end, end);
    loop {
        if pos + 1 < end && bytes[pos] == b':' && bytes[pos + 1] == b':' {
            let after = skip_trivia_until(source, pos + 2, end);
            if after < end && bytes[after] == b'<' {
                return HandlerRef::Function(last);
            }
            if after >= end || !is_ident_start(bytes[after]) {
                return HandlerRef::Unknown;
            }
            let ident_end = scan_ident_end(source, after).min(end);
            last = source[after..ident_end].to_owned();
            pos = skip_trivia_until(source, ident_end, end);
            continue;
        }
        break;
    }
    if skip_trivia_until(source, pos, end) == end && !last.is_empty() {
        return HandlerRef::Function(last);
    }
    HandlerRef::Unknown
}

fn resolve_handler(
    files: &[FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    call: &RouteCall,
) -> (Transport, Citation, Vec<String>, bool) {
    if call.is_fallback {
        let citation = match &call.handler {
            HandlerRef::Function(name) => lookup_fn(files, fn_index, current_file, name)
                .map_or_else(
                    || call.operation_citation.clone(),
                    |(_, def)| def.citation.clone(),
                ),
            HandlerRef::Inline(_) | HandlerRef::Unknown => call.operation_citation.clone(),
        };
        let (seeds, unknown) = analyze_handler_seeds(files, fn_index, current_file, &call.handler);
        return (Transport::StaticFallback, citation, seeds, unknown);
    }
    match &call.handler {
        HandlerRef::Function(name) => {
            if let Some((file_idx, def)) = lookup_fn(files, fn_index, current_file, name) {
                let file = &files[file_idx];
                let code = &file.source[def.def_start..def.def_end];
                let (seeds, unknown) =
                    analyze_handler_seeds(files, fn_index, current_file, &call.handler);
                (
                    classify_transport(code),
                    def.citation.clone(),
                    seeds,
                    unknown,
                )
            } else {
                (
                    Transport::Http,
                    call.operation_citation.clone(),
                    Vec::new(),
                    true,
                )
            }
        }
        HandlerRef::Inline(code) => (
            classify_transport(code),
            call.operation_citation.clone(),
            Vec::new(),
            true,
        ),
        HandlerRef::Unknown => (
            Transport::Http,
            call.operation_citation.clone(),
            Vec::new(),
            true,
        ),
    }
}

// ---------------------------------------------------------------------------
// Handler schema seeds (issue #90)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SeedAnalysis {
    seeds: BTreeSet<String>,
    unknown: bool,
}

struct SeedContext<'a> {
    files: &'a [FileData],
    fn_index: &'a HashMap<String, Vec<FnKey>>,
    root_file: usize,
    /// Function definitions fully analyzed in this route's seed analysis.
    analyzed: RefCell<HashSet<(usize, usize)>>,
}

fn analyze_handler_seeds(
    files: &[FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    handler: &HandlerRef,
) -> (Vec<String>, bool) {
    let HandlerRef::Function(name) = handler else {
        return (Vec::new(), true);
    };
    let Some((file_idx, def)) = lookup_fn(files, fn_index, current_file, name) else {
        return (Vec::new(), true);
    };
    let mut analysis = SeedAnalysis::default();
    let mut visited = HashSet::new();
    let ctx = SeedContext {
        files,
        fn_index,
        root_file: file_idx,
        analyzed: RefCell::new(HashSet::new()),
    };
    analyze_fn_seeds(&ctx, file_idx, def, 0, &mut visited, &mut analysis);
    (analysis.seeds.into_iter().collect(), analysis.unknown)
}

fn resolve_fn_key<'a>(
    files: &'a [FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    name: &str,
) -> Option<(usize, &'a FnDef)> {
    lookup_fn(files, fn_index, current_file, name)
}

fn analyze_fn_seeds(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    def: &FnDef,
    depth: usize,
    visited: &mut HashSet<(usize, usize)>,
    out: &mut SeedAnalysis,
) {
    if depth > 4 || !visited.insert((file_idx, def.def_start)) {
        return;
    }
    let files = ctx.files;
    let fn_index = ctx.fn_index;
    let root_file = ctx.root_file;
    let source = &files[file_idx].source;
    let signature = strip_comments(&source[def.def_start..def.sig_end], true);
    let seeds_before = out.seeds.len();
    let inspection =
        parse_signature_seeds(&signature, depth == 0, &mut out.seeds, &mut out.unknown);
    let body = &source[def.sig_end + 1..def.def_end.saturating_sub(1)];

    // One level of source aware callee analysis: direct helper functions
    // contribute their signature seeds and root-level local type annotations,
    // but do not recurse arbitrarily through the call graph. This runs before
    // body/local resolution so helper seeds and unknown flags are available to
    // the caller's body inspection.
    if depth == 0 {
        for callee in scan_body_callee_names(body) {
            if let Some((callee_file, callee_def)) =
                resolve_fn_key(files, fn_index, file_idx, &callee)
            {
                analyze_fn_seeds(ctx, callee_file, callee_def, depth + 1, visited, out);
            }
        }
    }

    // Body inspection is needed for `impl Trait` / `Response` returns, and for
    // same-file direct callees whose signature did not yield schema seeds
    // themselves (for example a JSON-RPC helper whose body parses a named
    // request type).
    let scan_body = inspection.is_some()
        || (depth > 0 && file_idx == root_file && out.seeds.len() == seeds_before);
    let locals = if scan_body {
        scan_body_root_locals(ctx, file_idx, body, &mut out.seeds)
    } else {
        BodyLocals::default()
    };

    if let Some(inspection) = inspection
        && body_response_is_opaque(ctx, file_idx, body, inspection, &locals, &mut out.seeds)
    {
        out.unknown = true;
    }
    ctx.analyzed.borrow_mut().insert((file_idx, def.def_start));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyInspection {
    Impl,
    Response,
}

#[derive(Default, Clone)]
struct BodyLocals {
    annotated: HashSet<String>,
    resolved: HashSet<String>,
}

/// Parse a Rust function signature (comments stripped) for handler schema
/// seeds. Returns which body inspection policy the return type requires.
fn parse_signature_seeds(
    signature: &str,
    include_params: bool,
    seeds: &mut BTreeSet<String>,
    unknown: &mut bool,
) -> Option<BodyInspection> {
    let bytes = signature.as_bytes();
    let Some(fn_pos) = find_keyword(signature, "fn") else {
        *unknown = true;
        return None;
    };
    let mut i = skip_ws_bytes(bytes, fn_pos + 2);
    let name_start = i;
    i = scan_ident_end(signature, i);
    if i == name_start {
        *unknown = true;
        return None;
    }
    i = skip_ws_bytes(bytes, i);
    if bytes.get(i) == Some(&b'<') {
        let Some(end) = find_matching_angle(signature, i) else {
            *unknown = true;
            return None;
        };
        i = end + 1;
    }
    i = skip_ws_bytes(bytes, i);
    if bytes.get(i) != Some(&b'(') {
        *unknown = true;
        return None;
    }
    let Some(close) = find_matching_delim(signature, i, b'(', b')') else {
        *unknown = true;
        return None;
    };
    let params_text = &signature[i + 1..close];
    if include_params {
        for part in split_top_level(params_text, ',') {
            let part = part.trim();
            if part.is_empty()
                || part == "self"
                || part == "&self"
                || part == "mut self"
                || part == "&mut self"
            {
                continue;
            }
            if let Some(colon) = find_top_level_single_colon(part) {
                let type_text = part[colon + 1..].trim();
                collect_type_seeds(type_text, seeds);
            }
        }
    }
    let after = signature[close + 1..].trim_start();
    let ret = after.strip_prefix("->")?;
    let ret = strip_where_clause(ret.trim());
    if ret.trim().is_empty() {
        return None;
    }
    let trimmed = ret.trim();
    if trimmed.starts_with("impl ") || trimmed.starts_with("impl\t") {
        // Ignore the trait name (`IntoResponse` is not a schema); the body
        // inspection decides whether the concrete response exposes a named
        // schema type or is unresolved.
        return Some(BodyInspection::Impl);
    }
    if return_is_response_type(trimmed) {
        return Some(BodyInspection::Response);
    }
    collect_type_seeds(trimmed, seeds);
    None
}

/// Whether a return type is a concrete `Response` (including through
/// `Result`/`Option`/wrapper generics such as `Result<Response, ApiError>`).
fn return_is_response_type(text: &str) -> bool {
    let text = strip_reference(text.trim()).trim();
    if let Some((base, args)) = split_generic(text) {
        let base_name = base.rsplit("::").next().unwrap_or(base).trim();
        return match base_name {
            "Result" | "Option" | "Box" | "Arc" | "Cow" => split_top_level(args, ',')
                .first()
                .copied()
                .is_some_and(return_is_response_type),
            _ => false,
        };
    }
    let base = text.rsplit("::").next().unwrap_or(text).trim();
    base == "Response"
}

fn find_keyword(text: &str, keyword: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(text, i);
            if &text[i..end] == keyword {
                return Some(i);
            }
            i = end;
            continue;
        }
        i = advance_char(text, i);
    }
    None
}

fn skip_ws_bytes(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn find_matching_angle(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&b'<') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    None
}

fn find_top_level_single_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0
                && bytes.get(i + 1) != Some(&b':')
                && (i == 0 || bytes[i - 1] != b':') =>
            {
                return Some(i);
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    None
}

fn strip_where_clause(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if depth == 0 && is_ident_start(bytes[i]) => {
                let end = scan_ident_end(text, i);
                if &text[i..end] == "where" {
                    return &text[..i];
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    text
}

const NON_SCHEMA_TYPE_NAMES: &[&str] = &[
    "String",
    "str",
    "char",
    "bool",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "Value",
    "Object",
    "Null",
    "Unit",
    "StatusCode",
    "Response",
    "Request",
    "HeaderMap",
    "HeaderValue",
    "Bytes",
    "Body",
    "WebSocketUpgrade",
    "WebSocket",
    "ConnectInfo",
    "SocketAddr",
    "IpAddr",
    "Ipv4Addr",
    "Ipv6Addr",
    "PathBuf",
    "Path",
    "Uuid",
    "Url",
    "DateTime",
    "NaiveDate",
    "NaiveDateTime",
    "NaiveTime",
    "Duration",
    "Infallible",
    "Error",
    "Self",
    "T",
];

/// Collect named schema type seeds from one handler type spelling.
fn collect_type_seeds(text: &str, seeds: &mut BTreeSet<String>) {
    let text = strip_reference(text.trim()).trim();
    if text.is_empty() || text == "()" || text == "_" {
        return;
    }
    if text.starts_with("impl ")
        || text.starts_with("impl\t")
        || text.starts_with("dyn ")
        || text.starts_with("for<")
    {
        // Opaque parameter types (for example `path: impl AsRef<Path>`) do
        // not expose a response schema; ignore them here. The handler return
        // type's `impl Trait` is handled separately in `parse_signature_seeds`.
        return;
    }
    if text.starts_with('(') && text.ends_with(')') {
        let inner = &text[1..text.len() - 1];
        if inner.trim().is_empty() {
            return;
        }
        for part in split_top_level(inner, ',') {
            if !part.is_empty() {
                collect_type_seeds(part, seeds);
            }
        }
        return;
    }
    if let Some(rest) = text.strip_prefix('[')
        && let Some(inner) = rest.strip_suffix(']')
    {
        let item = split_top_level(inner, ';')
            .first()
            .copied()
            .unwrap_or(inner);
        collect_type_seeds(item, seeds);
        return;
    }
    if let Some((base, args)) = split_generic(text) {
        let base_name = base.rsplit("::").next().unwrap_or(base).trim();
        match base_name {
            // `State<T>` is application state, never a request/response schema.
            "State" => return,
            "Json" | "Query" | "Path" | "Extension" => {
                for arg in split_top_level(args, ',') {
                    if !arg.is_empty() {
                        collect_type_seeds(arg, seeds);
                    }
                }
                return;
            }
            "Result" => {
                if let Some(ok) = split_top_level(args, ',').first().copied() {
                    collect_type_seeds(ok, seeds);
                }
                return;
            }
            "Option" | "Box" | "Arc" | "Rc" | "Cell" | "RefCell" | "Mutex" | "RwLock" | "Pin"
            | "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "LinkedList" | "BinaryHeap"
            | "ArrayVec" | "HashMap" | "BTreeMap" | "IndexMap" | "Map" | "Cow" => {
                for arg in split_top_level(args, ',') {
                    if arg.trim().is_empty() || arg.trim_start().starts_with('\'') {
                        continue;
                    }
                    collect_type_seeds(arg, seeds);
                }
                return;
            }
            // Transport/stream wrappers never carry JSON schema types.
            "Sse" | "Stream" | "Future" | "IntoResponse" => return,
            "DateTime" | "NaiveDate" | "NaiveDateTime" | "NaiveTime" | "PhantomData" => return,
            "Response" | "Request" | "StatusCode" | "HeaderMap" | "HeaderValue" | "Bytes"
            | "Body" | "ConnectInfo" | "WebSocketUpgrade" | "WebSocket" => return,
            _ => {
                if !NON_SCHEMA_TYPE_NAMES.contains(&base_name) && !base_name.is_empty() {
                    seeds.insert(base_name.to_owned());
                }
                for arg in split_top_level(args, ',') {
                    if arg.trim().is_empty() || arg.trim_start().starts_with('\'') {
                        continue;
                    }
                    collect_type_seeds(arg, seeds);
                }
                return;
            }
        }
    }
    let base = text.rsplit("::").next().unwrap_or(text).trim();
    if base.is_empty()
        || base == "_"
        || base.starts_with('\'')
        || base.starts_with('&')
        || NON_SCHEMA_TYPE_NAMES.contains(&base)
        || matches!(base, "Ok" | "Err" | "None" | "Some" | "true" | "false")
        || !base.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
    {
        return;
    }
    seeds.insert(base.to_owned());
}

/// Scan a function body's root-level (brace depth 0) `let` bindings for type
/// annotations and resolvable local variable names.
fn scan_body_root_locals(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    body: &str,
    seeds: &mut BTreeSet<String>,
) -> BodyLocals {
    let mut locals = BodyLocals::default();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    let mut depth = 0isize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
                continue;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            if &body[i..end] == "let"
                && let Some(binding) = parse_root_let_binding(body, end)
            {
                if let Some(name) = binding.var {
                    if let Some(annotation) = binding.annotation {
                        // Type annotations seed schemas only at the handler
                        // function's root level (depth 0).
                        if depth == 0 {
                            let cleaned = strip_comments(&annotation, true);
                            collect_type_seeds(&cleaned, seeds);
                            locals.annotated.insert(name.clone());
                            locals.resolved.insert(name);
                        }
                    } else if let Some(initializer) = binding.initializer
                        && initializer_is_resolved(ctx, file_idx, &initializer, &locals, seeds)
                    {
                        locals.resolved.insert(name);
                    }
                }
                i = binding.end;
                continue;
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    locals
}

struct LetBinding {
    var: Option<String>,
    annotation: Option<String>,
    initializer: Option<String>,
    end: usize,
}

/// Parse one root-level `let` binding starting just after the `let` keyword.
fn parse_root_let_binding(body: &str, from: usize) -> Option<LetBinding> {
    let bytes = body.as_bytes();
    let mut i = from;
    let mut depth = 0isize;
    let mut colon = None;
    let mut eq = None;
    let mut semi = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth == 0
                && colon.is_none()
                && eq.is_none()
                && bytes.get(i + 1) != Some(&b':')
                && (i == 0 || bytes[i - 1] != b':') =>
            {
                colon = Some(i);
            }
            b'=' if depth == 0
                && eq.is_none()
                && bytes.get(i + 1) != Some(&b'=')
                && (i == 0 || !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>' | b':')) =>
            {
                eq = Some(i);
            }
            b';' if depth == 0 => {
                semi = Some(i);
                break;
            }
            _ => {}
        }
        i = advance_char(body, i);
    }
    let eq_or_semi = eq.or(semi).unwrap_or(bytes.len());
    let pattern_end = colon.unwrap_or(eq_or_semi).min(eq_or_semi);
    let pattern = body[from..pattern_end].trim();
    let var = {
        let trimmed = pattern.trim_start_matches("mut ").trim();
        if !trimmed.is_empty()
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            Some(trimmed.to_owned())
        } else {
            None
        }
    };
    let annotation = colon.and_then(|colon| {
        let end = eq_or_semi.max(colon + 1);
        let text = body[colon + 1..end].trim();
        (!text.is_empty()).then(|| text.to_owned())
    });
    let initializer = eq.and_then(|eq| {
        let end = semi.unwrap_or(bytes.len());
        let text = body[eq + 1..end].trim();
        (!text.is_empty()).then(|| text.to_owned())
    });
    let end = semi.map_or(i, |semi| semi + 1);
    Some(LetBinding {
        var,
        annotation,
        initializer,
        end,
    })
}

/// Whether an unannotated `let` initializer is resolvable without guessing:
/// a literal/struct literal, a call to a resolved repository function, or a
/// previously resolved local.
fn initializer_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    initializer: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let cleaned = strip_comments(initializer, true);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_json_macro(trimmed)
        || is_literal_expression(trimmed)
        || struct_literal_type_path(trimmed).is_some_and(|path| {
            collect_type_seeds(path, seeds);
            true
        })
    {
        return true;
    }
    if let Some((path, rest)) = leading_path(trimmed)
        && rest.trim().is_empty()
    {
        let last = last_path_segment(path);
        if locals.resolved.contains(last) {
            return true;
        }
    }
    // A local inferred from a call to a resolved repository function (for
    // example `let roster = ... load_replay_roster(...) ...;`) is safe: the
    // direct-callee pass has already collected that function's seeds.
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(trimmed, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(trimmed, i);
            let name = &trimmed[i..end];
            let mut j = skip_ws_bytes(bytes, end);
            if trimmed[j..].starts_with("::<")
                && let Some(angle_close) = find_matching_angle(trimmed, j + 2)
            {
                j = skip_ws_bytes(bytes, angle_close + 1);
            }
            if bytes.get(j) == Some(&b'(')
                && let Some((callee_file, callee_def)) =
                    lookup_fn(ctx.files, ctx.fn_index, file_idx, name)
                && ctx
                    .analyzed
                    .borrow()
                    .contains(&(callee_file, callee_def.def_start))
            {
                return true;
            }
            i = end;
            continue;
        }
        i = advance_char(trimmed, i);
    }
    // Recognize serializer calls (`serde_json::to_string(&Foo { .. })`) and
    // known no-schema constructors (`Body::from_stream(...)`) used to build
    // response bodies.
    if let Some((path, rest)) = leading_path(trimmed) {
        let rest_trimmed = rest.trim_start();
        if rest_trimmed.starts_with('(')
            && let Some(close) =
                find_matching_delim(trimmed, trimmed.len() - rest_trimmed.len(), b'(', b')')
        {
            let args = &trimmed[trimmed.len() - rest_trimmed.len() + 1..close];
            let last = last_path_segment(path);
            if is_serialization_path(path, last) {
                return split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
            }
            if non_schema_constructor_path(path, last) {
                return true;
            }
        }
    }
    // Serializer calls with postfix methods (`.unwrap()`, `.expect(...)`): look
    // for the leading serializer path inside the initializer.
    scan_serialization_call(ctx, file_idx, trimmed, locals, seeds) == Some(true)
}

fn is_json_macro(text: &str) -> bool {
    let Some((path, rest)) = leading_path(text) else {
        return false;
    };
    if last_path_segment(path) != "json" {
        return false;
    }
    let rest = rest.trim_start();
    let Some(after_bang) = rest.strip_prefix('!') else {
        return false;
    };
    after_bang.trim_start().starts_with(['(', '[', '{'])
}

fn is_literal_expression(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('"')
        || trimmed.starts_with("r\"")
        || trimmed.starts_with("r#")
        || trimmed.starts_with("b\"")
        || trimmed.starts_with('[')
    {
        return true;
    }
    if trimmed == "true" || trimmed == "false" {
        return true;
    }
    let bytes = trimmed.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_digit)
        || (matches!(bytes.first(), Some(b'-' | b'+'))
            && bytes.get(1).is_some_and(u8::is_ascii_digit))
}

/// Parse a leading Rust path (`foo::Bar`), returning the path text and the
/// remaining source after it.
fn leading_path(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    if text.starts_with("::") {
        i = 2;
    }
    let start = i;
    let mut end = 0usize;
    loop {
        i = skip_ws_bytes(bytes, i);
        if i >= bytes.len() || !is_ident_start(bytes[i]) {
            break;
        }
        let ident_end = scan_ident_end(text, i);
        end = ident_end;
        i = skip_ws_bytes(bytes, ident_end);
        if text[i..].starts_with("::") {
            i += 2;
            continue;
        }
        break;
    }
    if end <= start {
        return None;
    }
    Some((text[start..end].trim(), &text[i..]))
}

fn last_path_segment(path: &str) -> &str {
    path.trim()
        .trim_matches(':')
        .rsplit("::")
        .next()
        .unwrap_or("")
        .trim()
}

fn struct_literal_type_path(text: &str) -> Option<&str> {
    let (path, rest) = leading_path(text)?;
    if rest.trim_start().starts_with('{') && !path.is_empty() {
        Some(path)
    } else {
        None
    }
}

/// Collect simple function-call identifier names from a handler body.
fn scan_body_callee_names(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut names = BTreeSet::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            let name = &body[i..end];
            let prev_is_member = i > 0 && bytes[i - 1] == b'.';
            let mut j = skip_ws_bytes(bytes, end);
            if body[j..].starts_with("::<")
                && let Some(angle_close) = find_matching_angle(body, j + 2)
            {
                j = skip_ws_bytes(bytes, angle_close + 1);
            }
            if !prev_is_member && bytes.get(j) == Some(&b'(') {
                names.insert(name.to_owned());
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    names.into_iter().collect()
}

/// Whether a body-inspected return (`impl Trait` or concrete `Response`)
/// contains response construction whose schema type cannot be determined.
fn body_response_is_opaque(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    body: &str,
    _inspection: BodyInspection,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let mut found_response = false;
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            let wrapper = &body[i..end];
            if matches!(wrapper, "Json" | "Query" | "Path" | "Extension") {
                let mut j = skip_ws_bytes(bytes, end);
                let mut resolved = false;
                if body[j..].starts_with("::<") {
                    let Some(angle_close) = find_matching_angle(body, j + 2) else {
                        return true;
                    };
                    let type_text = strip_comments(&body[j + 3..angle_close], true);
                    collect_type_seeds(&type_text, seeds);
                    resolved = true;
                    j = skip_ws_bytes(bytes, angle_close + 1);
                }
                if bytes.get(j) == Some(&b'(')
                    && let Some(close) = find_matching_delim(body, j, b'(', b')')
                {
                    found_response = true;
                    if !resolved {
                        let arg = body[j + 1..close].trim();
                        if !payload_is_resolved(ctx, file_idx, arg, locals, seeds) {
                            return true;
                        }
                    }
                    i = close + 1;
                    continue;
                }
                if resolved {
                    continue;
                }
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    if found_response {
        return false;
    }
    !response_tail_expressions_are_resolved(ctx, file_idx, body, locals, seeds)
}

/// Extract top-level tail and explicit `return` expressions from a function
/// body, then require each to be a recognized resolved response expression.
fn response_tail_expressions_are_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    body: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let expressions = extract_response_expressions(body);
    if expressions.is_empty() {
        return false;
    }
    expressions
        .iter()
        .all(|expr| expression_is_resolved(ctx, file_idx, expr, locals, seeds))
}

fn extract_response_expressions(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut returns = BTreeSet::new();
    let mut tail_start = 0usize;
    let mut depth = 0isize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(body, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' | b']' => {
                depth -= 1;
                i += 1;
                continue;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    let rest = body[i + 1..].trim();
                    let is_final_match = body[tail_start..i].trim_start().starts_with("match ");
                    if !rest.is_empty() || !is_final_match {
                        tail_start = i + 1;
                    }
                }
                i += 1;
                continue;
            }
            b';' if depth == 0 => {
                tail_start = i + 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(body, i);
            if &body[i..end] == "return" {
                let start = skip_ws_bytes(bytes, end);
                let mut expr_end = None;
                let mut local_depth = 0isize;
                let mut k = start;
                while k < bytes.len() {
                    if let Some(next) = skip_noncode_at(body, k) {
                        k = next;
                        continue;
                    }
                    if k >= bytes.len() {
                        break;
                    }
                    match bytes[k] {
                        b'(' | b'[' | b'{' => local_depth += 1,
                        b')' | b']' | b'}' => local_depth -= 1,
                        b';' if local_depth == 0 => {
                            expr_end = Some(k);
                            break;
                        }
                        _ => {}
                    }
                    k = advance_char(body, k);
                }
                let end_idx = expr_end.unwrap_or(bytes.len());
                let expr = body[start..end_idx].trim();
                if !expr.is_empty() {
                    returns.insert(expr.to_owned());
                }
                i = end_idx.max(end);
                continue;
            }
            i = end;
            continue;
        }
        i = advance_char(body, i);
    }
    let mut out: Vec<String> = returns.into_iter().collect();
    let tail = body[tail_start.min(body.len())..].trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    out
}

fn is_serialization_path(path: &str, last: &str) -> bool {
    matches!(last, "to_string" | "to_vec" | "to_value" | "to_writer")
        && (path.contains("serde_json") || path.contains("serde::"))
}

fn non_schema_constructor_path(path: &str, last: &str) -> bool {
    let path_has = |name: &str| path.split("::").any(|part| part.trim() == name);
    if path_has("StatusCode") {
        return true;
    }
    if path_has("ServeFile") {
        return true;
    }
    if path_has("Response") && matches!(last, "builder" | "new") {
        return true;
    }
    if path_has("Body") && matches!(last, "from_stream" | "from" | "empty") {
        return true;
    }
    if path_has("HeaderValue")
        && matches!(
            last,
            "from_static" | "from" | "from_str" | "new" | "try_from"
        )
    {
        return true;
    }
    if path_has("HeaderName") && matches!(last, "from_static" | "from" | "new") {
        return true;
    }
    path_has("String") && matches!(last, "from" | "new")
}

fn scan_serialization_call(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    text: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> Option<bool> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            if let Some((path, rest)) = leading_path(&text[i..]) {
                let last = last_path_segment(path);
                if is_serialization_path(path, last) {
                    let rest_start = rest.len();
                    let trimmed_start = rest.trim_start();
                    let offset = i + rest_start - trimmed_start.len();
                    if bytes.get(offset) == Some(&b'(')
                        && let Some(close) = find_matching_delim(text, offset, b'(', b')')
                    {
                        let args = &text[offset + 1..close];
                        let all_resolved = split_top_level(args, ',')
                            .into_iter()
                            .filter(|arg| !arg.trim().is_empty())
                            .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
                        return Some(all_resolved);
                    }
                }
            }
            let end = scan_ident_end(text, i);
            i = end;
            continue;
        }
        i = advance_char(text, i);
    }
    None
}

fn split_top_level_chain(text: &str) -> (&str, Vec<&str>) {
    let bytes = text.as_bytes();
    let mut depth = 0isize;
    let mut boundaries = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(text, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'.' if depth == 0
                && bytes.get(i + 1) != Some(&b'.')
                && (i == 0 || bytes[i - 1] != b'.') =>
            {
                boundaries.push(i);
            }
            _ => {}
        }
        i = advance_char(text, i);
    }
    let Some(&first) = boundaries.first() else {
        return (text, Vec::new());
    };
    let base = text[..first].trim();
    let mut chain = Vec::new();
    for (idx, &start) in boundaries.iter().enumerate() {
        let end = boundaries.get(idx + 1).copied().unwrap_or(bytes.len());
        chain.push(text[start..end].trim());
    }
    (base, chain)
}

fn expression_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    expr: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let cleaned = strip_comments(expr, true);
    let mut text = cleaned.trim().trim_end_matches(';').trim();
    while let Some(stripped) = text.strip_suffix('?') {
        text = stripped.trim_end();
    }
    let text = strip_reference(text).trim();
    if text.is_empty() {
        return false;
    }
    if is_json_macro(text) || is_literal_expression(text) {
        return true;
    }
    if let Some(path) = struct_literal_type_path(text) {
        collect_type_seeds(path, seeds);
        return true;
    }
    if starts_with_word(text, "match") {
        return match_expression_is_resolved(ctx, file_idx, text, locals, seeds);
    }
    let (base, chain) = split_top_level_chain(text);
    let has_on_upgrade = chain
        .iter()
        .any(|segment| segment.trim().starts_with(".on_upgrade("));
    if !expression_base_is_resolved(ctx, file_idx, base, locals, seeds) {
        if has_on_upgrade && !base.trim().is_empty() {
            return true;
        }
        return false;
    }
    for segment in chain {
        let Some(segment) = segment.trim().strip_prefix('.') else {
            return false;
        };
        let name_end = scan_ident_end(segment, 0);
        let name = &segment[..name_end];
        let rest = segment[name_end..].trim();
        match name {
            "await" | "into_response" | "unwrap" | "into" | "to_string" | "to_owned" | "clone"
            | "finish" | "to_vec" | "as_str" | "as_bytes" => {
                if !rest.is_empty()
                    && !(rest.starts_with('(')
                        && find_matching_delim(rest, 0, b'(', b')')
                            == Some(rest.len().saturating_sub(1)))
                {
                    return false;
                }
            }
            "expect" => {
                if rest.starts_with('(')
                    && find_matching_delim(rest, 0, b'(', b')')
                        == Some(rest.len().saturating_sub(1))
                {
                    let args = &rest[1..rest.len() - 1];
                    if !split_top_level(args, ',')
                        .into_iter()
                        .filter(|arg| !arg.trim().is_empty())
                        .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds))
                    {
                        return false;
                    }
                } else {
                    return false;
                }
            }
            "body" | "status" | "header" | "headers" | "extension" => {
                if !rest.starts_with('(')
                    || find_matching_delim(rest, 0, b'(', b')')
                        != Some(rest.len().saturating_sub(1))
                {
                    return false;
                }
                let args = &rest[1..rest.len() - 1];
                if !split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds))
                {
                    return false;
                }
            }
            "on_upgrade" => {
                if rest.starts_with('(')
                    && find_matching_delim(rest, 0, b'(', b')')
                        == Some(rest.len().saturating_sub(1))
                {
                    return true;
                }
                return false;
            }
            _ => return false,
        }
    }
    true
}

fn expression_base_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    base: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let base = base.trim();
    if base.is_empty() {
        return false;
    }
    if struct_literal_type_path(base).is_some_and(|path| {
        collect_type_seeds(path, seeds);
        true
    }) {
        return true;
    }
    if base.starts_with('(')
        && find_matching_delim(base, 0, b'(', b')') == Some(base.len().saturating_sub(1))
    {
        let inner = &base[1..base.len() - 1];
        let parts: Vec<&str> = split_top_level(inner, ',')
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .collect();
        if parts.is_empty() {
            return true;
        }
        return parts
            .into_iter()
            .all(|part| expression_is_resolved(ctx, file_idx, part, locals, seeds));
    }
    if base.starts_with('[')
        && find_matching_delim(base, 0, b'[', b']') == Some(base.len().saturating_sub(1))
    {
        let inner = &base[1..base.len() - 1];
        return split_top_level(inner, ',')
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .all(|part| expression_is_resolved(ctx, file_idx, part, locals, seeds));
    }
    let Some((path, rest)) = leading_path(base) else {
        return false;
    };
    let rest = rest.trim();
    let last = last_path_segment(path);
    if rest.starts_with('(')
        && find_matching_delim(rest, 0, b'(', b')') == Some(rest.len().saturating_sub(1))
    {
        let args = &rest[1..rest.len() - 1];
        if matches!(last, "Ok" | "Some") {
            return !args.trim().is_empty()
                && split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
        }
        if last == "Err" {
            return true;
        }
        if is_serialization_path(path, last) {
            return split_top_level(args, ',')
                .into_iter()
                .filter(|arg| !arg.trim().is_empty())
                .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
        }
        if non_schema_constructor_path(path, last) {
            if path.contains("Response") && last == "new" {
                return split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
            }
            if path.contains("HeaderValue") || path.contains("HeaderName") {
                return split_top_level(args, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .all(|arg| expression_is_resolved(ctx, file_idx, arg, locals, seeds));
            }
            return true;
        }
        if let Some((callee_file, callee_def)) = lookup_fn(ctx.files, ctx.fn_index, file_idx, last)
        {
            return ctx
                .analyzed
                .borrow()
                .contains(&(callee_file, callee_def.def_start));
        }
        return false;
    }
    if rest.is_empty() {
        if locals.resolved.contains(last) {
            return true;
        }
        if last.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
            && !NON_SCHEMA_TYPE_NAMES.contains(&last)
        {
            collect_type_seeds(last, seeds);
            return true;
        }
        if path.starts_with("StatusCode::") {
            return true;
        }
    }
    false
}

fn match_expression_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    expr: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let bytes = expr.as_bytes();
    let mut open = None;
    let mut i = "match".len();
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(expr, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'{' {
            open = Some(i);
            break;
        }
        i = advance_char(expr, i);
    }
    let Some(open) = open else {
        return false;
    };
    let Some(close) = find_matching_delim(expr, open, b'{', b'}') else {
        return false;
    };
    let scrutinee = expr["match".len()..open].trim();
    let trusted_bindings = scrutinee.contains("ServeFile")
        || scrutinee.contains(".oneshot")
        || scrutinee.contains("Response");
    let inner = &expr[open + 1..close];
    let arms = split_match_arms(inner);
    if arms.is_empty() {
        return false;
    }
    for (pattern, arm_expr) in arms {
        let mut arm_locals = locals.clone();
        if trusted_bindings {
            for ident in pattern_identifiers(pattern) {
                arm_locals.resolved.insert(ident);
            }
        }
        if !expression_is_resolved(ctx, file_idx, arm_expr, &arm_locals, seeds) {
            return false;
        }
    }
    true
}

fn split_match_arms(inner: &str) -> Vec<(&str, &str)> {
    let bytes = inner.as_bytes();
    let mut arms = Vec::new();
    let mut i = 0usize;
    let mut depth = 0isize;
    let mut arm_start = 0usize;
    let mut arrow = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(inner, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 && bytes.get(i + 1) == Some(&b'>') && arrow.is_none() => {
                arrow = Some(i);
                i += 2;
                continue;
            }
            b',' if depth == 0 && arrow.is_some() => {
                let pattern = inner[arm_start..arrow.unwrap()].trim();
                let expr = inner[arrow.unwrap() + 2..i].trim();
                if !expr.is_empty() {
                    arms.push((pattern, expr));
                }
                arm_start = i + 1;
                arrow = None;
            }
            _ => {}
        }
        i = advance_char(inner, i);
    }
    if let Some(arrow) = arrow {
        let pattern = inner[arm_start..arrow].trim();
        let expr = inner[arrow + 2..].trim();
        if !expr.is_empty() {
            arms.push((pattern, expr));
        }
    }
    arms
}

fn pattern_identifiers(pattern: &str) -> Vec<String> {
    let bytes = pattern.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(pattern, i);
            let ident = &pattern[i..end];
            if ident != "_" && ident != "Ok" && ident != "Err" && ident != "Some" && ident != "None"
            {
                out.push(ident.to_owned());
            }
            i = end;
            continue;
        }
        i = advance_char(pattern, i);
    }
    out
}

fn starts_with_word(text: &str, keyword: &str) -> bool {
    text.strip_prefix(keyword).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .chars()
                .next()
                .is_some_and(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
    })
}

/// Whether the argument of a `Json(...)`/`Query(...)`/`Path(...)` expression
/// is a known no-schema literal/struct literal/local, or carries a leading
/// type path whose seed was collected. Anything else is opaque.
fn payload_is_resolved(
    ctx: &SeedContext<'_>,
    file_idx: usize,
    arg: &str,
    locals: &BodyLocals,
    seeds: &mut BTreeSet<String>,
) -> bool {
    let cleaned = strip_comments(arg, true);
    let arg = cleaned.trim();
    if arg.is_empty() {
        return false;
    }
    if is_json_macro(arg) || is_literal_expression(arg) {
        return true;
    }
    if let Some(path) = struct_literal_type_path(arg) {
        collect_type_seeds(path, seeds);
        return true;
    }
    if let Some((path, rest)) = leading_path(arg) {
        let rest_trimmed = rest.trim();
        if rest_trimmed.is_empty() {
            let last = last_path_segment(path);
            if locals.resolved.contains(last) {
                return true;
            }
            // Unit struct / enum constructor (`Json(Foo)`), or a bare type
            // path value: collect the leading type seed and resolve.
            if last.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
                && !NON_SCHEMA_TYPE_NAMES.contains(&last)
            {
                collect_type_seeds(last, seeds);
                return true;
            }
        } else if rest_trimmed.starts_with('(') {
            // A call to a resolved repository helper (for example
            // `Json(rpc_error(...))`): seed its return type from the known
            // signature; unresolved callees stay opaque.
            let last = last_path_segment(path);
            if let Some((callee_file, callee_def)) =
                resolve_fn_key(ctx.files, ctx.fn_index, file_idx, last)
            {
                let signature = strip_comments(
                    &ctx.files[callee_file].source[callee_def.def_start..callee_def.sig_end],
                    true,
                );
                let mut unknown = false;
                let inspection = parse_signature_seeds(&signature, false, seeds, &mut unknown);
                return !unknown && inspection.is_none();
            }
        }
    }
    false
}

fn lookup_fn<'a>(
    files: &'a [FileData],
    fn_index: &HashMap<String, Vec<FnKey>>,
    current_file: usize,
    name: &str,
) -> Option<(usize, &'a FnDef)> {
    let keys = fn_index.get(name)?;
    let key = keys
        .iter()
        .find(|key| key.file_idx == current_file)
        .or_else(|| keys.first())?;
    Some((key.file_idx, &files[key.file_idx].fns[key.fn_idx]))
}

fn classify_transport(code: &str) -> Transport {
    if contains_code_identifier(code, "Sse") || contains_outside_comments(code, "text/event-stream")
    {
        Transport::Sse
    } else if contains_code_identifier(code, "WebSocketUpgrade")
        || contains_code_identifier(code, "WebSocket")
        || contains_code_path(code, &["extract", "ws"])
    {
        Transport::Websocket
    } else {
        Transport::Http
    }
}

// ---------------------------------------------------------------------------
// Serde schema discovery (Phase 1.5)
// ---------------------------------------------------------------------------

/// Implicit-200 return-expression markers for axum handlers (blueprint §4).
const IMPLICIT_OK_MARKERS: &[&str] = &["Json(", "map(Json)", "IntoResponse", "(StatusCode::OK"];

/// Item-defining macros scanned transparently: their brace bodies contain
/// real `struct`/`enum` definitions (conditionally compiled items, pinned
/// structs, pasted names, flag structs), unlike template macros such as
/// `quote!` or `json!` whose token trees are skipped.
const TRANSPARENT_ITEM_MACROS: &[&str] = &[
    "cfg_if",
    "pin_project",
    "pin_project_lite",
    "paste",
    "bitflags",
];

/// Axum/Rust status symbol spellings accepted for `code`.
fn status_symbols_for(code: u16) -> &'static [&'static str] {
    match code {
        200 => &["StatusCode::OK"],
        201 => &["StatusCode::CREATED"],
        202 => &["StatusCode::ACCEPTED"],
        204 => &["StatusCode::NO_CONTENT"],
        206 => &["StatusCode::PARTIAL_CONTENT"],
        301 => &["StatusCode::MOVED_PERMANENTLY"],
        302 => &["StatusCode::FOUND"],
        304 => &["StatusCode::NOT_MODIFIED"],
        307 => &["StatusCode::TEMPORARY_REDIRECT"],
        308 => &["StatusCode::PERMANENT_REDIRECT"],
        400 => &["StatusCode::BAD_REQUEST"],
        401 => &["StatusCode::UNAUTHORIZED"],
        402 => &["StatusCode::PAYMENT_REQUIRED"],
        403 => &["StatusCode::FORBIDDEN"],
        404 => &["StatusCode::NOT_FOUND"],
        405 => &["StatusCode::METHOD_NOT_ALLOWED"],
        406 => &["StatusCode::NOT_ACCEPTABLE"],
        408 => &["StatusCode::REQUEST_TIMEOUT"],
        409 => &["StatusCode::CONFLICT"],
        410 => &["StatusCode::GONE"],
        411 => &["StatusCode::LENGTH_REQUIRED"],
        412 => &["StatusCode::PRECONDITION_FAILED"],
        413 => &["StatusCode::PAYLOAD_TOO_LARGE"],
        414 => &["StatusCode::URI_TOO_LONG"],
        415 => &["StatusCode::UNSUPPORTED_MEDIA_TYPE"],
        416 => &["StatusCode::RANGE_NOT_SATISFIABLE"],
        418 => &["StatusCode::IM_A_TEAPOT"],
        422 => &["StatusCode::UNPROCESSABLE_ENTITY"],
        423 => &["StatusCode::LOCKED"],
        425 => &["StatusCode::TOO_EARLY"],
        426 => &["StatusCode::UPGRADE_REQUIRED"],
        428 => &["StatusCode::PRECONDITION_REQUIRED"],
        429 => &["StatusCode::TOO_MANY_REQUESTS"],
        431 => &["StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE"],
        451 => &["StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS"],
        500 => &["StatusCode::INTERNAL_SERVER_ERROR"],
        501 => &["StatusCode::NOT_IMPLEMENTED"],
        502 => &["StatusCode::BAD_GATEWAY"],
        503 => &["StatusCode::SERVICE_UNAVAILABLE"],
        504 => &["StatusCode::GATEWAY_TIMEOUT"],
        505 => &["StatusCode::HTTP_VERSION_NOT_SUPPORTED"],
        507 => &["StatusCode::INSUFFICIENT_STORAGE"],
        511 => &["StatusCode::NETWORK_AUTHENTICATION_REQUIRED"],
        _ => &[],
    }
}

/// One Rust attribute block attached to an item, field, or variant.
#[derive(Debug, Clone)]
struct AttrBlock {
    start: usize,
    end: usize,
    path: String,
    body: Option<(usize, usize)>,
    inner: bool,
}

/// Last path segment of an attribute path (`serde::derive` -> `derive`).
fn attr_path_last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path).trim()
}

/// Parse one `#[...]` / `#![...]` attribute starting at `hash`.
fn parse_attr_block(source: &str, hash: usize) -> Option<AttrBlock> {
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
struct SerdeAttrs {
    rename: Option<String>,
    rename_all: Option<RenameRule>,
    rename_all_fields: Option<RenameRule>,
    default: bool,
    skip: bool,
    skip_serializing: bool,
    skip_deserializing: bool,
    skip_serializing_if: Option<String>,
    flatten: bool,
    tag: Option<String>,
    content: Option<String>,
    untagged: bool,
    transparent: bool,
    /// The name is not all that decides what is sent or accepted: a conversion,
    /// a function, `other`, or another name in each direction.
    opaque: bool,
}

/// `serde(rename_all = "...")` casing rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameRule {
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
    fn apply_to_field(self, field: &str) -> String {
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
    fn apply_to_variant(self, variant: &str) -> String {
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
struct ItemAttrs {
    derive_serde: bool,
    serde: SerdeAttrs,
}

fn collect_item_attrs(source: &str, attrs: &[AttrBlock]) -> ItemAttrs {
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

fn collect_serde_attrs(source: &str, attrs: &[AttrBlock]) -> SerdeAttrs {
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

/// Mapped shape of one Rust field type.
///
/// `items` holds every element schema the model can see: one entry for
/// `Vec<T>`/`[T; N]`, and one per element for tuples (`(A, B)` keeps both), so
/// tuple element types are not lost even though `PropertyInfo` records only
/// the first one for the current shared-schema contract.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TypeInfo {
    schema_type: SchemaType,
    optional: bool,
    items: Vec<TypeInfo>,
    type_name: Option<String>,
    /// Every named type component encountered while parsing this type
    /// (including inside nested generic arguments).
    type_refs: Vec<String>,
}

impl TypeInfo {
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

    fn with_item(mut self, item: TypeInfo) -> Self {
        self.items.push(item);
        self
    }

    fn with_items(mut self, items: impl IntoIterator<Item = TypeInfo>) -> Self {
        self.items.extend(items);
        self
    }

    fn first_item(&self) -> Option<&TypeInfo> {
        self.items.first()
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
}

/// One discovered property: Rust declaration name, effective wire name,
/// mapped type, and citation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PropertyInfo {
    rust_name: String,
    name: String,
    schema_type: SchemaType,
    required: bool,
    /// Whether the field type allows JSON `null` (top-level `Option<T>` with
    /// no skip that would omit it instead); `None` when the shape cannot say
    /// (enum discriminators, flattened fields).
    nullable: Option<bool>,
    citation: Citation,
    item_type: Option<SchemaType>,
    type_name: Option<String>,
    type_refs: Vec<String>,
    /// Marker for `#[serde(flatten)]` (or a transparent/newtype projection):
    /// resolved into the target schema's properties in the second pass.
    flattened: bool,
    /// Name of the flattened/transparent target type, when it is a named type.
    flatten_target: Option<String>,
    /// Whether the property belongs to one branch of a tagged enum and
    /// therefore cannot be required: `resolve_flattened` downgrades it after
    /// inlining.
    conditional: bool,
}

impl PropertyInfo {
    fn direct(
        rust_name: String,
        name: String,
        ty: &TypeInfo,
        required: bool,
        citation: Citation,
    ) -> Self {
        Self {
            rust_name,
            name,
            schema_type: ty.schema_type,
            required,
            nullable: None,
            citation,
            item_type: ty.first_item().map(|item| item.schema_type),
            type_name: ty.type_name.clone(),
            type_refs: ty.type_refs.clone(),
            flattened: false,
            flatten_target: None,
            conditional: false,
        }
    }

    /// Mark whether the field type allows JSON `null`.
    fn with_nullable(mut self, nullable: bool) -> Self {
        self.nullable = Some(nullable);
        self
    }

    fn flatten(name: String, ty: &TypeInfo, citation: Citation) -> Self {
        Self {
            rust_name: name.clone(),
            name,
            schema_type: ty.schema_type,
            required: false,
            nullable: None,
            citation,
            item_type: ty.first_item().map(|item| item.schema_type),
            type_name: ty.type_name.clone(),
            type_refs: ty.type_refs.clone(),
            flattened: true,
            flatten_target: ty.type_name.clone(),
            conditional: false,
        }
    }
}

/// Wire shape of a discovered schema, used by the adapter's mapping logic and
/// tests; property spans and metadata are surfaced through `AdapterSchema`.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum SchemaShape {
    Object,
    Array(Vec<TypeInfo>),
    Scalar(TypeInfo),
    Reference(String),
}

/// One discovered serde type.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaDraft {
    name: String,
    citation: Citation,
    properties: Vec<PropertyInfo>,
    /// The variants of an enum whose values are strings.
    enum_values: Vec<AdapterEnumValue>,
    /// Retained for tests and future shape diagnostics.
    #[allow(dead_code)]
    shape: SchemaShape,
}

impl SchemaDraft {
    fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        schema.enum_values = self.enum_values;
        for property in self.properties {
            if property.flattened {
                continue;
            }
            let metadata = AdapterProperty {
                rust_name: property.rust_name,
                wire_name: property.name.clone(),
                schema_type: property.schema_type,
                required: property.required,
                nullable: property.nullable,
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

/// Second pass: inline flattened/transparent properties whose target is a
/// serde schema discovered in the same run.
///
/// Targets that are not discovered schemas (external types such as
/// `serde_json::Value`, `HashMap`, or a type defined in another crate)
/// contribute no property; this is documented in the module docs.
fn resolve_flattened(drafts: &mut [SchemaDraft]) {
    let lookup: HashMap<String, usize> = drafts
        .iter()
        .enumerate()
        .map(|(index, draft)| (draft.name.clone(), index))
        .collect();
    let raw: Vec<Vec<PropertyInfo>> = drafts
        .iter()
        .map(|draft| draft.properties.clone())
        .collect();
    let mut memo: Vec<Option<Vec<PropertyInfo>>> = vec![None; drafts.len()];
    for (index, draft) in drafts.iter_mut().enumerate() {
        let (resolved, _tainted) =
            resolve_properties(index, &raw, &lookup, &mut memo, &mut HashSet::new());
        draft.properties = resolved;
    }
    // A union branch's field is only present when that branch matches, so it
    // can never be claimed required in the shared flat schema.
    for draft in drafts.iter_mut() {
        for property in &mut draft.properties {
            if property.conditional {
                property.required = false;
            }
        }
    }
}

/// Resolve one schema's properties, returning the properties and whether a
/// flatten cycle was cut while computing them.
///
/// Tainted results are never memoized: their content depends on which nodes
/// happened to be on the `visiting` stack, so caching them would make later
/// resolutions order-dependent (for example `B` resolved while `A` was on the
/// stack would miss `C`'s fields that `A` can reach after the cycle is cut).
fn resolve_properties(
    index: usize,
    raw: &[Vec<PropertyInfo>],
    lookup: &HashMap<String, usize>,
    memo: &mut [Option<Vec<PropertyInfo>>],
    visiting: &mut HashSet<usize>,
) -> (Vec<PropertyInfo>, bool) {
    if let Some(resolved) = &memo[index] {
        return (resolved.clone(), false);
    }
    if !visiting.insert(index) {
        // Flatten cycle: drop the cyclic contribution rather than recurse.
        return (Vec::new(), true);
    }
    let mut out: Vec<PropertyInfo> = Vec::new();
    let mut tainted = false;
    // Direct fields win over inlined flattened fields.
    for property in raw[index].iter().filter(|property| !property.flattened) {
        push_unique_property(&mut out, property.clone());
    }
    for property in raw[index].iter().filter(|property| property.flattened) {
        let Some(target) = &property.flatten_target else {
            continue;
        };
        let Some(&target_index) = lookup.get(target) else {
            continue;
        };
        let (expanded, child_tainted) =
            resolve_properties(target_index, raw, lookup, memo, visiting);
        tainted |= child_tainted;
        for mut expanded_property in expanded {
            if property.conditional {
                expanded_property.conditional = true;
            }
            push_unique_property(&mut out, expanded_property);
        }
    }
    visiting.remove(&index);
    if !tainted {
        memo[index] = Some(out.clone());
    }
    (out, tainted)
}

fn push_unique_property(properties: &mut Vec<PropertyInfo>, property: PropertyInfo) {
    if properties
        .iter()
        .any(|existing| existing.name == property.name)
    {
        return;
    }
    properties.push(property);
}

/// Map a Rust type spelling to the core schema type model.
fn parse_type(type_text: &str) -> TypeInfo {
    let stripped = strip_comments(type_text, true);
    let trimmed = stripped.trim();
    let without_ref = strip_reference(trimmed);
    parse_type_inner(without_ref.trim())
}

/// Strip `&`, an optional lifetime, and `mut` from the front of a type.
fn strip_reference(mut text: &str) -> &str {
    loop {
        let Some(rest) = text.strip_prefix('&') else {
            return text;
        };
        text = rest.trim_start();
        if text.starts_with('\'') {
            let after_quote = &text[1..];
            let end = after_quote
                .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .unwrap_or(after_quote.len());
            text = after_quote[end..].trim_start();
        }
        if let Some(rest) = text.strip_prefix("mut") {
            let boundary = rest
                .chars()
                .next()
                .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
            if boundary {
                text = rest.trim_start();
            }
        }
    }
}

fn parse_type_inner(text: &str) -> TypeInfo {
    let text = strip_reference(text.trim()).trim();
    if text.is_empty() {
        return TypeInfo::new(SchemaType::Null);
    }
    if let Some(rest) = text.strip_prefix('[')
        && let Some(inner) = rest.strip_suffix(']')
    {
        let item_text = split_top_level(inner, ';')
            .first()
            .copied()
            .unwrap_or(inner);
        let item = parse_type_inner(item_text);
        let refs = item.type_refs.clone();
        return TypeInfo::new(SchemaType::Array)
            .with_refs(refs)
            .with_item(item);
    }
    if text.starts_with('(') && text.ends_with(')') {
        let inner = &text[1..text.len() - 1];
        if inner.trim().is_empty() {
            return TypeInfo::new(SchemaType::Null);
        }
        let parts: Vec<TypeInfo> = split_top_level(inner, ',')
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(parse_type_inner)
            .collect();
        let refs: Vec<String> = parts
            .iter()
            .flat_map(|part| part.type_refs.iter().cloned())
            .collect();
        return TypeInfo::new(SchemaType::Array)
            .with_refs(refs)
            .with_items(parts);
    }
    if let Some((base, args)) = split_generic(text) {
        let base_name = base.rsplit("::").next().unwrap_or(base).trim();
        match base_name {
            "Option" => return parse_type_inner(first_arg(args)).optional(),
            "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "LinkedList" | "BinaryHeap"
            | "ArrayVec" => {
                let item = parse_type_inner(first_arg(args));
                let refs = item.type_refs.clone();
                return TypeInfo::new(SchemaType::Array)
                    .with_refs(refs)
                    .with_item(item);
            }
            "HashMap" | "BTreeMap" | "IndexMap" | "Map" | "JsonMap" => {
                let refs: Vec<String> = split_top_level(args, ',')
                    .into_iter()
                    .flat_map(|arg| parse_type_inner(arg).type_refs)
                    .collect();
                return TypeInfo::new(SchemaType::Object).with_refs(refs);
            }
            "Box" | "Arc" | "Rc" | "Cell" | "RefCell" | "Mutex" | "RwLock" | "Pin" => {
                return parse_type_inner(first_arg(args));
            }
            "Cow" => {
                // `Cow<'a, T>`: the last top-level argument is the borrowed
                // type, which may itself be generic (`HashMap<String, u8>`).
                let last = split_top_level(args, ',').last().copied().unwrap_or(args);
                return parse_type_inner(last);
            }
            "DateTime" | "NaiveDate" | "NaiveDateTime" | "NaiveTime" => {
                return TypeInfo::new(SchemaType::String);
            }
            "Duration" => return TypeInfo::new(SchemaType::Object),
            "PhantomData" => return TypeInfo::new(SchemaType::Null),
            "Json" => {
                let refs = parse_type_inner(first_arg(args)).type_refs;
                return TypeInfo::new(SchemaType::Object).with_refs(refs);
            }
            _ => {
                let mut refs = vec![base_name.to_owned()];
                for arg in split_top_level(args, ',') {
                    refs.extend(parse_type_inner(arg).type_refs);
                }
                return TypeInfo::new(SchemaType::Object)
                    .named(base_name)
                    .with_refs(refs);
            }
        }
    }
    let base = text.rsplit("::").next().unwrap_or(text).trim();
    match base {
        "String" | "str" | "char" | "Uuid" | "Url" | "PathBuf" | "Path" | "IpAddr" | "Ipv4Addr"
        | "Ipv6Addr" | "DateTime" | "NaiveDate" | "NaiveDateTime" | "NaiveTime" => {
            TypeInfo::new(SchemaType::String)
        }
        // serde serializes `std::time::Duration` as `{ "secs": u64, "nanos": u32 }`.
        "Duration" => TypeInfo::new(SchemaType::Object),
        "bool" => TypeInfo::new(SchemaType::Boolean),
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128"
        | "isize" => TypeInfo::new(SchemaType::Integer),
        "f32" | "f64" => TypeInfo::new(SchemaType::Number),
        "Value" | "Object" | "Null" => TypeInfo::new(SchemaType::Object),
        _ => TypeInfo::new(SchemaType::Object).named(base),
    }
}

/// Split `Base<...>` into the base spelling and the outer argument list.
fn split_generic(text: &str) -> Option<(&str, &str)> {
    let open = text.find('<')?;
    if !text.ends_with('>') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'<' => depth += 1,
            b'>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (index == bytes.len() - 1)
                        .then(|| (&text[..open], &text[open + 1..index]));
                }
            }
            _ => {}
        }
    }
    None
}

fn first_arg(args: &str) -> &str {
    split_top_level(args, ',')
        .first()
        .copied()
        .unwrap_or(args)
        .trim()
}

/// Split on `separator` at bracket depth zero.
fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0isize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            byte if byte == separator as u8 && depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(text[start..].trim());
    parts
}

/// Find the end (comma or `limit`) of a field/type expression.
fn find_field_end(source: &str, start: usize, limit: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = start;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    while i < limit {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= limit {
            break;
        }
        match bytes[i] {
            b'<' => angle += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b',' if angle == 0 && paren == 0 && bracket == 0 && brace == 0 => return i,
            _ => {}
        }
        i = advance_char(source, i);
    }
    limit
}

/// Position of the first non-attribute, non-visibility token of a field.
fn field_type_start(source: &str, start: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = skip_trivia_until(source, start, end);
    loop {
        if i >= end {
            return end;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                i = skip_trivia_until(source, block.end, end);
                continue;
            }
            return i;
        }
        if is_ident_start(bytes[i]) {
            let ident_end = scan_ident_end(source, i);
            if &source[i..ident_end] == "pub" {
                let after = skip_trivia_until(source, ident_end, end);
                if bytes.get(after) == Some(&b'(')
                    && let Some(close) = find_matching_delim(source, after, b'(', b')')
                {
                    i = skip_trivia_until(source, close + 1, end);
                    continue;
                }
                i = skip_trivia_until(source, ident_end, end);
                continue;
            }
        }
        return i;
    }
}

/// Build a property from a field declaration.
fn build_property(
    rust_name: &str,
    ty: TypeInfo,
    serde: &SerdeAttrs,
    rename_all: Option<RenameRule>,
    default_all: bool,
    citation: Citation,
) -> PropertyInfo {
    let name = serde.rename.clone().unwrap_or_else(|| match rename_all {
        Some(rule) => rule.apply_to_field(rust_name),
        None => rust_name.to_owned(),
    });
    let required = !serde.default
        && !default_all
        && !ty.optional
        && serde.skip_serializing_if.is_none()
        && !serde.skip_serializing
        && !serde.skip_deserializing;
    // `Option<T>` allows null on the wire unless a skip would omit it
    // instead (one shared schema serves both directions, so a skip in either
    // direction is enough to make "null" not guaranteed).
    let nullable = ty.optional
        && serde.skip_serializing_if.is_none()
        && !serde.skip_serializing
        && !serde.skip_deserializing;
    PropertyInfo::direct(rust_name.to_owned(), name, &ty, required, citation)
        .with_nullable(nullable)
}

/// Parse named fields inside `open..close` (`{ ... }`).
fn parse_named_fields(
    source: &str,
    lines: &LineMap,
    rel: &str,
    open: usize,
    close: usize,
    rename_all: Option<RenameRule>,
    default_all: bool,
) -> Vec<PropertyInfo> {
    let bytes = source.as_bytes();
    let mut properties = Vec::new();
    let mut attrs: Vec<AttrBlock> = Vec::new();
    let mut attr_start: Option<usize> = None;
    let mut i = open + 1;
    while i < close {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= close {
            break;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                if attr_start.is_none() {
                    attr_start = Some(i);
                }
                i = block.end;
                attrs.push(block);
                continue;
            }
            i += 1;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let (ident_end, logical_name) = scan_logical_ident(source, i);
            if logical_name == "pub" {
                let after = skip_trivia_until(source, ident_end, close);
                if bytes.get(after) == Some(&b'(')
                    && let Some(group) = find_matching_delim(source, after, b'(', b')')
                {
                    i = group + 1;
                } else {
                    i = ident_end;
                }
                continue;
            }
            let rust_name = logical_name;
            let name_start = i;
            let after = skip_trivia_until(source, ident_end, close);
            if bytes.get(after) != Some(&b':') {
                attrs.clear();
                attr_start = None;
                i = ident_end;
                continue;
            }
            let field_end = find_field_end(source, after + 1, close);
            let type_text = &source[after + 1..field_end];
            let start = attr_start.unwrap_or(name_start);
            let citation_end = if field_end < close {
                field_end
            } else {
                close.saturating_sub(1)
            };
            let serde = collect_serde_attrs(source, &attrs);
            if !serde.skip {
                let ty = parse_type(type_text);
                let citation = property_citation(lines, rel, start, citation_end, name_start);
                if serde.flatten {
                    properties.push(PropertyInfo::flatten(rust_name, &ty, citation));
                } else {
                    properties.push(build_property(
                        &rust_name,
                        ty,
                        &serde,
                        rename_all,
                        default_all,
                        citation,
                    ));
                }
            }
            attrs.clear();
            attr_start = None;
            i = if field_end < close {
                field_end + 1
            } else {
                close
            };
            continue;
        }
        if !bytes[i].is_ascii_whitespace() {
            attrs.clear();
            attr_start = None;
        }
        i = advance_char(source, i);
    }
    properties
}

/// Result of scanning a tuple struct/newtype body.
struct TupleScan {
    properties: Vec<PropertyInfo>,
    types: Vec<TypeInfo>,
}

/// Parse tuple-struct fields inside `open..close` (`( ... )`).
fn parse_tuple_fields(
    source: &str,
    lines: &LineMap,
    rel: &str,
    open: usize,
    close: usize,
) -> TupleScan {
    let bytes = source.as_bytes();
    let mut properties = Vec::new();
    let mut types = Vec::new();
    let mut index = 0usize;
    let mut segment_start = open + 1;
    let mut i = open + 1;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    while i <= close {
        let at_end = i >= close;
        let is_separator =
            !at_end && bytes[i] == b',' && angle == 0 && paren == 0 && bracket == 0 && brace == 0;
        if at_end || is_separator {
            let type_start = field_type_start(source, segment_start, i);
            if type_start < i {
                let ty = parse_type(&source[type_start..i]);
                let citation = property_citation(
                    lines,
                    rel,
                    type_start,
                    i.saturating_sub(1).max(type_start),
                    type_start,
                );
                properties.push(build_property(
                    &index.to_string(),
                    ty.clone(),
                    &SerdeAttrs::default(),
                    None,
                    false,
                    citation,
                ));
                types.push(ty);
                index += 1;
            }
            segment_start = i + 1;
        } else {
            match bytes[i] {
                b'<' => angle += 1,
                b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                b'[' => bracket += 1,
                b']' => bracket = bracket.saturating_sub(1),
                b'{' => brace += 1,
                b'}' => brace = brace.saturating_sub(1),
                _ => {}
            }
        }
        i = advance_char(source, i);
    }
    TupleScan { properties, types }
}

/// Struct body shapes.
enum StructBody {
    Unit,
    Tuple { open: usize, close: usize },
    Named { open: usize, close: usize },
}

/// Locate a struct body starting after the struct name.
fn find_struct_body(source: &str, from: usize) -> Option<(StructBody, usize)> {
    let bytes = source.as_bytes();
    let mut i = from;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut seen_where = false;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' => angle += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'(' if angle == 0 && bracket == 0 && paren == 0 && !seen_where => {
                let close = find_matching_delim(source, i, b'(', b')')?;
                let semi = find_top_level_semi(source, close + 1)?;
                return Some((StructBody::Tuple { open: i, close }, semi + 1));
            }
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'{' if angle == 0 && bracket == 0 && paren == 0 => {
                let close = find_matching_delim(source, i, b'{', b'}')?;
                return Some((StructBody::Named { open: i, close }, close + 1));
            }
            b';' if angle == 0 && bracket == 0 && paren == 0 => {
                return Some((StructBody::Unit, i + 1));
            }
            _ => {}
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == "where" {
                seen_where = true;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    None
}

/// First `;` at bracket depth zero from `from`.
fn find_top_level_semi(source: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = from;
    let mut depth = 0isize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => depth -= 1,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => return Some(i),
            _ => {}
        }
        i = advance_char(source, i);
    }
    None
}

/// Build a declaration citation containing the item name and within the span
/// cap: attributes are preferred, but the window always keeps the name.
/// Citation for a property declaration: exact lines from `start` to `end`,
/// clamped so the identifier at `anchor` stays inside the span cap even when a
/// long attribute block precedes the field.
fn property_citation(
    lines: &LineMap,
    rel: &str,
    start: usize,
    end: usize,
    anchor: usize,
) -> Citation {
    let start_line = lines.line_index(start);
    let end_line = lines.line_index(end);
    let anchor_line = lines.line_index(anchor);
    let cap = MAX_SPAN_LINE_DIFF as usize;
    let start_line = start_line.max(anchor_line.saturating_sub(cap));
    lines.citation(rel, start_line, end_line)
}

fn declaration_citation(
    lines: &LineMap,
    rel: &str,
    attrs: &[AttrBlock],
    name_start: usize,
    header: usize,
) -> Citation {
    let name_line = lines.line_index(name_start);
    let header_line = lines.line_index(header);
    let attr_line = attrs
        .first()
        .map_or(name_line, |attr| lines.line_index(attr.start));
    let mut start = attr_line.min(name_line);
    let mut end = header_line.max(name_line);
    let cap = MAX_SPAN_LINE_DIFF as usize;
    if end - start > cap {
        end = end.min(name_line + cap);
        start = end.saturating_sub(cap);
    }
    lines.citation(rel, start, end)
}

struct ItemParse {
    schema: Option<SchemaDraft>,
    next: usize,
}

fn parse_struct_item(
    source: &str,
    lines: &LineMap,
    rel: &str,
    keyword: usize,
    attrs: &[AttrBlock],
) -> ItemParse {
    let bytes = source.as_bytes();
    let name_start = skip_trivia_until(source, keyword + "struct".len(), bytes.len());
    if name_start >= bytes.len() || !is_ident_start(bytes[name_start]) {
        return ItemParse {
            schema: None,
            next: keyword + "struct".len(),
        };
    }
    let (name_end, name) = scan_logical_ident(source, name_start);
    let Some((body, next)) = find_struct_body(source, name_end) else {
        return ItemParse {
            schema: None,
            next: name_end,
        };
    };
    let item_attrs = collect_item_attrs(source, attrs);
    if !item_attrs.derive_serde {
        return ItemParse { schema: None, next };
    }
    let (properties, shape) = match &body {
        StructBody::Named { open, close } => {
            let properties = parse_named_fields(
                source,
                lines,
                rel,
                *open,
                *close,
                item_attrs.serde.rename_all,
                item_attrs.serde.default,
            );
            if item_attrs.serde.transparent && properties.len() == 1 {
                let property = properties.into_iter().next().expect("one property");
                if let Some(target) = &property.type_name {
                    let ty = TypeInfo {
                        schema_type: property.schema_type,
                        optional: false,
                        items: property.item_type.into_iter().map(TypeInfo::new).collect(),
                        type_name: Some(target.clone()),
                        type_refs: property.type_refs.clone(),
                    };
                    (
                        vec![PropertyInfo::flatten(
                            "value".to_owned(),
                            &ty,
                            property.citation,
                        )],
                        SchemaShape::Reference(target.clone()),
                    )
                } else {
                    let ty = TypeInfo {
                        schema_type: property.schema_type,
                        optional: false,
                        items: property.item_type.into_iter().map(TypeInfo::new).collect(),
                        type_name: None,
                        type_refs: property.type_refs.clone(),
                    };
                    (Vec::new(), SchemaShape::Scalar(ty))
                }
            } else {
                (properties, SchemaShape::Object)
            }
        }
        StructBody::Tuple { open, close } => {
            let scan = parse_tuple_fields(source, lines, rel, *open, *close);
            match scan.types.as_slice() {
                [] => (Vec::new(), SchemaShape::Object),
                [single] => {
                    let shape = match &single.type_name {
                        Some(target) => SchemaShape::Reference(target.clone()),
                        None => SchemaShape::Scalar(single.clone()),
                    };
                    let properties = if single.type_name.is_some() {
                        let citation = scan
                            .properties
                            .first()
                            .map_or_else(|| lines.citation(rel, 0, 0), |p| p.citation.clone());
                        vec![PropertyInfo::flatten("0".to_owned(), single, citation)]
                    } else {
                        Vec::new()
                    };
                    (properties, shape)
                }
                _ => (scan.properties, SchemaShape::Array(scan.types)),
            }
        }
        StructBody::Unit => (Vec::new(), SchemaShape::Object),
    };
    let header = match body {
        StructBody::Named { open, .. } => open,
        StructBody::Tuple { close, .. } => close,
        StructBody::Unit => name_end,
    };
    ItemParse {
        schema: Some(SchemaDraft {
            name,
            citation: declaration_citation(lines, rel, attrs, name_start, header),
            properties,
            enum_values: Vec::new(),
            shape,
        }),
        next,
    }
}

/// Payload shape of an enum variant.
#[derive(Debug, Clone, PartialEq, Eq)]
enum VariantPayload {
    Unit,
    Newtype(TypeInfo),
    Tuple(Vec<TypeInfo>),
    Struct(Vec<PropertyInfo>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VariantInfo {
    rust_name: String,
    wire_name: String,
    citation: Citation,
    payload: VariantPayload,
    opaque: bool,
}

fn parse_enum_variants(
    source: &str,
    lines: &LineMap,
    rel: &str,
    open: usize,
    close: usize,
    container: &SerdeAttrs,
) -> (Vec<VariantInfo>, bool) {
    let bytes = source.as_bytes();
    let mut variants = Vec::new();
    // Whether all that stands between the braces was read.
    let mut complete = true;
    let mut attrs: Vec<AttrBlock> = Vec::new();
    let mut attr_start: Option<usize> = None;
    let mut i = open + 1;
    while i < close {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= close {
            break;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                if attr_start.is_none() {
                    attr_start = Some(i);
                }
                i = block.end;
                attrs.push(block);
                continue;
            }
            i += 1;
            continue;
        }
        if !is_ident_start(bytes[i]) {
            if !bytes[i].is_ascii_whitespace() {
                complete &= bytes[i] == b',';
                attrs.clear();
                attr_start = None;
            }
            i = advance_char(source, i);
            continue;
        }
        let name_start = i;
        let (name_end, rust_name) = scan_logical_ident(source, i);
        complete &= bytes.get(name_end).is_none_or(u8::is_ascii);
        let serde = collect_serde_attrs(source, &attrs);
        let after = skip_trivia_until(source, name_end, close);
        let mut payload = VariantPayload::Unit;
        let mut payload_end = name_end;
        let mut next = after;
        if bytes.get(after) == Some(&b'=') {
            let comma = find_field_end(source, after + 1, close);
            payload_end = comma.min(close.saturating_sub(1));
            next = if comma < close { comma + 1 } else { close };
        } else if bytes.get(after) == Some(&b'(') {
            if let Some(group_close) = find_matching_delim(source, after, b'(', b')') {
                let types = parse_tuple_payload(source, after + 1, group_close);
                payload = match types.as_slice() {
                    [single] => VariantPayload::Newtype(single.clone()),
                    _ => VariantPayload::Tuple(types),
                };
                payload_end = group_close;
                let comma = find_field_end(source, group_close + 1, close);
                next = if comma < close { comma + 1 } else { close };
            }
        } else if bytes.get(after) == Some(&b'{') {
            if let Some(group_close) = find_matching_delim(source, after, b'{', b'}') {
                let field_rule = serde.rename_all.or(container.rename_all_fields);
                payload = VariantPayload::Struct(parse_named_fields(
                    source,
                    lines,
                    rel,
                    after,
                    group_close,
                    field_rule,
                    serde.default,
                ));
                payload_end = group_close;
                let comma = find_field_end(source, group_close + 1, close);
                next = if comma < close { comma + 1 } else { close };
            }
        } else {
            let comma = find_field_end(source, after, close);
            next = if comma < close { comma + 1 } else { close };
        }
        if !serde.skip {
            let wire_name = serde
                .rename
                .clone()
                .unwrap_or_else(|| match container.rename_all {
                    Some(rule) => rule.apply_to_variant(&rust_name),
                    None => rust_name.clone(),
                });
            let start = attr_start.unwrap_or(name_start);
            variants.push(VariantInfo {
                rust_name,
                wire_name,
                citation: property_citation(lines, rel, start, payload_end, name_start),
                payload,
                opaque: serde.opaque,
            });
        }
        attrs.clear();
        attr_start = None;
        i = next.max(name_end);
    }
    (variants, complete)
}

/// Parse the types of a tuple-variant payload.
fn parse_tuple_payload(source: &str, start: usize, end: usize) -> Vec<TypeInfo> {
    let bytes = source.as_bytes();
    let mut types = Vec::new();
    let mut segment_start = start;
    let mut i = start;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    while i <= end {
        let at_end = i >= end;
        let is_separator =
            !at_end && bytes[i] == b',' && angle == 0 && paren == 0 && bracket == 0 && brace == 0;
        if at_end || is_separator {
            let type_start = field_type_start(source, segment_start, i);
            if type_start < i {
                types.push(parse_type(&source[type_start..i]));
            }
            segment_start = i + 1;
        } else {
            match bytes[i] {
                b'<' => angle += 1,
                b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                b'[' => bracket += 1,
                b']' => bracket = bracket.saturating_sub(1),
                b'{' => brace += 1,
                b'}' => brace = brace.saturating_sub(1),
                _ => {}
            }
        }
        i = advance_char(source, i);
    }
    types
}

fn payload_type(payload: &VariantPayload) -> TypeInfo {
    match payload {
        VariantPayload::Unit => TypeInfo::new(SchemaType::String),
        VariantPayload::Newtype(ty) => ty.clone(),
        VariantPayload::Tuple(_) => TypeInfo::new(SchemaType::Array),
        VariantPayload::Struct(_) => TypeInfo::new(SchemaType::Object),
    }
}

fn variant_property(variant: &VariantInfo, all_unit: bool) -> PropertyInfo {
    let ty = payload_type(&variant.payload);
    PropertyInfo {
        rust_name: variant.rust_name.clone(),
        name: variant.wire_name.clone(),
        schema_type: if all_unit {
            SchemaType::String
        } else {
            ty.schema_type
        },
        required: false,
        // A newtype variant's payload keeps its Option nullability; unit
        // variants are string discriminators with no payload.
        nullable: match &variant.payload {
            VariantPayload::Unit => None,
            _ => Some(ty.optional),
        },
        citation: variant.citation.clone(),
        item_type: ty.first_item().map(|item| item.schema_type),
        type_name: ty.type_name,
        type_refs: ty.type_refs,
        flattened: false,
        flatten_target: None,
        conditional: false,
    }
}

fn push_unique_name(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|existing| existing == name) {
        names.push(name.to_owned());
    }
}

/// Synthetic property for a serde `tag`/`content` discriminator key.
fn discriminator_property(
    name: &str,
    schema_type: SchemaType,
    required: bool,
    declaration: &Citation,
) -> PropertyInfo {
    PropertyInfo {
        rust_name: name.to_owned(),
        name: name.to_owned(),
        schema_type,
        required,
        nullable: None,
        citation: declaration.clone(),
        item_type: None,
        type_name: None,
        type_refs: Vec::new(),
        flattened: false,
        flatten_target: None,
        conditional: false,
    }
}

/// Every named type a variant payload can reference. The adjacent `content`
/// property carries the union because its shape depends on the tag.
fn variant_payload_refs(variant: &VariantInfo) -> Vec<String> {
    let mut refs = Vec::new();
    match &variant.payload {
        VariantPayload::Struct(fields) => {
            for field in fields {
                for name in &field.type_refs {
                    push_unique_name(&mut refs, name);
                }
                if let Some(name) = &field.type_name {
                    push_unique_name(&mut refs, name);
                }
            }
        }
        payload => {
            let ty = payload_type(payload);
            for name in &ty.type_refs {
                push_unique_name(&mut refs, name);
            }
            if let Some(name) = &ty.type_name {
                push_unique_name(&mut refs, name);
            }
        }
    }
    refs
}

/// Tagged enums: keep the discriminator, never invent variant-key properties.
///
/// Internally tagged enums inline their variant fields, marked conditional so
/// the flat schema can never require a field that only one tag carries.
fn tagged_enum_properties(
    container: &SerdeAttrs,
    tag: &str,
    variants: &[VariantInfo],
    declaration: &Citation,
) -> Vec<PropertyInfo> {
    let mut properties = vec![discriminator_property(
        tag,
        SchemaType::String,
        true,
        declaration,
    )];
    if let Some(content) = &container.content {
        let mut content_property =
            discriminator_property(content, SchemaType::Object, false, declaration);
        for variant in variants {
            for name in variant_payload_refs(variant) {
                push_unique_name(&mut content_property.type_refs, &name);
            }
        }
        properties.push(content_property);
        return properties;
    }
    for variant in variants {
        match &variant.payload {
            VariantPayload::Struct(fields) => {
                for field in fields {
                    let mut field = field.clone();
                    field.required = false;
                    field.conditional = true;
                    push_unique_property(&mut properties, field);
                }
            }
            VariantPayload::Newtype(ty) if ty.type_name.is_some() => {
                let mut flatten = PropertyInfo::flatten(
                    format!("{}::payload", variant.wire_name),
                    ty,
                    variant.citation.clone(),
                );
                flatten.conditional = true;
                properties.push(flatten);
            }
            _ => {}
        }
    }
    properties
}

/// Whether an enum has only unit variants in serde's default (externally tagged)
/// representation, where each is sent as its name.
fn is_unit_enum(container: &SerdeAttrs, variants: &[VariantInfo]) -> bool {
    container.tag.is_none()
        && !container.untagged
        && variants
            .iter()
            .all(|variant| matches!(variant.payload, VariantPayload::Unit))
}

fn unit_enum_values(variants: &[VariantInfo]) -> Vec<AdapterEnumValue> {
    let mut values: Vec<AdapterEnumValue> = Vec::new();
    for variant in variants {
        let value = EnumValue::Text(variant.wire_name.clone());
        if !values.iter().any(|existing| existing.value == value) {
            values.push(AdapterEnumValue {
                name: variant.rust_name.clone(),
                value,
                citation: variant.citation.clone(),
            });
        }
    }
    values
}

/// serde's default (externally tagged) representation: the variant name is the
/// wire key of its payload.
fn externally_tagged_enum_properties(variants: &[VariantInfo]) -> Vec<PropertyInfo> {
    let mut properties: Vec<PropertyInfo> = Vec::new();
    for variant in variants {
        let property = variant_property(variant, false);
        if !properties
            .iter()
            .any(|existing| existing.name == property.name)
        {
            properties.push(property);
        }
    }
    properties
}

/// `#[serde(untagged)]` has no wire discriminator: keep the Rust variant name
/// as the documented payload-shape inventory.
fn untagged_enum_properties(variants: &[VariantInfo]) -> Vec<PropertyInfo> {
    let all_unit = variants
        .iter()
        .all(|variant| matches!(variant.payload, VariantPayload::Unit));
    let mut properties: Vec<PropertyInfo> = Vec::new();
    for variant in variants {
        let mut property = variant_property(variant, all_unit);
        property.name = variant.rust_name.clone();
        if !properties
            .iter()
            .any(|existing| existing.name == property.name)
        {
            properties.push(property);
        }
    }
    properties
}

/// Project an enum into the shared-schema property map (see the module docs
/// for the tagging rules).
fn enum_properties(
    container: &SerdeAttrs,
    variants: &[VariantInfo],
    declaration: &Citation,
) -> Vec<PropertyInfo> {
    if let Some(tag) = &container.tag {
        return tagged_enum_properties(container, tag, variants, declaration);
    }
    if container.untagged {
        return untagged_enum_properties(variants);
    }
    externally_tagged_enum_properties(variants)
}

fn parse_enum_item(
    source: &str,
    lines: &LineMap,
    rel: &str,
    keyword: usize,
    attrs: &[AttrBlock],
) -> ItemParse {
    let bytes = source.as_bytes();
    let name_start = skip_trivia_until(source, keyword + "enum".len(), bytes.len());
    if name_start >= bytes.len() || !is_ident_start(bytes[name_start]) {
        return ItemParse {
            schema: None,
            next: keyword + "enum".len(),
        };
    }
    let (name_end, name) = scan_logical_ident(source, name_start);
    let mut i = name_end;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut body = None;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'<' => angle += 1,
            b'>' if !(i > 0 && bytes[i - 1] == b'-') => angle = angle.saturating_sub(1),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' if angle == 0 && paren == 0 && bracket == 0 => {
                if let Some(close) = find_matching_delim(source, i, b'{', b'}') {
                    body = Some((i, close));
                }
                break;
            }
            b';' if angle == 0 && paren == 0 && bracket == 0 => break,
            _ => {}
        }
        i = advance_char(source, i);
    }
    let Some((open, close)) = body else {
        return ItemParse {
            schema: None,
            next: name_end,
        };
    };
    let item_attrs = collect_item_attrs(source, attrs);
    let schema = if item_attrs.derive_serde {
        let (variants, complete) =
            parse_enum_variants(source, lines, rel, open, close, &item_attrs.serde);
        let citation = declaration_citation(lines, rel, attrs, name_start, open);
        // An enum of names is never an object, but its values are listed only
        // when they are certain.
        let names = is_unit_enum(&item_attrs.serde, &variants);
        let certain =
            complete && !item_attrs.serde.opaque && !variants.iter().any(|variant| variant.opaque);
        let enum_values = if names && certain {
            unit_enum_values(&variants)
        } else {
            Vec::new()
        };
        let properties = if names {
            Vec::new()
        } else {
            enum_properties(&item_attrs.serde, &variants, &citation)
        };
        Some(SchemaDraft {
            name,
            citation,
            properties,
            enum_values,
            shape: SchemaShape::Object,
        })
    } else {
        None
    };
    ItemParse {
        schema,
        next: close + 1,
    }
}

/// Scan one Rust file for serde-derived structs and enums.
fn scan_schema_items(source: &str, lines: &LineMap, rel: &str) -> Vec<SchemaDraft> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut attrs: Vec<AttrBlock> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                i = block.end;
                if !block.inner {
                    attrs.push(block);
                }
                continue;
            }
            attrs.clear();
            i += 1;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            // Macro invocation token trees are normally templates
            // (`quote! { ... }`, `json!(...)`): skip them so they cannot
            // produce phantom schemas. Item-defining macros in the documented
            // allowlist are transparent instead: their brace bodies contain
            // real items and are scanned normally.
            let word = &source[i..end];
            let bang = skip_trivia_until(source, end, bytes.len());
            if bytes.get(bang) == Some(&b'!') {
                let open = skip_trivia_until(source, bang + 1, bytes.len());
                if let Some(&delimiter) = bytes.get(open) {
                    if delimiter == b'{' && TRANSPARENT_ITEM_MACROS.contains(&word) {
                        attrs.clear();
                        i = open + 1;
                        continue;
                    }
                    let close_byte = match delimiter {
                        b'{' => Some(b'}'),
                        b'(' => Some(b')'),
                        b'[' => Some(b']'),
                        _ => None,
                    };
                    if let Some(close_byte) = close_byte
                        && let Some(close) =
                            find_matching_delim(source, open, delimiter, close_byte)
                    {
                        attrs.clear();
                        i = close + 1;
                        continue;
                    }
                }
            }
            match word {
                "pub" => {
                    let after = skip_trivia_until(source, end, bytes.len());
                    if bytes.get(after) == Some(&b'(')
                        && let Some(close) = find_matching_delim(source, after, b'(', b')')
                    {
                        i = close + 1;
                    } else {
                        i = end;
                    }
                    continue;
                }
                "struct" => {
                    let parsed = parse_struct_item(source, lines, rel, i, &attrs);
                    if let Some(schema) = parsed.schema {
                        out.push(schema);
                    }
                    i = parsed.next;
                    attrs.clear();
                    continue;
                }
                "enum" => {
                    let parsed = parse_enum_item(source, lines, rel, i, &attrs);
                    if let Some(schema) = parsed.schema {
                        out.push(schema);
                    }
                    i = parsed.next;
                    attrs.clear();
                    continue;
                }
                "macro_rules" => {
                    let bang = skip_trivia_until(source, end, bytes.len());
                    if bytes.get(bang) == Some(&b'!') {
                        let name_end = scan_ident_end(
                            source,
                            skip_trivia_until(source, bang + 1, bytes.len()),
                        );
                        let open = skip_trivia_until(source, name_end, bytes.len());
                        if let Some(&delimiter) = bytes.get(open) {
                            let close_byte = match delimiter {
                                b'{' => Some(b'}'),
                                b'(' => Some(b')'),
                                b'[' => Some(b']'),
                                _ => None,
                            };
                            if let Some(close_byte) = close_byte
                                && let Some(close) =
                                    find_matching_delim(source, open, delimiter, close_byte)
                            {
                                attrs.clear();
                                i = close + 1;
                                continue;
                            }
                        }
                    }
                    attrs.clear();
                    i = end;
                    continue;
                }
                "fn" | "impl" | "trait" | "use" | "mod" | "const" | "static" | "type" | "union"
                | "extern" | "crate" | "async" | "unsafe" | "where" | "let" | "macro" => {
                    attrs.clear();
                    i = end;
                    continue;
                }
                _ => {
                    attrs.clear();
                    i = end;
                    continue;
                }
            }
        }
        if matches!(bytes[i], b';' | b'{' | b'}') {
            attrs.clear();
        }
        i = advance_char(source, i);
    }
    out
}

// ---------------------------------------------------------------------------
// Lexical helpers: comments, strings, raw strings, char literals
// ---------------------------------------------------------------------------

fn advance_char(source: &str, index: usize) -> usize {
    index + source[index..].chars().next().map_or(1, char::len_utf8)
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn scan_ident_end(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    end
}

/// Scan a Rust identifier, unwrapping raw identifiers (`r#type` -> `type`).
/// Returns the end offset and the logical name.
fn scan_logical_ident(source: &str, start: usize) -> (usize, String) {
    let bytes = source.as_bytes();
    let end = scan_ident_end(source, start);
    if &source[start..end] == "r" && bytes.get(end) == Some(&b'#') {
        let raw_start = end + 1;
        if raw_start < bytes.len() && is_ident_start(bytes[raw_start]) {
            let raw_end = scan_ident_end(source, raw_start);
            return (raw_end, source[raw_start..raw_end].to_owned());
        }
    }
    (end, source[start..end].to_owned())
}

fn skip_noncode_at(source: &str, index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if index >= bytes.len() {
        return None;
    }
    if bytes[index] == b'/' {
        if bytes.get(index + 1) == Some(&b'/') {
            return Some(skip_line_comment(source, index));
        }
        if bytes.get(index + 1) == Some(&b'*') {
            return Some(skip_block_comment(source, index));
        }
    }
    if let Some((_, _, after)) = raw_string_bounds(source, index, bytes.len()) {
        return Some(after);
    }
    if bytes[index] == b'"' {
        return Some(skip_normal_string(source, index));
    }
    if (bytes[index] == b'b' || bytes[index] == b'c') && bytes.get(index + 1) == Some(&b'"') {
        return Some(skip_normal_string(source, index + 1));
    }
    if bytes[index] == b'\'' {
        return rust_char_literal_end(source, index);
    }
    None
}

fn skip_line_comment(source: &str, index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = index + 2;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn skip_block_comment(source: &str, index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = index;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            i += 2;
            if depth == 0 {
                return i;
            }
            continue;
        }
        i = advance_char(source, i);
    }
    bytes.len()
}

fn skip_normal_string(source: &str, quote_index: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = quote_index + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i = advance_char(source, i);
            }
            continue;
        }
        if bytes[i] == b'"' {
            return i + 1;
        }
        i = advance_char(source, i);
    }
    bytes.len()
}

fn raw_string_bounds(source: &str, pos: usize, limit: usize) -> Option<(usize, usize, usize)> {
    let bytes = source.as_bytes();
    if pos >= limit {
        return None;
    }
    let r_pos = match bytes[pos] {
        b'r' => pos,
        b'b' | b'c' if bytes.get(pos + 1) == Some(&b'r') => pos + 1,
        _ => return None,
    };
    if r_pos >= limit {
        return None;
    }
    let mut q = r_pos + 1;
    let mut hashes = 0usize;
    while q < limit && bytes[q] == b'#' {
        hashes += 1;
        q += 1;
    }
    if q >= limit || bytes[q] != b'"' {
        return None;
    }
    let content_start = q + 1;
    let mut j = content_start;
    while j < limit {
        if bytes[j] == b'"' {
            let mut k = j + 1;
            let mut matched = 0usize;
            while matched < hashes && k < limit && bytes.get(k) == Some(&b'#') {
                matched += 1;
                k += 1;
            }
            if matched == hashes {
                return Some((content_start, j, k));
            }
        }
        j = advance_char(source, j);
    }
    None
}

fn rust_char_literal_end(source: &str, quote_index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = quote_index + 1;
    let first = *bytes.get(i)?;
    if first == b'\'' || first == b'\n' {
        return None;
    }
    if first == b'\\' {
        i += 1;
        let escape = *bytes.get(i)?;
        match escape {
            b'u' => {
                i += 1;
                if bytes.get(i) != Some(&b'{') {
                    return None;
                }
                i += 1;
                while i < bytes.len() && bytes[i] != b'}' {
                    if bytes[i] == b'\n' || bytes[i] == b'\'' {
                        return None;
                    }
                    i += 1;
                }
                if bytes.get(i) != Some(&b'}') {
                    return None;
                }
                i += 1;
            }
            b'x' => {
                i += 1;
                for _ in 0..2 {
                    let byte = *bytes.get(i)?;
                    if !byte.is_ascii_hexdigit() {
                        return None;
                    }
                    i += 1;
                }
            }
            _ => {
                i = advance_char(source, i);
            }
        }
    } else {
        i = advance_char(source, i);
    }
    if bytes.get(i) == Some(&b'\'') {
        Some(i + 1)
    } else {
        None
    }
}

fn skip_trivia_until(source: &str, mut index: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    while index < end {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < end {
            if bytes[index + 1] == b'/' {
                index = skip_line_comment(source, index).min(end);
                continue;
            }
            if bytes[index + 1] == b'*' {
                index = skip_block_comment(source, index).min(end);
                continue;
            }
        }
        break;
    }
    index
}

fn find_matching_delim(source: &str, open: usize, open_byte: u8, close_byte: u8) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(open) != Some(&open_byte) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == open_byte {
            depth += 1;
        } else if bytes[i] == close_byte {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i = advance_char(source, i);
    }
    None
}

fn parse_string_literal_at(source: &str, pos: usize, limit: usize) -> Option<(String, usize)> {
    let bytes = source.as_bytes();
    if pos >= limit {
        return None;
    }
    if let Some((content_start, content_end, after)) = raw_string_bounds(source, pos, limit) {
        return Some((source[content_start..content_end].to_owned(), after));
    }
    let quote_index = if bytes[pos] == b'"' {
        pos
    } else if (bytes[pos] == b'b' || bytes[pos] == b'c') && bytes.get(pos + 1) == Some(&b'"') {
        pos + 1
    } else {
        return None;
    };
    let mut out = String::new();
    let mut i = quote_index + 1;
    while i < limit {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if i >= limit {
                    return None;
                }
                match bytes[i] {
                    b'"' => {
                        out.push('"');
                        i += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        i += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        i += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        i += 1;
                    }
                    b't' => {
                        out.push('\t');
                        i += 1;
                    }
                    b'0' => {
                        out.push('\0');
                        i += 1;
                    }
                    b'\n' => {
                        i += 1;
                        while i < limit && (bytes[i] == b' ' || bytes[i] == b'\t') {
                            i += 1;
                        }
                    }
                    b'u' => {
                        if bytes.get(i + 1) != Some(&b'{') {
                            return None;
                        }
                        i += 2;
                        let mut value = 0u32;
                        let mut digits = 0usize;
                        while i < limit && bytes[i] != b'}' {
                            let digit = hex_digit(bytes[i])?;
                            value = value.checked_mul(16)?.checked_add(u32::from(digit))?;
                            digits += 1;
                            i += 1;
                        }
                        if i >= limit || digits == 0 {
                            return None;
                        }
                        out.push(char::from_u32(value)?);
                        i += 1;
                    }
                    b'x' => {
                        let high = *bytes.get(i + 1)?;
                        let low = *bytes.get(i + 2)?;
                        if i + 2 >= limit {
                            return None;
                        }
                        let value = hex_digit(high)? * 16 + hex_digit(low)?;
                        out.push(char::from_u32(u32::from(value))?);
                        i += 3;
                    }
                    _ => {
                        let next = advance_char(source, i);
                        out.push_str(&source[i..next]);
                        i = next;
                    }
                }
            }
            b'"' => return Some((out, i + 1)),
            _ => {
                let next = advance_char(source, i);
                out.push_str(&source[i..next]);
                i = next;
            }
        }
    }
    None
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn starts_with_keyword(source: &str, start: usize, end: usize, keyword: &str) -> bool {
    let keyword_end = start + keyword.len();
    if keyword_end > end {
        return false;
    }
    source.get(start..keyword_end) == Some(keyword)
        && (keyword_end == end
            || !source
                .as_bytes()
                .get(keyword_end)
                .is_some_and(|byte| is_ident_continue(*byte)))
}

fn contains_code_identifier(source: &str, target: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            if &source[i..end] == target {
                return true;
            }
            i = end;
            continue;
        }
        i = advance_char(source, i);
    }
    false
}

fn contains_code_substring(source: &str, needle: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if source[i..].starts_with(needle) {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}

fn contains_code_path(source: &str, segments: &[&str]) -> bool {
    let Some(first_segment) = segments.first() else {
        return false;
    };
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut matched = 0usize;
    let mut need_sep = false;
    while i < bytes.len() {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if need_sep {
            if bytes[i] == b':' && bytes.get(i + 1) == Some(&b':') {
                i += 2;
                need_sep = false;
                continue;
            }
            matched = 0;
            need_sep = false;
        }
        if is_ident_start(bytes[i]) {
            let end = scan_ident_end(source, i);
            let ident = &source[i..end];
            if ident == segments[matched] {
                matched += 1;
            } else if ident == *first_segment {
                matched = 1;
            } else {
                matched = 0;
            }
            if matched == segments.len() {
                return true;
            }
            if matched > 0 {
                need_sep = true;
            }
            i = end;
            continue;
        }
        matched = 0;
        need_sep = false;
        i = advance_char(source, i);
    }
    false
}

fn contains_outside_comments(source: &str, needle: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            if bytes.get(i + 1) == Some(&b'/') {
                i = skip_line_comment(source, i);
                continue;
            }
            if bytes.get(i + 1) == Some(&b'*') {
                i = skip_block_comment(source, i);
                continue;
            }
        }
        if source[i..].starts_with(needle) {
            return true;
        }
        i = advance_char(source, i);
    }
    false
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::tempdir;

    use super::*;
    use crate::core::discovery::DiscoverySource;
    use crate::core::evidence::ElementKind;
    use crate::core::fragment::{Citation, SourceKind};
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
        RustAxumAdapter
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
                    .map(|r| format!("{} {}", r.method.as_str(), r.path))
                    .collect();
                panic!("missing route {} {path}; found {found:?}", method.as_str())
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

    fn route_pairs(discovery: &AdapterDiscovery) -> Vec<(Method, String)> {
        let mut pairs: Vec<(Method, String)> = discovery
            .routes
            .iter()
            .map(|route| (route.method, route.path.clone()))
            .collect();
        pairs.sort_by_key(|(method, path)| (method.rank(), path.clone()));
        pairs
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
                    .map(|e| format!("{} {} ({})", e.method.as_str(), e.path, e.reason))
                    .collect();
                panic!(
                    "missing exclusion {} {path}; found {found:?}",
                    method.as_str()
                )
            })
    }

    fn assert_operation_citation_passes_gate(repo: &Path, route: &AdapterRoute) {
        let reader = CitationReader::new(repo).expect("citation reader");
        let rules = AnchorRules::empty();
        let citation = crate::io::citation_reader::Citation {
            file: route.operation_citation.file.clone(),
            start_line: route.operation_citation.start_line,
            end_line: route.operation_citation.end_line,
            snippet: route.operation_citation.snippet.clone(),
        };
        let request = ElementRequest::new(
            route.task_id(),
            ElementKind::Operation,
            "/paths",
            SourceKind::LlmDraft,
            citation,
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

    #[test]
    fn detect_finds_axum_dependency_or_router_usage() {
        let (_dir, empty) = write_repo(&[("README.md", "nothing here")]);
        assert!(!RustAxumAdapter.detect(&empty));

        let (_dir, cargo_repo) = write_repo(&[(
            "Cargo.toml",
            "[package]\nname = \"x\"\n\n[dependencies]\naxum = { version = \"0.8\" }\n",
        )]);
        assert!(RustAxumAdapter.detect(&cargo_repo));

        let (_dir, nested_cargo) =
            write_repo(&[("sim/Cargo.toml", "[dependencies]\naxum = \"0.8\"\n")]);
        assert!(RustAxumAdapter.detect(&nested_cargo));

        let (_dir, workspace_dep) =
            write_repo(&[("Cargo.toml", "[workspace.dependencies]\naxum = \"0.8\"\n")]);
        assert!(RustAxumAdapter.detect(&workspace_dep));

        let (_dir, dotted_dep) =
            write_repo(&[("sim/Cargo.toml", "[dependencies]\naxum.workspace = true\n")]);
        assert!(RustAxumAdapter.detect(&dotted_dep));

        let (_dir, rs_repo) = write_repo(&[(
            "src/main.rs",
            "use axum::{Router, routing::get};\nfn router() -> Router { Router::new().route(\"/x\", get(h)) }\n",
        )]);
        assert!(RustAxumAdapter.detect(&rs_repo));

        let (_dir, axum_path_repo) = write_repo(&[(
            "src/main.rs",
            "fn route() -> axum::Router { axum::Router::new() }\n",
        )]);
        assert!(RustAxumAdapter.detect(&axum_path_repo));

        let (_dir, non_axum) = write_repo(&[
            ("Cargo.toml", "[dependencies]\nserde = \"1\"\n"),
            ("src/lib.rs", "pub fn helper() -> u32 { 1 }\n"),
        ]);
        assert!(!RustAxumAdapter.detect(&non_axum));

        // Dependency-key false positives: exact key `axum` only.
        let (_dir, my_axum) = write_repo(&[(
            "Cargo.toml",
            "[dependencies]\nmy_axum = \"0.8\"\naxum_extra = \"0.1\"\n",
        )]);
        assert!(!RustAxumAdapter.detect(&my_axum));
        let (_dir, my_axum_table) =
            write_repo(&[("Cargo.toml", "[dependencies.my_axum]\nversion = \"0.8\"\n")]);
        assert!(!RustAxumAdapter.detect(&my_axum_table));

        // Identifier-boundary false positives in Rust source.
        let (_dir, axum_extra) = write_repo(&[(
            "src/main.rs",
            "use axum_extra::Router;\nfn f() { my_axum::routing::get(h); }\n",
        )]);
        assert!(!RustAxumAdapter.detect(&axum_extra));
        let (_dir, commented_use) =
            write_repo(&[("src/main.rs", "// use axum::Router;\nfn f() {}\n")]);
        assert!(!RustAxumAdapter.detect(&commented_use));

        // Bounded/skipped directories: vendor, node_modules, hidden, target,
        // and trees beyond the depth cap are not probed.
        let (_dir, vendor) = write_repo(&[(
            "vendor/crate/Cargo.toml",
            "[dependencies]\naxum = \"0.8\"\n",
        )]);
        assert!(!RustAxumAdapter.detect(&vendor));
        let (_dir, node_modules) = write_repo(&[(
            "node_modules/pkg/Cargo.toml",
            "[dependencies]\naxum = \"0.8\"\n",
        )]);
        assert!(!RustAxumAdapter.detect(&node_modules));
        let (_dir, git_dir) =
            write_repo(&[(".git/crate/Cargo.toml", "[dependencies]\naxum = \"0.8\"\n")]);
        assert!(!RustAxumAdapter.detect(&git_dir));
        let mut deep = "deep".to_owned();
        for _ in 0..=MAX_DETECT_DEPTH {
            deep.push_str("/d");
        }
        deep.push_str("/Cargo.toml");
        let (_dir, too_deep) = write_repo(&[(&deep, "[dependencies]\naxum = \"0.8\"\n")]);
        assert!(!RustAxumAdapter.detect(&too_deep));
    }

    #[test]
    fn detect_bounds_number_of_source_files_read() {
        let dir = tempdir().expect("tempdir");
        for index in 0..MAX_DETECT_FILES {
            let name = format!("a{index:04}.rs");
            fs::write(dir.path().join(name), "pub fn helper() {}\n").expect("write file");
        }
        fs::write(dir.path().join("zzzz_axum.rs"), "use axum::Router;\n").expect("write axum file");
        assert!(!RustAxumAdapter.detect(dir.path()));
    }

    #[test]
    fn scanner_handles_multiline_chained_nested_raw_strings_and_comments() {
        let source = r##"use axum::{Router, routing::{delete, get, post}};

fn build() -> Router {
    let _ = Router::new()
        .route("/api/runs", get(get_runs).post(post_run))
        .route(
            "/api/operator/presets/{name}",
            delete(delete_operator_preset),
        )
        .route(
            "/api/chain",
            get(chain_get)
                .post(chain_post)
                .patch(chain_patch),
        )
        .route(
            "/api/complex",
            get(complex_handler).post(
                // comment with ) and .route("/fake", get(fake))
                handler_with(/* ) */ "string ) .route(\"/fake\"", raw(r#" ) .route("/fake2") "#)),
            ),
        )
        .route(r#"/api/raw"#, get(raw_handler))
        .route("/api/comment", get(comment_handler) /* .route("/fake3", get(x)) */)
        .route("/api/not-route", axum::routing::get(routing_handler));
}
// .route("/in-comment", get(fake))
const _: &str = ".route(\"/in-string\", get(fake))";
macro_rules! template {
    () => {
        Router::new().route("/api/macro-template", get(macro_handler))
    };
}

async fn get_runs() {}
async fn post_run(
    State(st): State<AppState>,
    Json(req): Json<CreateRunRequest>,
) -> Result<Json<RunSummary>, ApiError> {
    let _ = (st, req);
    todo!()
}
async fn delete_operator_preset(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Json<serde_json::Value> {
    let _ = (st, name);
    todo!()
}
async fn chain_get() {}
async fn chain_post() {}
async fn chain_patch() {}
async fn complex_handler() {}
fn handler_with(_: &str, _: &str) {}
fn raw(_: &str) {}
async fn raw_handler() {}
async fn comment_handler() {}
async fn routing_handler() {}
"##;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);

        // `r#"/api/raw"#` is discovered but cannot anchor through the
        // fail-closed comment stripper, so it is reported as an exclusion.
        let raw_exclusion = find_exclusion(&discovery, Method::Get, "/api/raw");
        assert_eq!(raw_exclusion.reason, REASON_OPERATION_ANCHOR_UNAVAILABLE);

        // The complex handler argument contains a hashed raw string
        // (`raw(r#"..."#)`), which the fail-closed stripper cuts at `#`: the
        // route declaration can never be balanced for the anchor, so both
        // operations are reported instead of being emitted doomed.
        for method in [Method::Get, Method::Post] {
            let complex_exclusion = find_exclusion(&discovery, method, "/api/complex");
            assert_eq!(
                complex_exclusion.reason,
                REASON_OPERATION_ANCHOR_UNAVAILABLE
            );
        }

        let pairs = route_pairs(&discovery);
        let expected = vec![
            (Method::Get, "/api/chain".to_owned()),
            (Method::Get, "/api/comment".to_owned()),
            (Method::Get, "/api/not-route".to_owned()),
            (Method::Get, "/api/runs".to_owned()),
            (Method::Post, "/api/chain".to_owned()),
            (Method::Post, "/api/runs".to_owned()),
            (Method::Patch, "/api/chain".to_owned()),
            (Method::Delete, "/api/operator/presets/{name}".to_owned()),
        ];
        assert_eq!(pairs, expected);

        // No fake routes from strings, comments or macro templates.
        for route in &discovery.routes {
            assert!(!route.path.starts_with("/fake"), "{route:?}");
            assert_ne!(route.path, "/in-comment");
            assert_ne!(route.path, "/api/macro-template");
            assert_ne!(route.path, "/in-string");
        }

        // Every citation points at exact source lines within the span cap.
        for route in &discovery.routes {
            assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
            assert_citation_matches(&repo, &route.operation_citation);
            assert_citation_matches(&repo, &route.handler_citation);
        }

        // Chained methods share the route declaration citation.
        let get_runs = find_route(&discovery, Method::Get, "/api/runs");
        let post_run = find_route(&discovery, Method::Post, "/api/runs");
        assert_eq!(get_runs.operation_citation, post_run.operation_citation);
        assert!(
            get_runs
                .operation_citation
                .snippet
                .contains(".route(\"/api/runs\", get(get_runs).post(post_run))")
        );
        assert!(
            post_run
                .handler_citation
                .snippet
                .contains("async fn post_run(")
        );
        assert!(
            post_run
                .handler_citation
                .snippet
                .contains("Json(req): Json<CreateRunRequest>")
        );

        // Multiline route cites its full declaration span.
        let delete = find_route(&discovery, Method::Delete, "/api/operator/presets/{name}");
        assert!(
            delete
                .operation_citation
                .snippet
                .contains("\"/api/operator/presets/{name}\"")
        );
        assert!(
            delete
                .operation_citation
                .snippet
                .contains("delete(delete_operator_preset)")
        );
        assert_eq_line_diff(&delete.operation_citation, 3);
        assert!(
            delete
                .handler_citation
                .snippet
                .contains("async fn delete_operator_preset(")
        );

        // Non-hashed raw-string paths still resolve handler citations.
        let not_route = find_route(&discovery, Method::Get, "/api/not-route");
        assert!(
            not_route
                .handler_citation
                .snippet
                .contains("async fn routing_handler()")
        );
    }

    fn assert_eq_line_diff(citation: &Citation, expected_diff: u32) {
        assert_eq!(citation.end_line - citation.start_line, expected_diff);
    }

    #[test]
    fn citation_gate_accepts_normal_routes_and_long_routes_fail_closed() {
        let normal_source = "\
use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route(\"/api/normal\", get(normal_handler))
}
async fn normal_handler() {}
";
        let (_dir, repo) = write_repo(&[("src/server.rs", normal_source)]);
        let discovery = discover(&repo, &[]);
        let normal = find_route(&discovery, Method::Get, "/api/normal");
        assert_citation_matches(&repo, &normal.operation_citation);
        assert_operation_citation_passes_gate(&repo, normal);

        // Methods are far from the path line, so no <=16-line window can
        // include both path and method: fail closed with an exclusion.
        let mut route = String::from(
            "use axum::{Router, routing::get};\nfn build() -> Router {\n    Router::new()\n        .route(\n            \"/api/long\",\n",
        );
        for n in 0..20 {
            route.push_str(&format!("            // filler line {n}\n"));
        }
        route.push_str(
            "            get(long_handler).post(long_handler),\n        )\n}\nasync fn long_handler() {}\n",
        );
        // Methods near the path, but filler lines before the closing paren
        // still push the complete declaration past the span cap.
        route.push_str(
            "\nfn build_other() -> Router {\n    Router::new().route(\n        \"/api/long2\",\n        get(long_handler),\n",
        );
        for n in 0..20 {
            route.push_str(&format!("        // trailing filler {n}\n"));
        }
        route.push_str("    )\n}\n");
        let (_dir, repo) = write_repo(&[("src/server.rs", &route)]);
        let discovery = discover(&repo, &[]);

        assert!(
            discovery
                .routes
                .iter()
                .all(|route| route.path != "/api/long" && route.path != "/api/long2")
        );
        for path in ["/api/long", "/api/long2"] {
            let exclusion = find_exclusion(&discovery, Method::Get, path);
            assert_eq!(exclusion.reason, REASON_OPERATION_SPAN_CAP);
        }
        let post_exclusion = find_exclusion(&discovery, Method::Post, "/api/long");
        assert_eq!(post_exclusion.reason, REASON_OPERATION_SPAN_CAP);
        // The unanchorable path+method window is indeed rejected by the gate.
        assert!(!operation_anchor_matches(
            "            \"/api/long2\",\n        get(long_handler),",
            "GET",
            "/api/long2"
        ));
    }

    #[test]
    fn transport_classification_covers_http_sse_websocket_and_fallbacks() {
        let source = r#"use axum::response::sse::Sse;
use axum::extract::ws::WebSocketUpgrade;

fn build() -> Router {
    Router::new()
        .route("/api/events", get(sse_handler))
        .route("/api/events2", get(ndjson_handler))
        .route("/ws/live", get(ws_handler))
        .route("/ws/contextual", get(contextual_ws_handler))
        .route("/api/plain", get(plain_handler))
        .route("/api/ws-var", get(status_handler))
        .route("/api/inline-sse", get(|| async { Sse::new(stream()) }))
        .route(
            "/api/inline-ws",
            get(move |ws: WebSocketUpgrade| async move { ws.on_upgrade(|_| async {}) }),
        )
        .fallback(static_fallback)
}

async fn sse_handler() -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
    Sse::new(todo!())
}

async fn ndjson_handler() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))], "")
}

async fn ws_handler(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|_| async {})
}

async fn contextual_ws_handler(_: axum::extract::ws::Message) {}

async fn plain_handler() -> Json<Value> {
    // Sse<...> and WebSocketUpgrade in comments do not classify.
    Json(json!({}))
}

async fn status_handler(ws: String) -> Json<Value> {
    let _ = ws;
    Json(json!({}))
}

async fn static_fallback() -> Response {
    todo!()
}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);

        let sse = find_route(&discovery, Method::Get, "/api/events");
        assert_eq!(sse.transport, Transport::Sse);
        assert!(
            sse.handler_citation
                .snippet
                .contains("async fn sse_handler(")
        );
        assert_citation_matches(&repo, &sse.handler_citation);

        let ndjson = find_route(&discovery, Method::Get, "/api/events2");
        assert_eq!(ndjson.transport, Transport::Sse);
        assert!(
            ndjson
                .handler_citation
                .snippet
                .contains("async fn ndjson_handler(")
        );

        let ws = find_route(&discovery, Method::Get, "/ws/live");
        assert_eq!(ws.transport, Transport::Websocket);
        assert!(ws.handler_citation.snippet.contains("async fn ws_handler("));

        let contextual_ws = find_route(&discovery, Method::Get, "/ws/contextual");
        assert_eq!(contextual_ws.transport, Transport::Websocket);

        let plain = find_route(&discovery, Method::Get, "/api/plain");
        assert_eq!(plain.transport, Transport::Http);
        assert!(
            plain
                .handler_citation
                .snippet
                .contains("async fn plain_handler(")
        );

        // A bare `ws` parameter/local is not a WebSocket signal.
        let ws_var = find_route(&discovery, Method::Get, "/api/ws-var");
        assert_eq!(ws_var.transport, Transport::Http);
        assert!(
            ws_var
                .handler_citation
                .snippet
                .contains("async fn status_handler(")
        );

        let inline_sse = find_route(&discovery, Method::Get, "/api/inline-sse");
        assert_eq!(inline_sse.transport, Transport::Sse);
        assert_eq!(inline_sse.handler_citation, inline_sse.operation_citation);

        let inline_ws = find_route(&discovery, Method::Get, "/api/inline-ws");
        assert_eq!(inline_ws.transport, Transport::Websocket);

        let fallback = find_route(&discovery, Method::Get, FALLBACK_PATH);
        assert_eq!(fallback.transport, Transport::StaticFallback);
        assert!(
            fallback
                .operation_citation
                .snippet
                .contains(".fallback(static_fallback)")
        );
        assert!(
            fallback
                .handler_citation
                .snippet
                .contains("async fn static_fallback(")
        );
        assert_citation_matches(&repo, &fallback.operation_citation);
        assert_citation_matches(&repo, &fallback.handler_citation);
        assert_operation_citation_passes_gate(&repo, fallback);
    }

    #[test]
    fn unsupported_route_forms_emit_exclusions_and_fallback_service_routes() {
        let source = r#"use axum::{Router, routing::{get, post}};
fn build() -> Router {
    let method_router = get(get_item).post(post_item);
    Router::new()
        .route("/api/ok", get(ok))
        .route("/api/service", serve_service())
        .route("/api/var", method_router)
        .route("/api/unknown", unknown_router)
        .route_service("/operator", ServeFile::new("operator.html"))
        .fallback_service(serve_dir())
}
async fn ok() {}
async fn get_item() {}
async fn post_item() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);

        assert_eq!(
            route_pairs(&discovery),
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/api/ok".to_owned()),
            ]
        );

        let route_service = find_exclusion(&discovery, Method::Get, "/operator");
        assert_eq!(route_service.reason, REASON_ROUTE_SERVICE);

        let service_router = find_exclusion(&discovery, Method::Get, "/api/service");
        assert_eq!(service_router.reason, REASON_UNRESOLVED_METHOD_ROUTER);

        let unknown_router = find_exclusion(&discovery, Method::Get, "/api/unknown");
        assert_eq!(unknown_router.reason, REASON_UNRESOLVED_METHOD_ROUTER);

        let get_var = find_exclusion(&discovery, Method::Get, "/api/var");
        assert_eq!(get_var.reason, REASON_METHOD_ROUTER_VARIABLE);
        let post_var = find_exclusion(&discovery, Method::Post, "/api/var");
        assert_eq!(post_var.reason, REASON_METHOD_ROUTER_VARIABLE);

        let fallback = find_route(&discovery, Method::Get, FALLBACK_PATH);
        assert_eq!(fallback.transport, Transport::StaticFallback);
        assert!(
            fallback
                .operation_citation
                .snippet
                .contains(".fallback_service(serve_dir())")
        );
        assert_eq!(fallback.handler_citation, fallback.operation_citation);
        assert_citation_matches(&repo, &fallback.operation_citation);
        assert_operation_citation_passes_gate(&repo, fallback);
    }

    #[test]
    fn const_path_operation_citation_passes_gate() {
        let source = r#"const MCP_PATH: &str = "/mcp";
fn router() -> Router {
    Router::new().route(MCP_PATH, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&discovery),
            vec![(Method::Get, "/mcp".to_owned())]
        );
        let route = discovery
            .routes
            .iter()
            .find(|route| route.path == "/mcp")
            .expect("const route");
        // Before the anchor learned constant operands this was deterministically
        // dropped at submission (`AnchorMismatch`), so the task never completed.
        assert_operation_citation_passes_gate(&repo, route);
    }

    #[test]
    fn const_paths_fold_across_files() {
        let auth = "pub const MCP_PATH: &str = \"/mcp\";\n";
        let http = r#"use super::auth::MCP_PATH;
pub const ROUTE: &str = "/students/{student}/mcp";
fn router() -> Router {
    Router::new()
        .route(ROUTE, get(handle))
        .route(MCP_PATH, get(handle_public))
}
async fn handle() {}
async fn handle_public() {}
"#;
        let (_dir, repo) = write_repo(&[("src/mcp/auth.rs", auth), ("src/mcp/http.rs", http)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&discovery),
            vec![
                (Method::Get, "/mcp".to_owned()),
                (Method::Get, "/students/{student}/mcp".to_owned()),
            ]
        );
        for route in &discovery.routes {
            assert_citation_matches(&repo, &route.operation_citation);
        }
    }

    #[test]
    fn unfoldable_path_expression_is_reported_as_dynamic_url() {
        let source = r#"fn build(path: &str) -> Router {
    Router::new().route(path, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn ambiguous_const_path_values_fail_closed_as_dynamic() {
        let main = r#"use crate::a::PATH;
fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
        // Two cfg alternatives declare the same name with different values:
        // the import cannot resolve to one value, so it fails closed.
        let (_dir, repo) = write_repo(&[
            ("src/main.rs", main),
            (
                "src/a.rs",
                "#[cfg(feature = \"x\")]\npub const PATH: &str = \"/a\";\n#[cfg(not(feature = \"x\"))]\npub const PATH: &str = \"/b\";\n",
            ),
        ]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn const_path_expressions_fold_concat_and_static_bindings() {
        let source = r#"const RUNS: &str = concat!("/api", "/runs");
static HEALTH: &str = "/health";
fn build() -> Router {
    Router::new()
        .route(RUNS, get(runs))
        .route(HEALTH, get(health))
}
async fn runs() {}
async fn health() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&discovery),
            vec![
                (Method::Get, "/api/runs".to_owned()),
                (Method::Get, "/health".to_owned()),
            ]
        );
    }

    #[test]
    fn parenthesized_const_with_trailing_comment_folds() {
        let source = r#"const PATH: &str = "/x";
fn build() -> Router {
    Router::new().route((PATH) /* trailing */, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&discovery),
            vec![(Method::Get, "/x".to_owned())]
        );
    }

    #[test]
    fn any_method_registration_on_const_path_is_reported_not_expanded() {
        let source = r#"pub const MCP_PATH: &str = "/mcp";
fn router() -> Router {
    Router::new().route(MCP_PATH, any(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty());
        // `any(...)` has no concrete method and no `Method::Any` exists in the
        // contract: it stays one GET exclusion, at the folded path.
        let exclusion = find_exclusion(&discovery, Method::Get, "/mcp");
        assert_eq!(exclusion.reason, REASON_UNRESOLVED_METHOD_ROUTER);
    }

    #[test]
    fn const_path_keeps_method_router_variable_exclusions() {
        let source = r#"const ITEM: &str = "/items/{id}";
fn build() -> Router {
    let method_router = get(get_item).post(post_item);
    Router::new().route(ITEM, method_router)
}
async fn get_item() {}
async fn post_item() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        let get = find_exclusion(&discovery, Method::Get, "/items/{id}");
        assert_eq!(get.reason, REASON_METHOD_ROUTER_VARIABLE);
        let post = find_exclusion(&discovery, Method::Post, "/items/{id}");
        assert_eq!(post.reason, REASON_METHOD_ROUTER_VARIABLE);
    }

    #[test]
    fn const_path_templates_and_route_services_keep_their_exclusions() {
        let source = r#"const FILES: &str = "/files/{*rest}";
const OPERATOR: &str = "/operator";
fn build() -> Router {
    Router::new()
        .route(FILES, get(files))
        .route_service(OPERATOR, ServeFile::new("operator.html"))
}
async fn files() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        let files = find_exclusion(&discovery, Method::Get, "/files/{*rest}");
        assert_eq!(files.reason, REASON_UNSUPPORTED_PATH_TEMPLATE);
        let operator = find_exclusion(&discovery, Method::Get, "/operator");
        assert_eq!(operator.reason, REASON_ROUTE_SERVICE);
    }

    #[test]
    fn const_path_cycles_fail_closed_as_dynamic() {
        let source = r#"const A: &str = B;
const B: &str = A;
fn build() -> Router {
    Router::new().route(A, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn same_file_const_shadows_a_tree_wide_binding() {
        let main = r#"const PATH: &str = "/main";
fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/main.rs", main),
            ("src/other.rs", "pub const PATH: &str = \"/other\";\n"),
        ]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&discovery),
            vec![(Method::Get, "/main".to_owned())]
        );
        assert!(
            discovery
                .exclusions
                .iter()
                .all(|exclusion| exclusion.path != "/other")
        );
    }

    #[test]
    fn const_in_macro_rules_template_is_not_folded() {
        let source = r#"macro_rules! routes {
    () => {
        const PATH: &str = "/from-macro";
    };
}
fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty());
        // The template never runs, so PATH has no value: the registration is
        // dynamic, not `/from-macro`.
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn qualified_const_path_ignores_same_file_shadow() {
        let main = r#"const PATH: &str = "/main";
fn build() -> Router {
    Router::new().route(crate::api::PATH, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/main.rs", main),
            ("src/api.rs", "pub const PATH: &str = \"/api\";\n"),
        ]);
        let discovery = discover(&repo, &[]);
        // `crate::api::PATH` names src/api.rs, not the same-file `/main`.
        assert_eq!(
            route_pairs(&discovery),
            vec![(Method::Get, "/api".to_owned())]
        );
    }

    #[test]
    fn qualified_const_paths_map_crate_and_super_modules() {
        let http = r#"fn build() -> Router {
    Router::new()
        .route(super::auth::MCP_PATH, get(handle))
        .route(crate::api::ROOT, get(root))
}
async fn handle() {}
async fn root() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/mcp/http.rs", http),
            ("src/mcp/auth.rs", "pub const MCP_PATH: &str = \"/mcp\";\n"),
            ("src/api/mod.rs", "pub const ROOT: &str = \"/api\";\n"),
        ]);
        let discovery = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&discovery),
            vec![
                (Method::Get, "/api".to_owned()),
                (Method::Get, "/mcp".to_owned()),
            ]
        );
    }

    #[test]
    fn failed_const_candidate_fails_the_whole_lookup() {
        let main = r#"fn build() -> Router {
    Router::new().route(PATH, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/main.rs", main),
            (
                "src/a.rs",
                "pub const PATH: &str = CYCLE;\npub const CYCLE: &str = PATH;\n",
            ),
            ("src/b.rs", "pub const PATH: &str = \"/b\";\n"),
        ]);
        let discovery = discover(&repo, &[]);
        // The cyclic candidate is not skipped in favour of `/b`.
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn unfoldable_route_service_is_reported_as_dynamic_url() {
        let source = r#"fn build(path: &str) -> Router {
    Router::new().route_service(path, ServeFile::new("x"))
}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn invalid_literal_path_is_invalid_url_not_dynamic() {
        let source = r#"fn build() -> Router {
    Router::new().route("no-leading-slash", get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, INVALID_PATH);
        assert_eq!(exclusion.reason, REASON_INVALID_URL);
    }

    #[test]
    fn static_mut_is_not_folded_to_its_initializer() {
        let source = r#"static mut HEALTH: &str = "/health";
fn build() -> Router {
    Router::new().route(HEALTH, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        // A `static mut` can be reassigned before the route is registered.
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn concat_rejects_constant_identifiers() {
        let source = r#"const BASE: &str = "/api";
const RUNS: &str = concat!(BASE, "/runs");
fn build() -> Router {
    Router::new().route(RUNS, get(handle))
}
async fn handle() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        // Rust's `concat!` only accepts literals; folding a constant there
        // would invent a value the compiler itself rejects.
        assert!(discovery.routes.is_empty());
        let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
        assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
    }

    #[test]
    fn merge_is_detected_and_merged_router_routes_are_not_double_counted() {
        let main_source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new()
        .route("/a", get(a))
        .fallback(fallback)
        .merge(other::router())
}
async fn a() {}
async fn fallback() {}
"#;
        let other_source = r#"use axum::{Router, routing::{get, post}};
pub fn router() -> Router {
    Router::new()
        .route("/a", get(a2))
        .route("/b", post(b))
        .merge(Router::new().route("/inline-merged", get(c)))
}
async fn a2() {}
async fn b() {}
async fn c() {}
"#;
        let (_dir, repo) =
            write_repo(&[("src/main.rs", main_source), ("src/other.rs", other_source)]);
        let discovery = discover(&repo, &[]);

        let pairs = route_pairs(&discovery);
        assert_eq!(
            pairs,
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/a".to_owned()),
                (Method::Get, "/inline-merged".to_owned()),
                (Method::Post, "/b".to_owned()),
            ]
        );
        assert_eq!(
            discovery
                .routes
                .iter()
                .filter(|route| route.path == FALLBACK_PATH)
                .count(),
            1
        );

        // The duplicate /a route keeps the first deterministic file's claim.
        let a = find_route(&discovery, Method::Get, "/a");
        assert_eq!(a.operation_citation.file, "src/main.rs");
        let b = find_route(&discovery, Method::Post, "/b");
        assert_eq!(b.operation_citation.file, "src/other.rs");
        let inline = find_route(&discovery, Method::Get, "/inline-merged");
        assert_eq!(inline.operation_citation.file, "src/other.rs");
    }

    #[test]
    fn includes_filter_globs_and_skip_target_and_hidden_dirs() {
        let source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/x", get(x)).fallback(fallback)
}
async fn x() {}
async fn fallback() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/api/routes.rs", source),
            ("src/web/routes.rs", source),
            ("target/generated/routes.rs", source),
            ("vendor/dep/src/routes.rs", source),
            ("node_modules/pkg/routes.rs", source),
            (".hidden/routes.rs", source),
            ("src/.hidden/routes.rs", source),
        ]);

        let all = discover(&repo, &[]);
        assert_eq!(
            route_pairs(&all),
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/x".to_owned()),
            ]
        );
        // Only the two non-hidden source files outside target/vendor/
        // node_modules were scanned: their duplicate routes collapse by
        // canonical route key.
        assert_eq!(all.routes.len(), 2);

        let only_api = discover(&repo, &[GlobPattern::new("src/api/**")]);
        assert_eq!(
            route_pairs(&only_api),
            vec![
                (Method::Get, FALLBACK_PATH.to_owned()),
                (Method::Get, "/x".to_owned()),
            ]
        );
        assert_eq!(
            only_api.routes[0].operation_citation.file,
            "src/api/routes.rs"
        );
        assert_eq!(
            only_api.routes[1].operation_citation.file,
            "src/api/routes.rs"
        );

        let only_web = discover(&repo, &[GlobPattern::new("src/web/*.rs")]);
        assert_eq!(only_web.routes.len(), 2);
        assert!(
            only_web
                .routes
                .iter()
                .all(|route| route.operation_citation.file == "src/web/routes.rs")
        );

        let none = discover(&repo, &[GlobPattern::new("crates/**/*.rs")]);
        assert!(none.routes.is_empty());
    }

    #[test]
    fn discover_reads_errors_cleanly() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist");
        let err = RustAxumAdapter
            .discover(&missing, &[])
            .expect_err("missing repo must fail cleanly");
        assert!(err.to_string().contains("rust-axum"));
        assert!(err.to_string().contains("failed to read directory"));
    }

    // ------------------------------------------------------------------
    // Serde schema discovery.
    // ------------------------------------------------------------------

    fn scan_source(source: &str) -> Vec<SchemaDraft> {
        let lines = LineMap::new(source);
        scan_schema_items(source, &lines, "src/domain.rs")
    }

    fn find_draft<'a>(drafts: &'a [SchemaDraft], name: &str) -> &'a SchemaDraft {
        drafts
            .iter()
            .find(|draft| draft.name == name)
            .unwrap_or_else(|| {
                let found: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
                panic!("missing schema {name}; found {found:?}")
            })
    }

    fn find_property<'a>(draft: &'a SchemaDraft, name: &str) -> &'a PropertyInfo {
        draft
            .properties
            .iter()
            .find(|property| property.name == name)
            .unwrap_or_else(|| {
                let found: Vec<&str> = draft
                    .properties
                    .iter()
                    .map(|property| property.name.as_str())
                    .collect();
                panic!("missing property {name} in {}; found {found:?}", draft.name)
            })
    }

    fn find_schema<'a>(discovery: &'a AdapterDiscovery, name: &str) -> &'a AdapterSchema {
        discovery
            .schemas
            .iter()
            .find(|schema| schema.name == name)
            .unwrap_or_else(|| {
                let found: Vec<&str> = discovery
                    .schemas
                    .iter()
                    .map(|schema| schema.name.as_str())
                    .collect();
                panic!("missing schema {name}; found {found:?}")
            })
    }

    #[test]
    fn serde_struct_captures_typed_fields_renames_and_requiredness() {
        let source = r#"use std::collections::HashMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub id: String,
    pub seed: u64,
    pub ratio: f64,
    pub active: bool,
    pub tags: Vec<String>,
    pub scores: [u32; 3],
    pub counts: HashMap<String, u32>,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default)]
    pub nickname: Option<String>,
    pub parent: Option<Box<AgentProfile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub genome: Genome,
}

#[derive(Debug, Serialize)]
pub struct Genome {
    pub species: String,
}
"#;
        let drafts = scan_source(source);
        let profile = find_draft(&drafts, "AgentProfile");
        assert_eq!(profile.properties.len(), 12);

        let id = find_property(profile, "id");
        assert_eq!(id.schema_type, SchemaType::String);
        assert!(id.required);

        assert_eq!(
            find_property(profile, "seed").schema_type,
            SchemaType::Integer
        );
        assert_eq!(
            find_property(profile, "ratio").schema_type,
            SchemaType::Number
        );
        assert_eq!(
            find_property(profile, "active").schema_type,
            SchemaType::Boolean
        );

        let tags = find_property(profile, "tags");
        assert_eq!(tags.schema_type, SchemaType::Array);
        assert_eq!(tags.item_type, Some(SchemaType::String));

        let scores = find_property(profile, "scores");
        assert_eq!(scores.schema_type, SchemaType::Array);
        assert_eq!(scores.item_type, Some(SchemaType::Integer));

        assert_eq!(
            find_property(profile, "counts").schema_type,
            SchemaType::Object
        );

        // `#[serde(rename)]` replaces the Rust field name.
        let display = find_property(profile, "displayName");
        assert_eq!(display.schema_type, SchemaType::String);
        assert!(
            profile
                .properties
                .iter()
                .all(|property| property.name != "display_name")
        );

        // Option and `#[serde(default)]` are not required.
        assert!(!find_property(profile, "nickname").required);
        // Option also allows null on the wire, unless a skip omits it.
        assert_eq!(find_property(profile, "nickname").nullable, Some(true));
        assert_eq!(find_property(profile, "id").nullable, Some(false));
        // `Option<Box<AgentProfile>>` unwraps to the custom type.
        let parent = find_property(profile, "parent");
        assert!(!parent.required);
        assert_eq!(parent.schema_type, SchemaType::Object);
        assert_eq!(parent.type_name.as_deref(), Some("AgentProfile"));
        // `skip_serializing_if` may omit the property from the wire form.
        assert!(!find_property(profile, "note").required);
        assert_eq!(
            find_property(profile, "note").nullable,
            Some(false),
            "a skipped Option is omitted, not serialized as null"
        );
        // Custom struct types map to object with a `$ref`-like type name.
        let genome = find_property(profile, "genome");
        assert_eq!(genome.schema_type, SchemaType::Object);
        assert_eq!(genome.type_name.as_deref(), Some("Genome"));
    }

    #[test]
    fn serde_rename_all_rules_and_explicit_renames_apply_to_property_names() {
        let source = r#"#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Camel { pub run_id: String, pub http_status_code: u16 }

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Pascal { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct Kebab { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub struct Screaming { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub struct Snake { pub runID: String }

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub struct LowerField { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub struct UpperField { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CamelUpperField { pub runID: String }

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub enum HttpPascal { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpSnake { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HttpCamel { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpLower { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplicitWins {
    #[serde(rename = "explicit_name")]
    pub run_id: String,
}
"#;
        let drafts = scan_source(source);
        let names = |schema: &str| -> Vec<String> {
            let draft = find_draft(&drafts, schema);
            let values = draft.enum_values.iter().map(|member| match &member.value {
                EnumValue::Text(value) => value.clone(),
                EnumValue::Number(value) => value.to_string(),
            });
            let properties = draft
                .properties
                .iter()
                .map(|property| property.name.clone());
            properties.chain(values).collect()
        };
        assert_eq!(names("Camel"), ["runId", "httpStatusCode"]);
        assert_eq!(names("Pascal"), ["RunId"]);
        assert_eq!(names("Kebab"), ["run-id"]);
        assert_eq!(names("Screaming"), ["RUN_ID"]);
        // serde's field rules assume snake_case input: snake_case and
        // lowercase leave the name untouched, UPPERCASE keeps underscores.
        assert_eq!(names("Snake"), ["runID"]);
        assert_eq!(names("LowerField"), ["run_id"]);
        assert_eq!(names("UpperField"), ["RUN_ID"]);
        assert_eq!(names("CamelUpperField"), ["runID"]);
        // serde's variant rules assume PascalCase input: PascalCase keeps the
        // name, snake_case splits every uppercase character.
        assert_eq!(names("HttpPascal"), ["HTTPStatus"]);
        assert_eq!(names("HttpSnake"), ["h_t_t_p_status"]);
        assert_eq!(names("HttpCamel"), ["hTTPStatus"]);
        assert_eq!(names("HttpLower"), ["httpstatus"]);
        assert_eq!(names("ExplicitWins"), ["explicit_name"]);
    }

    #[test]
    fn adapter_schema_surfaces_property_metadata_for_rename_all_flatten_and_enums() {
        let source = r#"use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    #[serde(rename = "explicitName")]
    pub display_name: String,
    pub tags: Vec<String>,
    #[serde(flatten)]
    pub base: BaseInfo,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseInfo {
    pub base_id: u64,
    pub optional_note: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    InProgress,
    #[serde(rename = "done")]
    Finished,
}
"#;
        let (_dir, repo) = write_repo(&[("src/domain.rs", source)]);
        let discovery = discover(&repo, &[]);
        let summary = find_schema(&discovery, "RunSummary");

        // Spans and metadata are keyed by the effective wire name.
        assert!(summary.property_spans.contains_key("runId"));
        assert!(!summary.property_spans.contains_key("run_id"));
        let run_id = &summary.property_metadata["runId"];
        assert_eq!(
            run_id,
            &AdapterProperty::new("run_id", "runId", SchemaType::String, true).with_nullable(false)
        );
        assert_eq!(run_id.rust_name, "run_id");
        assert_eq!(run_id.wire_name, "runId");
        assert_eq!(run_id.schema_type, SchemaType::String);
        assert!(run_id.required);
        assert_eq!(run_id.item_type, None);
        assert_eq!(run_id.type_name, None);

        // An explicit field rename wins over rename_all but still remembers
        // the Rust declaration identifier.
        assert!(!summary.property_metadata.contains_key("displayName"));
        let explicit = &summary.property_metadata["explicitName"];
        assert_eq!(explicit.rust_name, "display_name");
        assert_eq!(explicit.wire_name, "explicitName");
        assert_eq!(explicit.schema_type, SchemaType::String);
        assert!(explicit.required);

        let tags = &summary.property_metadata["tags"];
        assert_eq!(tags.rust_name, "tags");
        assert_eq!(tags.schema_type, SchemaType::Array);
        assert_eq!(tags.item_type, Some(SchemaType::String));
        assert!(tags.required);

        // Same-file `#[serde(flatten)]` properties are inlined with their own
        // metadata and citations, including the target's rename_all rule.
        assert!(!summary.property_metadata.contains_key("base"));
        let base_id = &summary.property_metadata["baseId"];
        assert_eq!(base_id.rust_name, "base_id");
        assert_eq!(base_id.wire_name, "baseId");
        assert_eq!(base_id.schema_type, SchemaType::Integer);
        assert!(base_id.required);
        assert!(
            summary.property_spans["baseId"]
                .snippet
                .contains("pub base_id: u64")
        );
        let optional_note = &summary.property_metadata["optionalNote"];
        assert_eq!(optional_note.rust_name, "optional_note");
        assert_eq!(optional_note.schema_type, SchemaType::String);
        assert!(!optional_note.required);

        // The variants of an enum are values, not properties.
        let state = find_schema(&discovery, "RunState");
        assert!(state.property_metadata.is_empty() && state.property_spans.is_empty());
        let member = |name: &str| {
            let member = state.enum_values.iter().find(|member| member.name == name);
            member.expect("member").value.to_string()
        };
        assert_eq!(member("InProgress"), "\"in_progress\"");
        assert_eq!(member("Finished"), "\"done\"");
    }

    #[test]
    fn serde_enums_project_unit_tagged_and_untagged_variants() {
        let source = r#"#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Pending,
    Running,
    #[serde(rename = "finished")]
    Done,
    #[serde(skip)]
    Hidden,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum TurnOpWire {
    Move { dx: i32, dy: i32 },
    Speak(String),
    End,
}

#[derive(Serialize)]
#[serde(tag = "kind")]
pub enum InternallyTagged {
    Started { at: u64 },
    Stopped,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Untagged {
    Text(String),
    Count(u64),
}
"#;
        let drafts = scan_source(source);

        let status = find_draft(&drafts, "RunStatus");
        let values: Vec<String> = status
            .enum_values
            .iter()
            .map(|member| member.value.to_string())
            .collect();
        assert_eq!(values, ["\"pending\"", "\"running\"", "\"finished\""]);
        assert!(status.properties.is_empty());

        let turn = find_draft(&drafts, "TurnOpWire");
        let tag = find_property(turn, "type");
        assert!(tag.required);
        assert_eq!(tag.schema_type, SchemaType::String);
        let payload = find_property(turn, "payload");
        assert!(!payload.required);
        assert_eq!(payload.schema_type, SchemaType::Object);
        // Tagged enums do not invent variant-key properties: the wire shape is
        // `{ type, payload }` and the variant name is a tag value.
        let names: Vec<&str> = turn
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["type", "payload"]);

        let internal = find_draft(&drafts, "InternallyTagged");
        assert!(find_property(internal, "kind").required);
        let at = find_property(internal, "at");
        assert_eq!(at.schema_type, SchemaType::Integer);
        // Variant fields are tag-conditional, so they can never be required.
        assert!(!at.required);
        assert!(!find_property(internal, "at").flattened);
        assert!(
            !internal
                .properties
                .iter()
                .any(|property| property.name == "Started"),
            "internally tagged enums must not invent a variant-key property"
        );

        let untagged = find_draft(&drafts, "Untagged");
        let names: Vec<&str> = untagged
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["Text", "Count"]);
        assert_eq!(
            find_property(untagged, "Text").schema_type,
            SchemaType::String
        );
        assert_eq!(
            find_property(untagged, "Count").schema_type,
            SchemaType::Integer
        );
    }

    #[test]
    fn tagged_enum_variant_fields_are_conditional_and_never_required() {
        let source = r#"#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionInput {
    Question { prompt: String, options: Vec<String> },
    Answer { prompt: String, response: String },
    Skip,
}
"#;
        let drafts = scan_source(source);
        let question = find_draft(&drafts, "QuestionInput");
        let names: Vec<&str> = question
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        // The tag is the only real discriminator; variant names are tag
        // values, not properties.
        assert_eq!(names, ["kind", "prompt", "options", "response"]);
        assert!(find_property(question, "kind").required);
        assert_eq!(
            find_property(question, "kind").schema_type,
            SchemaType::String
        );
        for name in ["prompt", "options", "response"] {
            let property = find_property(question, name);
            assert!(
                !property.required,
                "{name} belongs to one tag value and must not be required"
            );
            assert!(property.conditional, "{name} must be conditional");
        }
        // A field shared by two variants is projected once.
        assert_eq!(
            question
                .properties
                .iter()
                .filter(|property| property.name == "prompt")
                .count(),
            1
        );
        assert_eq!(
            find_property(question, "options").item_type,
            Some(SchemaType::String)
        );
    }

    #[test]
    fn adjacent_tag_content_unions_variant_payload_refs() {
        let source = r#"#[derive(Serialize)]
pub struct Motion {
    pub dx: i32,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "data")]
pub enum TurnOp {
    Move(Motion),
    End,
}
"#;
        let drafts = scan_source(source);
        let turn = find_draft(&drafts, "TurnOp");
        let names: Vec<&str> = turn
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["type", "data"]);
        assert!(find_property(turn, "type").required);
        let data = find_property(turn, "data");
        assert!(!data.required);
        assert_eq!(data.schema_type, SchemaType::Object);
        // The content shape depends on the tag: every payload type it can be
        // is recorded for reachability.
        assert!(
            data.type_refs.iter().any(|name| name == "Motion"),
            "{:?}",
            data.type_refs
        );
    }

    #[test]
    fn externally_tagged_enum_keeps_variant_keys_for_payloads() {
        let source = r#"#[derive(Serialize)]
pub enum Shape {
    Circle { radius: f64 },
    Named(Label),
    Empty,
}
"#;
        let drafts = scan_source(source);
        let shape = find_draft(&drafts, "Shape");
        let names: Vec<&str> = shape
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["Circle", "Named", "Empty"]);
        assert_eq!(
            find_property(shape, "Circle").schema_type,
            SchemaType::Object
        );
        assert_eq!(
            find_property(shape, "Named").type_name.as_deref(),
            Some("Label")
        );
        assert_eq!(
            find_property(shape, "Empty").schema_type,
            SchemaType::String
        );
    }

    #[test]
    fn internally_tagged_newtype_payload_is_flattened_and_conditional() {
        let source = r#"#[derive(Serialize)]
pub struct Inner {
    pub id: u64,
    pub note: String,
}

#[derive(Serialize)]
#[serde(tag = "kind")]
pub enum Wrapped {
    Payload(Inner),
    Empty,
}
"#;
        let (_dir, repo) = write_repo(&[("src/domain.rs", source)]);
        let discovery = discover(&repo, &[]);
        let wrapped = find_schema(&discovery, "Wrapped");
        assert!(wrapped.property_metadata["kind"].required);
        // serde inlines the payload's fields next to the tag.
        let id = &wrapped.property_metadata["id"];
        assert_eq!(id.schema_type, SchemaType::Integer);
        assert!(
            !id.required,
            "tag-conditional payload field must be optional"
        );
        let note = &wrapped.property_metadata["note"];
        assert_eq!(note.schema_type, SchemaType::String);
        assert!(!note.required);
        assert!(!wrapped.property_metadata.contains_key("Payload"));
    }

    #[test]
    fn optional_newtype_variant_records_nullability() {
        let source = r#"#[derive(Serialize)]
pub enum Reply {
    Missing(Option<String>),
    Present(String),
    Nothing,
}
"#;
        let drafts = scan_source(source);
        let reply = find_draft(&drafts, "Reply");
        assert_eq!(find_property(reply, "Missing").nullable, Some(true));
        assert_eq!(find_property(reply, "Present").nullable, Some(false));
        assert_eq!(find_property(reply, "Nothing").nullable, None);
    }

    #[test]
    fn multiline_derive_and_commented_serde_attributes_are_parsed() {
        let source = r#"#[derive(
    Debug, // derive debug
    Clone,
    /* serde */ Serialize,
)]
#[serde(
    rename_all = "camelCase", // container rule
)]
pub struct MultilineAttrs {
    #[serde(
        rename = "identifier", // explicit
    )]
    pub id: String,
    #[serde(default)] // defaulted
    pub count: u32,
}

#[derive(Debug)]
pub struct NotSerde {
    pub ignored: String,
}
"#;
        let drafts = scan_source(source);
        assert_eq!(drafts.len(), 1);
        let schema = find_draft(&drafts, "MultilineAttrs");
        let names: Vec<&str> = schema
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["identifier", "count"]);
        assert!(!find_property(schema, "count").required);
    }

    #[test]
    fn only_serde_derived_types_are_discovered() {
        let source = r###"#[derive(Debug, Clone)]
pub struct Plain {
    pub id: String,
}

#[derive(Deserialize)]
pub struct Incoming {
    pub id: String,
}

#[derive(serde::Serialize)]
pub struct Outgoing {
    pub id: String,
}

#[derive(Default)]
pub struct Marker;

#[derive(Serialize)]
#[serde(rename = "RenamedContainer")]
pub struct Original {
    pub id: String,
}

// #[derive(Serialize)]
// pub struct Commented;

const SNIPPET: &str = "#[derive(Serialize)] pub struct InString { pub id: String }";
const RAW: &str = r##"#[derive(Serialize)] pub struct InRawString { pub id: String }"##;
"###;
        let drafts = scan_source(source);
        let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
        assert_eq!(names, ["Incoming", "Outgoing", "Original"]);
    }

    #[test]
    fn schema_discovery_respects_includes_and_skips_non_source_dirs() {
        let api_source = r#"#[derive(Serialize)]
pub struct Shared {
    pub id: String,
}
"#;
        let web_source = r#"#[derive(Serialize)]
pub struct Shared {
    pub id: String,
}

#[derive(Serialize)]
pub struct WebOnly {
    pub id: String,
}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/api/domain.rs", api_source),
            ("src/web/domain.rs", web_source),
            ("target/generated.rs", api_source),
            ("vendor/crate/domain.rs", api_source),
            ("node_modules/pkg/domain.rs", api_source),
            (".hidden/domain.rs", api_source),
        ]);

        let all = discover(&repo, &[]);
        let names: Vec<&str> = all
            .schemas
            .iter()
            .map(|schema| schema.name.as_str())
            .collect();
        assert_eq!(names, ["Shared", "WebOnly"]);
        // Duplicate names keep the first deterministic file's claim.
        assert_eq!(
            find_schema(&all, "Shared").declaration_span.file,
            "src/api/domain.rs"
        );

        let api_only = discover(&repo, &[GlobPattern::new("src/api/**")]);
        let names: Vec<&str> = api_only
            .schemas
            .iter()
            .map(|schema| schema.name.as_str())
            .collect();
        assert_eq!(names, ["Shared"]);

        let none = discover(&repo, &[GlobPattern::new("crates/**/*.rs")]);
        assert!(none.schemas.is_empty());
    }

    #[test]
    fn schema_citations_are_exact_and_within_span_cap() {
        let mut source = String::from(
            "#[derive(\n    Debug,\n    Clone,\n    Serialize,\n)]\npub struct LongStruct {\n",
        );
        for index in 0..40 {
            source.push_str(&format!("    pub field_{index}: String,\n"));
        }
        source.push_str("}\n");
        let (_dir, repo) = write_repo(&[("src/domain.rs", &source)]);
        let discovery = discover(&repo, &[]);
        let schema = find_schema(&discovery, "LongStruct");
        assert_citation_matches(&repo, &schema.declaration_span);
        assert!(schema.declaration_span.snippet.contains("LongStruct"));
        assert_eq!(schema.property_spans.len(), 40);
        for citation in schema.property_spans.values() {
            assert_citation_matches(&repo, citation);
        }
        assert_eq!(schema.discovery_source, DiscoverySource::AdapterStatic);
        assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
    }

    #[test]
    fn tuple_and_unit_structs_are_discovered() {
        let source = r#"#[derive(Serialize)]
pub struct NewtypeId(pub String);

#[derive(Serialize)]
pub struct Pair(u32, String);

#[derive(Serialize)]
pub struct Marker;

#[derive(Serialize)]
#[serde(transparent)]
pub struct TransparentWrapper {
    pub inner: Inner,
}

#[derive(Serialize)]
#[serde(transparent)]
pub struct TransparentScalar {
    pub value: u64,
}

#[derive(Serialize)]
pub struct Inner {
    pub value: u32,
}
"#;
        let mut drafts = scan_source(source);

        // A newtype projects the inner type transparently: there is no
        // synthetic `0` object property, the shape is the inner scalar.
        let newtype = find_draft(&drafts, "NewtypeId");
        assert!(newtype.properties.is_empty());
        assert_eq!(
            newtype.shape,
            SchemaShape::Scalar(TypeInfo::new(SchemaType::String))
        );

        // Multi-field tuples are arrays and keep every element type.
        let pair = find_draft(&drafts, "Pair");
        let names: Vec<&str> = pair
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["0", "1"]);
        let SchemaShape::Array(types) = &pair.shape else {
            panic!("multi-field tuple must be an array: {:?}", pair.shape);
        };
        assert_eq!(types.len(), 2);
        assert_eq!(types[0].schema_type, SchemaType::Integer);
        assert_eq!(types[1].schema_type, SchemaType::String);

        assert!(find_draft(&drafts, "Marker").properties.is_empty());

        // #[serde(transparent)] follows the single field: a named inner type
        // is expanded in the flatten resolution pass, a scalar yields no
        // object properties.
        let wrapper = find_draft(&drafts, "TransparentWrapper");
        assert_eq!(wrapper.shape, SchemaShape::Reference("Inner".to_owned()));
        let scalar = find_draft(&drafts, "TransparentScalar");
        assert!(scalar.properties.is_empty());
        assert!(matches!(scalar.shape, SchemaShape::Scalar(_)));

        resolve_flattened(&mut drafts);
        let wrapper = find_draft(&drafts, "TransparentWrapper");
        let names: Vec<&str> = wrapper
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["value"]);
    }

    #[test]
    fn raw_identifiers_are_unwrapped() {
        let source = r#"#[derive(Serialize)]
pub struct RawIdent {
    pub r#type: String,
    #[serde(rename = "match")]
    pub r#match: bool,
}
"#;
        let drafts = scan_source(source);
        let schema = find_draft(&drafts, "RawIdent");
        let names: Vec<&str> = schema
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["type", "match"]);
        assert_eq!(
            find_property(schema, "type").schema_type,
            SchemaType::String
        );
        assert_eq!(
            find_property(schema, "match").schema_type,
            SchemaType::Boolean
        );
    }

    #[test]
    fn type_mapping_handles_references_wrappers_and_collections() {
        for (text, expected, item) in [
            ("&'a str", SchemaType::String, None),
            ("Option<&'a str>", SchemaType::String, None),
            (
                "Vec<Option<u64>>",
                SchemaType::Array,
                Some(SchemaType::Integer),
            ),
            ("[u8; 32]", SchemaType::Array, Some(SchemaType::Integer)),
            ("Box<HashMap<String, Value>>", SchemaType::Object, None),
            (
                "(u32, String)",
                SchemaType::Array,
                Some(SchemaType::Integer),
            ),
            ("fn(u32) -> Result<u8, E>", SchemaType::Object, None),
            ("serde_json::Value", SchemaType::Object, None),
            ("PhantomData<u8>", SchemaType::Null, None),
            ("Cow<'a, str>", SchemaType::String, None),
            ("Cow<'a, HashMap<String, u8>>", SchemaType::Object, None),
            ("DateTime<Utc>", SchemaType::String, None),
            ("chrono::NaiveDateTime", SchemaType::String, None),
            ("std::time::Duration", SchemaType::Object, None),
        ] {
            let ty = parse_type(text);
            assert_eq!(ty.schema_type, expected, "{text}");
            assert_eq!(ty.first_item().map(|item| item.schema_type), item, "{text}");
        }
        assert!(parse_type("Option<u8>").optional);
        assert!(!parse_type("u8").optional);
        // Tuple element types are all retained in the internal model even
        // though the shared-schema contract records only the first one.
        let tuple = parse_type("(u8, String, bool)");
        assert_eq!(tuple.items.len(), 3);
        assert_eq!(tuple.items[0].schema_type, SchemaType::Integer);
        assert_eq!(tuple.items[1].schema_type, SchemaType::String);
        assert_eq!(tuple.items[2].schema_type, SchemaType::Boolean);
    }

    #[test]
    fn serde_default_skip_and_flatten_attributes_are_honored() {
        let source = r#"#[derive(Serialize)]
#[serde(default)]
pub struct Defaulted {
    pub id: String,
    #[serde(skip)]
    pub hidden: String,
    #[serde(flatten)]
    pub extra: Extra,
    #[serde(flatten)]
    pub raw: serde_json::Value,
    #[serde(flatten)]
    pub map: HashMap<String, u8>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Serialize)]
pub struct Extra {
    pub value: u32,
}
"#;
        let mut drafts = scan_source(source);
        resolve_flattened(&mut drafts);
        let defaulted = find_draft(&drafts, "Defaulted");
        let names: Vec<&str> = defaulted
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        // `extra` is a discovered serde schema, so its `value` property is
        // inlined with its own span. `serde_json::Value` and `HashMap` are
        // external shapes with no named fields to inline: they are dropped.
        assert_eq!(names, ["id", "note", "value"]);
        assert!(!find_property(defaulted, "id").required);
        assert!(!find_property(defaulted, "note").required);
        assert_eq!(
            find_property(defaulted, "value").citation.file,
            "src/domain.rs"
        );
    }

    #[test]
    fn nested_flatten_expands_transitively_and_stops_at_cycles() {
        let source = r#"#[derive(Serialize)]
pub struct Root {
    pub id: String,
    #[serde(flatten)]
    pub a: A,
}

#[derive(Serialize)]
pub struct A {
    pub a: u8,
    #[serde(flatten)]
    pub b: B,
}

#[derive(Serialize)]
pub struct B {
    pub b: u8,
    #[serde(flatten)]
    pub back: Root,
}
"#;
        let mut drafts = scan_source(source);
        resolve_flattened(&mut drafts);
        let root = find_draft(&drafts, "Root");
        let names: Vec<&str> = root
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["id", "a", "b"]);
    }

    #[test]
    fn flatten_cycles_do_not_poison_memoized_resolutions() {
        let source = r#"#[derive(Serialize)]
pub struct A {
    #[serde(flatten)]
    pub b: B,
    #[serde(flatten)]
    pub c: C,
}

#[derive(Serialize)]
pub struct B {
    #[serde(flatten)]
    pub a: A,
}

#[derive(Serialize)]
pub struct C {
    pub c: u8,
}
"#;
        let mut drafts = scan_source(source);
        resolve_flattened(&mut drafts);
        // B is first resolved while A is on the visiting stack; that
        // cycle-truncated result must not be memoized, because B can still
        // reach C through A.
        let b = find_draft(&drafts, "B");
        assert!(
            b.properties.iter().any(|property| property.name == "c"),
            "B must keep C's properties through the cycle: {:?}",
            b.properties
        );
        let a = find_draft(&drafts, "A");
        assert!(a.properties.iter().any(|property| property.name == "c"));
    }

    #[test]
    fn macro_invocation_templates_do_not_create_phantom_schemas() {
        let source = r#"#[derive(Serialize)]
pub struct Real {
    pub id: String,
}

quote! {
    #[derive(Serialize)]
    pub struct PhantomFromQuote {
        pub id: String,
    }
}

json!({
    "derive": "Serialize",
    "struct": "PhantomFromJson",
});

macro_rules! template {
    () => {
        #[derive(Serialize)]
        pub struct PhantomFromTemplate;
    };
}
"#;
        let drafts = scan_source(source);
        let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
        assert_eq!(names, ["Real"]);
    }

    #[test]
    fn long_attribute_blocks_keep_the_field_identifier_in_span() {
        let mut source = String::from("#[derive(Serialize)]\npub struct ManyAttrs {\n");
        for index in 0..18 {
            source.push_str(&format!("    #[serde(alias = \"alias_{index}\")]\n"));
        }
        source.push_str("    pub id: String,\n}\n");
        let (_dir, repo) = write_repo(&[("src/domain.rs", &source)]);
        let discovery = discover(&repo, &[]);
        let schema = find_schema(&discovery, "ManyAttrs");
        let citation = &schema.property_spans["id"];
        assert_citation_matches(&repo, citation);
        assert!(citation.snippet.contains("pub id: String"), "{citation:?}");
        // The attribute block cannot fit under the 16-line cap, so the
        // window starts later but still contains the field line.
        assert!(citation.start_line > 1, "{citation:?}");
    }

    #[test]
    fn directional_serde_rename_forms_pick_serialize() {
        let source = r#"#[derive(Serialize)]
pub struct Directional {
    #[serde(rename(serialize = "ser_name", deserialize = "de_name"))]
    pub value: String,
    #[serde(rename(deserialize = "only_de"))]
    pub other: String,
}

#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct DirectionalAll {
    pub run_id: String,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all_fields(serialize = "camelCase", deserialize = "snake_case"))]
pub enum DirectionalFields {
    Variant { run_id: String },
}
"#;
        let drafts = scan_source(source);
        let directional = find_draft(&drafts, "Directional");
        let names: Vec<&str> = directional
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        // `serialize` wins when both directions are present; a
        // deserialize-only spelling is still used.
        assert_eq!(names, ["ser_name", "only_de"]);
        let all = find_draft(&drafts, "DirectionalAll");
        assert_eq!(all.properties[0].name, "runId");
        let fields = find_draft(&drafts, "DirectionalFields");
        assert_eq!(
            find_property(fields, "runId").schema_type,
            SchemaType::String
        );
    }

    #[test]
    fn cfg_attr_derive_and_multiline_field_types_are_discovered() {
        let source = r#"#[cfg_attr(feature = "schema", derive(Serialize))]
pub struct Conditional {
    pub id: String,
}

#[derive(Serialize)]
pub struct MultilineField {
    pub payload: Option<
        HashMap<
            String,
            Vec<u8>,
        >,
    >,
}
"#;
        let drafts = scan_source(source);
        let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
        assert_eq!(names, ["Conditional", "MultilineField"]);
        let multiline = find_draft(&drafts, "MultilineField");
        let payload = find_property(multiline, "payload");
        assert_eq!(payload.schema_type, SchemaType::Object);
        assert!(payload.citation.end_line > payload.citation.start_line);
    }

    #[test]
    fn cfg_attr_wrapped_serde_options_are_parsed() {
        let source = r#"#[derive(Serialize)]
#[cfg_attr(feature = "schema", serde(rename_all = "camelCase"))]
pub struct CfgSerde {
    #[cfg_attr(feature = "schema", serde(rename = "identifier", default))]
    pub id: String,
    #[cfg_attr(
        feature = "schema",
        serde(skip_serializing_if = "String::is_empty"),
    )]
    pub note: String,
}
"#;
        let drafts = scan_source(source);
        let schema = find_draft(&drafts, "CfgSerde");
        let names: Vec<&str> = schema
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(names, ["identifier", "note"]);
        assert!(!find_property(schema, "identifier").required);
        assert!(!find_property(schema, "note").required);
    }

    #[test]
    fn item_defining_macros_are_scanned_transparently() {
        let source = r#"cfg_if! {
    if #[cfg(feature = "sim")] {
        #[derive(Serialize)]
        pub struct FromCfgIf {
            pub id: String,
        }
    } else {
        #[derive(Serialize)]
        pub struct ElseCfgIf {
            pub other: u8,
        }
    }
}

pin_project! {
    #[derive(Serialize)]
    pub struct Pinned {
        #[pin]
        pub inner: String,
    }
}

quote! {
    #[derive(Serialize)]
    pub struct Phantom { pub id: String }
}
"#;
        let drafts = scan_source(source);
        let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
        assert_eq!(names, ["FromCfgIf", "ElseCfgIf", "Pinned"]);
    }

    #[test]
    fn status_symbols_and_implicit_ok_markers_match_the_axum_blueprint() {
        let adapter = RustAxumAdapter;
        for (code, symbol) in [
            (200, "StatusCode::OK"),
            (201, "StatusCode::CREATED"),
            (202, "StatusCode::ACCEPTED"),
            (204, "StatusCode::NO_CONTENT"),
            (301, "StatusCode::MOVED_PERMANENTLY"),
            (304, "StatusCode::NOT_MODIFIED"),
            (400, "StatusCode::BAD_REQUEST"),
            (401, "StatusCode::UNAUTHORIZED"),
            (402, "StatusCode::PAYMENT_REQUIRED"),
            (403, "StatusCode::FORBIDDEN"),
            (404, "StatusCode::NOT_FOUND"),
            (405, "StatusCode::METHOD_NOT_ALLOWED"),
            (408, "StatusCode::REQUEST_TIMEOUT"),
            (409, "StatusCode::CONFLICT"),
            (413, "StatusCode::PAYLOAD_TOO_LARGE"),
            (415, "StatusCode::UNSUPPORTED_MEDIA_TYPE"),
            (418, "StatusCode::IM_A_TEAPOT"),
            (422, "StatusCode::UNPROCESSABLE_ENTITY"),
            (429, "StatusCode::TOO_MANY_REQUESTS"),
            (500, "StatusCode::INTERNAL_SERVER_ERROR"),
            (501, "StatusCode::NOT_IMPLEMENTED"),
            (502, "StatusCode::BAD_GATEWAY"),
            (503, "StatusCode::SERVICE_UNAVAILABLE"),
            (504, "StatusCode::GATEWAY_TIMEOUT"),
        ] {
            assert_eq!(adapter.status_symbols(code), [symbol], "code {code}");
        }
        for code in [100u16, 203, 305, 407, 599] {
            assert!(adapter.status_symbols(code).is_empty(), "code {code}");
        }
        assert_eq!(
            adapter.implicit_ok_markers(),
            ["Json(", "map(Json)", "IntoResponse", "(StatusCode::OK"]
        );
    }

    #[test]
    fn bare_json_constructor_in_map_anchors_only_implicit_200() {
        let adapter = RustAxumAdapter;
        let bound = crate::adapters::AdapterAnchorRules::new(&adapter);
        let rules = bound.rules();
        for text in ["lookup(&id).map(Json)", "result.map(Json)"] {
            assert!(crate::io::citation_reader::status_code_anchor_matches(
                text, 200, &rules
            ));
            assert!(!crate::io::citation_reader::status_code_anchor_matches(
                text, 201, &rules
            ));
        }
        assert!(!crate::io::citation_reader::status_code_anchor_matches(
            r#"let message = "lookup.map(Json)";"#,
            200,
            &rules,
        ));
    }

    #[test]
    fn adapter_anchor_rules_accept_axum_status_symbols_and_ok_markers() {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("server.rs"),
            "async fn missing() -> StatusCode {\n    StatusCode::NOT_FOUND\n}\nasync fn ok() -> Json<Value> {\n    Json(value)\n}\nasync fn mapped() -> Result<Json<Value>, String> {\n    lookup(&id).map(Json)\n}\n",
        )
        .expect("write server");
        let reader = CitationReader::new(dir.path()).expect("reader");
        let adapter = RustAxumAdapter;
        let bound = crate::adapters::AdapterAnchorRules::new(&adapter);

        let status_request = ElementRequest::new(
            "route:GET /missing",
            ElementKind::StatusCode,
            "/responses/404",
            SourceKind::LlmDraft,
            crate::io::citation_reader::Citation {
                file: "server.rs".to_owned(),
                start_line: 2,
                end_line: 2,
                snippet: "    StatusCode::NOT_FOUND".to_owned(),
            },
            AnchorTarget::status_code(404),
        );
        assert!(
            reader
                .verify_element_citation(&status_request, &bound.rules())
                .is_kept()
        );

        let ok_request = ElementRequest::new(
            "route:GET /ok",
            ElementKind::StatusCode,
            "/responses/200",
            SourceKind::LlmDraft,
            crate::io::citation_reader::Citation {
                file: "server.rs".to_owned(),
                start_line: 5,
                end_line: 5,
                snippet: "    Json(value)".to_owned(),
            },
            AnchorTarget::status_code(200),
        );
        assert!(
            reader
                .verify_element_citation(&ok_request, &bound.rules())
                .is_kept()
        );
        assert!(
            !reader
                .verify_element_citation(&ok_request, &AnchorRules::empty())
                .is_kept()
        );

        let mapped_request = ElementRequest::new(
            "route:GET /mapped",
            ElementKind::StatusCode,
            "/responses/200",
            SourceKind::LlmDraft,
            crate::io::citation_reader::Citation {
                file: "server.rs".to_owned(),
                start_line: 8,
                end_line: 8,
                snippet: "    lookup(&id).map(Json)".to_owned(),
            },
            AnchorTarget::status_code(200),
        );
        assert!(
            reader
                .verify_element_citation(&mapped_request, &bound.rules())
                .is_kept()
        );
        let non_ok_request = ElementRequest::new(
            "route:GET /mapped",
            ElementKind::StatusCode,
            "/responses/201",
            SourceKind::LlmDraft,
            crate::io::citation_reader::Citation {
                file: "server.rs".to_owned(),
                start_line: 8,
                end_line: 8,
                snippet: "    lookup(&id).map(Json)".to_owned(),
            },
            AnchorTarget::status_code(201),
        );
        assert!(
            !reader
                .verify_element_citation(&non_ok_request, &bound.rules())
                .is_kept()
        );
    }
    #[test]
    fn excludes_test_directories_and_cfg_test_items_by_default() {
        let production = r#"use axum::{Router, routing::get};

fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() -> &'static str { "ok" }
"#;
        let with_cfg_test = r#"use axum::{Router, routing::get};

fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}

#[cfg(test)]
mod tests {
    use axum::{Router, routing::get};

    fn test_router() -> Router {
        Router::new().route("/api/test-module", get(mock))
    }

    async fn mock() {}
}

#[cfg(test)]
fn cfg_test_router() -> Router {
    Router::new().route("/api/test-fn", get(mock))
}

pub struct ProductionConfig {
    pub name: String,
    #[cfg(test)]
    pub test_only: bool,
}

#[cfg(test)]
fn generic_test_router<T, U>(_values: (T, U)) -> Router {
    Router::new().route("/api/test-generic", get(mock))
}

#[cfg(all(test, feature = "extra"))]
mod extra_tests {
    fn extra_router() -> Router {
        Router::new().route("/api/test-all", get(mock))
    }
}

async fn prod() -> &'static str { "ok" }
async fn mock() {}
"#;
        let simple = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/api/test-file", get(mock))
}
async fn mock() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/lib.rs", with_cfg_test),
            ("src/plain.rs", production),
            ("tests/integration.rs", simple),
            ("benches/bench.rs", simple),
            ("examples/example.rs", simple),
            ("crates/sub/tests/nested.rs", simple),
        ]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"], "test routes must be skipped");
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.reason == "test_code")
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(
            test_exclusions,
            [
                "benches/bench.rs",
                "crates/sub/tests/nested.rs",
                "examples/example.rs",
                "src/lib.rs",
                "tests/integration.rs"
            ]
        );
        assert!(
            default
                .exclusions
                .iter()
                .all(|exclusion| exclusion.is_test_code())
        );

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(
            included_paths,
            [
                "/api/prod",
                "/api/test-all",
                "/api/test-file",
                "/api/test-fn",
                "/api/test-generic",
                "/api/test-module"
            ]
        );
        assert!(
            included
                .exclusions
                .iter()
                .all(|exclusion| exclusion.reason != "test_code"),
            "{:?}",
            included.exclusions
        );
    }

    #[test]
    fn cfg_test_masks_preceding_attribute_group_on_structs_and_fields() {
        let source = r#"use serde::Serialize;

#[derive(Serialize)]
// comment between attributes is part of the masked group
#[cfg(test)]
struct TestOnly {
    pub test_id: String,
}

pub struct Production {
    pub name: String,
}

#[derive(Serialize)]
pub struct Mixed {
    #[serde(rename = "test_only")]
    #[cfg(test)]
    pub hidden: String,
    pub visible: String,
}

#[derive(Serialize)]
pub struct Window {
    #[serde(rename = "before")]
    /* block comment between attributes */
    #[cfg(test)]
    pub test_field: String,
    pub after: String,
}
"#;
        let (_dir, repo) = write_repo(&[("src/domain.rs", source)]);
        let discovery = discover(&repo, &[]);
        let names: Vec<&str> = discovery
            .schemas
            .iter()
            .map(|schema| schema.name.as_str())
            .collect();
        assert_eq!(names, ["Mixed", "Window"]);
        assert!(
            !discovery
                .schemas
                .iter()
                .any(|schema| schema.name == "TestOnly"),
            "cfg(test) struct must be masked"
        );
        assert!(
            !discovery
                .schemas
                .iter()
                .any(|schema| schema.name == "Production"),
            "preceding derive must not leak onto the production struct"
        );

        let mixed = find_schema(&discovery, "Mixed");
        assert!(!mixed.property_spans.contains_key("test_only"));
        assert!(!mixed.property_metadata.contains_key("test_only"));
        assert!(!mixed.property_spans.contains_key("hidden"));
        let visible = &mixed.property_metadata["visible"];
        assert_eq!(visible.rust_name, "visible");
        assert_eq!(visible.wire_name, "visible");
        assert_eq!(visible.schema_type, SchemaType::String);
        assert!(visible.required);

        let window = find_schema(&discovery, "Window");
        assert!(!window.property_metadata.contains_key("before"));
        assert!(!window.property_metadata.contains_key("test_field"));
        let after = &window.property_metadata["after"];
        assert_eq!(after.rust_name, "after");
        assert_eq!(after.wire_name, "after");
        assert_eq!(after.schema_type, SchemaType::String);
        assert!(after.required);
    }

    #[test]
    fn mask_cfg_test_items_preserves_comments_strings_and_non_test_cfgs() {
        let source = r##"// #[cfg(test)] mod commented;
const TEXT: &str = "#[cfg(test)] mod in_string { }";
const RAW: &str = r#"#[cfg(test)] mod in_raw { }"#;
#[cfg(test)]
use axum::Router as TestRouter;
#[cfg(not(test))]
pub fn not_test() {}
#[cfg(any(test, feature = "mock"))]
pub fn any_test() {}
#[cfg(all(test, feature = "mock"))]
pub fn all_test() {}
"##;
        let (masked, changed) = mask_cfg_test_items(source);
        assert!(changed);
        assert_eq!(masked.lines().count(), source.lines().count());
        assert!(masked.contains("// #[cfg(test)] mod commented;"));
        assert!(masked.contains("const TEXT: &str = \"#[cfg(test)] mod in_string { }\";"));
        assert!(masked.contains("const RAW: &str = r#\"#[cfg(test)] mod in_raw { }\"#;"));
        assert!(!masked.contains("TestRouter"));
        assert!(masked.contains("#[cfg(not(test))]"));
        assert!(masked.contains("pub fn not_test()"));
        assert!(masked.contains("#[cfg(any(test, feature = \"mock\"))]"));
        assert!(masked.contains("pub fn any_test()"));
        assert!(!masked.contains("pub fn all_test()"));

        let file_test = "#![cfg(test)]\nuse axum::Router;\nfn build() -> Router { todo!() }\n";
        let (file_masked, file_changed) = mask_cfg_test_items(file_test);
        assert!(file_changed);
        assert!(!file_masked.contains("fn build"));
        assert_eq!(file_masked.lines().count(), file_test.lines().count());
    }

    #[test]
    fn cfg_not_test_and_cfg_any_test_routes_are_not_masked() {
        let source = r#"use axum::{Router, routing::get};
#[cfg(not(test))]
fn not_test_router() -> Router {
    Router::new().route("/api/not-test", get(handler))
}
#[cfg(any(test, feature = "mock"))]
fn any_test_router() -> Router {
    Router::new().route("/api/any-test", get(handler))
}
#[cfg(all(test, feature = "mock"))]
fn all_test_router() -> Router {
    Router::new().route("/api/all-test", get(handler))
}
async fn handler() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        let mut paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        paths.sort_unstable();
        assert_eq!(paths, ["/api/any-test", "/api/not-test"]);
    }

    #[test]
    fn cfg_test_inner_attribute_in_nested_module_is_bounded_to_that_module() {
        let source = r#"use axum::{Router, routing::get};

mod inner {
    #![cfg(test)]
    pub fn test_router() -> Router {
        Router::new().route("/api/test-inner", get(test_handler))
    }
}

pub fn build() -> Router {
    Router::new().route("/api/after", get(after))
}

async fn test_handler() {}
async fn after() {}
"#;
        let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
        let discovery = discover(&repo, &[]);
        let paths: Vec<&str> = discovery
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/after"]);

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(included_paths, ["/api/after", "/api/test-inner"]);
    }

    #[test]
    fn excludes_out_of_line_cfg_test_modules_and_path_attributes_by_default() {
        let lib = r#"use axum::{Router, routing::get};

#[cfg(test)]
mod tests;

#[path = "path_support_tests.rs"]
#[cfg(test)]
mod path_support_tests;

mod production;

pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/out-of-line", get(out_of_line_handler))
}
async fn out_of_line_handler() {}
"#;
        let path_source = r#"use axum::{Router, routing::get};
pub fn path_router() -> Router {
    Router::new().route("/api/path-attr", get(path_attr_handler))
}
async fn path_attr_handler() {}
"#;
        let production_source = r#"use axum::{Router, routing::get};
pub fn production_router() -> Router {
    Router::new().route("/api/production-module", get(production_handler))
}
async fn production_handler() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/lib.rs", lib),
            ("src/tests.rs", tests_source),
            ("src/path_support_tests.rs", path_source),
            ("src/production.rs", production_source),
        ]);

        let default = discover(&repo, &[]);
        let mut paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        paths.sort_unstable();
        assert_eq!(paths, ["/api/prod", "/api/production-module"]);

        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(
            test_exclusions,
            ["src/lib.rs", "src/path_support_tests.rs", "src/tests.rs"]
        );

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(
            included_paths,
            [
                "/api/out-of-line",
                "/api/path-attr",
                "/api/prod",
                "/api/production-module"
            ]
        );
        assert!(
            included
                .exclusions
                .iter()
                .all(|exclusion| !exclusion.is_test_code()),
            "{:?}",
            included.exclusions
        );
    }

    #[test]
    fn excludes_out_of_line_cfg_test_directory_modules_by_default() {
        let lib = r#"use axum::{Router, routing::get};
#[cfg(test)]
mod tests;
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let mod_rs = r#"use axum::{Router, routing::get};
mod helpers;
pub fn test_router() -> Router {
    Router::new().route("/api/tests-mod", get(mod_handler))
}
async fn mod_handler() {}
"#;
        let helpers_rs = r#"use axum::{Router, routing::get};
pub fn helper_router() -> Router {
    Router::new().route("/api/tests-helper", get(helper_handler))
}
async fn helper_handler() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/lib.rs", lib),
            ("src/tests/mod.rs", mod_rs),
            ("src/tests/helpers.rs", helpers_rs),
        ]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(
            test_exclusions,
            ["src/lib.rs", "src/tests/helpers.rs", "src/tests/mod.rs"]
        );

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(
            included_paths,
            ["/api/prod", "/api/tests-helper", "/api/tests-mod"]
        );
    }

    #[test]
    fn excludes_out_of_line_cfg_test_module_inside_inline_module() {
        let lib = r#"use axum::{Router, routing::get};
mod outer {
    #[cfg(test)]
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/inline-test", get(inline_handler))
}
async fn inline_handler() {}
"#;
        let (_dir, repo) = write_repo(&[("src/lib.rs", lib), ("src/outer/tests.rs", tests_source)]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(test_exclusions, ["src/lib.rs", "src/outer/tests.rs"]);

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(included_paths, ["/api/inline-test", "/api/prod"]);
        assert!(
            included
                .exclusions
                .iter()
                .all(|exclusion| !exclusion.is_test_code()),
            "{:?}",
            included.exclusions
        );
    }

    #[test]
    fn excludes_nested_inline_cfg_test_module_paths() {
        let lib = r#"use axum::{Router, routing::get};
mod outer {
    mod inner {
        #[cfg(test)]
        mod tests;
    }
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/nested-test", get(nested_handler))
}
async fn nested_handler() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/lib.rs", lib),
            ("src/outer/inner/tests.rs", tests_source),
        ]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(test_exclusions, ["src/lib.rs", "src/outer/inner/tests.rs"]);

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(included_paths, ["/api/nested-test", "/api/prod"]);
    }

    #[test]
    fn inline_module_cfg_test_attribute_is_inherited_by_out_of_line_children() {
        let lib = r#"use axum::{Router, routing::get};
#[cfg(test)]
mod outer {
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/inherited-test", get(inherited_handler))
}
async fn inherited_handler() {}
"#;
        let (_dir, repo) = write_repo(&[("src/lib.rs", lib), ("src/outer/tests.rs", tests_source)]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(test_exclusions, ["src/lib.rs", "src/outer/tests.rs"]);

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(included_paths, ["/api/inherited-test", "/api/prod"]);
    }

    #[test]
    fn inline_module_path_attribute_redirects_out_of_line_child_module() {
        let lib = r#"use axum::{Router, routing::get};
#[path = "custom"]
mod outer {
    #[cfg(test)]
    mod tests;
}
mod another {
    #[path = "override_tests.rs"]
    #[cfg(test)]
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let custom_tests = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/custom-test", get(custom_handler))
}
async fn custom_handler() {}
"#;
        let override_tests = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/override-test", get(override_handler))
}
async fn override_handler() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/lib.rs", lib),
            ("src/custom/tests.rs", custom_tests),
            ("src/another/override_tests.rs", override_tests),
        ]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(
            test_exclusions,
            [
                "src/another/override_tests.rs",
                "src/custom/tests.rs",
                "src/lib.rs"
            ]
        );

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(
            included_paths,
            ["/api/custom-test", "/api/override-test", "/api/prod"]
        );
    }

    #[test]
    fn out_of_line_path_attribute_in_non_root_module_resolves_against_source_directory() {
        let lib = r#"use axum::{Router, routing::get};
mod foo;
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let foo = r#"#[cfg(test)]
#[path = "bar.rs"]
mod tests;
"#;
        let bar = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/foo-bar-test", get(bar_handler))
}
async fn bar_handler() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/lib.rs", lib),
            ("src/foo.rs", foo),
            ("src/bar.rs", bar),
        ]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(test_exclusions, ["src/bar.rs", "src/foo.rs"]);

        let included = RustAxumAdapter
            .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
            .expect("discover including tests");
        let mut included_paths: Vec<&str> = included
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        included_paths.sort_unstable();
        assert_eq!(included_paths, ["/api/foo-bar-test", "/api/prod"]);
        assert!(
            included
                .exclusions
                .iter()
                .all(|exclusion| !exclusion.is_test_code()),
            "{:?}",
            included.exclusions
        );
    }

    #[test]
    fn production_sibling_inline_module_out_of_line_child_is_discovered() {
        let lib = r#"use axum::{Router, routing::get};
mod outer {
    mod real;
}
mod other {
    #[cfg(test)]
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
        let real_source = r#"use axum::{Router, routing::get};
pub fn real_router() -> Router {
    Router::new().route("/api/real", get(real_handler))
}
async fn real_handler() {}
"#;
        let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/other-test", get(other_handler))
}
async fn other_handler() {}
"#;
        let (_dir, repo) = write_repo(&[
            ("src/lib.rs", lib),
            ("src/outer/real.rs", real_source),
            ("src/other/tests.rs", tests_source),
        ]);

        let default = discover(&repo, &[]);
        let paths: Vec<&str> = default
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect();
        assert_eq!(paths, ["/api/prod", "/api/real"]);
        let test_exclusions: Vec<&str> = default
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.is_test_code())
            .map(|exclusion| exclusion.path.as_str())
            .collect();
        assert_eq!(test_exclusions, ["src/lib.rs", "src/other/tests.rs"]);
    }
}
