use super::*;
use crate::core::evidence::ElementKind;

#[test]
fn rust_lifetime_does_not_swallow_following_json_key() {
    let rust = "\
async fn handler(s: &'static str) -> Json<Run> {
    Json(json!({\"field\": 1}))
}
";
    let (_dir, reader) = repo_with_file("server.rs", rust);
    let rules = AnchorRules::empty();
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field",
            cite("server.rs", 1, 3, rust.trim_end()),
            AnchorTarget::identifier("field"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");

    // A closed char literal on the same line still parses as a string and
    // does not swallow the following key either.
    let with_char = "\
let c = 'x';
let data = json!({\"field\": 1});
";
    let (_dir, reader) = repo_with_file("server.rs", with_char);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field",
            cite("server.rs", 1, 2, with_char.trim_end()),
            AnchorTarget::identifier("field"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");
}
#[test]
fn route_inside_string_literal_does_not_anchor_operation() {
    let python = "doc = '.route(\"/api/runs\", get(handler))'\n";
    let (_dir, reader) = repo_with_file("view.py", python);
    let rules = AnchorRules::empty();
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            cite("view.py", 1, 1, python.trim_end()),
            AnchorTarget::operation("GET", "/api/runs"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // Double-quoted string variant fails closed as well.
    let rust = "let doc = \".route(\\\"/api/runs\\\", get(handler))\";\n";
    let (_dir, reader) = repo_with_file("doc.rs", rust);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            cite("doc.rs", 1, 1, rust.trim_end()),
            AnchorTarget::operation("GET", "/api/runs"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn handler_identifier_does_not_satisfy_method_token() {
    let server = "let app = Router::new().route(\"/api/runs\", get(post));\n";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let rules = AnchorRules::empty();
    let citation = cite("server.rs", 1, 1, server.trim_end());

    // `post` here is a handler argument, not method call syntax.
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            citation.clone(),
            AnchorTarget::operation("POST", "/api/runs"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // The actual `get(` call still anchors GET.
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            citation,
            AnchorTarget::operation("GET", "/api/runs"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");
}
#[test]
fn route_lifetime_and_unterminated_declarations_stay_scoped() {
    let rules = AnchorRules::empty();

    // A lifetime inside the first `.route(...)` must not make its paren
    // scan fail and swallow the second route into one slice.
    let server = "\
let app = Router::new()
    .route(\"/api/runs\", post(handler::<State<'a>>))
    .route(\"/api/users\", get(list_users));
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let span = cite(
        "server.rs",
        2,
        3,
        "    .route(\"/api/runs\", post(handler::<State<'a>>))\n    .route(\"/api/users\", get(list_users));",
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
    assert!(verify("POST", "/api/runs").is_kept());
    assert!(verify("GET", "/api/users").is_kept());
    assert_eq!(
        verify("GET", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // An unterminated `.route(` declaration is discarded rather than
    // extending to the end of the span and re-enabling cross-route combos.
    let broken = "\
let app = Router::new()
    .route(\"/api/runs\", post(create_run)
    .route(\"/api/users\", get(list_users));
";
    let (_dir, reader) = repo_with_file("broken.rs", broken);
    let span = cite(
        "broken.rs",
        2,
        3,
        "    .route(\"/api/runs\", post(create_run)\n    .route(\"/api/users\", get(list_users));",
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
    assert_eq!(
        verify("GET", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify("GET", "/api/users").is_kept());
    assert_eq!(
        verify("POST", "/api/users")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn serde_rename_ignores_text_inside_attribute_strings() {
    let rules = AnchorRules::empty();
    let attr = "#[serde(alias = \"rename = 'field'\")]\nstruct S;\n";
    let (_dir, reader) = repo_with_file("model.rs", attr);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field",
            cite("model.rs", 1, 1, "#[serde(alias = \"rename = 'field'\")]"),
            AnchorTarget::identifier("field"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // A real `rename = "..."` value still anchors.
    let real = "#[serde(rename = \"field\")]\nstruct S;\n";
    let (_dir, reader) = repo_with_file("model.rs", real);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field",
            cite("model.rs", 1, 1, "#[serde(rename = \"field\")]"),
            AnchorTarget::identifier("field"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");
}
#[test]
fn operation_fallback_without_class_header_is_block_scoped_and_fail_closed() {
    let rules = AnchorRules::empty();

    // Class headers omitted: two `url =` assignments in one span are
    // ambiguous multi-view content, so the fallback fails closed.
    let omitted = "\
    url = \"/api/runs\"
    async def post(self, request):
        return self.json({})

    url = \"/api/users\"
    async def get(self, request):
        return self.json([])
";
    let (_dir, reader) = repo_with_file("view.py", omitted);
    let span = cite("view.py", 1, 7, omitted.trim_end());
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
    assert_eq!(
        verify("GET", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    // Fail closed for every combination when multiple url assignments
    // appear without a class header.
    for (method, path) in [
        ("POST", "/api/runs"),
        ("GET", "/api/users"),
        ("POST", "/api/users"),
    ] {
        assert_eq!(
            verify(method, path).drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "{method} {path} should fail closed"
        );
    }

    // Single indentation block without a class header: path + method in
    // the same block anchor normally.
    let single = "\
    url = \"/api/runs\"
    requires_auth = True

    async def post(self, request):
        return self.json({})
";
    let (_dir, reader) = repo_with_file("view.py", single);
    let span = cite("view.py", 1, 5, single.trim_end());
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
    assert!(verify("POST", "/api/runs").is_kept());
    assert_eq!(
        verify("GET", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn lifetime_single_quote_pairing_stays_fail_closed() {
    let rules = AnchorRules::empty();

    // Cross-route repro: lifetime in route 1 must not pair with the
    // apostrophe in `g('x')` and make route 2's method leak.
    let server = "let app = Router::new(); .route(\"/api/runs\", get(h::<'a>)); .route(\"/api/users\", post(p)); g('x')\n";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            cite("server.rs", 1, 1, server.trim_end()),
            AnchorTarget::operation("GET", "/api/users"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );

    // False-negative repro: a lifetime before a json key must not swallow
    // the key.
    let lifetime = "let m: &'a str = json!({\"field\": 1}); let q = 'x';\n";
    let (_dir, reader) = repo_with_file("model.rs", lifetime);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field",
            cite("model.rs", 1, 1, lifetime.trim_end()),
            AnchorTarget::identifier("field"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");

    // False-negative repro: an apostrophe inside a double-quoted string
    // after a lifetime must not break the following json key.
    let apostrophe = "let m: &'a str = \"it's\"; let data = json!({\"field\": 1});\n";
    let (_dir, reader) = repo_with_file("model.rs", apostrophe);
    let result = reader.verify_element_citation(
        &request(
            "schema",
            ElementKind::RequestField,
            "/properties/field",
            cite("model.rs", 1, 1, apostrophe.trim_end()),
            AnchorTarget::identifier("field"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");

    // Plausible single-quoted literals still work (Python dict keys).
    let python = "data = {'field_name': 1, 'hello world': 2}\n";
    let (_dir, reader) = repo_with_file("view.py", python);
    for name in ["field_name", "hello world"] {
        let result = reader.verify_element_citation(
            &request(
                "schema",
                ElementKind::ResponseField,
                "/properties",
                cite("view.py", 1, 1, python.trim_end()),
                AnchorTarget::identifier(name),
            ),
            &rules,
        );
        assert!(result.is_kept(), "literal {name}: {result:?}");
    }
}
#[test]
fn security_tokens_inside_string_literals_do_not_anchor() {
    let server = "\
let msg = \"requires_auth\";
log::warn!(\"authenticate failed\");
let guard = \"require_write_gate\";
let mw = \"middleware\";
let ok = check_auth(&req);
";
    let (_dir, reader) = repo_with_file("server.rs", server);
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
    for (line, snippet) in [
        (1, "let msg = \"requires_auth\";"),
        (2, "log::warn!(\"authenticate failed\");"),
        (3, "let guard = \"require_write_gate\";"),
        (4, "let mw = \"middleware\";"),
    ] {
        let result = verify(line, snippet);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "string literal on line {line} must not anchor security"
        );
    }
    // Real code guard still anchors.
    assert!(verify(5, "let ok = check_auth(&req);").is_kept());
}
#[test]
fn status_code_tokens_inside_string_literals_do_not_anchor() {
    let server = "\
let msg = \"404 not found\";
let sym = \"StatusCode::NOT_FOUND\";
let ok = \"Json(\";
let num = \"200\";
return (StatusCode::NOT_FOUND, \"not found\");
";
    let (_dir, reader) = repo_with_file("server.rs", server);
    let rules = axum_rules();
    let verify = |line: u32, snippet: &str, code: u16| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                &format!("/responses/{code}"),
                cite("server.rs", line, line, snippet),
                AnchorTarget::status_code(code),
            ),
            &rules,
        )
    };
    for (line, snippet, code) in [
        (1, "let msg = \"404 not found\";", 404),
        (2, "let sym = \"StatusCode::NOT_FOUND\";", 404),
        (3, "let ok = \"Json(\";", 200),
        (4, "let num = \"200\";", 200),
    ] {
        let result = verify(line, snippet, code);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "string literal on line {line} must not anchor status {code}"
        );
    }
    // Real code status symbol still anchors.
    assert!(verify(5, "return (StatusCode::NOT_FOUND, \"not found\");", 404).is_kept());
}
#[test]
fn operation_path_ignores_strings_in_handler_bodies() {
    let rules = AnchorRules::empty();

    // `.route(...)` declaration with a closure body containing another
    // path string literal.
    let closure = "\
let app = Router::new().route(
    \"/api/runs\",
    get(move || json!({\"next\": \"/api/users\"})),
);
";
    let (_dir, reader) = repo_with_file("server.rs", closure);
    let span = cite("server.rs", 1, 4, closure.trim_end());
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
    assert_eq!(
        verify("GET", "/api/users")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify("GET", "/api/runs").is_kept());

    // Python class block whose handler body mentions another path string.
    let python_class = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"

    async def get(self, request):
        return self.json({\"next\": \"/api/users\"})
";
    let (_dir, reader) = repo_with_file("view.py", python_class);
    let span = cite("view.py", 1, 5, python_class.trim_end());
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
    assert_eq!(
        verify("GET", "/api/users")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify("GET", "/api/runs").is_kept());

    // Python fallback block without a class header, same body string.
    let python_fallback = "\
    url = \"/api/runs\"

    async def get(self, request):
        return self.json({\"next\": \"/api/users\"})
";
    let (_dir, reader) = repo_with_file("view.py", python_fallback);
    let span = cite("view.py", 1, 4, python_fallback.trim_end());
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
    assert_eq!(
        verify("GET", "/api/users")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify("GET", "/api/runs").is_kept());

    // `extra_urls` entries in a class block still anchor.
    let extra = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"
    extra_urls = [\"/api/runs/{id}\"]

    async def get(self, request):
        return self.json({})
";
    let (_dir, reader) = repo_with_file("view.py", extra);
    let span = cite("view.py", 1, 6, extra.trim_end());
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            span,
            AnchorTarget::operation("GET", "/api/runs/{id}"),
        ),
        &rules,
    );
    assert!(result.is_kept(), "{result:?}");
}
#[test]
fn unicode_combining_marks_are_identifier_chars() {
    let combining = "let cafe\u{0301}id = 1;\nlet id = 2;\nlet cafe\u{0301} = 3;\n";
    let (_dir, reader) = repo_with_file("main.rs", combining);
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

    // Combining acute (U+0301) is an identifier character, so `id` inside
    // `cafe\u{0301}id` has no left boundary.
    let result = verify(1, "let cafe\u{0301}id = 1;", "id");
    assert_eq!(
        result.drop_record().map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    // Standalone identifier and the combining-mark identifier still match.
    assert!(verify(2, "let id = 2;", "id").is_kept());
    assert!(verify(3, "let cafe\u{0301} = 3;", "cafe\u{0301}").is_kept());
}
#[test]
fn operation_methods_must_be_top_level_route_or_handler_definitions() {
    let rules = AnchorRules::empty();

    // Rust `.route(...)` closure body calling `post(event)` must not
    // anchor POST; the top-level `get(` still anchors GET.
    let closure = "let app = Router::new().route(\"/api/runs\", get(|| async { post(event); }));\n";
    let (_dir, reader) = repo_with_file("server.rs", closure);
    let span = cite("server.rs", 1, 1, closure.trim_end());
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
    assert_eq!(
        verify("POST", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify("GET", "/api/runs").is_kept());

    // Python class block: a `post(event)` call in a handler body must not
    // anchor POST; `async def get(` anchors GET.
    let class_py = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"

    async def get(self, request):
        post(event)
        return self.json({})
";
    let (_dir, reader) = repo_with_file("view.py", class_py);
    let span = cite("view.py", 1, 6, class_py.trim_end());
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
    assert_eq!(
        verify("POST", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify("GET", "/api/runs").is_kept());

    // Python fallback block without class header, same body call.
    let fallback_py = "\
    url = \"/api/runs\"

    async def get(self, request):
        post(event)
        return self.json({})
";
    let (_dir, reader) = repo_with_file("view.py", fallback_py);
    let span = cite("view.py", 1, 5, fallback_py.trim_end());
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
    assert_eq!(
        verify("POST", "/api/runs")
            .drop_record()
            .map(|d| d.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
    assert!(verify("GET", "/api/runs").is_kept());
}
