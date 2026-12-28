use super::manifest::{BriefError, BriefManifest, BriefSource, NAMING_MANDATE, RevisionPin};
use crate::fingerprint::{OperationFingerprint, RequestBodyFingerprint, ResponseFingerprint};
use crate::io::bundle_dir::{BundleDirError, write_new_dir};
use crate::io::probe_plan::GeneratedProbeStep;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One structural value and its verified source excerpt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefElement {
    /// Canonical Nasca RFC 6901 pointer.
    pub pointer: String,
    /// Contract value at this element.
    pub value: Value,
    /// Verified evidence and source excerpt.
    pub source: BriefSource,
}

/// A cycle edge retained as a named-component reference, never inlined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleMarker {
    /// Canonical pointer of the `$ref` keyword.
    pub pointer: String,
    /// Full local reference spelling.
    pub reference: String,
    /// Named component target.
    pub target: String,
}

pub(super) type CycleMarkers = BTreeMap<String, Vec<CycleMarker>>;

/// One shared schema in the transitive closure of the selected operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedSchemaBrief {
    /// Brief format version.
    pub brief_version: u32,
    /// Original component name (renaming is structural).
    pub name: String,
    /// Canonical component pointer.
    pub pointer: String,
    /// Source revision pin.
    pub revision: RevisionPin,
    /// Original schema value; references remain named.
    pub schema: Value,
    /// Backedges that close a reference cycle.
    pub cycle_markers: Vec<CycleMarker>,
    /// Schema/property/item values with verified source excerpts.
    pub elements: Vec<BriefElement>,
}

/// Complete JSON source of truth for one operation brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationBrief {
    /// Brief format version.
    pub brief_version: u32,
    /// Deterministic filename stem.
    pub slug: String,
    /// Source revision pin.
    pub revision: RevisionPin,
    /// Uppercase HTTP method.
    pub method: String,
    /// Exact path spelling.
    pub path: String,
    /// `operationId`, or null when absent.
    pub operation_id: Option<String>,
    /// Canonical operation pointer.
    pub pointer: String,
    /// Naming rule enforced by the gate.
    pub naming_mandate: String,
    /// Parameters in fingerprint order.
    pub parameters: Vec<crate::fingerprint::ParameterFingerprint>,
    /// Request body and its content schemas.
    pub request_body: Option<RequestBodyFingerprint>,
    /// Response statuses, headers, and content schemas.
    pub responses: Vec<ResponseFingerprint>,
    /// Explicit sorted status list for quick scanning.
    pub statuses: Vec<String>,
    /// Sorted request/response media types.
    pub content_types: Vec<String>,
    /// Effective security requirements.
    pub security: Vec<BTreeMap<String, Vec<String>>>,
    /// Shared schema files required by this operation.
    pub shared_schemas: Vec<String>,
    /// Exact per-operation fingerprint enforced by the gate.
    pub acceptance_checklist: OperationFingerprint,
    /// Prose fields intentionally excluded from the gate.
    pub prose_fields: Vec<String>,
    /// Structural elements with canonical pointers and verified excerpts.
    pub elements: Vec<BriefElement>,
    /// Optional per-operation probe steps, including commented steps.
    pub probe_steps: Vec<GeneratedProbeStep>,
}

impl OperationBrief {
    /// Render the operation brief as a readable Markdown projection of every
    /// field in the JSON source of truth.
    #[must_use]
    pub fn render_markdown(&self) -> String {
        let value = serde_json::to_value(self).unwrap_or(Value::Null);
        let mut out = format!("# Port brief: {} {}\n\n", self.method, self.path);
        out.push_str(NAMING_MANDATE);
        out.push_str("\n\nJSON is the source of truth. Each section below is rendered from the corresponding field in this operation's JSON brief.\n");
        if let Some(fields) = value.as_object() {
            for (name, value) in fields {
                out.push_str(&format!("\n## `{name}`\n\n"));
                match name.as_str() {
                    "parameters" => render_parameters(value, &mut out),
                    "request_body" => render_request_body(value, &mut out),
                    "responses" => render_responses(value, &mut out),
                    "security" => render_security(value, &mut out),
                    "acceptance_checklist" => render_acceptance_checklist(value, &mut out),
                    "elements" => render_elements(value, &mut out),
                    "statuses" | "content_types" | "shared_schemas" | "prose_fields" => {
                        render_string_list(value, &mut out);
                    }
                    _ => render_value_markdown(value, &mut out, 0),
                }
            }
        }
        out
    }
}

