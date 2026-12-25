//! Issues #192 and #193: the call that reads an API key's header is evidence of
//! the route's security, and the call that sets a response header is evidence of
//! that header.

use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::core::evidence::ElementKind;
use nasca::io::citation_reader::{AnchorRules, AnchorTarget, anchor_language};
use serde_json::json;

type Case = (&'static str, &'static str);

/// Collects every wrong answer, so that one run shows them all.
fn check(kind: ElementKind, target: &AnchorTarget, cases: &[Case], expected: bool) {
    let wrong: Vec<_> = cases
        .iter()
        .filter(|(extension, text)| {
            let language = anchor_language(Path::new(&format!("a.{extension}")));
            AnchorRules::empty().matches_in(kind, target, text, language) != expected
        })
        .map(|(extension, text)| format!("{extension}: {text}"))
        .collect();
    assert!(
        wrong.is_empty(),
        "{target:?} should {}anchor:\n{}",
        if expected { "" } else { "not " },
        wrong.join("\n")
    );
}

const READS: &[Case] = &[
    ("go", r#"	return r.Header.Get("X-Passcode") == "s""#),
    ("go", r#"	if c.Request.Header.Get("x-passcode") != key {"#),
    ("go", r#"	key := c.GetHeader("X-Passcode")"#),
    (
        "js",
        r#"if (req.headers["x-passcode"] !== key) return next(err);"#,
    ),
    (
        "js",
        r#"if (req.get("X-Passcode") !== key) return next(err);"#,
    ),
    ("ts", r#"const key = request.headers.get("X-Passcode");"#),
    ("js", r#"const key = c.req.header("X-Passcode");"#),
    ("py", r#"    key = request.headers.get("X-Passcode")"#),
    ("py", r#"    if request.headers["X-Passcode"] != KEY:"#),
    ("py", r#"def f(key: str = Header(alias="X-Passcode")):"#),
    ("rs", r#"    let key = req.headers().get("x-passcode");"#),
    ("rs", r#"    let key = headers.get("X-Passcode");"#),
    (
        "java",
        r#"    String key = request.getHeader("X-Passcode");"#,
    ),
    (
        "java",
        r#"    void f(@RequestHeader("X-Passcode") String key) {"#,
    ),
    ("kt", r#"    val key = call.request.headers["X-Passcode"]"#),
    ("cs", r#"    var key = Request.Headers["X-Passcode"];"#),
    (
        "cs",
        r#"    void F([FromHeader(Name = "X-Passcode")] string key) {}"#,
    ),
    ("php", r#"    $key = $request->header('X-Passcode');"#),
    ("rb", r#"    key = request.headers["X-Passcode"]"#),
    ("blood", r#"    let key = req.header("X-Passcode") ?? """#),
];

/// These name the header, or a header, without reading this one from a request.
const NOT_READS: &[Case] = &[
    ("go", r#"	if !hasPasscode(r) {"#),
    ("go", r#"	return r.Header.Get("X-Other") == "s""#),
    ("go", r#"	key := resp.Header.Get("X-Passcode")"#),
    ("go", r#"	req.Header.Set("X-Passcode", key)"#),
    ("go", r#"	w.Header().Set("X-Passcode", key)"#),
    ("go", r#"	log.Print("X-Passcode")"#),
    ("go", r#"	log.Print(`r.Header.Get("X-Passcode")`)"#),
    ("js", r#"const key = res.headers.get("X-Passcode");"#),
    ("js", r#"res.setHeader("X-Passcode", key);"#),
    ("py", r#"    key = response.headers.get("X-Passcode")"#),
    ("rs", r#"    let key = resp.headers().get("X-Passcode");"#),
    (
        "java",
        r#"    String key = response.getHeader("X-Passcode");"#,
    ),
    ("cs", r#"    Response.Headers.Append("X-Passcode", key);"#),
    ("php", r#"    $response->header('X-Passcode', $key);"#),
    ("blood", r#"    let key = res.header("X-Passcode") ?? """#),
    ("blood", r#"    r.with_header("X-Passcode", key)"#),
];

#[test]
fn reading_the_header_shows_an_api_key() {
    let target = AnchorTarget::api_key("X-Passcode");
    check(ElementKind::Security, &target, READS, true);
    check(ElementKind::Security, &target, NOT_READS, false);
    // Another scheme needs a guard, and a guard is still enough for this one.
    check(
        ElementKind::Security,
        &AnchorTarget::security(),
        READS,
        false,
    );
    let guards: &[Case] = &[
        ("go", "r.Use(AuthMiddleware)"),
        ("rs", "require_write_gate()"),
    ];
    check(ElementKind::Security, &target, guards, true);
    check(
        ElementKind::Security,
        &AnchorTarget::api_key(""),
        READS,
        false,
    );
}

const SETS: &[Case] = &[
    ("go", r#"	w.Header().Set("Retry-After", "1")"#),
    ("go", r#"	w.Header().Add("retry-after", "1")"#),
    ("go", r#"	c.Header("Retry-After", "1")"#),
    ("js", r#"res.setHeader("Retry-After", "1");"#),
    ("js", r#"res.set("Retry-After", "1").status(503);"#),
    ("ts", r#"reply.header("Retry-After", 1);"#),
    ("ts", r#"response.headers.set("Retry-After", "1");"#),
    (
        "py",
        r#"    return JSONResponse(body, headers={"Retry-After": "1"})"#,
    ),
    (
        "rs",
        r#"    HttpResponse::Ok().insert_header(("Retry-After", "1"))"#,
    ),
    ("java", r#"    response.setHeader("Retry-After", "1");"#),
    (
        "java",
        r#"    return ResponseEntity.ok().header("Retry-After", "1").build();"#,
    ),
    ("kt", r#"    call.response.header("Retry-After", "1")"#),
    ("cs", r#"    Response.Headers.Append("Retry-After", "1");"#),
    ("php", r#"    return response()->header('Retry-After', 1);"#),
    ("php", r#"    $response->headers->set('Retry-After', 1);"#),
    ("rb", r#"    response.set_header("Retry-After", "1")"#),
    ("blood", r#"    r.with_header("Retry-After", "1")"#),
];

const NOT_SETS: &[Case] = &[
    ("go", r#"	w.Header().Set("X-Other", "Retry-After")"#),
    ("go", r#"	req.Header.Set("Retry-After", "1")"#),
    ("go", r#"	w.Header().Del("Retry-After")"#),
    ("go", r#"	w.Header().Set(name, "Retry-After")"#),
    ("go", r#"	w.Header().Set("Retry-After"+suffix, "1")"#),
    ("go", r#"	log.Print("Retry-After")"#),
    ("js", r#"const wait = res.headers.get("Retry-After");"#),
    ("js", r#"req.setHeader("Retry-After", "1");"#),
    ("java", r#"    connection.setHeader("Retry-After", "1");"#),
    ("blood", r#"    let wait = res.header("Retry-After") ?? """#),
];

#[test]
fn setting_the_header_shows_a_response_header() {
    let target = AnchorTarget::identifier("Retry-After");
    check(ElementKind::Header, &target, SETS, true);
    check(ElementKind::Header, &target, NOT_SETS, false);
    // A schema field is not shown by a header of its name.
    let go = &SETS[..3];
    check(ElementKind::ResponseField, &target, go, false);
}

/// What `nasca verify` finds stale in a route that needs the key in `header`,
/// and cites the line that reads `X-Passcode` for it and for a response header.
fn stale(header: &str, extra_scheme: bool) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let source =
        "return r.Header.Get(\"X-Passcode\") == key\nw.Header().Set(\"Retry-After\", \"1\")\n";
    fs::write(root.join("a.go"), source).expect("source");
    let mut requirement = json!({"passcode": []});
    if extra_scheme {
        requirement["other"] = json!([]);
    }
    let spec = json!({
        "openapi": "3.1.0",
        "info": {"title": "t", "version": "1"},
        "paths": {"/nodes": {"get": {
            "operationId": "x",
            "security": [requirement],
            "responses": {"200": {
                "description": "ok",
                "headers": {"Retry-After": {"schema": {"type": "string"}}}
            }}
        }}},
        "components": {"securitySchemes": {
            "passcode": {"type": "apiKey", "in": "header", "name": header},
            "other": {"type": "http", "scheme": "bearer"}
        }}
    });
    fs::write(root.join("openapi.yaml"), spec.to_string()).expect("spec");
    let cited = |line: u32| json!({"evidence": "cited", "citation": {"file": "a.go", "start_line": line, "end_line": line}});
    let evidence = json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "format_version": "1.0",
        "openapi": "3.1.0",
        "elements": {
            "/paths/GET ~1nodes/security": cited(1),
            "/components/securitySchemes/passcode": cited(1),
            "/paths/GET ~1nodes/responses/200/headers/Retry-After": cited(2)
        }
    });
    fs::write(root.join("evidence.json"), evidence.to_string()).expect("evidence");
    let output = Command::new(env!("CARGO_BIN_EXE_nasca"))
        .arg("--repo")
        .arg(root)
        .arg("verify")
        .arg("--spec")
        .arg(root.join("openapi.yaml"))
        .arg("--evidence")
        .arg(root.join("evidence.json"))
        .arg("--json")
        .output()
        .expect("nasca verify");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("report");
    report["stale"].to_string()
}

#[test]
fn verify_takes_the_header_from_the_contract() {
    let right = stale("X-Passcode", false);
    assert!(!right.contains("anchorMismatch"), "{right}");
    let wrong = stale("X-Other", false);
    assert!(wrong.contains("anchorMismatch"), "{wrong}");
    assert!(!wrong.contains("Retry-After\""), "{wrong}");
    // The line does not show the other scheme.
    let two = stale("X-Passcode", true);
    assert!(two.contains("anchorMismatch"), "{two}");
}
