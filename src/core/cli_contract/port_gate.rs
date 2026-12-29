//! CLI port-gate decision core mirroring
//! `formal/NascaProofs/CliPortGate.lean`, plus concrete helpers over
//! [`CliContractFingerprint`] and [`CliContractDoc`].
//!
//! Reuses [`PortFlags`], [`GateDecision`], [`classify_delta`],
//! [`evidence_missing_fails`], [`skew_fails`], and [`decide_gate`] from
//! [`crate::core::port_gate`].

use serde::{Deserialize, Serialize};

use crate::core::fingerprint::FingerprintDeltaClass;
use crate::core::port_gate::{
    GateDecision, PortFlags, classify_delta, decide_gate, evidence_missing_fails, skew_fails,
};

use super::fingerprint::{
    CliContractFingerprint, CliDelta, CliFingerprint, cli_contract_fingerprint,
    diff_cli_contract_fingerprints, model_diff_cli_fingerprints,
};
use super::schema::CliContractDoc;

// ---------------------------------------------------------------------------
// Abstract model mirror (`formal/NascaProofs/CliPortGate.lean`)
// ---------------------------------------------------------------------------

/// Evidence summary for an abstract CLI port: required contract elements,
/// covered elements, and stale citations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CliPortEvidence {
    pub required: Vec<u64>,
    pub covered: Vec<u64>,
    pub stale: Vec<u64>,
}

/// Scope an abstract CLI fingerprint to the commands whose `path` is in
/// `scope`; `None` retains the full fingerprint.
#[must_use]
pub fn model_scope_cli_fingerprint(
    scope: Option<&[Vec<u64>]>,
    fp: &CliFingerprint,
) -> CliFingerprint {
    match scope {
        None => fp.clone(),
        Some(paths) => CliFingerprint {
            version: fp.version,
            name: fp.name,
            commands: fp
                .commands
                .iter()
                .filter(|cmd| paths.contains(&cmd.path))
                .cloned()
                .collect(),
            config: fp.config.clone(),
        },
    }
}

/// Whether a single abstract CLI delta is allowed under the active relaxation
/// flags.
#[must_use]
pub fn model_cli_delta_allowed(flags: PortFlags, delta: &CliDelta) -> bool {
    classify_delta(flags, delta.delta_class).allowed
}

/// Whether every abstract CLI delta is allowed under the active relaxation
/// flags.
#[must_use]
pub fn model_cli_deltas_allowed(flags: PortFlags, deltas: &[CliDelta]) -> bool {
    deltas
        .iter()
        .all(|delta| model_cli_delta_allowed(flags, delta))
}

/// Whether abstract CLI structural drift fails under `flags`.
#[must_use]
pub fn model_cli_drift_fails(flags: PortFlags, from: &CliFingerprint, to: &CliFingerprint) -> bool {
    !model_cli_deltas_allowed(flags, &model_diff_cli_fingerprints(from, to))
}

/// Required abstract CLI elements not present in `evidence.covered`.
#[must_use]
pub fn model_cli_uncovered(evidence: &CliPortEvidence) -> Vec<u64> {
    evidence
        .required
        .iter()
        .copied()
        .filter(|element| !evidence.covered.contains(element))
        .collect()
}

/// Whether abstract CLI evidence is absent or fails to support the contract.
#[must_use]
pub fn model_cli_evidence_gap(evidence: Option<&CliPortEvidence>) -> bool {
    match evidence {
        None => true,
        Some(ev) => !model_cli_uncovered(ev).is_empty() || !ev.stale.is_empty(),
    }
}

/// Evaluate the abstract CLI port gate under `flags` and optional command-path
/// `scope`, returning the full [`GateDecision`] (`failure_class`, `exit_code`,
/// `passed`).
#[must_use]
pub fn model_cli_port_gate_pass(
    flags: PortFlags,
    scope: Option<&[Vec<u64>]>,
    from: &CliFingerprint,
    to: &CliFingerprint,
    evidence: Option<&CliPortEvidence>,
) -> GateDecision {
    let scoped_from = model_scope_cli_fingerprint(scope, from);
    let scoped_to = model_scope_cli_fingerprint(scope, to);
    let skew_failed = skew_fails(flags, scoped_from.version, scoped_to.version);
    let evidence_failed =
        evidence_missing_fails(model_cli_evidence_gap(evidence), flags.skip_evidence);
    let drift_failed = model_cli_drift_fails(flags, &scoped_from, &scoped_to);
    decide_gate(skew_failed, evidence_failed, drift_failed)
}

