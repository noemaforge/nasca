//! Pure canonicalizers and structural/line/byte diff engines for file
//! artifacts (issue #223).

use std::collections::BTreeMap;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use super::captions::{
    CaptionDiffKind, SubtitleCue, diff_captions, normalize_newlines, parse_captions,
};
use super::model::ModelFileViolationKind;
use super::schema::{FileFormatKind, NormalizePolicy};
use crate::io::pointer::{append_token, unescape_token};
use crate::io::sha256::sha256_hex;

/// Canonical normalized representation of a single file artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalizedArtifact {
    /// Canonical JSON value (used for JSON, YAML, and TOML).
    Structured {
        value: Value,
        canonical_json: String,
        sha256: String,
    },
    /// Parsed normalized subtitle cues (`.srt` / `.vtt`).
    Captions {
        cues: Vec<SubtitleCue>,
        sha256: String,
    },
    /// Normalized, redacted line-oriented text (`WireText`).
    WireText { lines: Vec<String>, sha256: String },
    /// Exact raw byte payload (`RawBytes`).
    RawBytes { bytes: Vec<u8>, sha256: String },
}

impl NormalizedArtifact {
    /// Lowercase hex SHA-256 digest of the canonicalized form.
    #[must_use]
    pub fn sha256(&self) -> &str {
        match self {
            Self::Structured { sha256, .. }
            | Self::Captions { sha256, .. }
            | Self::WireText { sha256, .. }
            | Self::RawBytes { sha256, .. } => sha256,
        }
    }

    /// Borrow the structured JSON value if this artifact is JSON/YAML/TOML.
    #[must_use]
    pub fn as_json(&self) -> Option<&Value> {
        match self {
            Self::Structured { value, .. } => Some(value),
            _ => None,
        }
    }

    /// Render a compact canonical preview string for briefs/reports.
    #[must_use]
    pub fn preview(&self, max_chars: usize) -> String {
        let full = match self {
            Self::Structured { canonical_json, .. } => canonical_json.clone(),
            Self::Captions { cues, .. } => serde_json::to_string_pretty(cues).unwrap_or_default(),
            Self::WireText { lines, .. } => lines.join("\n"),
            Self::RawBytes { sha256, bytes } => {
                format!("<raw bytes: {} bytes, sha256:{sha256}>", bytes.len())
            }
        };
        if full.chars().count() <= max_chars {
            full
        } else {
            let mut truncated: String = full.chars().take(max_chars).collect();
            truncated.push_str("...");
            truncated
        }
    }
}

/// Error returned when normalizing/parsing an artifact fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizeError {
    /// Human-readable reason.
    pub message: String,
}

impl NormalizeError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for NormalizeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NormalizeError {}

/// A single difference found between two normalized artifacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentDiff {
    /// Violation kind mirroring [`ModelFileViolationKind`].
    pub kind: FileViolationKind,
    /// Location (RFC 6901 JSON Pointer, `line:N`, `cue:N`, or `bytes`).
    pub location: String,
    /// Human-readable explanation.
    pub detail: String,
}

/// Concrete serde-serializable violation kind mirroring [`ModelFileViolationKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileViolationKind {
    MissingFile,
    ExtraFile,
    ParseError,
    SchemaViolation,
    ContentDrift,
    CueCountMismatch,
    CueTimestampDrift,
    CueTextDrift,
}

impl FileViolationKind {
    /// Map to the abstract Lean-mirrored enum.
    #[must_use]
    pub const fn to_model(self) -> ModelFileViolationKind {
        match self {
            Self::MissingFile => ModelFileViolationKind::MissingFile,
            Self::ExtraFile => ModelFileViolationKind::ExtraFile,
            Self::ParseError => ModelFileViolationKind::ParseError,
            Self::SchemaViolation => ModelFileViolationKind::SchemaViolation,
            Self::ContentDrift => ModelFileViolationKind::ContentDrift,
            Self::CueCountMismatch => ModelFileViolationKind::CueCountMismatch,
            Self::CueTimestampDrift => ModelFileViolationKind::CueTimestampDrift,
            Self::CueTextDrift => ModelFileViolationKind::CueTextDrift,
        }
    }
}

