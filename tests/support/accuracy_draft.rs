//! Scripted drafter for the accuracy benchmark harness.
//!
//! This stands in for a drafting agent: it answers each claimed task with a
//! typed `DraftFragment` built from the claim payload's self-contained source
//! spans, typed property metadata, and schema index, plus the source text of
//! the file the payload cites. It never consults Nasca's assembled output,
//! and the fixtures' expected contracts are written independently from the
//! source.
//!
//! The rules are deliberately bounded (they generalize the rules an earlier
//! `.scratch` benchmark script used over the four fixtures):
//!
//! - **Schema**: one property per `property_spans` entry with the metadata's
//!   type and requiredness; array properties get an `items` schema from
//!   `item_type`. The declaration span is the schema citation.
//! - **Route**: the raw path and method come from the claim's target key.
//!   Path parameters are declared from the path template (required, string,
//!   cited from the handler span when it names them). `Query<Struct>`
//!   parameters are declared from the struct's fields in the cited tree.
//!   `Json<Type>` / `Request<..., Type>` bodies become a `$ref` when the type
//!   is in the verified `schema_index`. Responses come from the handler's
//!   return type and body lines (axum), the `res.status(N)`/`res.json(` chain
//!   (Express), or `self.json(...)`/`status_code=` (Home Assistant). Security
//!   is drafted only when the claim payload or a cited line anchors it
//!   (`requires_auth`, `middleware::from_fn`).
//!
//! Framework dispatch is by cited file extension (`.rs` axum, `.js`/`.ts`
//! Express, `.py` Home Assistant), which is exactly what the drafter sees.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use nasca::app::{ClaimPayload, SourceSpan};
use nasca::core::discovery::{Method, Transport};
use nasca::core::fragment::{
    Citation, DraftFragment, ParameterDraft, ParameterLocation, PropertyDraft, RequestBodyDraft,
    ResponseDraft, RouteFragment, SchemaFragment, SchemaType, SecurityDraft,
};
use nasca::io::store::TaskKind;

/// Scripted drafter over one fixture checkout.
pub struct ScriptedDrafter {
    repo: PathBuf,
}

/// One struct/interface field read from source for query parameters.
struct SourceField {
    name: String,
    schema_type: SchemaType,
    required: bool,
    citation: Citation,
}

impl ScriptedDrafter {
    /// Create a drafter that reads source files under `repo`.
    pub fn new(repo: impl Into<PathBuf>) -> Self {
        Self { repo: repo.into() }
    }

    /// Draft one fragment for `claim`, or `None` for task kinds the scripted
    /// agent does not answer (requeue tasks).
    pub fn draft(&self, claim: &ClaimPayload) -> Option<DraftFragment> {
        match claim.kind {
            TaskKind::Schema => Some(self.draft_schema(claim)),
            TaskKind::Route => self.draft_route(claim),
            TaskKind::Requeue => None,
        }
    }

    fn draft_schema(&self, claim: &ClaimPayload) -> DraftFragment {
        let spans = &claim.source_spans;
        let declaration = spans
            .declaration_span
            .clone()
            .expect("schema claim carries a declaration span");
        let source_kind = claim
            .source_kind
            .expect("schema claim carries a draft source kind");
        let mut properties = BTreeMap::new();
        for (wire_name, span) in &spans.property_spans {
            let metadata = spans.property_metadata.get(wire_name);
            let schema_type = metadata.map_or(SchemaType::String, |meta| meta.schema_type);
            let required = metadata.is_some_and(|meta| meta.required);
            let items = if schema_type == SchemaType::Array {
                metadata.and_then(|meta| meta.item_type).map(|item_type| {
                    Box::new(PropertyDraft {
                        constraints: nasca::core::fragment::Constraints::default(),
                        pattern: None,
                        nullable: false,
                        schema_type: item_type,
                        format: None,
                        schema_ref: None,
                        required: true,
                        citation: span.clone(),
                        description: None,
                        properties: BTreeMap::new(),
                        items: None,
                    })
                })
            } else {
                None
            };
            properties.insert(
                wire_name.clone(),
                PropertyDraft {
                    constraints: nasca::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: metadata.and_then(|meta| meta.nullable).unwrap_or(false),
                    schema_type,
                    format: None,
                    schema_ref: None,
                    required,
                    citation: span.clone(),
                    description: None,
                    properties: BTreeMap::new(),
                    items,
                },
            );
        }
        DraftFragment::Schema(SchemaFragment {
            constraints: nasca::core::fragment::Constraints::default(),
            schema_type: nasca::core::fragment::SchemaType::Object,
            task_id: claim.task_id.clone(),
            name: claim.target_key.clone(),
            source_kind,
            citation: declaration,
            description: None,
            properties,
        })
    }

