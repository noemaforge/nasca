use super::*;
use crate::core::citation::DropReason;
use crate::core::fragment::Citation;
use crate::policy::PolicyViolation;

fn citation(file: &str, start_line: u32, end_line: u32) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line,
        end_line,
        snippet: "source".to_owned(),
    }
}

fn drop_finding(reason: DropReason) -> SarifFinding {
    SarifFinding::from_drop(
        "schema:RunSummary",
        "requestField",
        "/components/schemas/RunSummary/properties/seed",
        reason.as_str(),
        Some(&citation("src/models.rs", 7, 7)),
    )
}

#[test]
fn every_drop_reason_maps_to_a_rule_and_error_level() {
    let expected = [
        (DropReason::FileMissing, "nasca/drop/file-missing"),
        (DropReason::RangeInvalid, "nasca/drop/range-invalid"),
        (DropReason::SpanTooWide, "nasca/drop/span-too-wide"),
        (DropReason::SnippetMismatch, "nasca/drop/snippet-mismatch"),
        (DropReason::AnchorMismatch, "nasca/drop/anchor-mismatch"),
    ];
    for (reason, rule) in expected {
        let finding = drop_finding(reason);
        assert_eq!(finding.rule_id, rule);
        assert_eq!(finding.level, SarifLevel::Error);
        assert_eq!(rule_for(rule).default_level, SarifLevel::Error);
    }
    assert_eq!(
        SarifFinding::from_drop("t", "operation", "/p", "dependencyStale", None).rule_id,
        "nasca/drop/dependency-stale"
    );
    assert_eq!(
        SarifFinding::from_drop("t", "operation", "/p", "somethingNew", None).rule_id,
        "nasca/drop/something-new"
    );
}

#[test]
fn every_port_grade_has_a_stable_rule_and_default_level() {
    let expected = [
        (PortGrade::PortDrift, "nasca/port/drift", SarifLevel::Error),
        (PortGrade::PortAdded, "nasca/port/added", SarifLevel::Error),
        (
            PortGrade::PortMissing,
            "nasca/port/missing",
            SarifLevel::Error,
        ),
        (
            PortGrade::EvidenceMissing,
            "nasca/port/evidence-missing",
            SarifLevel::Error,
        ),
        (
            PortGrade::FingerprintSkew,
            "nasca/port/fingerprint-skew",
            SarifLevel::Error,
        ),
        (
            PortGrade::OutOfScope,
            "nasca/port/out-of-scope",
            SarifLevel::Note,
        ),
    ];
    for (grade, rule, level) in expected {
        assert_eq!(port_rule_id(grade), rule);
        assert_eq!(rule_for(rule).default_level, level);
        assert_eq!(rule_for(rule).help_uri, HELP_PORTING);
    }
}

#[test]
fn citation_location_is_repo_relative_one_based_and_clamped() {
    let finding = drop_finding(DropReason::SnippetMismatch);
    let result = finding.to_result(0, finding.fingerprint());
    assert_eq!(result.locations.len(), 1);
    let location = &result.locations[0].physical_location;
    assert_eq!(location.artifact_location.uri, "src/models.rs");
    assert_eq!(location.artifact_location.uri_base_id, "%SRCROOT%");
    assert_eq!(location.region.as_ref().unwrap().start_line, 7);
    assert_eq!(location.region.as_ref().unwrap().end_line, 7);

    let clamped = Citation {
        file: "src/a b.rs".to_owned(),
        start_line: 0,
        end_line: 0,
        snippet: "x".to_owned(),
    };
    let finding = SarifFinding::from_drop("t", "operation", "/p", "fileMissing", Some(&clamped));
    let result = finding.to_result(0, finding.fingerprint());
    let location = &result.locations[0].physical_location;
    assert_eq!(location.region.as_ref().unwrap().start_line, 1);
    assert_eq!(location.region.as_ref().unwrap().end_line, 1);
    assert_eq!(location.artifact_location.uri, "src/a%20b.rs");
}

#[test]
fn finding_without_citation_has_no_location_and_names_pointer() {
    let finding = SarifFinding::from_drop("t", "operation", "/paths/~1x/get", "fileMissing", None);
    assert!(finding.message.contains("/paths/~1x/get"));
    let result = finding.to_result(0, finding.fingerprint());
    assert!(result.locations.is_empty());
    assert_eq!(result.properties["pointer"], "/paths/~1x/get");
    assert_eq!(result.properties["verdict"], "fileMissing");
}

