//! Repo-confined, anti-spoofing citation anchoring for file-format contracts
//! and committed golden fixtures (issue #223).
//!
//! Recognizes:
//! - Go struct tags: `` `json:"name,..."` ``, `` `yaml:"name,..."` ``, `` `toml:"name,..."` ``
//! - Rust serde attributes (`#[serde(rename = "name")]`) and struct field names
//! - Blood struct field names (`field: Type`)
//! - Subtitle caption markers (`WEBVTT`, `-->`)
//! - Golden fixture paths (`testdata/wire/...`, `*.golden`, `manifest.json`, etc.)
//!
//! Source files are comment-stripped before matching so comments or prose alone
//! never anchor an artifact. Fixture files (`.json`, `.yaml`, `.yml`, `.toml`,
//! `.srt`, `.vtt`, `.golden`, `.txt`, `.wire`) are verified verbatim by
//! [`CitationReader`] confinement + range + snippet matching.

use std::fmt;
use std::path::Path;

use crate::core::citation::{CitationFacts, DropReason};
use crate::core::file_contract::FileFormatKind;
use crate::core::fragment::Citation;

use super::verify_content::check_range_and_snippet;
use super::{
    AnchorLanguage, CitationError, CitationFailure, CitationReader, anchor_language,
    anchor_text_for_span, contains_serde_wire_name, find_string_spans, is_go_path, is_rust_path,
    occurrence_in_string,
};

/// Expected anchor element proved by a file-format contract citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAnchorTarget {
    /// A structured field name serialized in Go/Rust/Blood code or present in a fixture.
    Field { name: String },
    /// A subtitle caption marker (`WEBVTT`, `-->`) emitted in code or present in a fixture.
    CaptionMarker { format: FileFormatKind },
    /// A reference to a golden fixture or artifact path pattern.
    FixturePath { path: String },
    /// Any of the artifact's concrete signals (required fields, caption marker, or path).
    Artifact {
        path_pattern: String,
        format: FileFormatKind,
        golden_path: Option<String>,
        required_fields: Vec<String>,
    },
}

/// Error constructing a reader for file-contract citation checks.
#[derive(Debug)]
pub enum FileAnchorError {
    Citation(CitationError),
}

impl fmt::Display for FileAnchorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Citation(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for FileAnchorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Citation(err) => Some(err),
        }
    }
}

impl From<CitationError> for FileAnchorError {
    fn from(err: CitationError) -> Self {
        Self::Citation(err)
    }
}

/// Outcome of verifying one file-format contract citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCitationCheck {
    /// Core boolean facts (rules 1–5).
    pub facts: CitationFacts,
    /// First failing rule detail, if any.
    pub failure: Option<CitationFailure>,
    /// Whether the cited file was treated as a golden fixture rather than source code.
    pub is_fixture: bool,
}

impl FileCitationCheck {
    /// Whether every rule passed.
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.facts.all()
    }

    /// Core [`DropReason`] for the failing rule, if any.
    #[must_use]
    pub fn drop_reason(&self) -> Option<DropReason> {
        self.failure.as_ref().map(CitationFailure::drop_reason)
    }

    fn failed(is_fixture: bool, facts: CitationFacts, failure: CitationFailure) -> Self {
        Self {
            facts,
            failure: Some(failure),
            is_fixture,
        }
    }
}

/// Verify a file-format citation against `repo_root` with a fresh confined reader.
pub fn verify_file_citation(
    repo_root: &Path,
    citation: &Citation,
    target: &FileAnchorTarget,
) -> Result<FileCitationCheck, FileAnchorError> {
    let reader = CitationReader::new(repo_root)?;
    Ok(verify_file_citation_with_reader(&reader, citation, target))
}

