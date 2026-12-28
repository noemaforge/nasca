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
fn cycle_and_backedge_detection() {
    let edges = BTreeMap::from([(0u64, vec![1]), (1, vec![2]), (2, vec![0]), (3, vec![4])]);
    assert!(closes_cycle(&edges, &0, &2));
    assert!(closes_cycle(&edges, &2, &1));
    assert!(!closes_cycle(&edges, &0, &3));
    assert!(is_backedge(&edges, &2, &0));
    assert!(is_backedge(&edges, &0, &1));
    assert!(!is_backedge(&edges, &3, &4));
    assert!(!is_backedge(&BTreeMap::from([(0u64, vec![1])]), &0, &1));
    assert!(closes_cycle(&BTreeMap::from([(7u64, vec![7])]), &7, &7));
}

#[test]
fn checklist_and_scope_are_exact() {
    assert_eq!(acceptance_checklist(42), 42);
    let scope = BTreeSet::from([1, 3]);
    assert!(manifest_contains(&scope, &1));
    assert!(!manifest_contains(&scope, &2));
}
