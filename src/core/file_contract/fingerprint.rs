//! Canonical structural fingerprinting and diffing for file-format contracts
//! (issue #223).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::model::{
    ModelArtifactSpec, ModelFileContractSpec, ModelFileDelta, ModelFileDeltaTarget,
    model_diff_file_fingerprints, model_file_fingerprint,
};
use super::normalize::sort_json_keys;
use super::schema::{FileArtifactDoc, FileContractDoc, FileFormatKind, NormalizePolicy};
use crate::core::fingerprint::FingerprintDeltaClass;
use crate::io::pointer::pointer_id;
use crate::io::sha256::sha256_hex;

/// Canonical version tag for [`FileContractFingerprint`].
pub const FILE_FINGERPRINT_VERSION: u64 = 1;

/// Canonicalized normalization policy stored inside a fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalNormalizePolicy {
    pub sort_keys: bool,
    pub normalize_newlines: bool,
    pub trim_trailing_whitespace: bool,
    pub strip_bom: bool,
    pub ignore_pointers: Vec<String>,
    pub timestamp_tolerance_ms: u64,
    pub redact_patterns: Vec<String>,
}

impl CanonicalNormalizePolicy {
    /// Canonicalize a concrete [`NormalizePolicy`].
    #[must_use]
    pub fn from_policy(policy: &NormalizePolicy) -> Self {
        Self {
            sort_keys: policy.sort_keys,
            normalize_newlines: policy.normalize_newlines,
            trim_trailing_whitespace: policy.trim_trailing_whitespace,
            strip_bom: policy.strip_bom,
            ignore_pointers: sorted_unique(&policy.ignore_pointers),
            timestamp_tolerance_ms: policy.timestamp_tolerance_ms,
            redact_patterns: sorted_unique(&policy.redact_patterns),
        }
    }
}

/// Canonical fingerprint of one file artifact (prose/citations stripped).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileArtifactFingerprint {
    /// Artifact ID.
    pub id: String,
    /// Relative path pattern.
    pub path_pattern: String,
    /// Declared format.
    pub format: FileFormatKind,
    /// Canonical normalization policy.
    pub normalize: CanonicalNormalizePolicy,
    /// Canonical SHA-256 hex digest of the inline JSON schema, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_sha256: Option<String>,
    /// Whether a golden fixture path is declared.
    pub has_golden: bool,
    /// Sorted unique required field names / pointers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_fields: Vec<String>,
}

impl FileArtifactFingerprint {
    /// Build a canonical artifact fingerprint from a [`FileArtifactDoc`].
    #[must_use]
    pub fn from_doc(doc: &FileArtifactDoc) -> Self {
        let schema_sha256 = doc.schema.as_ref().map(|schema| {
            let sorted = sort_json_keys(schema.clone());
            let canonical = serde_json::to_string(&sorted).unwrap_or_default();
            sha256_hex(canonical.as_bytes())
        });
        Self {
            id: doc.id.clone(),
            path_pattern: doc.path_pattern.clone(),
            format: doc.format,
            normalize: CanonicalNormalizePolicy::from_policy(&doc.normalize),
            schema_sha256,
            has_golden: doc.golden_path.is_some(),
            required_fields: sorted_unique(&doc.required_fields),
        }
    }

    /// Map to the abstract Lean-mirrored [`ModelArtifactSpec`].
    #[must_use]
    pub fn to_model(&self) -> ModelArtifactSpec {
        let art_id = stable_str_id(&self.id);
        let policy = NormalizePolicy {
            sort_keys: self.normalize.sort_keys,
            normalize_newlines: self.normalize.normalize_newlines,
            trim_trailing_whitespace: self.normalize.trim_trailing_whitespace,
            strip_bom: self.normalize.strip_bom,
            ignore_pointers: self.normalize.ignore_pointers.clone(),
            timestamp_tolerance_ms: self.normalize.timestamp_tolerance_ms,
            redact_patterns: self.normalize.redact_patterns.clone(),
        };
        ModelArtifactSpec {
            id: art_id,
            format: self.format.to_model(),
            policy: policy.to_model(stable_str_id),
            has_schema: self.schema_sha256.is_some(),
            has_golden: self.has_golden,
            required_fields: self
                .required_fields
                .iter()
                .map(|f| stable_str_id(f))
                .collect(),
        }
    }
}

