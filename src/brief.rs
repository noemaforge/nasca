//! Deterministic per-operation porting briefs (issue #140).
//!
//! The workspace is re-verified through [`crate::app::App`], and the effective
//! kept-pointer-pruned fragments are emitted in memory. Brief generation never
//! reads a previously emitted `openapi.yaml` and never mutates the workspace.
//! JSON is the source of truth; Markdown is a complete projection of each
//! operation's JSON value.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::{App, AppError, NASCA_VERSION, VerifiedContract};
use crate::core::brief::{acceptance_checklist, reference_closure};
use crate::core::fingerprint::{path_item_layers, path_item_member};
use crate::core::fragment::{Bound, Citation, SchemaFragment};
use crate::core::schema_places::{mentioned_name, shape_references};
use crate::fingerprint::{
    FINGERPRINT_VERSION, OperationFingerprint, PROSE_FIELDS, RequestBodyFingerprint,
    ResponseFingerprint, SchemaShape, fingerprint,
};
use crate::io::bundle_dir::{BundleDirError, write_new_dir};
use crate::io::openapi_emit::PointerEvidence;
use crate::io::pointer::{
    append_token, enum_value_pointer, route_pointer, schema_pointer, unescape_token,
};
use crate::io::probe_plan::{GeneratedProbeStep, generate_probe_plan};
use crate::io::probe_runner::ProbeError;
use crate::io::sha256::sha256_hex;
use crate::signing::{ManifestSignature, SecretKey, SigningError, list_files, sign};

/// Port brief bundle format version.
pub const BRIEF_VERSION: u32 = 1;

/// Naming rule repeated in every operation brief.
pub const NAMING_MANDATE: &str = "Preserve operationIds, schema names, and path spellings exactly. A rename is a remove+add under the port gate and requires explicit allowances.";

const SCHEMA_REF_PREFIX: &str = "#/components/schemas/";

/// Revision against which a brief bundle was generated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionPin {
    /// Git commit, or an empty string outside a git repository.
    pub commit: String,
    /// SHA-256 of the canonical in-memory OpenAPI YAML.
    pub spec_sha256: String,
    /// Nasca crate version.
    pub nasca_version: String,
    /// Structural fingerprint version.
    pub fingerprint_version: u32,
}

/// One operation entry in `manifest.json`; this list is the port gate scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestOperation {
    /// Uppercase HTTP method.
    pub method: String,
    /// Exact OpenAPI path spelling.
    pub path: String,
    /// `operationId`, when the contract declares one.
    pub operation_id: Option<String>,
    /// Deterministic filename stem.
    pub slug: String,
    /// Canonical operation pointer.
    pub pointer: String,
}

impl ManifestOperation {
    /// `METHOD /path` identity used by the gate.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// Versioned port brief manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefManifest {
    /// Brief bundle format version.
    pub brief_version: u32,
    /// Structural fingerprint version expected by the gate.
    pub fingerprint_version: u32,
    /// Nasca version that generated the bundle.
    pub nasca_version: String,
    /// Source revision commit.
    pub commit: String,
    /// SHA-256 of the source contract's canonical YAML.
    pub spec_sha256: String,
    /// Selected operations in deterministic `(method, path)` order.
    pub operations: Vec<ManifestOperation>,
    /// SHA-256 of every file of the bundle but this one, by path. Empty in
    /// bundles written by Nasca 0.7 and earlier.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// Signature over the manifest without this member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ManifestSignature>,
}

impl BriefManifest {
    /// Read and validate a bundle manifest for `--briefs` gate scoping.
    ///
    /// # Errors
    ///
    /// Returns a clear error for a missing/malformed manifest, unsupported
    /// versions, duplicate or unsorted operations, and inconsistent slugs or
    /// pointers.
    pub fn read(dir: &Path) -> Result<Self, BriefError> {
        let path = dir.join("manifest.json");
        let bytes = fs::read(&path).map_err(|err| BriefError::Manifest {
            path: path.clone(),
            message: err.to_string(),
        })?;
        let manifest: Self =
            serde_json::from_slice(&bytes).map_err(|err| BriefError::Manifest {
                path: path.clone(),
                message: err.to_string(),
            })?;
        manifest.validate(&path)?;
        Ok(manifest)
    }

    /// Validate the manifest invariants relied on by the gate.
    pub fn validate(&self, path: &Path) -> Result<(), BriefError> {
        let invalid = |message: String| BriefError::Manifest {
            path: path.to_path_buf(),
            message,
        };
        if self.brief_version != BRIEF_VERSION {
            return Err(invalid(format!(
                "unsupported brief version {}; expected {BRIEF_VERSION}",
                self.brief_version
            )));
        }
        if self.fingerprint_version != FINGERPRINT_VERSION {
            return Err(invalid(format!(
                "unsupported fingerprint version {}; expected {FINGERPRINT_VERSION}",
                self.fingerprint_version
            )));
        }
        if self.nasca_version.trim().is_empty() {
            return Err(invalid("nasca_version must not be empty".to_owned()));
        }
        if self.spec_sha256.len() != 64
            || !self
                .spec_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid(
                "spec_sha256 must be a 64-character hexadecimal digest".to_owned(),
            ));
        }
        if self.operations.is_empty() {
            return Err(invalid("operation scope must not be empty".to_owned()));
        }
        let mut previous: Option<(String, String)> = None;
        let mut slugs = BTreeSet::new();
        for operation in &self.operations {
            let identity = (operation.method.clone(), operation.path.clone());
            if previous
                .as_ref()
                .is_some_and(|previous| *previous >= identity)
            {
                return Err(invalid(
                    "operations must be unique and sorted by method then path".to_owned(),
                ));
            }
            if operation.method.is_empty()
                || operation.method != operation.method.to_ascii_uppercase()
                || !operation.path.starts_with('/')
            {
                return Err(invalid(format!(
                    "invalid operation identity `{} {}`",
                    operation.method, operation.path
                )));
            }
            let expected_pointer = route_pointer(&operation.method, &operation.path);
            if operation.pointer != expected_pointer {
                return Err(invalid(format!(
                    "operation {} has pointer {:?}; expected {expected_pointer:?}",
                    operation.key(),
                    operation.pointer
                )));
            }
            if operation.slug.is_empty()
                || !operation
                    .slug
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || !slugs.insert(operation.slug.clone())
            {
                return Err(invalid(format!(
                    "operation {} has an empty, invalid, or duplicate slug",
                    operation.key()
                )));
            }
            previous = Some(identity);
        }
        Ok(())
    }
}

