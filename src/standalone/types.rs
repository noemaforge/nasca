use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::spec_walk::walk_spec;

/// Options for [`run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandaloneOptions {
    /// Path to the assembled OpenAPI document (`openapi.yaml`).
    pub spec: PathBuf,
    /// Path to the assembled evidence sidecar (`evidence.json`).
    pub evidence: PathBuf,
    /// Checkout the citations are verified against.
    pub repo: PathBuf,
    /// Fail on stale citations, missing or orphaned evidence pointers, and a
    /// provenance commit mismatch with `HEAD`. Without it the report is
    /// printed and only an invalid evidence document fails the command.
    pub strict: bool,
}

/// Failure reading or parsing the inputs of a standalone verification.
#[derive(Debug)]
pub enum StandaloneError {
    /// Reading a file or the repository root failed.
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// `openapi.yaml` is not valid YAML.
    SpecYaml {
        /// Spec path.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
    /// `evidence.json` is not valid JSON.
    EvidenceJson {
        /// Evidence path.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
    /// The repository root cannot be used for citation confinement.
    RepoRoot {
        /// Repository root.
        path: PathBuf,
        /// Why it is unusable.
        message: String,
    },
}

impl fmt::Display for StandaloneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::SpecYaml { path, message } => {
                write!(f, "invalid OpenAPI YAML at {}: {message}", path.display())
            }
            Self::EvidenceJson { path, message } => {
                write!(f, "invalid evidence.json at {}: {message}", path.display())
            }
            Self::RepoRoot { path, message } => {
                write!(f, "invalid repository root {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for StandaloneError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Citation recorded in `evidence.json`: no snippet, by contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceCitation {
    /// Repository-relative cited file.
    pub file: String,
    /// First cited line (1-based, inclusive).
    pub start_line: u32,
    /// Last cited line (1-based, inclusive).
    pub end_line: u32,
}

/// One verified element recorded in `evidence.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceElement {
    /// Evidence grade spelling (`inferred`, `cited`, `static`, `observed:N`).
    pub evidence: String,
    /// Citation provenance, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
    /// Declared dependencies beyond the citation (issue #103): extra source
    /// spans the element's claim relies on. Empty for sidecars written before
    /// dependencies were tracked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<crate::core::dependency::Dependency>,
}

/// Provenance comparison between the sidecar and the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneProvenance {
    /// Commit recorded in `evidence.json` (empty commits become `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_commit: Option<String>,
    /// `HEAD` of the checkout, when it is a git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Whether the recorded commit equals `HEAD`; `None` when either side is
    /// unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches_head: Option<bool>,
    /// Nasca version that assembled the sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nasca_version: Option<String>,
    /// Assembly timestamp recorded in the sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
}

/// One cited element that no longer verifies against the working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneStale {
    /// Canonical RFC 6901 pointer.
    pub pointer: String,
    /// Element kind derived from the pointer (`operation`, `parameter`,
    /// `schemaProperty`, ...).
    pub element_kind: String,
    /// Recorded evidence grade.
    pub evidence: String,
    /// Failure reason: a [`crate::core::citation::DropReason`] spelling
    /// (`fileMissing`, `rangeInvalid`, `spanTooWide`, `anchorMismatch`), or
    /// `missingCitation` / `inadmissibleEvidence`.
    pub reason: String,
    /// Human-readable detail for the first failing rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Recorded citation, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
}

/// One runtime observation the standalone gate cannot reproduce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneObservedReset {
    /// Canonical RFC 6901 pointer.
    pub pointer: String,
    /// Element kind derived from the pointer.
    pub element_kind: String,
    /// Recorded grade (for example `observed:12`).
    pub previous_evidence: String,
    /// Grade retained by this gate when the citation still verifies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_evidence: Option<String>,
    /// Why the observation was not reproduced: `probeNotReproduced`,
    /// `staleCitation`, or `missingCitation`.
    pub reason: String,
}

/// Result of one standalone verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneReport {
    /// Always `standalone` (distinguishes this report from the workspace
    /// [`crate::app::VerifyResult`]).
    pub mode: String,
    /// OpenAPI document path as given.
    pub spec: PathBuf,
    /// Evidence sidecar path as given.
    pub evidence: PathBuf,
    /// Checkout the citations were verified against.
    pub repo: PathBuf,
    /// Whether `--strict` was requested.
    pub strict: bool,
    /// SHA-256 of the OpenAPI document bytes.
    pub spec_sha256: String,
    /// SHA-256 of the evidence sidecar bytes.
    pub evidence_sha256: String,
    /// Recorded commit versus checkout `HEAD`.
    pub provenance: StandaloneProvenance,
    /// Evidence entries examined.
    pub checked: usize,
    /// Entries that are neither stale nor orphaned.
    pub valid: usize,
    /// Cited elements that no longer verify.
    pub stale: Vec<StandaloneStale>,
    /// Spec elements with no evidence entry.
    pub missing_evidence: Vec<String>,
    /// Evidence entries that name no element of the spec.
    pub orphan_evidence: Vec<String>,
    /// Runtime observations that were reported and demoted.
    pub observed_resets: Vec<StandaloneObservedReset>,
    /// Structural problems in the sidecar (mirroring the published schema).
    pub evidence_errors: Vec<String>,
    /// Process exit code this report implies.
    pub exit_code: i32,
}

impl StandaloneReport {
    /// Whether every checked claim passed and no problem was reported.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.exit_code == 0
    }

    /// Whether the report lists any stale claim, coverage problem, or
    /// structural evidence error (regardless of the exit code).
    #[must_use]
    pub fn has_findings(&self) -> bool {
        !self.stale.is_empty()
            || !self.missing_evidence.is_empty()
            || !self.orphan_evidence.is_empty()
            || !self.evidence_errors.is_empty()
    }
}
/// One element an OpenAPI document expresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContractElement {
    /// Canonical pointer.
    pub(crate) pointer: String,
    /// Element kind (`operation`, `parameter`, `schemaProperty`, ...).
    pub(crate) kind: &'static str,
    /// Whether it must have evidence.
    pub(crate) required: bool,
}

/// Every element of an OpenAPI document that can have evidence, by pointer.
pub(crate) fn contract_elements(spec: &serde_yaml_ng::Value) -> Vec<ContractElement> {
    let walk = walk_spec(spec);
    walk.allowed
        .into_iter()
        .map(|(pointer, element)| ContractElement {
            required: walk.required.contains_key(&pointer),
            kind: element.label,
            pointer,
        })
        .collect()
}

/// Whether a contract's elements are supported by an evidence sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContractEvidence {
    /// Structural elements that need evidence, as sorted canonical pointers.
    pub required: Vec<String>,
    /// Required elements with an admissible entry that carries its citation.
    pub covered: Vec<String>,
}
