use std::collections::BTreeMap;

use super::diff::{
    anchored_schema_renames, plan_schema_deltas, ref_change_follows_rename, rename_hint_for_added,
    rename_hint_for_removed,
};
use super::types::FingerprintDeltaClass;

// ---------------------------------------------------------------------------
// Pure abstract model mirrors (`formal/NascaProofs/Fingerprint.lean`)
// ---------------------------------------------------------------------------
//
// The Lean model works over opaque natural-number field, value, operation and
// schema identities; raw OpenAPI JSON/YAML strings, pointers, canonical media
// types, SHA-256 hashing and recursion caps stay in the extraction functions
// above. These pure helpers mirror the Lean definitions rule-for-rule and are
// replayed by the differential oracle.

/// Number of canonical structural field slots (0..38) in the abstract model.
pub const MODEL_STRUCTURAL_FIELD_COUNT: u64 = 39;
/// First prose field id in the abstract model.
pub const MODEL_PROSE_FIELD_START: u64 = 39;
/// One past the last prose field id in the abstract model.
pub const MODEL_PROSE_FIELD_END: u64 = 49;

/// Whether an opaque field id is structural in the canonical split.
#[must_use]
pub const fn model_is_structural_field(field: u64) -> bool {
    field < MODEL_STRUCTURAL_FIELD_COUNT
}

/// Whether an opaque field id is prose in the canonical split.
#[must_use]
pub const fn model_is_prose_field(field: u64) -> bool {
    field >= MODEL_PROSE_FIELD_START && field < MODEL_PROSE_FIELD_END
}

/// First value for an opaque field id in an abstract shape.
#[must_use]
pub fn model_field_value(field: u64, shape: &[(u64, u64)]) -> Option<u64> {
    shape
        .iter()
        .find_map(|(key, value)| (*key == field).then_some(*value))
}

/// Canonical structural view of an abstract shape: one slot per structural
/// field in fixed order, prose and unknown fields ignored.
#[must_use]
pub fn model_canonical_shape(shape: &[(u64, u64)]) -> Vec<Option<u64>> {
    (0..MODEL_STRUCTURAL_FIELD_COUNT)
        .map(|field| model_field_value(field, shape))
        .collect()
}

/// Abstract operation before canonicalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOperation {
    /// Opaque operation identity (method/path).
    pub key: u64,
    /// Raw opaque `(field, value)` shape.
    pub shape: Vec<(u64, u64)>,
}

/// Abstract component schema before canonicalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSchema {
    /// Opaque schema name.
    pub name: u64,
    /// Raw opaque `(field, value)` shape.
    pub shape: Vec<(u64, u64)>,
    /// Opaque `$ref` target names in traversal order.
    pub refs: Vec<u64>,
}

/// Abstract assembled contract supplied to the fingerprint model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelContract {
    /// Operations in input order.
    pub operations: Vec<ModelOperation>,
    /// Component schemas in input order.
    pub schemas: Vec<ModelSchema>,
    /// Path-item reference shape.
    pub path_item_refs: Vec<(u64, u64)>,
}

/// Canonical operation view in an abstract fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOperationView {
    /// Opaque operation identity.
    pub key: u64,
    /// Canonical structural shape.
    pub shape: Vec<Option<u64>>,
}

/// Canonical schema view in an abstract fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSchemaView {
    /// Opaque schema name.
    pub name: u64,
    /// Canonical structural shape.
    pub shape: Vec<Option<u64>>,
    /// Opaque `$ref` target names in traversal order.
    pub refs: Vec<u64>,
}

/// Abstract schema shape separated from its name for rename pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelSchemaShape {
    shape: Vec<Option<u64>>,
    refs: Vec<u64>,
}

/// Canonical abstract fingerprint document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFingerprint {
    /// Fingerprint format version.
    pub version: u64,
    /// Operations sorted by opaque key.
    pub operations: Vec<ModelOperationView>,
    /// Schemas sorted by opaque name.
    pub schemas: Vec<ModelSchemaView>,
    /// Canonical path-item reference shape.
    pub path_item_refs: Vec<Option<u64>>,
}

/// Likely schema rename hint attached to a remove+add pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLikelyRename {
    /// Removed schema name.
    pub from_name: u64,
    /// Added schema name.
    pub to_name: u64,
}

/// One abstract fingerprint delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelDelta {
    /// Added / missing / changed classification.
    pub class: FingerprintDeltaClass,
    /// Opaque target identity (schema name, operation key, or 0 fallback).
    pub target: u64,
    /// Likely rename hint when paired.
    pub likely_rename: Option<ModelLikelyRename>,
}