/// Verified source excerpt attached to one structural brief element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefSource {
    /// Evidence grade (`static`, `cited`, `observed:N`, ...).
    pub evidence: String,
    /// Display citation (`file:line` or `file:start-end`).
    pub citation: String,
    /// Repository-relative source file.
    pub file: String,
    /// First cited line (1-based).
    pub start_line: u32,
    /// Last cited line (inclusive).
    pub end_line: u32,
    /// Verbatim comment-stripped source snippet from the verified evidence.
    pub snippet: String,
}

impl BriefSource {
    fn from_evidence(pointer: &str, evidence: &PointerEvidence) -> Result<Self, BriefError> {
        let citation = evidence
            .citation
            .as_ref()
            .ok_or_else(|| BriefError::MissingSource {
                pointer: pointer.to_owned(),
                reason: "verified evidence has no citation".to_owned(),
            })?;
        validate_source_span(pointer, citation)?;
        Ok(Self {
            evidence: evidence.evidence.as_str().to_owned(),
            citation: display_citation(citation),
            file: citation.file.clone(),
            start_line: citation.start_line,
            end_line: citation.end_line,
            snippet: citation.snippet.clone(),
        })
    }
}

fn validate_source_span(pointer: &str, citation: &Citation) -> Result<(), BriefError> {
    if citation.start_line == 0
        || citation.end_line < citation.start_line
        || citation.end_line - citation.start_line > 15
        || citation.snippet.is_empty()
    {
        return Err(BriefError::MissingSource {
            pointer: pointer.to_owned(),
            reason: "citation must have a non-empty snippet and a valid span of at most 16 lines"
                .to_owned(),
        });
    }
    Ok(())
}

fn display_citation(citation: &Citation) -> String {
    if citation.start_line == citation.end_line {
        format!("{}:{}", citation.file, citation.start_line)
    } else {
        format!(
            "{}:{}-{}",
            citation.file, citation.start_line, citation.end_line
        )
    }
}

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

type CycleMarkers = BTreeMap<String, Vec<CycleMarker>>;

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