/// Count abstract CLI deltas of a given [`FingerprintDeltaClass`].
#[must_use]
pub fn model_count_cli_class(delta_class: FingerprintDeltaClass, deltas: &[CliDelta]) -> usize {
    deltas
        .iter()
        .filter(|delta| delta.delta_class == delta_class)
        .count()
}

// ---------------------------------------------------------------------------
// Concrete CliContractDoc / CliContractFingerprint gate helpers
// ---------------------------------------------------------------------------

/// Evidence summary for a concrete CLI contract port.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CliDocPortEvidence {
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub covered: Vec<String>,
    #[serde(default)]
    pub stale: Vec<String>,
}

/// Scope a concrete [`CliContractFingerprint`] to commands whose `path` is in
/// `scope`; `None` retains the full fingerprint.
#[must_use]
pub fn scope_cli_contract_fingerprint(
    scope: Option<&[Vec<String>]>,
    fp: &CliContractFingerprint,
) -> CliContractFingerprint {
    match scope {
        None => fp.clone(),
        Some(paths) => CliContractFingerprint {
            version: fp.version,
            name: fp.name.clone(),
            commands: fp
                .commands
                .iter()
                .filter(|cmd| paths.contains(&cmd.path))
                .cloned()
                .collect(),
            config: fp.config.clone(),
        },
    }
}

/// Required concrete CLI elements not present in `evidence.covered`.
#[must_use]
pub fn cli_doc_uncovered(evidence: &CliDocPortEvidence) -> Vec<String> {
    evidence
        .required
        .iter()
        .filter(|element| !evidence.covered.contains(element))
        .cloned()
        .collect()
}

/// Whether concrete CLI evidence is absent or fails to support the contract.
#[must_use]
pub fn cli_doc_evidence_gap(evidence: Option<&CliDocPortEvidence>) -> bool {
    match evidence {
        None => true,
        Some(ev) => !cli_doc_uncovered(ev).is_empty() || !ev.stale.is_empty(),
    }
}

/// Evaluate the CLI port gate over two concrete [`CliContractFingerprint`]s.
///
/// Enforces failure priority `skew (5) > missing evidence (4) > drift (3)` and
/// returns exit code `0` when the gate passes.
#[must_use]
pub fn cli_doc_port_gate(
    flags: PortFlags,
    scope: Option<&[Vec<String>]>,
    from: &CliContractFingerprint,
    to: &CliContractFingerprint,
    evidence: Option<&CliDocPortEvidence>,
) -> GateDecision {
    let scoped_from = scope_cli_contract_fingerprint(scope, from);
    let scoped_to = scope_cli_contract_fingerprint(scope, to);
    let skew_failed = skew_fails(flags, scoped_from.version, scoped_to.version);
    let evidence_failed =
        evidence_missing_fails(cli_doc_evidence_gap(evidence), flags.skip_evidence);
    let drift_failed = !diff_cli_contract_fingerprints(&scoped_from, &scoped_to)
        .iter()
        .all(|delta| classify_delta(flags, delta.class).allowed);
    decide_gate(skew_failed, evidence_failed, drift_failed)
}

/// Convenience wrapper evaluating the CLI port gate directly from two concrete
/// [`CliContractDoc`] documents.
#[must_use]
pub fn cli_doc_port_gate_from_docs(
    flags: PortFlags,
    scope: Option<&[Vec<String>]>,
    from: &CliContractDoc,
    to: &CliContractDoc,
    evidence: Option<&CliDocPortEvidence>,
) -> GateDecision {
    let from_fp = cli_contract_fingerprint(from);
    let to_fp = cli_contract_fingerprint(to);
    cli_doc_port_gate(flags, scope, &from_fp, &to_fp, evidence)
}
