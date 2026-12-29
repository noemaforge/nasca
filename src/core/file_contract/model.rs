//! Rule-for-rule Rust mirror of `formal/NascaProofs/FileContract.lean`.

use crate::core::fingerprint::FingerprintDeltaClass;
use crate::core::port_gate::{
    GateDecision, PortFlags, classify_delta, decide_gate, evidence_missing_fails, skew_fails,
};

/// Supported file artifact formats for golden and structured contract checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelFileFormatKind {
    /// JSON document.
    Json,
    /// YAML document.
    Yaml,
    /// TOML document.
    Toml,
    /// SubRip subtitle cues (`.srt`).
    Srt,
    /// WebVTT subtitle cues (`.vtt`).
    Vtt,
    /// Line-oriented wire text.
    WireText,
    /// Opaque raw byte payload.
    RawBytes,
}

/// Deterministic normalization policy applied before comparing file artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelNormalizePolicy {
    /// Sort structured object keys canonically before comparison.
    pub sort_keys: bool,
    /// Normalize `\r\n` / `\r` line endings to `\n`.
    pub normalize_newlines: bool,
    /// Trim trailing horizontal whitespace on each line.
    pub trim_trailing_whitespace: bool,
    /// Strip a leading UTF-8 BOM if present.
    pub strip_bom: bool,
    /// Opaque IDs of JSON/YAML/TOML paths ignored during comparison.
    pub ignore_path_ids: Vec<u64>,
    /// Allowed per-endpoint subtitle timestamp drift in milliseconds.
    pub timestamp_tolerance_ms: u64,
}

/// Specification of one file artifact in a file-format contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelArtifactSpec {
    /// Opaque artifact identity.
    pub id: u64,
    /// Declared file format.
    pub format: ModelFileFormatKind,
    /// Normalization policy applied to this artifact.
    pub policy: ModelNormalizePolicy,
    /// Whether this artifact has an attached structural schema.
    pub has_schema: bool,
    /// Whether this artifact has an attached golden snapshot.
    pub has_golden: bool,
    /// Opaque IDs of required structured fields.
    pub required_fields: Vec<u64>,
}

/// Top-level file-format contract specification (and canonical fingerprint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFileContractSpec {
    /// Fingerprint schema version.
    pub version: u64,
    /// Declared file artifacts.
    pub artifacts: Vec<ModelArtifactSpec>,
}

/// Target element identified by a file-format structural delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelFileDeltaTarget {
    /// Whole artifact added, missing, or ordering-only fallback (`0`).
    Artifact(u64),
    /// Artifact format changed.
    Format(u64),
    /// Artifact normalization policy changed.
    NormalizePolicy(u64),
    /// Artifact schema presence changed.
    Schema(u64),
    /// Artifact golden snapshot presence changed.
    Golden(u64),
    /// Required field `(artifact_id, field_id)` added, missing, or fallback (`0`).
    RequiredField(u64, u64),
}

/// One structural delta between two file-format contract fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFileDelta {
    /// Whether the element was added, missing, or changed.
    pub delta_class: FingerprintDeltaClass,
    /// Which structural element changed.
    pub target: ModelFileDeltaTarget,
}

/// Violation kinds emitted when verifying or differentially comparing
/// structured/golden file artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelFileViolationKind {
    /// Artifact existed on original side but was missing on ported side.
    MissingFile,
    /// Artifact did not exist on original side but appeared on ported side.
    ExtraFile,
    /// Artifact failed structured/subtitle parsing.
    ParseError,
    /// Artifact violated its declared schema.
    SchemaViolation,
    /// Normalized artifact content digest differed.
    ContentDrift,
    /// Subtitle cue lists differed in length.
    CueCountMismatch,
    /// Aligned subtitle cue start or end timestamp exceeded tolerance.
    CueTimestampDrift,
    /// Aligned subtitle cue normalized text digest differed.
    CueTextDrift,
}

/// One normalized subtitle cue (SRT/VTT) with start/end timestamps in ms
/// and a canonicalized text digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModelSubtitleCue {
    /// Cue start timestamp in milliseconds.
    pub start_ms: u64,
    /// Cue end timestamp in milliseconds.
    pub end_ms: u64,
    /// Opaque canonical text digest.
    pub text_hash: u64,
}