/// Parse and canonicalize raw file bytes according to `format` and `policy`.
pub fn normalize_artifact(
    format: FileFormatKind,
    raw: &[u8],
    policy: &NormalizePolicy,
) -> Result<NormalizedArtifact, NormalizeError> {
    match format {
        FileFormatKind::Json => {
            let text = utf8_text(raw, policy.strip_bom)?;
            let value: Value = serde_json::from_str(text)
                .map_err(|err| NormalizeError::new(format!("invalid JSON: {err}")))?;
            canonicalize_structured(value, policy)
        }
        FileFormatKind::Yaml => {
            let text = utf8_text(raw, policy.strip_bom)?;
            let yaml_val: serde_yaml_ng::Value = serde_yaml_ng::from_str(text)
                .map_err(|err| NormalizeError::new(format!("invalid YAML: {err}")))?;
            let value = yaml_to_json(yaml_val)?;
            canonicalize_structured(value, policy)
        }
        FileFormatKind::Toml => {
            let text = utf8_text(raw, policy.strip_bom)?;
            let toml_val: toml::Value = toml::from_str(text)
                .map_err(|err| NormalizeError::new(format!("invalid TOML: {err}")))?;
            let value = toml_to_json(toml_val)?;
            canonicalize_structured(value, policy)
        }
        FileFormatKind::Srt | FileFormatKind::Vtt => {
            let cues = parse_captions(format, raw, policy)
                .map_err(|err| NormalizeError::new(err.to_string()))?;
            let serialized = serde_json::to_string(&cues)
                .map_err(|err| NormalizeError::new(format!("failed to serialize cues: {err}")))?;
            let sha256 = sha256_hex(serialized.as_bytes());
            Ok(NormalizedArtifact::Captions { cues, sha256 })
        }
        FileFormatKind::WireText => {
            let text = utf8_text(raw, policy.strip_bom)?;
            let normalized = if policy.normalize_newlines {
                normalize_newlines(text)
            } else {
                text.to_owned()
            };
            let regexes = compile_redactions(&policy.redact_patterns)?;
            let mut lines: Vec<String> = normalized
                .split('\n')
                .map(|line| {
                    let trimmed = if policy.trim_trailing_whitespace {
                        line.trim_end_matches([' ', '\t'])
                    } else {
                        line
                    };
                    apply_redactions(trimmed, &regexes)
                })
                .collect();
            // Avoid treating a single trailing newline as an extra empty line mismatch only if
            // both sides normalize identically; keep exact line slice otherwise.
            if normalized.ends_with('\n') && lines.last().is_some_and(String::is_empty) {
                lines.pop();
            }
            let joined = lines.join("\n");
            let sha256 = sha256_hex(joined.as_bytes());
            Ok(NormalizedArtifact::WireText { lines, sha256 })
        }
        FileFormatKind::RawBytes => {
            let sha256 = sha256_hex(raw);
            Ok(NormalizedArtifact::RawBytes {
                bytes: raw.to_vec(),
                sha256,
            })
        }
    }
}

fn utf8_text(raw: &[u8], strip_bom: bool) -> Result<&str, NormalizeError> {
    let bytes = if strip_bom && raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &raw[3..]
    } else {
        raw
    };
    std::str::from_utf8(bytes).map_err(|err| {
        NormalizeError::new(format!(
            "invalid UTF-8 at byte {}: {err}",
            err.valid_up_to()
        ))
    })
}