/// Top-level canonical structural fingerprint of a [`FileContractDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContractFingerprint {
    /// Fingerprint version (currently [`FILE_FINGERPRINT_VERSION`]).
    pub version: u64,
    /// Artifacts sorted and deduplicated by `id`.
    pub artifacts: Vec<FileArtifactFingerprint>,
}

impl FileContractFingerprint {
    /// Convert to the canonicalized abstract Lean-mirrored spec via
    /// [`model_file_fingerprint`].
    #[must_use]
    pub fn to_model(&self) -> ModelFileContractSpec {
        let raw = ModelFileContractSpec {
            version: self.version,
            artifacts: self
                .artifacts
                .iter()
                .map(FileArtifactFingerprint::to_model)
                .collect(),
        };
        model_file_fingerprint(&raw)
    }
}

/// Target element identified by a concrete [`FileDelta`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileDeltaTarget {
    Artifact {
        id: String,
    },
    PathPattern {
        id: String,
        from: String,
        to: String,
    },
    Format {
        id: String,
        from: FileFormatKind,
        to: FileFormatKind,
    },
    NormalizePolicy {
        id: String,
    },
    Schema {
        id: String,
    },
    Golden {
        id: String,
    },
    RequiredField {
        id: String,
        field: String,
    },
}

/// One classified structural delta between two [`FileContractFingerprint`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDelta {
    /// Whether the element was added, missing, or changed.
    pub class: FingerprintDeltaClass,
    /// Affected structural target.
    pub target: FileDeltaTarget,
}

impl FileDelta {
    /// Map to the abstract Lean-mirrored [`ModelFileDelta`].
    #[must_use]
    pub fn to_model(&self) -> ModelFileDelta {
        let target = match &self.target {
            FileDeltaTarget::Artifact { id } => ModelFileDeltaTarget::Artifact(stable_str_id(id)),
            FileDeltaTarget::PathPattern { id, .. } => {
                ModelFileDeltaTarget::NormalizePolicy(stable_str_id(id))
            }
            FileDeltaTarget::Format { id, .. } => ModelFileDeltaTarget::Format(stable_str_id(id)),
            FileDeltaTarget::NormalizePolicy { id } => {
                ModelFileDeltaTarget::NormalizePolicy(stable_str_id(id))
            }
            FileDeltaTarget::Schema { id } => ModelFileDeltaTarget::Schema(stable_str_id(id)),
            FileDeltaTarget::Golden { id } => ModelFileDeltaTarget::Golden(stable_str_id(id)),
            FileDeltaTarget::RequiredField { id, field } => {
                ModelFileDeltaTarget::RequiredField(stable_str_id(id), stable_str_id(field))
            }
        };
        ModelFileDelta {
            delta_class: self.class,
            target,
        }
    }
}

/// Stable deterministic 64-bit identity for a contract identifier/pointer string.
#[must_use]
pub fn stable_str_id(value: &str) -> u64 {
    pointer_id(value)
}

/// Build the canonical structural fingerprint for a [`FileContractDoc`].
#[must_use]
pub fn file_contract_fingerprint(doc: &FileContractDoc) -> FileContractFingerprint {
    let mut by_id = BTreeMap::new();
    for artifact in &doc.artifacts {
        by_id
            .entry(artifact.id.clone())
            .or_insert_with(|| FileArtifactFingerprint::from_doc(artifact));
    }
    FileContractFingerprint {
        version: FILE_FINGERPRINT_VERSION,
        artifacts: by_id.into_values().collect(),
    }
}

/// Compute the lowercase hex SHA-256 digest of a [`FileContractFingerprint`].
#[must_use]
pub fn file_fingerprint_sha256(fp: &FileContractFingerprint) -> String {
    let canonical = serde_json::to_string(fp).unwrap_or_default();
    sha256_hex(canonical.as_bytes())
}