/// Normalized status snapshot of an observed file artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelArtifactStatus {
    /// Whether the artifact file exists.
    pub present: bool,
    /// Whether the artifact parsed successfully.
    pub parse_ok: bool,
    /// Whether the artifact satisfied its schema (or had none).
    pub schema_ok: bool,
    /// Opaque digest of normalized content.
    pub content_hash: u64,
    /// Optional normalized subtitle cues for SRT/VTT artifacts.
    pub cues: Option<Vec<ModelSubtitleCue>>,
}

/// Evidence summary for a file-format contract port: required element IDs,
/// covered IDs, and stale citations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelFilePortEvidence {
    /// Contract elements requiring evidence.
    pub required: Vec<u64>,
    /// Contract elements covered by admissible evidence.
    pub covered: Vec<u64>,
    /// Citations that failed source verification.
    pub stale: Vec<u64>,
}

fn insert_nat_unique(acc: &mut Vec<u64>, x: u64) {
    let mut index = 0;
    while index < acc.len() {
        if x < acc[index] {
            acc.insert(index, x);
            return;
        }
        if acc[index] == x {
            return;
        }
        index += 1;
    }
    acc.push(x);
}

fn canonical_nat_list(xs: &[u64]) -> Vec<u64> {
    let mut acc = Vec::new();
    for &x in xs {
        insert_nat_unique(&mut acc, x);
    }
    acc
}

fn canonical_policy(policy: &ModelNormalizePolicy) -> ModelNormalizePolicy {
    ModelNormalizePolicy {
        sort_keys: policy.sort_keys,
        normalize_newlines: policy.normalize_newlines,
        trim_trailing_whitespace: policy.trim_trailing_whitespace,
        strip_bom: policy.strip_bom,
        ignore_path_ids: canonical_nat_list(&policy.ignore_path_ids),
        timestamp_tolerance_ms: policy.timestamp_tolerance_ms,
    }
}

fn canonical_artifact(art: &ModelArtifactSpec) -> ModelArtifactSpec {
    ModelArtifactSpec {
        id: art.id,
        format: art.format,
        policy: canonical_policy(&art.policy),
        has_schema: art.has_schema,
        has_golden: art.has_golden,
        required_fields: canonical_nat_list(&art.required_fields),
    }
}

fn insert_artifact(acc: &mut Vec<ModelArtifactSpec>, item: ModelArtifactSpec) {
    let mut index = 0;
    while index < acc.len() {
        if item.id < acc[index].id {
            acc.insert(index, item);
            return;
        }
        if acc[index].id == item.id {
            // Keep existing (earlier) entry on duplicate id.
            return;
        }
        index += 1;
    }
    acc.push(item);
}

fn canonical_artifacts(artifacts: &[ModelArtifactSpec]) -> Vec<ModelArtifactSpec> {
    let mut acc = Vec::new();
    for art in artifacts {
        insert_artifact(&mut acc, canonical_artifact(art));
    }
    acc
}

/// Build the canonical structural fingerprint of a file-format contract.
///
/// Mirrors `modelFileFingerprint` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_fingerprint(spec: &ModelFileContractSpec) -> ModelFileContractSpec {
    ModelFileContractSpec {
        version: spec.version,
        artifacts: canonical_artifacts(&spec.artifacts),
    }
}

fn has_artifact_id(id: u64, artifacts: &[ModelArtifactSpec]) -> bool {
    artifacts.iter().any(|a| a.id == id)
}

fn find_artifact_by_id(id: u64, artifacts: &[ModelArtifactSpec]) -> Option<&ModelArtifactSpec> {
    artifacts.iter().find(|a| a.id == id)
}

fn diff_presence_flag(
    target: ModelFileDeltaTarget,
    from_flag: bool,
    to_flag: bool,
    out: &mut Vec<ModelFileDelta>,
) {
    if from_flag != to_flag {
        out.push(ModelFileDelta {
            delta_class: if to_flag {
                FingerprintDeltaClass::Added
            } else {
                FingerprintDeltaClass::Missing
            },
            target,
        });
    }
}

fn diff_required_fields(
    artifact_id: u64,
    from_fields: &[u64],
    to_fields: &[u64],
    out: &mut Vec<ModelFileDelta>,
) {
    if from_fields == to_fields {
        return;
    }
    let start_len = out.len();
    for &f in from_fields {
        if !to_fields.contains(&f) {
            out.push(ModelFileDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: ModelFileDeltaTarget::RequiredField(artifact_id, f),
            });
        }
    }
    for &f in to_fields {
        if !from_fields.contains(&f) {
            out.push(ModelFileDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: ModelFileDeltaTarget::RequiredField(artifact_id, f),
            });
        }
    }
    if out.len() == start_len {
        out.push(ModelFileDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelFileDeltaTarget::RequiredField(artifact_id, 0),
        });
    }
}