fn canonicalize_structured(
    mut value: Value,
    policy: &NormalizePolicy,
) -> Result<NormalizedArtifact, NormalizeError> {
    // Parse and validate every ignore pointer first, then sort removals so
    // array element deletions under the same parent execute in descending index
    // order (preventing earlier removals from shifting later indices).
    let mut parsed_pointers: Vec<(Vec<String>, &str)> =
        Vec::with_capacity(policy.ignore_pointers.len());
    for ptr in &policy.ignore_pointers {
        if ptr.is_empty() {
            value = Value::Null;
            continue;
        }
        let Some(rest) = ptr.strip_prefix('/') else {
            return Err(NormalizeError::new(format!(
                "invalid JSON Pointer {ptr:?}: must start with '/'"
            )));
        };
        let tokens: Vec<String> = rest
            .split('/')
            .map(|tok| {
                unescape_token(tok).map_err(|err| {
                    NormalizeError::new(format!("invalid JSON Pointer {ptr:?}: {err}"))
                })
            })
            .collect::<Result<_, _>>()?;
        parsed_pointers.push((tokens, ptr.as_str()));
    }
    parsed_pointers.sort_by(|(a, _), (b, _)| {
        let len_cmp = b.len().cmp(&a.len());
        if len_cmp != std::cmp::Ordering::Equal {
            return len_cmp;
        }
        let parent_cmp = a[..a.len() - 1].cmp(&b[..b.len() - 1]);
        if parent_cmp != std::cmp::Ordering::Equal {
            return parent_cmp;
        }
        match (
            a[a.len() - 1].parse::<usize>(),
            b[b.len() - 1].parse::<usize>(),
        ) {
            (Ok(ia), Ok(ib)) => ib.cmp(&ia),
            _ => b[b.len() - 1].cmp(&a[a.len() - 1]),
        }
    });
    parsed_pointers.dedup_by(|(a, _), (b, _)| a == b);
    for (_, ptr) in parsed_pointers {
        remove_json_pointer(&mut value, ptr)?;
    }
    if policy.sort_keys {
        value = sort_json_keys(value);
    }
    let canonical_json = serde_json::to_string(&value)
        .map_err(|err| NormalizeError::new(format!("failed to serialize canonical JSON: {err}")))?;
    let sha256 = sha256_hex(canonical_json.as_bytes());
    Ok(NormalizedArtifact::Structured {
        value,
        canonical_json,
        sha256,
    })
}

/// Remove the target of an RFC 6901 JSON Pointer from `root` (if present).
///
/// Properly unescapes `~1` → `/` and `~0` → `~` in a single pass via
/// [`crate::io::pointer::unescape_token`].
pub fn remove_json_pointer(root: &mut Value, pointer: &str) -> Result<(), NormalizeError> {
    if pointer.is_empty() {
        *root = Value::Null;
        return Ok(());
    }
    let Some(rest) = pointer.strip_prefix('/') else {
        return Err(NormalizeError::new(format!(
            "invalid JSON Pointer {pointer:?}: must start with '/'"
        )));
    };
    let tokens: Vec<String> = rest
        .split('/')
        .map(|tok| {
            unescape_token(tok).map_err(|err| {
                NormalizeError::new(format!("invalid JSON Pointer {pointer:?}: {err}"))
            })
        })
        .collect::<Result<_, _>>()?;
    if tokens.is_empty() {
        return Ok(());
    }
    let mut current = root;
    for token in &tokens[..tokens.len() - 1] {
        current = match current {
            Value::Object(map) => match map.get_mut(token) {
                Some(next) => next,
                None => return Ok(()),
            },
            Value::Array(arr) => {
                let Ok(idx) = token.parse::<usize>() else {
                    return Ok(());
                };
                match arr.get_mut(idx) {
                    Some(next) => next,
                    None => return Ok(()),
                }
            }
            _ => return Ok(()),
        };
    }
    let leaf = &tokens[tokens.len() - 1];
    match current {
        Value::Object(map) => {
            map.remove(leaf);
        }
        Value::Array(arr) => {
            if let Ok(idx) = leaf.parse::<usize>()
                && idx < arr.len()
            {
                arr.remove(idx);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Recursively sort all object keys lexicographically.
#[must_use]
pub fn sort_json_keys(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k, sort_json_keys(v));
            }
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(sort_json_keys).collect()),
        other => other,
    }
}

fn compile_redactions(patterns: &[String]) -> Result<Vec<Regex>, NormalizeError> {
    patterns
        .iter()
        .map(|pat| {
            Regex::new(pat)
                .map_err(|err| NormalizeError::new(format!("invalid redact regex {pat:?}: {err}")))
        })
        .collect()
}