fn render_inline_value(value: &Value) -> String {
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

fn push_code_block(out: &mut String, text: &str, language: &str) {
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

fn render_string_list(value: &Value, out: &mut String) {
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

fn render_value_markdown(value: &Value, out: &mut String, indent: usize) {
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

fn inline_cell(value: &Value) -> String {
    render_inline_value(value).replace('|', "\\|")
}

fn json_cell(value: &Value) -> String {
    let compact = serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    format!("`{}`", compact.replace('|', "\\|"))
}

fn render_parameters(value: &Value, out: &mut String) {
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

fn render_request_body(value: &Value, out: &mut String) {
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

fn render_responses(value: &Value, out: &mut String) {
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

fn render_security(value: &Value, out: &mut String) {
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

fn render_acceptance_checklist(value: &Value, out: &mut String) {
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

fn render_elements(value: &Value, out: &mut String) {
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

fn code_fence(text: &str) -> String {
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

fn schema_file_stem(name: &str) -> String {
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

fn canonical_json<T: Serialize>(value: &T) -> String {
    let mut json = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_owned());
    json.push('\n');
    json
}

/// Options for `nasca port brief`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefOptions {
    /// Output bundle directory.
    pub out: PathBuf,
    /// OperationId, `METHOD /path`, canonical pointer, or slug selectors.
    pub operations: Vec<String>,
    /// Embed generated per-operation probe steps.
    pub probe_steps: bool,
    /// Secret key file to sign the manifest with.
    pub sign_key: Option<PathBuf>,
}

/// Successful brief generation summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefResult {
    /// Bundle root.
    pub out_dir: PathBuf,
    /// Generated manifest (including exact gate scope).
    pub manifest: BriefManifest,
    /// Number of shared schema files.
    pub shared_schemas: usize,
    /// Total files written.
    pub files: usize,
}

/// Brief generation or manifest validation failure.
#[derive(Debug)]
pub enum BriefError {
    /// Workspace/application failure.
    App(AppError),
    /// In-memory canonical OpenAPI could not be decoded.
    Yaml(String),
    /// Probe plan generation failed.
    Probe(ProbeError),
    /// Filesystem failure.
    Io(std::io::Error),
    /// Output directory is not safe to populate.
    Output { path: PathBuf, message: String },
    /// Manifest is missing or invalid.
    Manifest { path: PathBuf, message: String },
    /// Selector matched no operation.
    UnknownSelector {
        selector: String,
        available: Vec<String>,
    },
    /// Selector matched multiple operations.
    AmbiguousSelector {
        selector: String,
        matches: Vec<String>,
    },
    /// No operations were available or selected.
    EmptySelection,
    /// A structural element lacks a verified source excerpt.
    MissingSource { pointer: String, reason: String },
    /// An operation references a missing component schema.
    DanglingRef { pointer: String, target: String },
    /// Probe steps were requested but no generated step names the operation.
    MissingProbeStep { operation: String },
    /// The signing key cannot be read.
    Signing(SigningError),
}

impl BriefError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::App(_) => "app_error",
            Self::Yaml(_) => "yaml_error",
            Self::Probe(_) => "probe_error",
            Self::Io(_) => "io_error",
            Self::Output { .. } => "output_exists",
            Self::Manifest { .. } => "invalid_briefs",
            Self::UnknownSelector { .. } | Self::AmbiguousSelector { .. } => "invalid_selector",
            Self::EmptySelection => "empty_selection",
            Self::MissingSource { .. } => "missing_brief_evidence",
            Self::DanglingRef { .. } => "dangling_ref",
            Self::MissingProbeStep { .. } => "probe_error",
            Self::Signing(err) => err.code(),
        }
    }
}

impl fmt::Display for BriefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(err) => write!(f, "{err}"),
            Self::Yaml(message) => write!(f, "could not decode canonical in-memory OpenAPI: {message}"),
            Self::Probe(err) => write!(f, "could not generate probe steps: {err}"),
            Self::Io(err) => write!(f, "{err}"),
            Self::Signing(err) => write!(f, "{err}"),
            Self::Output { path, message } => {
                write!(f, "cannot write port briefs to {}: {message}", path.display())
            }
            Self::Manifest { path, message } => {
                write!(f, "invalid port brief manifest at {}: {message}", path.display())
            }
            Self::UnknownSelector { selector, available } => write!(
                f,
                "unknown operation selector {selector:?}; available operations: {}",
                available.join(", ")
            ),
            Self::AmbiguousSelector { selector, matches } => write!(
                f,
                "ambiguous operation selector {selector:?}; matches: {}",
                matches.join(", ")
            ),
            Self::EmptySelection => f.write_str(
                "no operations selected for port briefs; the verified workspace has no matching route operations",
            ),
            Self::MissingSource { pointer, reason } => {
                write!(f, "cannot generate brief element {pointer}: {reason}")
            }
            Self::DanglingRef { pointer, target } => {
                write!(f, "schema reference at {pointer} names missing component {target:?}")
            }
            Self::MissingProbeStep { operation } => {
                write!(f, "probe plan generation produced no step for {operation}")
            }
        }
    }
}

impl std::error::Error for BriefError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::App(err) => Some(err),
            Self::Probe(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Signing(err) => Some(err),
            _ => None,
        }
    }
}

impl From<AppError> for BriefError {
    fn from(value: AppError) -> Self {
        Self::App(value)
    }
}

impl From<ProbeError> for BriefError {
    fn from(value: ProbeError) -> Self {
        Self::Probe(value)
    }
}

/// Generate and write briefs for the workspace at `repo`.
pub fn run(repo: &Path, options: &BriefOptions) -> Result<BriefResult, BriefError> {
    let key = options
        .sign_key
        .as_deref()
        .map(SecretKey::read)
        .transpose()
        .map_err(BriefError::Signing)?;
    let app = App::open(repo)?;
    let input = app.verified_contract_for_brief()?;
    let mut bundle = generate(&input, &options.operations, options.probe_steps)?;
    if let Some(key) = &key {
        sign(&mut bundle.manifest, key);
    }
    let files = bundle.files().len();
    let shared_schemas = bundle.shared_schemas.len();
    bundle.write_to(&options.out)?;
    Ok(BriefResult {
        out_dir: options.out.clone(),
        manifest: bundle.manifest,
        shared_schemas,
        files,
    })
}

/// Generate a deterministic bundle from re-verified workspace data.
pub fn generate(
    input: &VerifiedContract,
    selectors: &[String],
    include_probe_steps: bool,
) -> Result<BriefBundle, BriefError> {
    let contract: Value =
        serde_yaml_ng::from_str(&input.yaml).map_err(|err| BriefError::Yaml(err.to_string()))?;
    let document = fingerprint(&contract);
    let revision = RevisionPin {
        commit: input.commit.clone(),
        spec_sha256: sha256_hex(input.yaml.as_bytes()),
        nasca_version: NASCA_VERSION.to_owned(),
        fingerprint_version: FINGERPRINT_VERSION,
    };
    let evidence: BTreeMap<String, &PointerEvidence> = input
        .evidence
        .iter()
        .map(|entry| (entry.pointer.clone(), entry))
        .collect();

    let mut all: Vec<(ManifestOperation, &OperationFingerprint)> = document
        .operations
        .iter()
        .map(|operation| {
            (
                ManifestOperation {
                    method: operation.method.clone(),
                    path: operation.path.clone(),
                    operation_id: operation.operation_id.clone(),
                    slug: operation_slug(&operation.method, &operation.path),
                    pointer: route_pointer(&operation.method, &operation.path),
                },
                operation,
            )
        })
        .collect();
    assign_unique_slugs(&mut all);
    if all.is_empty() {
        return Err(BriefError::EmptySelection);
    }
    let selected = select_operations(&all, selectors)?;
    if selected.is_empty() {
        return Err(BriefError::EmptySelection);
    }

    let generated_probes = if include_probe_steps {
        let schemas: BTreeMap<String, SchemaFragment> = input
            .schemas
            .iter()
            .map(|schema| (schema.name.clone(), schema.clone()))
            .collect();
        Some(generate_probe_plan(&input.routes, &schemas)?)
    } else {
        None
    };

    let mut operations = Vec::new();
    let mut schema_roots = Vec::new();
    for (manifest, fingerprint) in selected {
        let raw = raw_operation(&contract, &manifest.method, &manifest.path).ok_or_else(|| {
            BriefError::Yaml(format!(
                "fingerprint operation {} is absent from contract",
                manifest.key()
            ))
        })?;
        let path_parameters =
            path_item_member(&raw_path_item(&contract, &manifest.path), "parameters");
        let roots = schema_references(raw, &manifest.pointer)?;
        let closure = transitive_closure(&contract, &roots)?;
        schema_roots.extend(roots);

        let mut elements = Vec::new();
        collect_operation_elements(
            raw,
            path_parameters,
            &manifest.path,
            &manifest.pointer,
            &evidence,
            &mut elements,
        )?;
        let probe_steps = match &generated_probes {
            Some(plan) => {
                let steps: Vec<GeneratedProbeStep> = plan
                    .probe_steps
                    .iter()
                    .filter(|step| {
                        step.method == manifest.method && step.operation_path == manifest.path
                    })
                    .cloned()
                    .collect();
                if steps.is_empty() {
                    return Err(BriefError::MissingProbeStep {
                        operation: manifest.key(),
                    });
                }
                steps
            }
            None => Vec::new(),
        };
        let statuses = fingerprint
            .responses
            .iter()
            .map(|response| response.status.clone())
            .collect();
        let mut content_types = BTreeSet::new();
        if let Some(body) = &fingerprint.request_body {
            content_types.extend(body.content.keys().cloned());
        }
        for response in &fingerprint.responses {
            content_types.extend(response.content.keys().cloned());
        }
        operations.push(OperationBrief {
            brief_version: BRIEF_VERSION,
            slug: manifest.slug.clone(),
            revision: revision.clone(),
            method: manifest.method.clone(),
            path: manifest.path.clone(),
            operation_id: manifest.operation_id.clone(),
            pointer: manifest.pointer.clone(),
            naming_mandate: NAMING_MANDATE.to_owned(),
            parameters: fingerprint.parameters.clone(),
            request_body: fingerprint.request_body.clone(),
            responses: fingerprint.responses.clone(),
            statuses,
            content_types: content_types.into_iter().collect(),
            security: fingerprint.security.clone(),
            shared_schemas: closure.into_iter().collect(),
            acceptance_checklist: acceptance_checklist((*fingerprint).clone()),
            prose_fields: PROSE_FIELDS
                .iter()
                .map(|field| (*field).to_owned())
                .collect(),
            elements,
            probe_steps,
        });
    }

    let (all_schemas, cycle_markers) = closure_with_cycles(&contract, &schema_roots)?;
    let mut shared_schemas = BTreeMap::new();
    for name in all_schemas {
        let pointer = schema_pointer(&name);
        let schema =
            resolve_pointer(&contract, &pointer).ok_or_else(|| BriefError::DanglingRef {
                pointer: pointer.clone(),
                target: name.clone(),
            })?;
        let mut elements = Vec::new();
        collect_schema_elements(schema, &pointer, &evidence, &mut elements)?;
        shared_schemas.insert(
            name.clone(),
            SharedSchemaBrief {
                brief_version: BRIEF_VERSION,
                name: name.clone(),
                pointer,
                revision: revision.clone(),
                schema: schema.clone(),
                cycle_markers: cycle_markers.get(&name).cloned().unwrap_or_default(),
                elements,
            },
        );
    }

    let manifest = BriefManifest {
        brief_version: BRIEF_VERSION,
        fingerprint_version: FINGERPRINT_VERSION,
        nasca_version: revision.nasca_version.clone(),
        commit: revision.commit.clone(),
        spec_sha256: revision.spec_sha256.clone(),
        operations: operations
            .iter()
            .map(|operation| ManifestOperation {
                method: operation.method.clone(),
                path: operation.path.clone(),
                operation_id: operation.operation_id.clone(),
                slug: operation.slug.clone(),
                pointer: operation.pointer.clone(),
            })
            .collect(),
        files: BTreeMap::new(),
        signature: None,
    };
    let mut bundle = BriefBundle {
        manifest,
        operations,
        shared_schemas,
    };
    let files = bundle.files();
    list_files(&mut bundle.manifest, &files);
    Ok(bundle)
}

fn assign_unique_slugs(operations: &mut [(ManifestOperation, &OperationFingerprint)]) {
    let mut used = BTreeSet::new();
    for (operation, _) in operations {
        let base = operation.slug.clone();
        if used.insert(base.clone()) {
            continue;
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if used.insert(candidate.clone()) {
                operation.slug = candidate;
                break;
            }
            suffix += 1;
        }
    }
}

fn select_operations<'a>(
    all: &'a [(ManifestOperation, &OperationFingerprint)],
    selectors: &[String],
) -> Result<Vec<&'a (ManifestOperation, &'a OperationFingerprint)>, BriefError> {
    if selectors.is_empty() {
        return Ok(all.iter().collect());
    }
    let available = all.iter().map(|(operation, _)| operation.key()).collect();
    let mut selected = BTreeSet::new();
    for selector in selectors {
        let matches: Vec<usize> = all
            .iter()
            .enumerate()
            .filter(|(_, (operation, _))| selector_matches(selector, operation))
            .map(|(index, _)| index)
            .collect();
        match matches.as_slice() {
            [] => {
                return Err(BriefError::UnknownSelector {
                    selector: selector.clone(),
                    available,
                });
            }
            [index] => {
                selected.insert(*index);
            }
            _ => {
                return Err(BriefError::AmbiguousSelector {
                    selector: selector.clone(),
                    matches: matches.iter().map(|index| all[*index].0.key()).collect(),
                });
            }
        }
    }
    Ok(selected.into_iter().map(|index| &all[index]).collect())
}