fn diff_artifact(
    from_art: &ModelArtifactSpec,
    to_art: &ModelArtifactSpec,
    out: &mut Vec<ModelFileDelta>,
) {
    if from_art.format != to_art.format {
        out.push(ModelFileDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelFileDeltaTarget::Format(from_art.id),
        });
    }
    if from_art.policy != to_art.policy {
        out.push(ModelFileDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelFileDeltaTarget::NormalizePolicy(from_art.id),
        });
    }
    diff_presence_flag(
        ModelFileDeltaTarget::Schema(from_art.id),
        from_art.has_schema,
        to_art.has_schema,
        out,
    );
    diff_presence_flag(
        ModelFileDeltaTarget::Golden(from_art.id),
        from_art.has_golden,
        to_art.has_golden,
        out,
    );
    diff_required_fields(
        from_art.id,
        &from_art.required_fields,
        &to_art.required_fields,
        out,
    );
}

/// Diff two file-format contract fingerprints deterministically into
/// classified deltas.
///
/// Mirrors `modelDiffFileFingerprints` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_diff_file_fingerprints(
    from: &ModelFileContractSpec,
    to: &ModelFileContractSpec,
) -> Vec<ModelFileDelta> {
    if from.artifacts == to.artifacts {
        return Vec::new();
    }
    let mut deltas = Vec::new();
    for art in &from.artifacts {
        if !has_artifact_id(art.id, &to.artifacts) {
            deltas.push(ModelFileDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: ModelFileDeltaTarget::Artifact(art.id),
            });
        }
    }
    for art in &to.artifacts {
        if !has_artifact_id(art.id, &from.artifacts) {
            deltas.push(ModelFileDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: ModelFileDeltaTarget::Artifact(art.id),
            });
        }
    }
    for art in &from.artifacts {
        if let Some(candidate) = find_artifact_by_id(art.id, &to.artifacts) {
            diff_artifact(art, candidate, &mut deltas);
        }
    }
    if deltas.is_empty() {
        deltas.push(ModelFileDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: ModelFileDeltaTarget::Artifact(0),
        });
    }
    deltas
}

/// Count file deltas of a given [`FingerprintDeltaClass`].
///
/// Mirrors `countFileClass` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_count_file_class(
    delta_class: FingerprintDeltaClass,
    deltas: &[ModelFileDelta],
) -> usize {
    deltas
        .iter()
        .filter(|delta| delta.delta_class == delta_class)
        .count()
}

fn within_tolerance(tolerance_ms: u64, a: u64, b: u64) -> bool {
    a.abs_diff(b) <= tolerance_ms
}

fn compare_cue(
    tolerance_ms: u64,
    orig: ModelSubtitleCue,
    port: ModelSubtitleCue,
    out: &mut Vec<ModelFileViolationKind>,
) {
    if !within_tolerance(tolerance_ms, orig.start_ms, port.start_ms)
        || !within_tolerance(tolerance_ms, orig.end_ms, port.end_ms)
    {
        out.push(ModelFileViolationKind::CueTimestampDrift);
    }
    if orig.text_hash != port.text_hash {
        out.push(ModelFileViolationKind::CueTextDrift);
    }
}

fn compare_cue_lists(
    tolerance_ms: u64,
    orig: &[ModelSubtitleCue],
    port: &[ModelSubtitleCue],
    out: &mut Vec<ModelFileViolationKind>,
) {
    let shared = orig.len().min(port.len());
    for i in 0..shared {
        compare_cue(tolerance_ms, orig[i], port[i], out);
    }
    if orig.len() != port.len() {
        out.push(ModelFileViolationKind::CueCountMismatch);
    }
}

/// Swap directional `MissingFile` / `ExtraFile` violations while keeping all
/// symmetric violation kinds unchanged.
///
/// Mirrors `flipFileViolation` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_flip_file_violation(violation: ModelFileViolationKind) -> ModelFileViolationKind {
    match violation {
        ModelFileViolationKind::MissingFile => ModelFileViolationKind::ExtraFile,
        ModelFileViolationKind::ExtraFile => ModelFileViolationKind::MissingFile,
        other => other,
    }
}

