//! Pure file-format contract model mirroring
//! `formal/NascaProofs/FileContract.lean` (issue #223).
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.

mod model;

pub use self::model::{
    ModelArtifactSpec, ModelArtifactStatus, ModelFileContractSpec, ModelFileDelta,
    ModelFileDeltaTarget, ModelFileFormatKind, ModelFilePortEvidence, ModelFileViolationKind,
    ModelNormalizePolicy, ModelSubtitleCue, model_compare_artifact_status, model_count_file_class,
    model_diff_file_fingerprints, model_file_delta_allowed, model_file_deltas_allowed,
    model_file_drift_fails, model_file_evidence_gap, model_file_fingerprint, model_file_port_gate,
    model_file_uncovered, model_file_violation_allowed, model_file_violations_allowed,
    model_flip_file_violation,
};
