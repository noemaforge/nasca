//! `nasca export --format agent`: one compact Markdown view of a contract,
//! with citations inline and a character budget (issue #147).
//!
//! The view is a list of lines. What is shown and what is counted by a
//! truncation marker is decided in [`crate::core::context`]; this module makes
//! the lines. Prose (summaries, descriptions, examples) is left out: it costs
//! budget, and it is text from the repository that an agent could take for
//! instructions. The MCP prompt prints the same view.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use serde::Serialize;
use serde_json::Value;

use crate::app::{App, AppError, StaleCitation, task_requeue_reason};
use crate::completeness::CompletenessStatus;
use crate::core::bundle::Entry;
use crate::core::context::{
    Block, Contract, Group, Line, citations, costs, markers, plan, smallest,
};
use crate::core::fingerprint::{path_item_layers, resolve_local_ref};
use crate::export::{Bundle, ExportError, ExportSource, SourceMapEntry, all_operations};
use crate::io::pointer::{append_token, schema_pointer, unescape_token};
use crate::io::store::{TaskKind, TaskStatus};
use crate::signing::printable;

const SCHEMA_PREFIX: &str = "#/components/schemas/";

/// Enum values printed on one line. A line is shown or hidden as a whole, so a
/// very long one would hide everything after it.
const MAX_ENUM_VALUES: usize = 24;

/// Words that a type uses, which a schema's name could be taken for.
const TYPE_WORDS: [&str; 9] = [
    "any", "array", "boolean", "integer", "never", "null", "number", "object", "string",
];

/// The view of a contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentView {
    /// The Markdown text.
    pub markdown: String,
    /// Characters (Unicode scalar values) in the text.
    pub characters: usize,
    /// The budget, when there is one.
    pub budget: Option<usize>,
    /// Operations. All are always shown.
    pub operations: usize,
    /// What the view leaves out.
    pub omitted: Omitted,
    /// Stale citations, when the contract comes from a workspace.
    pub stale_citations: Option<usize>,
    /// The printed locations by element pointer, as `file:start-end`.
    pub citations: BTreeMap<String, String>,
}

/// Numbers of lines that the truncation markers state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Omitted {
    /// Operation details.
    pub details: usize,
    /// Schemas.
    pub schemas: usize,
    /// Fields of shown schemas.
    pub fields: usize,
    /// Attention flags.
    pub flags: usize,
}

/// Failure of an agent view.
#[derive(Debug)]
pub enum ContextError {
    /// The contract cannot be read.
    Export(ExportError),
    /// Not even the operations fit.
    BudgetTooSmall {
        /// The requested budget.
        budget: usize,
        /// The smallest budget that works.
        minimum: usize,
    },
}

impl ContextError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Export(err) => err.code(),
            Self::BudgetTooSmall { .. } => "budget_too_small",
        }
    }
}

impl std::fmt::Display for ContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Export(err) => write!(f, "{err}"),
            Self::BudgetTooSmall { budget, minimum } => write!(
                f,
                "the operations of this contract do not fit in {budget} characters; the smallest budget is {minimum}"
            ),
        }
    }
}

impl std::error::Error for ContextError {}

/// What a workspace knows beyond its contract.
#[derive(Debug, Default)]
struct Attention {
    stale: Vec<String>,
    requeued: Vec<String>,
    unknown: Vec<String>,
}

impl Attention {
    fn of(app: &App, stale: &[StaleCitation]) -> Result<Self, AppError> {
        let report = app.report()?;
        let tasks = app
            .store()
            .ok_or_else(|| AppError::WorkspaceNotOpen {
                repo_root: app.repo_root().map(PathBuf::from),
            })?
            .list_tasks(Some(TaskKind::Requeue), None)?;
        let mut requeued: Vec<String> = tasks
            .iter()
            .filter(|task| matches!(task.status, TaskStatus::Pending | TaskStatus::Claimed))
            .map(|task| {
                let id = task.id.strip_prefix("requeue:").unwrap_or(&task.id);
                match task_requeue_reason(task) {
                    Some(reason) => format!("requeued: {id} ({reason})"),
                    None => format!("requeued: {id}"),
                }
            })
            .collect();
        requeued.sort();
        Ok(Self {
            stale: stale
                .iter()
                .map(|stale| {
                    let mut line = format!("stale: {} ({})", stale.pointer, stale.drop_reason);
                    if let Some(citation) = &stale.citation {
                        let _ = write!(
                            line,
                            " at {}",
                            location(&citation.file, citation.start_line, citation.end_line)
                        );
                    }
                    line
                })
                .collect(),
            requeued,
            unknown: report
                .completeness
                .rows
                .iter()
                .filter(|row| row.status == CompletenessStatus::Unknown)
                .map(|row| {
                    let mut line = format!("unknown: {} of {}", row.capability, row.subject);
                    if let Some(reason) = &row.reason {
                        let _ = write!(line, " ({reason})");
                    }
                    line
                })
                .collect(),
        })
    }
}