#[test]
fn fingerprints_are_stable_and_distinct_per_finding() {
    let first = drop_finding(DropReason::SnippetMismatch);
    let again = drop_finding(DropReason::SnippetMismatch);
    assert_eq!(first.fingerprint(), again.fingerprint());

    let other_pointer = SarifFinding::from_drop(
        "schema:RunSummary",
        "requestField",
        "/components/schemas/RunSummary/properties/id",
        DropReason::SnippetMismatch.as_str(),
        Some(&citation("src/models.rs", 7, 7)),
    );
    let other_task = SarifFinding::from_drop(
        "schema:Other",
        "requestField",
        "/components/schemas/RunSummary/properties/seed",
        DropReason::SnippetMismatch.as_str(),
        Some(&citation("src/models.rs", 7, 7)),
    );
    let other_line = SarifFinding::from_drop(
        "schema:RunSummary",
        "requestField",
        "/components/schemas/RunSummary/properties/seed",
        DropReason::SnippetMismatch.as_str(),
        Some(&citation("src/models.rs", 8, 8)),
    );
    assert_ne!(first.fingerprint(), other_pointer.fingerprint());
    assert_ne!(first.fingerprint(), other_task.fingerprint());
    assert_ne!(first.fingerprint(), other_line.fingerprint());
    assert_eq!(first.fingerprint().len(), 64);
}