fn selector_matches(selector: &str, operation: &ManifestOperation) -> bool {
    if operation.operation_id.as_deref() == Some(selector)
        || operation.pointer == selector
        || operation.slug == selector
    {
        return true;
    }
    selector.split_once(' ').is_some_and(|(method, path)| {
        method.eq_ignore_ascii_case(&operation.method) && path == operation.path
    })
}

/// Deterministic method+path slug used for brief filenames.
#[must_use]
pub fn operation_slug(method: &str, path: &str) -> String {
    let mut parts = vec![method.to_ascii_lowercase()];
    for segment in path.split('/') {
        let mut part = String::new();
        let mut last_dash = false;
        for ch in segment.chars() {
            if ch.is_ascii_alphanumeric() {
                part.push(ch.to_ascii_lowercase());
                last_dash = false;
            } else if !last_dash && !part.is_empty() {
                part.push('-');
                last_dash = true;
            }
        }
        while part.ends_with('-') {
            part.pop();
        }
        if !part.is_empty() {
            parts.push(part);
        }
    }
    if parts.len() == 1 {
        parts.push("root".to_owned());
    }
    parts.join("-")
}

fn raw_operation<'a>(contract: &'a Value, method: &str, path: &str) -> Option<&'a Value> {
    path_item_member(&raw_path_item(contract, path), &method.to_ascii_lowercase())
}

/// The layers of a path item, or none when the contract has no such path.
fn raw_path_item<'a>(contract: &'a Value, path: &str) -> Vec<&'a Value> {
    contract
        .get("paths")
        .and_then(|paths| paths.get(path))
        .map(|item| path_item_layers(contract, item))
        .unwrap_or_default()
}

fn schema_references(value: &Value, pointer: &str) -> Result<Vec<(String, String)>, BriefError> {
    let mut refs = Vec::new();
    collect_schema_references(value, pointer, &mut refs)?;
    refs.sort();
    refs.dedup();
    Ok(refs)
}

fn collect_schema_references(
    value: &Value,
    pointer: &str,
    refs: &mut Vec<(String, String)>,
) -> Result<(), BriefError> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let child_pointer = append_token(pointer, key);
                if key == "$ref"
                    && let Some(reference) = child.as_str()
                    && let Some(rest) = reference.strip_prefix(SCHEMA_REF_PREFIX)
                {
                    if rest.is_empty() || rest.contains('/') {
                        return Err(BriefError::DanglingRef {
                            pointer: child_pointer,
                            target: reference.to_owned(),
                        });
                    }
                    let target = unescape_token(rest).map_err(|err| BriefError::DanglingRef {
                        pointer: child_pointer.clone(),
                        target: err.to_string(),
                    })?;
                    refs.push((target, child_pointer.clone()));
                }
                collect_schema_references(child, &child_pointer, refs)?;
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                collect_schema_references(child, &append_token(pointer, &index.to_string()), refs)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn transitive_closure(
    contract: &Value,
    roots: &[(String, String)],
) -> Result<BTreeSet<String>, BriefError> {
    let mut edges = BTreeMap::new();
    if let Some(schemas) = contract
        .get("components")
        .and_then(|components| components.get("schemas"))
        .and_then(Value::as_object)
    {
        for (name, schema) in schemas {
            let pointer = schema_pointer(name);
            let references = schema_references(schema, &pointer)?;
            for (target, ref_pointer) in &references {
                if resolve_pointer(contract, &schema_pointer(target)).is_none() {
                    return Err(BriefError::DanglingRef {
                        pointer: ref_pointer.clone(),
                        target: target.clone(),
                    });
                }
            }
            edges.insert(
                name.clone(),
                references
                    .into_iter()
                    .map(|(target, _)| target)
                    .collect::<Vec<_>>(),
            );
        }
    }
    for (name, pointer) in roots {
        if resolve_pointer(contract, &schema_pointer(name)).is_none() {
            return Err(BriefError::DanglingRef {
                pointer: pointer.clone(),
                target: name.clone(),
            });
        }
    }
    let root_names = roots
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    Ok(reference_closure(&root_names, &edges))
}

