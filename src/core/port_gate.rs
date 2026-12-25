//! Pure port-gate decisions.
//!
//! Mirrors `formal/NascaProofs/PortGate.lean`: delta classification and
//! relaxation flags, port-evidence and version-skew rules, failure priority,
//! and exit-code mapping. File/git I/O, report construction, manifest scope
//! validation, sidecar handling and SARIF output stay in `src/changes.rs`.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::core::fingerprint::{
    FingerprintDeltaClass, ModelDelta, ModelFingerprint, model_diff_fingerprints,
};

/// Port-profile exit code: structural fingerprint drift (changed delta, or an
/// added/missing delta not relaxed by `--allow-added`/`--allow-missing`).
pub const PORT_EXIT_DRIFT: i32 = 3;

/// Port-profile exit code: `evidence.json` missing on either side, or the
/// port's sidecar not supporting its contract ([`evidence_gap`]), and not
/// relaxed by `--skip-evidence`.
pub const PORT_EXIT_EVIDENCE_MISSING: i32 = 4;

/// Port-profile exit code: fingerprint version skew between sides and not
/// accepted by `--accept-fingerprint-skew X:Y`.
pub const PORT_EXIT_SKEW: i32 = 5;

/// Stable CI label for a Nasca process exit code. The port gate uses the three
/// distinct failure classes; usage and runtime errors retain their own labels.
#[must_use]
pub const fn exit_code_class(exit_code: i32) -> &'static str {
    match exit_code {
        0 => "pass",
        PORT_EXIT_DRIFT => "drift",
        PORT_EXIT_EVIDENCE_MISSING => "missing-evidence",
        PORT_EXIT_SKEW => "fingerprint-skew",
        2 => "usage",
        _ => "error",
    }
}

/// Per-delta grade in the port profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING-KEBAB-CASE")]
pub enum PortGrade {
    /// Structural field changed; always fails the port gate.
    PortDrift,
    /// Structural element only in the newer (port) fingerprint.
    PortAdded,
    /// Structural element only in the older (original) fingerprint.
    PortMissing,
    /// Evidence sidecar missing on a side, or a port contract element without
    /// supporting evidence.
    EvidenceMissing,
    /// Fingerprint versions differ between sides.
    FingerprintSkew,
    /// Operation excluded by a port brief manifest scope.
    OutOfScope,
}

impl PortGrade {
    /// Stable uppercase spelling used in human output and JSON.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PortDrift => "PORT-DRIFT",
            Self::PortAdded => "PORT-ADDED",
            Self::PortMissing => "PORT-MISSING",
            Self::EvidenceMissing => "EVIDENCE-MISSING",
            Self::FingerprintSkew => "FINGERPRINT-SKEW",
            Self::OutOfScope => "OUT-OF-SCOPE",
        }
    }
}

/// Failure class of the port profile gate, used for distinct exit codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortFailureClass {
    /// Unrelaxed structural fingerprint drift.
    StructuralDrift,
    /// Missing evidence sidecar on either side.
    MissingEvidence,
    /// Fingerprint version skew between sides.
    FingerprintSkew,
}

/// Version-pair scope accepted by `--accept-fingerprint-skew X:Y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FingerprintSkew {
    /// Older/from side fingerprint version.
    pub from: u32,
    /// Newer/to side fingerprint version.
    pub to: u32,
}

impl FingerprintSkew {
    /// Parse `X:Y` with positive integer versions.
    ///
    /// # Errors
    ///
    /// Returns a human message when the spelling is not exactly `X:Y` or a
    /// version is zero.
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut parts = value.split(':');
        let from = parts.next().unwrap_or("");
        let to = parts.next().unwrap_or("");
        if parts.next().is_some() || from.is_empty() || to.is_empty() {
            return Err(format!(
                "invalid fingerprint skew {value:?}: expected FROM:TO (for example 1:2)"
            ));
        }
        let parse = |part: &str| -> Result<u32, String> {
            let version: u32 = part
                .parse()
                .map_err(|_| format!("invalid fingerprint version {part:?} in {value:?}"))?;
            if version == 0 {
                return Err(format!(
                    "fingerprint versions in {value:?} must be positive integers"
                ));
            }
            Ok(version)
        };
        let from = parse(from)?;
        let to = parse(to)?;
        if from == to {
            return Err(format!(
                "invalid fingerprint skew {value:?}: versions must differ"
            ));
        }
        Ok(Self { from, to })
    }

    /// Whether this pair scopes the observed side versions.
    #[must_use]
    pub const fn matches(self, from: u32, to: u32) -> bool {
        self.from == from && self.to == to
    }
}

impl fmt::Display for FingerprintSkew {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.from, self.to)
    }
}

/// Relaxation flags for the port gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PortFlags {
    /// Permit added fingerprint deltas.
    pub allow_added: bool,
    /// Permit missing fingerprint deltas.
    pub allow_missing: bool,
    /// Downgrade missing evidence to a warning.
    pub skip_evidence: bool,
    /// Accept one exact fingerprint version pair.
    pub accept_skew: Option<FingerprintSkew>,
}

/// Classification decision for one fingerprint delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaDecision {
    /// Report grade for the delta.
    pub grade: PortGrade,
    /// Whether the active flags relax this delta.
    pub allowed: bool,
}

/// Classify one fingerprint delta class under the active relaxation flags.
#[must_use]
pub fn classify_delta(flags: PortFlags, class: FingerprintDeltaClass) -> DeltaDecision {
    match class {
        FingerprintDeltaClass::Added => DeltaDecision {
            grade: PortGrade::PortAdded,
            allowed: flags.allow_added,
        },
        FingerprintDeltaClass::Missing => DeltaDecision {
            grade: PortGrade::PortMissing,
            allowed: flags.allow_missing,
        },
        FingerprintDeltaClass::Changed => DeltaDecision {
            grade: PortGrade::PortDrift,
            allowed: false,
        },
    }
}

