//! Deterministic per-artifact port briefs for file-format contracts
//! (JSON & Markdown renderers, issue #223).

use serde::{Deserialize, Serialize};

use super::fingerprint::{file_contract_fingerprint, file_fingerprint_sha256};
use super::schema::{FileArtifactDoc, FileContractDoc, FileFormatKind, NormalizePolicy};
use crate::core::fragment::Citation;

/// Deterministic summary of a single artifact's port brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileArtifactBrief {
    /// Stable artifact identifier.
    pub id: String,
    /// Relative path pattern.
    pub path_pattern: String,
    /// Declared file format.
    pub format: FileFormatKind,
    /// Applied normalization rules.
    pub normalize: NormalizePolicy,
    /// Compact summary of the attached JSON Schema (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_summary: Option<String>,
    /// Required structured field names / pointers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_fields: Vec<String>,
    /// Declared golden fixture path (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub golden_path: Option<String>,
    /// Optional golden sample snippet (loaded by caller I/O layer if available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub golden_sample: Option<String>,
    /// Optional CLI command emitting this artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_command: Option<String>,
    /// Source / golden citations proving this artifact.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<Citation>,
}

/// Complete deterministic brief bundle for a [`FileContractDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBriefBundle {
    /// Contract name.
    pub contract_name: String,
    /// Contract schema version.
    pub contract_version: String,
    /// Canonical structural fingerprint SHA-256 hex digest.
    pub fingerprint_sha256: String,
    /// Per-artifact briefs sorted deterministically by `id`.
    pub artifacts: Vec<FileArtifactBrief>,
}

/// Build a deterministic [`FileBriefBundle`] from a [`FileContractDoc`].
///
/// `golden_loader` optionally supplies a golden sample preview string for an
/// artifact's declared `golden_path` while keeping this module 100% pure.
#[must_use]
pub fn build_file_brief_bundle(
    doc: &FileContractDoc,
    golden_loader: impl Fn(&FileArtifactDoc) -> Option<String>,
) -> FileBriefBundle {
    let fp = file_contract_fingerprint(doc);
    let fingerprint_sha256 = file_fingerprint_sha256(&fp);

    let mut artifacts: Vec<FileArtifactBrief> = doc
        .artifacts
        .iter()
        .map(|art| FileArtifactBrief {
            id: art.id.clone(),
            path_pattern: art.path_pattern.clone(),
            format: art.format,
            normalize: art.normalize.clone(),
            schema_summary: art.schema.as_ref().map(summarize_schema),
            required_fields: art.required_fields.clone(),
            golden_path: art.golden_path.clone(),
            golden_sample: golden_loader(art),
            cli_command: art.cli_command.clone(),
            citations: art.citations.clone(),
        })
        .collect();
    artifacts.sort_by(|a, b| a.id.cmp(&b.id));

    FileBriefBundle {
        contract_name: doc.name.clone(),
        contract_version: doc.version.clone(),
        fingerprint_sha256,
        artifacts,
    }
}

/// Render a [`FileBriefBundle`] as deterministic Markdown.
#[must_use]
pub fn render_file_brief_markdown(bundle: &FileBriefBundle) -> String {
    let mut out = format!(
        "# File-Format Port Brief: {}\n\n\
         - **Version**: `{}`\n\
         - **Fingerprint**: `sha256:{}`\n\
         - **Artifacts**: {}\n",
        bundle.contract_name,
        bundle.contract_version,
        bundle.fingerprint_sha256,
        bundle.artifacts.len()
    );

    for art in &bundle.artifacts {
        out.push_str(&format!("\n## `{}`\n\n", art.id));
        out.push_str(&format!("- **Path**: `{}`\n", art.path_pattern));
        out.push_str(&format!("- **Format**: `{}`\n", art.format.as_str()));
        if let Some(cmd) = &art.cli_command {
            out.push_str(&format!("- **Command**: `{cmd}`\n"));
        }
        out.push_str(&format!(
            "- **Normalize**: sort_keys=`{}`, normalize_newlines=`{}`, trim_trailing_whitespace=`{}`, strip_bom=`{}`, timestamp_tolerance_ms=`{}`\n",
            art.normalize.sort_keys,
            art.normalize.normalize_newlines,
            art.normalize.trim_trailing_whitespace,
            art.normalize.strip_bom,
            art.normalize.timestamp_tolerance_ms
        ));
        if !art.normalize.ignore_pointers.is_empty() {
            out.push_str(&format!(
                "- **Ignore pointers**: {}\n",
                art.normalize
                    .ignore_pointers
                    .iter()
                    .map(|p| format!("`{p}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !art.normalize.redact_patterns.is_empty() {
            out.push_str(&format!(
                "- **Redact patterns**: {}\n",
                art.normalize
                    .redact_patterns
                    .iter()
                    .map(|p| format!("`{p}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !art.required_fields.is_empty() {
            out.push_str(&format!(
                "- **Required fields**: {}\n",
                art.required_fields
                    .iter()
                    .map(|f| format!("`{f}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(summary) = &art.schema_summary {
            out.push_str(&format!("- **Schema**: {summary}\n"));
        }
        if let Some(golden) = &art.golden_path {
            out.push_str(&format!("- **Golden**: `{golden}`\n"));
        }
        if let Some(sample) = &art.golden_sample {
            out.push_str("\n### Golden sample\n\n```\n");
            out.push_str(sample);
            if !sample.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("```\n");
        }
        if !art.citations.is_empty() {
            out.push_str("\n### Citations\n\n");
            for cit in &art.citations {
                out.push_str(&format!(
                    "- `{}:{}-{}`\n",
                    cit.file, cit.start_line, cit.end_line
                ));
            }
        }
    }
    out
}

/// Produce a deterministic one-line summary of a JSON Schema object.
#[must_use]
pub fn summarize_schema(schema: &serde_json::Value) -> String {
    let mut parts = Vec::new();
    if let Some(ty) = schema.get("type") {
        parts.push(format!("type={ty}"));
    }
    if let Some(req) = schema.get("required").and_then(serde_json::Value::as_array) {
        let keys: Vec<&str> = req.iter().filter_map(serde_json::Value::as_str).collect();
        if !keys.is_empty() {
            parts.push(format!("required=[{}]", keys.join(", ")));
        }
    }
    if let Some(props) = schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
    {
        let mut keys: Vec<&str> = props.keys().map(String::as_str).collect();
        keys.sort_unstable();
        if !keys.is_empty() {
            parts.push(format!("properties=[{}]", keys.join(", ")));
        }
    }
    if let Some(addl) = schema.get("additionalProperties") {
        parts.push(format!("additionalProperties={addl}"));
    }
    if parts.is_empty() {
        "object schema".to_owned()
    } else {
        parts.join("; ")
    }
}
