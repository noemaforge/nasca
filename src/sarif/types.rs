use super::log::{
    Configuration, Message, SarifResult, SarifRuleJson, artifact_location, physical_location,
};
use super::rules::rule_name;
use crate::core::fragment::Citation;
use crate::io::sha256::sha256_hex;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// SARIF format version emitted by this module.
pub const SARIF_VERSION: &str = "2.1.0";
/// Canonical SARIF 2.1.0 JSON Schema URL recorded in `$schema`.
pub const SARIF_SCHEMA_URL: &str = "https://json.schemastore.org/sarif-2.1.0.json";
/// Tool name reported in `runs[].tool.driver.name`.
pub const TOOL_NAME: &str = "nasca";
/// Tool information URI reported in `runs[].tool.driver.informationUri`.
pub const TOOL_INFORMATION_URI: &str = "https://vimanam.dev/nasca";
/// URI base id used for repo-relative artifact locations (GitHub's convention).
pub const SRCROOT: &str = "%SRCROOT%";
/// Key of the stable partial fingerprint carried by every result.
pub const FINGERPRINT_KEY: &str = "nascaFinding/v1";

pub(super) const HELP_CITATIONS: &str = "https://vimanam.dev/nasca/evidence-and-citations/";
pub(super) const HELP_TRUST_MODEL: &str = "https://vimanam.dev/nasca/trust-model/";
pub(super) const HELP_ADAPTERS: &str = "https://vimanam.dev/nasca/adapters/";
pub(super) const HELP_CLI: &str = "https://vimanam.dev/nasca/cli-and-mcp/";
pub(super) const HELP_PORTING: &str = "https://vimanam.dev/nasca/porting/";

/// SARIF result severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SarifLevel {
    /// Informational finding.
    Note,
    /// Finding worth review but not a failure.
    Warning,
    /// Finding that fails the citation gate, policy, or strict verification.
    Error,
}

impl SarifLevel {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// One SARIF rule: a stable finding kind with its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SarifRule {
    /// Stable rule id (`nasca/<family>/<kind>`).
    pub id: String,
    /// PascalCase rule name derived from the id.
    pub name: String,
    /// One-line description.
    pub short_description: String,
    /// Full explanation of what the rule reports.
    pub full_description: String,
    /// Default severity for results of this rule.
    pub default_level: SarifLevel,
    /// Documentation link.
    pub help_uri: String,
}

impl SarifRule {
    pub(super) fn new(
        id: impl Into<String>,
        short_description: impl Into<String>,
        full_description: impl Into<String>,
        default_level: SarifLevel,
        help_uri: &str,
    ) -> Self {
        let id = id.into();
        Self {
            name: rule_name(&id),
            id,
            short_description: short_description.into(),
            full_description: full_description.into(),
            default_level,
            help_uri: help_uri.to_owned(),
        }
    }

    pub(super) fn to_json(&self) -> SarifRuleJson {
        SarifRuleJson {
            id: self.id.clone(),
            name: self.name.clone(),
            short_description: Message {
                text: self.short_description.clone(),
            },
            full_description: Message {
                text: self.full_description.clone(),
            },
            default_configuration: Configuration {
                level: self.default_level,
            },
            help_uri: self.help_uri.clone(),
        }
    }
}

/// One finding ready to become a SARIF result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SarifFinding {
    /// Stable rule id (`nasca/<family>/<kind>`).
    pub rule_id: String,
    /// Result severity.
    pub level: SarifLevel,
    /// Human-readable message (always names the pointer or target when there
    /// is no citation to locate the finding).
    pub message: String,
    /// Real source citation, when the finding has one.
    pub citation: Option<Citation>,
    /// Artifact to locate instead of the citation. Port-gate findings use the
    /// newer spec here and retain the original source citation in the message.
    pub artifact: Option<String>,
    /// Canonical RFC 6901 pointer of the affected element, when known.
    pub pointer: Option<String>,
    /// Owning canonical task id (`schema:...`, `route:...`, `requeue:...`).
    pub task_id: Option<String>,
    /// Canonical target key (schema name or `METHOD /path`).
    pub target_key: Option<String>,
    /// Evidence grade or element kind, when known.
    pub evidence: Option<String>,
    /// Machine-readable verdict (drop reason, mismatch kind, confidence, ...).
    pub verdict: Option<String>,
    /// Extra stable discriminator folded into the fingerprint when a rule can
    /// report several distinct findings at the same pointer and location
    /// (for example the capability of a completeness row).
    pub identity: Option<String>,
    /// Extra SARIF `properties` entries.
    pub properties: BTreeMap<String, Value>,
}

