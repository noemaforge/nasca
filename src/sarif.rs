//! SARIF 2.1.0 export of Nasca findings (issue #111).
//!
//! GitHub code scanning and SARIF-aware editors consume SARIF 2.1.0, so this
//! module owns the document shape, the stable rule catalogue (one rule per
//! finding kind), deterministic ordering, and stable partial fingerprints.
//! [`crate::app::App::sarif_findings`] gathers the report-level findings from
//! stored state; the CLI adds verification and policy findings and writes the
//! document (`nasca report|verify|check|policy check --sarif PATH`).
//!
//! # Mapping
//!
//! | Finding | `ruleId` | Default level |
//! | --- | --- | --- |
//! | Citation-gate drop | `nasca/drop/<reason>` | error |
//! | Stale citation (`verify`) | `nasca/stale/<reason>` | warning (error with `--strict`) |
//! | Observed reset | `nasca/stale/observed-reset` | note |
//! | Type mismatch | `nasca/type-mismatch` | warning |
//! | Semantic finding | `nasca/semantic/<kind>` | warning |
//! | Path-template finding | `nasca/path/<kind>` | error |
//! | Policy violation | `nasca/policy/<rule>` | error |
//! | Hygiene finding | `nasca/hygiene/<kind>` | warning |
//! | Route exclusion / unresolved mount | `nasca/exclusion/<reason>` | warning |
//! | Completeness `unknown`/`absent` | `nasca/completeness/<status>` | warning / note |
//! | Port-gate record | `nasca/port/<grade>` | error, warning when relaxed, or note for out-of-scope |
//!
//! Results carry `partialFingerprints.nascaFinding/v1`, a SHA-256 over the
//! canonical identity `ruleId|taskId|targetKey|pointer|file|startLine|endLine|identity`
//! (see [`SarifFinding::fingerprint`]), so a finding keeps its identity across
//! runs while distinct findings never share one. Locations normally come from
//! real citations, with repo-relative URIs under `%SRCROOT%`; port-gate results
//! instead locate the port spec without a line region and retain the original
//! citation in their message. Findings without a usable location name their
//! pointer or target in the message instead.
//!
//! # Dependency choice
//!
//! crates.io offers `serde-sarif` and `sarif_rust`, but Nasca emits a small,
//! fixed subset of SARIF. Hand-rolling it over the existing `serde_json`
//! dependency keeps the runtime dependency set unchanged, and the official
//! SARIF 2.1.0 schema is enforced by the test suite (`jsonschema`
//! dev-dependency) instead of trusted from a crate.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

use crate::app::{ObservedReset, StaleCitation};
use crate::changes::{Change, ChangeReport, PortGrade};
use crate::completeness::CompletenessRow;
use crate::core::fragment::Citation;
use crate::io::sha256::sha256_hex;
use crate::io::vimanam::HygieneFinding;
use crate::policy::PolicyViolation;
use crate::semantic_checks::SemanticFinding;
use crate::standalone::{StandaloneObservedReset, StandaloneReport, StandaloneStale};
use crate::type_mismatch::TypeMismatch;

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