pub(super) fn model_insert_operation(
    item: &ModelOperationView,
    items: &[ModelOperationView],
) -> Vec<ModelOperationView> {
    let mut out = Vec::with_capacity(items.len() + 1);
    let mut inserted = false;
    for existing in items {
        if !inserted && item.key < existing.key {
            out.push(item.clone());
            inserted = true;
        }
        out.push(existing.clone());
    }
    if !inserted {
        out.push(item.clone());
    }
    out
}

pub(super) fn model_sort_operations(items: &[ModelOperationView]) -> Vec<ModelOperationView> {
    items
        .iter()
        .rev()
        .fold(Vec::new(), |acc, item| model_insert_operation(item, &acc))
}

pub(super) fn model_insert_schema(
    item: &ModelSchemaView,
    items: &[ModelSchemaView],
) -> Vec<ModelSchemaView> {
    let mut out = Vec::with_capacity(items.len() + 1);
    let mut inserted = false;
    for existing in items {
        if !inserted && item.name < existing.name {
            out.push(item.clone());
            inserted = true;
        }
        out.push(existing.clone());
    }
    if !inserted {
        out.push(item.clone());
    }
    out
}

pub(super) fn model_sort_schemas(items: &[ModelSchemaView]) -> Vec<ModelSchemaView> {
    items
        .iter()
        .rev()
        .fold(Vec::new(), |acc, item| model_insert_schema(item, &acc))
}

/// Abstract structural fingerprint: canonical structural shapes, sorted
/// operations and schemas.
#[must_use]
pub fn model_fingerprint(contract: &ModelContract) -> ModelFingerprint {
    let operations: Vec<ModelOperationView> = contract
        .operations
        .iter()
        .map(|operation| ModelOperationView {
            key: operation.key,
            shape: model_canonical_shape(&operation.shape),
        })
        .collect();
    let schemas: Vec<ModelSchemaView> = contract
        .schemas
        .iter()
        .map(|schema| ModelSchemaView {
            name: schema.name,
            shape: model_canonical_shape(&schema.shape),
            refs: schema.refs.clone(),
        })
        .collect();
    ModelFingerprint {
        version: 1,
        operations: model_sort_operations(&operations),
        schemas: model_sort_schemas(&schemas),
        path_item_refs: model_canonical_shape(&contract.path_item_refs),
    }
}

pub(super) fn model_delta(class: FingerprintDeltaClass, target: u64) -> ModelDelta {
    ModelDelta {
        class,
        target,
        likely_rename: None,
    }
}

pub(super) fn model_diff_operations(
    from: &[ModelOperationView],
    to: &[ModelOperationView],
) -> Vec<ModelDelta> {
    if from == to {
        return Vec::new();
    }
    let mut missing = Vec::new();
    for operation in from {
        if !to.iter().any(|candidate| candidate.key == operation.key) {
            missing.push(model_delta(FingerprintDeltaClass::Missing, operation.key));
        }
    }
    let mut added = Vec::new();
    for operation in to {
        if !from.iter().any(|candidate| candidate.key == operation.key) {
            added.push(model_delta(FingerprintDeltaClass::Added, operation.key));
        }
    }
    let mut changed = Vec::new();
    for operation in from {
        if let Some(candidate) = to.iter().find(|candidate| candidate.key == operation.key)
            && candidate.shape != operation.shape
        {
            changed.push(model_delta(FingerprintDeltaClass::Changed, operation.key));
        }
    }
    let mut base = Vec::new();
    base.extend(missing);
    base.extend(added);
    base.extend(changed);
    if base.is_empty() {
        vec![model_delta(FingerprintDeltaClass::Changed, 0)]
    } else {
        base
    }
}

pub(super) fn model_schema_shape(schema: &ModelSchemaView) -> ModelSchemaShape {
    ModelSchemaShape {
        shape: schema.shape.clone(),
        refs: schema.refs.clone(),
    }
}

pub(super) fn model_erase_schema_shape(shape: &ModelSchemaShape) -> ModelSchemaShape {
    ModelSchemaShape {
        shape: shape.shape.clone(),
        refs: shape.refs.iter().map(|_| 0).collect(),
    }
}

pub(super) fn model_normalize_schema_shape(
    shape: &ModelSchemaShape,
    mapping: &BTreeMap<u64, u64>,
) -> ModelSchemaShape {
    ModelSchemaShape {
        shape: shape.shape.clone(),
        refs: shape
            .refs
            .iter()
            .map(|reference| mapping.get(reference).copied().unwrap_or(*reference))
            .collect(),
    }
}

