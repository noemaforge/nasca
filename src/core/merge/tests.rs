use super::*;
use crate::core::evidence::{ElementKind, Evidence};
const ALL_KINDS: [ElementKind; 8] = [
    ElementKind::Operation,
    ElementKind::Param,
    ElementKind::RequestField,
    ElementKind::ResponseField,
    ElementKind::StatusCode,
    ElementKind::Header,
    ElementKind::Security,
    ElementKind::Description,
];
const SAMPLE_EVIDENCE: [Evidence; 7] = [
    Evidence::Inferred,
    Evidence::Cited,
    Evidence::Static,
    Evidence::Observed(0),
    Evidence::Observed(1),
    Evidence::Observed(2),
    Evidence::Observed(7),
];
fn entry(
    pointer: Pointer,
    kind: ElementKind,
    evidence: Evidence,
    ref_target: Option<Pointer>,
) -> PointerEntry {
    PointerEntry {
        pointer,
        kind,
        evidence,
        ref_target,
    }
}
fn permutations<T: Copy>(items: &[T]) -> Vec<Vec<T>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut result = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(i);
        for mut perm in permutations(&rest) {
            perm.insert(0, *item);
            result.push(perm);
        }
    }
    result
}
#[test]
fn ref_rank_none_before_some_and_increasing_by_target() {
    assert_eq!(ref_rank(None), 0);
    assert_eq!(ref_rank(Some(0)), 1);
    assert_eq!(ref_rank(Some(1)), 2);
    assert_eq!(ref_rank(Some(41)), 42);
    assert!(ref_rank(None) < ref_rank(Some(0)));
    assert!(ref_rank(Some(3)) < ref_rank(Some(4)));
    assert_eq!(ref_rank(Some(Pointer::MAX)), u128::from(Pointer::MAX) + 1);
}
#[test]
fn claim_lt_orders_by_kind_rank_then_ref_rank() {
    // Kind rank dominates any ref target difference.
    for a in ALL_KINDS {
        for b in ALL_KINDS {
            let ea = entry(1, a, Evidence::Cited, Some(999));
            let eb = entry(1, b, Evidence::Cited, None);
            assert_eq!(
                claim_lt(ea, eb),
                kind_rank(a) < kind_rank(b),
                "a = {a:?}, b = {b:?}"
            );
        }
    }

    // Same kind: none ranks before some, lower target id wins.
    let none = entry(1, ElementKind::ResponseField, Evidence::Cited, None);
    let some3 = entry(1, ElementKind::ResponseField, Evidence::Cited, Some(3));
    let some5 = entry(1, ElementKind::ResponseField, Evidence::Cited, Some(5));
    assert!(claim_lt(none, some3));
    assert!(!claim_lt(some3, none));
    assert!(claim_lt(some3, some5));
    assert!(!claim_lt(some5, some3));
    assert!(!claim_lt(some3, some3));

    // Irreflexive, asymmetric and transitive on a representative set.
    let claims = [
        entry(1, ElementKind::Operation, Evidence::Cited, None),
        entry(1, ElementKind::Param, Evidence::Cited, Some(2)),
        entry(1, ElementKind::Param, Evidence::Cited, Some(9)),
        entry(1, ElementKind::Param, Evidence::Cited, None),
    ];
    for a in claims {
        assert!(!claim_lt(a, a), "irreflexive failed for {a:?}");
        for b in claims {
            if claim_lt(a, b) {
                assert!(!claim_lt(b, a), "asymmetric failed for {a:?}, {b:?}");
            }
            for c in claims {
                if claim_lt(a, b) && claim_lt(b, c) {
                    assert!(claim_lt(a, c), "transitive failed for {a:?}, {b:?}, {c:?}");
                }
            }
        }
    }
}
#[test]
fn merge_entry_different_pointer_leaves_left_row_untouched() {
    let a = entry(1, ElementKind::Operation, Evidence::Cited, None);
    let b = entry(2, ElementKind::Param, Evidence::Static, Some(9));
    assert_eq!(merge_entry(a, b), a);
}
#[test]
fn merge_entry_same_pointer_joins_evidence_and_picks_lower_claim() {
    // Lower kind rank wins regardless of argument order.
    let operation = entry(7, ElementKind::Operation, Evidence::Cited, Some(9));
    let param = entry(7, ElementKind::Param, Evidence::Static, None);
    let expected = entry(7, ElementKind::Operation, Evidence::Static, Some(9));
    assert_eq!(merge_entry(operation, param), expected);
    assert_eq!(merge_entry(param, operation), expected);

    // Same kind: lower ref rank wins; evidence still joins.
    let none = entry(7, ElementKind::ResponseField, Evidence::Observed(2), None);
    let some4 = entry(
        7,
        ElementKind::ResponseField,
        Evidence::Observed(7),
        Some(4),
    );
    let some2 = entry(7, ElementKind::ResponseField, Evidence::Cited, Some(2));
    assert_eq!(
        merge_entry(none, some4),
        entry(7, ElementKind::ResponseField, Evidence::Observed(7), None)
    );
    assert_eq!(
        merge_entry(some4, some2),
        entry(
            7,
            ElementKind::ResponseField,
            Evidence::Observed(7),
            Some(2)
        )
    );
    assert_eq!(
        merge_entry(some2, some4),
        entry(
            7,
            ElementKind::ResponseField,
            Evidence::Observed(7),
            Some(2)
        )
    );
}
#[test]
fn merge_entry_evidence_join_is_commutative_for_same_pointer() {
    let claims: Vec<PointerEntry> = ALL_KINDS
        .iter()
        .flat_map(|kind| {
            SAMPLE_EVIDENCE
                .into_iter()
                .map(move |evidence| entry(3, *kind, evidence, Some(5)))
        })
        .collect();
    for a in &claims {
        for b in &claims {
            assert_eq!(merge_entry(*a, *b), merge_entry(*b, *a), "{a:?}, {b:?}");
        }
    }
}
#[test]
fn insert_entry_on_empty_and_single() {
    let e = entry(4, ElementKind::Header, Evidence::Cited, None);
    assert_eq!(insert_entry(e, &[]), vec![e]);
    assert_eq!(canonicalize(&[]), Vec::<PointerEntry>::new());
}
#[test]
fn insert_entry_places_ascending_and_merges_duplicate() {
    let p1 = entry(1, ElementKind::Operation, Evidence::Cited, None);
    let p2 = entry(2, ElementKind::Param, Evidence::Static, None);
    let p3 = entry(3, ElementKind::StatusCode, Evidence::Observed(1), None);

    let table = vec![p1, p3];
    assert_eq!(insert_entry(p2, &table), vec![p1, p2, p3]);
    assert_eq!(
        insert_entry(
            entry(0, ElementKind::Description, Evidence::Inferred, None),
            &table
        ),
        vec![
            entry(0, ElementKind::Description, Evidence::Inferred, None),
            p1,
            p3,
        ]
    );
    assert_eq!(
        insert_entry(
            entry(9, ElementKind::Security, Evidence::Cited, None),
            &table
        ),
        vec![
            p1,
            p3,
            entry(9, ElementKind::Security, Evidence::Cited, None),
        ]
    );

    let merged = insert_entry(
        entry(1, ElementKind::Description, Evidence::Observed(2), Some(8)),
        &table,
    );
    assert_eq!(
        merged,
        vec![
            entry(1, ElementKind::Operation, Evidence::Observed(2), None),
            p3,
        ]
    );
}
#[test]
fn canonicalize_sorts_deduplicates_and_merges_evidence() {
    let entries = vec![
        entry(5, ElementKind::Param, Evidence::Cited, Some(2)),
        entry(1, ElementKind::Operation, Evidence::Cited, None),
        entry(5, ElementKind::Param, Evidence::Observed(3), Some(2)),
        entry(3, ElementKind::Description, Evidence::Inferred, None),
        entry(1, ElementKind::Operation, Evidence::Static, None),
    ];
    let canonical = canonicalize(&entries);
    assert_eq!(
        canonical,
        vec![
            entry(1, ElementKind::Operation, Evidence::Static, None),
            entry(3, ElementKind::Description, Evidence::Inferred, None),
            entry(5, ElementKind::Param, Evidence::Observed(3), Some(2)),
        ]
    );
    for pair in canonical.windows(2) {
        assert!(pair[0].pointer < pair[1].pointer, "not sorted: {pair:?}");
    }
}
#[test]
fn canonicalize_is_order_independent_under_all_permutations() {
    let entries = vec![
        entry(2, ElementKind::Param, Evidence::Cited, Some(1)),
        entry(1, ElementKind::Operation, Evidence::Static, None),
        entry(2, ElementKind::Param, Evidence::Observed(4), Some(1)),
        entry(1, ElementKind::Description, Evidence::Inferred, Some(7)),
        entry(4, ElementKind::Header, Evidence::Observed(2), None),
        entry(4, ElementKind::Header, Evidence::Cited, None),
    ];
    let expected = canonicalize(&entries);
    for perm in permutations(&entries) {
        assert_eq!(canonicalize(&perm), expected, "perm = {perm:?}");
    }
}
#[test]
fn admissible_entry_matches_evidence_rules() {
    for kind in ALL_KINDS {
        for evidence in SAMPLE_EVIDENCE {
            let e = entry(1, kind, evidence, None);
            assert_eq!(
                admissible_entry(e),
                is_admissible(kind, evidence),
                "kind = {kind:?}, evidence = {evidence:?}"
            );
        }
    }
    // Descriptions may be inferred; structural kinds may not.
    assert!(admissible_entry(entry(
        1,
        ElementKind::Description,
        Evidence::Inferred,
        None
    )));
    for kind in ALL_KINDS {
        if kind.is_structural() {
            assert!(!admissible_entry(entry(1, kind, Evidence::Inferred, None)));
        }
    }
    // Observed(0) is inadmissible for every kind.
    for kind in ALL_KINDS {
        assert!(!admissible_entry(entry(
            1,
            kind,
            Evidence::Observed(0),
            None
        )));
    }
}
#[test]
fn resolves_checks_ref_target_membership() {
    let schemas = vec![10, 20];
    assert!(resolves(
        &schemas,
        entry(1, ElementKind::Param, Evidence::Cited, None)
    ));
    assert!(resolves(
        &schemas,
        entry(1, ElementKind::Param, Evidence::Cited, Some(10))
    ));
    assert!(resolves(
        &schemas,
        entry(1, ElementKind::Param, Evidence::Cited, Some(20))
    ));
    assert!(!resolves(
        &schemas,
        entry(1, ElementKind::Param, Evidence::Cited, Some(11))
    ));
    assert!(resolves(
        &[],
        entry(1, ElementKind::Param, Evidence::Cited, None)
    ));
    assert!(!resolves(
        &[],
        entry(1, ElementKind::Param, Evidence::Cited, Some(10))
    ));
}
#[test]
fn assemble_spec_empty_input() {
    assert_eq!(
        assemble_spec(&[], &[]),
        AssembledSpec {
            elements: Vec::new(),
            sidecar: Vec::new(),
            schemas: Vec::new(),
        }
    );

    let schemas = vec![3, 5];
    assert_eq!(
        assemble_spec(&[], &schemas),
        AssembledSpec {
            elements: Vec::new(),
            sidecar: Vec::new(),
            schemas,
        }
    );
}
#[test]
fn assemble_spec_filters_inadmissible_rows_before_merging() {
    let verified = vec![
        // Structural inferred is dropped.
        entry(1, ElementKind::Operation, Evidence::Inferred, None),
        // Observed(0) is dropped, and is filtered before merging with the
        // admissible Cited claim for the same pointer.
        entry(2, ElementKind::Param, Evidence::Observed(0), None),
        entry(2, ElementKind::Param, Evidence::Cited, None),
        // Description may be inferred.
        entry(3, ElementKind::Description, Evidence::Inferred, None),
        // Valid static claim.
        entry(4, ElementKind::StatusCode, Evidence::Static, None),
    ];
    let assembled = assemble_spec(&verified, &[]);
    assert_eq!(
        assembled.elements,
        vec![
            SpecElement {
                pointer: 2,
                kind: ElementKind::Param,
                ref_target: None,
            },
            SpecElement {
                pointer: 3,
                kind: ElementKind::Description,
                ref_target: None,
            },
            SpecElement {
                pointer: 4,
                kind: ElementKind::StatusCode,
                ref_target: None,
            },
        ]
    );
    assert_eq!(
        assembled.sidecar,
        vec![
            SidecarEntry {
                pointer: 2,
                evidence: Evidence::Cited,
            },
            SidecarEntry {
                pointer: 3,
                evidence: Evidence::Inferred,
            },
            SidecarEntry {
                pointer: 4,
                evidence: Evidence::Static,
            },
        ]
    );
}
#[test]
fn assemble_spec_drops_dangling_refs_and_keeps_resolved_ones() {
    let schemas = vec![10, 20];
    let verified = vec![
        // Resolved ref survives.
        entry(1, ElementKind::Param, Evidence::Cited, Some(10)),
        // Dangling ref is dropped.
        entry(2, ElementKind::ResponseField, Evidence::Static, Some(11)),
        // No ref always survives.
        entry(3, ElementKind::Operation, Evidence::Cited, None),
        // Same pointer: dangling claim dropped before canonicalisation,
        // resolved claim survives.
        entry(4, ElementKind::ResponseField, Evidence::Cited, Some(99)),
        entry(4, ElementKind::ResponseField, Evidence::Static, Some(20)),
        // Pointer whose only claim is dangling is absent entirely.
        entry(
            5,
            ElementKind::ResponseField,
            Evidence::Observed(3),
            Some(0),
        ),
    ];
    let assembled = assemble_spec(&verified, &schemas);
    assert_eq!(
        assembled.elements,
        vec![
            SpecElement {
                pointer: 1,
                kind: ElementKind::Param,
                ref_target: Some(10),
            },
            SpecElement {
                pointer: 3,
                kind: ElementKind::Operation,
                ref_target: None,
            },
            SpecElement {
                pointer: 4,
                kind: ElementKind::ResponseField,
                ref_target: Some(20),
            },
        ]
    );
    assert_eq!(
        assembled.sidecar,
        vec![
            SidecarEntry {
                pointer: 1,
                evidence: Evidence::Cited,
            },
            SidecarEntry {
                pointer: 3,
                evidence: Evidence::Cited,
            },
            SidecarEntry {
                pointer: 4,
                evidence: Evidence::Static,
            },
        ]
    );
    assert_eq!(assembled.schemas, schemas);
}
#[test]
fn assemble_spec_duplicate_conflict_policy_and_evidence_join() {
    let schemas = vec![8, 9];
    let verified = vec![
        // Same pointer, conflicting kinds: lower kind rank (Operation)
        // wins; evidence joins Cited + Static -> Static.
        entry(1, ElementKind::Param, Evidence::Static, None),
        entry(1, ElementKind::Operation, Evidence::Cited, None),
        // Same pointer, same kind, conflicting ref targets: lower target
        // id wins; none ranks before some.
        entry(2, ElementKind::ResponseField, Evidence::Cited, Some(9)),
        entry(
            2,
            ElementKind::ResponseField,
            Evidence::Observed(2),
            Some(8),
        ),
        entry(3, ElementKind::ResponseField, Evidence::Cited, Some(9)),
        entry(3, ElementKind::ResponseField, Evidence::Observed(4), None),
        // Same pointer, conflicting kinds and refs: kind rank dominates.
        entry(4, ElementKind::StatusCode, Evidence::Cited, None),
        entry(4, ElementKind::Header, Evidence::Observed(3), Some(8)),
    ];
    let assembled = assemble_spec(&verified, &schemas);
    assert_eq!(
        assembled.elements,
        vec![
            SpecElement {
                pointer: 1,
                kind: ElementKind::Operation,
                ref_target: None,
            },
            SpecElement {
                pointer: 2,
                kind: ElementKind::ResponseField,
                ref_target: Some(8),
            },
            SpecElement {
                pointer: 3,
                kind: ElementKind::ResponseField,
                ref_target: None,
            },
            SpecElement {
                pointer: 4,
                kind: ElementKind::StatusCode,
                ref_target: None,
            },
        ]
    );
    assert_eq!(
        assembled.sidecar,
        vec![
            SidecarEntry {
                pointer: 1,
                evidence: Evidence::Static,
            },
            SidecarEntry {
                pointer: 2,
                evidence: Evidence::Observed(2),
            },
            SidecarEntry {
                pointer: 3,
                evidence: Evidence::Observed(4),
            },
            SidecarEntry {
                pointer: 4,
                evidence: Evidence::Observed(3),
            },
        ]
    );
}
#[test]
fn assemble_spec_is_sorted_aligned_and_order_independent() {
    let schemas = vec![2, 7];
    let verified = vec![
        entry(4, ElementKind::Param, Evidence::Cited, Some(2)),
        entry(1, ElementKind::Operation, Evidence::Static, None),
        entry(4, ElementKind::Param, Evidence::Observed(2), Some(2)),
        entry(2, ElementKind::Description, Evidence::Inferred, None),
        entry(3, ElementKind::ResponseField, Evidence::Observed(0), None),
        entry(5, ElementKind::ResponseField, Evidence::Cited, Some(99)),
        entry(1, ElementKind::Description, Evidence::Observed(1), Some(7)),
    ];
    let expected = assemble_spec(&verified, &schemas);
    for perm in permutations(&verified) {
        assert_eq!(assemble_spec(&perm, &schemas), expected, "perm = {perm:?}");
    }

    // Sorted, unique pointers.
    for pair in expected.elements.windows(2) {
        assert!(pair[0].pointer < pair[1].pointer, "not sorted: {pair:?}");
    }
    // Sidecar aligned one-for-one with elements.
    assert_eq!(expected.elements.len(), expected.sidecar.len());
    for (element, sidecar) in expected.elements.iter().zip(&expected.sidecar) {
        assert_eq!(element.pointer, sidecar.pointer);
    }
}
#[test]
fn duplicate_pointer_merged_evidence_is_admissible() {
    // Two admissible rows for one pointer merge to admissible evidence
    // (the lemma mergeEntry_admissible).
    let schemas = vec![1];
    let pairs = [
        (Evidence::Cited, Evidence::Static),
        (Evidence::Cited, Evidence::Observed(2)),
        (Evidence::Static, Evidence::Observed(1)),
        (Evidence::Observed(2), Evidence::Observed(7)),
        (Evidence::Observed(1), Evidence::Observed(1)),
    ];
    for kind in ALL_KINDS {
        for (a, b) in pairs {
            let verified = vec![entry(1, kind, a, Some(1)), entry(1, kind, b, Some(1))];
            let assembled = assemble_spec(&verified, &schemas);
            assert_eq!(assembled.elements.len(), 1);
            assert_eq!(assembled.sidecar.len(), 1);
            assert_eq!(
                assembled.sidecar[0].evidence,
                merge_evidence(a, b),
                "kind = {kind:?}, a = {a:?}, b = {b:?}"
            );
            assert!(
                is_admissible(kind, assembled.sidecar[0].evidence),
                "kind = {kind:?}, a = {a:?}, b = {b:?}"
            );
        }
    }
}
#[test]
fn schemas_are_passed_through_unchanged() {
    // Lean returns the schemas list as given, including order/duplicates.
    let schemas = vec![9, 2, 9];
    let assembled = assemble_spec(&[], &schemas);
    assert_eq!(assembled.schemas, schemas);
}