const HELP_CITATIONS: &str = "https://vimanam.dev/nasca/evidence-and-citations/";
const HELP_TRUST_MODEL: &str = "https://vimanam.dev/nasca/trust-model/";
const HELP_ADAPTERS: &str = "https://vimanam.dev/nasca/adapters/";
const HELP_CLI: &str = "https://vimanam.dev/nasca/cli-and-mcp/";
const HELP_PORTING: &str = "https://vimanam.dev/nasca/porting/";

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
    fn new(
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

    fn to_json(&self) -> SarifRuleJson {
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

    fn sort_key(&self) -> (&str, &str, u32, &str, &str, &str) {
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

    fn to_result(&self, rule_index: usize, fingerprint: String) -> SarifResult {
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

    // -- Finding-source constructors -------------------------------------

    /// A citation-gate drop stored in the `drops` table.
    #[must_use]
    pub fn from_drop(
        task_id: &str,
        element_kind: &str,
        pointer: &str,
        reason: &str,
        citation: Option<&Citation>,
    ) -> Self {
        let message = if citation.is_some() {
            format!("citation gate dropped {element_kind} {pointer} ({reason})")
        } else {
            format!(
                "citation gate dropped {element_kind} {pointer} ({reason}); no citation recorded"
            )
        };
        let mut finding = Self::new(drop_rule_id(reason), SarifLevel::Error, message)
            .with_task(task_id, task_id)
            .with_pointer(pointer)
            .with_citation(citation);
        finding.evidence = Some(element_kind.to_owned());
        finding.verdict = Some(reason.to_owned());
        finding
    }

    /// A stored schema type/requiredness mismatch (issue #89).
    #[must_use]
    pub fn from_type_mismatch(mismatch: &TypeMismatch, citation: Option<&Citation>) -> Self {
        let kind = mismatch.kind();
        let mut finding = Self::new(
            "nasca/type-mismatch",
            SarifLevel::Warning,
            format!("{} at {}", mismatch.detail(), mismatch.pointer),
        )
        .with_task(
            format!("schema:{}", mismatch.schema),
            mismatch.schema.clone(),
        )
        .with_pointer(mismatch.pointer.clone())
        .with_citation(citation)
        .with_property("mismatchKind", json!(kind))
        .with_property("expected", json!(mismatch.expected()))
        .with_property("observed", json!(mismatch.observed()));
        finding.verdict = Some(kind.to_owned());
        finding
    }

    /// A stored semantic-consistency finding (issue #101).
    #[must_use]
    pub fn from_semantic(finding: &SemanticFinding, citation: Option<&Citation>) -> Self {
        let kind = finding.kind.as_str();
        let mut sarif = Self::new(
            format!("nasca/semantic/{kind}"),
            SarifLevel::Warning,
            format!("{kind} at {}: {}", finding.pointer, finding.detail),
        )
        .with_task(finding.task_id.clone(), finding.target_key.clone())
        .with_pointer(finding.pointer.clone())
        .with_citation(citation)
        .with_property("confidence", json!(finding.confidence.as_str()));
        if let Some(expected) = &finding.expected {
            sarif = sarif.with_property("expected", json!(expected));
        }
        if let Some(observed) = &finding.observed {
            sarif = sarif.with_property("observed", json!(observed));
        }
        sarif.evidence = Some(finding.element_kind.clone());
        sarif.verdict = Some(finding.confidence.as_str().to_owned());
        sarif
    }

    /// A path-template/path-parameter finding (issue #99).
    #[must_use]
    pub fn from_path_finding(finding: &HygieneFinding, citation: Option<&Citation>) -> Self {
        Self::from_hygiene_like("nasca/path", SarifLevel::Error, finding, citation)
    }

    /// A hygiene finding from `nasca check` (Vimanam Contract v2).
    #[must_use]
    pub fn from_hygiene_finding(finding: &HygieneFinding, citation: Option<&Citation>) -> Self {
        Self::from_hygiene_like("nasca/hygiene", SarifLevel::Warning, finding, citation)
    }

    fn from_hygiene_like(
        family: &str,
        level: SarifLevel,
        finding: &HygieneFinding,
        citation: Option<&Citation>,
    ) -> Self {
        let mut sarif = Self::new(
            format!("{family}/{}", finding.kind),
            level,
            format!(
                "{} at {} ({}): {}",
                finding.kind, finding.pointer, finding.target_key, finding.detail
            ),
        )
        .with_task(finding.task_id.clone(), finding.target_key.clone())
        .with_pointer(finding.pointer.clone())
        .with_citation(citation);
        if let Some(expected) = &finding.expected {
            sarif = sarif.with_property("expected", json!(expected));
        }
        if let Some(observed) = &finding.observed {
            sarif = sarif.with_property("observed", json!(observed));
        }
        sarif.evidence = Some(finding.element_kind.clone());
        sarif.verdict = Some(finding.kind.clone());
        sarif
    }

    /// A hygiene requeue payload recorded on a `requeue` task.
    #[must_use]
    pub fn from_requeue_hygiene(
        code: &str,
        task_id: &str,
        target_key: &str,
        pointer: Option<&str>,
        citation: Option<&Citation>,
    ) -> Self {
        let pointer_text = pointer.unwrap_or("(no pointer)");
        let mut sarif = Self::new(
            format!("nasca/hygiene/{code}"),
            SarifLevel::Warning,
            format!("hygiene {code} at {pointer_text} ({target_key})"),
        )
        .with_task(task_id, target_key)
        .with_citation(citation);
        if let Some(pointer) = pointer {
            sarif = sarif.with_pointer(pointer);
        }
        sarif.verdict = Some(code.to_owned());
        sarif
    }

    /// A route exclusion (including unresolved framework mounts) recorded by
    /// discovery or refresh. Exclusions carry no citation.
    #[must_use]
    pub fn from_exclusion(task_id: &str, target_key: &str, reason: &str) -> Self {
        let mut sarif = Self::new(
            exclusion_rule_id(reason),
            SarifLevel::Warning,
            format!("route excluded: {target_key} ({reason}); no source citation recorded"),
        )
        .with_task(task_id, target_key);
        sarif.verdict = Some(reason.to_owned());
        sarif
    }

    /// A policy violation (issue #106). Policy rules are workspace-level, so
    /// there is no source location; the message carries the rule and values.
    #[must_use]
    pub fn from_policy_violation(violation: &PolicyViolation) -> Self {
        let mut sarif = Self::new(
            format!("nasca/policy/{}", kebab(&violation.rule)),
            SarifLevel::Error,
            format!(
                "policy {}: {} (limit {}, actual {}, source {})",
                violation.rule,
                violation.message,
                violation.limit,
                violation.actual,
                violation.source
            ),
        )
        .with_property("rule", json!(violation.rule))
        .with_property("limit", violation.limit.clone())
        .with_property("actual", violation.actual.clone())
        .with_property("source", json!(violation.source));
        sarif.verdict = Some("violated".to_owned());
        sarif
    }

    /// One completeness row classified `unknown` or `absent` (issue #102).
    /// Other statuses return `None`: they are not findings.
    #[must_use]
    pub fn from_completeness_row(
        row: &CompletenessRow,
        citation: Option<&Citation>,
    ) -> Option<Self> {
        let (rule, level) = match row.status {
            crate::completeness::CompletenessStatus::Unknown => {
                ("nasca/completeness/unknown", SarifLevel::Warning)
            }
            crate::completeness::CompletenessStatus::Absent => {
                ("nasca/completeness/absent", SarifLevel::Note)
            }
            _ => return None,
        };
        let reason = row.reason.as_deref().unwrap_or("no reason recorded");
        let pointer_text = row.pointer.as_deref().unwrap_or("(no pointer)");
        let message = format!(
            "completeness {} for {}: {} ({reason}) at {pointer_text}",
            row.capability,
            row.subject,
            row.status.as_str()
        );
        let mut sarif =
            Self::new(rule, level, message).with_task(row.subject.clone(), row.subject.clone());
        if let Some(pointer) = &row.pointer {
            sarif = sarif.with_pointer(pointer.clone());
        }
        sarif = sarif
            .with_citation(citation)
            .with_property("capability", json!(row.capability))
            .with_property("status", json!(row.status.as_str()));
        if let Some(reason) = &row.reason {
            sarif = sarif.with_property("reason", json!(reason));
        }
        sarif.verdict = Some(row.status.as_str().to_owned());
        sarif.identity = Some(row.capability.clone());
        Some(sarif)
    }

    /// A stale citation from workspace `nasca verify`. `strict` raises the
    /// level to error (portable `--strict`); workspace verify is report-only.
    #[must_use]
    pub fn from_stale(stale: &StaleCitation, strict: bool) -> Self {
        let level = if strict {
            SarifLevel::Error
        } else {
            SarifLevel::Warning
        };
        let reason = stale.drop_reason.as_str();
        let mut message = format!(
            "stale citation {} {}: {reason}",
            stale.task_id, stale.pointer
        );
        if let Some(dependency) = &stale.dependency {
            message.push_str(&format!(
                " (dependency {} {:?} at {})",
                dependency.kind.as_str(),
                dependency.name.as_deref().unwrap_or(""),
                dependency.file
            ));
        }
        if let Some(old) = &stale.old_snippet {
            message.push_str(&format!("; cited: {old}"));
        }
        if let Some(new) = &stale.new_snippet {
            message.push_str(&format!("; now: {new}"));
        }
        let mut sarif = Self::new(stale_rule_id(reason), level, message)
            .with_task(stale.task_id.clone(), stale.target_key.clone())
            .with_pointer(stale.pointer.clone())
            .with_citation(stale.citation.as_ref())
            .with_property("strict", json!(strict));
        if let Some(reason) = &stale.dependency_reason {
            sarif = sarif.with_property("dependencyReason", json!(reason));
        }
        sarif.verdict = Some(reason.to_owned());
        sarif
    }

    /// An observed reset from workspace `nasca verify` (informational).
    #[must_use]
    pub fn from_observed_reset(reset: &ObservedReset) -> Self {
        let mut sarif = Self::new(
            "nasca/stale/observed-reset",
            SarifLevel::Note,
            format!(
                "observed evidence reset {} {}: {} -> {}",
                reset.task_id, reset.pointer, reset.previous_evidence, reset.new_evidence
            ),
        )
        .with_task(reset.task_id.clone(), reset.target_key.clone())
        .with_pointer(reset.pointer.clone())
        .with_citation(
            reset
                .new_citation
                .as_ref()
                .or(reset.previous_citation.as_ref()),
        );
        sarif.evidence = Some(reset.new_evidence.clone());
        sarif.verdict = Some("observedReset".to_owned());
        sarif
    }

    /// A stale claim from portable `nasca verify --spec`.
    #[must_use]
    pub fn from_standalone_stale(stale: &StandaloneStale, strict: bool) -> Self {
        let level = if strict {
            SarifLevel::Error
        } else {
            SarifLevel::Warning
        };
        let citation = stale.citation.as_ref().map(|citation| Citation {
            file: citation.file.clone(),
            start_line: citation.start_line,
            end_line: citation.end_line,
            snippet: String::new(),
        });
        let detail = stale.detail.as_deref().unwrap_or("no detail recorded");
        let mut sarif = Self::new(
            stale_rule_id(&stale.reason),
            level,
            format!(
                "stale claim {} ({}): {}; {detail}",
                stale.pointer, stale.element_kind, stale.reason
            ),
        )
        .with_pointer(stale.pointer.clone())
        .with_citation(citation.as_ref())
        .with_property("evidence", json!(stale.evidence))
        .with_property("strict", json!(strict));
        sarif.verdict = Some(stale.reason.clone());
        sarif
    }

    /// One runtime observation the portable gate cannot reproduce.
    #[must_use]
    pub fn from_standalone_observed_reset(reset: &StandaloneObservedReset) -> Self {
        let mut sarif = Self::new(
            "nasca/stale/observed-reset",
            SarifLevel::Note,
            format!(
                "non-reproducible observation {} ({}): {} -> {} ({})",
                reset.pointer,
                reset.element_kind,
                reset.previous_evidence,
                reset.new_evidence.as_deref().unwrap_or("no grade retained"),
                reset.reason
            ),
        )
        .with_pointer(reset.pointer.clone());
        sarif.verdict = Some(reset.reason.clone());
        sarif
    }

    /// A spec element with no evidence entry from portable verification.
    #[must_use]
    pub fn missing_evidence(pointer: &str) -> Self {
        Self::new(
            "nasca/standalone/missing-evidence",
            SarifLevel::Warning,
            format!("evidence coverage: spec element {pointer} has no evidence entry"),
        )
        .with_pointer(pointer)
    }

    /// An evidence entry that names no spec element from portable
    /// verification.
    #[must_use]
    pub fn orphan_evidence(pointer: &str) -> Self {
        Self::new(
            "nasca/standalone/orphan-evidence",
            SarifLevel::Warning,
            format!("evidence coverage: evidence entry {pointer} names no spec element"),
        )
        .with_pointer(pointer)
    }

    /// A structural evidence-sidecar error from portable verification.
    #[must_use]
    pub fn evidence_error(detail: &str) -> Self {
        let mut finding = Self::new(
            "nasca/standalone/evidence-error",
            SarifLevel::Error,
            format!("evidence sidecar: {detail}"),
        );
        finding.identity = Some(detail.to_owned());
        finding
    }

    /// The sidecar's recorded provenance commit differs from the checkout
    /// `HEAD` (portable verification reports it; `--strict` makes it exit 1).
    #[must_use]
    pub fn provenance_mismatch(recorded: Option<&str>, head: Option<&str>, strict: bool) -> Self {
        let level = if strict {
            SarifLevel::Error
        } else {
            SarifLevel::Warning
        };
        let recorded = recorded.unwrap_or("(not recorded)");
        let head = head.unwrap_or("(not a git checkout)");
        Self::new(
            "nasca/standalone/provenance-mismatch",
            level,
            format!("evidence provenance commit {recorded} does not match HEAD {head}"),
        )
        .with_property("recordedCommit", json!(recorded))
        .with_property("head", json!(head))
        .with_property("strict", json!(strict))
    }

    /// One port-gate record. The newer spec is the SARIF artifact; the
    /// original side's evidence citation remains in the message and stable
    /// fingerprint, but is not used as the result's physical location.
    #[must_use]
    pub fn from_port_change(
        change: &Change,
        port_spec: Option<&str>,
        level: SarifLevel,
        allowed: bool,
    ) -> Option<Self> {
        let grade = change.grade?;
        let mut message = format!("{} {} at {}", grade.as_str(), change.kind, change.pointer);
        if let Some(before) = &change.before {
            message.push_str(&format!("; before: {before}"));
        }
        if let Some(after) = &change.after {
            message.push_str(&format!("; after: {after}"));
        }
        if let Some(detail) = &change.detail {
            message.push_str(&format!("; {detail}"));
        }
        let citation = change.evidence_before.as_ref().and_then(|evidence| {
            evidence.citation.as_ref().map(|citation| Citation {
                file: citation.file.clone(),
                start_line: citation.start_line,
                end_line: citation.end_line,
                snippet: String::new(),
            })
        });
        if let Some(citation) = change
            .evidence_before
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
        {
            message.push_str(&format!("; original citation: {citation}"));
        } else {
            message.push_str("; original citation: none recorded");
        }
        if let Some(path) = port_spec {
            message.push_str(&format!("; port spec: {path}"));
        }

        // Delta values distinguish records that share a kind and pointer. For
        // missing evidence, use only the side label so an absolute temporary
        // sidecar path cannot destabilize the fingerprint.
        let identity = if grade == PortGrade::EvidenceMissing {
            format!(
                "{}|{}",
                change.kind,
                change
                    .before
                    .as_deref()
                    .and_then(|value| value.split(':').next())
                    .unwrap_or("unknown")
            )
        } else {
            format!(
                "{}|{}|{}",
                change.kind,
                change.before.as_deref().unwrap_or(""),
                change.after.as_deref().unwrap_or("")
            )
        };
        let mut finding = Self::new(port_rule_id(grade), level, message)
            .with_pointer(change.pointer.clone())
            .with_citation(citation.as_ref())
            .with_property("profile", json!("port"))
            .with_property("grade", json!(grade.as_str()))
            .with_property("changeKind", json!(change.kind))
            .with_property("allowed", json!(allowed));
        finding.identity = Some(identity);
        finding.verdict = Some(grade.as_str().to_owned());
        if let Some(evidence) = &change.evidence_before {
            finding.evidence = Some(evidence.evidence.clone());
        }
        if let (Some(method), Some(path)) = (&change.method, &change.path) {
            finding.target_key = Some(format!("{method} {path}"));
            finding = finding
                .with_property("method", json!(method))
                .with_property("path", json!(path));
        }
        if let Some(path) = port_spec {
            finding = finding
                .with_artifact(path)
                .with_property("portSpec", json!(path));
        }
        Some(finding)
    }

    /// Every record of a port-gate report, in the same unpaged set as the CLI
    /// JSON and Markdown reports. Relaxed records become warnings and
    /// `OUT-OF-SCOPE` records are notes; unrelaxed gate failures are errors.
    #[must_use]
    pub fn all_from_port(report: &ChangeReport) -> Vec<Self> {
        Self::all_from_port_at(report, Path::new("."))
    }

    /// Port findings with spec paths relativized to `artifact_root` when
    /// possible. Relative spec paths are resolved against the current
    /// directory first, then stripped against `artifact_root`. This lets the
    /// Action change working directory or `--repo` differ from cwd without
    /// losing the checkout-relative code-scanning location.
    #[must_use]
    pub fn all_from_port_at(report: &ChangeReport, artifact_root: &Path) -> Vec<Self> {
        let Some(gate) = &report.port_gate else {
            return Vec::new();
        };
        let port_spec = report
            .sides
            .to
            .spec_path
            .as_deref()
            .or(report.spec_path.as_deref())
            .map(|path| port_artifact_path(path, artifact_root));
        report
            .changes
            .iter()
            .filter_map(|change| {
                let grade = change.grade?;
                let (level, allowed) = match grade {
                    PortGrade::PortDrift => (SarifLevel::Error, false),
                    PortGrade::PortAdded => {
                        if gate.allowed_added {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::PortMissing => {
                        if gate.allowed_missing {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::EvidenceMissing => {
                        if gate.skip_evidence {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::FingerprintSkew => {
                        if gate.accepted_skew.is_some() {
                            (SarifLevel::Warning, true)
                        } else {
                            (SarifLevel::Error, false)
                        }
                    }
                    PortGrade::OutOfScope => (SarifLevel::Note, true),
                };
                Self::from_port_change(change, port_spec.as_deref(), level, allowed)
            })
            .collect()
    }

    /// Every finding of a portable verification report.
    #[must_use]
    pub fn all_from_standalone(report: &StandaloneReport) -> Vec<Self> {
        let mut findings = Vec::new();
        findings.extend(
            report
                .stale
                .iter()
                .map(|stale| Self::from_standalone_stale(stale, report.strict)),
        );
        findings.extend(
            report
                .missing_evidence
                .iter()
                .map(|pointer| Self::missing_evidence(pointer)),
        );
        findings.extend(
            report
                .orphan_evidence
                .iter()
                .map(|pointer| Self::orphan_evidence(pointer)),
        );
        findings.extend(
            report
                .observed_resets
                .iter()
                .map(Self::from_standalone_observed_reset),
        );
        findings.extend(
            report
                .evidence_errors
                .iter()
                .map(|detail| Self::evidence_error(detail)),
        );
        if report.provenance.matches_head == Some(false) {
            findings.push(Self::provenance_mismatch(
                report.provenance.recorded_commit.as_deref(),
                report.provenance.head.as_deref(),
                report.strict,
            ));
        }
        findings
    }
}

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

fn port_artifact_path(path: &str, artifact_root: &Path) -> String {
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

fn artifact_location(path: &str) -> Option<SarifLocation> {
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

fn physical_location(citation: &Citation) -> Option<SarifLocation> {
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

fn rule_name(id: &str) -> String {
    let mut name = String::new();
    for segment in id.split('/') {
        for word in segment.split('-') {
            if word.is_empty() {
                continue;
            }
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                name.extend(first.to_uppercase());
                name.push_str(chars.as_str());
            }
        }
    }
    name
}

fn drop_rule_id(reason: &str) -> String {
    format!("nasca/drop/{}", kebab(reason))
}

fn stale_rule_id(reason: &str) -> String {
    format!("nasca/stale/{}", kebab(reason))
}

fn exclusion_rule_id(reason: &str) -> String {
    format!("nasca/exclusion/{}", kebab(reason))
}

fn port_rule_id(grade: PortGrade) -> &'static str {
    match grade {
        PortGrade::PortDrift => "nasca/port/drift",
        PortGrade::PortAdded => "nasca/port/added",
        PortGrade::PortMissing => "nasca/port/missing",
        PortGrade::EvidenceMissing => "nasca/port/evidence-missing",
        PortGrade::FingerprintSkew => "nasca/port/fingerprint-skew",
        PortGrade::OutOfScope => "nasca/port/out-of-scope",
    }
}

fn rule_for(id: &str) -> SarifRule {
    if let Some(kind) = id.strip_prefix("nasca/drop/") {
        drop_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/stale/") {
        stale_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/semantic/") {
        semantic_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/path/") {
        path_rule(kind)
    } else if let Some(rule) = id.strip_prefix("nasca/policy/") {
        policy_rule(rule)
    } else if let Some(kind) = id.strip_prefix("nasca/hygiene/") {
        hygiene_rule(kind)
    } else if let Some(reason) = id.strip_prefix("nasca/exclusion/") {
        exclusion_rule(reason)
    } else if let Some(status) = id.strip_prefix("nasca/completeness/") {
        completeness_rule(status)
    } else if let Some(kind) = id.strip_prefix("nasca/port/") {
        port_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/standalone/") {
        standalone_rule(kind)
    } else if let Some(category) = id.strip_prefix("nasca/security/") {
        security_rule(category)
    } else if id == "nasca/type-mismatch" {
        SarifRule::new(
            id,
            "Drafted schema property disagrees with source metadata",
            "A drafted schema property's type or requiredness differs from the adapter metadata read from the cited declaration (issue #89). The finding is report-only: the property is kept and the owning schema task is requeued.",
            SarifLevel::Warning,
            HELP_TRUST_MODEL,
        )
    } else {
        SarifRule::new(
            id,
            "Nasca finding",
            "A finding reported by Nasca.",
            SarifLevel::Warning,
            HELP_CLI,
        )
    }
}

fn drop_rule(kind: &str) -> SarifRule {
    let (short, full) = match kind {
        "file-missing" => (
            "Cited file is missing",
            "The citation gate dropped an element because the cited file does not exist or is not a repo-confined regular file.",
        ),
        "range-invalid" => (
            "Cited line range is invalid",
            "The citation gate dropped an element because the cited line range is not valid within the file.",
        ),
        "span-too-wide" => (
            "Cited span exceeds the line cap",
            "The citation gate dropped an element because the cited span is wider than the anti-gaming line cap.",
        ),
        "snippet-mismatch" => (
            "Cited snippet does not match the source",
            "The citation gate dropped an element because the cited snippet is not the source text at the cited range.",
        ),
        "anchor-mismatch" => (
            "Cited span lacks the element anchor",
            "The citation gate dropped an element because the cited span does not contain the anchor expected for its element kind.",
        ),
        "dependency-stale" => (
            "A declared dependency changed or disappeared",
            "Re-verification found that a source dependency beyond the cited span (type definition, helper, referenced schema, module) changed or disappeared, so the element's claim is stale.",
        ),
        "removed-since" => (
            "Element retired because its source was removed",
            "The source route or schema no longer exists, so its kept elements were retired from the contract and audited in the drops table.",
        ),
        _ => (
            "Citation gate drop",
            "An element was dropped by the citation gate for a recorded reason.",
        ),
    };
    SarifRule::new(
        format!("nasca/drop/{kind}"),
        short,
        full,
        SarifLevel::Error,
        HELP_CITATIONS,
    )
}

fn stale_rule(kind: &str) -> SarifRule {
    if kind == "observed-reset" {
        return SarifRule::new(
            "nasca/stale/observed-reset",
            "Observed evidence could not be reproduced",
            "A stored observed:N grade was reset to cited because the runtime observation cannot be reproduced by re-verification. Informational: the citation itself still verifies.",
            SarifLevel::Note,
            HELP_TRUST_MODEL,
        );
    }
    let base = drop_rule(kind);
    SarifRule::new(
        format!("nasca/stale/{kind}"),
        format!("Stale citation: {}", base.short_description),
        format!(
            "Workspace or portable verification found a stored claim that no longer verifies: {} Re-verification is read-only; assemble requeues the owning task.",
            base.full_description
        ),
        SarifLevel::Warning,
        HELP_CITATIONS,
    )
}

fn semantic_rule(kind: &str) -> SarifRule {
    let (short, full) = match kind {
        "nullability-mismatch" => (
            "Drafted nullability disagrees with the source",
            "The drafted property's nullable flag disagrees with Option/Optional/union metadata from the source (issue #101).",
        ),
        "rename-mismatch" => (
            "Drafted property name ignores the source wire name",
            "A drafted property name does not match the effective serde wire name recorded in adapter metadata, or a wire name has no citable source token (issue #101).",
        ),
        "status-code-mismatch" => (
            "Documented status code disagrees with the handler",
            "A documented response status is not supported by the handler's explicit return markers, an explicit handler status is undocumented, a range/default key hides an exact code, or a status has no schema or content note (issue #101).",
        ),
        "request-response-swap" => (
            "Request and response schemas look swapped",
            "A request body references a response schema (or vice versa), or Serialize/Deserialize derives place a schema on the wrong side (issue #101).",
        ),
        _ => (
            "Semantic consistency finding",
            "A report-only semantic check found an inconsistency between a draft and its source (issue #101).",
        ),
    };
    SarifRule::new(
        format!("nasca/semantic/{kind}"),
        short,
        full,
        SarifLevel::Warning,
        HELP_TRUST_MODEL,
    )
}

fn path_rule(kind: &str) -> SarifRule {
    let (short, full) = match kind {
        "missing-path-parameter" => (
            "Path template variable has no path parameter",
            "The route path declares a {name} variable but the operation has no matching in: path, required: true parameter (issue #99).",
        ),
        "undeclared-path-parameter" => (
            "Path parameter is not in the path template",
            "The operation declares an in: path parameter that the route path template does not contain (issue #99).",
        ),
        "duplicate-path-parameter" => (
            "Path parameter is declared more than once",
            "OpenAPI requires unique (name, in) parameter pairs, but the operation declares the same in: path parameter twice (issue #99).",
        ),
        "unsupported-path-template" => (
            "Path template cannot be expressed in OpenAPI",
            "The framework path uses a wildcard/catch-all or optional segment that OpenAPI cannot express faithfully (issue #99).",
        ),
        "duplicate-path-template" => (
            "Two routes normalize to the same operation",
            "Two stored routes normalize to the same METHOD and path template; only one operation can be emitted, so both tasks are reported and skipped (issue #99).",
        ),
        _ => (
            "Path-template finding",
            "A route path template or its path parameters are invalid for OpenAPI (issue #99).",
        ),
    };
    SarifRule::new(
        format!("nasca/path/{kind}"),
        short,
        full,
        SarifLevel::Error,
        HELP_ADAPTERS,
    )
}

fn policy_rule(rule: &str) -> SarifRule {
    SarifRule::new(
        format!("nasca/policy/{rule}"),
        format!("Policy rule {rule} violated"),
        format!(
            "A [policy] threshold in nasca.toml (or its baseline) is violated for {rule}. The policy report carries the limit, actual value, source, and message (issue #106)."
        ),
        SarifLevel::Error,
        HELP_CLI,
    )
}

fn hygiene_rule(kind: &str) -> SarifRule {
    SarifRule::new(
        format!("nasca/hygiene/{kind}"),
        format!("Contract hygiene finding: {kind}"),
        format!(
            "Vimanam Contract v2 (or Nasca path-template) hygiene finding `{kind}` on the assembled contract. The affected canonical task is requeued so the draft can be corrected."
        ),
        SarifLevel::Warning,
        HELP_CLI,
    )
}

fn exclusion_rule(reason: &str) -> SarifRule {
    let full = if is_mount_gap(reason) {
        format!(
            "A framework mount could not be resolved (`{reason}`), so routes under it are missing from the contract. This is a coverage gap, not a proven absence."
        )
    } else {
        format!(
            "A route was excluded from discovery with reason `{reason}`. Excluded routes are counted in route coverage rather than the hygiene queue."
        )
    };
    SarifRule::new(
        format!("nasca/exclusion/{reason}"),
        format!("Route excluded: {reason}"),
        full,
        SarifLevel::Warning,
        HELP_ADAPTERS,
    )
}

/// Whether an exclusion reason means a framework mount/router could not be
/// resolved (a coverage gap rather than a deliberate exclusion).
fn is_mount_gap(reason: &str) -> bool {
    crate::policy::MOUNT_EXCLUSION_REASONS.contains(&reason)
        || ["mount", "router", "unresolved", "cycle"]
            .iter()
            .any(|needle| reason.contains(needle))
}

fn completeness_rule(status: &str) -> SarifRule {
    match status {
        "unknown" => SarifRule::new(
            "nasca/completeness/unknown",
            "Contract completeness could not be determined",
            "A contract element's completeness is unknown: stored state cannot prove the capability is present or absent. An empty result is not proof of absence (issue #102).",
            SarifLevel::Warning,
            HELP_TRUST_MODEL,
        ),
        "absent" => SarifRule::new(
            "nasca/completeness/absent",
            "Contract capability is absent",
            "Stored state positively establishes that a contract capability is not present (issue #102).",
            SarifLevel::Note,
            HELP_TRUST_MODEL,
        ),
        other => SarifRule::new(
            format!("nasca/completeness/{other}"),
            "Contract completeness finding",
            "A contract completeness row worth review (issue #102).",
            SarifLevel::Note,
            HELP_TRUST_MODEL,
        ),
    }
}

fn port_rule(kind: &str) -> SarifRule {
    let (short, full, level) = match kind {
        "drift" => (
            "Port structural fingerprint drift",
            "A structural field differs between the original and port fingerprints. Changed fields always fail the port gate (issue #139).",
            SarifLevel::Error,
        ),
        "added" => (
            "Port adds a structural element",
            "The port fingerprint contains a structural element absent from the original. This fails unless --allow-added explicitly relaxes it (issue #139).",
            SarifLevel::Error,
        ),
        "missing" => (
            "Port misses a structural element",
            "The original fingerprint contains a structural element absent from the port. This fails unless --allow-missing explicitly relaxes it (issue #139).",
            SarifLevel::Error,
        ),
        "evidence-missing" => (
            "Port gate evidence sidecar is missing",
            "An original or port evidence.json sidecar is missing. This fails unless --skip-evidence explicitly downgrades it to a warning (issue #139).",
            SarifLevel::Error,
        ),
        "fingerprint-skew" => (
            "Port fingerprint versions differ",
            "The original and port use different structural fingerprint versions. This fails unless the exact directional pair is accepted with --accept-fingerprint-skew (issue #139).",
            SarifLevel::Error,
        ),
        "out-of-scope" => (
            "Operation is outside the port brief scope",
            "The port brief manifest excludes this operation from the staged conformance gate. Informational only; it never fails the gate (issue #140).",
            SarifLevel::Note,
        ),
        _ => (
            "Port conformance finding",
            "A record from the structural fingerprint port conformance gate.",
            SarifLevel::Warning,
        ),
    };
    SarifRule::new(
        format!("nasca/port/{kind}"),
        short,
        full,
        level,
        HELP_PORTING,
    )
}

fn security_rule(category: &str) -> SarifRule {
    let short = match category {
        "secret" => "Contract element looks like a secret",
        "financial" => "Contract element looks like financial data",
        "health" => "Contract element looks like health data",
        "pii" => "Contract element looks like personal data",
        _ => "Contract element looks sensitive",
    };
    SarifRule::new(
        format!("nasca/security/{category}"),
        short,
        "The name or the format of a contract element matches the security dictionary or an override (issue #145). Advisory: this is a guess about a cited element, not a fact of the contract, and it gates nothing.",
        SarifLevel::Warning,
        HELP_CLI,
    )
}

fn standalone_rule(kind: &str) -> SarifRule {
    let (short, full, level) = match kind {
        "missing-evidence" => (
            "Spec element has no evidence entry",
            "Portable verification walked the emitted OpenAPI document and found an element with no matching evidence.json entry (issue #110).",
            SarifLevel::Warning,
        ),
        "orphan-evidence" => (
            "Evidence entry names no spec element",
            "Portable verification found an evidence.json entry that names no element of the emitted OpenAPI document (issue #110).",
            SarifLevel::Warning,
        ),
        "evidence-error" => (
            "Evidence sidecar is structurally invalid",
            "The evidence.json sidecar violates the published evidence schema invariants (issue #110).",
            SarifLevel::Error,
        ),
        "provenance-mismatch" => (
            "Evidence provenance does not match HEAD",
            "The commit recorded in evidence.json differs from the checkout HEAD, so the sidecar may describe another revision. Portable verification reports it; --strict exits 1 (issue #110).",
            SarifLevel::Warning,
        ),
        _ => (
            "Portable verification finding",
            "A finding from standalone verification of an OpenAPI document and its evidence sidecar (issue #110).",
            SarifLevel::Warning,
        ),
    };
    SarifRule::new(
        format!("nasca/standalone/{kind}"),
        short,
        full,
        level,
        HELP_TRUST_MODEL,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::citation::DropReason;
    use crate::core::fragment::Citation;
    use crate::policy::PolicyViolation;

    fn citation(file: &str, start_line: u32, end_line: u32) -> Citation {
        Citation {
            file: file.to_owned(),
            start_line,
            end_line,
            snippet: "source".to_owned(),
        }
    }

    fn drop_finding(reason: DropReason) -> SarifFinding {
        SarifFinding::from_drop(
            "schema:RunSummary",
            "requestField",
            "/components/schemas/RunSummary/properties/seed",
            reason.as_str(),
            Some(&citation("src/models.rs", 7, 7)),
        )
    }

    #[test]
    fn every_drop_reason_maps_to_a_rule_and_error_level() {
        let expected = [
            (DropReason::FileMissing, "nasca/drop/file-missing"),
            (DropReason::RangeInvalid, "nasca/drop/range-invalid"),
            (DropReason::SpanTooWide, "nasca/drop/span-too-wide"),
            (DropReason::SnippetMismatch, "nasca/drop/snippet-mismatch"),
            (DropReason::AnchorMismatch, "nasca/drop/anchor-mismatch"),
        ];
        for (reason, rule) in expected {
            let finding = drop_finding(reason);
            assert_eq!(finding.rule_id, rule);
            assert_eq!(finding.level, SarifLevel::Error);
            assert_eq!(rule_for(rule).default_level, SarifLevel::Error);
        }
        assert_eq!(
            SarifFinding::from_drop("t", "operation", "/p", "dependencyStale", None).rule_id,
            "nasca/drop/dependency-stale"
        );
        assert_eq!(
            SarifFinding::from_drop("t", "operation", "/p", "somethingNew", None).rule_id,
            "nasca/drop/something-new"
        );
    }

    #[test]
    fn every_port_grade_has_a_stable_rule_and_default_level() {
        let expected = [
            (PortGrade::PortDrift, "nasca/port/drift", SarifLevel::Error),
            (PortGrade::PortAdded, "nasca/port/added", SarifLevel::Error),
            (
                PortGrade::PortMissing,
                "nasca/port/missing",
                SarifLevel::Error,
            ),
            (
                PortGrade::EvidenceMissing,
                "nasca/port/evidence-missing",
                SarifLevel::Error,
            ),
            (
                PortGrade::FingerprintSkew,
                "nasca/port/fingerprint-skew",
                SarifLevel::Error,
            ),
            (
                PortGrade::OutOfScope,
                "nasca/port/out-of-scope",
                SarifLevel::Note,
            ),
        ];
        for (grade, rule, level) in expected {
            assert_eq!(port_rule_id(grade), rule);
            assert_eq!(rule_for(rule).default_level, level);
            assert_eq!(rule_for(rule).help_uri, HELP_PORTING);
        }
    }

    #[test]
    fn citation_location_is_repo_relative_one_based_and_clamped() {
        let finding = drop_finding(DropReason::SnippetMismatch);
        let result = finding.to_result(0, finding.fingerprint());
        assert_eq!(result.locations.len(), 1);
        let location = &result.locations[0].physical_location;
        assert_eq!(location.artifact_location.uri, "src/models.rs");
        assert_eq!(location.artifact_location.uri_base_id, "%SRCROOT%");
        assert_eq!(location.region.as_ref().unwrap().start_line, 7);
        assert_eq!(location.region.as_ref().unwrap().end_line, 7);

        let clamped = Citation {
            file: "src/a b.rs".to_owned(),
            start_line: 0,
            end_line: 0,
            snippet: "x".to_owned(),
        };
        let finding =
            SarifFinding::from_drop("t", "operation", "/p", "fileMissing", Some(&clamped));
        let result = finding.to_result(0, finding.fingerprint());
        let location = &result.locations[0].physical_location;
        assert_eq!(location.region.as_ref().unwrap().start_line, 1);
        assert_eq!(location.region.as_ref().unwrap().end_line, 1);
        assert_eq!(location.artifact_location.uri, "src/a%20b.rs");
    }

    #[test]
    fn finding_without_citation_has_no_location_and_names_pointer() {
        let finding =
            SarifFinding::from_drop("t", "operation", "/paths/~1x/get", "fileMissing", None);
        assert!(finding.message.contains("/paths/~1x/get"));
        let result = finding.to_result(0, finding.fingerprint());
        assert!(result.locations.is_empty());
        assert_eq!(result.properties["pointer"], "/paths/~1x/get");
        assert_eq!(result.properties["verdict"], "fileMissing");
    }

    #[test]
    fn fingerprints_are_stable_and_distinct_per_finding() {
        let first = drop_finding(DropReason::SnippetMismatch);
        let again = drop_finding(DropReason::SnippetMismatch);
        assert_eq!(first.fingerprint(), again.fingerprint());

        let other_pointer = SarifFinding::from_drop(
            "schema:RunSummary",
            "requestField",
            "/components/schemas/RunSummary/properties/id",
            DropReason::SnippetMismatch.as_str(),
            Some(&citation("src/models.rs", 7, 7)),
        );
        let other_task = SarifFinding::from_drop(
            "schema:Other",
            "requestField",
            "/components/schemas/RunSummary/properties/seed",
            DropReason::SnippetMismatch.as_str(),
            Some(&citation("src/models.rs", 7, 7)),
        );
        let other_line = SarifFinding::from_drop(
            "schema:RunSummary",
            "requestField",
            "/components/schemas/RunSummary/properties/seed",
            DropReason::SnippetMismatch.as_str(),
            Some(&citation("src/models.rs", 8, 8)),
        );
        assert_ne!(first.fingerprint(), other_pointer.fingerprint());
        assert_ne!(first.fingerprint(), other_task.fingerprint());
        assert_ne!(first.fingerprint(), other_line.fingerprint());
        assert_eq!(first.fingerprint().len(), 64);
    }

    #[test]
    fn build_is_deterministic_and_orders_results() {
        let findings = vec![
            drop_finding(DropReason::AnchorMismatch),
            drop_finding(DropReason::SnippetMismatch),
            SarifFinding::from_drop(
                "schema:A",
                "requestField",
                "/components/schemas/A/properties/z",
                DropReason::FileMissing.as_str(),
                Some(&citation("src/z.rs", 20, 20)),
            ),
            SarifFinding::from_drop(
                "schema:A",
                "requestField",
                "/components/schemas/A/properties/a",
                DropReason::FileMissing.as_str(),
                Some(&citation("src/a.rs", 2, 2)),
            ),
        ];
        let forward = SarifLog::from_findings(&findings, "0.0.0-test");
        let mut reversed = findings;
        reversed.reverse();
        let backward = SarifLog::from_findings(&reversed, "0.0.0-test");
        assert_eq!(forward, backward);

        let results = &forward.runs[0].results;
        let keys: Vec<(&str, &str, u32, &str)> = results
            .iter()
            .map(|result| {
                let location = &result.locations[0].physical_location;
                (
                    result.rule_id.as_str(),
                    location.artifact_location.uri.as_str(),
                    location.region.as_ref().unwrap().start_line,
                    result.properties["pointer"].as_str().unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            keys,
            vec![
                (
                    "nasca/drop/anchor-mismatch",
                    "src/models.rs",
                    7,
                    "/components/schemas/RunSummary/properties/seed"
                ),
                (
                    "nasca/drop/file-missing",
                    "src/a.rs",
                    2,
                    "/components/schemas/A/properties/a"
                ),
                (
                    "nasca/drop/file-missing",
                    "src/z.rs",
                    20,
                    "/components/schemas/A/properties/z"
                ),
                (
                    "nasca/drop/snippet-mismatch",
                    "src/models.rs",
                    7,
                    "/components/schemas/RunSummary/properties/seed"
                ),
            ]
        );
    }

    #[test]
    fn duplicate_fingerprints_are_collapsed() {
        let finding = drop_finding(DropReason::SnippetMismatch);
        let log = SarifLog::from_findings(&[finding.clone(), finding], "0.0.0-test");
        assert_eq!(log.runs[0].results.len(), 1);
    }

    #[test]
    fn rules_are_sorted_and_rule_index_matches() {
        let findings = vec![
            drop_finding(DropReason::SnippetMismatch),
            SarifFinding::new(
                "nasca/policy/drop-rate",
                SarifLevel::Error,
                "policy drop_rate",
            ),
            SarifFinding::from_drop("t", "operation", "/p", "fileMissing", None),
        ];
        let log = SarifLog::from_findings(&findings, "0.0.0-test");
        let rules = &log.runs[0].tool.driver.rules;
        let ids: Vec<&str> = rules.iter().map(|rule| rule.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted);
        for result in &log.runs[0].results {
            assert_eq!(rules[result.rule_index].id, result.rule_id);
        }
    }

    #[test]
    fn semantic_type_policy_hygiene_path_and_completeness_rules() {
        let semantic = SarifFinding::from_semantic(
            &crate::semantic_checks::SemanticFinding {
                kind: crate::semantic_checks::SemanticCheckKind::StatusCodeMismatch,
                confidence: crate::semantic_checks::Confidence::Error,
                task_id: "route:GET /runs".to_owned(),
                target_key: "GET /runs".to_owned(),
                pointer: "/paths/~1runs/get/responses/418".to_owned(),
                element_kind: "statusCode".to_owned(),
                detail: "handler never returns 418".to_owned(),
                expected: Some("200".to_owned()),
                observed: Some("418".to_owned()),
            },
            None,
        );
        assert_eq!(semantic.rule_id, "nasca/semantic/status-code-mismatch");
        assert_eq!(semantic.level, SarifLevel::Warning);
        assert_eq!(semantic.verdict.as_deref(), Some("error"));

        let mismatch = TypeMismatch {
            schema: "RunSummary".to_owned(),
            property: "seed".to_owned(),
            pointer: "/components/schemas/RunSummary/properties/seed".to_owned(),
            source_type: Some("integer".to_owned()),
            drafted_type: Some("string".to_owned()),
            source_required: true,
            drafted_required: true,
        };
        let mismatch =
            SarifFinding::from_type_mismatch(&mismatch, Some(&citation("src/models.rs", 7, 7)));
        assert_eq!(mismatch.rule_id, "nasca/type-mismatch");
        assert_eq!(mismatch.level, SarifLevel::Warning);
        assert_eq!(mismatch.properties["mismatchKind"], "type");
        assert!(
            mismatch
                .message
                .contains("/components/schemas/RunSummary/properties/seed"),
            "{}",
            mismatch.message
        );

        let policy = SarifFinding::from_policy_violation(&PolicyViolation {
            rule: "route_coverage".to_owned(),
            limit: json!(8000),
            actual: json!(5000),
            source: "policy".to_owned(),
            message: "route coverage 50.0% is below 80.0%".to_owned(),
        });
        assert_eq!(policy.rule_id, "nasca/policy/route-coverage");
        assert_eq!(policy.level, SarifLevel::Error);
        assert!(policy.citation.is_none());

        let hygiene = HygieneFinding {
            kind: "missing-response-schema".to_owned(),
            task_id: "route:GET /runs".to_owned(),
            target_key: "GET /runs".to_owned(),
            pointer: "/paths/~1runs/get/responses/200".to_owned(),
            element_kind: "responseField".to_owned(),
            detail: "response has no schema".to_owned(),
            dedup_key: "missing-response-schema|route:GET /runs|/p".to_owned(),
            expected: Some("a schema".to_owned()),
            observed: Some("none".to_owned()),
        };
        assert_eq!(
            SarifFinding::from_hygiene_finding(&hygiene, None).rule_id,
            "nasca/hygiene/missing-response-schema"
        );
        let mut path = hygiene.clone();
        path.kind = "missing-path-parameter".to_owned();
        let path = SarifFinding::from_path_finding(&path, None);
        assert_eq!(path.rule_id, "nasca/path/missing-path-parameter");
        assert_eq!(path.level, SarifLevel::Error);

        let row = CompletenessRow {
            subject: "route:GET /runs".to_owned(),
            capability: "response_schema".to_owned(),
            status: crate::completeness::CompletenessStatus::Unknown,
            reason: Some("no probe run".to_owned()),
            pointer: Some("/paths/~1runs/get/responses/200".to_owned()),
            stored_pointer: None,
        };
        let completeness = SarifFinding::from_completeness_row(&row, None).expect("unknown row");
        assert_eq!(completeness.rule_id, "nasca/completeness/unknown");
        assert_eq!(completeness.level, SarifLevel::Warning);
        assert!(completeness.message.contains("no probe run"));

        let mut known = row;
        known.status = crate::completeness::CompletenessStatus::Known;
        assert!(SarifFinding::from_completeness_row(&known, None).is_none());
    }

    #[test]
    fn exclusion_and_stale_levels_follow_strictness() {
        let exclusion = SarifFinding::from_exclusion(
            "exclude:GET /products",
            "GET /products",
            "mounted_router_unresolved",
        );
        assert_eq!(
            exclusion.rule_id,
            "nasca/exclusion/mounted-router-unresolved"
        );
        assert!(exclusion.citation.is_none());
        assert!(exclusion.message.contains("GET /products"));

        let stale = StaleCitation {
            task_id: "schema:RunSummary".to_owned(),
            target_key: "RunSummary".to_owned(),
            pointer: "/components/schemas/RunSummary/properties/seed".to_owned(),
            element_kind: "requestField".to_owned(),
            drop_reason: "snippetMismatch".to_owned(),
            citation: Some(citation("src/models.rs", 7, 7)),
            old_snippet: Some("pub seed: u64,".to_owned()),
            new_snippet: Some("pub struct RunSummary {".to_owned()),
            dependency: None,
            dependency_reason: None,
        };
        let warn = SarifFinding::from_stale(&stale, false);
        let error = SarifFinding::from_stale(&stale, true);
        assert_eq!(warn.rule_id, "nasca/stale/snippet-mismatch");
        assert_eq!(warn.level, SarifLevel::Warning);
        assert_eq!(error.level, SarifLevel::Error);
        assert_eq!(warn.fingerprint(), error.fingerprint());
    }

    #[test]
    fn fingerprint_discriminates_completeness_capabilities_and_evidence_errors() {
        let row = |capability: &str| CompletenessRow {
            subject: "route:GET /runs".to_owned(),
            capability: capability.to_owned(),
            status: crate::completeness::CompletenessStatus::Unknown,
            reason: None,
            pointer: None,
            stored_pointer: None,
        };
        let security = SarifFinding::from_completeness_row(&row("security"), None).expect("row");
        let live =
            SarifFinding::from_completeness_row(&row("live_verification"), None).expect("row");
        assert_ne!(security.fingerprint(), live.fingerprint());
        assert_ne!(
            SarifFinding::evidence_error("first problem").fingerprint(),
            SarifFinding::evidence_error("second problem").fingerprint()
        );
    }

    #[test]
    fn uri_encoding_keeps_paths_relative_and_escapes_specials() {
        assert_eq!(encode_uri_path("src/models.rs"), "src/models.rs");
        assert_eq!(encode_uri_path("./src/models.rs"), "src/models.rs");
        assert_eq!(encode_uri_path("src\\win.rs"), "src/win.rs");
        assert_eq!(encode_uri_path("src/a b%c.rs"), "src/a%20b%25c.rs");
        assert_eq!(encode_uri_path("café.rs"), "caf%C3%A9.rs");
    }

    #[test]
    fn kebab_handles_camel_snake_and_noise() {
        assert_eq!(kebab("fileMissing"), "file-missing");
        assert_eq!(
            kebab("mounted_router_unresolved"),
            "mounted-router-unresolved"
        );
        assert_eq!(kebab("type_and_required"), "type-and-required");
        assert_eq!(kebab("route_coverage"), "route-coverage");
        assert_eq!(kebab(""), "other");
        assert_eq!(kebab("!!!"), "other");
    }

    #[test]
    fn non_relative_citation_paths_have_no_location() {
        for file in [
            "/etc/passwd",
            "../secret.rs",
            "src/../../x.rs",
            "./src/lib.rs",
            "",
        ] {
            let citation = citation(file, 1, 1);
            let finding =
                SarifFinding::from_drop("t", "operation", "/p", "fileMissing", Some(&citation));
            let result = finding.to_result(0, finding.fingerprint());
            assert!(result.locations.is_empty(), "{file:?}");
        }
    }

    #[test]
    fn mount_gaps_cover_router_and_cycle_reasons() {
        for reason in [
            "mounted_router_unresolved",
            "unresolved_method_router",
            "method_router_variable",
            "mounted_router_cycle",
            "mount_prefix_too_long",
        ] {
            assert!(is_mount_gap(reason), "{reason}");
        }
        for reason in [
            "route_service",
            "dynamic_url",
            "test_code",
            "unsupported_path_template",
        ] {
            assert!(!is_mount_gap(reason), "{reason}");
        }
    }

    #[test]
    fn provenance_mismatch_is_exported_and_strict_raises_level() {
        let provenance = crate::standalone::StandaloneProvenance {
            recorded_commit: Some("aaaa".to_owned()),
            head: Some("bbbb".to_owned()),
            matches_head: Some(false),
            nasca_version: None,
            generated_at: None,
        };
        let report = |strict| StandaloneReport {
            mode: "standalone".to_owned(),
            spec: std::path::PathBuf::from("openapi.yaml"),
            evidence: std::path::PathBuf::from("evidence.json"),
            repo: std::path::PathBuf::from("."),
            strict,
            spec_sha256: String::new(),
            evidence_sha256: String::new(),
            provenance: provenance.clone(),
            checked: 0,
            valid: 0,
            stale: Vec::new(),
            missing_evidence: Vec::new(),
            orphan_evidence: Vec::new(),
            observed_resets: Vec::new(),
            evidence_errors: Vec::new(),
            exit_code: 0,
        };
        let findings = SarifFinding::all_from_standalone(&report(false));
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule_id, "nasca/standalone/provenance-mismatch");
        assert_eq!(findings[0].level, SarifLevel::Warning);
        assert!(findings[0].message.contains("aaaa"));
        assert!(findings[0].message.contains("bbbb"));
        assert_eq!(
            SarifFinding::all_from_standalone(&report(true))[0].level,
            SarifLevel::Error
        );

        // A matching or unknown provenance adds no result.
        let matching = crate::standalone::StandaloneProvenance {
            matches_head: Some(true),
            ..provenance.clone()
        };
        let report = StandaloneReport {
            provenance: matching,
            ..report(false)
        };
        assert!(SarifFinding::all_from_standalone(&report).is_empty());
    }

    #[test]
    fn golden_compact_document() {
        let findings = vec![
            drop_finding(DropReason::SnippetMismatch),
            SarifFinding::from_semantic(
                &crate::semantic_checks::SemanticFinding {
                    kind: crate::semantic_checks::SemanticCheckKind::StatusCodeMismatch,
                    confidence: crate::semantic_checks::Confidence::Review,
                    task_id: "route:GET /runs".to_owned(),
                    target_key: "GET /runs".to_owned(),
                    pointer: "/paths/~1runs/get/responses/418".to_owned(),
                    element_kind: "statusCode".to_owned(),
                    detail: "documented 418 is not returned".to_owned(),
                    expected: None,
                    observed: None,
                },
                None,
            ),
        ];
        let log = SarifLog::from_findings(&findings, "0.0.0-test");
        let value = serde_json::to_value(&log).expect("serialize");
        let expected = serde_json::json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [{
                "tool": {
                    "driver": {
                        "name": "nasca",
                        "informationUri": "https://vimanam.dev/nasca",
                        "version": "0.0.0-test",
                        "rules": [
                            {
                                "id": "nasca/drop/snippet-mismatch",
                                "name": "NascaDropSnippetMismatch",
                                "shortDescription": {"text": "Cited snippet does not match the source"},
                                "fullDescription": {"text": "The citation gate dropped an element because the cited snippet is not the source text at the cited range."},
                                "defaultConfiguration": {"level": "error"},
                                "helpUri": "https://vimanam.dev/nasca/evidence-and-citations/"
                            },
                            {
                                "id": "nasca/semantic/status-code-mismatch",
                                "name": "NascaSemanticStatusCodeMismatch",
                                "shortDescription": {"text": "Documented status code disagrees with the handler"},
                                "fullDescription": {"text": "A documented response status is not supported by the handler's explicit return markers, an explicit handler status is undocumented, a range/default key hides an exact code, or a status has no schema or content note (issue #101)."},
                                "defaultConfiguration": {"level": "warning"},
                                "helpUri": "https://vimanam.dev/nasca/trust-model/"
                            }
                        ]
                    }
                },
                "results": [
                    {
                        "ruleId": "nasca/drop/snippet-mismatch",
                        "ruleIndex": 0,
                        "level": "error",
                        "message": {"text": "citation gate dropped requestField /components/schemas/RunSummary/properties/seed (snippetMismatch)"},
                        "locations": [{
                            "physicalLocation": {
                                "artifactLocation": {"uri": "src/models.rs", "uriBaseId": "%SRCROOT%"},
                                "region": {"startLine": 7, "endLine": 7}
                            }
                        }],
                        "partialFingerprints": {"nascaFinding/v1": findings[0].fingerprint()},
                        "properties": {
                            "evidence": "requestField",
                            "pointer": "/components/schemas/RunSummary/properties/seed",
                            "targetKey": "schema:RunSummary",
                            "taskId": "schema:RunSummary",
                            "verdict": "snippetMismatch"
                        }
                    },
                    {
                        "ruleId": "nasca/semantic/status-code-mismatch",
                        "ruleIndex": 1,
                        "level": "warning",
                        "message": {"text": "status-code-mismatch at /paths/~1runs/get/responses/418: documented 418 is not returned"},
                        "partialFingerprints": {"nascaFinding/v1": findings[1].fingerprint()},
                        "properties": {
                            "confidence": "review",
                            "evidence": "statusCode",
                            "pointer": "/paths/~1runs/get/responses/418",
                            "targetKey": "GET /runs",
                            "taskId": "route:GET /runs",
                            "verdict": "review"
                        }
                    }
                ]
            }]
        });
        assert_eq!(value, expected);
    }
}