pub(super) fn model_schema_renames(
    from: &[ModelSchemaView],
    to: &[ModelSchemaView],
) -> BTreeMap<u64, u64> {
    let from_map: BTreeMap<u64, ModelSchemaShape> = from
        .iter()
        .map(|schema| (schema.name, model_schema_shape(schema)))
        .collect();
    let to_map: BTreeMap<u64, ModelSchemaShape> = to
        .iter()
        .map(|schema| (schema.name, model_schema_shape(schema)))
        .collect();
    anchored_schema_renames(
        &from_map,
        &to_map,
        model_erase_schema_shape,
        model_normalize_schema_shape,
    )
}

pub(super) fn model_refs_follow_rename(
    renames: &BTreeMap<u64, u64>,
    old_refs: &[u64],
    new_refs: &[u64],
) -> bool {
    old_refs.len() == new_refs.len()
        && old_refs
            .iter()
            .zip(new_refs.iter())
            .all(|(old, new)| old == new || ref_change_follows_rename(renames, old, new))
}

pub(super) fn model_schema_changed(
    renames: &BTreeMap<u64, u64>,
    old: &ModelSchemaView,
    new: &ModelSchemaView,
) -> bool {
    old.shape != new.shape || !model_refs_follow_rename(renames, &old.refs, &new.refs)
}

pub(super) fn model_diff_schemas(
    from: &[ModelSchemaView],
    to: &[ModelSchemaView],
    renames: &BTreeMap<u64, u64>,
) -> Vec<ModelDelta> {
    if from == to {
        return Vec::new();
    }
    let from_map: BTreeMap<u64, ModelSchemaView> = from
        .iter()
        .map(|schema| (schema.name, schema.clone()))
        .collect();
    let to_map: BTreeMap<u64, ModelSchemaView> = to
        .iter()
        .map(|schema| (schema.name, schema.clone()))
        .collect();
    let plan = plan_schema_deltas(&from_map, &to_map, renames, |old, new| {
        !model_schema_changed(renames, old, new)
    });
    let missing_deltas: Vec<ModelDelta> = plan
        .removed
        .iter()
        .map(|name| ModelDelta {
            class: FingerprintDeltaClass::Missing,
            target: *name,
            likely_rename: rename_hint_for_removed(renames, name)
                .map(|(from_name, to_name)| ModelLikelyRename { from_name, to_name }),
        })
        .collect();
    let added_deltas: Vec<ModelDelta> = plan
        .added
        .iter()
        .map(|name| ModelDelta {
            class: FingerprintDeltaClass::Added,
            target: *name,
            likely_rename: rename_hint_for_added(renames, name)
                .map(|(from_name, to_name)| ModelLikelyRename { from_name, to_name }),
        })
        .collect();
    let changed_deltas: Vec<ModelDelta> = plan
        .changed
        .iter()
        .map(|name| model_delta(FingerprintDeltaClass::Changed, *name))
        .collect();
    let mut base = Vec::new();
    base.extend(missing_deltas);
    base.extend(added_deltas);
    base.extend(changed_deltas);
    if base.is_empty() {
        vec![model_delta(FingerprintDeltaClass::Changed, 0)]
    } else {
        base
    }
}

pub(super) fn model_diff_path_refs(from: &[Option<u64>], to: &[Option<u64>]) -> Vec<ModelDelta> {
    if from == to {
        Vec::new()
    } else {
        vec![model_delta(FingerprintDeltaClass::Changed, 0)]
    }
}

/// Abstract fingerprint diff: operation, schema and path-item-ref deltas in
/// deterministic order. Schema renames are anchored chains (never collapsed);
/// they surface as missing+added deltas with likely-rename hints, suppress
/// same-name diffs only on cascade/swap reuse, and suppress `$ref` changes
/// following a rename.
#[must_use]
pub fn model_diff_fingerprints(from: &ModelFingerprint, to: &ModelFingerprint) -> Vec<ModelDelta> {
    let renames = model_schema_renames(&from.schemas, &to.schemas);
    let mut deltas = model_diff_operations(&from.operations, &to.operations);
    deltas.extend(model_diff_schemas(&from.schemas, &to.schemas, &renames));
    deltas.extend(model_diff_path_refs(
        &from.path_item_refs,
        &to.path_item_refs,
    ));
    deltas
}
