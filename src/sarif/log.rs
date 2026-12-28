use super::rules::rule_for;
use super::types::{
    SARIF_SCHEMA_URL, SARIF_VERSION, SRCROOT, SarifFinding, SarifLevel, SarifRule,
    TOOL_INFORMATION_URI, TOOL_NAME,
};
use crate::core::fragment::Citation;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The SARIF log document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SarifLog {
    /// SARIF schema URL.
    #[serde(rename = "$schema")]
    pub schema: &'static str,
    /// SARIF format version (`2.1.0`).
    pub version: &'static str,
    /// One run for the Nasca invocation.
    pub runs: Vec<SarifRun>,
}

impl SarifLog {
    /// Build a deterministic SARIF document from findings.
    ///
    /// Rules are collected from the findings and sorted by id; results are
    /// sorted by `(ruleId, file, startLine, pointer, taskId, message)` and
    /// deduplicated by [`SarifFinding::fingerprint`].
    #[must_use]
    pub fn from_findings(findings: &[SarifFinding], tool_version: &str) -> Self {
        let mut rules: BTreeMap<String, SarifRule> = BTreeMap::new();
        for finding in findings {
            rules
                .entry(finding.rule_id.clone())
                .or_insert_with(|| rule_for(&finding.rule_id));
        }
        let rule_indices: BTreeMap<&str, usize> = rules
            .keys()
            .enumerate()
            .map(|(index, id)| (id.as_str(), index))
            .collect();

        let mut ordered: Vec<&SarifFinding> = findings.iter().collect();
        ordered.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
        let mut seen = BTreeSet::new();
        let mut results = Vec::new();
        for finding in ordered {
            let fingerprint = finding.fingerprint();
            if !seen.insert(fingerprint.clone()) {
                continue;
            }
            let rule_index = rule_indices
                .get(finding.rule_id.as_str())
                .copied()
                .unwrap_or(0);
            results.push(finding.to_result(rule_index, fingerprint));
        }

        Self {
            schema: SARIF_SCHEMA_URL,
            version: SARIF_VERSION,
            runs: vec![SarifRun {
                tool: SarifTool {
                    driver: SarifDriver {
                        name: TOOL_NAME,
                        information_uri: TOOL_INFORMATION_URI,
                        version: tool_version.to_owned(),
                        rules: rules.values().map(SarifRule::to_json).collect(),
                    },
                },
                results,
            }],
        }
    }

    /// Serialize the document as pretty JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        Ok(format!("{}\n", serde_json::to_string_pretty(self)?))
    }
}

/// One SARIF run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SarifRun {
    /// Tool metadata and rule catalogue.
    pub tool: SarifTool,
    /// Findings in deterministic order.
    pub results: Vec<SarifResult>,
}

/// SARIF tool metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SarifTool {
    /// The one driver Nasca reports through.
    pub driver: SarifDriver,
}

/// SARIF tool driver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SarifDriver {
    /// Tool name (`nasca`).
    pub name: &'static str,
    /// Tool homepage.
    #[serde(rename = "informationUri")]
    pub information_uri: &'static str,
    /// Nasca version that produced the document.
    pub version: String,
    /// Rules referenced by the results, sorted by id.
    pub rules: Vec<SarifRuleJson>,
}

/// One serialized SARIF rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SarifRuleJson {
    /// Stable rule id.
    pub id: String,
    /// PascalCase rule name.
    pub name: String,
    /// One-line description.
    #[serde(rename = "shortDescription")]
    pub short_description: Message,
    /// Full description.
    #[serde(rename = "fullDescription")]
    pub full_description: Message,
    /// Default severity configuration.
    #[serde(rename = "defaultConfiguration")]
    pub default_configuration: Configuration,
    /// Documentation link.
    #[serde(rename = "helpUri")]
    pub help_uri: String,
}

/// A SARIF message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    /// Message text.
    pub text: String,
}

/// A rule's default configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Configuration {
    /// Default result level.
    pub level: SarifLevel,
}

/// One SARIF result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SarifResult {
    /// Rule id this result belongs to.
    #[serde(rename = "ruleId")]
    pub rule_id: String,
    /// Index of the rule in `tool.driver.rules`.
    #[serde(rename = "ruleIndex")]
    pub rule_index: usize,
    /// Result severity.
    pub level: SarifLevel,
    /// Finding message.
    pub message: Message,
    /// Source locations (empty when the finding has no real citation).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<SarifLocation>,
    /// Stable identity fingerprints.
    #[serde(rename = "partialFingerprints")]
    pub partial_fingerprints: BTreeMap<String, String>,
    /// Structured finding metadata.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, Value>,
}