/// Verify a file-format citation using an existing confined [`CitationReader`].
#[must_use]
pub fn verify_file_citation_with_reader(
    reader: &CitationReader,
    citation: &Citation,
    target: &FileAnchorTarget,
) -> FileCitationCheck {
    let cited_path = Path::new(&citation.file);
    let is_fixture = is_fixture_path(cited_path);

    // Rule 1: repo confinement + symlink-escape rejection + regular file.
    let cached = match reader.load_source(&citation.file) {
        Ok(cached) => cached,
        Err(failure) => {
            return FileCitationCheck::failed(
                is_fixture,
                CitationFacts {
                    file_exists: false,
                    range_valid: false,
                    span_within_cap: false,
                    snippet_matches: false,
                    anchor_matches: false,
                },
                failure,
            );
        }
    };

    // Rules 2 & 3: range validity, anti-gaming cap, normalized snippet match.
    let file_lines: Vec<&[u8]> = cached.normalized.iter().map(Vec::as_slice).collect();
    if let Err(check) = check_range_and_snippet(citation, &file_lines, true) {
        return FileCitationCheck {
            facts: check.facts,
            failure: check.failure,
            is_fixture,
        };
    }

    // Rule 4 & 5: comment-strip source files; keep golden fixture text verbatim.
    let full_text = String::from_utf8_lossy(&cached.content);
    let language = anchor_language(&cached.resolved);
    let anchor_matches = if is_fixture {
        let start_idx = (citation.start_line as usize).saturating_sub(1);
        let end_idx = (citation.end_line as usize).min(cached.normalized.len());
        let span_text = if start_idx < end_idx {
            cached.normalized[start_idx..end_idx]
                .iter()
                .map(|l| String::from_utf8_lossy(l).into_owned())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
        fixture_anchor_matches(&citation.file, &span_text, target)
    } else {
        let masked = anchor_text_for_span(
            &cached.resolved,
            &full_text,
            citation.start_line,
            citation.end_line,
        );
        source_anchor_matches(&masked, language, &cached.resolved, target)
    };

    FileCitationCheck {
        facts: CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches,
        },
        failure: if anchor_matches {
            None
        } else {
            Some(CitationFailure::AnchorMismatch)
        },
        is_fixture,
    }
}

/// Whether `path` looks like a committed golden fixture / data file rather than
/// executable source code.
#[must_use]
pub fn is_fixture_path(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some("json" | "yaml" | "yml" | "toml" | "srt" | "vtt" | "golden" | "txt" | "wire")
    )
}

fn fixture_anchor_matches(cited_file: &str, span_text: &str, target: &FileAnchorTarget) -> bool {
    let normalized_cited = cited_file.replace('\\', "/");
    match target {
        FileAnchorTarget::Field { name } => !name.is_empty() && span_text.contains(name.as_str()),
        FileAnchorTarget::CaptionMarker { format } => match format {
            FileFormatKind::Vtt => span_text.contains("WEBVTT") || span_text.contains("-->"),
            FileFormatKind::Srt => span_text.contains("-->"),
            _ => false,
        },
        FileAnchorTarget::FixturePath { path } => fixture_path_matches(&normalized_cited, path),
        FileAnchorTarget::Artifact {
            path_pattern,
            format,
            golden_path,
            required_fields,
        } => {
            if let Some(golden) = golden_path
                && fixture_path_matches(&normalized_cited, golden)
            {
                return true;
            }
            if fixture_path_matches(&normalized_cited, path_pattern) {
                return true;
            }
            if format.is_caption() && (span_text.contains("WEBVTT") || span_text.contains("-->")) {
                return true;
            }
            if !required_fields.is_empty()
                && required_fields.iter().any(|f| {
                    let key = field_leaf_name(f);
                    !key.is_empty() && span_text.contains(key.as_str())
                })
            {
                return true;
            }
            // Fall back to checking if the cited fixture file name matches the artifact basename.
            let cited_name = Path::new(&normalized_cited)
                .file_name()
                .and_then(|n| n.to_str());
            let target_name = Path::new(path_pattern).file_name().and_then(|n| n.to_str());
            cited_name.is_some() && cited_name == target_name
        }
    }
}

fn fixture_path_matches(cited: &str, expected: &str) -> bool {
    let exp = expected.replace('\\', "/");
    if exp.is_empty() {
        return false;
    }
    cited == exp || cited.ends_with(&format!("/{exp}"))
}

fn source_anchor_matches(
    masked: &str,
    language: AnchorLanguage,
    resolved: &Path,
    target: &FileAnchorTarget,
) -> bool {
    if masked.trim().is_empty() {
        return false;
    }
    let spans = find_string_spans(masked, language);
    match target {
        FileAnchorTarget::Field { name } => {
            field_anchor_in_source(masked, &spans, name, language, resolved)
        }
        FileAnchorTarget::CaptionMarker { format } => {
            caption_marker_in_source(masked, &spans, *format)
        }
        FileAnchorTarget::FixturePath { path } => fixture_path_in_source(masked, &spans, path),
        FileAnchorTarget::Artifact {
            path_pattern,
            format,
            golden_path,
            required_fields,
        } => {
            if required_fields
                .iter()
                .any(|f| field_anchor_in_source(masked, &spans, f, language, resolved))
            {
                return true;
            }
            if format.is_caption() && caption_marker_in_source(masked, &spans, *format) {
                return true;
            }
            if fixture_path_in_source(masked, &spans, path_pattern) {
                return true;
            }
            if let Some(golden) = golden_path
                && fixture_path_in_source(masked, &spans, golden)
            {
                return true;
            }
            false
        }
    }
}