/// Read the source and make its view, no longer than `budget` characters.
///
/// Unlike a bundle, the view of a workspace with stale citations is made: the
/// stale elements are left out, as in assembly, and flagged.
///
/// # Errors
///
/// See [`ContextError`].
pub fn run(source: &ExportSource, budget: Option<usize>) -> Result<AgentView, ContextError> {
    match source {
        ExportSource::Workspace(repo) => {
            let app = |err| ContextError::Export(ExportError::App(err));
            let workspace = App::open(repo).map_err(app)?;
            let (openapi, evidence, stale) = workspace.verified_outputs_and_stale().map_err(app)?;
            let attention = Attention::of(&workspace, &stale).map_err(app)?;
            let bundle = crate::export::from_workspace(openapi, evidence, repo)
                .map_err(ContextError::Export)?;
            view(&bundle, Some(&attention), budget)
        }
        ExportSource::Files { .. } => {
            let bundle = crate::export::build(source).map_err(ContextError::Export)?;
            view(&bundle, None, budget)
        }
    }
}

/// A line's text and the element it cites.
struct Text {
    text: String,
    pointer: Option<String>,
}

impl Text {
    fn line(&self) -> Line<String> {
        Line {
            cost: self.text.chars().count(),
            pointer: self.pointer.clone(),
        }
    }
}

/// An operation or schema as text.
struct Section {
    /// Path heading, when this is the first operation of its path.
    heading: String,
    head: Text,
    lines: Vec<Text>,
}

impl Section {
    fn block(&self) -> Block<String> {
        Block {
            head: self.head.line(),
            lines: self.lines.iter().map(Text::line).collect(),
        }
    }
}

fn marker_text(group: Group, number: usize) -> String {
    let (indent, one, many) = match group {
        Group::Details(_) => ("  ", "more detail", "more details"),
        Group::Schemas => ("", "schema not shown", "schemas not shown"),
        Group::Fields(_) => ("  ", "more field", "more fields"),
        Group::Flags => ("", "more flag", "more flags"),
    };
    let noun = if number == 1 { one } else { many };
    format!("{indent}- … {number} {noun}\n")
}

