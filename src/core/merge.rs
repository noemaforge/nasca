//! Canonical pointer-table assembly mirroring `formal/NascaProofs/Merge.lean`.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! Every decision function mirrors the Lean model rule-for-rule so that the
//! differential oracle can replay `formal/oracle/Merge.json` and compare
//! exact values.
//!
//! A [`Pointer`] is an opaque canonical JSON Pointer identity. Raw pointer
//! strings stay outside this module; Lean treats the identity as a `Nat` and
//! Rust mirrors that with `u64`. Assembly is defensive: rows with inadmissible
//! evidence or a dangling `$ref` are dropped before canonicalisation, and
//! surviving duplicate claims for one pointer are joined into a unique
//! pointer-sorted table.

use crate::core::evidence::{ElementKind, Evidence, is_admissible, merge_evidence};

/// Canonical pointer identity. Raw JSON Pointer parsing and formatting are
/// Rust's job; this module keeps only the canonical identity.
///
/// Mirrors `pointer : Nat` / `refTarget : Option Nat` in
/// `formal/NascaProofs/Merge.lean`.
pub type Pointer = u64;

/// One row of the flat canonical pointer table.
///
/// Mirrors `PointerEntry` in `formal/NascaProofs/Merge.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PointerEntry {
    /// Canonical pointer identity.
    pub pointer: Pointer,
    /// The kind of OpenAPI element at this pointer.
    pub kind: ElementKind,
    /// The evidence grade attached to the element.
    pub evidence: Evidence,
    /// Canonical target of a `$ref`, when the element contains one.
    pub ref_target: Option<Pointer>,
}

/// One emitted OpenAPI element in the assembled spec.
///
/// Mirrors `SpecElement` in `formal/NascaProofs/Merge.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpecElement {
    /// Canonical pointer identity.
    pub pointer: Pointer,
    /// The kind of OpenAPI element at this pointer.
    pub kind: ElementKind,
    /// Canonical target of a `$ref`, when the element contains one.
    pub ref_target: Option<Pointer>,
}

/// One entry of the pointer-indexed evidence sidecar.
///
/// Mirrors `SidecarEntry` in `formal/NascaProofs/Merge.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SidecarEntry {
    /// Canonical pointer identity.
    pub pointer: Pointer,
    /// The merged evidence grade for this pointer.
    pub evidence: Evidence,
}

/// The assembled spec view: emitted elements, their evidence sidecar, and the
/// canonical pointers under `components/schemas`.
///
/// Mirrors `AssembledSpec` in `formal/NascaProofs/Merge.lean`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct AssembledSpec {
    /// Emitted elements in ascending canonical pointer order.
    pub elements: Vec<SpecElement>,
    /// Sidecar entries aligned one-for-one with [`Self::elements`].
    pub sidecar: Vec<SidecarEntry>,
    /// Canonical pointers under `components/schemas`, passed through as given.
    pub schemas: Vec<Pointer>,
}

/// Deterministic rank of element kinds, used only to resolve conflicting
/// claims for the same pointer.
///
/// Mirrors `kindRank` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub const fn kind_rank(kind: ElementKind) -> u32 {
    match kind {
        ElementKind::Operation => 0,
        ElementKind::Param => 1,
        ElementKind::RequestField => 2,
        ElementKind::ResponseField => 3,
        ElementKind::StatusCode => 4,
        ElementKind::Header => 5,
        ElementKind::Security => 6,
        ElementKind::Description => 7,
    }
}

/// Deterministic rank of an optional `$ref` target: `none` ranks before any
/// `some t`, and a smaller target identity ranks before a larger one.
///
/// Mirrors `refRank` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub const fn ref_rank(target: Option<Pointer>) -> u128 {
    match target {
        None => 0,
        Some(t) => (t as u128) + 1,
    }
}

/// Lexicographic claim order: lower kind rank wins, then lower `$ref` target
/// rank.
///
/// Mirrors `claimLt` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub const fn claim_lt(a: PointerEntry, b: PointerEntry) -> bool {
    let a_kind = kind_rank(a.kind);
    let b_kind = kind_rank(b.kind);
    a_kind < b_kind || (a_kind == b_kind && ref_rank(a.ref_target) < ref_rank(b.ref_target))
}

