//! Evidence sidecar validation/JSON and YAML rendering.

use super::*;

/// Format version of the `evidence.json` sidecar written by [`emit`].
///
/// `MAJOR.MINOR`: additive changes bump the minor version, breaking changes
/// bump the major version and publish a new schema document. Consumers should
/// accept any `1.x` document, check the major version, and ignore fields they
/// do not understand. The matching JSON Schema is
/// `schemas/evidence-v1.schema.json`, served at [`EVIDENCE_SCHEMA_URL`].
pub const EVIDENCE_FORMAT_VERSION: &str = "1.2";

/// Stable URL of the JSON Schema describing `evidence.json`.
///
/// The schema source is `schemas/evidence-v1.schema.json` in the repository;
/// the docs site serves it at this URL.
pub const EVIDENCE_SCHEMA_URL: &str = "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json";

#[derive(Serialize)]
pub(super) struct SidecarDocument<'a> {
    pub(super) openapi: &'static str,
    pub(super) format_version: &'static str,
    #[serde(rename = "$schema")]
    pub(super) schema: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) provenance: Option<&'a EvidenceProvenance>,
    pub(super) elements: BTreeMap<&'a str, SidecarElementJson>,
    /// Captured examples. They are no elements: they have no grade.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) examples: Vec<SidecarExampleJson<'a>>,
}

/// What says in `evidence.json` that a value was captured by a probe.
pub const OBSERVED_EXAMPLE: &str = "observed-example";

#[derive(Serialize)]
pub(super) struct SidecarExampleJson<'a> {
    #[serde(flatten)]
    pub(super) origin: &'a Origin,
    pub(super) evidence: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) hidden: Vec<HiddenValue>,
}

#[derive(Serialize)]
pub(super) struct SidecarElementJson {
    pub(super) evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) citation: Option<SidecarCitationJson>,
    /// Declared dependencies beyond the citation (issue #103). Snippets are
    /// omitted like citation snippets: the sidecar records `file:line`
    /// provenance only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) depends_on: Vec<Dependency>,
}

#[derive(Serialize)]
pub(super) struct SidecarCitationJson {
    pub(super) file: String,
    pub(super) start_line: u32,
    pub(super) end_line: u32,
}

/// Cheap structural sanity check for one sidecar entry, mirroring the
/// invariants of `schemas/evidence-v1.schema.json` that can be violated by a
/// caller-built [`PointerEvidence`] citation. Full schema validation is
/// test-only; this keeps runtime output honest without a validation
/// dependency.
pub(super) fn validate_sidecar_entry(
    pointer: &str,
    entry: &RecordedEntry,
) -> Result<(), EmitError> {
    let invalid = |reason: String| EmitError::InvalidSidecarEntry {
        pointer: pointer.to_owned(),
        reason,
    };
    if !pointer.starts_with('/') {
        return Err(invalid(
            "pointer must be an RFC 6901 pointer starting with '/'".to_owned(),
        ));
    }
    if entry.evidence == Evidence::Observed(0) {
        return Err(invalid(
            "observed evidence count must be at least 1".to_owned(),
        ));
    }
    for dependency in &entry.depends_on {
        if dependency.file.is_empty() {
            return Err(invalid("dependency file must not be empty".to_owned()));
        }
        if let Some((start, end)) = dependency.span()
            && (start < 1 || end < start)
        {
            return Err(invalid(format!(
                "dependency range {start}-{end} is invalid"
            )));
        }
    }
    if let Some(citation) = &entry.citation {
        if citation.file.is_empty() {
            return Err(invalid("citation file must not be empty".to_owned()));
        }
        if citation.start_line < 1 {
            return Err(invalid("citation start_line must be at least 1".to_owned()));
        }
        if citation.end_line < citation.start_line {
            return Err(invalid(format!(
                "citation end_line {} is before start_line {}",
                citation.end_line, citation.start_line
            )));
        }
        if citation.end_line - citation.start_line > MAX_SPAN_LINE_DIFF {
            return Err(invalid(format!(
                "citation spans {} lines; the cap is {} lines of difference",
                citation.end_line - citation.start_line,
                MAX_SPAN_LINE_DIFF
            )));
        }
    }
    let canonical_prefix = ["/paths", "/components", "/x-static-fallback"]
        .iter()
        .any(|prefix| pointer == *prefix || pointer.starts_with(&format!("{prefix}/")));
    if !canonical_prefix {
        return Err(invalid(
            "pointer must start with /paths, /components or /x-static-fallback".to_owned(),
        ));
    }
    Ok(())
}