fn view(
    bundle: &Bundle,
    attention: Option<&Attention>,
    budget: Option<usize>,
) -> Result<AgentView, ContextError> {
    let parsed = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&bundle.openapi)
        .map_err(|err| err.to_string())
        .and_then(|yaml| serde_json::to_value(yaml).map_err(|err| err.to_string()));
    let document = parsed.map_err(|message| {
        ContextError::Export(ExportError::Input(
            crate::standalone::StandaloneError::SpecYaml {
                path: PathBuf::from(crate::app::OPENAPI_FILENAME),
                message,
            },
        ))
    })?;
    let writer = Writer {
        document: &document,
        elements: &bundle.source_map.elements,
    };
    let operations = writer.operations();
    let schemas = writer.schemas();
    let flags: Vec<Text> = attention
        .into_iter()
        .flat_map(|attention| {
            attention
                .stale
                .iter()
                .chain(&attention.requeued)
                .chain(&attention.unknown)
        })
        .map(|flag| Text {
            text: format!("- {}\n", printable(flag)),
            pointer: None,
        })
        .collect();
    let title = writer.title(bundle, operations.len(), schemas.len(), attention);
    let schema_heading = if schemas.is_empty() {
        ""
    } else {
        "\n## Schemas\n\n"
    };
    let flag_heading = if flags.is_empty() {
        ""
    } else {
        "\n## Attention\n\n"
    };

    let headings = [title.as_str(), schema_heading, flag_heading];
    let contract = Contract {
        base: headings
            .into_iter()
            .chain(
                operations
                    .iter()
                    .map(|operation| operation.heading.as_str()),
            )
            .map(|text| text.chars().count())
            .sum(),
        operations: operations.iter().map(Section::block).collect(),
        schemas: schemas.iter().map(Section::block).collect(),
        flags: flags.iter().map(Text::line).collect(),
    };
    let costs = costs(&contract, |group, number| {
        marker_text(group, number).chars().count()
    });
    let count = match budget {
        None => costs.len() - 1,
        Some(budget) => plan(&costs, budget).ok_or_else(|| ContextError::BudgetTooSmall {
            budget,
            minimum: smallest(&costs),
        })?,
    };

    let hidden = markers(&contract, count);
    let number = |group: Group| hidden.get(&group).copied().unwrap_or(0);
    let mut out = title;
    let write_lines = |out: &mut String, lines: &[Text], group: Group| {
        let number = number(group);
        for line in &lines[..lines.len() - number] {
            out.push_str(&line.text);
        }
        if number > 0 {
            out.push_str(&marker_text(group, number));
        }
    };
    for (index, operation) in operations.iter().enumerate() {
        out.push_str(&operation.heading);
        out.push_str(&operation.head.text);
        write_lines(&mut out, &operation.lines, Group::Details(index));
    }
    out.push_str(schema_heading);
    let schemas_hidden = number(Group::Schemas);
    for (index, schema) in schemas[..schemas.len() - schemas_hidden].iter().enumerate() {
        out.push_str(&schema.head.text);
        write_lines(&mut out, &schema.lines, Group::Fields(index));
    }
    if schemas_hidden > 0 {
        out.push_str(&marker_text(Group::Schemas, schemas_hidden));
    }
    out.push_str(flag_heading);
    write_lines(&mut out, &flags, Group::Flags);

    let characters = out.chars().count();
    debug_assert_eq!(characters, costs[count], "the plan is the printed length");
    let mut omitted = Omitted::default();
    for (group, number) in hidden {
        *match group {
            Group::Details(_) => &mut omitted.details,
            Group::Schemas => &mut omitted.schemas,
            Group::Fields(_) => &mut omitted.fields,
            Group::Flags => &mut omitted.flags,
        } += number;
    }
    let entries: Vec<Entry<String, (), String>> = bundle
        .source_map
        .elements
        .iter()
        .map(|(pointer, entry)| Entry {
            pointer: pointer.clone(),
            grade: (),
            citation: entry_location(entry),
        })
        .collect();
    Ok(AgentView {
        characters,
        budget,
        operations: operations.len(),
        omitted,
        stale_citations: attention.map(|attention| attention.stale.len()),
        citations: citations(&contract, &entries, count).into_iter().collect(),
        markdown: out,
    })
}

/// `file:line` or `file:start-end`.
fn location(file: &str, start: u32, end: u32) -> String {
    if start == end {
        format!("{file}:{start}")
    } else {
        format!("{file}:{start}-{end}")
    }
}

fn entry_location(entry: &SourceMapEntry) -> Option<String> {
    Some(location(
        entry.file.as_deref()?,
        entry.start_line?,
        entry.end_line?,
    ))
}

struct Writer<'a> {
    document: &'a Value,
    elements: &'a BTreeMap<String, SourceMapEntry>,
}