fn apply_redactions(line: &str, regexes: &[Regex]) -> String {
    let mut current = line.to_owned();
    for re in regexes {
        current = re.replace_all(&current, "<REDACTED>").into_owned();
    }
    current
}

fn yaml_to_json(value: serde_yaml_ng::Value) -> Result<Value, NormalizeError> {
    match value {
        serde_yaml_ng::Value::Null => Ok(Value::Null),
        serde_yaml_ng::Value::Bool(b) => Ok(Value::Bool(b)),
        serde_yaml_ng::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::Number(Number::from(i)))
            } else if let Some(u) = n.as_u64() {
                Ok(Value::Number(Number::from(u)))
            } else if let Some(f) = n.as_f64() {
                Number::from_f64(f)
                    .map(Value::Number)
                    .ok_or_else(|| NormalizeError::new(format!("non-finite YAML float {f}")))
            } else {
                Err(NormalizeError::new("unsupported YAML number"))
            }
        }
        serde_yaml_ng::Value::String(s) => Ok(Value::String(s)),
        serde_yaml_ng::Value::Sequence(seq) => {
            let mut out = Vec::with_capacity(seq.len());
            for item in seq {
                out.push(yaml_to_json(item)?);
            }
            Ok(Value::Array(out))
        }
        serde_yaml_ng::Value::Mapping(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                let key = yaml_key_to_string(k)?;
                out.insert(key, yaml_to_json(v)?);
            }
            Ok(Value::Object(out))
        }
        serde_yaml_ng::Value::Tagged(tagged) => yaml_to_json(tagged.value),
    }
}

fn yaml_key_to_string(key: serde_yaml_ng::Value) -> Result<String, NormalizeError> {
    match key {
        serde_yaml_ng::Value::String(s) => Ok(s),
        serde_yaml_ng::Value::Bool(b) => Ok(b.to_string()),
        serde_yaml_ng::Value::Number(n) => Ok(n.to_string()),
        serde_yaml_ng::Value::Null => Ok("null".to_owned()),
        other => Err(NormalizeError::new(format!(
            "unsupported non-scalar YAML mapping key: {other:?}"
        ))),
    }
}

fn toml_to_json(value: toml::Value) -> Result<Value, NormalizeError> {
    match value {
        toml::Value::String(s) => Ok(Value::String(s)),
        toml::Value::Integer(i) => Ok(Value::Number(Number::from(i))),
        toml::Value::Float(f) => Number::from_f64(f)
            .map(Value::Number)
            .ok_or_else(|| NormalizeError::new(format!("non-finite TOML float {f}"))),
        toml::Value::Boolean(b) => Ok(Value::Bool(b)),
        toml::Value::Datetime(dt) => Ok(Value::String(dt.to_string())),
        toml::Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(toml_to_json(item)?);
            }
            Ok(Value::Array(out))
        }
        toml::Value::Table(tbl) => {
            let mut out = Map::with_capacity(tbl.len());
            for (k, v) in tbl {
                out.insert(k, toml_to_json(v)?);
            }
            Ok(Value::Object(out))
        }
    }
}