    fn draft_route(&self, claim: &ClaimPayload) -> Option<DraftFragment> {
        let (method, path) = claim.target_key.split_once(' ')?;
        let method = method_from_str(method)?;
        let route_span = claim.source_spans.route_span.clone()?;
        let handler_span = claim
            .source_spans
            .handler_span
            .clone()
            .unwrap_or_else(|| route_span.clone());
        let source = self.read_source(&route_span.file)?;
        let lines: Vec<&str> = source.lines().collect();
        let schema_names: BTreeSet<&str> = claim
            .schema_index
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        let is_rust = route_span.file.ends_with(".rs");
        let is_python = route_span.file.ends_with(".py");
        let is_js = !is_rust && !is_python;

        let mut parameters = Vec::new();
        for name in path_parameter_names(path) {
            let citation = if is_js {
                callback_lines(&lines, handler_span.start_line as usize)
                    .iter()
                    .find(|(_, line)| line.contains(&format!("params.{name}")))
                    .map_or_else(
                        || handler_span.clone(),
                        |(number, line)| line_citation(&handler_span.file, *number, line),
                    )
            } else if contains_identifier(&handler_span.snippet, &name) {
                handler_span.clone()
            } else {
                route_span.clone()
            };
            parameters.push(parameter(
                &name,
                ParameterLocation::Path,
                true,
                SchemaType::String,
                citation,
            ));
        }
        if let Some(type_name) = query_struct_type(&handler_span.snippet)
            && let Some(fields) = struct_fields(&self.repo, &type_name)
        {
            for field in fields {
                parameters.push(parameter(
                    &field.name,
                    ParameterLocation::Query,
                    field.required,
                    field.schema_type,
                    field.citation,
                ));
            }
        }

        let request_body = request_body_type(&handler_span.snippet)
            .filter(|type_name| schema_names.contains(type_name.as_str()))
            .map(|type_name| RequestBodyDraft {
                items: None,
                content_type: "application/json".to_owned(),
                required: false,
                schema_ref: Some(type_name),
                properties: BTreeMap::new(),
                citation: handler_span.clone(),
                description: None,
            });

        let responses = if is_rust {
            self.axum_responses(&handler_span, &lines, &schema_names)
        } else if is_python {
            self.ha_responses(&handler_span, &lines, &schema_names)
        } else {
            self.express_responses(&handler_span, &lines, &schema_names)
        };

        let security = if is_rust {
            first_line_citation(&route_span.file, &lines, "middleware::from_fn").map(|citation| {
                SecurityDraft {
                    scheme: "bearer".to_owned(),
                    name: "bearerAuth".to_owned(),
                    header_name: None,
                    citation,
                    location: None,
                    cookie_name: None,
                }
            })
        } else if is_python {
            claim
                .security
                .filter(|hint| hint.requires_auth)
                .filter(|_| route_span.snippet.contains("requires_auth"))
                .map(|_| SecurityDraft {
                    scheme: "bearer".to_owned(),
                    name: "bearerAuth".to_owned(),
                    header_name: None,
                    citation: route_span.clone(),
                    location: None,
                    cookie_name: None,
                })
        } else {
            None
        };

        Some(DraftFragment::Route(Box::new(RouteFragment {
            task_id: claim.task_id.clone(),
            method,
            operation_id: None,
            path: path.to_owned(),
            transport: claim.transport.unwrap_or(Transport::Http),
            operation_citation: route_span,
            handler_citation: handler_span,
            summary: None,
            description: None,
            security,
            security_alternatives: Vec::new(),
            parameters,
            request_body,
            responses,
        })))
    }