pub(super) fn render_inline_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(boolean) => boolean.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text)
            if !text.contains('\n') && !text.contains('\r') && !text.contains('`') =>
        {
            format!("`{text}`")
        }
        other => format!(
            "`{}`",
            serde_json::to_string(other).unwrap_or_else(|_| "null".to_owned())
        ),
    }
}

pub(super) fn push_code_block(out: &mut String, text: &str, language: &str) {
    let fence = code_fence(text);
    out.push_str(&fence);
    out.push_str(language);
    out.push('\n');
    out.push_str(text);
    if !text.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    out.push('\n');
}

pub(super) fn render_string_list(value: &Value, out: &mut String) {
    let Some(items) = value.as_array() else {
        render_value_markdown(value, out, 0);
        return;
    };
    if items.is_empty() {
        out.push_str("_(none)_\n");
        return;
    }
    for item in items {
        if let Some(text) = item.as_str()
            && !text.contains('\n')
            && !text.contains('\r')
        {
            out.push_str(&format!("- `{text}`\n"));
            continue;
        }
        render_value_markdown(item, out, 0);
    }
}

pub(super) fn render_value_markdown(value: &Value, out: &mut String, indent: usize) {
    let pad = " ".repeat(indent);
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str(&format!("{pad}_(empty object)_\n"));
                return;
            }
            for (key, child) in map {
                match child {
                    Value::Object(nested) if !nested.is_empty() => {
                        out.push_str(&format!("{pad}- `{key}`:\n"));
                        render_value_markdown(child, out, indent + 2);
                    }
                    Value::Array(items)
                        if items.iter().any(|item| item.is_object() || item.is_array()) =>
                    {
                        out.push_str(&format!("{pad}- `{key}`:\n"));
                        render_value_markdown(child, out, indent + 2);
                    }
                    Value::String(text)
                        if text.contains('\n') || text.contains('\r') || text.contains('`') =>
                    {
                        out.push_str(&format!("{pad}- `{key}`:\n"));
                        push_code_block(out, text, "text");
                    }
                    _ => {
                        out.push_str(&format!("{pad}- `{key}`: {}\n", render_inline_value(child)));
                    }
                }
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str(&format!("{pad}_(none)_\n"));
                return;
            }
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::Object(_) | Value::Array(_) => {
                        out.push_str(&format!("{pad}- item {index}:\n"));
                        render_value_markdown(item, out, indent + 2);
                    }
                    Value::String(text)
                        if text.contains('\n') || text.contains('\r') || text.contains('`') =>
                    {
                        out.push_str(&format!("{pad}- item {index}:\n"));
                        push_code_block(out, text, "text");
                    }
                    _ => {
                        out.push_str(&format!(
                            "{pad}- item {index}: {}\n",
                            render_inline_value(item)
                        ));
                    }
                }
            }
        }
        Value::String(text) if text.contains('\n') || text.contains('\r') || text.contains('`') => {
            push_code_block(out, text, "text");
        }
        _ => {
            out.push_str(&format!("{pad}{}\n", render_inline_value(value)));
        }
    }
}

pub(super) fn inline_cell(value: &Value) -> String {
    render_inline_value(value).replace('|', "\\|")
}