/// Diff two normalized artifacts under `policy`.
#[must_use]
pub fn diff_normalized_artifacts(
    orig: &NormalizedArtifact,
    port: &NormalizedArtifact,
    policy: &NormalizePolicy,
) -> Vec<ContentDiff> {
    match (orig, port) {
        (
            NormalizedArtifact::Structured { value: ov, .. },
            NormalizedArtifact::Structured { value: pv, .. },
        ) => {
            let mut diffs = Vec::new();
            diff_json_values(ov, pv, "", &mut diffs);
            diffs
        }
        (
            NormalizedArtifact::Captions { cues: oc, .. },
            NormalizedArtifact::Captions { cues: pc, .. },
        ) => diff_captions(oc, pc, policy.timestamp_tolerance_ms)
            .into_iter()
            .map(|d| ContentDiff {
                kind: match d.kind {
                    CaptionDiffKind::CueCountMismatch => FileViolationKind::CueCountMismatch,
                    CaptionDiffKind::CueTimestampDrift => FileViolationKind::CueTimestampDrift,
                    CaptionDiffKind::CueTextDrift => FileViolationKind::CueTextDrift,
                },
                location: format!("cue:{}", d.cue_index),
                detail: d.detail,
            })
            .collect(),
        (
            NormalizedArtifact::WireText { lines: ol, .. },
            NormalizedArtifact::WireText { lines: pl, .. },
        ) => diff_lines(ol, pl),
        (
            NormalizedArtifact::RawBytes {
                bytes: ob,
                sha256: oh,
            },
            NormalizedArtifact::RawBytes {
                bytes: pb,
                sha256: ph,
            },
        ) => {
            if ob == pb {
                Vec::new()
            } else {
                vec![ContentDiff {
                    kind: FileViolationKind::ContentDrift,
                    location: "bytes".to_owned(),
                    detail: format!(
                        "raw bytes differ: expected {} bytes (sha256:{oh}), got {} bytes (sha256:{ph})",
                        ob.len(),
                        pb.len()
                    ),
                }]
            }
        }
        _ => vec![ContentDiff {
            kind: FileViolationKind::ContentDrift,
            location: "".to_owned(),
            detail: "artifact format mismatch between expected and actual".to_owned(),
        }],
    }
}

fn diff_json_values(orig: &Value, port: &Value, pointer: &str, out: &mut Vec<ContentDiff>) {
    if orig == port {
        return;
    }
    match (orig, port) {
        (Value::Object(om), Value::Object(pm)) => {
            for (k, ov) in om {
                let child_ptr = append_token(pointer, k);
                match pm.get(k) {
                    Some(pv) => diff_json_values(ov, pv, &child_ptr, out),
                    None => out.push(ContentDiff {
                        kind: FileViolationKind::ContentDrift,
                        location: child_ptr,
                        detail: format!("missing key {k:?} (expected {ov})"),
                    }),
                }
            }
            for (k, pv) in pm {
                if !om.contains_key(k) {
                    out.push(ContentDiff {
                        kind: FileViolationKind::ContentDrift,
                        location: append_token(pointer, k),
                        detail: format!("unexpected key {k:?} (got {pv})"),
                    });
                }
            }
        }
        (Value::Array(oa), Value::Array(pa)) => {
            let shared = oa.len().min(pa.len());
            for i in 0..shared {
                let child_ptr = append_token(pointer, &i.to_string());
                diff_json_values(&oa[i], &pa[i], &child_ptr, out);
            }
            if oa.len() != pa.len() {
                out.push(ContentDiff {
                    kind: FileViolationKind::ContentDrift,
                    location: pointer.to_owned(),
                    detail: format!(
                        "array length mismatch: expected {}, got {}",
                        oa.len(),
                        pa.len()
                    ),
                });
            }
        }
        _ => {
            out.push(ContentDiff {
                kind: FileViolationKind::ContentDrift,
                location: pointer.to_owned(),
                detail: format!("value mismatch: expected {orig}, got {port}"),
            });
        }
    }
}

fn diff_lines(orig: &[String], port: &[String]) -> Vec<ContentDiff> {
    let mut diffs = Vec::new();
    let max_len = orig.len().max(port.len());
    for i in 0..max_len {
        let line_no = i + 1;
        match (orig.get(i), port.get(i)) {
            (Some(o), Some(p)) if o == p => {}
            (Some(o), Some(p)) => diffs.push(ContentDiff {
                kind: FileViolationKind::ContentDrift,
                location: format!("line:{line_no}"),
                detail: format!("line {line_no} mismatch: expected {o:?}, got {p:?}"),
            }),
            (Some(o), None) => diffs.push(ContentDiff {
                kind: FileViolationKind::ContentDrift,
                location: format!("line:{line_no}"),
                detail: format!("missing line {line_no}: expected {o:?}"),
            }),
            (None, Some(p)) => diffs.push(ContentDiff {
                kind: FileViolationKind::ContentDrift,
                location: format!("line:{line_no}"),
                detail: format!("unexpected line {line_no}: got {p:?}"),
            }),
            (None, None) => {}
        }
    }
    diffs
}