/// Compare observed original and ported artifact statuses under `policy`,
/// returning all detected violations (empty means normalized match).
///
/// Mirrors `modelCompareArtifactStatus` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_compare_artifact_status(
    policy: &ModelNormalizePolicy,
    orig: &ModelArtifactStatus,
    port: &ModelArtifactStatus,
) -> Vec<ModelFileViolationKind> {
    match (orig.present, port.present) {
        (false, false) => Vec::new(),
        (true, false) => vec![ModelFileViolationKind::MissingFile],
        (false, true) => vec![ModelFileViolationKind::ExtraFile],
        (true, true) => {
            let mut violations = Vec::new();
            let both_parsed = orig.parse_ok && port.parse_ok;
            if !both_parsed {
                violations.push(ModelFileViolationKind::ParseError);
            }
            if !(orig.schema_ok && port.schema_ok) {
                violations.push(ModelFileViolationKind::SchemaViolation);
            }
            if both_parsed {
                match (&orig.cues, &port.cues) {
                    (Some(oc), Some(pc)) => {
                        compare_cue_lists(policy.timestamp_tolerance_ms, oc, pc, &mut violations);
                    }
                    (None, None) => {
                        if orig.content_hash != port.content_hash {
                            violations.push(ModelFileViolationKind::ContentDrift);
                        }
                    }
                    _ => violations.push(ModelFileViolationKind::ContentDrift),
                }
            }
            violations
        }
    }
}

/// Whether a single file-contract delta is allowed under `flags`.
///
/// Mirrors `fileDeltaAllowed` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_delta_allowed(flags: PortFlags, delta: &ModelFileDelta) -> bool {
    classify_delta(flags, delta.delta_class).allowed
}

/// Whether every file-contract delta is allowed under `flags`.
///
/// Mirrors `fileDeltasAllowed` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_deltas_allowed(flags: PortFlags, deltas: &[ModelFileDelta]) -> bool {
    deltas
        .iter()
        .all(|delta| model_file_delta_allowed(flags, delta))
}

/// Whether a single file violation is allowed under `flags`.
///
/// Mirrors `fileViolationAllowed` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_violation_allowed(flags: PortFlags, violation: ModelFileViolationKind) -> bool {
    match violation {
        ModelFileViolationKind::ExtraFile => flags.allow_added,
        ModelFileViolationKind::MissingFile => flags.allow_missing,
        _ => false,
    }
}

/// Whether every file violation is allowed under `flags`.
///
/// Mirrors `fileViolationsAllowed` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_violations_allowed(
    flags: PortFlags,
    violations: &[ModelFileViolationKind],
) -> bool {
    violations
        .iter()
        .all(|&v| model_file_violation_allowed(flags, v))
}

/// Whether structural, golden, or schema drift fails under `flags`.
///
/// Mirrors `fileDriftFails` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_drift_fails(
    flags: PortFlags,
    from: &ModelFileContractSpec,
    to: &ModelFileContractSpec,
    violations: &[ModelFileViolationKind],
) -> bool {
    !model_file_deltas_allowed(flags, &model_diff_file_fingerprints(from, to))
        || !model_file_violations_allowed(flags, violations)
}

/// Required file-contract elements not present in `evidence.covered`.
///
/// Mirrors `fileUncovered` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_uncovered(evidence: &ModelFilePortEvidence) -> Vec<u64> {
    evidence
        .required
        .iter()
        .copied()
        .filter(|element| !evidence.covered.contains(element))
        .collect()
}

/// Whether file-contract evidence is absent or fails to support the contract.
///
/// Mirrors `fileEvidenceGap` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_evidence_gap(evidence: Option<&ModelFilePortEvidence>) -> bool {
    match evidence {
        None => true,
        Some(ev) => !model_file_uncovered(ev).is_empty() || !ev.stale.is_empty(),
    }
}

/// Evaluate the file-format port gate under `flags`, enforcing precedence
/// `version skew (5) > missing/stale evidence (4) > structural/golden/schema drift (3) > pass (0)`.
///
/// Mirrors `modelFilePortGate` in `formal/NascaProofs/FileContract.lean`.
#[must_use]
pub fn model_file_port_gate(
    flags: PortFlags,
    from: &ModelFileContractSpec,
    to: &ModelFileContractSpec,
    evidence: Option<&ModelFilePortEvidence>,
    violations: &[ModelFileViolationKind],
) -> GateDecision {
    let skew_failed = skew_fails(flags, from.version, to.version);
    let evidence_failed =
        evidence_missing_fails(model_file_evidence_gap(evidence), flags.skip_evidence);
    let drift_failed = model_file_drift_fails(flags, from, to, violations);
    decide_gate(skew_failed, evidence_failed, drift_failed)
}
