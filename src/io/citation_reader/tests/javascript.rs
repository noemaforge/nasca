use super::*;
use crate::core::evidence::ElementKind;

#[test]
fn javascript_comment_stripping_is_string_regex_and_block_aware() {
    let js = "// line comment\nconst a = 'https://example.com/x'; // tail\nconst b = `a // b`;\nconst r = /\\/\\//;\n/* block\n   secret_field\n*/\nconst c = 1;\n";
    let stripped = strip_comments_in(js, AnchorLanguage::JavaScript);
    let lines: Vec<&str> = stripped.lines().collect();
    assert_eq!(lines.len(), 8);
    assert_eq!(lines[0], "");
    assert_eq!(lines[1], "const a = 'https://example.com/x';");
    assert_eq!(lines[2], "const b = `a // b`;");
    assert_eq!(lines[3], "const r = /\\/\\//;");
    assert_eq!(lines[4], "");
    assert_eq!(lines[5], "");
    assert_eq!(lines[6], "");
    assert_eq!(lines[7], "const c = 1;");
}
#[test]
fn javascript_operation_anchor_matches_express_declarations() {
    let source = "\
const app = express();
app.get('/health', health);
router.post(\"/users/:id\", mw, updateUser);
app.route('/books')
  .get(listBooks)
  .post(createBook);
";
    assert!(operation_anchor_matches_in(
        "app.get('/health', health)",
        "GET",
        "/health",
        AnchorLanguage::JavaScript
    ));
    assert!(operation_anchor_matches_in(
        "router.post(\"/users/:id\", mw, updateUser)",
        "post",
        "/users/:id",
        AnchorLanguage::JavaScript
    ));
    for method in ["GET", "POST"] {
        assert!(operation_anchor_matches_in(
            "app.route('/books')\n  .get(listBooks)\n  .post(createBook);",
            method,
            "/books",
            AnchorLanguage::JavaScript
        ));
    }
    // Path from one declaration cannot combine with a method from another.
    assert!(!operation_anchor_matches_in(
        "app.get('/a', h); app.post('/b', h);",
        "POST",
        "/a",
        AnchorLanguage::JavaScript
    ));
    assert!(!operation_anchor_matches_in(
        "app.get('/health', health)",
        "POST",
        "/health",
        AnchorLanguage::JavaScript
    ));
    assert!(!operation_anchor_matches_in(
        "app.get('/health', health)",
        "GET",
        "/healthz",
        AnchorLanguage::JavaScript
    ));
    // Mounted router local declarations anchor the prefixed path on a
    // segment boundary only.
    assert!(operation_anchor_matches_in(
        "router.get('/items', list);",
        "GET",
        "/api/v1/items",
        AnchorLanguage::JavaScript
    ));
    assert!(!operation_anchor_matches_in(
        "router.get('/items', list);",
        "GET",
        "/api/v1/items-extra",
        AnchorLanguage::JavaScript
    ));
    assert!(operation_anchor_matches_in(
        "router.get('/', root);",
        "GET",
        "/api/",
        AnchorLanguage::JavaScript
    ));
    assert!(!operation_anchor_matches_in(
        "router.get('/', root);",
        "GET",
        "/api/items",
        AnchorLanguage::JavaScript
    ));
    // A nested client.get inside a handler call is not another route.
    assert!(!operation_anchor_matches_in(
        "app.get('/outer', () => { client.get('/inner', h); });",
        "GET",
        "/inner",
        AnchorLanguage::JavaScript
    ));
    let _ = source;
}
#[test]
fn javascript_anchor_rules_ignore_strings_comments_regex_and_templates() {
    let source = "\
const app = express();
// app.get('/commented', h);
/* app.post('/blocked', h); */
const fake = \"app.put('/string', h)\";
const tpl = `app.delete('/tpl', h)`;
const re = /app\\.get\\('\\/regex', h\\)/;
app.get('/real', (req, res) => {
  const name = 'field_x';
  const other = \"name\";
  // name: string
  const re2 = /name:/;
  const t = `name: string`;
  if (req.missing) res.status(404).json({ error: 'not found 500' });
  res.status(201).json({ name });
});
";
    let (_dir, reader) = repo_with_file("server.js", source);
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str, kind, target| {
        reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/p",
                cite("server.js", line, line, snippet),
                target,
            ),
            &rules,
        )
    };
    // Real route anchors.
    assert!(
        verify(
            7,
            "app.get('/real', (req, res) => {",
            ElementKind::Operation,
            AnchorTarget::operation("GET", "/real")
        )
        .is_kept()
    );
    // Fake route declarations in comments/strings/templates/regex drop.
    for (line, snippet, method, path) in [
        (2, "// app.get('/commented', h);", "GET", "/commented"),
        (3, "/* app.post('/blocked', h); */", "POST", "/blocked"),
        (
            4,
            "const fake = \"app.put('/string', h)\";",
            "PUT",
            "/string",
        ),
        (5, "const tpl = `app.delete('/tpl', h)`;", "DELETE", "/tpl"),
        (
            6,
            "const re = /app\\.get\\('\\/regex', h\\)/;",
            "GET",
            "/regex",
        ),
    ] {
        let result = verify(
            line,
            snippet,
            ElementKind::Operation,
            AnchorTarget::operation(method, path),
        );
        assert!(
            !result.is_kept(),
            "fake declaration must drop: line {line}, method {method}, path {path}: {result:?}"
        );
    }
    // Identifier anchors use word boundaries outside strings/comments.
    assert!(
        verify(
            8,
            "  const name = 'field_x';",
            ElementKind::RequestField,
            AnchorTarget::identifier("name")
        )
        .is_kept()
    );
    for (line, snippet) in [
        (9, "  const other = \"name\";"),
        (10, "  // name: string"),
        (11, "  const re2 = /name:/;"),
        (12, "  const t = `name: string`;"),
    ] {
        let result = verify(
            line,
            snippet,
            ElementKind::RequestField,
            AnchorTarget::identifier("name"),
        );
        assert!(!result.is_kept(), "line {line} must not anchor: {result:?}");
    }
    // Status numeric literals outside strings/comments anchor.
    assert!(
        verify(
            13,
            "  if (req.missing) res.status(404).json({ error: 'not found 500' });",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404)
        )
        .is_kept()
    );
    assert!(
        !verify(
            13,
            "  if (req.missing) res.status(404).json({ error: 'not found 500' });",
            ElementKind::StatusCode,
            AnchorTarget::status_code(500)
        )
        .is_kept()
    );
    assert!(
        verify(
            14,
            "  res.status(201).json({ name });",
            ElementKind::StatusCode,
            AnchorTarget::status_code(201)
        )
        .is_kept()
    );
    // Security token presence ignores strings/comments.
    assert!(
        !verify(
            1,
            "const app = express();",
            ElementKind::Security,
            AnchorTarget::security()
        )
        .is_kept()
    );
    let auth_source = "\
app.use(authMiddleware);
const s = 'authMiddleware';
// requireAuth
app.use('/admin', requireAuth);
";
    let (_dir, auth_reader) = repo_with_file("auth.ts", auth_source);
    let verify_auth = |line: u32, snippet: &str| {
        auth_reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Security,
                "/security",
                cite("auth.ts", line, line, snippet),
                AnchorTarget::security(),
            ),
            &rules,
        )
    };
    assert!(verify_auth(1, "app.use(authMiddleware);").is_kept());
    assert!(!verify_auth(2, "const s = 'authMiddleware';").is_kept());
    assert!(!verify_auth(3, "// requireAuth").is_kept());
    assert!(verify_auth(4, "app.use('/admin', requireAuth);").is_kept());
}
#[test]
fn javascript_multiline_template_and_block_comment_lines_are_masked() {
    let source = "\
const app = express();
const t = `line1
field_x
404
requires_auth
line5`;
/*
block_field
*/
";
    let (_dir, reader) = repo_with_file("server.js", source);
    let rules = AnchorRules::empty();
    for (line, snippet, kind, target) in [
        (
            3,
            "field_x",
            ElementKind::RequestField,
            AnchorTarget::identifier("field_x"),
        ),
        (
            4,
            "404",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        ),
        (
            5,
            "requires_auth",
            ElementKind::Security,
            AnchorTarget::security(),
        ),
        (
            8,
            "block_field",
            ElementKind::RequestField,
            AnchorTarget::identifier("block_field"),
        ),
    ] {
        let result = reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/p",
                cite("server.js", line, line, snippet),
                target.clone(),
            ),
            &rules,
        );
        assert!(
            !result.is_kept(),
            "multiline string/comment line {line} must be masked: {result:?}"
        );
        let _ = target;
    }
    // Citing the full template opener line still lets a route-ish call
    // on another line anchor normally.
    let normal = "\
app.get('/ok', handler);
";
    let (_dir, normal_reader) = repo_with_file("ok.ts", normal);
    assert!(
        normal_reader
            .verify_element_citation(
                &request(
                    "route",
                    ElementKind::Operation,
                    "/p",
                    cite("ok.ts", 1, 1, "app.get('/ok', handler);"),
                    AnchorTarget::operation("GET", "/ok"),
                ),
                &rules,
            )
            .is_kept()
    );
}
#[test]
fn javascript_regex_division_and_statement_contexts_do_not_leak_anchors() {
    let source = "\
if (x) /secretField/.test(y);
if (x) /requireAuth/.test(y);
if (x) {} /404/.test(y);
const a = a++ / b; // secretField
const b = a + b; // 404 requireAuth
const c = {}; /afterBlock/.test(c);
return /returnedRegex/.test(c);
const d = a / b;
const secretField = 1;
";
    let (_dir, reader) = repo_with_file("state.js", source);
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str, kind, target| {
        reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/p",
                cite("state.js", line, line, snippet),
                target,
            ),
            &rules,
        )
    };
    assert!(
        !verify(
            1,
            "if (x) /secretField/.test(y);",
            ElementKind::RequestField,
            AnchorTarget::identifier("secretField"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            2,
            "if (x) /requireAuth/.test(y);",
            ElementKind::Security,
            AnchorTarget::security(),
        )
        .is_kept()
    );
    assert!(
        !verify(
            3,
            "if (x) {} /404/.test(y);",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        )
        .is_kept()
    );
    assert!(
        !verify(
            4,
            "const a = a++ / b; // secretField",
            ElementKind::RequestField,
            AnchorTarget::identifier("secretField"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            5,
            "const b = a + b; // 404 requireAuth",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        )
        .is_kept()
    );
    assert!(
        !verify(
            5,
            "const b = a + b; // 404 requireAuth",
            ElementKind::Security,
            AnchorTarget::security(),
        )
        .is_kept()
    );
    assert!(
        !verify(
            6,
            "const c = {}; /afterBlock/.test(c);",
            ElementKind::RequestField,
            AnchorTarget::identifier("afterBlock"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            7,
            "return /returnedRegex/.test(c);",
            ElementKind::RequestField,
            AnchorTarget::identifier("returnedRegex"),
        )
        .is_kept()
    );
    // A real declaration still anchors after the fixes.
    assert!(
        verify(
            9,
            "const secretField = 1;",
            ElementKind::RequestField,
            AnchorTarget::identifier("secretField"),
        )
        .is_kept()
    );
    assert!(
        !strip_comments_in(
            "const x = a++ / b; // secretField",
            AnchorLanguage::JavaScript
        )
        .contains("secretField")
    );
    assert!(
        !strip_comments_in(
            "const x = {} / b; // secretField",
            AnchorLanguage::JavaScript
        )
        .contains("secretField")
    );
}
// Issue #94: a `/` that begins a regex literal must be masked even when the
// preceding construct is a spread, a label/`case` colon, an arrow block
// body, or a `break`/`continue`/`debugger` statement (ASI).
#[test]
fn javascript_regex_after_spread_label_arrow_block_and_statement_keywords_is_masked() {
    let source = "\
const spread = [.../secretField/];
label: {} /secretField/.test(y);
switch (x) { case 1: {} /secretField/.test(y); }
const f = () => {}
/secretField/.test(y);
while (x) { break
/secretField/.test(y); }
while (y) { continue
/secretField/.test(y); }
debugger
/secretField/.test(y);
while (z) { break outer
/secretField/.test(y); }
const secretField = 1;
";
    let (_dir, reader) = repo_with_file("issue94.js", source);
    let rules = AnchorRules::empty();
    let verify = |start: u32, end: u32, snippet: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::RequestField,
                "/p",
                cite("issue94.js", start, end, snippet),
                AnchorTarget::identifier("secretField"),
            ),
            &rules,
        )
    };
    for (start, end, snippet) in [
        (1, 1, "const spread = [.../secretField/];"),
        (2, 2, "label: {} /secretField/.test(y);"),
        (3, 3, "switch (x) { case 1: {} /secretField/.test(y); }"),
        (4, 5, "const f = () => {}\n/secretField/.test(y);"),
        (6, 7, "while (x) { break\n/secretField/.test(y); }"),
        (8, 9, "while (y) { continue\n/secretField/.test(y); }"),
        (10, 11, "debugger\n/secretField/.test(y);"),
        (12, 13, "while (z) { break outer\n/secretField/.test(y); }"),
    ] {
        let result = verify(start, end, snippet);
        assert_eq!(
            result.drop_record().map(|dropped| dropped.drop_reason),
            Some(DropReason::AnchorMismatch),
            "line {start}: regex body must be masked, not a snippet mismatch"
        );
    }
    // A real declaration after the regex statements still anchors.
    assert!(
        verify(14, 14, "const secretField = 1;").is_kept(),
        "plain declaration must still anchor"
    );

    // Spread items are still regex literals, so neither body leaks.
    let spread_source = "const x = [.../a/, /b/];\n";
    let (_dir, spread_reader) = repo_with_file("spread.js", spread_source);
    for anchor in ["a", "b"] {
        let result = spread_reader.verify_element_citation(
            &request(
                "route",
                ElementKind::RequestField,
                "/p",
                cite("spread.js", 1, 1, "const x = [.../a/, /b/];"),
                AnchorTarget::identifier(anchor),
            ),
            &rules,
        );
        assert_eq!(
            result.drop_record().map(|dropped| dropped.drop_reason),
            Some(DropReason::AnchorMismatch),
            "spread regex body {anchor} must be masked"
        );
    }
    // An arrow returning a parenthesized object still ends an expression,
    // so the following `/` is division and the trailing comment is stripped.
    assert!(
        !strip_comments_in(
            "const x = () => ({}) / 2; // secretField",
            AnchorLanguage::JavaScript
        )
        .contains("secretField")
    );
}
#[test]
fn javascript_regex_closing_slash_before_comment_or_multiplier_is_preserved() {
    let source = "\
const x = /secretField/// comment
const y = /404/// comment
const z = /requireAuth/// comment
const r = /a/;// comment
const s = /a/ /* comment */
const m = /a/*2;
app.get('/real', h);
const after = 1;
";
    let (_dir, reader) = repo_with_file("regex-edge.js", source);
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str, kind, target| {
        reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/p",
                cite("regex-edge.js", line, line, snippet),
                target,
            ),
            &rules,
        )
    };
    assert!(
        !verify(
            1,
            "const x = /secretField/// comment",
            ElementKind::RequestField,
            AnchorTarget::identifier("secretField"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            2,
            "const y = /404/// comment",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        )
        .is_kept()
    );
    assert!(
        !verify(
            3,
            "const z = /requireAuth/// comment",
            ElementKind::Security,
            AnchorTarget::security(),
        )
        .is_kept()
    );
    assert!(
        !verify(
            4,
            "const r = /a/;// comment",
            ElementKind::RequestField,
            AnchorTarget::identifier("a"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            5,
            "const s = /a/ /* comment */",
            ElementKind::RequestField,
            AnchorTarget::identifier("a"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            6,
            "const m = /a/*2;",
            ElementKind::RequestField,
            AnchorTarget::identifier("a"),
        )
        .is_kept()
    );
    assert!(
        verify(
            7,
            "app.get('/real', h);",
            ElementKind::Operation,
            AnchorTarget::operation("GET", "/real"),
        )
        .is_kept()
    );
    assert!(
        verify(
            8,
            "const after = 1;",
            ElementKind::RequestField,
            AnchorTarget::identifier("after"),
        )
        .is_kept()
    );

    let stripped = strip_comments_in(
        "const x = /secretField/// comment\nconst y = 1;",
        AnchorLanguage::JavaScript,
    );
    assert_eq!(stripped, "const x = /secretField/\nconst y = 1;");
    let stripped = strip_comments_in(
        "const r = /a/;// comment\nconst s = /a/ /* comment */\nconst m = /a/*2;\nconst after = 1;",
        AnchorLanguage::JavaScript,
    );
    assert_eq!(
        stripped,
        "const r = /a/;\nconst s = /a/\nconst m = /a/*2;\nconst after = 1;"
    );
}
#[test]
fn javascript_dollar_is_an_identifier_boundary() {
    let source = "\
const $id = 1;
const id$ = 2;
const id = 3;
const v = $404;
const $requireAuth = 1;
$requireAuth();
requireAuth();
const ok = 404;
";
    let (_dir, reader) = repo_with_file("dollar.js", source);
    let rules = AnchorRules::empty();
    let verify = |line: u32, snippet: &str, kind, target| {
        reader.verify_element_citation(
            &request(
                "route",
                kind,
                "/p",
                cite("dollar.js", line, line, snippet),
                target,
            ),
            &rules,
        )
    };
    assert!(
        !verify(
            1,
            "const $id = 1;",
            ElementKind::RequestField,
            AnchorTarget::identifier("id"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            2,
            "const id$ = 2;",
            ElementKind::RequestField,
            AnchorTarget::identifier("id"),
        )
        .is_kept()
    );
    assert!(
        verify(
            3,
            "const id = 3;",
            ElementKind::RequestField,
            AnchorTarget::identifier("id"),
        )
        .is_kept()
    );
    assert!(
        !verify(
            4,
            "const v = $404;",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        )
        .is_kept()
    );
    assert!(
        !verify(
            5,
            "const $requireAuth = 1;",
            ElementKind::Security,
            AnchorTarget::security(),
        )
        .is_kept()
    );
    assert!(
        !verify(
            6,
            "$requireAuth();",
            ElementKind::Security,
            AnchorTarget::security(),
        )
        .is_kept()
    );
    assert!(
        verify(
            7,
            "requireAuth();",
            ElementKind::Security,
            AnchorTarget::security(),
        )
        .is_kept()
    );
    assert!(
        verify(
            8,
            "const ok = 404;",
            ElementKind::StatusCode,
            AnchorTarget::status_code(404),
        )
        .is_kept()
    );
}
#[test]
fn javascript_path_selection_and_public_helpers() {
    assert!(is_javascript_path(Path::new("a.js")));
    assert!(is_javascript_path(Path::new("a.ts")));
    assert!(is_javascript_path(Path::new("a.tsx")));
    assert!(!is_javascript_path(Path::new("a.rs")));
    assert!(!is_rust_path(Path::new("a.js")));
    let _ = AnchorLanguage::JavaScript;
}
