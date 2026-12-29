//! Concrete file-format port gate delegating policy precedence to
//! [`model_file_port_gate`] and [`crate::core::port_gate`] (issue #223).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::fingerprint::{
    FileContractFingerprint, FileDelta, diff_file_fingerprints, file_contract_fingerprint,
    stable_str_id,
};
use super::model::{ModelFilePortEvidence, ModelFileViolationKind, model_file_port_gate};
use super::normalize::FileViolationKind;
use super::schema::FileContractDoc;
use crate::core::port_gate::{
    GateDecision, PortFlags, classify_delta, decide_gate, evidence_missing_fails, skew_fails,
};

/// Evidence summary for a concrete [`FileContractDoc`] port check.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileDocPortEvidence {
    /// Artifact IDs requiring evidence.
    #[serde(default)]
    pub required: Vec<String>,
    /// Artifact IDs backed by admissible verified evidence.
    #[serde(default)]
    pub covered: Vec<String>,
    /// Artifact IDs or citations that failed source verification.
    #[serde(default)]
    pub stale: Vec<String>,
}

impl FileDocPortEvidence {
    /// Convert to the abstract Lean-mirrored [`ModelFilePortEvidence`].
    #[must_use]
    pub fn to_model(&self) -> ModelFilePortEvidence {
        ModelFilePortEvidence {
            required: self.required.iter().map(|s| stable_str_id(s)).collect(),
            covered: self.covered.iter().map(|s| stable_str_id(s)).collect(),
            stale: self.stale.iter().map(|s| stable_str_id(s)).collect(),
        }
    }
}

/// Required artifact IDs not present in `evidence.covered`.
#[must_use]
pub fn file_doc_uncovered(evidence: &FileDocPortEvidence) -> Vec<String> {
    let covered: BTreeSet<&str> = evidence.covered.iter().map(String::as_str).collect();
    evidence
        .required
        .iter()
        .filter(|id| !covered.contains(id.as_str()))
        .cloned()
        .collect()
}

/// Whether concrete file-contract evidence is absent or has uncovered/stale items.
#[must_use]
pub fn file_doc_evidence_gap(evidence: Option<&FileDocPortEvidence>) -> bool {
    match evidence {
        None => true,
        Some(ev) => !file_doc_uncovered(ev).is_empty() || !ev.stale.is_empty(),
    }
}

/// Evaluate the file-format port gate on two canonical fingerprints.
///
/// Enforces precedence `version skew (5) > missing/stale evidence (4) >
/// structural/golden/schema drift (3) > pass (0)`.
#[must_use]
pub fn file_port_gate(
    flags: PortFlags,
    from: &FileContractFingerprint,
    to: &FileContractFingerprint,
    evidence: Option<&FileDocPortEvidence>,
    violations: &[FileViolationKind],
) -> GateDecision {
    let model_ev = evidence.map(FileDocPortEvidence::to_model);
    let model_violations: Vec<ModelFileViolationKind> =
        violations.iter().map(|v| v.to_model()).collect();
    let model_decision = model_file_port_gate(
        flags,
        &from.to_model(),
        &to.to_model(),
        model_ev.as_ref(),
        &model_violations,
    );

    // Concrete deltas catch schema-body / path_pattern / redact_patterns edits
    // that share the same opaque booleans in the abstract model.
    let concrete_deltas: Vec<FileDelta> = diff_file_fingerprints(from, to);
    let concrete_deltas_failed = concrete_deltas
        .iter()
        .any(|d| !classify_delta(flags, d.class).allowed);
    if !concrete_deltas_failed {
        return model_decision;
    }

    let skew_failed = skew_fails(flags, from.version, to.version);
    let evidence_failed =
        evidence_missing_fails(file_doc_evidence_gap(evidence), flags.skip_evidence);
    decide_gate(skew_failed, evidence_failed, true)
}

/// Convenience wrapper computing canonical fingerprints directly from docs.
#[must_use]
pub fn file_port_gate_from_docs(
    flags: PortFlags,
    from: &FileContractDoc,
    to: &FileContractDoc,
    evidence: Option<&FileDocPortEvidence>,
    violations: &[FileViolationKind],
) -> GateDecision {
    let from_fp = file_contract_fingerprint(from);
    let to_fp = file_contract_fingerprint(to);
    file_port_gate(flags, &from_fp, &to_fp, evidence, violations)
}
