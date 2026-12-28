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

mod convert;
mod log;
mod rules;
mod types;

pub use log::{
    ArtifactLocation, Configuration, Message, PhysicalLocation, Region, SarifDriver, SarifLocation,
    SarifLog, SarifResult, SarifRuleJson, SarifRun, SarifTool,
};
pub use log::{encode_uri_path, is_relative_citation_path, kebab};
#[cfg(test)]
use rules::{is_mount_gap, port_rule_id, rule_for};
#[cfg(test)]
use types::HELP_PORTING;
pub use types::SarifFinding;
pub use types::{
    FINGERPRINT_KEY, SARIF_SCHEMA_URL, SARIF_VERSION, SRCROOT, TOOL_INFORMATION_URI, TOOL_NAME,
};
pub use types::{SarifLevel, SarifRule};

#[cfg(test)]
use crate::app::StaleCitation;
#[cfg(test)]
use crate::changes::PortGrade;
#[cfg(test)]
use crate::completeness::CompletenessRow;
#[cfg(test)]
use crate::io::vimanam::HygieneFinding;
#[cfg(test)]
use crate::standalone::StandaloneReport;
#[cfg(test)]
use crate::type_mismatch::TypeMismatch;
#[cfg(test)]
use serde_json::json;

#[cfg(test)]
mod tests;