pub(super) fn render_evidence_json(
    entries: &BTreeMap<String, RecordedEntry>,
    shown: &[&Example],
    provenance: Option<&EvidenceProvenance>,
) -> Result<String, EmitError> {
    let mut elements = BTreeMap::new();
    for (pointer, entry) in entries {
        validate_sidecar_entry(pointer, entry)?;
        elements.insert(
            pointer.as_str(),
            SidecarElementJson {
                evidence: entry.evidence.as_str(),
                citation: entry.citation.as_ref().map(|citation| SidecarCitationJson {
                    file: citation.file.clone(),
                    start_line: citation.start_line,
                    end_line: citation.end_line,
                }),
                depends_on: entry
                    .depends_on
                    .iter()
                    .map(|dependency| {
                        let mut dependency = dependency.clone();
                        dependency.snippet = None;
                        dependency
                    })
                    .collect(),
            },
        );
    }
    let document = SidecarDocument {
        openapi: "3.1.0",
        format_version: EVIDENCE_FORMAT_VERSION,
        schema: EVIDENCE_SCHEMA_URL,
        provenance,
        elements,
        examples: shown
            .iter()
            .map(|example| SidecarExampleJson {
                origin: &example.origin,
                evidence: OBSERVED_EXAMPLE,
                hidden: example.hidden.iter().map(HiddenValue::of).collect(),
            })
            .collect(),
    };
    let mut json = serde_json::to_string_pretty(&document)
        .expect("serializing the evidence sidecar to JSON cannot fail");
    json.push('\n');
    Ok(json)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Yaml {
    Bool(bool),
    Int(i64),
    Number(serde_json::Number),
    Null,
    Str(String),
    Seq(Vec<Yaml>),
    FlowSeq(Vec<Yaml>),
    Map(Vec<(String, Yaml)>),
}

pub(super) fn json_yaml(value: &serde_json::Value) -> Yaml {
    match value {
        serde_json::Value::Null => Yaml::Null,
        serde_json::Value::Bool(value) => Yaml::Bool(*value),
        serde_json::Value::Number(value) => Yaml::Number(value.clone()),
        serde_json::Value::String(value) => Yaml::Str(value.clone()),
        serde_json::Value::Array(items) => Yaml::Seq(items.iter().map(json_yaml).collect()),
        serde_json::Value::Object(fields) => Yaml::Map(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), json_yaml(value)))
                .collect(),
        ),
    }
}

pub(super) fn render_yaml(root: &Yaml) -> String {
    let mut out = String::new();
    match root {
        Yaml::Map(entries) => render_map_entries(entries, 0, &mut out),
        Yaml::FlowSeq(items) => {
            out.push_str(&render_flow_seq(items));
            out.push('\n');
        }
        scalar => {
            out.push_str(&render_scalar(scalar));
            out.push('\n');
        }
    }
    out
}

pub(super) fn push_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push(' ');
    }
}

pub(super) fn render_map_entries(entries: &[(String, Yaml)], indent: usize, out: &mut String) {
    for (key, value) in entries {
        push_indent(out, indent);
        out.push_str(&render_key(key));
        out.push(':');
        render_after_colon(value, indent, out);
    }
}

pub(super) fn render_after_colon(value: &Yaml, indent: usize, out: &mut String) {
    match value {
        Yaml::Map(entries) if entries.is_empty() => out.push_str(" {}\n"),
        Yaml::Seq(items) if items.is_empty() => out.push_str(" []\n"),
        Yaml::FlowSeq(items) => {
            out.push(' ');
            out.push_str(&render_flow_seq(items));
            out.push('\n');
        }
        Yaml::Map(entries) => {
            out.push('\n');
            render_map_entries(entries, indent + 2, out);
        }
        Yaml::Seq(items) => {
            out.push('\n');
            render_seq_items(items, indent + 2, out);
        }
        scalar => {
            out.push(' ');
            out.push_str(&render_scalar(scalar));
            out.push('\n');
        }
    }
}

pub(super) fn render_seq_items(items: &[Yaml], indent: usize, out: &mut String) {
    for item in items {
        push_indent(out, indent);
        match item {
            Yaml::Map(entries) if entries.is_empty() => out.push_str("- {}\n"),
            Yaml::Seq(inner) if inner.is_empty() => out.push_str("- []\n"),
            Yaml::Map(entries) => {
                out.push_str("- ");
                let (first, rest) = entries.split_first().expect("map is non-empty");
                out.push_str(&render_key(&first.0));
                out.push(':');
                render_after_colon(&first.1, indent + 2, out);
                render_map_entries(rest, indent + 2, out);
            }
            Yaml::Seq(inner) => {
                out.push_str("-\n");
                render_seq_items(inner, indent + 2, out);
            }
            Yaml::FlowSeq(inner) => {
                out.push_str("- ");
                out.push_str(&render_flow_seq(inner));
                out.push('\n');
            }
            scalar => {
                out.push_str("- ");
                out.push_str(&render_scalar(scalar));
                out.push('\n');
            }
        }
    }
}

pub(super) fn render_flow_seq(items: &[Yaml]) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&render_scalar(item));
    }
    out.push(']');
    out
}

pub(super) fn render_scalar(value: &Yaml) -> String {
    match value {
        Yaml::Bool(true) => "true".to_owned(),
        Yaml::Bool(false) => "false".to_owned(),
        Yaml::Int(number) => number.to_string(),
        Yaml::Number(number) => number.to_string(),
        Yaml::Null => "null".to_owned(),
        Yaml::Str(text) => quote_string(text),
        _ => unreachable!("render_scalar called on a collection"),
    }
}

pub(super) fn render_key(key: &str) -> String {
    if is_plain_key(key) {
        key.to_owned()
    } else {
        quote_string(key)
    }
}

/// Quote a string as a YAML double-quoted scalar.
///
/// Escaping is JSON-compatible (`"`, `\`, the short escapes `\b`, `\f`, `\n`,
/// `\r`, `\t`, and `\u00XX` for the remaining C0 controls) plus `\u00XX` for
/// DEL (`0x7F`) and the C1 control block (`0x80..=0x9F`), which are forbidden
/// raw inside YAML double-quoted scalars. Every other character (including
/// non-ASCII text above `0x9F`) is emitted verbatim as UTF-8.
pub(super) fn quote_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20
                || (0x7f..=0x9f).contains(&(ch as u32))
                || matches!(ch as u32, 0x2028 | 0x2029 | 0xfffe | 0xffff) =>
            {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub(super) fn is_plain_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')) {
        return false;
    }
    !matches!(
        key.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
    )
}