impl Writer<'_> {
    /// A line that ends with the evidence of `pointer`.
    fn cited(&self, indent: &str, text: &str, pointer: &str) -> Text {
        let evidence = match self.elements.get(pointer) {
            None => "no evidence".to_owned(),
            Some(entry) => match entry_location(entry) {
                None => entry.grade.clone(),
                Some(location) => format!("{} {location}", entry.grade),
            },
        };
        Text {
            text: format!("{indent}- {} [{}]\n", printable(text), printable(&evidence)),
            pointer: (!pointer.is_empty()).then(|| pointer.to_owned()),
        }
    }

    fn title(
        &self,
        bundle: &Bundle,
        operations: usize,
        schemas: usize,
        attention: Option<&Attention>,
    ) -> String {
        let info = |key: &str| {
            self.document
                .pointer(&format!("/info/{key}"))
                .and_then(Value::as_str)
                .unwrap_or("?")
        };
        let mut out = format!(
            "# {} {}\n\n",
            printable(info("title")),
            printable(info("version"))
        );
        if let Some(commit) = &bundle.manifest.commit {
            let _ = writeln!(out, "Commit: {}", printable(commit));
        }
        let servers: Vec<&str> = self
            .document
            .get("servers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|server| server.get("url")?.as_str())
            .collect();
        if !servers.is_empty() {
            let _ = writeln!(out, "Servers: {}", printable(&servers.join(", ")));
        }
        let _ = writeln!(out, "Contents: operations {operations}, schemas {schemas}");
        let absent = self.absent();
        if !absent.is_empty() {
            let _ = writeln!(out, "Not in this view: {}", absent.join(", "));
        }
        match attention {
            Some(attention) => {
                let _ = writeln!(
                    out,
                    "Attention: stale citations {}, requeued tasks {}, unknowns {}",
                    attention.stale.len(),
                    attention.requeued.len(),
                    attention.unknown.len()
                );
            }
            None => out.push_str("Attention: not known without the workspace\n"),
        }
        out.push_str(
            "A line of the contract ends with its evidence: [grade file:line]. An operation with neither a security line nor a `more details` line states no security. A name such as `Item` in a type is a schema below.\n\n## Operations\n",
        );
        out
    }

    /// Parts of the contract that have no lines here, with their numbers.
    fn absent(&self) -> Vec<String> {
        let size = |value: Option<&Value>| match value {
            Some(Value::Object(members)) => members.len(),
            Some(Value::Array(items)) => items.len(),
            _ => 0,
        };
        let paths = || {
            self.document
                .get("paths")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(serde_json::Map::values)
                .map(|item| path_item_layers(self.document, item))
        };
        let operations = all_operations(self.document);
        let mut encodings = 0;
        let mut links = 0;
        for operation in &operations {
            let request = operation.body.get("requestBody").into_iter();
            let responses = operation.body.get("responses").and_then(Value::as_object);
            for object in request.chain(responses.into_iter().flat_map(serde_json::Map::values)) {
                let object = resolve_local_ref(self.document, object, 0);
                links += size(object.get("links"));
                let content = object.get("content").and_then(Value::as_object);
                encodings += content
                    .into_iter()
                    .flat_map(serde_json::Map::values)
                    .map(|media| size(media.get("encoding")))
                    .sum::<usize>();
            }
        }
        [
            ("webhooks", size(self.document.get("webhooks"))),
            (
                "callbacks",
                operations
                    .iter()
                    .map(|operation| size(operation.body.get("callbacks")))
                    .sum(),
            ),
            (
                "unresolved path items",
                paths()
                    .filter(|layers| layers.last().is_some_and(|item| unresolved(item).is_some()))
                    .count(),
            ),
            (
                "servers of single paths or operations",
                paths()
                    .flatten()
                    .chain(operations.iter().map(|operation| operation.body))
                    .map(|value| size(value.get("servers")))
                    .sum(),
            ),
            ("encodings", encodings),
            ("links", links),
        ]
        .into_iter()
        .filter(|(_, number)| *number > 0)
        .map(|(name, number)| format!("{name} {number}"))
        .collect()
    }

    fn operations(&self) -> Vec<Section> {
        let mut previous = None;
        all_operations(self.document)
            .into_iter()
            .map(|operation| {
                let heading = if previous.as_ref() == Some(&operation.path) {
                    String::new()
                } else {
                    format!("\n### {}\n\n", printable(&operation.path))
                };
                previous = Some(operation.path.clone());
                let mut head = operation.method.clone();
                if let Some(id) = operation.body.get("operationId").and_then(Value::as_str) {
                    let _ = write!(head, " {id}");
                }
                if operation.body.get("deprecated") == Some(&Value::Bool(true)) {
                    head.push_str(", deprecated");
                }
                Section {
                    heading,
                    head: self.cited("", &head, &operation.pointer),
                    lines: self.details(
                        &operation.pointer,
                        operation.body,
                        operation.path_parameters,
                    ),
                }
            })
            .collect()
    }

    /// Render an operation's `security` line, supporting both single
    /// `/security` evidence entries and per-alternative `/security/<i>`
    /// entries for OR requirements (issue #232). Never claims evidence when
    /// any alternative is uncovered.
    fn cited_security(&self, indent: &str, text: &str, base: &str, security: &Value) -> Text {
        let sec_base = append_token(base, "security");
        if self.elements.contains_key(&sec_base) {
            return self.cited(indent, text, &sec_base);
        }
        if let Some(items) = security.as_array()
            && items.len() > 1
        {
            let entries: Option<Vec<&SourceMapEntry>> = (0..items.len())
                .map(|i| self.elements.get(&append_token(&sec_base, &i.to_string())))
                .collect();
            if let Some(entries) = entries {
                let format_entry = |entry: &SourceMapEntry| match entry_location(entry) {
                    None => entry.grade.clone(),
                    Some(location) => format!("{} {location}", entry.grade),
                };
                let first = format_entry(entries[0]);
                let evidence = if entries.iter().all(|entry| format_entry(entry) == first) {
                    first
                } else {
                    entries
                        .iter()
                        .map(|entry| format_entry(entry))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                return Text {
                    text: format!("{indent}- {} [{}]\n", printable(text), printable(&evidence)),
                    pointer: Some(append_token(&sec_base, "0")),
                };
            }
        }
        self.cited(indent, text, &sec_base)
    }

    fn details(&self, base: &str, body: &Value, path_parameters: Option<&Value>) -> Vec<Text> {
        let mut lines = Vec::new();
        // Security comes first, because a shortened view that hides it misleads
        // most.
        if let Some(security) = body.get("security").filter(|value| !value.is_null()) {
            let line = format!("security: {}", self.security_text(security));
            lines.push(self.cited_security("  ", &line, base, security));
        } else if let Some(security) = self
            .document
            .get("security")
            .filter(|value| !value.is_null())
        {
            let line = format!("security: {}", self.security_text(security));
            lines.push(self.cited("  ", &line, ""));
        }
        for (parameter, own_index) in
            crate::export::indexed_parameters(self.document, body, path_parameters)
        {
            let resolved = resolve_local_ref(self.document, &parameter, 0);
            let text = |key: &str| resolved.get(key).and_then(Value::as_str).unwrap_or("?");
            let mut line = format!("{} {}", text("in"), text("name"));
            if let Some(reference) = unresolved(resolved) {
                line = format!("parameter: {reference}");
            } else if let Some(schema) = resolved.get("schema") {
                let _ = write!(line, ": {}", type_text(schema, false));
            } else if let Some(content) = content_text(resolved, false) {
                let _ = write!(line, ": {content}");
            }
            line.push_str(&traits(resolved));
            let pointer = match own_index {
                Some(index) => append_token(&append_token(base, "parameters"), &index.to_string()),
                // A parameter of the path item is not an element with evidence.
                None => String::new(),
            };
            lines.push(self.cited("  ", &line, &pointer));
        }
        if let Some(request) = body.get("requestBody").filter(|value| !value.is_null()) {
            let pointer = append_token(base, "requestBody");
            let resolved = resolve_local_ref(self.document, request, 0);
            let mut line = format!(
                "body: {}",
                unresolved(resolved)
                    .or_else(|| content_text(resolved, true))
                    .unwrap_or_else(|| "no content".to_owned())
            );
            line.push_str(&traits(resolved));
            lines.push(self.cited("  ", &line, &pointer));
            self.content_fields(&mut lines, "body", &pointer, resolved);
        }
        let responses = body.get("responses").and_then(Value::as_object);
        for (status, response) in responses.into_iter().flatten() {
            let pointer = append_token(&append_token(base, "responses"), status);
            let resolved = resolve_local_ref(self.document, response, 0);
            let content = unresolved(resolved)
                .or_else(|| content_text(resolved, true))
                .unwrap_or_else(|| "no content".to_owned());
            lines.push(self.cited("  ", &format!("{status}: {content}"), &pointer));
            self.content_fields(&mut lines, status, &pointer, resolved);
            let headers = resolved.get("headers").and_then(Value::as_object);
            for (name, header) in headers.into_iter().flatten() {
                let header_pointer = append_token(&append_token(&pointer, "headers"), name);
                let header = resolve_local_ref(self.document, header, 0);
                let mut line = format!("{status} header {name}");
                if let Some(schema) = header.get("schema") {
                    let _ = write!(line, ": {}", type_text(schema, true));
                } else if let Some(text) =
                    unresolved(header).or_else(|| content_text(header, false))
                {
                    let _ = write!(line, ": {text}");
                }
                line.push_str(&traits(header));
                lines.push(self.cited("  ", &line, &header_pointer));
                if let Some(schema) = header.get("schema") {
                    self.fields(
                        &mut lines,
                        &format!("{status} {name}"),
                        &header_pointer,
                        schema,
                    );
                }
            }
        }
        lines
    }

    /// The fields of schemas written inside an operation.
    fn content_fields(&self, lines: &mut Vec<Text>, name: &str, pointer: &str, object: &Value) {
        let content = object.get("content").and_then(Value::as_object);
        let several = content.is_some_and(|content| content.len() > 1);
        for (media_type, media) in content.into_iter().flatten() {
            if let Some(schema) = media.get("schema") {
                let prefix = if several {
                    format!("{name} ({media_type})")
                } else {
                    name.to_owned()
                };
                self.fields(lines, &prefix, pointer, schema);
            }
        }
    }

    /// One line for each property below `schema`, named by its path.
    fn fields(&self, lines: &mut Vec<Text>, prefix: &str, pointer: &str, schema: &Value) {
        let required: BTreeSet<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let properties = schema.get("properties").and_then(Value::as_object);
        for (name, property) in properties.into_iter().flatten() {
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            let pointer = append_token(&append_token(pointer, "properties"), name);
            let mut line = format!("{path}: {}", type_text(property, true));
            if required.contains(name.as_str()) {
                line.push_str(", required");
            }
            lines.push(self.cited("  ", &line, &pointer));
            self.fields(lines, &path, &pointer, property);
        }
        if let Some(items) = schema.get("items") {
            self.fields(
                lines,
                &format!("{prefix}[]"),
                &append_token(pointer, "items"),
                items,
            );
        }
    }

    /// The alternatives of a security requirement list.
    fn security_text(&self, security: &Value) -> String {
        let alternatives: Vec<String> = security
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .map(|schemes| {
                if schemes.is_empty() {
                    return "none".to_owned();
                }
                let schemes: Vec<String> = schemes
                    .iter()
                    .map(|(name, scopes)| {
                        let mut text = name.clone();
                        if let Some(kind) = self.scheme_text(name) {
                            let _ = write!(text, " ({kind})");
                        }
                        let scopes: Vec<&str> = scopes
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect();
                        if !scopes.is_empty() {
                            let _ = write!(text, " scopes {}", scopes.join(" "));
                        }
                        text
                    })
                    .collect();
                schemes.join(" and ")
            })
            .collect();
        if alternatives.is_empty() {
            "none".to_owned()
        } else {
            alternatives.join(" or ")
        }
    }

    fn scheme_text(&self, name: &str) -> Option<String> {
        let schemes = self.document.pointer("/components/securitySchemes")?;
        let scheme = resolve_local_ref(self.document, schemes.get(name)?, 0);
        if let Some(reference) = unresolved(scheme) {
            return Some(reference);
        }
        let parts: Vec<&str> = ["type", "scheme", "in", "name"]
            .into_iter()
            .filter_map(|key| scheme.get(key)?.as_str())
            .collect();
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    /// Component schemas, those closest to an operation first and those that no
    /// operation reaches last; by name within a distance.
    fn schemas(&self) -> Vec<Section> {
        let Some(components) = self
            .document
            .pointer("/components/schemas")
            .and_then(Value::as_object)
        else {
            return Vec::new();
        };
        let mut names: Vec<String> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut next: BTreeSet<String> = BTreeSet::new();
        for operation in all_operations(self.document) {
            self.references(operation.body, &mut next, &mut BTreeSet::new());
            if let Some(parameters) = operation.path_parameters {
                self.references(parameters, &mut next, &mut BTreeSet::new());
            }
        }
        while !next.is_empty() {
            let mut deeper = BTreeSet::new();
            for name in next {
                if let Some(schema) = components.get(&name)
                    && seen.insert(name.clone())
                {
                    self.references(schema, &mut deeper, &mut BTreeSet::new());
                    names.push(name);
                }
            }
            next = deeper;
        }
        names.extend(
            components
                .keys()
                .filter(|name| !seen.contains(*name))
                .cloned(),
        );
        names
            .into_iter()
            .map(|name| {
                let schema = &components[&name];
                let pointer = schema_pointer(&name);
                let mut lines = Vec::new();
                self.fields(&mut lines, "", &pointer, schema);
                Section {
                    heading: String::new(),
                    head: self.cited(
                        "",
                        &format!("{name}: {}", type_text(schema, true)),
                        &pointer,
                    ),
                    lines,
                }
            })
            .collect()
    }

    /// The component schemas that `value` refers to, also through other
    /// components such as shared responses.
    fn references(
        &self,
        value: &Value,
        schemas: &mut BTreeSet<String>,
        followed: &mut BTreeSet<String>,
    ) {
        match value {
            Value::Array(items) => {
                for item in items {
                    self.references(item, schemas, followed);
                }
            }
            Value::Object(members) => {
                for (key, member) in members {
                    match member {
                        Value::String(target) if key == "$ref" => {
                            if let Some(name) = schema_name(target) {
                                schemas.insert(name);
                            } else if followed.insert(target.clone())
                                && let Some(target) = target
                                    .strip_prefix('#')
                                    .and_then(|p| self.document.pointer(p))
                            {
                                self.references(target, schemas, followed);
                            }
                        }
                        Value::Object(mapping) if key == "mapping" => {
                            schemas.extend(
                                mapping
                                    .values()
                                    .filter_map(Value::as_str)
                                    .filter_map(schema_name),
                            );
                            self.references(member, schemas, followed);
                        }
                        _ => self.references(member, schemas, followed),
                    }
                }
            }
            _ => {}
        }
    }
}

fn schema_name(reference: &str) -> Option<String> {
    let token = reference.strip_prefix(SCHEMA_PREFIX)?;
    (!token.contains('/')).then(|| unescape_token(token).ok())?
}

/// Where an object is described, when it is not in this document.
fn unresolved(object: &Value) -> Option<String> {
    let reference = object.get("$ref")?;
    Some(match reference.as_str() {
        Some(reference) => format!("see {reference}"),
        None => format!("see {reference}"),
    })
}

/// What a parameter, header or body states beside its type.
fn traits(object: &Value) -> String {
    let mut text = String::new();
    for key in ["required", "deprecated", "allowEmptyValue", "allowReserved"] {
        if object.get(key) == Some(&Value::Bool(true)) {
            let _ = write!(text, ", {key}");
        }
    }
    if let Some(style) = object.get("style").and_then(Value::as_str) {
        let _ = write!(text, ", style {style}");
    }
    if let Some(Value::Bool(explode)) = object.get("explode") {
        let _ = write!(text, ", explode {explode}");
    }
    text
}

/// Media types and their schemas, or nothing without content. `listed` is as
/// for [`type_text`].
fn content_text(object: &Value, listed: bool) -> Option<String> {
    let content = object.get("content")?.as_object()?;
    let media: Vec<String> = content
        .iter()
        .map(|(name, media)| match media.get("schema") {
            None => name.clone(),
            Some(schema) => format!("{name} {}", type_text(schema, listed)),
        })
        .collect();
    (!media.is_empty()).then(|| media.join("; "))
}

/// [`type_text`] inside another type: in parentheses when it has more than a type
/// name and a format, so that it is clear what the rest belongs to.
fn nested_type_text(schema: &Value, listed: bool) -> String {
    let text = type_text(schema, listed);
    let plain = schema.as_object().is_none_or(|members| {
        let parts = ["$ref", "type", "items", "properties"];
        members.keys().all(|key| {
            parts.contains(&key.as_str())
                || key == "format"
                || is_prose(key)
                || (key == "required" && !text.contains(" requires "))
        }) && !(members.contains_key("$ref")
            && members.keys().any(|key| parts[1..].contains(&key.as_str())))
    });
    if plain { text } else { format!("({text})") }
}

/// Members of a schema that are free text, or say nothing about its values.
fn is_prose(key: &str) -> bool {
    key.starts_with("x-")
        || matches!(
            key,
            "summary"
                | "description"
                | "title"
                | "example"
                | "examples"
                | "externalDocs"
                | "$comment"
                | "$schema"
                | "$id"
        )
}

/// A schema on one line. With `listed`, its properties have lines of their own
/// and are not repeated here.
fn type_text(schema: &Value, listed: bool) -> String {
    let members = match schema {
        Value::Object(members) => members,
        Value::Bool(false) => return "never".to_owned(),
        _ => return "any".to_owned(),
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(reference) = members.get("$ref").and_then(Value::as_str) {
        // A schema with the name of a type keeps its full reference.
        let name = schema_name(reference).filter(|name| !TYPE_WORDS.contains(&name.as_str()));
        parts.push(name.unwrap_or_else(|| reference.to_owned()));
    }
    let types: Vec<&str> = match members.get("type") {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut kind = types.join("|");
    if let Some(items) = members.get("items") {
        if kind.is_empty() {
            kind.push_str("array");
        }
        let _ = write!(kind, " of {}", nested_type_text(items, listed));
    }
    let properties = members.get("properties").and_then(Value::as_object);
    if let Some(properties) = properties {
        if kind.is_empty() {
            kind.push_str("object");
        }
        if !listed {
            let required = members.get("required").and_then(Value::as_array);
            let fields: Vec<String> = properties
                .iter()
                .map(|(name, property)| {
                    let optional = !required
                        .is_some_and(|required| required.iter().any(|value| value == name));
                    format!(
                        "{name}{}: {}",
                        if optional { "?" } else { "" },
                        type_text(property, false)
                    )
                })
                .collect();
            let _ = write!(kind, " {{{}}}", fields.join(", "));
        }
    }
    if let Some(Value::Object(_)) = members.get("additionalProperties") {
        let _ = write!(
            kind,
            "{}with values {}",
            if kind.is_empty() { "" } else { " " },
            nested_type_text(&members["additionalProperties"], false)
        );
    }
    if !kind.is_empty() {
        parts.push(kind);
    }
    for key in ["oneOf", "anyOf", "allOf"] {
        if let Some(options) = members.get(key).and_then(Value::as_array) {
            let options: Vec<String> = options
                .iter()
                .map(|option| type_text(option, false))
                .collect();
            parts.push(format!("{key}({})", options.join(", ")));
        }
    }
    if parts.is_empty() {
        parts.push("any".to_owned());
    }
    let mut text = parts.join(" & ");
    for (key, value) in members {
        match key.as_str() {
            // Shown above or by the lines of the fields.
            "$ref" | "type" | "items" | "properties" | "oneOf" | "anyOf" | "allOf" => {}
            // Names without a property here, as in `allOf: [Base, {required: [id]}]`.
            "required" if value.is_array() => {
                let names: Vec<&str> = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|name| !properties.is_some_and(|known| known.contains_key(*name)))
                    .collect();
                if !names.is_empty() {
                    let _ = write!(text, " requires {}", names.join(" and "));
                }
            }
            _ if is_prose(key) => {}
            "additionalProperties" if value.is_object() => {}
            // Schemas, which can hold prose of their own.
            "not"
            | "if"
            | "then"
            | "else"
            | "contains"
            | "propertyNames"
            | "unevaluatedItems"
            | "unevaluatedProperties"
            | "additionalItems"
            | "contentSchema" => {
                let _ = write!(text, " {key}=({})", type_text(value, false));
            }
            "prefixItems" if value.is_array() => {
                let items = value.as_array().into_iter().flatten();
                let items: Vec<String> = items.map(|item| type_text(item, false)).collect();
                let _ = write!(text, " {key}=({})", items.join(", "));
            }
            "patternProperties" | "dependentSchemas" | "$defs" | "definitions"
                if value.is_object() =>
            {
                let members = value.as_object().into_iter().flatten();
                let members: Vec<String> = members
                    .map(|(name, schema)| format!("{name}: {}", type_text(schema, false)))
                    .collect();
                let _ = write!(text, " {key}={{{}}}", members.join(", "));
            }
            "format" if value.is_string() => {
                let _ = write!(text, " ({})", value.as_str().unwrap_or_default());
            }
            "deprecated" | "readOnly" | "writeOnly" | "nullable" | "uniqueItems" => {
                if value == &Value::Bool(true) {
                    let _ = write!(text, " {key}");
                }
            }
            "enum" => {
                let values = value.as_array().map(Vec::as_slice).unwrap_or_default();
                let shown: Vec<String> = values
                    .iter()
                    .take(MAX_ENUM_VALUES)
                    .map(Value::to_string)
                    .collect();
                let _ = write!(text, " enum={}", shown.join("|"));
                if values.len() > shown.len() {
                    let _ = write!(text, "|… {} more values", values.len() - shown.len());
                }
            }
            _ => {
                let _ = write!(text, " {key}={value}");
            }
        }
    }
    text
}
