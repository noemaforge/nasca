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
    // Handlers of DELETE requests.
    (
        "java",
        r#"    public void delete(@RequestHeader("X-Passcode") String key) {"#,
    ),
    (
        "kt",
        r#"    fun delete(@RequestHeader("X-Passcode") key: String) {"#,
    ),
    (
        "py",
        r#"async def delete(id: int, key: str = Header(..., alias="X-Passcode")):"#,
    ),
    ("ts", r#"  delete(@Headers("X-Passcode") key: string) {"#),
    (
        "rs",
        r#"async fn delete(headers: HeaderMap) { headers.get("X-Passcode") }"#,
    ),
    ("go", r#"	key := c.Request().Header.Get("X-Passcode")"#),
    ("kt", r#"    val key = call.request.header("X-Passcode")"#),
    ("rs", r#"    let key = parts.headers.get("X-Passcode");"#),
    ("py", r#"    key = self.request.headers["X-Passcode"]"#),
    ("php", r#"    $key = $this->request->header('X-Passcode');"#),
    ("js", r#"this.key = req.headers["x-passcode"];"#),
    (
        "js",
        r#"app.delete("/x", (req) => check(req.get("X-Passcode")));"#,
    ),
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
    // Written or deleted.
    ("py", r#"    request.headers["X-Passcode"] = key"#),
    ("js", r#"req.headers["x-passcode"] = key;"#),
    ("rb", r#"    request.headers["X-Passcode"] = key"#),
    ("go", r#"	req.Header["X-Passcode"] = []string{key}"#),
    ("cs", r#"    Request.Headers["X-Passcode"] = key;"#),
    ("py", r#"    del request.headers["X-Passcode"]"#),
    ("js", r#"delete req.headers["x-passcode"];"#),
    ("php", r#"    unset($request->headers["X-Passcode"]);"#),
    // A request that the code itself sent, or the answer to it.
    ("rs", r#"    let key = resp.headers.get("X-Passcode");"#),
    ("go", r#"	key := resp.Request.Header.Get("X-Passcode")"#),
    ("py", r#"    key = resp.request.headers["X-Passcode"]"#),
    (
        "kt",
        r#"    val key = client.request.headers["X-Passcode"]"#,
    ),
    ("js", r#"const key = send().request.headers["x-passcode"];"#),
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
    ("js", r#"res.status(429).set("Retry-After", "1");"#),
    (
        "java",
        r#"    return ResponseEntity.status(429).header("Retry-After", "1").build();"#,
    ),
    (
        "php",
        r#"    return response($body, 429)->header('Retry-After', 1);"#,
    ),
    (
        "go",
        "	w.Header().Set(\n\t\t\"Retry-After\",\n\t\twait,\n\t)",
    ),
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
    ("php", r#"    $wait = $response->header('Retry-After');"#),
    ("go", r#"	wait := ctx.Header("Retry-After")"#),
    ("js", r#"const wait = res.header("Retry-After");"#),
    ("js", r#"const wait = res.header("Retry-After",);"#),
    (
        "kt",
        r#"    val wait = call.response.header("Retry-After")"#,
    ),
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
    let go = &SETS[4..7];
    check(ElementKind::ResponseField, &target, go, false);
}

/// What `nasca verify` finds stale in a route that needs the key in `header`,
/// and cites the line that reads `X-Passcode` for it and for a response header.
fn stale(header: &str, sent_in: &str, extra_scheme: bool) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let source =
        "return r.Header.Get(\"X-Passcode\") == key\nw.Header().Set(\"Retry-After\", \"1\")\n";
    fs::write(root.join("a.go"), source).expect("source");
    let mut requirement = json!({"passcode": []});
    if extra_scheme {
        requirement["second"] = json!([]);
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
            "passcode": {"type": "apiKey", "in": sent_in, "name": header},
            "second": {"type": "http", "scheme": "bearer"}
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
    let right = stale("X-Passcode", "header", false);
    assert!(!right.contains("anchorMismatch"), "{right}");
    let wrong = stale("X-Other", "header", false);
    assert!(wrong.contains("anchorMismatch"), "{wrong}");
    assert!(!wrong.contains("Retry-After\""), "{wrong}");
    let query = stale("X-Passcode", "query", false);
    assert!(query.contains("anchorMismatch"), "{query}");
    // The line does not show the other scheme.
    let two = stale("X-Passcode", "header", true);
    assert!(two.contains("anchorMismatch"), "{two}");
}

const SERVER: &str = r#"use axum::{Router, routing::get};

fn router() -> Router {
    Router::new().route("/nodes", get(nodes))
}

fn has_passcode(headers: &HeaderMap) -> bool {
    headers.get("X-Passcode") == Some(KEY)
}

async fn nodes(headers: HeaderMap) -> StatusCode {
    StatusCode::OK
}
"#;

/// Runs `nasca` in `root` and returns its JSON.
fn nasca(root: &Path, args: &[&str]) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_nasca"))
        .current_dir(root)
        .env("GIT_CEILING_DIRECTORIES", root)
        .args(args)
        .arg("--json")
        .output()
        .expect("nasca");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{args:?}: {output:?}"))
}

/// Submits the route with this `security`, changes the source without touching
/// what it cites, and verifies again. Returns both answers.
fn submit(mut security: serde_json::Value) -> (String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir(root.join("src")).expect("src");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\naxum = \"0.7\"\n",
    )
    .expect("manifest");
    fs::write(root.join("src/server.rs"), SERVER).expect("source");
    let cite = |needle: &str| {
        let (at, line) = SERVER
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(needle))
            .expect("line");
        json!({"file": "src/server.rs", "start_line": at + 1, "end_line": at + 1, "snippet": line})
    };
    nasca(root, &["init"]);
    nasca(root, &["discover"]);
    let claim = nasca(root, &["next", "--kind", "route"]);
    security["citation"] = cite("headers.get");
    let fragment = json!({
        "kind": "route",
        "task_id": "route:GET /nodes",
        "method": "GET",
        "path": "/nodes",
        "transport": "http",
        "operation_citation": cite(".route("),
        "handler_citation": cite("async fn nodes"),
        "security": security,
        "parameters": [],
        "responses": {"200": {
            "content_type": "application/json",
            "headers": {},
            "citation": cite("StatusCode::OK")
        }}
    });
    fs::write(root.join("fragment.json"), fragment.to_string()).expect("fragment");
    let claim = claim["claim_id"].as_str().expect("claim");
    let submitted = nasca(root, &["submit", "fragment.json", "--claim-id", claim]);
    fs::write(root.join("src/server.rs"), format!("{SERVER}\n// more\n")).expect("source");
    let verified = nasca(root, &["verify"]);
    (submitted.to_string(), verified.to_string())
}

#[test]
fn submit_takes_the_header_from_the_draft() {
    for security in [
        json!({"scheme": "api_key", "name": "passcode", "header_name": "X-Passcode"}),
        json!({"scheme": "api_key", "name": "X-Passcode"}),
    ] {
        let (submitted, verified) = submit(security.clone());
        assert!(
            !submitted.contains("anchorMismatch"),
            "{security}: {submitted}"
        );
        assert!(
            !verified.contains("anchorMismatch"),
            "{security}: {verified}"
        );
    }
    for security in [
        json!({"scheme": "api_key", "name": "X-Passcode", "header_name": "X-Other"}),
        json!({"scheme": "bearer", "name": "X-Passcode"}),
    ] {
        let (submitted, _) = submit(security.clone());
        assert!(
            submitted.contains("anchorMismatch"),
            "{security}: {submitted}"
        );
    }
}