    /// axum responses from the handler's return type plus the status symbols
    /// in its body and in the router's middleware.
    fn axum_responses(
        &self,
        handler: &SourceSpan,
        lines: &[&str],
        schema_names: &BTreeSet<&str>,
    ) -> BTreeMap<String, ResponseDraft> {
        let return_type = handler
            .snippet
            .split_once("->")
            .map(|(_, rest)| rest.trim())
            .unwrap_or("");
        let type_schemas: Vec<&str> = schema_names
            .iter()
            .copied()
            .filter(|name| contains_identifier(return_type, name))
            .collect();
        let body = function_body(lines, handler.start_line as usize);
        let symbols = status_symbols_in(&handler.file, &body);
        let mut responses = BTreeMap::new();

        let mut success_status = 200u16;
        let mut success_schema = None;
        if return_type.starts_with("(StatusCode") {
            if let Some((code, _)) = symbols.first() {
                success_status = *code;
            }
            success_schema = type_schemas.first().copied();
        } else if return_type.contains("Result<") {
            success_schema = type_schemas.first().copied();
            if let Some((code, citation)) = symbols.iter().find(|(code, _)| *code != 200) {
                responses.insert(
                    code.to_string(),
                    ResponseDraft {
                        items: None,
                        content_type: None,
                        schema_ref: None,
                        properties: BTreeMap::new(),
                        headers: BTreeMap::new(),
                        citation: citation.clone(),
                        description: None,
                        sse: None,
                    },
                );
            }
        } else if return_type.contains("Json<") {
            success_schema = type_schemas.first().copied();
        } else if return_type.starts_with("StatusCode") {
            if let Some((code, citation)) = symbols.first() {
                responses.insert(
                    code.to_string(),
                    ResponseDraft {
                        items: None,
                        content_type: None,
                        schema_ref: None,
                        properties: BTreeMap::new(),
                        headers: BTreeMap::new(),
                        citation: citation.clone(),
                        description: None,
                        sse: None,
                    },
                );
            }
            add_middleware_unauthorized(&mut responses, handler, lines);
            return responses;
        }

        let success_symbol = STATUS_SYMBOLS
            .iter()
            .find(|(_, code)| *code == success_status)
            .map(|(symbol, _)| *symbol);
        let success_citation = success_symbol
            .and_then(|symbol| {
                body.iter()
                    .find(|(_, line)| line.contains(symbol))
                    .map(|(number, line)| line_citation(&handler.file, *number, line))
            })
            .or_else(|| {
                body.iter()
                    .rev()
                    .find(|(_, line)| line.contains("Json("))
                    .map(|(number, line)| line_citation(&handler.file, *number, line))
            })
            .unwrap_or_else(|| handler.clone());
        responses.insert(
            success_status.to_string(),
            ResponseDraft {
                items: None,
                content_type: success_schema.map(|_| "application/json".to_owned()),
                schema_ref: success_schema.map(str::to_owned),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: success_citation,
                description: None,
                sse: None,
            },
        );
        add_middleware_unauthorized(&mut responses, handler, lines);
        responses
    }

    /// Express responses from the `res.status(N)`/`res.json(` chain following
    /// the route declaration.
    fn express_responses(
        &self,
        handler: &SourceSpan,
        lines: &[&str],
        schema_names: &BTreeSet<&str>,
    ) -> BTreeMap<String, ResponseDraft> {
        let callback = callback_lines(lines, handler.start_line as usize);
        let response_type = generic_argument(&handler.snippet, "Response<")
            .map(|argument| argument.trim().trim_end_matches("[]").to_owned())
            .filter(|name| schema_names.contains(name.as_str()));
        let mut responses = BTreeMap::new();
        let Some((number, line)) = callback.iter().find(|(_, line)| {
            line.contains(".json(")
                || line.contains(".send(")
                || line.contains(".end(")
                || line.contains(".sendStatus(")
        }) else {
            return responses;
        };
        let status = status_number(line).unwrap_or(200);
        responses.insert(
            status.to_string(),
            ResponseDraft {
                items: None,
                content_type: response_type
                    .as_ref()
                    .map(|_| "application/json".to_owned()),
                schema_ref: response_type,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: line_citation(&handler.file, *number, line),
                description: None,
                sse: None,
            },
        );
        responses
    }

