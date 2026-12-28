use super::*;
use crate::core::evidence::ElementKind;

#[test]
fn identifier_anchor_boundaries_and_serde_renames() {
    let rust = "\
pub struct RunSummary {
    #[serde(rename = \"runSummary\")] // run_summary
    pub run_summary: String,
    pub id: String,
}
";
    let (_dir, reader) = repo_with_file("domain.rs", rust);
    let rules = AnchorRules::empty();

    let rename_line = cite(
        "domain.rs",
        2,
        2,
        "    #[serde(rename = \"runSummary\")] // run_summary",
    );
    // The preserved serde rename anchors the serialized name.
    let result = reader.verify_element_citation(
        &request(
            "schema:RunSummary",
            ElementKind::RequestField,
            "/properties/runSummary",
            rename_line.clone(),
            AnchorTarget::identifier("runSummary"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");
    // The trailing comment mentioning the Rust field name was stripped.
    let result = reader.verify_element_citation(
        &request(
            "schema:RunSummary",
            ElementKind::RequestField,
            "/properties/run_summary",
            rename_line,
            AnchorTarget::identifier("run_summary"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    let field_line = cite("domain.rs", 3, 3, "    pub run_summary: String,");
    let result = reader.verify_element_citation(
        &request(
            "schema:RunSummary",
            ElementKind::RequestField,
            "/properties/run_summary",
            field_line.clone(),
            AnchorTarget::identifier("run_summary"),
        ),
        &rules,
    );
    assert!(result.is_kept());
    for partial in ["run", "summary", "run_summar", "run_summary_extra"] {
        let result = reader.verify_element_citation(
            &request(
                "schema:RunSummary",
                ElementKind::RequestField,
                "/properties",
                field_line.clone(),
                AnchorTarget::identifier(partial),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "partial identifier {partial} must not match"
        );
    }

    let id_line = cite("domain.rs", 4, 4, "    pub id: String,");
    for kind in [
        ElementKind::Param,
        ElementKind::RequestField,
        ElementKind::ResponseField,
        ElementKind::Header,
    ] {
        let result = reader.verify_element_citation(
            &request(
                "task",
                kind,
                "/properties/id",
                id_line.clone(),
                AnchorTarget::identifier("id"),
            ),
            &rules,
        );
        assert!(result.is_kept(), "kind {kind:?}: {result:?}");
    }
}
#[test]
fn identifier_anchor_accepts_serde_tag_and_content_names() {
    // A serde tag/content key is a serialization position exactly like
    // `rename`: the wire name only appears inside a string literal.
    let attribute = "#[serde(tag = \"kind\", content = \"data\")]";
    assert!(identifier_anchor_matches(attribute, "kind"));
    assert!(identifier_anchor_matches(attribute, "data"));
    // Unrelated names in ordinary string positions still never anchor.
    assert!(!identifier_anchor_matches(attribute, "other"));
    // Only the wire-name keys qualify: `alias` is not a serialization
    // position even inside a serde attribute.
    assert!(!identifier_anchor_matches(
        "#[serde(alias = \"kind\")]",
        "kind"
    ));
}
#[test]
fn identifier_anchor_accepts_go_json_tags_and_python_field_aliases() {
    // Go struct tag: the wire name is a string value inside a raw-string
    // tag, not a quoted key.
    let go = "type Beat struct {\n\tCharacterIDs []string `json:\"character_ids\"`\n\tName string `json:\"name,omitempty\"`\n\tOther string `json:\"other\"`\n}\n";
    assert!(identifier_anchor_matches_in(
        go,
        "character_ids",
        AnchorLanguage::Go
    ));
    assert!(identifier_anchor_matches_in(go, "name", AnchorLanguage::Go));
    assert!(!identifier_anchor_matches_in(
        go,
        "character",
        AnchorLanguage::Go
    ));
    assert!(!identifier_anchor_matches_in(
        go,
        "other_name",
        AnchorLanguage::Go
    ));
    // A plain string mentioning the name is not a tag position.
    assert!(!identifier_anchor_matches_in(
        "var s = \"json:\\\"character_ids\\\"\"",
        "character_ids",
        AnchorLanguage::Go
    ));

    // Pydantic Field(alias=...) and Annotated[..., Field(alias=...)].
    let py = "class Order(BaseModel):\n    name: str = Field(alias=\"fullName\")\n    nickname: Annotated[str, Field(alias='nickName')]\n    plain: str = Field(alias = \"spaced\")\n";
    assert!(identifier_anchor_matches_in(
        py,
        "fullName",
        AnchorLanguage::Python
    ));
    assert!(identifier_anchor_matches_in(
        py,
        "nickName",
        AnchorLanguage::Python
    ));
    assert!(identifier_anchor_matches_in(
        py,
        "spaced",
        AnchorLanguage::Python
    ));
    assert!(!identifier_anchor_matches_in(
        py,
        "full",
        AnchorLanguage::Python
    ));
    // alias= outside a Pydantic field call does not anchor.
    assert!(!identifier_anchor_matches_in(
        "foo(alias=\"fullName\")",
        "fullName",
        AnchorLanguage::Python
    ));
    // The alias rule is Python-only.
    assert!(!identifier_anchor_matches_in(
        py,
        "fullName",
        AnchorLanguage::Go
    ));
    // Negative cases: alias= on a longer identifier, nested call values,
    // f-strings, triple-quoted strings, and alias= inside another string.
    assert!(!identifier_anchor_matches_in(
        "Field(my_alias=\"x\")",
        "x",
        AnchorLanguage::Python
    ));
    assert!(!identifier_anchor_matches_in(
        "Field(alias=make(\"x\"))",
        "x",
        AnchorLanguage::Python
    ));
    assert!(!identifier_anchor_matches_in(
        "Field(alias=f\"x\")",
        "x",
        AnchorLanguage::Python
    ));
    assert!(!identifier_anchor_matches_in(
        "s = \"Field(alias=\\\"x\\\")\"",
        "x",
        AnchorLanguage::Python
    ));
    // A preceding argument string with an unbalanced delimiter must not
    // hide the enclosing Field call.
    assert!(identifier_anchor_matches_in(
        "Field(description=\"a ( b\", alias=\"parenBeforeWire\")",
        "parenBeforeWire",
        AnchorLanguage::Python
    ));
    // The adapter's other static alias literal forms anchor too:
    // implicit adjacent-literal concatenation, triple-quoted, and raw.
    assert!(identifier_anchor_matches_in(
        "Field(alias=\"concat\" \"Name\")",
        "concatName",
        AnchorLanguage::Python
    ));
    assert!(identifier_anchor_matches_in(
        "Field(alias=\"\"\"tripleName\"\"\")",
        "tripleName",
        AnchorLanguage::Python
    ));
    assert!(identifier_anchor_matches_in(
        "Field(alias=r\"rawName\")",
        "rawName",
        AnchorLanguage::Python
    ));
    // A raw string that is not in struct-tag position (assignment or
    // statement operand) never anchors a Go property name.
    assert!(!identifier_anchor_matches_in(
        "var s = `json:\"character_ids\"`",
        "character_ids",
        AnchorLanguage::Go
    ));
    assert!(!identifier_anchor_matches_in(
        "return `json:\"character_ids\"`",
        "character_ids",
        AnchorLanguage::Go
    ));
    assert!(!identifier_anchor_matches_in(
        "f(`json:\"character_ids\"`)",
        "character_ids",
        AnchorLanguage::Go
    ));
    // A Unicode identifier prefix is not the `alias` keyword.
    assert!(!identifier_anchor_matches_in(
        "Field(éalias=\"x\")",
        "x",
        AnchorLanguage::Python
    ));
}
#[test]
fn identifier_anchor_accepts_python_dict_keys_and_rejects_comments() {
    let python = "\
data = {\"field_a\": 1, 'field_b': 2, \"field_ab\": 3}
# {\"field_c\": 1}
";
    let (_dir, reader) = repo_with_file("view.py", python);
    let rules = AnchorRules::empty();
    let line1 = cite(
        "view.py",
        1,
        1,
        "data = {\"field_a\": 1, 'field_b': 2, \"field_ab\": 3}",
    );

    for name in ["field_a", "field_b", "field_ab"] {
        let result = reader.verify_element_citation(
            &request(
                "schema:data",
                ElementKind::ResponseField,
                &format!("/properties/{name}"),
                line1.clone(),
                AnchorTarget::identifier(name),
            ),
            &rules,
        );
        assert!(result.is_kept(), "name {name}: {result:?}");
    }
    for name in ["field", "field_c", "field_"] {
        let result = reader.verify_element_citation(
            &request(
                "schema:data",
                ElementKind::ResponseField,
                "/properties",
                line1.clone(),
                AnchorTarget::identifier(name),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "name {name} must not match"
        );
    }

    // A dict key that exists only inside a Python comment never anchors.
    let result = reader.verify_element_citation(
        &request(
            "schema:data",
            ElementKind::ResponseField,
            "/properties/field_c",
            cite("view.py", 2, 2, "# {\"field_c\": 1}"),
            AnchorTarget::identifier("field_c"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn identifier_anchor_handles_header_names() {
    let rules = AnchorRules::empty();

    // Header name in key position (e.g. a JSON response header map).
    let keyed = "let headers = json!({\"X-Request-ID\": run_id});\n";
    let (_dir, reader) = repo_with_file("server.rs", keyed);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Header,
            "/headers/X-Request-ID",
            cite("server.rs", 1, 1, keyed.trim_end()),
            AnchorTarget::identifier("X-Request-ID"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");

    // A plain argument-position string literal never anchors (fail
    // closed): identifiers inside ordinary strings are not evidence.
    let plain = "headers.insert(\"X-Request-ID\", value);\n";
    let (_dir, reader) = repo_with_file("server.rs", plain);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Header,
            "/headers/X-Request-ID",
            cite("server.rs", 1, 1, plain.trim_end()),
            AnchorTarget::identifier("X-Request-ID"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn status_code_literals_symbols_and_implicit_ok_markers() {
    let rust = "\
async fn post_run() -> impl IntoResponse {
    (StatusCode::CREATED, Json(summary))
}
async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}
async fn explicit_ok() -> (u16, &'static str) {
    (200, \"ok\")
}
async fn implicit_ok() -> Json<RunSummary> {
    Json(summary)
}
async fn numeric_404() -> (u16, &'static str) {
    (404, \"missing\")
}
async fn not_200_substring() -> (u16, &'static str) {
    (1200, \"nope\")
}
async fn status_ok() -> StatusCode {
    StatusCode::OK
}
";
    let (_dir, reader) = repo_with_file("server.rs", rust);
    let rules = axum_rules();
    let empty = AnchorRules::empty();

    let verify_status = |line: u32, snippet: &str, code: u16, rules: &AnchorRules<'_>| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                &format!("/responses/{code}"),
                cite("server.rs", line, line, snippet),
                AnchorTarget::status_code(code),
            ),
            rules,
        )
    };

    // 201 anchors on the adapter-declared symbol.
    let created = "    (StatusCode::CREATED, Json(summary))";
    assert!(verify_status(2, created, 201, &rules).is_kept());
    // Non-200 never matches implicit-OK markers, even when `Json(` is present.
    let created_without_symbols = verify_status(2, created, 201, &empty);
    assert_eq!(
        created_without_symbols.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // 200 accepts explicit literal, status symbol, or implicit-OK marker.
    let explicit_ok = "    (200, \"ok\")";
    assert!(verify_status(8, explicit_ok, 200, &empty).is_kept());
    let status_ok = "    StatusCode::OK";
    assert!(verify_status(20, status_ok, 200, &rules).is_kept());
    assert!(!verify_status(20, status_ok, 200, &empty).is_kept());
    let implicit_ok = "    Json(summary)";
    assert!(verify_status(11, implicit_ok, 200, &rules).is_kept());
    assert!(!verify_status(11, implicit_ok, 200, &empty).is_kept());
    // Non-200 must not match implicit OK markers.
    assert!(!verify_status(11, implicit_ok, 201, &rules).is_kept());

    // 404 accepts explicit literal or adapter symbol.
    let symbol_404 = "    StatusCode::NOT_FOUND";
    assert!(verify_status(5, symbol_404, 404, &rules).is_kept());
    assert!(!verify_status(5, symbol_404, 404, &empty).is_kept());
    let literal_404 = "    (404, \"missing\")";
    assert!(verify_status(14, literal_404, 404, &empty).is_kept());
    assert!(!verify_status(14, literal_404, 201, &empty).is_kept());

    // Numeric literal matching uses identifier boundaries (`1200` != `200`).
    let wide_number = "    (1200, \"nope\")";
    assert!(!verify_status(17, wide_number, 200, &empty).is_kept());

    // Symbols and implicit-OK markers are supplied by the adapter/rules.
    let python = "\
return self.json({\"status\": \"ok\"})
raise HTTPStatus.UNPROCESSABLE_ENTITY
";
    let (_dir, reader) = repo_with_file("view.py", python);
    let ha = ha_rules();
    let line1 = "return self.json({\"status\": \"ok\"})";
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/200",
            cite("view.py", 1, 1, line1),
            AnchorTarget::status_code(200),
        ),
        &ha,
    );
    assert!(result.is_kept(), "{result:?}");
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/201",
            cite("view.py", 1, 1, line1),
            AnchorTarget::status_code(201),
        ),
        &ha,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/422",
            cite("view.py", 2, 2, "raise HTTPStatus.UNPROCESSABLE_ENTITY"),
            AnchorTarget::status_code(422),
        ),
        &ha,
    );
    assert!(result.is_kept(), "{result:?}");

    // Custom adapter rules for a non-built-in code.
    let custom_rules = {
        static SYMBOLS: fn(u16) -> &'static [&'static str] = teapot_status_symbols;
        AnchorRules::new(SYMBOLS, &["teapot("])
    };
    let teapot = "    return teapot(StatusCode::IM_A_TEAPOT);";
    let (_dir, reader) = repo_with_file("tea.rs", &format!("{teapot}\n"));
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/418",
            cite("tea.rs", 1, 1, teapot),
            AnchorTarget::status_code(418),
        ),
        &custom_rules,
    );
    assert!(result.is_kept(), "{result:?}");
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::StatusCode,
            "/responses/418",
            cite("tea.rs", 1, 1, teapot),
            AnchorTarget::status_code(418),
        ),
        &empty,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn security_anchor_matches_guards_middleware_and_requires_auth() {
    let rust = "\
if let Err(resp) = require_write_gate(&state, &headers, addr) {
    return resp;
}
let app = Router::new().layer(middleware::from_fn(auth));
let unrelated = compute();
let commented = 1; // requires_auth
";
    let (_dir, reader) = repo_with_file("server.rs", rust);
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("server.rs", line, line, snippet),
                AnchorTarget::security(),
            ),
            &rules,
        )
    };
    assert!(
        verify(
            1,
            "if let Err(resp) = require_write_gate(&state, &headers, addr) {"
        )
        .is_kept()
    );
    assert!(
        verify(
            4,
            "let app = Router::new().layer(middleware::from_fn(auth));"
        )
        .is_kept()
    );
    assert!(!verify(5, "let unrelated = compute();").is_kept());
    // Token only in a comment is stripped before the anchor check.
    assert!(!verify(6, "let commented = 1; // requires_auth").is_kept());

    let python = "\
class MyView(HomeAssistantView):
    requires_auth = False
    @requires_auth
";
    let (_dir, reader) = repo_with_file("view.py", python);
    for (line, snippet) in [(2, "    requires_auth = False"), (3, "    @requires_auth")] {
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("view.py", line, line, snippet),
                AnchorTarget::security(),
            ),
            &rules,
        );
        assert!(result.is_kept(), "line {line}: {result:?}");
    }
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Security,
            "/security",
            cite("view.py", 1, 1, "class MyView(HomeAssistantView):"),
            AnchorTarget::security(),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn security_anchor_matches_go_guards_and_rejects_plain_mentions() {
    let go = "\
func routes(r chi.Router) {
    r.Use(RequireAuth)
    log.Println(\"RequireAuth\")
    // RequireAuth is configured elsewhere
}
";
    let (_dir, reader) = repo_with_file("handler.go", go);
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("handler.go", line, line, snippet),
                AnchorTarget::security(),
            ),
            &rules,
        )
    };
    assert!(verify(2, "    r.Use(RequireAuth)").is_kept());
    for (line, snippet) in [
        (3, "    log.Println(\"RequireAuth\")"),
        (4, "    // RequireAuth is configured elsewhere"),
    ] {
        let result = verify(line, snippet);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "line {line}: {result:?}"
        );
    }
}
#[test]
fn identifier_anchor_unicode_boundaries() {
    let (_dir, reader) = repo_with_file("main.rs", "let caféid = 1;\nlet id = 2;\nlet café = 3;\n");
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str, name: &str| {
        reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties",
                cite("main.rs", line, line, snippet),
                AnchorTarget::identifier(name),
            ),
            &rules,
        )
    };

    // `id` inside `caféid` has no left boundary because `é` is
    // alphanumeric.
    let result = verify(1, "let caféid = 1;", "id");
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    // Standalone `id` still anchors.
    assert!(verify(2, "let id = 2;", "id").is_kept());
    // Unicode identifiers themselves anchor on their own boundaries.
    assert!(verify(3, "let café = 3;", "café").is_kept());
    let result = verify(3, "let café = 3;", "caf");
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Numeric status literals also use Unicode identifier boundaries.
    let (_dir, reader) = repo_with_file("status.rs", "let x = 1_200;\nlet y = 200;\n");
    let verify_status = |line: u32, snippet: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses/200",
                cite("status.rs", line, line, snippet),
                AnchorTarget::status_code(200),
            ),
            &rules,
        )
    };
    let result = verify_status(1, "let x = 1_200;");
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify_status(2, "let y = 200;").is_kept());
}
#[test]
fn rust_key_value_lookups_anchor_parameters_only() {
    let rules = AnchorRules::empty();
    let matches = |kind: ElementKind, text: &str, name: &str, language: AnchorLanguage| {
        rules.matches_in(kind, &AnchorTarget::identifier(name), text, language)
    };
    let param =
        |text: &str, name: &str| matches(ElementKind::Param, text, name, AnchorLanguage::Rust);

    // The wire name differs from the local variable it is bound to.
    let handler = "let limit = q\n    .split('&')\n    \
                       .find_map(|kv| kv.strip_prefix(\"max=\"))\n    .unwrap_or(1);";
    assert!(param(handler, "max"));
    assert!(param("kv.strip_prefix(\"page-size=\")", "page-size"));
    assert!(param("kv\n  .strip_prefix(\n    \"max=\",\n  )", "max"));

    // Only the exact `<name>=` key of a `.strip_prefix` method call counts.
    for text in [
        "kv.strip_prefix(\"max\")",
        "kv.strip_prefix(\"max==\")",
        "kv.strip_prefix(\"climax=\")",
        "kv.strip_prefix(\"max=1\")",
        "kv.strip_suffix(\"max=\")",
        "kv.my_strip_prefix(\"max=\")",
        "strip_prefix(\"max=\")",
        "kv.strip_prefix(\"max=\", 1)",
        "error!(\"max=\")",
        "error!(\"kv.strip_prefix(max=)\")",
        "let s = r#\"kv.strip_prefix(\"max=\")\"#;",
    ] {
        assert!(!param(text, "max"), "{text} must not anchor");
    }

    // Never a schema field or header, and never in another language.
    let lookup = "kv.strip_prefix(\"max=\")";
    for kind in [
        ElementKind::RequestField,
        ElementKind::ResponseField,
        ElementKind::Header,
    ] {
        assert!(!matches(kind, lookup, "max", AnchorLanguage::Rust));
    }
    for language in [
        AnchorLanguage::Python,
        AnchorLanguage::Go,
        AnchorLanguage::JavaScript,
    ] {
        assert!(!matches(ElementKind::Param, lookup, "max", language));
    }
}
#[test]
fn rust_key_value_lookup_in_a_comment_does_not_anchor() {
    let source = "// kv.strip_prefix(\"max=\")\nlet v = kv.strip_prefix(\"max=\");\n";
    let (_dir, reader) = repo_with_file("server.rs", source);
    let kept = |line: u32, snippet: &str| {
        reader
            .verify_element_citation(
                &request(
                    "route",
                    ElementKind::Param,
                    "/parameters/0",
                    cite("server.rs", line, line, snippet),
                    AnchorTarget::identifier("max"),
                ),
                &AnchorRules::empty(),
            )
            .is_kept()
    };
    assert!(!kept(1, "// kv.strip_prefix(\"max=\")"));
    assert!(kept(2, "let v = kv.strip_prefix(\"max=\");"));
}
#[test]
fn ordinary_string_literals_and_bare_renames_do_not_anchor() {
    let server = "\
error!(\"id\");
log::info!(\"processing id and more\");
error!(\"id: missing\");
let id = 1;
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str, name: &str| {
        reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::RequestField,
                "/properties",
                cite("server.rs", line, line, snippet),
                AnchorTarget::identifier(name),
            ),
            &rules,
        )
    };

    for (line, snippet) in [
        (1, "error!(\"id\");"),
        (2, "log::info!(\"processing id and more\");"),
        (3, "error!(\"id: missing\");"),
    ] {
        let result = verify(line, snippet, "id");
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "ordinary string literal on line {line} must not anchor"
        );
    }
    // Real code identifier still anchors.
    assert!(verify(4, "let id = 1;", "id").is_kept());

    // Bare `rename = "x"` outside a serde attribute is not serialization
    // evidence; a preserved `#[serde(rename = "x")]` still is.
    let bare = "let rename = \"x\";\n";
    let (_dir, reader) = repo_with_file("model.rs", bare);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/x",
            cite("model.rs", 1, 1, bare.trim_end()),
            AnchorTarget::identifier("x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    let serde = "#[serde(rename = \"x\")]\nstruct S;\n";
    let (_dir, reader) = repo_with_file("model.rs", serde);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/x",
            cite("model.rs", 1, 1, "#[serde(rename = \"x\")]"),
            AnchorTarget::identifier("x"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");

    // Non-serde attribute text is stripped by rule 4 and never anchors.
    let non_serde = "#[allow(rename = \"x\")]\nstruct S;\n";
    let (_dir, reader) = repo_with_file("model.rs", non_serde);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/x",
            cite("model.rs", 1, 1, "#[allow(rename = \"x\")]"),
            AnchorTarget::identifier("x"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn ref_targets_anchor_through_identifier_rules() {
    let rust = "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary> {\n";
    let (_dir, reader) = repo_with_file("server.rs", rust);
    let rules = AnchorRules::empty();
    let citation = cite("server.rs", 1, 1, rust.trim_end());

    let verify = |kind: ElementKind, name: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/schema_ref",
                citation.clone(),
                AnchorTarget::identifier(name),
            ),
            &rules,
        )
    };

    // `request_body.schema_ref` -> RequestField identifier.
    assert!(verify(ElementKind::RequestField, "CreateRunRequest").is_kept());
    // `responses.*.schema_ref` -> ResponseField identifier.
    assert!(verify(ElementKind::ResponseField, "RunSummary").is_kept());
    // Unknown target schema fails closed.
    let result = verify(ElementKind::ResponseField, "MissingSchema");
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
