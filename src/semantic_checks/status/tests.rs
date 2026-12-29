use super::*;
use crate::adapters::AdapterRegistry;
use crate::core::discovery::{Method, Transport};
use crate::core::fragment::ResponseDraft;

fn citation(file: &str, start: u32, end: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: start,
        end_line: end,
        snippet: snippet.to_owned(),
    }
}

fn rules() -> CombinedAnchorRules {
    AdapterRegistry::with_builtin_adapters().anchor_rules()
}

fn response(content_type: Option<&str>, schema_ref: Option<&str>) -> ResponseDraft {
    ResponseDraft {
        items: None,
        content_type: content_type.map(str::to_owned),
        schema_ref: schema_ref.map(str::to_owned),
        properties: BTreeMap::new(),
        headers: BTreeMap::new(),
        citation: citation("src/server.rs", 2, 2, "Ok(Json(x))"),
        description: None,
        sse: None,
    }
}

fn route(responses: &[(&str, ResponseDraft)]) -> RouteFragment {
    RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: citation("src/server.rs", 1, 1, ".route(\"/api/runs\", get(h))"),
        handler_citation: citation("src/server.rs", 3, 3, "async fn h() -> Json<String> {"),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: responses
            .iter()
            .map(|(status, response)| ((*status).to_owned(), response.clone()))
            .collect(),
        security_alternatives: Vec::new(),
    }
}

#[test]
fn rust_body_window_stops_at_balanced_brace() {
    let source = "fn other() {\n}\nasync fn h() -> Json<String> {\n    if x {\n        return Json(StatusCode::NOT_FOUND);\n    }\n    Json(s)\n}\nfn later() {\n    StatusCode::IM_A_TEAPOT\n}\n";
    let handler = citation("src/server.rs", 3, 3, "async fn h() -> Json<String> {");
    let body = handler_body(source, &handler, AnchorLanguage::Rust).expect("body");
    assert!(body.contains("NOT_FOUND"));
    assert!(!body.contains("TEAPOT"));
}

#[test]
fn python_body_window_stops_at_dedent() {
    let source = "class V:\n    async def get(self, request):\n        if x:\n            return self.json_message('no', status_code=404)\n        return self.json({'ok': True})\n\n    async def other(self):\n        return self.json_message('x', status_code=500)\n";
    let handler = citation("src/view.py", 2, 2, "async def get(self, request):");
    let body = handler_body(source, &handler, AnchorLanguage::Python).expect("body");
    assert!(body.contains("404"));
    assert!(!body.contains("500"));
}

#[test]
fn unclosed_rust_body_is_skipped() {
    let source = "async fn h() {\n    if x {\n";
    let handler = citation("src/server.rs", 1, 1, "async fn h() {");
    assert!(handler_body(source, &handler, AnchorLanguage::Rust).is_none());
}

#[test]
fn evidence_collects_symbols_numbers_and_implicit_ok() {
    let body = r#"
    if missing {
        return (StatusCode::NOT_FOUND, Json(err));
    }
    let code = 202;
    res.status(204).end();
    Json(ok)
"#;
    let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
    assert!(evidence.has_explicit(404));
    assert!(evidence.has_explicit(204));
    assert!(!evidence.implicit_200.is_empty());
}

#[test]
fn markers_inside_strings_are_not_status_evidence() {
    let body = "let message = \"Json( or StatusCode::NOT_FOUND\";\n";
    let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
    assert!(evidence.is_empty(), "{evidence:?}");
}

#[test]
fn char_literals_do_not_unbalance_the_body_window() {
    let source = "fn h(c: char) -> Json<String> {\n    let brace = '{';\n    if c == '}' {\n        return Json(StatusCode::NOT_FOUND.to_string());\n    }\n    Json(brace.to_string())\n}\nfn later() {\n    let _ = StatusCode::IM_A_TEAPOT;\n}\n";
    let handler = citation("src/server.rs", 1, 1, "fn h(c: char) -> Json<String> {");
    let body = handler_body(source, &handler, AnchorLanguage::Rust).expect("body");
    assert!(body.contains("NOT_FOUND"));
    assert!(!body.contains("TEAPOT"));
}

#[test]
fn unrelated_numbers_are_not_statuses() {
    let body = "let page_size = 2000;\nlet id = 42;\n";
    let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
    assert!(evidence.is_empty(), "{evidence:?}");
}