    /// Home Assistant responses from `self.json(...)`/`self.json_message(...)`
    /// in the method body.
    fn ha_responses(
        &self,
        handler: &SourceSpan,
        lines: &[&str],
        schema_names: &BTreeSet<&str>,
    ) -> BTreeMap<String, ResponseDraft> {
        let body = method_body(lines, handler.start_line as usize);
        let return_type = handler
            .snippet
            .split_once("->")
            .map(|(_, rest)| rest.trim().trim_end_matches(':').trim())
            .unwrap_or("");
        let response_type = schema_names
            .iter()
            .copied()
            .find(|name| contains_identifier(return_type, name))
            .map(str::to_owned);
        let mut responses = BTreeMap::new();
        for (number, line) in &body {
            if !(line.contains("self.json(") || line.contains("self.json_message(")) {
                continue;
            }
            let status = status_number(line).unwrap_or(200);
            responses.insert(
                status.to_string(),
                ResponseDraft {
                    items: None,
                    content_type: response_type
                        .as_ref()
                        .map(|_| "application/json".to_owned()),
                    schema_ref: response_type.clone(),
                    properties: BTreeMap::new(),
                    headers: BTreeMap::new(),
                    citation: line_citation(&handler.file, *number, line),
                    description: None,
                    sse: None,
                },
            );
        }
        responses
    }

    fn read_source(&self, relative: &str) -> Option<String> {
        fs::read_to_string(self.repo.join(relative)).ok()
    }
}

/// Router-level middleware (`route_layer`) applies to every route in the
/// router, so its rejection status is part of every operation.
fn add_middleware_unauthorized(
    responses: &mut BTreeMap<String, ResponseDraft>,
    handler: &SourceSpan,
    lines: &[&str],
) {
    if !lines
        .iter()
        .any(|line| line.contains("middleware::from_fn"))
    {
        return;
    }
    if let Some(citation) = first_line_citation(&handler.file, lines, "StatusCode::UNAUTHORIZED") {
        responses.entry("401".to_owned()).or_insert(ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation,
            description: None,
            sse: None,
        });
    }
}

fn parameter(
    name: &str,
    location: ParameterLocation,
    required: bool,
    schema_type: SchemaType,
    citation: Citation,
) -> ParameterDraft {
    ParameterDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        name: name.to_owned(),
        location,
        required,
        schema_type,
        format: None,
        pattern: None,
        citation,
        description: None,
    }
}