/// Match Go `json:"..."`/`yaml:"..."`/`toml:"..."` tags, Rust `#[serde(...)]`
/// rename attributes, or struct field declarations (`field:` in Rust/Blood, or
/// Go/Rust/Blood identifier outside strings/comments).
fn field_anchor_in_source(
    masked: &str,
    spans: &[super::StringSpan],
    field_name: &str,
    language: AnchorLanguage,
    resolved: &Path,
) -> bool {
    let field_name = field_leaf_name(field_name);
    if field_name.is_empty() {
        return false;
    }
    if is_go_path(resolved) && contains_go_struct_tag(masked, spans, &field_name) {
        return true;
    }
    if is_rust_path(resolved) && contains_serde_wire_name(masked, &field_name) {
        return true;
    }
    // Struct field declarations: `name: Type` (Rust/Blood/TS) or `Field Type` (Go).
    if contains_struct_field_decl(masked, spans, &field_name, language) {
        return true;
    }
    // Quoted JSON/map keys (`"field": ...` or `'field': ...`).
    super::contains_quoted_key(masked, &field_name, spans)
}

fn field_leaf_name(field: &str) -> String {
    if let Some(rest) = field.strip_prefix('/') {
        let leaf = rest.rsplit('/').next().unwrap_or(field);
        crate::io::pointer::unescape_token(leaf).unwrap_or_else(|_| leaf.to_owned())
    } else {
        field.to_owned()
    }
}

/// Recognize Go struct tags `json:"name,..."`, `yaml:"name,..."`, or `toml:"name,..."`
/// strictly inside string/raw-string literals (never comments).
fn contains_go_struct_tag(masked: &str, spans: &[super::StringSpan], name: &str) -> bool {
    spans.iter().any(|span| {
        let lit = &masked[span.content_start..span.content_end];
        for tag in ["json:", "yaml:", "toml:"] {
            let mut search = 0;
            while let Some(rel) = lit[search..].find(tag) {
                let pos = search + rel + tag.len();
                search = pos;
                let rest = &lit[pos..];
                let Some(after_quote) = rest.strip_prefix('"') else {
                    continue;
                };
                let Some(end_quote) = after_quote.find('"') else {
                    continue;
                };
                let wire_name = after_quote[..end_quote].split(',').next().unwrap_or("");
                if wire_name == name {
                    return true;
                }
            }
        }
        false
    })
}

/// Match `field_name:` struct field declaration outside string literals (Rust, Blood, Go, TS).
fn contains_struct_field_decl(
    masked: &str,
    spans: &[super::StringSpan],
    field_name: &str,
    language: AnchorLanguage,
) -> bool {
    let mut search = 0;
    while let Some(rel) = masked[search..].find(field_name) {
        let pos = search + rel;
        let end = pos + field_name.len();
        search = super::next_char_boundary(masked, pos);
        if occurrence_in_string(spans, pos, end) {
            continue;
        }
        let left_ok = super::left_ident_boundary_in(masked, pos, language);
        let right_ok = super::right_ident_boundary_in(masked, end, language);
        if !left_ok || !right_ok {
            continue;
        }
        let after = masked[end..].trim_start_matches([' ', '\t']);
        // `field: Type` (Rust/Blood/TS) or `Field Type` on a struct line (Go).
        if after.starts_with(':') {
            return true;
        }
        let line_start = masked[..pos].rfind('\n').map_or(0, |idx| idx + 1);
        let line_prefix = masked[line_start..pos].trim();
        if (line_prefix.is_empty() || line_prefix == "pub" || line_prefix.starts_with("pub("))
            && !after.is_empty()
            && !after.starts_with('=')
            && !after.starts_with('(')
            && after
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '[' || c == '*')
        {
            return true;
        }
    }
    false
}

/// Match `WEBVTT` or `-->` strictly inside string literals (never comments or prose).
fn caption_marker_in_source(
    masked: &str,
    spans: &[super::StringSpan],
    format: FileFormatKind,
) -> bool {
    spans.iter().any(|span| {
        let content = &masked[span.content_start..span.content_end];
        match format {
            FileFormatKind::Vtt => content.contains("WEBVTT") || content.contains("-->"),
            FileFormatKind::Srt => content.contains("-->"),
            _ => false,
        }
    })
}

/// Match a golden fixture path / basename strictly inside a string literal
/// (never comments).
fn fixture_path_in_source(masked: &str, spans: &[super::StringSpan], path_pattern: &str) -> bool {
    let expected = path_pattern.replace('\\', "/");
    let basename = Path::new(&expected)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    spans.iter().any(|span| {
        let content = &masked[span.content_start..span.content_end];
        let norm = content.replace('\\', "/");
        (!expected.is_empty() && norm.contains(&expected))
            || (!basename.is_empty()
                && !basename.contains('*')
                && (norm == basename || norm.ends_with(&format!("/{basename}"))))
    })
}