#[test]
fn missing_explicit_handler_status_is_flagged() {
    let route = route(&[("200", response(Some("application/json"), Some("Ok")))]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::from([(404, "StatusCode::NOT_FOUND".to_owned())]),
        explicit_return: BTreeSet::from([404]),
        ..StatusEvidence::default()
    };
    let findings = derive_status_findings(&route, &evidence);
    let missing = findings
        .iter()
        .find(|finding| finding.expected.as_deref() == Some("404"))
        .expect("missing 404 finding");
    assert_eq!(missing.kind, SemanticCheckKind::StatusCodeMismatch);
    assert_eq!(missing.confidence, Confidence::Error);
    assert_eq!(missing.pointer, "/paths/GET ~1api~1runs/responses/404");
    // The handler never returns the documented 200, so that is reported
    // too (review confidence).
    assert!(
        findings
            .iter()
            .any(|finding| finding.observed.as_deref() == Some("200"))
    );
}

#[test]
fn non_return_status_witness_is_review_not_error() {
    let route = route(&[("200", response(Some("application/json"), Some("Ok")))]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::from([(404, "if status == StatusCode::NOT_FOUND".to_owned())]),
        ..StatusEvidence::default()
    };
    let findings = derive_status_findings(&route, &evidence);
    let finding = findings
        .iter()
        .find(|finding| finding.expected.as_deref() == Some("404"))
        .expect("404 finding");
    assert_eq!(finding.confidence, Confidence::Review);
}

#[test]
fn python_strings_are_masked_before_status_scanning() {
    let body =
        "        raise web.HTTPBadRequest(text='invalid status 500')\n        note = 'Json('\n";
    let evidence = handler_status_evidence(body, AnchorLanguage::Python, &rules());
    assert!(!evidence.has_explicit(500), "{evidence:?}");
    assert!(evidence.implicit_200.is_empty(), "{evidence:?}");
}

#[test]
fn status_numbers_need_value_position() {
    let body = "let status_timeout_ms = 500;\nlet status: u16 = 501;\nlet status = 503;\nlet code = StatusCode::from_u16(422);\n";
    let evidence = handler_status_evidence(body, AnchorLanguage::Rust, &rules());
    assert!(!evidence.has_explicit(500), "{evidence:?}");
    assert!(!evidence.has_explicit(501), "{evidence:?}");
    assert!(evidence.has_explicit(503), "{evidence:?}");
    assert!(evidence.has_explicit(422), "{evidence:?}");
}

#[test]
fn body_marker_inside_a_string_does_not_count() {
    let evidence = handler_status_evidence(
        "return Err((StatusCode::NOT_FOUND, \"Json(\"));\n",
        AnchorLanguage::Rust,
        &rules(),
    );
    assert!(evidence.has_explicit(404));
    assert!(!evidence.explicit_with_body.contains(&404), "{evidence:?}");
}

#[test]
fn python_return_marker_does_not_leak_into_rust_or_javascript() {
    // A Rust/JS `return` statement is not implicit-200 body evidence, even
    // though the FastAPI adapter declares the Python `return ` marker.
    for (language, body) in [
        (
            AnchorLanguage::Rust,
            "return Err((StatusCode::NOT_FOUND, \"x\"));\n",
        ),
        (
            AnchorLanguage::JavaScript,
            "return res.status(404).send('x');\n",
        ),
    ] {
        let evidence = handler_status_evidence(body, language, &rules());
        assert!(
            evidence.implicit_200.is_empty(),
            "{language:?}: {evidence:?}"
        );
    }
    let python = handler_status_evidence("    return item\n", AnchorLanguage::Python, &rules());
    assert_eq!(python.implicit_200.len(), 1, "{python:?}");
}

#[test]
fn default_or_range_covers_missing_status() {
    for status in ["default", "4XX"] {
        let route = route(&[
            ("200", response(Some("application/json"), Some("Ok"))),
            (status, response(None, None)),
        ]);
        let evidence = StatusEvidence {
            explicit: BTreeMap::from([(404, "StatusCode::NOT_FOUND".to_owned())]),
            implicit_200: Vec::new(),
            ..StatusEvidence::default()
        };
        let findings = derive_status_findings(&route, &evidence);
        assert!(
            !findings
                .iter()
                .any(|finding| finding.expected.as_deref() == Some("404")),
            "{status}: {findings:?}"
        );
    }
}