/// One SARIF location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SarifLocation {
    /// Physical source location.
    #[serde(rename = "physicalLocation")]
    pub physical_location: PhysicalLocation,
}

/// A physical source location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PhysicalLocation {
    /// Repo-relative artifact.
    #[serde(rename = "artifactLocation")]
    pub artifact_location: ArtifactLocation,
    /// Cited line range. Port-spec artifact locations omit it because a
    /// structural pointer does not prove a YAML/JSON line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<Region>,
}

/// A SARIF artifact location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtifactLocation {
    /// Repo-relative URI path.
    pub uri: String,
    /// Base id (`%SRCROOT%`).
    #[serde(rename = "uriBaseId")]
    pub uri_base_id: &'static str,
}

/// A SARIF line region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Region {
    /// First line (1-based).
    #[serde(rename = "startLine")]
    pub start_line: u32,
    /// Last line (1-based, inclusive, `>= startLine`).
    #[serde(rename = "endLine")]
    pub end_line: u32,
}

pub(super) fn port_artifact_path(path: &str, artifact_root: &Path) -> String {
    let cwd = std::env::current_dir().ok();
    let resolve = |candidate: &Path| -> PathBuf {
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else if let Some(cwd) = &cwd {
            cwd.join(candidate)
        } else {
            candidate.to_path_buf()
        }
    };
    let root = resolve(artifact_root);
    let resolved = resolve(Path::new(path));
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let resolved = std::fs::canonicalize(&resolved).unwrap_or(resolved);
    resolved
        .strip_prefix(&root)
        .map(|relative| relative.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_owned())
}

pub(super) fn artifact_location(path: &str) -> Option<SarifLocation> {
    let normalized = path.replace('\\', "/");
    let relative = if Path::new(&normalized).is_absolute() {
        let cwd = std::env::current_dir().ok()?;
        Path::new(&normalized)
            .strip_prefix(cwd)
            .ok()?
            .to_string_lossy()
            .into_owned()
    } else {
        normalized.trim_start_matches("./").to_owned()
    };
    if !is_relative_citation_path(&relative) {
        return None;
    }
    let uri = encode_uri_path(&relative);
    if uri.is_empty() {
        return None;
    }
    Some(SarifLocation {
        physical_location: PhysicalLocation {
            artifact_location: ArtifactLocation {
                uri,
                uri_base_id: SRCROOT,
            },
            region: None,
        },
    })
}

pub(super) fn physical_location(citation: &Citation) -> Option<SarifLocation> {
    if !is_relative_citation_path(&citation.file) {
        return None;
    }
    let uri = encode_uri_path(&citation.file);
    if uri.is_empty() {
        return None;
    }
    let start_line = citation.start_line.max(1);
    let end_line = citation.end_line.max(start_line);
    Some(SarifLocation {
        physical_location: PhysicalLocation {
            artifact_location: ArtifactLocation {
                uri,
                uri_base_id: SRCROOT,
            },
            region: Some(Region {
                start_line,
                end_line,
            }),
        },
    })
}

/// Whether a citation file can be emitted as a `%SRCROOT%`-relative URI:
/// non-empty, not absolute, and free of `.`/`..`/root components.
///
/// Workspace citations already pass the citation reader's repo-confinement
/// rules; this is defense in depth for stored or sidecar paths, mirroring the
/// dependency-path check in [`crate::standalone`].
#[must_use]
pub fn is_relative_citation_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let candidate = std::path::Path::new(&normalized);
    !candidate.as_os_str().is_empty()
        && !candidate.is_absolute()
        && candidate
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

/// Percent-encode a repo-relative path as a URI path reference.
///
/// Keeps unreserved characters and `/`; encodes spaces, `%`, and non-ASCII
/// bytes. Backslashes are normalized to `/`.
#[must_use]
pub fn encode_uri_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    let mut out = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Split a camelCase/snake_case/kebab-case spelling into kebab-case.
#[must_use]
pub fn kebab(value: &str) -> String {
    let mut out = String::new();
    let mut previous: Option<char> = None;
    let mut pending_dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            let boundary = ch.is_ascii_uppercase()
                && previous.is_some_and(|prev| prev.is_ascii_lowercase() || prev.is_ascii_digit());
            if (pending_dash || boundary) && !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            previous = Some(ch);
            pending_dash = false;
        } else {
            pending_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "other".to_owned()
    } else {
        out
    }
}