fn closure_with_cycles(
    contract: &Value,
    roots: &[(String, String)],
) -> Result<(BTreeSet<String>, CycleMarkers), BriefError> {
    let mut visited = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut markers: BTreeMap<String, Vec<CycleMarker>> = BTreeMap::new();
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(schemas) = contract
        .get("components")
        .and_then(|components| components.get("schemas"))
        .and_then(Value::as_object)
    {
        for (name, schema) in schemas {
            let pointer = schema_pointer(name);
            graph.insert(
                name.clone(),
                schema_references(schema, &pointer)?
                    .into_iter()
                    .map(|(target, _)| target)
                    .collect(),
            );
        }
    }
    let mut roots = roots.to_vec();
    roots.sort();
    roots.dedup();
    for (name, pointer) in roots {
        visit_cycles(
            contract,
            &graph,
            &name,
            &pointer,
            &mut visited,
            &mut visiting,
            &mut markers,
        )?;
    }
    for markers in markers.values_mut() {
        markers.sort_by(|left, right| left.pointer.cmp(&right.pointer));
        markers
            .dedup_by(|left, right| left.pointer == right.pointer && left.target == right.target);
    }
    Ok((visited, markers))
}

fn visit_cycles(
    contract: &Value,
    graph: &BTreeMap<String, Vec<String>>,
    name: &str,
    pointer: &str,
    visited: &mut BTreeSet<String>,
    visiting: &mut BTreeSet<String>,
    markers: &mut BTreeMap<String, Vec<CycleMarker>>,
) -> Result<(), BriefError> {
    if visited.contains(name) {
        return Ok(());
    }
    let schema_pointer = schema_pointer(name);
    let schema =
        resolve_pointer(contract, &schema_pointer).ok_or_else(|| BriefError::DanglingRef {
            pointer: pointer.to_owned(),
            target: name.to_owned(),
        })?;
    visiting.insert(name.to_owned());
    for (target, ref_pointer) in schema_references(schema, &schema_pointer)? {
        if visiting.contains(&target)
            && crate::core::brief::closes_cycle(graph, &name.to_owned(), &target)
        {
            markers
                .entry(name.to_owned())
                .or_default()
                .push(CycleMarker {
                    pointer: ref_pointer,
                    reference: format!(
                        "{SCHEMA_REF_PREFIX}{}",
                        crate::io::pointer::escape_token(&target)
                    ),
                    target,
                });
        } else {
            visit_cycles(
                contract,
                graph,
                &target,
                &ref_pointer,
                visited,
                visiting,
                markers,
            )?;
        }
    }
    visiting.remove(name);
    visited.insert(name.to_owned());
    Ok(())
}