pub(super) fn json_cell(value: &Value) -> String {
    let compact = serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    format!("`{}`", compact.replace('|', "\\|"))
}

pub(super) fn render_parameters(value: &Value, out: &mut String) {
    let Some(items) = value.as_array() else {
        render_value_markdown(value, out, 0);
        return;
    };
    if items.is_empty() {
        out.push_str("_(none)_\n");
        return;
    }
    out.push_str("| name | in | required | schema |\n| --- | --- | --- | --- |\n");
    for item in items {
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            inline_cell(item.get("name").unwrap_or(&Value::Null)),
            inline_cell(item.get("in").unwrap_or(&Value::Null)),
            inline_cell(item.get("required").unwrap_or(&Value::Null)),
            json_cell(item.get("schema").unwrap_or(&Value::Null)),
        ));
    }
}

pub(super) fn render_request_body(value: &Value, out: &mut String) {
    let Some(body) = value.as_object() else {
        out.push_str("null\n");
        return;
    };
    out.push_str(&format!(
        "- `required`: {}\n",
        render_inline_value(body.get("required").unwrap_or(&Value::Null))
    ));
    let content = body.get("content").and_then(Value::as_object);
    if let Some(content) = content {
        if content.is_empty() {
            out.push_str("- `content`: _(none)_\n");
        } else {
            out.push_str("\n| content type | schema |\n| --- | --- |\n");
            for (media_type, schema) in content {
                out.push_str(&format!(
                    "| {} | {} |\n",
                    inline_cell(&Value::String(media_type.clone())),
                    json_cell(schema)
                ));
            }
        }
    }
}

pub(super) fn render_responses(value: &Value, out: &mut String) {
    let Some(items) = value.as_array() else {
        render_value_markdown(value, out, 0);
        return;
    };
    if items.is_empty() {
        out.push_str("_(none)_\n");
        return;
    }
    out.push_str("| status | headers | content |\n| --- | --- | --- |\n");
    for item in items {
        out.push_str(&format!(
            "| {} | {} | {} |\n",
            inline_cell(item.get("status").unwrap_or(&Value::Null)),
            json_cell(item.get("headers").unwrap_or(&Value::Null)),
            json_cell(item.get("content").unwrap_or(&Value::Null)),
        ));
    }
}

pub(super) fn render_security(value: &Value, out: &mut String) {
    let Some(requirements) = value.as_array() else {
        render_value_markdown(value, out, 0);
        return;
    };
    if requirements.is_empty() {
        out.push_str("_(none)_\n");
        return;
    }
    for (index, requirement) in requirements.iter().enumerate() {
        let Some(map) = requirement.as_object() else {
            render_value_markdown(requirement, out, 0);
            continue;
        };
        out.push_str(&format!("- requirement {index}:\n"));
        if map.is_empty() {
            out.push_str("  - _(empty requirement)_\n");
        }
        for (scheme, scopes) in map {
            out.push_str(&format!(
                "  - `{scheme}`: {}\n",
                render_inline_value(scopes)
            ));
        }
    }
}

pub(super) fn render_acceptance_checklist(value: &Value, out: &mut String) {
    let Some(checklist) = value.as_object() else {
        render_value_markdown(value, out, 0);
        return;
    };
    for key in ["method", "path", "operation_id"] {
        if let Some(field) = checklist.get(key) {
            out.push_str(&format!("- `{key}`: {}\n", render_inline_value(field)));
        }
    }
    if let Some(parameters) = checklist.get("parameters") {
        out.push_str("\n**parameters**\n\n");
        render_parameters(parameters, out);
    }
    if let Some(body) = checklist.get("request_body") {
        out.push_str("\n**request_body**\n\n");
        render_request_body(body, out);
    }
    if let Some(responses) = checklist.get("responses") {
        out.push_str("\n**responses**\n\n");
        render_responses(responses, out);
    }
    if let Some(security) = checklist.get("security") {
        out.push_str("\n**security**\n\n");
        render_security(security, out);
    }
    for (key, field) in checklist {
        if matches!(
            key.as_str(),
            "method"
                | "path"
                | "operation_id"
                | "parameters"
                | "request_body"
                | "responses"
                | "security"
        ) {
            continue;
        }
        out.push_str(&format!("- `{key}`:\n"));
        render_value_markdown(field, out, 2);
    }
}