/// Whether missing evidence fails: yes unless `--skip-evidence` is active.
#[must_use]
pub const fn evidence_missing_fails(evidence_missing: bool, skip_evidence: bool) -> bool {
    evidence_missing && !skip_evidence
}

/// Whether the exact observed version pair is accepted by `--accept-fingerprint-skew`.
#[must_use]
pub fn skew_accepted(flags: PortFlags, from: u64, to: u64) -> bool {
    flags
        .accept_skew
        .is_some_and(|pair| u64::from(pair.from) == from && u64::from(pair.to) == to)
}

/// Whether version skew fails: versions differ and the exact pair is not accepted.
#[must_use]
pub fn skew_fails(flags: PortFlags, from: u64, to: u64) -> bool {
    from != to && !skew_accepted(flags, from, to)
}

/// Whether every delta is allowed under the active flags.
#[must_use]
pub fn deltas_allowed(flags: PortFlags, deltas: &[ModelDelta]) -> bool {
    deltas
        .iter()
        .all(|delta| classify_delta(flags, delta.class).allowed)
}

/// Failure priority: skew > missing evidence > structural drift.
#[must_use]
pub fn decide_failure(
    skew_failed: bool,
    evidence_missing_failed: bool,
    drift_failed: bool,
) -> Option<PortFailureClass> {
    if skew_failed {
        Some(PortFailureClass::FingerprintSkew)
    } else if evidence_missing_failed {
        Some(PortFailureClass::MissingEvidence)
    } else if drift_failed {
        Some(PortFailureClass::StructuralDrift)
    } else {
        None
    }
}

/// Map a failure class to its distinct process exit code.
#[must_use]
pub const fn exit_code_for_failure(failure: Option<PortFailureClass>) -> i32 {
    match failure {
        Some(PortFailureClass::StructuralDrift) => PORT_EXIT_DRIFT,
        Some(PortFailureClass::MissingEvidence) => PORT_EXIT_EVIDENCE_MISSING,
        Some(PortFailureClass::FingerprintSkew) => PORT_EXIT_SKEW,
        None => 0,
    }
}

/// Complete port-gate decision: winning failure class, exit code, and pass flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateDecision {
    /// Winning failure class when the gate failed.
    pub failure_class: Option<PortFailureClass>,
    /// Process exit code implied by the failure class.
    pub exit_code: i32,
    /// Whether the gate passed (exit code `0`).
    pub passed: bool,
}

/// Combine the three failure signals with priority skew > evidence > drift.
#[must_use]
pub fn decide_gate(
    skew_failed: bool,
    evidence_missing_failed: bool,
    drift_failed: bool,
) -> GateDecision {
    let failure_class = decide_failure(skew_failed, evidence_missing_failed, drift_failed);
    let exit_code = exit_code_for_failure(failure_class);
    GateDecision {
        failure_class,
        exit_code,
        passed: exit_code == 0,
    }
}

/// Abstract port gate over modelled fingerprints: pass iff no unrelaxed skew,
/// evidence or structural-drift failure remains.
#[must_use]
pub fn gate_pass(
    flags: PortFlags,
    from: &ModelFingerprint,
    to: &ModelFingerprint,
    evidence_missing: bool,
) -> bool {
    let skew_failed = skew_fails(flags, from.version, to.version);
    let evidence_failed = evidence_missing_fails(evidence_missing, flags.skip_evidence);
    let drift_failed = !deltas_allowed(flags, &model_diff_fingerprints(from, to));
    decide_gate(skew_failed, evidence_failed, drift_failed).passed
}

/// What the port's `evidence.json` says about its own contract (issue #186).
/// Elements are contract pointers in production and opaque ids in the model.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortEvidence<T> {
    /// The sidecar exists.
    pub present: bool,
    /// Contract elements in scope that need evidence.
    pub required: Vec<T>,
    /// Elements with an admissible, cited entry.
    pub covered: Vec<T>,
    /// Elements whose citation failed against the port's source, or `None`
    /// when no source was given and citations were not checked.
    pub stale: Option<Vec<T>>,
    /// Structural problems of the sidecar that are not about a required
    /// element: a missing or wrong document field, or another malformed entry
    /// in scope. A malformed entry for a required element does not cover it.
    pub malformed: Vec<T>,
}

/// Contract elements the sidecar does not support, in contract order.
#[must_use]
pub fn uncovered<T: Ord + Clone>(evidence: &PortEvidence<T>) -> Vec<T> {
    let covered: BTreeSet<&T> = evidence.covered.iter().collect();
    evidence
        .required
        .iter()
        .filter(|element| !covered.contains(element))
        .cloned()
        .collect()
}

/// Whether the port's evidence fails to support its contract: no sidecar, an
/// unsupported element, a checked citation that no longer verifies, or a
/// structural problem.
#[must_use]
pub fn evidence_gap<T: Ord + Clone>(evidence: &PortEvidence<T>) -> bool {
    !evidence.present
        || !uncovered(evidence).is_empty()
        || evidence
            .stale
            .as_ref()
            .is_some_and(|stale| !stale.is_empty())
        || !evidence.malformed.is_empty()
}

/// The port gate over the original's evidence presence and the port's
/// evidence content.
#[must_use]
pub fn port_gate_pass<T: Ord + Clone>(
    flags: PortFlags,
    from: &ModelFingerprint,
    to: &ModelFingerprint,
    original_present: bool,
    evidence: &PortEvidence<T>,
) -> bool {
    gate_pass(flags, from, to, !original_present || evidence_gap(evidence))
}
