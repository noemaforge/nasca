use super::*;
use crate::core::evidence::Evidence;
const ALL_REASONS: [DropReason; 5] = [
    DropReason::FileMissing,
    DropReason::RangeInvalid,
    DropReason::SpanTooWide,
    DropReason::SnippetMismatch,
    DropReason::AnchorMismatch,
];
/// Build all 32 combinations of the five citation facts from a bitmask,
/// with bit 0 = `file_exists`, ..., bit 4 = `anchor_matches`.
fn facts_from_mask(mask: u8) -> CitationFacts {
    CitationFacts {
        file_exists: mask & 0b00001 != 0,
        range_valid: mask & 0b00010 != 0,
        span_within_cap: mask & 0b00100 != 0,
        snippet_matches: mask & 0b01000 != 0,
        anchor_matches: mask & 0b10000 != 0,
    }
}
fn element(source_kind: SourceKind, mask: u8) -> ProposedElement {
    ProposedElement {
        source_kind,
        facts: facts_from_mask(mask),
    }
}
#[test]
fn drop_reason_order_is_first_failing_check() {
    let all_false = CitationFacts::default();
    assert_eq!(
        verify_element(SourceKind::LlmDraft, all_false),
        VerifyResult::Dropped(DropReason::FileMissing)
    );

    // Flipping checks on one at a time yields the next reason in order.
    let mut facts = all_false;
    facts.file_exists = true;
    assert_eq!(
        verify_element(SourceKind::LlmDraft, facts),
        VerifyResult::Dropped(DropReason::RangeInvalid)
    );
    facts.range_valid = true;
    assert_eq!(
        verify_element(SourceKind::LlmDraft, facts),
        VerifyResult::Dropped(DropReason::SpanTooWide)
    );
    facts.span_within_cap = true;
    assert_eq!(
        verify_element(SourceKind::LlmDraft, facts),
        VerifyResult::Dropped(DropReason::SnippetMismatch)
    );
    facts.snippet_matches = true;
    assert_eq!(
        verify_element(SourceKind::LlmDraft, facts),
        VerifyResult::Dropped(DropReason::AnchorMismatch)
    );
    facts.anchor_matches = true;
    assert_eq!(
        verify_element(SourceKind::LlmDraft, facts),
        VerifyResult::Kept(Evidence::Cited)
    );

    // Each reason can be reached while later checks pass.
    assert_eq!(
        verify_element(
            SourceKind::LlmDraft,
            CitationFacts {
                file_exists: false,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches: true,
            }
        ),
        VerifyResult::Dropped(DropReason::FileMissing)
    );
    assert_eq!(
        verify_element(
            SourceKind::LlmDraft,
            CitationFacts {
                file_exists: true,
                range_valid: false,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches: true,
            }
        ),
        VerifyResult::Dropped(DropReason::RangeInvalid)
    );
    assert_eq!(
        verify_element(
            SourceKind::LlmDraft,
            CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: false,
                snippet_matches: true,
                anchor_matches: true,
            }
        ),
        VerifyResult::Dropped(DropReason::SpanTooWide)
    );
    assert_eq!(
        verify_element(
            SourceKind::LlmDraft,
            CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: false,
                anchor_matches: true,
            }
        ),
        VerifyResult::Dropped(DropReason::SnippetMismatch)
    );
    assert_eq!(
        verify_element(
            SourceKind::LlmDraft,
            CitationFacts {
                file_exists: true,
                range_valid: true,
                span_within_cap: true,
                snippet_matches: true,
                anchor_matches: false,
            }
        ),
        VerifyResult::Dropped(DropReason::AnchorMismatch)
    );
}
#[test]
fn filter_batch_empty() {
    assert_eq!(filter_batch(&[]), (Vec::new(), Vec::new()));
    assert_eq!(batch_counts(&[]), (0, 0));
}
#[test]
fn filter_batch_preserves_relative_order() {
    // Kept evidence order follows input order, not evidence grade.
    let kept_batch = [
        element(SourceKind::LlmDraft, 0b11111),
        element(SourceKind::DeterministicStatic, 0b00000),
        element(SourceKind::LlmDraft, 0b11111),
    ];
    assert_eq!(
        filter_batch(&kept_batch),
        (
            vec![Evidence::Cited, Evidence::Static, Evidence::Cited],
            Vec::new()
        )
    );

    // Dropped reasons preserve the relative order of failing elements.
    let dropped_batch = [
        element(SourceKind::LlmDraft, 0b00000), // fileMissing
        element(SourceKind::LlmDraft, 0b00001), // rangeInvalid
        element(SourceKind::LlmDraft, 0b00011), // spanTooWide
        element(SourceKind::LlmDraft, 0b00111), // snippetMismatch
        element(SourceKind::LlmDraft, 0b01111), // anchorMismatch
    ];
    assert_eq!(
        filter_batch(&dropped_batch),
        (
            Vec::new(),
            vec![
                DropReason::FileMissing,
                DropReason::RangeInvalid,
                DropReason::SpanTooWide,
                DropReason::SnippetMismatch,
                DropReason::AnchorMismatch,
            ]
        )
    );
}
#[test]
fn filter_batch_mixed_batch() {
    let batch = [
        // Kept static (all facts false, trusted).
        element(SourceKind::DeterministicStatic, 0b00000),
        // Dropped fileMissing (all false).
        element(SourceKind::LlmDraft, 0b00000),
        // Kept cited (all true).
        element(SourceKind::LlmDraft, 0b11111),
        // Dropped snippetMismatch (file/range/span true, snippet false).
        element(SourceKind::LlmDraft, 0b00111),
        // Dropped anchorMismatch (only anchor false).
        element(SourceKind::LlmDraft, 0b01111),
        // Kept static again.
        element(SourceKind::DeterministicStatic, 0b01010),
    ];

    let (kept, dropped) = filter_batch(&batch);
    assert_eq!(
        kept,
        vec![Evidence::Static, Evidence::Cited, Evidence::Static,]
    );
    assert_eq!(
        dropped,
        vec![
            DropReason::FileMissing,
            DropReason::SnippetMismatch,
            DropReason::AnchorMismatch,
        ]
    );
    assert_eq!(batch_counts(&batch), (3, 3));
}
#[test]
fn drop_reason_as_str_parse_roundtrips_oracle_spellings() {
    for reason in ALL_REASONS {
        let spelling = reason.as_str();
        assert_eq!(DropReason::parse(spelling), Some(reason), "{spelling}");
    }
    assert_eq!(
        ALL_REASONS
            .iter()
            .map(|reason| reason.as_str())
            .collect::<Vec<_>>(),
        [
            "fileMissing",
            "rangeInvalid",
            "spanTooWide",
            "snippetMismatch",
            "anchorMismatch",
        ]
    );
    assert_eq!(DropReason::parse("file_missing"), None);
    assert_eq!(DropReason::parse(""), None);
}
#[test]
fn verify_element_is_const_usable() {
    const RESULT: VerifyResult = verify_element(
        SourceKind::LlmDraft,
        CitationFacts {
            file_exists: true,
            range_valid: true,
            span_within_cap: true,
            snippet_matches: true,
            anchor_matches: true,
        },
    );
    assert_eq!(RESULT, VerifyResult::Kept(Evidence::Cited));

    const ALL_TRUE: bool = CitationFacts {
        file_exists: true,
        range_valid: true,
        span_within_cap: true,
        snippet_matches: true,
        anchor_matches: true,
    }
    .all();
    const {
        assert!(ALL_TRUE);
    }
}
