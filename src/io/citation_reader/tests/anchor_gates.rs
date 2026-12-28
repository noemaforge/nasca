use super::*;
use crate::core::citation::{SourceKind, VerifyResult, verify_element};
use crate::core::evidence::{ElementKind, Evidence};
use crate::core::fragment::description_evidence;

#[test]
fn matching_anchor_keeps_citation() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
    let check = reader.verify_citation(&cite("main.rs", 1, 4, snippet), &|text| {
        text.contains("handler") && text.contains("Json")
    });
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);
    assert_eq!(
        verify_element(SourceKind::LlmDraft, check.facts),
        VerifyResult::Kept(crate::core::evidence::Evidence::Cited)
    );
}
#[test]
fn failing_anchor_drops_with_reason() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_citation(&cite("main.rs", 1, 1, "fn handler() {"), &|text| {
        text.contains("StatusCode::CREATED")
    });
    assert!(!check.facts.anchor_matches);
    assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
    assert_eq!(check.drop_reason(), Some(DropReason::AnchorMismatch));
    assert_eq!(
        verify_element(SourceKind::LlmDraft, check.facts),
        VerifyResult::Dropped(DropReason::AnchorMismatch)
    );
}
#[test]
fn no_snippet_mode_skips_text_comparison_but_keeps_range_and_anchor() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    // The snippet does not match the file text, but portable verification
    // has no snippet at all: only the range and the anchor are checked.
    let cited = cite("main.rs", 1, 2, "not the file text");
    let check = reader
        .verify_citation_without_snippet(&cited, Some(&|text, _language| text.contains("handler")));
    assert!(check.facts.file_exists);
    assert!(check.facts.range_valid);
    assert!(check.facts.span_within_cap);
    assert!(check.facts.snippet_matches, "vacuously true: no snippet");
    assert!(check.facts.anchor_matches);
    assert_eq!(check.failure, None);

    let mismatched = reader.verify_citation_without_snippet(
        &cited,
        Some(&|text, _language| text.contains("StatusCode::CREATED")),
    );
    assert_eq!(mismatched.failure, Some(CitationFailure::AnchorMismatch));
    assert_eq!(mismatched.drop_reason(), Some(DropReason::AnchorMismatch));

    let out_of_range = cite("main.rs", 40, 40, "");
    let check = reader.verify_citation_without_snippet(&out_of_range, None);
    assert_eq!(check.drop_reason(), Some(DropReason::RangeInvalid));

    let long = "line\n".repeat(20);
    let (_long_dir, long_reader) = repo_with_file("long.rs", &long);
    let too_wide = cite("long.rs", 1, 20, "");
    let check = long_reader.verify_citation_without_snippet(&too_wide, None);
    assert_eq!(check.drop_reason(), Some(DropReason::SpanTooWide));
}
#[test]
fn comment_only_anchor_does_not_count() {
    // The snippet matches verbatim, but the identifier lives only in a
    // comment, which rule 4 strips before the anchor check.
    let (_dir, reader) = repo_with_file("main.rs", "let y = 2; // field_x is required\n");
    let check = reader.verify_citation(
        &cite("main.rs", 1, 1, "let y = 2; // field_x is required"),
        &|text| text.contains("field_x"),
    );
    assert!(check.facts.snippet_matches);
    assert!(!check.facts.anchor_matches);
    assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));

    // Control: the same predicate over real code passes.
    let (_dir, reader) = repo_with_file("main.rs", "let field_x = 2;\n");
    let check = reader.verify_citation(&cite("main.rs", 1, 1, "let field_x = 2;"), &|text| {
        text.contains("field_x")
    });
    assert_eq!(check.facts, all_true());
}
#[test]
fn hash_comment_only_anchor_does_not_count() {
    let (_dir, reader) = repo_with_file("view.py", "count = 1  # field_x default\n");
    let check = reader.verify_citation(
        &cite("view.py", 1, 1, "count = 1  # field_x default"),
        &|text| text.contains("field_x"),
    );
    assert!(!check.facts.anchor_matches);
    assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
}
#[test]
fn python_dict_key_anchors_survive_while_comment_anchor_does_not() {
    let line = "data = {\"field_a\": 1, 'field_b': 2}  # field_c";
    let (_dir, reader) = repo_with_file("view.py", &format!("{line}\n"));
    let check = reader.verify_citation(&cite("view.py", 1, 1, line), &|text| {
        text.contains("field_a") && text.contains("field_b") && !text.contains("field_c")
    });
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);

    // The same predicate fails if only the comment carries the field name.
    let check = reader.verify_citation(&cite("view.py", 1, 1, line), &|text| {
        text.contains("field_c")
    });
    assert!(!check.facts.anchor_matches);
    assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
}
#[test]
fn python_line_leading_rust_attribute_comment_is_stripped() {
    let (_dir, reader) = repo_with_file("view.py", "#[secret_field]\n");
    let check = reader.verify_citation(&cite("view.py", 1, 1, "#[secret_field]"), &|text| {
        text.contains("secret_field")
    });
    assert!(check.facts.snippet_matches);
    assert!(!check.facts.anchor_matches);
    assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
}
#[test]
fn serde_rename_survives_comment_stripping() {
    let content = "#[serde(rename = \"runSummary\")]\npub struct RunSummary {\n";
    let (_dir, reader) = repo_with_file("domain.rs", content);
    let check = reader.verify_citation(&cite("domain.rs", 1, 2, content.trim_end()), &|text| {
        text.contains("runSummary")
    });
    assert_eq!(check.facts, all_true());
}
#[test]
fn anchor_not_evaluated_when_earlier_rule_fails() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    // Bad range: the panicking predicate must never run.
    let check = reader.verify_citation(&cite("main.rs", 9, 9, "anything"), &|_| {
        panic!("anchor must not run when an earlier rule fails")
    });
    assert!(!check.facts.range_valid);
    assert!(!check.facts.anchor_matches);
}
#[test]
fn failure_detail_agrees_with_core_gate() {
    // For every failure variant, the detail's DropReason must equal what
    // the core gate derives from the matching facts, so the two cannot
    // drift apart. Facts are built so each rule is the first failure.
    fn facts(file: bool, range: bool, span: bool, snippet: bool, anchor: bool) -> CitationFacts {
        CitationFacts {
            file_exists: file,
            range_valid: range,
            span_within_cap: span,
            snippet_matches: snippet,
            anchor_matches: anchor,
        }
    }
    let file_missing = facts(false, true, true, true, true);
    let cases = [
        (
            CitationFailure::AbsolutePath {
                cited: "/etc/passwd".to_owned(),
            },
            file_missing,
        ),
        (
            CitationFailure::ParentTraversal {
                cited: "../x.rs".to_owned(),
            },
            file_missing,
        ),
        (
            CitationFailure::EscapingSymlink {
                cited: "alias.rs".to_owned(),
                resolved: PathBuf::from("/elsewhere/x.rs"),
            },
            file_missing,
        ),
        (
            CitationFailure::NotARegularFile {
                resolved: PathBuf::from("/repo/sub"),
            },
            file_missing,
        ),
        (
            CitationFailure::FileMissing {
                cited: "gone.rs".to_owned(),
            },
            file_missing,
        ),
        (
            CitationFailure::UnreadableFile {
                resolved: PathBuf::from("/repo/x.rs"),
                kind: ErrorKind::PermissionDenied,
            },
            file_missing,
        ),
        (
            CitationFailure::RangeInvalid {
                start_line: 0,
                end_line: 1,
                total_lines: 4,
            },
            facts(true, false, true, true, true),
        ),
        (
            CitationFailure::SpanTooWide {
                start_line: 1,
                end_line: 17,
                diff: 16,
            },
            facts(true, true, false, true, true),
        ),
        (
            CitationFailure::SnippetMismatch {
                start_line: 1,
                end_line: 4,
            },
            facts(true, true, true, false, true),
        ),
        (
            CitationFailure::AnchorMismatch,
            facts(true, true, true, true, false),
        ),
    ];
    for (failure, facts) in cases {
        let derived = match verify_element(SourceKind::LlmDraft, facts) {
            VerifyResult::Kept(_) => None,
            VerifyResult::Dropped(reason) => Some(reason),
        };
        assert_eq!(
            derived,
            Some(failure.drop_reason()),
            "failure = {failure:?}"
        );
        assert!(!failure.to_string().is_empty(), "failure = {failure:?}");
    }

    // A passing check has no drop reason at all.
    let check = CitationCheck {
        facts: all_true(),
        failure: None,
    };
    assert_eq!(check.drop_reason(), None);
}
#[test]
fn facts_compose_with_core_verify_element() {
    let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
    let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);
    let snippet: String = (1..=17u32)
        .map(|i| format!("L{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");

    let span_check = reader.verify_facts(&cite("big.rs", 1, 17, &snippet));
    assert_eq!(
        verify_element(SourceKind::LlmDraft, span_check.facts),
        VerifyResult::Dropped(DropReason::SpanTooWide)
    );

    let missing_check = reader.verify_facts(&cite("gone.rs", 1, 1, "L01"));
    assert_eq!(
        verify_element(SourceKind::LlmDraft, missing_check.facts),
        VerifyResult::Dropped(DropReason::FileMissing)
    );
}
#[test]
fn error_display_and_source() {
    let (dir, _reader) = repo_with_file("main.rs", SAMPLE);
    let err = CitationReader::new(dir.path().join("main.rs"))
        .expect_err("repo root is a file, not a directory");
    assert!(err.to_string().contains("not a directory"));
    assert!(err.source().is_none());

    let err = CitationReader::new(dir.path().join("nope")).expect_err("repo root is missing");
    assert!(err.to_string().contains("missing or unreadable"));
    assert!(err.source().is_some());
}
#[test]
fn description_is_gated_on_verified_parent() {
    assert!(!description_allowed(false));
    assert!(description_allowed(true));
    assert_eq!(description_evidence(false), None);
    assert_eq!(description_evidence(true), Some(Evidence::Inferred));

    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let rules = AnchorRules::empty();
    let citation = cite("main.rs", 1, 1, "fn handler() {");

    // Cited description: denied parent -> AnchorMismatch; allowed -> Cited.
    let denied = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Description,
            "/description",
            citation.clone(),
            AnchorTarget::description(false),
        ),
        &rules,
    );
    let dropped = denied
        .drop_record()
        .expect("description without parent must drop");
    assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);
    assert_eq!(dropped.element_kind, ElementKind::Description);
    assert_eq!(dropped.citation, Some(citation.clone()));

    let allowed = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Description,
            "/description",
            citation,
            AnchorTarget::description(true),
        ),
        &rules,
    );
    match allowed {
        ElementResult::Kept(kept) => {
            assert_eq!(kept.element_kind, ElementKind::Description);
            assert_eq!(kept.evidence, Evidence::Cited);
        }
        other => panic!("description under verified parent should pass: {other:?}"),
    }

    // Uncited description via the dedicated entry point: verified parent
    // keeps Inferred evidence, denied parent drops with AnchorMismatch.
    let uncited_allowed = reader.verify_description("route", "/description", true);
    match uncited_allowed {
        ElementResult::Kept(kept) => {
            assert_eq!(kept.element_kind, ElementKind::Description);
            assert_eq!(kept.evidence, Evidence::Inferred);
            assert_eq!(kept.citation, None);
            assert!(kept.check.passed());
        }
        other => panic!("uncited description under verified parent: {other:?}"),
    }
    let uncited_denied = reader.verify_description("route", "/description", false);
    let dropped = uncited_denied
        .drop_record()
        .expect("uncited description without parent must drop");
    assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);
    assert_eq!(dropped.citation, None);
    assert_eq!(dropped.check.failure, Some(CitationFailure::AnchorMismatch));

    // Same via the generic API with an explicit source kind.
    let via_request = reader.verify_element_citation(
        &ElementRequest::new_uncited(
            "route",
            ElementKind::Description,
            "/description",
            SourceKind::LlmDraft,
            AnchorTarget::description(true),
        ),
        &rules,
    );
    match via_request {
        ElementResult::Kept(kept) => {
            assert_eq!(kept.evidence, Evidence::Inferred);
            assert_eq!(kept.citation, None);
        }
        other => panic!("uncited description request should pass: {other:?}"),
    }

    // Any other uncited element kind fails closed.
    let uncited_field = reader.verify_element_citation(
        &ElementRequest::new_uncited(
            "route",
            ElementKind::RequestField,
            "/properties/id",
            SourceKind::LlmDraft,
            AnchorTarget::identifier("id"),
        ),
        &rules,
    );
    assert_eq!(
        uncited_field.drop_record().map(|d| d.drop_reason),
        Some(DropReason::FileMissing)
    );
}
#[test]
fn deterministic_static_description_gate_is_enforced_for_every_source_kind() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let rules = AnchorRules::empty();
    let citation = cite("main.rs", 1, 1, "fn handler() {");

    // Cited DeterministicStatic description without a verified parent is
    // dropped: the Description gate overrides the static exemption.
    let denied = reader.verify_element_citation(
        &request_with_source(
            "route",
            ElementKind::Description,
            "/description",
            SourceKind::DeterministicStatic,
            citation.clone(),
            AnchorTarget::description(false),
        ),
        &rules,
    );
    let dropped = denied
        .drop_record()
        .expect("static description without parent must drop");
    assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch);

    // Uncited DeterministicStatic description is also gated.
    let denied_uncited = reader.verify_element_citation(
        &ElementRequest::new_uncited(
            "route",
            ElementKind::Description,
            "/description",
            SourceKind::DeterministicStatic,
            AnchorTarget::description(false),
        ),
        &rules,
    );
    assert_eq!(
        denied_uncited.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Verified parent keeps the uncited description as Inferred.
    let allowed_uncited = reader.verify_element_citation(
        &ElementRequest::new_uncited(
            "route",
            ElementKind::Description,
            "/description",
            SourceKind::DeterministicStatic,
            AnchorTarget::description(true),
        ),
        &rules,
    );
    match allowed_uncited {
        ElementResult::Kept(kept) => assert_eq!(kept.evidence, Evidence::Inferred),
        other => panic!("verified-parent static description should pass: {other:?}"),
    }

    // Structural DeterministicStatic elements keep the documented core
    // exemption: an anchor mismatch still yields Kept(Static).
    let (_model_dir, model_reader) =
        repo_with_file("model.rs", "pub struct Run {\n    pub id: String,\n}\n");
    let kept_static = model_reader.verify_element_citation(
        &request_with_source(
            "schema:Run",
            ElementKind::RequestField,
            "/properties/missing",
            SourceKind::DeterministicStatic,
            cite("model.rs", 2, 2, "    pub id: String,"),
            AnchorTarget::identifier("missing"),
        ),
        &rules,
    );
    match kept_static {
        ElementResult::Kept(kept) => {
            assert_eq!(kept.evidence, Evidence::Static);
            assert!(!kept.check.facts.anchor_matches);
        }
        other => panic!("structural static element should stay kept: {other:?}"),
    }
}
#[test]
fn comment_only_anchors_fail_for_every_element_kind() {
    let rust = "\
// .route(\"/api/x\", get(handler))
// 404
// requires_auth
// field_x
let y = 2;
";
    let (_dir, reader) = repo_with_file("server.rs", rust);
    let rules = axum_rules();
    let cases = [
        (
            ElementKind::Operation,
            AnchorTarget::operation("GET", "/api/x"),
            cite("server.rs", 1, 1, "// .route(\"/api/x\", get(handler))"),
        ),
        (
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
            cite("server.rs", 2, 2, "// 404"),
        ),
        (
            ElementKind::Security,
            AnchorTarget::security(),
            cite("server.rs", 3, 3, "// requires_auth"),
        ),
        (
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
            cite("server.rs", 4, 4, "// field_x"),
        ),
    ];
    for (kind, target, citation) in cases {
        let result = reader.verify_element_citation(
            &request("task", kind, "/pointer", citation.clone(), target),
            &rules,
        );
        let dropped = result.drop_record().expect("comment-only anchor must drop");
        assert_eq!(dropped.drop_reason, DropReason::AnchorMismatch, "{kind:?}");
        assert_eq!(dropped.element_kind, kind);
        assert_eq!(dropped.citation, Some(citation));
    }
}
#[test]
fn element_drop_records_and_batch_conservation() {
    let (_dir, reader) = repo_with_file(
        "server.rs",
        "let app = Router::new()\n    .route(\"/api/runs\", get(get_runs).post(post_run))\n",
    );
    fs::write(
        _dir.path().join("model.rs"),
        "pub struct Run {\n    pub id: String,\n}\n",
    )
    .expect("write model.rs");
    let rules = axum_rules();

    let route = cite(
        "server.rs",
        2,
        2,
        "    .route(\"/api/runs\", get(get_runs).post(post_run))",
    );
    let field = cite("model.rs", 2, 2, "    pub id: String,");
    let mut wide_snippet = String::new();
    for i in 1..=17 {
        if i > 1 {
            wide_snippet.push('\n');
        }
        wide_snippet.push_str(&format!("line {i}"));
    }
    let mut wide_file = String::new();
    for i in 1..=17 {
        wide_file.push_str(&format!("line {i}\n"));
    }
    fs::write(_dir.path().join("wide.rs"), wide_file).expect("write wide.rs");

    let batch = vec![
        request(
            "route:GET /api/runs",
            ElementKind::Operation,
            "/paths/~1api~1runs/get",
            route.clone(),
            AnchorTarget::operation("GET", "/api/runs"),
        ),
        request(
            "route:GET /api/runs",
            ElementKind::ResponseField,
            "/components/schemas/Run/properties/missing",
            field.clone(),
            AnchorTarget::identifier("missing"),
        ),
        request(
            "route:GET /api/runs",
            ElementKind::RequestField,
            "/properties/id",
            cite("../secret.rs", 1, 1, "secret"),
            AnchorTarget::identifier("id"),
        ),
        request(
            "route:GET /api/runs",
            ElementKind::StatusCode,
            "/responses/404",
            route.clone(),
            AnchorTarget::status_code(404),
        ),
        request(
            "route:GET /api/runs",
            ElementKind::ResponseField,
            "/properties/id",
            cite("model.rs", 2, 2, "    pub nope: String,"),
            AnchorTarget::identifier("id"),
        ),
        request(
            "route:GET /api/runs",
            ElementKind::ResponseField,
            "/properties/id",
            cite("model.rs", 99, 99, "anything"),
            AnchorTarget::identifier("id"),
        ),
        request(
            "route:GET /api/runs",
            ElementKind::ResponseField,
            "/properties/wide",
            cite("wide.rs", 1, 17, &wide_snippet),
            AnchorTarget::identifier("line 1"),
        ),
    ];

    let result = reader.verify_element_batch(&batch, &rules);
    assert_eq!(result.kept.len(), 1);
    assert_eq!(result.dropped.len(), 6);
    assert_eq!(result.kept.len() + result.dropped.len(), batch.len());
    assert_eq!(result.kept[0].task_id, "route:GET /api/runs");
    assert_eq!(result.kept[0].evidence, Evidence::Cited);

    let expected = [
        (1, DropReason::AnchorMismatch),
        (2, DropReason::FileMissing),
        (3, DropReason::AnchorMismatch),
        (4, DropReason::SnippetMismatch),
        (5, DropReason::RangeInvalid),
        (6, DropReason::SpanTooWide),
    ];
    for (dropped, (index, reason)) in result.dropped.iter().zip(expected) {
        let input = &batch[index];
        assert_eq!(dropped.task_id, input.task_id);
        assert_eq!(dropped.element_kind, input.kind);
        assert_eq!(dropped.pointer, input.pointer);
        assert_eq!(dropped.citation, input.citation);
        assert_eq!(dropped.drop_reason, reason, "batch index {index}");
        assert_eq!(
            dropped
                .check
                .failure
                .as_ref()
                .map(CitationFailure::drop_reason),
            Some(reason),
            "failure detail agrees with core drop reason at index {index}"
        );
        assert_eq!(dropped.check.drop_reason(), Some(reason));
    }
}
#[test]
fn path_traversal_and_confinement_still_enforced_through_element_api() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let rules = AnchorRules::empty();
    for (cited, expected_failure) in [
        ("../secret.rs", "escapes the repo root via '..'"),
        ("/etc/passwd", "absolute"),
    ] {
        let result = reader.verify_element_citation(
            &request(
                "task",
                ElementKind::RequestField,
                "/properties/id",
                cite(cited, 1, 1, "anything"),
                AnchorTarget::identifier("id"),
            ),
            &rules,
        );
        let dropped = result.drop_record().expect("traversal must be dropped");
        assert_eq!(dropped.drop_reason, DropReason::FileMissing);
        let failure = dropped.check.failure.as_ref().expect("failure detail");
        assert!(
            failure.to_string().contains(expected_failure),
            "cited {cited}: {failure}"
        );
    }
}
#[test]
fn drop_reason_and_element_kind_as_str_match_model_spellings() {
    assert_eq!(DropReason::FileMissing.as_str(), "fileMissing");
    assert_eq!(DropReason::RangeInvalid.as_str(), "rangeInvalid");
    assert_eq!(DropReason::SpanTooWide.as_str(), "spanTooWide");
    assert_eq!(DropReason::SnippetMismatch.as_str(), "snippetMismatch");
    assert_eq!(DropReason::AnchorMismatch.as_str(), "anchorMismatch");

    assert_eq!(ElementKind::Operation.as_str(), "operation");
    assert_eq!(ElementKind::Param.as_str(), "param");
    assert_eq!(ElementKind::RequestField.as_str(), "requestField");
    assert_eq!(ElementKind::ResponseField.as_str(), "responseField");
    assert_eq!(ElementKind::StatusCode.as_str(), "statusCode");
    assert_eq!(ElementKind::Header.as_str(), "header");
    assert_eq!(ElementKind::Security.as_str(), "security");
    assert_eq!(ElementKind::Description.as_str(), "description");
}
#[test]
fn citation_to_json_string_escapes_and_round_trips() {
    let citation = Citation {
        file: "sim/src/ma\"in.rs".to_owned(),
        start_line: 3,
        end_line: 5,
        snippet: "line\tone\nline \"two\" \\ end\u{0001}".to_owned(),
    };
    let json = citation_to_json_string(&citation);
    assert_eq!(
        json,
        "{\"file\":\"sim/src/ma\\\"in.rs\",\"start_line\":3,\"end_line\":5,\"snippet\":\"line\\tone\\nline \\\"two\\\" \\\\ end\\u0001\"}"
    );
    let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    assert_eq!(value["file"], "sim/src/ma\"in.rs");
    assert_eq!(value["start_line"], 3);
    assert_eq!(value["end_line"], 5);
    assert_eq!(value["snippet"], "line\tone\nline \"two\" \\ end\u{0001}");
}
#[test]
fn dropped_element_converts_to_store_drop_record() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let rules = AnchorRules::empty();
    let citation = cite("main.rs", 1, 1, "fn handler() {");
    let result = reader.verify_element_citation(
        &request(
            "route:GET /api/runs",
            ElementKind::ResponseField,
            "/components/schemas/Run/properties/missing",
            citation.clone(),
            AnchorTarget::identifier("missing"),
        ),
        &rules,
    );
    let dropped = match result {
        ElementResult::Dropped(dropped) => dropped,
        other => panic!("expected drop: {other:?}"),
    };
    let record = dropped.into_drop_record("2026-12-16T00:00:00Z");
    assert_eq!(
        record,
        DropRecord::new(
            "route:GET /api/runs",
            "responseField",
            "/components/schemas/Run/properties/missing",
            "anchorMismatch",
            citation_to_json_string(&citation),
            "2026-12-16T00:00:00Z",
        )
    );

    // Uncited description drops are loggable with a null citation.
    let denied = reader.verify_description("route:GET /api/runs", "/description", false);
    let dropped = match denied {
        ElementResult::Dropped(dropped) => dropped,
        other => panic!("expected description drop: {other:?}"),
    };
    let record = dropped.into_drop_record("2026-12-16T00:00:00Z");
    assert_eq!(record.task_id, "route:GET /api/runs");
    assert_eq!(record.element_kind, "description");
    assert_eq!(record.pointer, "/description");
    assert_eq!(record.drop_reason, "anchorMismatch");
    assert_eq!(record.citation_json, "null");
    assert_eq!(record.created_at, "2026-12-16T00:00:00Z");
    assert_eq!(record.id, None);
}
#[test]
fn anchor_target_parse_and_kind_mismatch_fail_closed() {
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::Operation, "POST /api/runs", false),
        Some(AnchorTarget::operation("POST", "/api/runs"))
    );
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::Operation, "get /api/runs", false),
        Some(AnchorTarget::operation("get", "/api/runs"))
    );
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::Operation, "GET", false),
        None
    );
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::Operation, "GET /x extra", false),
        None
    );
    // Malformed methods and paths are rejected.
    for malformed in [
        "G3T /api/runs",
        "POST api/runs",
        "POST relative",
        "/api/runs",
        "POST\n/api/runs",
    ] {
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::Operation, malformed, false),
            None,
            "operation target {malformed:?} must be rejected"
        );
    }
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::RequestField, "runSummary", false),
        Some(AnchorTarget::identifier("runSummary"))
    );
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::Header, "X-Request-ID", false),
        Some(AnchorTarget::identifier("X-Request-ID"))
    );
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::RequestField, "字段", false),
        Some(AnchorTarget::identifier("字段"))
    );
    for malformed in ["", "field name", "$ref", "---", "field\nname", "a.b"] {
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::RequestField, malformed, false),
            None,
            "identifier target {malformed:?} must be rejected"
        );
    }
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::StatusCode, "404", false),
        Some(AnchorTarget::status_code(404))
    );
    for malformed in ["nope", "+404", "-1", " 404", ""] {
        assert_eq!(
            AnchorTarget::parse_for_kind(ElementKind::StatusCode, malformed, false),
            None,
            "status target {malformed:?} must be rejected"
        );
    }
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::Security, "bearer", false),
        Some(AnchorTarget::security())
    );
    assert_eq!(
        AnchorTarget::parse_for_kind(ElementKind::Description, "summary", true),
        Some(AnchorTarget::description(true))
    );

    let rules = AnchorRules::empty();
    assert!(!rules.matches(
        ElementKind::StatusCode,
        &AnchorTarget::identifier("404"),
        "404"
    ));
    assert!(!rules.matches(
        ElementKind::RequestField,
        &AnchorTarget::status_code(404),
        "404"
    ));
    assert!(!identifier_anchor_matches("field_x", ""));
    assert!(!operation_anchor_matches("get()", "", "/x"));
}