fn resolve_pointer<'a>(contract: &'a Value, pointer: &str) -> Option<&'a Value> {
    let rest = pointer.strip_prefix('/')?;
    let mut current = contract;
    for token in rest.split('/') {
        let token = unescape_token(token).ok()?;
        current = match current {
            Value::Object(map) => map.get(&token)?,
            Value::Array(items) => items.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn element(
    pointer: &str,
    value: &Value,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    let source = evidence
        .get(pointer)
        .ok_or_else(|| BriefError::MissingSource {
            pointer: pointer.to_owned(),
            reason: "no verified evidence entry exists".to_owned(),
        })
        .and_then(|entry| BriefSource::from_evidence(pointer, entry))?;
    out.push(BriefElement {
        pointer: pointer.to_owned(),
        value: value.clone(),
        source,
    });
    Ok(())
}

fn collect_operation_elements(
    operation: &Value,
    path_parameters: Option<&Value>,
    path: &str,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    element(pointer, operation, evidence, out)?;
    if let Some(parameters) = path_parameters.and_then(Value::as_array) {
        let path_item_base = append_token(&append_token("/paths", path), "parameters");
        for (index, parameter) in parameters.iter().enumerate() {
            element(
                &append_token(&path_item_base, &index.to_string()),
                parameter,
                evidence,
                out,
            )?;
        }
    }
    if let Some(parameters) = operation.get("parameters").and_then(Value::as_array) {
        for (index, parameter) in parameters.iter().enumerate() {
            let parameter_pointer =
                append_token(&append_token(pointer, "parameters"), &index.to_string());
            element(&parameter_pointer, parameter, evidence, out)?;
            if let Some(schema) = parameter.get("schema") {
                collect_constraints(schema, &parameter_pointer, evidence, out)?;
            }
        }
    }
    if let Some(body) = operation.get("requestBody") {
        let body_pointer = append_token(pointer, "requestBody");
        element(&body_pointer, body, evidence, out)?;
        collect_body_properties(body, &body_pointer, evidence, out)?;
    }
    if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
        for (status, response) in responses {
            let response_pointer = append_token(&append_token(pointer, "responses"), status);
            element(&response_pointer, response, evidence, out)?;
            if let Some(headers) = response.get("headers").and_then(Value::as_object) {
                for (name, header) in headers {
                    let header_pointer =
                        append_token(&append_token(&response_pointer, "headers"), name);
                    element(&header_pointer, header, evidence, out)?;
                    if let Some(schema) = header.get("schema") {
                        collect_constraints(schema, &header_pointer, evidence, out)?;
                        if let Some(pattern) = schema.get("pattern") {
                            let pointer = append_token(&header_pointer, "pattern");
                            element(&pointer, pattern, evidence, out)?;
                        }
                    }
                    collect_property_children(header, &header_pointer, evidence, out)?;
                }
            }
            collect_body_properties(response, &response_pointer, evidence, out)?;
        }
    }
    if let Some(security) = operation.get("security") {
        element(&append_token(pointer, "security"), security, evidence, out)?;
    }
    Ok(())
}

fn collect_body_properties(
    body: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    if let Some(content) = body.get("content").and_then(Value::as_object) {
        for media in content.values() {
            if let Some(schema) = media.get("schema") {
                collect_property_children(schema, pointer, evidence, out)?;
            }
        }
    }
    Ok(())
}

fn collect_schema_elements(
    schema: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    element(pointer, schema, evidence, out)?;
    collect_constraints(schema, pointer, evidence, out)?;
    if schema.get("$ref").is_none()
        && let Some(pattern) = schema.get("pattern")
    {
        element(&append_token(pointer, "pattern"), pattern, evidence, out)?;
    }
    collect_property_children(schema, pointer, evidence, out)
}

/// The allowed values and the bounds of `schema`, whose evidence pointers start
/// with `pointer`. The `null` of a nullable type has no evidence of its own.
fn collect_constraints(
    schema: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    let values = schema.get("enum").and_then(Value::as_array);
    for (index, value) in values.into_iter().flatten().enumerate() {
        if !value.is_null() {
            element(&enum_value_pointer(pointer, index), value, evidence, out)?;
        }
    }
    for bound in Bound::ALL {
        if let Some(value) = schema.get(bound.keyword()) {
            element(
                &append_token(pointer, bound.keyword()),
                value,
                evidence,
                out,
            )?;
        }
    }
    Ok(())
}

fn collect_property_children(
    schema: &Value,
    pointer: &str,
    evidence: &BTreeMap<String, &PointerEvidence>,
    out: &mut Vec<BriefElement>,
) -> Result<(), BriefError> {
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            let property_pointer = append_token(&append_token(pointer, "properties"), name);
            collect_schema_elements(property, &property_pointer, evidence, out)?;
        }
    }
    if let Some(additional) = schema.get("additionalProperties")
        && (additional.is_object() || additional.is_boolean())
    {
        collect_schema_elements(
            additional,
            &append_token(pointer, "additionalProperties"),
            evidence,
            out,
        )?;
    }
    if let Some(items) = schema.get("items")
        && (items.is_object() || items.is_boolean())
    {
        collect_schema_elements(items, &append_token(pointer, "items"), evidence, out)?;
    }
    for keyword in ["oneOf", "anyOf", "allOf", "prefixItems"] {
        if let Some(items) = schema.get(keyword).and_then(Value::as_array) {
            let base = append_token(pointer, keyword);
            for (index, item) in items.iter().enumerate() {
                if item.is_object() || item.is_boolean() {
                    collect_schema_elements(
                        item,
                        &append_token(&base, &index.to_string()),
                        evidence,
                        out,
                    )?;
                }
            }
        }
    }
    if let Some(not) = schema.get("not")
        && (not.is_object() || not.is_boolean())
    {
        collect_schema_elements(not, &append_token(pointer, "not"), evidence, out)?;
    }
    if let Some(properties) = schema.get("patternProperties").and_then(Value::as_object) {
        let base = append_token(pointer, "patternProperties");
        for (pattern, property) in properties {
            collect_schema_elements(property, &append_token(&base, pattern), evidence, out)?;
        }
    }
    Ok(())
}

/// Return the transitive schema names referenced by an operation fingerprint.
/// Used by the port gate to scope component diffs to the manifest operations.
#[must_use]
pub fn operation_schema_closure(
    document: &crate::fingerprint::FingerprintDocument,
    operation: &OperationFingerprint,
) -> BTreeSet<String> {
    let mut roots = BTreeSet::new();
    for parameter in &operation.parameters {
        collect_shape_refs(&parameter.schema, &mut roots);
    }
    if let Some(body) = &operation.request_body {
        for schema in body.content.values() {
            collect_shape_refs(schema, &mut roots);
        }
    }
    for response in &operation.responses {
        for schema in response.headers.values() {
            collect_shape_refs(schema, &mut roots);
        }
        for schema in response.content.values() {
            collect_shape_refs(schema, &mut roots);
        }
    }
    let mut closure = BTreeSet::new();
    let mut pending: Vec<String> = roots.into_iter().collect();
    while let Some(name) = pending.pop() {
        if !closure.insert(name.clone()) {
            continue;
        }
        if let Some(schema) = document.schemas.get(&name) {
            let mut refs = BTreeSet::new();
            collect_shape_refs(schema, &mut refs);
            pending.extend(refs);
        }
    }
    closure
}