#[test]
fn build_is_deterministic_and_orders_results() {
    let findings = vec![
        drop_finding(DropReason::AnchorMismatch),
        drop_finding(DropReason::SnippetMismatch),
        SarifFinding::from_drop(
            "schema:A",
            "requestField",
            "/components/schemas/A/properties/z",
            DropReason::FileMissing.as_str(),
            Some(&citation("src/z.rs", 20, 20)),
        ),
        SarifFinding::from_drop(
            "schema:A",
            "requestField",
            "/components/schemas/A/properties/a",
            DropReason::FileMissing.as_str(),
            Some(&citation("src/a.rs", 2, 2)),
        ),
    ];
    let forward = SarifLog::from_findings(&findings, "0.0.0-test");
    let mut reversed = findings;
    reversed.reverse();
    let backward = SarifLog::from_findings(&reversed, "0.0.0-test");
    assert_eq!(forward, backward);

    let results = &forward.runs[0].results;
    let keys: Vec<(&str, &str, u32, &str)> = results
        .iter()
        .map(|result| {
            let location = &result.locations[0].physical_location;
            (
                result.rule_id.as_str(),
                location.artifact_location.uri.as_str(),
                location.region.as_ref().unwrap().start_line,
                result.properties["pointer"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        keys,
        vec![
            (
                "nasca/drop/anchor-mismatch",
                "src/models.rs",
                7,
                "/components/schemas/RunSummary/properties/seed"
            ),
            (
                "nasca/drop/file-missing",
                "src/a.rs",
                2,
                "/components/schemas/A/properties/a"
            ),
            (
                "nasca/drop/file-missing",
                "src/z.rs",
                20,
                "/components/schemas/A/properties/z"
            ),
            (
                "nasca/drop/snippet-mismatch",
                "src/models.rs",
                7,
                "/components/schemas/RunSummary/properties/seed"
            ),
        ]
    );
}

#[test]
fn duplicate_fingerprints_are_collapsed() {
    let finding = drop_finding(DropReason::SnippetMismatch);
    let log = SarifLog::from_findings(&[finding.clone(), finding], "0.0.0-test");
    assert_eq!(log.runs[0].results.len(), 1);
}

#[test]
fn rules_are_sorted_and_rule_index_matches() {
    let findings = vec![
        drop_finding(DropReason::SnippetMismatch),
        SarifFinding::new(
            "nasca/policy/drop-rate",
            SarifLevel::Error,
            "policy drop_rate",
        ),
        SarifFinding::from_drop("t", "operation", "/p", "fileMissing", None),
    ];
    let log = SarifLog::from_findings(&findings, "0.0.0-test");
    let rules = &log.runs[0].tool.driver.rules;
    let ids: Vec<&str> = rules.iter().map(|rule| rule.id.as_str()).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted);
    for result in &log.runs[0].results {
        assert_eq!(rules[result.rule_index].id, result.rule_id);
    }
}

#[test]
fn semantic_type_policy_hygiene_path_and_completeness_rules() {
    let semantic = SarifFinding::from_semantic(
        &crate::semantic_checks::SemanticFinding {
            kind: crate::semantic_checks::SemanticCheckKind::StatusCodeMismatch,
            confidence: crate::semantic_checks::Confidence::Error,
            task_id: "route:GET /runs".to_owned(),
            target_key: "GET /runs".to_owned(),
            pointer: "/paths/~1runs/get/responses/418".to_owned(),
            element_kind: "statusCode".to_owned(),
            detail: "handler never returns 418".to_owned(),
            expected: Some("200".to_owned()),
            observed: Some("418".to_owned()),
        },
        None,
    );
    assert_eq!(semantic.rule_id, "nasca/semantic/status-code-mismatch");
    assert_eq!(semantic.level, SarifLevel::Warning);
    assert_eq!(semantic.verdict.as_deref(), Some("error"));

    let mismatch = TypeMismatch {
        schema: "RunSummary".to_owned(),
        property: "seed".to_owned(),
        pointer: "/components/schemas/RunSummary/properties/seed".to_owned(),
        source_type: Some("integer".to_owned()),
        drafted_type: Some("string".to_owned()),
        source_required: true,
        drafted_required: true,
    };
    let mismatch =
        SarifFinding::from_type_mismatch(&mismatch, Some(&citation("src/models.rs", 7, 7)));
    assert_eq!(mismatch.rule_id, "nasca/type-mismatch");
    assert_eq!(mismatch.level, SarifLevel::Warning);
    assert_eq!(mismatch.properties["mismatchKind"], "type");
    assert!(
        mismatch
            .message
            .contains("/components/schemas/RunSummary/properties/seed"),
        "{}",
        mismatch.message
    );

    let policy = SarifFinding::from_policy_violation(&PolicyViolation {
        rule: "route_coverage".to_owned(),
        limit: json!(8000),
        actual: json!(5000),
        source: "policy".to_owned(),
        message: "route coverage 50.0% is below 80.0%".to_owned(),
    });
    assert_eq!(policy.rule_id, "nasca/policy/route-coverage");
    assert_eq!(policy.level, SarifLevel::Error);
    assert!(policy.citation.is_none());

    let hygiene = HygieneFinding {
        kind: "missing-response-schema".to_owned(),
        task_id: "route:GET /runs".to_owned(),
        target_key: "GET /runs".to_owned(),
        pointer: "/paths/~1runs/get/responses/200".to_owned(),
        element_kind: "responseField".to_owned(),
        detail: "response has no schema".to_owned(),
        dedup_key: "missing-response-schema|route:GET /runs|/p".to_owned(),
        expected: Some("a schema".to_owned()),
        observed: Some("none".to_owned()),
    };
    assert_eq!(
        SarifFinding::from_hygiene_finding(&hygiene, None).rule_id,
        "nasca/hygiene/missing-response-schema"
    );
    let mut path = hygiene.clone();
    path.kind = "missing-path-parameter".to_owned();
    let path = SarifFinding::from_path_finding(&path, None);
    assert_eq!(path.rule_id, "nasca/path/missing-path-parameter");
    assert_eq!(path.level, SarifLevel::Error);

    let row = CompletenessRow {
        subject: "route:GET /runs".to_owned(),
        capability: "response_schema".to_owned(),
        status: crate::completeness::CompletenessStatus::Unknown,
        reason: Some("no probe run".to_owned()),
        pointer: Some("/paths/~1runs/get/responses/200".to_owned()),
        stored_pointer: None,
    };
    let completeness = SarifFinding::from_completeness_row(&row, None).expect("unknown row");
    assert_eq!(completeness.rule_id, "nasca/completeness/unknown");
    assert_eq!(completeness.level, SarifLevel::Warning);
    assert!(completeness.message.contains("no probe run"));

    let mut known = row;
    known.status = crate::completeness::CompletenessStatus::Known;
    assert!(SarifFinding::from_completeness_row(&known, None).is_none());
}

#[test]
fn exclusion_and_stale_levels_follow_strictness() {
    let exclusion = SarifFinding::from_exclusion(
        "exclude:GET /products",
        "GET /products",
        "mounted_router_unresolved",
    );
    assert_eq!(
        exclusion.rule_id,
        "nasca/exclusion/mounted-router-unresolved"
    );
    assert!(exclusion.citation.is_none());
    assert!(exclusion.message.contains("GET /products"));

    let stale = StaleCitation {
        task_id: "schema:RunSummary".to_owned(),
        target_key: "RunSummary".to_owned(),
        pointer: "/components/schemas/RunSummary/properties/seed".to_owned(),
        element_kind: "requestField".to_owned(),
        drop_reason: "snippetMismatch".to_owned(),
        citation: Some(citation("src/models.rs", 7, 7)),
        old_snippet: Some("pub seed: u64,".to_owned()),
        new_snippet: Some("pub struct RunSummary {".to_owned()),
        dependency: None,
        dependency_reason: None,
    };
    let warn = SarifFinding::from_stale(&stale, false);
    let error = SarifFinding::from_stale(&stale, true);
    assert_eq!(warn.rule_id, "nasca/stale/snippet-mismatch");
    assert_eq!(warn.level, SarifLevel::Warning);
    assert_eq!(error.level, SarifLevel::Error);
    assert_eq!(warn.fingerprint(), error.fingerprint());
}

#[test]
fn fingerprint_discriminates_completeness_capabilities_and_evidence_errors() {
    let row = |capability: &str| CompletenessRow {
        subject: "route:GET /runs".to_owned(),
        capability: capability.to_owned(),
        status: crate::completeness::CompletenessStatus::Unknown,
        reason: None,
        pointer: None,
        stored_pointer: None,
    };
    let security = SarifFinding::from_completeness_row(&row("security"), None).expect("row");
    let live = SarifFinding::from_completeness_row(&row("live_verification"), None).expect("row");
    assert_ne!(security.fingerprint(), live.fingerprint());
    assert_ne!(
        SarifFinding::evidence_error("first problem").fingerprint(),
        SarifFinding::evidence_error("second problem").fingerprint()
    );
}

#[test]
fn uri_encoding_keeps_paths_relative_and_escapes_specials() {
    assert_eq!(encode_uri_path("src/models.rs"), "src/models.rs");
    assert_eq!(encode_uri_path("./src/models.rs"), "src/models.rs");
    assert_eq!(encode_uri_path("src\\win.rs"), "src/win.rs");
    assert_eq!(encode_uri_path("src/a b%c.rs"), "src/a%20b%25c.rs");
    assert_eq!(encode_uri_path("café.rs"), "caf%C3%A9.rs");
}

#[test]
fn kebab_handles_camel_snake_and_noise() {
    assert_eq!(kebab("fileMissing"), "file-missing");
    assert_eq!(
        kebab("mounted_router_unresolved"),
        "mounted-router-unresolved"
    );
    assert_eq!(kebab("type_and_required"), "type-and-required");
    assert_eq!(kebab("route_coverage"), "route-coverage");
    assert_eq!(kebab(""), "other");
    assert_eq!(kebab("!!!"), "other");
}

#[test]
fn non_relative_citation_paths_have_no_location() {
    for file in [
        "/etc/passwd",
        "../secret.rs",
        "src/../../x.rs",
        "./src/lib.rs",
        "",
    ] {
        let citation = citation(file, 1, 1);
        let finding =
            SarifFinding::from_drop("t", "operation", "/p", "fileMissing", Some(&citation));
        let result = finding.to_result(0, finding.fingerprint());
        assert!(result.locations.is_empty(), "{file:?}");
    }
}

#[test]
fn mount_gaps_cover_router_and_cycle_reasons() {
    for reason in [
        "mounted_router_unresolved",
        "unresolved_method_router",
        "method_router_variable",
        "mounted_router_cycle",
        "mount_prefix_too_long",
    ] {
        assert!(is_mount_gap(reason), "{reason}");
    }
    for reason in [
        "route_service",
        "dynamic_url",
        "test_code",
        "unsupported_path_template",
    ] {
        assert!(!is_mount_gap(reason), "{reason}");
    }
}

#[test]
fn provenance_mismatch_is_exported_and_strict_raises_level() {
    let provenance = crate::standalone::StandaloneProvenance {
        recorded_commit: Some("aaaa".to_owned()),
        head: Some("bbbb".to_owned()),
        matches_head: Some(false),
        nasca_version: None,
        generated_at: None,
    };
    let report = |strict| StandaloneReport {
        mode: "standalone".to_owned(),
        spec: std::path::PathBuf::from("openapi.yaml"),
        evidence: std::path::PathBuf::from("evidence.json"),
        repo: std::path::PathBuf::from("."),
        strict,
        spec_sha256: String::new(),
        evidence_sha256: String::new(),
        provenance: provenance.clone(),
        checked: 0,
        valid: 0,
        stale: Vec::new(),
        missing_evidence: Vec::new(),
        orphan_evidence: Vec::new(),
        observed_resets: Vec::new(),
        evidence_errors: Vec::new(),
        exit_code: 0,
    };
    let findings = SarifFinding::all_from_standalone(&report(false));
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].rule_id, "nasca/standalone/provenance-mismatch");
    assert_eq!(findings[0].level, SarifLevel::Warning);
    assert!(findings[0].message.contains("aaaa"));
    assert!(findings[0].message.contains("bbbb"));
    assert_eq!(
        SarifFinding::all_from_standalone(&report(true))[0].level,
        SarifLevel::Error
    );

    // A matching or unknown provenance adds no result.
    let matching = crate::standalone::StandaloneProvenance {
        matches_head: Some(true),
        ..provenance.clone()
    };
    let report = StandaloneReport {
        provenance: matching,
        ..report(false)
    };
    assert!(SarifFinding::all_from_standalone(&report).is_empty());
}