impl SarifFinding {
    /// Construct a finding with no location or properties.
    #[must_use]
    pub fn new(rule_id: impl Into<String>, level: SarifLevel, message: impl Into<String>) -> Self {
        Self {
            rule_id: rule_id.into(),
            level,
            message: message.into(),
            citation: None,
            artifact: None,
            pointer: None,
            task_id: None,
            target_key: None,
            evidence: None,
            verdict: None,
            identity: None,
            properties: BTreeMap::new(),
        }
    }

    /// Attach a source citation.
    #[must_use]
    pub fn with_citation(mut self, citation: Option<&Citation>) -> Self {
        self.citation = citation.cloned();
        self
    }

    /// Locate the finding in an artifact rather than at its source citation.
    /// The path must be repo-relative; absolute paths outside the current
    /// working directory are left out of `locations` and named in the message.
    #[must_use]
    pub fn with_artifact(mut self, artifact: impl Into<String>) -> Self {
        self.artifact = Some(artifact.into());
        self
    }

    /// Attach the owning task id and target key.
    #[must_use]
    pub fn with_task(mut self, task_id: impl Into<String>, target_key: impl Into<String>) -> Self {
        self.task_id = Some(task_id.into());
        self.target_key = Some(target_key.into());
        self
    }

    /// Attach the canonical pointer.
    #[must_use]
    pub fn with_pointer(mut self, pointer: impl Into<String>) -> Self {
        self.pointer = Some(pointer.into());
        self
    }

    /// Record one extra property.
    #[must_use]
    pub fn with_property(mut self, key: impl Into<String>, value: Value) -> Self {
        self.properties.insert(key.into(), value);
        self
    }

    /// Stable partial fingerprint: SHA-256 of the canonical finding identity
    /// `ruleId|taskId|targetKey|pointer|file|startLine|endLine|identity`.
    ///
    /// Fields the finding does not carry are empty, so the same finding always
    /// hashes to the same value across runs and platforms, and findings that
    /// differ in rule, task, target, pointer, cited span, or discriminator
    /// never collide.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let citation = self.citation.as_ref();
        let key = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            self.rule_id,
            self.task_id.as_deref().unwrap_or(""),
            self.target_key.as_deref().unwrap_or(""),
            self.pointer.as_deref().unwrap_or(""),
            citation.map_or("", |citation| citation.file.as_str()),
            citation.map_or(0, |citation| citation.start_line),
            citation.map_or(0, |citation| citation.end_line),
            self.identity.as_deref().unwrap_or(""),
        );
        sha256_hex(key.as_bytes())
    }

    pub(super) fn sort_key(&self) -> (&str, &str, u32, &str, &str, &str) {
        (
            self.rule_id.as_str(),
            self.citation
                .as_ref()
                .map_or("", |citation| citation.file.as_str()),
            self.citation
                .as_ref()
                .map_or(0, |citation| citation.start_line),
            self.pointer.as_deref().unwrap_or(""),
            self.task_id.as_deref().unwrap_or(""),
            self.message.as_str(),
        )
    }

    pub(super) fn to_result(&self, rule_index: usize, fingerprint: String) -> SarifResult {
        SarifResult {
            rule_id: self.rule_id.clone(),
            rule_index,
            level: self.level,
            message: Message {
                text: self.message.clone(),
            },
            locations: self
                .artifact
                .as_deref()
                .and_then(artifact_location)
                .or_else(|| self.citation.as_ref().and_then(physical_location))
                .into_iter()
                .collect(),
            partial_fingerprints: BTreeMap::from([(FINGERPRINT_KEY.to_owned(), fingerprint)]),
            properties: self.properties_json(),
        }
    }

    fn properties_json(&self) -> BTreeMap<String, Value> {
        let mut properties = BTreeMap::new();
        if let Some(task_id) = &self.task_id {
            properties.insert("taskId".to_owned(), json!(task_id));
        }
        if let Some(target_key) = &self.target_key {
            properties.insert("targetKey".to_owned(), json!(target_key));
        }
        if let Some(pointer) = &self.pointer {
            properties.insert("pointer".to_owned(), json!(pointer));
        }
        if let Some(evidence) = &self.evidence {
            properties.insert("evidence".to_owned(), json!(evidence));
        }
        if let Some(verdict) = &self.verdict {
            properties.insert("verdict".to_owned(), json!(verdict));
        }
        properties.extend(self.properties.clone());
        properties
    }
}