fn method_from_str(method: &str) -> Option<Method> {
    match method.to_ascii_uppercase().as_str() {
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

/// Template variable names in a raw route path (`{id}`, `{id:\d+}`, `:id`).
fn path_parameter_names(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    for segment in path.split('/') {
        let name = if let Some(inner) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
        {
            Some(inner.split(':').next().unwrap_or(inner).to_owned())
        } else {
            segment
                .strip_prefix(':')
                .map(|rest| rest.split('(').next().unwrap_or(rest).to_owned())
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            names.push(name);
        }
    }
    names
}

/// Whether `text` contains `name` as an identifier token.
fn contains_identifier(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(offset) = text[start..].find(name) {
        let index = start + offset;
        let end = index + name.len();
        let left_ok = index == 0 || !is_ident_byte(bytes[index - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = index + 1;
    }
    false
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The schema type name inside the last `Query<...>` of a handler signature.
fn query_struct_type(snippet: &str) -> Option<String> {
    let mut found = None;
    let mut start = 0;
    while let Some(offset) = snippet[start..].find("Query<") {
        let open = start + offset + "Query<".len();
        let close = snippet[open..].find('>')? + open;
        let inner = snippet[open..close].trim();
        if !inner.is_empty() && inner.chars().next().is_some_and(char::is_uppercase) {
            found = Some(inner.to_owned());
        }
        start = close;
    }
    found
}

/// The body schema type from `Json(body): Json<T>` or an Express
/// `Request<Params, Response, Body>` generic.
///
/// Only the argument list is searched: a `Json<T>` in the return type is a
/// response, not a request body.
fn request_body_type(snippet: &str) -> Option<String> {
    let arguments = snippet.split_once("->").map_or(snippet, |(args, _)| args);
    if let Some(argument) = generic_argument(arguments, "Json<") {
        let name = argument.trim();
        if name.chars().next().is_some_and(char::is_uppercase) {
            return Some(name.to_owned());
        }
    }
    if let Some(argument) = generic_argument(arguments, "Request<") {
        let parts = split_top_level(argument);
        if let Some(body) = parts.get(2) {
            let name = body.trim();
            if name.chars().next().is_some_and(char::is_uppercase) {
                return Some(name.to_owned());
            }
        }
    }
    None
}

/// Text between the first `prefix` and its matching `>` (one level of
/// nesting is enough for the fixtures; `Request<{}, Product, CreateProduct>`
/// has no nested angle brackets).
fn generic_argument<'a>(snippet: &'a str, prefix: &str) -> Option<&'a str> {
    let open = snippet.find(prefix)? + prefix.len();
    let mut depth = 0usize;
    for (index, ch) in snippet[open..].char_indices() {
        match ch {
            '<' => depth += 1,
            '>' if depth == 0 => return Some(&snippet[open..open + index]),
            '>' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (index, ch) in text.char_indices() {
        match ch {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Lines of a top-level function body starting at `start_line` (1-based),
/// up to the closing brace at column 0.
fn function_body<'a>(lines: &'a [&'a str], start_line: usize) -> Vec<(usize, &'a str)> {
    let mut body = Vec::new();
    let mut started = false;
    for (index, line) in lines.iter().enumerate().skip(start_line.saturating_sub(1)) {
        if index + 1 > start_line && line.starts_with('}') {
            break;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("async fn") || trimmed.starts_with("fn ") {
            started = true;
        }
        if started {
            body.push((index + 1, *line));
        }
    }
    body
}

/// Lines of a Home Assistant view method starting at `start_line`, up to the
/// next method or class at the same-or-lower indentation.
fn method_body<'a>(lines: &'a [&'a str], start_line: usize) -> Vec<(usize, &'a str)> {
    let mut body = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(start_line.saturating_sub(1)) {
        if index + 1 > start_line {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if indent <= 4
                && (trimmed.starts_with("def ")
                    || trimmed.starts_with("async def ")
                    || trimmed.starts_with("class "))
            {
                break;
            }
        }
        body.push((index + 1, *line));
    }
    body
}

/// Lines of an Express route callback starting at `start_line`, up to the
/// closing `});` or a bounded window.
fn callback_lines<'a>(lines: &'a [&'a str], start_line: usize) -> Vec<(usize, &'a str)> {
    let mut body = Vec::new();
    for (index, line) in lines
        .iter()
        .enumerate()
        .skip(start_line.saturating_sub(1))
        .take(15)
    {
        body.push((index + 1, *line));
        if index + 1 > start_line && line.contains("});") {
            break;
        }
    }
    body
}

/// Explicit status in a line: `res.status(N)`, `status_code=N`, or a bare
/// numeric `status(N)`.
fn status_number(line: &str) -> Option<u16> {
    for marker in ["status(", "status_code="] {
        if let Some(index) = line.find(marker) {
            let digits: String = line[index + marker.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(code) = digits.parse() {
                return Some(code);
            }
        }
    }
    None
}

fn status_symbols_in(file: &str, body: &[(usize, &str)]) -> Vec<(u16, Citation)> {
    let mut found = Vec::new();
    for (number, line) in body {
        for (symbol, code) in STATUS_SYMBOLS {
            if line.contains(symbol) {
                found.push((*code, line_citation(file, *number, line)));
            }
        }
    }
    found
}

const STATUS_SYMBOLS: &[(&str, u16)] = &[
    ("StatusCode::OK", 200),
    ("StatusCode::CREATED", 201),
    ("StatusCode::NO_CONTENT", 204),
    ("StatusCode::BAD_REQUEST", 400),
    ("StatusCode::UNAUTHORIZED", 401),
    ("StatusCode::FORBIDDEN", 403),
    ("StatusCode::NOT_FOUND", 404),
    ("StatusCode::CONFLICT", 409),
    ("StatusCode::UNPROCESSABLE_ENTITY", 422),
    ("StatusCode::INTERNAL_SERVER_ERROR", 500),
];

fn line_citation(file: &str, number: usize, line: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: number as u32,
        end_line: number as u32,
        snippet: line.trim_end().to_owned(),
    }
}

fn first_line_citation(file: &str, lines: &[&str], needle: &str) -> Option<Citation> {
    lines.iter().enumerate().find_map(|(index, line)| {
        line.contains(needle)
            .then(|| line_citation(file, index + 1, line))
    })
}

/// Fields of the first `struct <name>` or `interface <name>` in the tree,
/// with a citation to each declaration line.
fn struct_fields(repo: &Path, name: &str) -> Option<Vec<SourceField>> {
    let mut files = Vec::new();
    collect_files(repo, &mut files);
    files.sort();
    for file in files {
        let Ok(source) = fs::read_to_string(&file) else {
            continue;
        };
        let relative = file
            .strip_prefix(repo)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            let is_declaration = trimmed.starts_with(&format!("pub struct {name}"))
                || trimmed.starts_with(&format!("struct {name}"))
                || trimmed.starts_with(&format!("export interface {name}"))
                || trimmed.starts_with(&format!("interface {name}"));
            if !is_declaration {
                continue;
            }
            let mut fields = Vec::new();
            for (offset, field_line) in lines.iter().enumerate().skip(index + 1) {
                let field_trimmed = field_line.trim();
                if field_trimmed.starts_with('}') {
                    break;
                }
                let field_trimmed = field_trimmed
                    .strip_prefix("pub ")
                    .unwrap_or(field_trimmed)
                    .trim_end_matches(',')
                    .trim_end_matches(';');
                let Some((field_name, field_type)) = field_trimmed.split_once(':') else {
                    continue;
                };
                let field_name = field_name.trim();
                if field_name.is_empty() || field_name.starts_with("//") {
                    continue;
                }
                let (schema_type, required) = map_type(field_type.trim());
                fields.push(SourceField {
                    name: field_name.to_owned(),
                    schema_type,
                    required,
                    citation: line_citation(&relative, offset + 1, field_line),
                });
            }
            return Some(fields);
        }
    }
    None
}

fn map_type(type_text: &str) -> (SchemaType, bool) {
    let (inner, required) = match type_text
        .strip_prefix("Option<")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        Some(inner) => (inner.trim(), false),
        None => (type_text, true),
    };
    let schema_type = if inner.starts_with("Vec<")
        || inner.starts_with("list[")
        || inner.ends_with("[]")
    {
        SchemaType::Array
    } else if matches!(inner, "String" | "&str" | "str" | "string") {
        SchemaType::String
    } else if inner.starts_with('u') || inner.starts_with('i') || matches!(inner, "int" | "number")
    {
        SchemaType::Integer
    } else if matches!(inner, "f32" | "f64" | "float") {
        SchemaType::Number
    } else if matches!(inner, "bool" | "boolean") {
        SchemaType::Boolean
    } else if inner.starts_with("HashMap")
        || inner.starts_with("dict[")
        || inner.starts_with("Record<")
    {
        SchemaType::Object
    } else {
        SchemaType::String
    };
    (schema_type, required)
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if !matches!(name.as_ref(), "node_modules" | "target" | ".git" | ".nasca") {
                collect_files(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}
