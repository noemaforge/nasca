//! Pure file-format contract model mirroring
//! `formal/NascaProofs/FileContract.lean`, plus concrete serde schema,
//! lightweight JSON Schema validator, caption normalizer, structural/line/byte
//! diff engines, canonical fingerprinting, port gate, and brief renderers
//! (issue #223).
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! Like `crate::core::cli_contract`, it imports only the pure, in-memory
//! `crate::io::{pointer, sha256}` helpers.

mod brief;
mod captions;
mod fingerprint;
mod model;
mod normalize;
mod port_gate;
mod schema;
mod validate;

pub use self::brief::{
    FileArtifactBrief, FileBriefBundle, build_file_brief_bundle, render_file_brief_markdown,
    summarize_schema,
};
pub use self::captions::{
    CaptionCueDiff, CaptionDiffKind, CaptionParseError, SubtitleCue, diff_captions, parse_captions,
};
pub use self::fingerprint::{
    CanonicalNormalizePolicy, FILE_FINGERPRINT_VERSION, FileArtifactFingerprint,
    FileContractFingerprint, FileDelta, FileDeltaTarget, diff_file_fingerprints,
    file_contract_fingerprint, file_fingerprint_sha256, stable_str_id,
};
pub use self::model::{
    ModelArtifactSpec, ModelArtifactStatus, ModelFileContractSpec, ModelFileDelta,
    ModelFileDeltaTarget, ModelFileFormatKind, ModelFilePortEvidence, ModelFileViolationKind,
    ModelNormalizePolicy, ModelSubtitleCue, model_compare_artifact_status, model_count_file_class,
    model_diff_file_fingerprints, model_file_delta_allowed, model_file_deltas_allowed,
    model_file_drift_fails, model_file_evidence_gap, model_file_fingerprint, model_file_port_gate,
    model_file_uncovered, model_file_violation_allowed, model_file_violations_allowed,
    model_flip_file_violation,
};
pub use self::normalize::{
    ContentDiff, FileViolationKind, NormalizeError, NormalizedArtifact, diff_normalized_artifacts,
    normalize_artifact, remove_json_pointer, sort_json_keys,
};
pub use self::port_gate::{
    FileDocPortEvidence, file_doc_evidence_gap, file_doc_uncovered, file_port_gate,
    file_port_gate_from_docs,
};
pub use self::schema::{
    FILE_CONTRACT_VERSION, FileArtifactDoc, FileContractDoc, FileFormatKind, NormalizePolicy,
};
pub use self::validate::{SchemaViolation, validate_json_schema};
pub use crate::core::fingerprint::FingerprintDeltaClass;
pub use crate::core::port_gate::{
    FingerprintSkew, GateDecision, PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW,
    PortFailureClass, PortFlags, PortGrade,
};

#[cfg(test)]
mod tests;