/// Diff two concrete [`FileContractFingerprint`]s deterministically.
///
/// Mirrors the classification rules of [`model_diff_file_fingerprints`] while
/// also detecting concrete schema-content, `path_pattern`, and `redact_patterns`
/// changes that collapse to opaque booleans/IDs in the abstract model.
#[must_use]
pub fn diff_file_fingerprints(
    from: &FileContractFingerprint,
    to: &FileContractFingerprint,
) -> Vec<FileDelta> {
    if from.artifacts == to.artifacts {
        return Vec::new();
    }
    let from_map: BTreeMap<&str, &FileArtifactFingerprint> =
        from.artifacts.iter().map(|a| (a.id.as_str(), a)).collect();
    let to_map: BTreeMap<&str, &FileArtifactFingerprint> =
        to.artifacts.iter().map(|a| (a.id.as_str(), a)).collect();

    let mut deltas = Vec::new();
    for art in &from.artifacts {
        if !to_map.contains_key(art.id.as_str()) {
            deltas.push(FileDelta {
                class: FingerprintDeltaClass::Missing,
                target: FileDeltaTarget::Artifact { id: art.id.clone() },
            });
        }
    }
    for art in &to.artifacts {
        if !from_map.contains_key(art.id.as_str()) {
            deltas.push(FileDelta {
                class: FingerprintDeltaClass::Added,
                target: FileDeltaTarget::Artifact { id: art.id.clone() },
            });
        }
    }
    for art in &from.artifacts {
        if let Some(other) = to_map.get(art.id.as_str()) {
            diff_artifact_fp(art, other, &mut deltas);
        }
    }
    // Keep model diff semantics covered as a consistency fallback.
    if deltas.is_empty()
        && !model_diff_file_fingerprints(&from.to_model(), &to.to_model()).is_empty()
    {
        deltas.push(FileDelta {
            class: FingerprintDeltaClass::Changed,
            target: FileDeltaTarget::Artifact { id: String::new() },
        });
    }
    deltas
}

fn diff_artifact_fp(
    from: &FileArtifactFingerprint,
    to: &FileArtifactFingerprint,
    out: &mut Vec<FileDelta>,
) {
    if from.path_pattern != to.path_pattern {
        out.push(FileDelta {
            class: FingerprintDeltaClass::Changed,
            target: FileDeltaTarget::PathPattern {
                id: from.id.clone(),
                from: from.path_pattern.clone(),
                to: to.path_pattern.clone(),
            },
        });
    }
    if from.format != to.format {
        out.push(FileDelta {
            class: FingerprintDeltaClass::Changed,
            target: FileDeltaTarget::Format {
                id: from.id.clone(),
                from: from.format,
                to: to.format,
            },
        });
    }
    if from.normalize != to.normalize {
        out.push(FileDelta {
            class: FingerprintDeltaClass::Changed,
            target: FileDeltaTarget::NormalizePolicy {
                id: from.id.clone(),
            },
        });
    }
    match (&from.schema_sha256, &to.schema_sha256) {
        (None, None) => {}
        (None, Some(_)) => out.push(FileDelta {
            class: FingerprintDeltaClass::Added,
            target: FileDeltaTarget::Schema {
                id: from.id.clone(),
            },
        }),
        (Some(_), None) => out.push(FileDelta {
            class: FingerprintDeltaClass::Missing,
            target: FileDeltaTarget::Schema {
                id: from.id.clone(),
            },
        }),
        (Some(a), Some(b)) if a != b => out.push(FileDelta {
            class: FingerprintDeltaClass::Changed,
            target: FileDeltaTarget::Schema {
                id: from.id.clone(),
            },
        }),
        (Some(_), Some(_)) => {}
    }
    if from.has_golden != to.has_golden {
        out.push(FileDelta {
            class: if to.has_golden {
                FingerprintDeltaClass::Added
            } else {
                FingerprintDeltaClass::Missing
            },
            target: FileDeltaTarget::Golden {
                id: from.id.clone(),
            },
        });
    }
    for field in &from.required_fields {
        if !to.required_fields.contains(field) {
            out.push(FileDelta {
                class: FingerprintDeltaClass::Missing,
                target: FileDeltaTarget::RequiredField {
                    id: from.id.clone(),
                    field: field.clone(),
                },
            });
        }
    }
    for field in &to.required_fields {
        if !from.required_fields.contains(field) {
            out.push(FileDelta {
                class: FingerprintDeltaClass::Added,
                target: FileDeltaTarget::RequiredField {
                    id: from.id.clone(),
                    field: field.clone(),
                },
            });
        }
    }
}

fn sorted_unique(items: &[String]) -> Vec<String> {
    let set: BTreeSet<&str> = items.iter().map(String::as_str).collect();
    set.into_iter().map(str::to_owned).collect()
}