#[test]
fn golden_compact_document() {
    let findings = vec![
        drop_finding(DropReason::SnippetMismatch),
        SarifFinding::from_semantic(
            &crate::semantic_checks::SemanticFinding {
                kind: crate::semantic_checks::SemanticCheckKind::StatusCodeMismatch,
                confidence: crate::semantic_checks::Confidence::Review,
                task_id: "route:GET /runs".to_owned(),
                target_key: "GET /runs".to_owned(),
                pointer: "/paths/~1runs/get/responses/418".to_owned(),
                element_kind: "statusCode".to_owned(),
                detail: "documented 418 is not returned".to_owned(),
                expected: None,
                observed: None,
            },
            None,
        ),
    ];
    let log = SarifLog::from_findings(&findings, "0.0.0-test");
    let value = serde_json::to_value(&log).expect("serialize");
    let expected = serde_json::json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "nasca",
                    "informationUri": "https://vimanam.dev/nasca",
                    "version": "0.0.0-test",
                    "rules": [
                        {
                            "id": "nasca/drop/snippet-mismatch",
                            "name": "NascaDropSnippetMismatch",
                            "shortDescription": {"text": "Cited snippet does not match the source"},
                            "fullDescription": {"text": "The citation gate dropped an element because the cited snippet is not the source text at the cited range."},
                            "defaultConfiguration": {"level": "error"},
                            "helpUri": "https://vimanam.dev/nasca/evidence-and-citations/"
                        },
                        {
                            "id": "nasca/semantic/status-code-mismatch",
                            "name": "NascaSemanticStatusCodeMismatch",
                            "shortDescription": {"text": "Documented status code disagrees with the handler"},
                            "fullDescription": {"text": "A documented response status is not supported by the handler's explicit return markers, an explicit handler status is undocumented, a range/default key hides an exact code, or a status has no schema or content note (issue #101)."},
                            "defaultConfiguration": {"level": "warning"},
                            "helpUri": "https://vimanam.dev/nasca/trust-model/"
                        }
                    ]
                }
            },
            "results": [
                {
                    "ruleId": "nasca/drop/snippet-mismatch",
                    "ruleIndex": 0,
                    "level": "error",
                    "message": {"text": "citation gate dropped requestField /components/schemas/RunSummary/properties/seed (snippetMismatch)"},
                    "locations": [{
                        "physicalLocation": {
                            "artifactLocation": {"uri": "src/models.rs", "uriBaseId": "%SRCROOT%"},
                            "region": {"startLine": 7, "endLine": 7}
                        }
                    }],
                    "partialFingerprints": {"nascaFinding/v1": findings[0].fingerprint()},
                    "properties": {
                        "evidence": "requestField",
                        "pointer": "/components/schemas/RunSummary/properties/seed",
                        "targetKey": "schema:RunSummary",
                        "taskId": "schema:RunSummary",
                        "verdict": "snippetMismatch"
                    }
                },
                {
                    "ruleId": "nasca/semantic/status-code-mismatch",
                    "ruleIndex": 1,
                    "level": "warning",
                    "message": {"text": "status-code-mismatch at /paths/~1runs/get/responses/418: documented 418 is not returned"},
                    "partialFingerprints": {"nascaFinding/v1": findings[1].fingerprint()},
                    "properties": {
                        "confidence": "review",
                        "evidence": "statusCode",
                        "pointer": "/paths/~1runs/get/responses/418",
                        "targetKey": "GET /runs",
                        "taskId": "route:GET /runs",
                        "verdict": "review"
                    }
                }
            ]
        }]
    });
    assert_eq!(value, expected);
}