/// Merge two rows for the same pointer: join their evidence and keep the
/// deterministically preferred structural claim. Different pointers leave the
/// left row untouched.
///
/// Mirrors `mergeEntry` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub const fn merge_entry(a: PointerEntry, b: PointerEntry) -> PointerEntry {
    if a.pointer == b.pointer {
        let base = if claim_lt(a, b) { a } else { b };
        PointerEntry {
            pointer: base.pointer,
            kind: base.kind,
            evidence: merge_evidence(a.evidence, b.evidence),
            ref_target: base.ref_target,
        }
    } else {
        a
    }
}

/// Insert a row into a pointer-sorted canonical table, merging duplicate
/// pointer claims.
///
/// Mirrors `insertEntry` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub fn insert_entry(e: PointerEntry, table: &[PointerEntry]) -> Vec<PointerEntry> {
    let mut out = Vec::with_capacity(table.len() + 1);
    for (index, x) in table.iter().enumerate() {
        if e.pointer == x.pointer {
            out.push(merge_entry(e, *x));
            out.extend_from_slice(&table[index + 1..]);
            return out;
        }
        if e.pointer < x.pointer {
            out.push(e);
            out.extend_from_slice(&table[index..]);
            return out;
        }
        out.push(*x);
    }
    out.push(e);
    out
}

/// Canonicalise a flat table: unique pointers in ascending order, duplicate
/// claims merged.
///
/// Mirrors `canonicalize` in `formal/NascaProofs/Merge.lean`, which folds
/// `insertEntry` from the right over the entry list.
#[must_use]
pub fn canonicalize(entries: &[PointerEntry]) -> Vec<PointerEntry> {
    let mut table = Vec::new();
    for entry in entries.iter().rev() {
        table = insert_entry(*entry, &table);
    }
    table
}

/// Evidence admissibility of a pointer row.
///
/// Mirrors `admissibleEntry` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub const fn admissible_entry(e: PointerEntry) -> bool {
    is_admissible(e.kind, e.evidence)
}

/// Whether a row's `$ref`, if any, resolves inside `components/schemas`.
///
/// Mirrors `resolves` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub fn resolves(schemas: &[Pointer], e: PointerEntry) -> bool {
    match e.ref_target {
        None => true,
        Some(t) => schemas.contains(&t),
    }
}

/// Assemble the spec from verified pointer rows against the canonical schema
/// pointers: drop inadmissible or dangling-ref rows, canonicalise the rest,
/// and split each row into its spec element and sidecar evidence.
///
/// Mirrors `assembleSpec` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub fn assemble_spec(verified: &[PointerEntry], schemas: &[Pointer]) -> AssembledSpec {
    let usable: Vec<PointerEntry> = verified
        .iter()
        .copied()
        .filter(|e| admissible_entry(*e) && resolves(schemas, *e))
        .collect();
    let table = canonicalize(&usable);
    let elements = table
        .iter()
        .map(|e| SpecElement {
            pointer: e.pointer,
            kind: e.kind,
            ref_target: e.ref_target,
        })
        .collect();
    let sidecar = table
        .iter()
        .map(|e| SidecarEntry {
            pointer: e.pointer,
            evidence: e.evidence,
        })
        .collect();
    AssembledSpec {
        elements,
        sidecar,
        schemas: schemas.to_vec(),
    }
}

/// Whether `x` traces to an input table: some input row has the same canonical
/// pointer and structural claim (kind and `$ref` target).
///
/// Executable form of `TracesTo` in `formal/NascaProofs/Merge.lean`.
#[must_use]
pub fn traces_to(x: PointerEntry, entries: &[PointerEntry]) -> bool {
    entries
        .iter()
        .any(|y| y.pointer == x.pointer && y.kind == x.kind && y.ref_target == x.ref_target)
}

#[cfg(test)]
mod tests;
