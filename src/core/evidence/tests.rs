use super::*;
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
#[test]
fn merge_evidence_truth_table() {
    use Evidence::{Cited, Inferred, Observed, Static};

    // Inferred is the identity element.
    for e in SAMPLE_EVIDENCE {
        assert_eq!(merge_evidence(Inferred, e), e);
        assert_eq!(merge_evidence(e, Inferred), e);
    }

    // Non-observed grades join by maximum grade.
    assert_eq!(merge_evidence(Cited, Cited), Cited);
    assert_eq!(merge_evidence(Cited, Static), Static);
    assert_eq!(merge_evidence(Static, Cited), Static);
    assert_eq!(merge_evidence(Static, Static), Static);

    // Observed dominates non-observed grades and combines by max count.
    for n in 0..=5 {
        for e in [Inferred, Cited, Static] {
            assert_eq!(merge_evidence(Observed(n), e), Observed(n));
            assert_eq!(merge_evidence(e, Observed(n)), Observed(n));
        }
        for m in 0..=5 {
            assert_eq!(merge_evidence(Observed(n), Observed(m)), Observed(n.max(m)));
        }
    }
}
#[test]
fn merge_is_order_independent_for_parallel_assembly() {
    let mut order = SAMPLE_EVIDENCE;
    // Reference left fold.
    let expected = order
        .iter()
        .copied()
        .fold(Evidence::Inferred, merge_evidence);
    assert_eq!(expected, Evidence::Observed(7));

    order.reverse();
    let actual = order
        .iter()
        .copied()
        .fold(Evidence::Inferred, merge_evidence);
    assert_eq!(actual, expected);
}
#[test]
fn is_admissible_matches_lean_rules() {
    for kind in ALL_KINDS {
        assert_eq!(
            is_admissible(kind, Evidence::Inferred),
            !kind.is_structural(),
            "inferred for {kind:?}"
        );
        assert!(is_admissible(kind, Evidence::Cited), "cited for {kind:?}");
        assert!(is_admissible(kind, Evidence::Static), "static for {kind:?}");
        assert!(
            !is_admissible(kind, Evidence::Observed(0)),
            "observed(0) for {kind:?}"
        );
        for n in 1..=5 {
            assert!(
                is_admissible(kind, Evidence::Observed(n)),
                "observed({n}) for {kind:?}"
            );
        }
    }
}
#[test]
fn evidence_le_is_merge_order() {
    for a in SAMPLE_EVIDENCE {
        for b in SAMPLE_EVIDENCE {
            assert_eq!(a.le(b), merge_evidence(a, b) == b, "le({a:?}, {b:?})");
        }
    }
}
#[test]
fn evidence_le_strength_order() {
    // inferred < cited < static < observed(n) for positive n.
    assert!(Evidence::Inferred.le(Evidence::Cited));
    assert!(Evidence::Inferred.le(Evidence::Static));
    assert!(Evidence::Inferred.le(Evidence::Observed(1)));
    assert!(Evidence::Cited.le(Evidence::Static));
    assert!(Evidence::Cited.le(Evidence::Observed(1)));
    assert!(Evidence::Static.le(Evidence::Observed(1)));

    assert!(!Evidence::Cited.le(Evidence::Inferred));
    assert!(!Evidence::Static.le(Evidence::Cited));
    assert!(!Evidence::Observed(1).le(Evidence::Static));
    assert!(!Evidence::Observed(2).le(Evidence::Observed(1)));
    assert!(Evidence::Observed(1).le(Evidence::Observed(2)));

    // Reflexive and antisymmetric on the sample set.
    for a in SAMPLE_EVIDENCE {
        assert!(a.le(a));
        for b in SAMPLE_EVIDENCE {
            if a.le(b) && b.le(a) {
                assert_eq!(a, b);
            }
        }
    }
}
#[test]
fn apply_probe_confirmed_matches_lean() {
    assert_eq!(apply_probe(true, Evidence::Inferred), Evidence::Observed(1));
    assert_eq!(apply_probe(true, Evidence::Cited), Evidence::Observed(1));
    assert_eq!(apply_probe(true, Evidence::Static), Evidence::Observed(1));
    for n in 0..=5 {
        assert_eq!(
            apply_probe(true, Evidence::Observed(n)),
            Evidence::Observed(n.saturating_add(1))
        );
    }
}
#[test]
fn apply_probe_mismatch_is_identity() {
    for e in SAMPLE_EVIDENCE {
        assert_eq!(apply_probe(false, e), e, "{e:?}");
    }
}
#[test]
fn probe_confirm_saturates_at_u32_max() {
    assert_eq!(
        apply_probe(true, Evidence::Observed(u32::MAX)),
        Evidence::Observed(u32::MAX)
    );
}
#[test]
fn element_kind_as_str_parse_roundtrips_oracle_spellings() {
    for kind in ALL_KINDS {
        let spelling = kind.as_str();
        assert_eq!(ElementKind::parse(spelling), Some(kind), "{spelling}");
    }
    assert_eq!(
        ALL_KINDS
            .iter()
            .map(|kind| kind.as_str())
            .collect::<Vec<_>>(),
        [
            "operation",
            "param",
            "requestField",
            "responseField",
            "statusCode",
            "header",
            "security",
            "description",
        ]
    );
    assert_eq!(ElementKind::parse("Operation"), None);
    assert_eq!(ElementKind::parse(""), None);
}
#[test]
fn evidence_as_str_matches_oracle_encoding() {
    assert_eq!(Evidence::Inferred.as_str(), "inferred");
    assert_eq!(Evidence::Cited.as_str(), "cited");
    assert_eq!(Evidence::Static.as_str(), "static");
    assert_eq!(Evidence::Observed(0).as_str(), "observed:0");
    assert_eq!(Evidence::Observed(3).as_str(), "observed:3");
}