#[test]
fn documented_2xx_without_handler_marker_is_review() {
    let route = route(&[("201", response(Some("application/json"), Some("Created")))]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::new(),
        implicit_200: vec!["Json(ok)".to_owned()],
        ..StatusEvidence::default()
    };
    let findings = derive_status_findings(&route, &evidence);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].confidence, Confidence::Review);
    assert_eq!(findings[0].observed.as_deref(), Some("201"));
}

#[test]
fn documented_error_status_without_handler_marker_is_not_flagged() {
    let route = route(&[("503", response(Some("application/json"), None))]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::new(),
        implicit_200: vec!["Json(ok)".to_owned()],
        ..StatusEvidence::default()
    };
    assert!(derive_status_findings(&route, &evidence).is_empty());
}

#[test]
fn range_hiding_exact_code_is_review() {
    let route = route(&[("2XX", response(None, Some("Ok")))]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::from([(201, "StatusCode::CREATED".to_owned())]),
        implicit_200: Vec::new(),
        ..StatusEvidence::default()
    };
    let findings = derive_status_findings(&route, &evidence);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].observed.as_deref(), Some("2XX"));
    assert!(findings[0].detail.contains("201"));
}

#[test]
fn exact_documented_code_is_not_hidden_by_range() {
    let route = route(&[
        ("2XX", response(None, Some("Ok"))),
        ("201", response(None, Some("Created"))),
    ]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::from([(201, "StatusCode::CREATED".to_owned())]),
        implicit_200: Vec::new(),
        ..StatusEvidence::default()
    };
    assert!(derive_status_findings(&route, &evidence).is_empty());
}

#[test]
fn empty_response_entry_is_flagged_but_204_is_not() {
    let route = route(&[("200", response(None, None)), ("204", response(None, None))]);
    let evidence = StatusEvidence {
        implicit_200: vec!["Json(ok)".to_owned()],
        ..StatusEvidence::default()
    };
    let findings = derive_status_findings(&route, &evidence);
    assert!(
        findings.iter().any(
            |finding| finding.pointer == "/paths/GET ~1api~1runs/responses/200"
                && finding.detail.contains("no schema")
        ),
        "{findings:?}"
    );
    assert!(
        findings.iter().all(
            |finding| !(finding.pointer == "/paths/GET ~1api~1runs/responses/204"
                && finding.detail.contains("no schema"))
        ),
        "204 is contentless by definition: {findings:?}"
    );

    // Without body evidence an empty status entry is not reported.
    assert!(derive_status_findings(&route, &StatusEvidence::default()).is_empty());
}

#[test]
fn correct_draft_produces_no_finding() {
    let route = route(&[
        ("200", response(Some("application/json"), Some("Ok"))),
        ("404", response(Some("application/json"), Some("Error"))),
    ]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::from([(404, "StatusCode::NOT_FOUND".to_owned())]),
        implicit_200: vec!["Json(ok)".to_owned()],
        ..StatusEvidence::default()
    };
    assert!(derive_status_findings(&route, &evidence).is_empty());
}

#[test]
fn results_are_deterministic() {
    let route = route(&[("200", response(Some("application/json"), Some("Ok")))]);
    let evidence = StatusEvidence {
        explicit: BTreeMap::from([
            (404, "StatusCode::NOT_FOUND".to_owned()),
            (500, "StatusCode::INTERNAL_SERVER_ERROR".to_owned()),
        ]),
        implicit_200: Vec::new(),
        ..StatusEvidence::default()
    };
    let first = derive_status_findings(&route, &evidence);
    let second = derive_status_findings(&route, &evidence);
    assert_eq!(first, second);
    let codes: Vec<&str> = first
        .iter()
        .filter(|finding| finding.observed.as_deref() == Some("not documented"))
        .filter_map(|finding| finding.expected.as_deref())
        .collect();
    assert_eq!(codes, vec!["404", "500"]);
}

#[test]
fn express_numeric_statuses_are_collected() {
    let body = "if (!user) {\n  return res.status(404).json({ error: 'missing' });\n}\nres.status(201).json(user);";
    let evidence = handler_status_evidence(body, AnchorLanguage::JavaScript, &rules());
    assert!(evidence.has_explicit(404));
    assert!(evidence.has_explicit(201));
}

#[test]
fn python_http_status_symbols_are_collected() {
    let body = "        if not found:\n            return web.Response(status=HTTPStatus.NOT_FOUND)\n        return self.json({'ok': True})\n";
    let evidence = handler_status_evidence(body, AnchorLanguage::Python, &rules());
    assert!(evidence.has_explicit(404));
    assert!(!evidence.implicit_200.is_empty());
}