pub(super) fn render_elements(value: &Value, out: &mut String) {
    let Some(items) = value.as_array() else {
        render_value_markdown(value, out, 0);
        return;
    };
    if items.is_empty() {
        out.push_str("_(none)_\n");
        return;
    }
    for item in items {
        let pointer = item.get("pointer").and_then(Value::as_str).unwrap_or("");
        out.push_str(&format!("### `{pointer}`\n\n"));
        if let Some(element_value) = item.get("value") {
            out.push_str("- `value`:\n\n");
            let compact =
                serde_json::to_string_pretty(element_value).unwrap_or_else(|_| "null".to_owned());
            push_code_block(out, &compact, "json");
        }
        if let Some(source) = item.get("source").and_then(Value::as_object) {
            out.push_str("- `source`:\n");
            for (key, field) in source {
                if key == "snippet" {
                    if let Some(snippet) = field.as_str() {
                        out.push_str("  - `snippet`:\n");
                        push_code_block(out, snippet, "text");
                    }
                } else {
                    out.push_str(&format!("  - `{key}`: {}\n", render_inline_value(field)));
                }
            }
        }
    }
}

pub(super) fn code_fence(text: &str) -> String {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    "`".repeat(3.max(longest + 1))
}

/// In-memory deterministic bundle before file output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefBundle {
    /// Manifest and gate scope.
    pub manifest: BriefManifest,
    /// Selected operation briefs.
    pub operations: Vec<OperationBrief>,
    /// Union of selected operations' shared schema closure.
    pub shared_schemas: BTreeMap<String, SharedSchemaBrief>,
}

impl BriefBundle {
    /// Return every output path and exact bytes, sorted by relative path.
    #[must_use]
    pub fn files(&self) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        files.insert("manifest.json".to_owned(), canonical_json(&self.manifest));
        for operation in &self.operations {
            files.insert(
                format!("operations/{}.json", operation.slug),
                canonical_json(operation),
            );
            files.insert(
                format!("operations/{}.md", operation.slug),
                operation.render_markdown(),
            );
        }
        let mut used_lower = BTreeSet::new();
        for (name, schema) in &self.shared_schemas {
            let base = schema_file_stem(name);
            let mut stem = base.clone();
            let mut suffix = 2usize;
            while !used_lower.insert(stem.to_ascii_lowercase()) {
                stem = format!("{base}~{suffix}");
                suffix += 1;
            }
            files.insert(
                format!("shared/schemas/{stem}.json"),
                canonical_json(schema),
            );
        }
        files
    }

    /// Write the bundle to a new or empty directory atomically: files are
    /// staged in a sibling temporary directory and renamed into place, so a
    /// failed write never leaves a partial bundle behind.
    pub fn write_to(&self, out: &Path) -> Result<(), BriefError> {
        write_new_dir(out, &self.files()).map_err(|err| match err {
            BundleDirError::Output { path, message } => BriefError::Output { path, message },
            BundleDirError::Io(err) => BriefError::Io(err),
        })
    }
}

pub(super) fn schema_file_stem(name: &str) -> String {
    let ordinary = !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    if ordinary {
        return name.to_owned();
    }
    let special_dots = name == "." || name == "..";
    let mut out = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'_' | b'-')
            || (byte == b'.' && !special_dots)
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    if out.is_empty() {
        "%00".to_owned()
    } else {
        out
    }
}

pub(super) fn canonical_json<T: Serialize>(value: &T) -> String {
    let mut json = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_owned());
    json.push('\n');
    json
}
