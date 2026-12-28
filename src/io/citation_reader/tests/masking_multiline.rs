use super::*;
use crate::core::evidence::ElementKind;

#[test]
fn python_single_quoted_strings_with_semicolons_or_quotes_are_masked() {
    let python = "\
msg = 'field; nope'
msg = 'x; requires_auth'
msg = '404; nope'
msg = 'StatusCode::NOT_FOUND; nope'
msg = 'field\"nope'
msg = 'requires_auth\"nope'
";
    let (_dir, reader) = repo_with_file("view.py", python);
    let rules = axum_rules();
    let verify = |line: u32, snippet: &str, kind: ElementKind, target: AnchorTarget| {
        reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/pointer",
                cite("view.py", line, line, snippet),
                target,
            ),
            &rules,
        )
    };
    for (line, snippet, kind, target) in [
        (
            1,
            "msg = 'field; nope'",
            ElementKind::RequestField,
            AnchorTarget::identifier("field"),
        ),
        (
            2,
            "msg = 'x; requires_auth'",
            ElementKind::Security,
            AnchorTarget::security(),
        ),
        (
            3,
            "msg = '404; nope'",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        ),
        (
            4,
            "msg = 'StatusCode::NOT_FOUND; nope'",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        ),
        (
            5,
            "msg = 'field\"nope'",
            ElementKind::RequestField,
            AnchorTarget::identifier("field"),
        ),
        (
            6,
            "msg = 'requires_auth\"nope'",
            ElementKind::Security,
            AnchorTarget::security(),
        ),
    ] {
        let result = verify(line, snippet, kind, target);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "python string literal on line {line} must not anchor {kind:?}"
        );
    }
}
#[test]
fn raw_string_route_paths_and_tuple_extra_urls_anchor() {
    let rules = AnchorRules::empty();

    // Rust raw-string route paths without `#` survive public comment
    // stripping: r"..." and br"...". Raw strings with `#` delimiters are
    // cut at `#` by the fail-closed T3.2 stripper and therefore fail closed.
    let server = "\
let app = Router::new()
    .route(r\"/api/runs\", get(get_runs))
    .route(br\"/api/health\", get(health))
    .route(r#\"/api/users/{id}\"#, get(get_user));
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let span = cite(
        "server.rs",
        2,
        4,
        "    .route(r\"/api/runs\", get(get_runs))\n    .route(br\"/api/health\", get(health))\n    .route(r#\"/api/users/{id}\"#, get(get_user));",
    );
    let verify = |method: &str, path: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span.clone(),
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };
    assert!(verify("GET", "/api/runs").is_kept());
    assert!(verify("GET", "/api/health").is_kept());
    // r#"..."# fails closed because strip_comments cuts at `#`.
    assert_eq!(
        verify("GET", "/api/users/{id}")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert_eq!(
        verify("GET", "/api/users")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert_eq!(
        verify("POST", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Python tuple `extra_urls` with single-quoted entries.
    let python = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"
    extra_urls = ('/api/runs/{id}', '/api/runs/{id}/config')

    async def get(self, request):
        return self.json({})
";
    let (_dir, reader) = repo_with_file("view.py", python);
    let span = cite("view.py", 1, 6, python.trim_end());
    for path in ["/api/runs", "/api/runs/{id}", "/api/runs/{id}/config"] {
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span.clone(),
                AnchorTarget::operation("GET", path),
            ),
            &rules,
        );
        assert!(result.is_kept(), "path {path}: {result:?}");
    }
}
#[test]
fn rust_raw_strings_are_masked_for_security_and_status() {
    let server = "\
let msg = r#\"requires_auth\"#;
let sym = r#\"StatusCode::NOT_FOUND\"#;
let ok = r#\"Json(\"#;
return (StatusCode::NOT_FOUND, Json(body));
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let rules = axum_rules();
    let verify = |line: u32, snippet: &str, kind: ElementKind, target: AnchorTarget| {
        reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/pointer",
                cite("server.rs", line, line, snippet),
                target,
            ),
            &rules,
        )
    };
    for (line, snippet, kind, target) in [
        (
            1,
            "let msg = r#\"requires_auth\"#;",
            ElementKind::Security,
            AnchorTarget::security(),
        ),
        (
            2,
            "let sym = r#\"StatusCode::NOT_FOUND\"#;",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        ),
        (
            3,
            "let ok = r#\"Json(\"#;",
            ElementKind::StatusCode,
            AnchorTarget::status_code(200),
        ),
    ] {
        let result = verify(line, snippet, kind, target);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "raw string on line {line} must not anchor {kind:?}"
        );
    }
    // Real code on line 4 still anchors both status and implicit marker.
    assert!(
        verify(
            4,
            "return (StatusCode::NOT_FOUND, Json(body));",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        )
        .is_kept()
    );
}
#[test]
fn comments_after_quoted_raw_like_strings_and_multiline_raw_strings_do_not_anchor() {
    let rules = axum_rules();

    // Comment text after ordinary quoted strings that contain raw-string
    // lookalikes must never reach anchor checks.
    let server = "\
let mode = \"bar\"; // secret_field \"x\"
let mode2 = \"foo r\"; // secret_field \"
let mode3 = \"foo r#\"; // secret_field \"#
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    for (line, snippet) in [
        (1, "let mode = \"bar\"; // secret_field \"x\""),
        (2, "let mode2 = \"foo r\"; // secret_field \""),
        (3, "let mode3 = \"foo r#\"; // secret_field \"#"),
    ] {
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties/secret_field",
                cite("server.rs", line, line, snippet),
                AnchorTarget::identifier("secret_field"),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "comment after string on line {line} must not anchor"
        );
    }

    // Lines inside a multiline raw string are masked on top of the
    // fail-closed stripped text, so fields/security/status inside cannot
    // anchor.
    let multiline = "\
let s = r#\"line1
field_x
requires_auth
404
\"#;
";
    let (_dir, reader) = repo_with_file("server.rs", multiline);
    let span = cite("server.rs", 1, 5, multiline.trim_end());
    let verify = |kind: ElementKind, target: AnchorTarget| {
        reader.verify_element_citation(
            &request("schema", kind, "/pointer", span.clone(), target),
            &rules,
        )
    };
    for (kind, target) in [
        (
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (ElementKind::Security, AnchorTarget::security()),
        (ElementKind::StatusCode, AnchorTarget::status_code(404)),
    ] {
        let result = verify(kind, target);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "multiline raw string content must not anchor {kind:?}"
        );
    }

    // Unterminated multiline raw string blanks the remainder of the span.
    let unclosed = "\
let s = r#\"line1
field_x
";
    let (_dir, reader) = repo_with_file("server.rs", unclosed);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("server.rs", 1, 2, unclosed.trim_end()),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn continuation_line_citations_inside_multiline_strings_are_masked() {
    let rules = axum_rules();

    // Citing only line 2 inside an r#"..."# multiline raw string.
    let raw_hash = "let s = r#\"line1\nfield_x\n\"#;\n";
    let (_dir, reader) = repo_with_file("server.rs", raw_hash);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("server.rs", 2, 2, "field_x"),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Citing only line 2 inside an r"..." multiline raw string.
    let raw_plain = "let s = r\"line1\nfield_x\n\";\n";
    let (_dir, reader) = repo_with_file("server.rs", raw_plain);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("server.rs", 2, 2, "field_x"),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Security and status continuation lines inside a multiline raw string.
    let multiline = "let s = r#\"line1\nrequires_auth\n404\n\"#;\n";
    let (_dir, reader) = repo_with_file("server.rs", multiline);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Security,
            "/security",
            cite("server.rs", 2, 2, "requires_auth"),
            AnchorTarget::security(),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/404",
            cite("server.rs", 3, 3, "404"),
            AnchorTarget::status_code(404),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Nested-hash raw strings are masked too.
    let nested = "let s = r##\"line1\nfield_x\n\"##;\n";
    let (_dir, reader) = repo_with_file("server.rs", nested);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("server.rs", 2, 2, "field_x"),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn raw_opener_after_string_with_raw_lookalike_is_detected() {
    let rules = AnchorRules::empty();
    let server = "let a = \"foo r\"; let b = r#\"line1\nfield_x\n\"#;\n";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("server.rs", 1, 3, server.trim_end()),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // A char literal containing a quote must also be skipped rather than
    // opening a false string state before the real raw opener.
    let char_lit = "let a = '\"'; let b = r#\"line1\nfield_x\n\"#;\n";
    let (_dir, reader) = repo_with_file("server.rs", char_lit);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("server.rs", 1, 3, char_lit.trim_end()),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn python_multiline_string_continuation_lines_are_masked() {
    let rules = axum_rules();

    // Triple-double-quoted docstring: citing only a continuation line.
    let doc = "DOC = \"\"\"\nfield_x\n\"\"\"\n";
    let (_dir, reader) = repo_with_file("view.py", doc);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("view.py", 2, 2, "field_x"),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Triple-single-quoted docstring.
    let triple_single = "DOC = '''\nfield_x\n'''\n";
    let (_dir, reader) = repo_with_file("view.py", triple_single);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("view.py", 2, 2, "field_x"),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Security and status text on triple-string continuation lines.
    let sensitive = "DOC = \"\"\"\nrequires_auth\n404\n\"\"\"\n";
    let (_dir, reader) = repo_with_file("view.py", sensitive);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Security,
            "/security",
            cite("view.py", 2, 2, "requires_auth"),
            AnchorTarget::security(),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/404",
            cite("view.py", 3, 3, "404"),
            AnchorTarget::status_code(404),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Backslash-continued single-quoted string: citing line 2 only.
    let continued = "msg = 'line1 \\\nfield_x'\n";
    let (_dir, reader) = repo_with_file("view.py", continued);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("view.py", 2, 2, "field_x'"),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Function docstring: citing only line 3.
    let function_doc = "def f():\n    \"\"\"docs\n    field_y\n    \"\"\"\n";
    let (_dir, reader) = repo_with_file("view.py", function_doc);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_y",
            cite("view.py", 3, 3, "    field_y"),
            AnchorTarget::identifier("field_y"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Same-line Python strings and same-line triple strings remain masked.
    let single_line = "\
msg = 'field_x'
auth = \"requires_auth\"
triple = \"\"\"field_y\"\"\"
";
    let (_dir, reader) = repo_with_file("view.py", single_line);
    for (line, snippet, kind, target) in [
        (
            1,
            "msg = 'field_x'",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            2,
            "auth = \"requires_auth\"",
            ElementKind::Security,
            AnchorTarget::security(),
        ),
        (
            3,
            "triple = \"\"\"field_y\"\"\"",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_y"),
        ),
    ] {
        let result = reader.verify_element_citation(
            &request(
                "schema",
                kind,
                "/pointer",
                cite("view.py", line, line, snippet),
                target,
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "single-line python string on line {line} must not anchor"
        );
    }
}
#[test]
fn python_same_line_triple_quoted_strings_with_internal_quotes_are_masked() {
    let rules = axum_rules();
    let verify = |file: &str, line: u32, snippet: &str, kind: ElementKind, target: AnchorTarget| {
        let (_dir, reader) = repo_with_file("view.py", file);
        reader.verify_element_citation(
            &request(
                "schema",
                kind,
                "/pointer",
                cite("view.py", line, line, snippet),
                target,
            ),
            &rules,
        )
    };

    for (line_text, kind, target) in [
        (
            "DOC = \"\"\"hello \" field_x \"\"\"\n",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            "DOC = \"\"\"hello \" requires_auth \"\"\"\n",
            ElementKind::Security,
            AnchorTarget::security(),
        ),
        (
            "DOC = \"\"\"hello \" 404 \"\"\"\n",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        ),
        (
            "DOC = '''hello ' field_x '''\n",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            "DOC = f\"\"\"hello \" field_x \"\"\"\n",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            "DOC = r\"\"\"hello \" field_x \"\"\"\n",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            "DOC = b\"\"\"hello \" field_x \"\"\"\n",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            "DOC = rb\"\"\"hello \" field_x \"\"\"\n",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            "DOC = fr\"\"\"hello \" field_x \"\"\"\n",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
    ] {
        let snippet = line_text.trim_end();
        let result = verify(line_text, 1, snippet, kind, target);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "same-line triple string {line_text:?} must not anchor {kind:?}"
        );
    }

    // Multiline triple strings remain masked.
    let multiline = "DOC = \"\"\"\nfield_x\n\"\"\"\n";
    let result = verify(
        multiline,
        2,
        "field_x",
        ElementKind::RequestField,
        AnchorTarget::identifier("field_x"),
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn python_fstring_nested_quotes_are_masked() {
    let rules = axum_rules();
    let file = "x = f\"{d[\"field_x\"]}\"\n";
    let (_dir, reader) = repo_with_file("view.py", file);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("view.py", 1, 1, file.trim_end()),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Nested quotes carrying security/status text are masked too.
    let sensitive = "\
auth = f\"{d[\"requires_auth\"]}\"
status = f\"{d[\"404\"]}\"
";
    let (_dir, reader) = repo_with_file("view.py", sensitive);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Security,
            "/security",
            cite("view.py", 1, 1, "auth = f\"{d[\"requires_auth\"]}\""),
            AnchorTarget::security(),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/404",
            cite("view.py", 2, 2, "status = f\"{d[\"404\"]}\""),
            AnchorTarget::status_code(404),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn python_triple_fstring_with_nested_same_quote_triple_string_is_masked() {
    let rules = axum_rules();

    // Triple-double-quoted f-string with a nested same-quote triple string.
    let double = "x = f\"\"\"{d[\"\"\"field_x\"\"\"]}\"\"\"\n";
    let (_dir, reader) = repo_with_file("view.py", double);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("view.py", 1, 1, double.trim_end()),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Triple-single-quoted f-string variant.
    let single = "x = f'''{d['''field_x''']}'''\n";
    let (_dir, reader) = repo_with_file("view.py", single);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field_x",
            cite("view.py", 1, 1, single.trim_end()),
            AnchorTarget::identifier("field_x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Security text inside the nested triple string is masked too.
    let auth = "x = f\"\"\"{d[\"\"\"requires_auth\"\"\"]}\"\"\"\n";
    let (_dir, reader) = repo_with_file("view.py", auth);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Security,
            "/security",
            cite("view.py", 1, 1, auth.trim_end()),
            AnchorTarget::security(),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
