use super::*;
use crate::core::evidence::ElementKind;

#[test]
fn operation_anchor_matches_go_nethttp_and_chi_registrations() {
    let go = "\
package main

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc(\"GET /api/users/{id}\", getUser)
    mux.Handle(\"POST /api/users\", createUser)
    http.HandleFunc(\"/legacy\", legacy)
    r := chi.NewRouter()
    r.Get(\"/api/runs/{id}\", getRun)
    r.Route(\"/items\", func(r chi.Router) {
        r.Post(\"/\", createItem)
    })
}
";
    let (_dir, reader) = repo_with_file("routes.go", go);
    let rules = AnchorRules::empty();
    let verify = |method: &str, path: &str, citation: &Citation| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                citation.clone(),
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };
    let span = |start: u32, end: u32| {
        let lines: Vec<&str> = go.lines().collect();
        cite(
            "routes.go",
            start,
            end,
            &lines[start as usize - 1..end as usize].join("\n"),
        )
    };

    assert!(verify("GET", "/api/users/{id}", &span(5, 5)).is_kept());
    assert!(verify("POST", "/api/users", &span(6, 6)).is_kept());
    // A method-less net/http pattern matches every method.
    assert!(verify("GET", "/legacy", &span(7, 7)).is_kept());
    assert!(verify("DELETE", "/legacy", &span(7, 7)).is_kept());
    // A mounted prefix is a suffix of the emitted path.
    assert!(verify("GET", "/v1/api/runs/{id}", &span(9, 9)).is_kept());
    // A chi Route prefix plus a local root registration.
    assert!(verify("POST", "/items/", &span(10, 12)).is_kept());

    for (method, path, lines) in [
        ("POST", "/api/users/{id}", (5, 5)),
        ("GET", "/api/users", (5, 5)),
        ("GET", "/api/runs", (9, 9)),
        ("POST", "/items", (10, 12)),
    ] {
        let result = verify(method, path, &span(lines.0, lines.1));
        assert_eq!(
            result.drop_record().map(|drop| drop.drop_reason),
            Some(DropReason::AnchorMismatch),
            "{method} {path} must not anchor"
        );
    }
}
#[test]
fn operation_anchor_go_matches_constant_pattern_expressions() {
    let go = "\
package main

const (
    startPath          = \"/start\"
    RouteDeleteAccount = \"POST /api/account/deletion\"
)

func routes() {
    mux.HandleFunc(\"GET \"+startPath, handler)
    mux.Handle(RouteDeleteAccount, handler)
    mux.Handle(\"/api/\"+resource, handler)
    mux.HandleFunc(\"GET \"+buildPath(), handler)
}
";
    let (_dir, reader) = repo_with_file("routes.go", go);
    let rules = AnchorRules::empty();
    let verify = |method: &str, path: &str, start: u32, end: u32| {
        let lines: Vec<&str> = go.lines().collect();
        let citation = cite(
            "routes.go",
            start,
            end,
            &lines[start as usize - 1..end as usize].join("\n"),
        );
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                citation,
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };

    // Literal chunks anchor the method and the known path fragments.
    assert!(verify("GET", "/start", 9, 9).is_kept());
    assert!(verify("GET", "/api/items", 11, 11).is_kept());
    // A constant operand is opaque but still a registration.
    assert!(verify("POST", "/api/account/deletion", 10, 10).is_kept());
    for (method, path, line) in [
        ("POST", "/start", 9),
        ("GET", "/other", 11),
        // A call operand is not a constant concatenation: fail closed.
        ("GET", "/built", 12),
    ] {
        let result = verify(method, path, line, line);
        assert_eq!(
            result.drop_record().map(|drop| drop.drop_reason),
            Some(DropReason::AnchorMismatch),
            "{method} {path} must not anchor"
        );
    }
}
#[test]
fn operation_anchor_go_requires_a_wildcard_for_literal_gaps() {
    // Adjacent literal chunks may not skip source text.
    assert!(go_operation_anchor_matches(
        "mux.HandleFunc(\"GET /a\"+\"/b\", h)",
        "GET",
        "/a/b"
    ));
    assert!(!go_operation_anchor_matches(
        "mux.HandleFunc(\"GET /a\"+\"/b\", h)",
        "GET",
        "/aX/b"
    ));
    // A constant operand between chunks justifies a gap.
    assert!(go_operation_anchor_matches(
        "mux.HandleFunc(\"GET \"+suffix, h)",
        "GET",
        "/aX/b"
    ));
    // Method-less Handle form still anchors after the operation method.
    assert!(go_operation_anchor_matches(
        "mux.Handle(\"/api/\"+resource, h)",
        "GET",
        "/api/items"
    ));
}
#[test]
fn operation_anchor_go_ignores_comments_and_raw_strings() {
    let go = "\
package main

// mux.HandleFunc(\"GET /fake\", h)
var doc = `
mux.HandleFunc(\"GET /raw\", h)
`
func real() {
    mux.HandleFunc(\"GET /real\", h)
}
";
    let (_dir, reader) = repo_with_file("routes.go", go);
    let rules = AnchorRules::empty();
    let verify = |method: &str, path: &str, start: u32, end: u32| {
        let lines: Vec<&str> = go.lines().collect();
        let citation = cite(
            "routes.go",
            start,
            end,
            &lines[start as usize - 1..end as usize].join("\n"),
        );
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                citation,
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };
    assert!(verify("GET", "/real", 8, 8).is_kept());
    for (path, lines) in [("/fake", (3, 3)), ("/raw", (4, 6))] {
        let result = verify("GET", path, lines.0, lines.1);
        assert_eq!(
            result.drop_record().map(|drop| drop.drop_reason),
            Some(DropReason::AnchorMismatch),
            "{path} inside a comment or raw string must not anchor"
        );
    }
}
#[test]
fn status_anchor_matches_go_symbols_and_implicit_ok_markers() {
    let go = "\
func handler(w http.ResponseWriter, r *http.Request) {
    w.WriteHeader(http.StatusNotFound)
    json.NewEncoder(w).Encode(map[string]string{\"error\": \"missing\"})
}
";
    let (_dir, reader) = repo_with_file("handler.go", go);
    let rules = go_rules();
    let verify = |code: u16, start: u32, end: u32| {
        let lines: Vec<&str> = go.lines().collect();
        let citation = cite(
            "handler.go",
            start,
            end,
            &lines[start as usize - 1..end as usize].join("\n"),
        );
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::StatusCode,
                "/responses",
                citation,
                AnchorTarget::status_code(code),
            ),
            &rules,
        )
    };
    assert!(verify(404, 1, 4).is_kept());
    assert!(verify(200, 1, 4).is_kept());
    assert!(verify(400, 1, 4).drop_record().is_some());
}
#[test]
fn go_comment_stripping_keeps_strings_and_raw_string_contents() {
    let go = "r.Get(\"/x\") // r.Get(\"/hidden\")\n/* r.Post(\"/block\") */\nr.Get(\"/y\")\nvar q = `// raw`\n";
    let stripped = strip_comments_in(go, AnchorLanguage::Go);
    assert_eq!(stripped, "r.Get(\"/x\")\n\nr.Get(\"/y\")\nvar q = `// raw`");
}
