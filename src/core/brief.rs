//! Pure port-brief closure, checklist, and manifest-scope decisions.
//!
//! Mirrors `formal/NascaProofs/Brief.lean`. Schema and operation identities are
//! generic ordered values here; JSON pointers, Markdown, and file I/O stay
//! outside the trust boundary.

use std::collections::{BTreeMap, BTreeSet};

/// One monotone closure step: retain every target whose source is already
/// reachable. `BTreeSet` supplies canonical ordering and duplicate elimination.
pub fn closure_step<T>(edges: &BTreeMap<T, Vec<T>>, visited: &mut BTreeSet<T>) -> bool
where
    T: Ord + Clone,
{
    let before = visited.len();
    for (source, targets) in edges {
        if visited.contains(source) {
            visited.extend(targets.iter().cloned());
        }
    }
    visited.len() != before
}

/// Compute a finite transitive reference closure by iterating to a fixed
/// point. Every step only adds members of the finite edge-target set, so cyclic
/// graphs cannot diverge.
#[must_use]
pub fn reference_closure<T>(roots: &[T], edges: &BTreeMap<T, Vec<T>>) -> BTreeSet<T>
where
    T: Ord + Clone,
{
    let mut visited: BTreeSet<T> = roots.iter().cloned().collect();
    while closure_step(edges, &mut visited) {}
    visited
}

/// The acceptance checklist is exactly the fingerprint's per-operation view,
/// not a second projection that can drift from the gate.
#[must_use]
pub fn acceptance_checklist<T>(fingerprint_view: T) -> T {
    fingerprint_view
}

/// Whether an operation identity belongs to the manifest's complete gate
/// scope. Callers filter both sides with this same predicate.
#[must_use]
pub fn manifest_contains<T: Ord>(scope: &BTreeSet<T>, operation: &T) -> bool {
    scope.contains(operation)
}

/// Whether adding the edge `source -> target` closes a cycle: `source` is
/// reachable from `target` using the existing edges. A self-edge
/// `source == target` closes a cycle immediately because the target is its own
/// root.
#[must_use]
pub fn closes_cycle<T>(edges: &BTreeMap<T, Vec<T>>, source: &T, target: &T) -> bool
where
    T: Ord + Clone,
{
    reference_closure(std::slice::from_ref(target), edges).contains(source)
}

/// Whether `(source, target)` is an edge of `edges` that closes a cycle.
#[must_use]
pub fn is_backedge<T>(edges: &BTreeMap<T, Vec<T>>, source: &T, target: &T) -> bool
where
    T: Ord + Clone,
{
    edges
        .get(source)
        .is_some_and(|targets| targets.contains(target))
        && closes_cycle(edges, source, target)
}

#[cfg(test)]
mod tests;