/// The schemas that `schema` refers to, in any subschema and in the keywords that
/// the fingerprint keeps as they are written.
fn collect_shape_refs(schema: &SchemaShape, refs: &mut BTreeSet<String>) {
    refs.extend(shape_references(schema).filter_map(mentioned_name));
    for child in schema.children() {
        collect_shape_refs(child, refs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::evidence::Evidence;
    use crate::core::fragment::{RouteFragment, SchemaFragment};
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn evidence(pointer: &str) -> PointerEvidence {
        PointerEvidence::new(pointer, Evidence::Cited).with_citation(Citation {
            file: "src/main.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "fn main() {}".to_owned(),
        })
    }

    fn cyclic_contract() -> Value {
        json!({
            "openapi": "3.1.0",
            "info": {"title": "Cycle", "version": "1"},
            "paths": {"/nodes/{id}": {"get": {
                "operationId": "getNode",
                "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                "responses": {"200": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Node"}}}}}
            }}},
            "components": {"schemas": {"Node": {
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": {"type": "string", "format": "uuid"},
                    "children": {"type": "array", "items": {"$ref": "#/components/schemas/Node"}}
                }
            }}}
        })
    }

    fn cyclic_evidence() -> Vec<PointerEvidence> {
        [
            "/paths/GET ~1nodes~1{id}",
            "/paths/GET ~1nodes~1{id}/parameters/0",
            "/paths/GET ~1nodes~1{id}/responses/200",
            "/components/schemas/Node",
            "/components/schemas/Node/properties/id",
            "/components/schemas/Node/properties/children",
            "/components/schemas/Node/properties/children/items",
        ]
        .iter()
        .map(|pointer| evidence(pointer))
        .collect()
    }

    fn input() -> VerifiedContract {
        VerifiedContract {
            yaml: serde_yaml_ng::to_string(&cyclic_contract()).expect("yaml"),
            commit: "0123456789abcdef".to_owned(),
            schemas: Vec::<SchemaFragment>::new(),
            routes: Vec::<RouteFragment>::new(),
            evidence: cyclic_evidence(),
        }
    }

    #[test]
    fn cyclic_closure_terminates_and_marks_backedge() {
        let bundle = generate(&input(), &[], false).expect("brief");
        assert_eq!(bundle.manifest.operations.len(), 1);
        let node = &bundle.shared_schemas["Node"];
        assert_eq!(node.cycle_markers.len(), 1);
        assert_eq!(node.cycle_markers[0].target, "Node");
        assert_eq!(
            node.cycle_markers[0].pointer,
            "/components/schemas/Node/properties/children/items/$ref"
        );
        assert_eq!(bundle.operations[0].shared_schemas, vec!["Node"]);
    }

    #[test]
    fn checklist_is_exact_fingerprint_per_operation_view() {
        let contract = cyclic_contract();
        let document = fingerprint(&contract);
        let bundle = generate(&input(), &[], false).expect("brief");
        let expected = serde_json::to_value(document.per_operation_view()["GET /nodes/{id}"])
            .expect("fingerprint json");
        let actual = serde_json::to_value(&bundle.operations[0].acceptance_checklist)
            .expect("checklist json");
        assert_eq!(actual, expected);
    }

    fn assert_markdown_represents(markdown: &str, value: &Value) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    assert!(
                        markdown.contains(key.as_str()),
                        "markdown is missing JSON key {key:?}"
                    );
                    assert_markdown_represents(markdown, child);
                }
            }
            Value::Array(items) => {
                for item in items {
                    assert_markdown_represents(markdown, item);
                }
            }
            Value::String(text) => {
                let escaped = serde_json::to_string(text).expect("string JSON");
                assert!(
                    markdown.contains(text.as_str()) || markdown.contains(&escaped),
                    "markdown is missing JSON string {text:?}"
                );
            }
            Value::Null => assert!(markdown.contains("null"), "markdown is missing null"),
            Value::Bool(boolean) => assert!(
                markdown.contains(&boolean.to_string()),
                "markdown is missing bool {boolean}"
            ),
            Value::Number(number) => assert!(
                markdown.contains(&number.to_string()),
                "markdown is missing number {number}"
            ),
        }
    }

    #[test]
    fn markdown_contains_every_json_field_and_scalar() {
        let bundle = generate(&input(), &[], false).expect("brief");
        let operation = &bundle.operations[0];
        let markdown = operation.render_markdown();
        let value = serde_json::to_value(operation).expect("json");
        for (field, field_value) in value.as_object().expect("object") {
            assert!(
                markdown.contains(&format!("## `{field}`")),
                "missing {field}"
            );
            assert_markdown_represents(&markdown, field_value);
        }
    }

    #[test]
    fn selectors_agree_with_manifest_and_unknown_fails() {
        let bundle = generate(&input(), &["getNode".to_owned()], false).expect("selected");
        assert_eq!(
            bundle.manifest.operations[0].operation_id.as_deref(),
            Some("getNode")
        );
        let error = generate(&input(), &["missing".to_owned()], false).expect_err("unknown");
        assert!(matches!(error, BriefError::UnknownSelector { .. }));
    }

    #[test]
    fn generation_is_byte_deterministic() {
        let first = generate(&input(), &[], false).expect("first").files();
        let second = generate(&input(), &[], false).expect("second").files();
        assert_eq!(first, second);
    }

    #[test]
    fn missing_snippet_fails_closed() {
        let mut input = input();
        input.evidence[0].citation = None;
        let error = generate(&input, &[], false).expect_err("missing citation");
        assert!(matches!(error, BriefError::MissingSource { .. }));
    }
    #[test]
    fn shared_schema_filenames_are_unique_case_insensitively() {
        let contract = json!({
            "openapi": "3.1.0",
            "info": {"title": "Case", "version": "1"},
            "paths": {"/x": {"get": {
                "operationId": "getX",
                "responses": {"200": {
                    "description": "ok",
                    "content": {
                        "application/json": {"schema": {"$ref": "#/components/schemas/Foo"}},
                        "application/x-foo": {"schema": {"$ref": "#/components/schemas/foo"}}
                    }
                }}
            }}},
            "components": {"schemas": {
                "Foo": {"type": "object", "properties": {"a": {"type": "string"}}},
                "foo": {"type": "object", "properties": {"b": {"type": "integer"}}}
            }}
        });
        let evidence: Vec<PointerEvidence> = [
            "/paths/GET ~1x",
            "/paths/GET ~1x/responses/200",
            "/components/schemas/Foo",
            "/components/schemas/Foo/properties/a",
            "/components/schemas/foo",
            "/components/schemas/foo/properties/b",
        ]
        .iter()
        .map(|pointer| evidence(pointer))
        .collect();
        let bundle = generate(
            &VerifiedContract {
                yaml: serde_yaml_ng::to_string(&contract).expect("yaml"),
                commit: "fixture".to_owned(),
                schemas: Vec::new(),
                routes: Vec::new(),
                evidence,
            },
            &[],
            false,
        )
        .expect("brief");
        let files = bundle.files();
        let schema_files: Vec<&String> = files
            .keys()
            .filter(|path| path.starts_with("shared/schemas/"))
            .collect();
        assert_eq!(schema_files.len(), 2, "{schema_files:?}");
        let lower: BTreeSet<String> = schema_files
            .iter()
            .map(|path| path.to_ascii_lowercase())
            .collect();
        assert_eq!(
            lower.len(),
            2,
            "case-insensitive collision: {schema_files:?}"
        );
        let foo: Value = serde_json::from_str(&files["shared/schemas/Foo.json"]).expect("Foo");
        let lower_foo: Value =
            serde_json::from_str(&files["shared/schemas/foo~2.json"]).expect("foo");
        assert_eq!(foo["name"], "Foo");
        assert_eq!(lower_foo["name"], "foo");
    }

    #[test]
    fn a_path_item_is_read_beside_and_behind_its_reference() {
        let contract = json!({
            "paths": {"/a": {"$ref": "#/components/pathItems/A", "get": {"operationId": "near"}}},
            "components": {"pathItems": {"A": {
                "get": {"operationId": "hidden"},
                "post": {"operationId": "behind"},
            }}},
        });
        let id = |method| raw_operation(&contract, method, "/a").map(|raw| &raw["operationId"]);
        assert_eq!(id("GET"), Some(&json!("near")));
        assert_eq!(id("POST"), Some(&json!("behind")));
        assert_eq!(id("PUT"), None);
    }

    #[test]
    fn brief_elements_cover_composition_additional_properties_and_path_item_parameters() {
        let contract = json!({
            "openapi": "3.1.0",
            "info": {"title": "Coverage", "version": "1"},
            "paths": {"/things": {
                "parameters": [
                    {"name": "trace", "in": "query", "required": false, "schema": {"type": "string"}}
                ],
                "get": {
                    "operationId": "listThings",
                    "parameters": [
                        {"name": "id", "in": "query", "required": false, "schema": {"type": "string"}}
                    ],
                    "responses": {"200": {
                        "description": "ok",
                        "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Thing"}}}
                    }}
                }
            }},
            "components": {"schemas": {
                "Thing": {
                    "type": "object",
                    "properties": {
                        "extra": {"type": "object", "additionalProperties": {"type": "string"}},
                        "choice": {"oneOf": [{"type": "string"}, {"type": "number"}]},
                        "patternMap": {"type": "object", "patternProperties": {"^x-": {"type": "string"}}},
                        "tuple": {"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}]},
                        "negated": {"not": {"type": "string"}}
                    }
                }
            }}
        });
        let pointers = [
            "/paths/GET ~1things",
            "/paths/~1things/parameters/0",
            "/paths/GET ~1things/parameters/0",
            "/paths/GET ~1things/responses/200",
            "/components/schemas/Thing",
            "/components/schemas/Thing/properties/extra",
            "/components/schemas/Thing/properties/extra/additionalProperties",
            "/components/schemas/Thing/properties/choice",
            "/components/schemas/Thing/properties/choice/oneOf/0",
            "/components/schemas/Thing/properties/choice/oneOf/1",
            "/components/schemas/Thing/properties/patternMap",
            "/components/schemas/Thing/properties/patternMap/patternProperties/^x-",
            "/components/schemas/Thing/properties/tuple",
            "/components/schemas/Thing/properties/tuple/prefixItems/0",
            "/components/schemas/Thing/properties/tuple/prefixItems/1",
            "/components/schemas/Thing/properties/negated",
            "/components/schemas/Thing/properties/negated/not",
        ];
        let evidence: Vec<PointerEvidence> =
            pointers.iter().map(|pointer| evidence(pointer)).collect();
        let bundle = generate(
            &VerifiedContract {
                yaml: serde_yaml_ng::to_string(&contract).expect("yaml"),
                commit: "fixture".to_owned(),
                schemas: Vec::new(),
                routes: Vec::new(),
                evidence,
            },
            &[],
            false,
        )
        .expect("brief");
        let operation_pointers: Vec<&str> = bundle.operations[0]
            .elements
            .iter()
            .map(|element| element.pointer.as_str())
            .collect();
        assert!(
            operation_pointers.contains(&"/paths/~1things/parameters/0"),
            "{operation_pointers:?}"
        );
        let schema_pointers: Vec<&str> = bundle.shared_schemas["Thing"]
            .elements
            .iter()
            .map(|element| element.pointer.as_str())
            .collect();
        for expected in [
            "/components/schemas/Thing/properties/extra/additionalProperties",
            "/components/schemas/Thing/properties/choice/oneOf/0",
            "/components/schemas/Thing/properties/choice/oneOf/1",
            "/components/schemas/Thing/properties/patternMap/patternProperties/^x-",
            "/components/schemas/Thing/properties/tuple/prefixItems/0",
            "/components/schemas/Thing/properties/tuple/prefixItems/1",
            "/components/schemas/Thing/properties/negated/not",
        ] {
            assert!(
                schema_pointers.contains(&expected),
                "missing {expected}: {schema_pointers:?}"
            );
        }
    }

    #[test]
    fn prose_fields_and_markdown_tables_cover_expanded_metadata_and_pipes() {
        let mut bundle = generate(&input(), &[], false).expect("brief");
        for field in ["title", "$schema", "$id", "$comment"] {
            assert!(
                bundle.operations[0]
                    .prose_fields
                    .iter()
                    .any(|listed| listed == field),
                "prose_fields missing {field}: {:?}",
                bundle.operations[0].prose_fields
            );
        }
        let operation = &mut bundle.operations[0];
        operation.parameters[0].name = "id|raw".to_owned();
        operation.responses[0].status = "2|0".to_owned();
        operation.responses[0]
            .headers
            .insert("X|Header".to_owned(), SchemaShape::default());
        let markdown = operation.render_markdown();
        assert!(markdown.contains("`id\\|raw`"), "{markdown}");
        assert!(markdown.contains("`2\\|0`"), "{markdown}");
        assert!(markdown.contains("X\\|Header"), "{markdown}");
    }

    #[cfg(unix)]
    #[test]
    fn write_to_rejects_symlink_output_without_touching_its_target() {
        use std::os::unix::fs::symlink;

        let bundle = generate(&input(), &[], false).expect("brief");
        let dir = std::env::temp_dir().join(format!(
            "nasca-brief-symlink-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let target = dir.join("target");
        std::fs::create_dir_all(&target).expect("target");
        let out = dir.join("briefs");
        symlink(&target, &out).expect("symlink");
        let error = bundle.write_to(&out).expect_err("symlink rejected");
        match error {
            BriefError::Output { message, .. } => {
                assert!(message.contains("symbolic link"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(
            std::fs::symlink_metadata(&out)
                .expect("symlink metadata")
                .file_type()
                .is_symlink()
        );
        assert!(
            std::fs::read_dir(&target)
                .expect("target entries")
                .next()
                .is_none()
        );
        std::fs::remove_file(&out).expect("remove symlink");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_to_stages_atomically_and_leaves_no_temp_directory() {
        let bundle = generate(&input(), &[], false).expect("brief");
        let dir = std::env::temp_dir().join(format!(
            "nasca-brief-atomic-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("parent");
        let out = dir.join("briefs");
        std::fs::create_dir_all(&out).expect("empty out dir");
        bundle.write_to(&out).expect("write briefs");
        assert!(out.join("manifest.json").is_file());
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .expect("parent entries")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, vec!["briefs".to_owned()], "{entries:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
