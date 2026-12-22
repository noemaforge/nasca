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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyclic_closure_reaches_fixed_point() {
        let edges = BTreeMap::from([
            (0u64, vec![1]),
            (1, vec![2]),
            (2, vec![0, 3]),
            (3, vec![]),
            (4, vec![4]),
        ]);
        assert_eq!(
            reference_closure(&[0], &edges),
            BTreeSet::from([0, 1, 2, 3])
        );
        assert_eq!(reference_closure(&[4], &edges), BTreeSet::from([4]));
        assert_eq!(reference_closure(&[9], &edges), BTreeSet::from([9]));
    }

    #[test]
    fn checklist_and_scope_are_exact() {
        assert_eq!(acceptance_checklist(42), 42);
        let scope = BTreeSet::from([1, 3]);
        assert!(manifest_contains(&scope, &1));
        assert!(!manifest_contains(&scope, &2));
    }
}
