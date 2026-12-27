//! A request parameter in Blood is anchored by the key that `pkg/http` reads, in
//! the parameter's own location, as in the other languages (issue #162).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::core::evidence::ElementKind;
use nasca::core::fragment::ParameterLocation::{self, Cookie, Header, Path as InPath, Query};
use nasca::io::citation_reader::{
    AnchorRules, AnchorTarget, anchor_language, anchor_text_for_span,
};
use serde_json::{Value, json};

fn matches(target: &AnchorTarget, kind: ElementKind, text: &str) -> bool {
    let path = Path::new("a.blood");
    // Without its comments and raw strings, as the citation gate reads it.
    let text = anchor_text_for_span(path, text, 1, text.lines().count() as u32);
    AnchorRules::empty().matches_in(kind, target, &text, anchor_language(path))
}

fn anchors(location: ParameterLocation, text: &str, name: &str) -> bool {
    let target = AnchorTarget::parameter(name, location);
    matches(&target, ElementKind::Param, text)
}

type Case = (ParameterLocation, &'static str);

/// Collects every wrong answer, so that one run shows them all.
#[track_caller]
fn check(cases: &[Case], name: &str, expected: bool) {
    let wrong: Vec<_> = cases
        .iter()
        .filter(|(location, text)| anchors(*location, text, name) != expected)
        .map(|(location, text)| format!("{location:?}: {text}"))
        .collect();
    assert!(
        wrong.is_empty(),
        "`{name}` should {}anchor:\n{}",
        if expected { "" } else { "not " },
        wrong.join("\n")
    );
}

/// The code reads `x-max` into a variable called `limit`.
const RENAMED: &[Case] = &[
    // `Request.header`, also as a plain function, and on a mounted router's `At`.
    (Header, r#"let limit = req.header("x-max")"#),
    (Header, r#"let limit = request.header("x-max",) ?? """#),
    (Header, r#"let limit = req.header(r"x-max")"#),
    (
        Header,
        "let limit = req\n    .header(\n        \"x-max\",\n    )",
    ),
    (Header, r#"let limit = http.Request.header(req, "x-max")"#),
    (Header, r#"let limit = http.At.header(r, "x-max")"#),
    (
        Header,
        r#"let .Some(limit) = req.header("x-max") else { return .None }"#,
    ),
    (Header, r#"Client { limit: req.header("x-max") ?? "" }"#),
    // The helpers over the request and its bytes.
    (
        Header,
        r#"let limit = http.request_header(req, rx, "x-max")"#,
    ),
    (
        Header,
        r#"let limit = http.request_header(req.wire(), req.rx.view_of(), "x-max")"#,
    ),
    (
        Header,
        r#"let limit = http.api_key_header(req, rx, "x-max")"#,
    ),
    (Header, r#"let limit = http.header(rx, req.head, "x-max")?"#),
    (
        Header,
        r#"let limit = http.header_str(req.wire(), req.rx, "x-max")?"#,
    ),
    (
        Header,
        r#"let limit = http.header_str_opt(req, rx, "x-max")"#,
    ),
    (Cookie, r#"let limit = http.cookie_str(req, rx, "x-max")?"#),
    (
        Cookie,
        r#"let limit = http.cookie_str_opt(req.wire(), req.rx, "x-max")"#,
    ),
    (
        Cookie,
        "let limit = http.cookie_str_opt(\n    req.wire(),\n    req.rx,\n    \"x-max\",\n)",
    ),
    (
        Cookie,
        r#"let limit = http.Cookie.get(req.header("Cookie") ?? "", "x-max")"#,
    ),
    // A row of the route table that matched.
    (Query, r#"let limit = http.query_str(hit, "x-max")?"#),
    (Query, r#"let limit = http.query_str_opt(hit, "x-max")?"#),
    (Query, r#"let limit = http.query_u64(hit, "x-max")?"#),
    (InPath, r#"let limit = http.path_str(hit, "x-max")?"#),
    (InPath, r#"let limit = http.path_u64(hit, "x-max")?"#),
    // `@derive(http.Api)` binds the parameters of an operation.
    (Header, r#"@http.headers(limit: "x-max")"#),
    (
        Header,
        "@http.get(path: \"/{id}\")\n@http.headers(\n    a: \"x-a\",\n    limit: \"x-max\",\n)\nfn get(id: u64, a: str, limit: str) -> Todo",
    ),
    (Cookie, r#"@http.cookies(limit: "x-max", pref)"#),
    (
        Query,
        "@http.query_params(limit: \"x-max\", q)\nfn list(limit: Vec<str>, q: str) -> str",
    ),
    // `@derive(http.Route)` and `@derive(http.Query)` name one parameter or field.
    (
        Header,
        r#"@http.Route(header: "x-max") limit: Option<str>,"#,
    ),
    (Cookie, r#"@http.Route(cookie: "x-max") limit: str,"#),
    (
        Query,
        r#"fn list(@http.Route(method: "GET", path: "/l", query: "x-max") limit: u64) -> str"#,
    ),
    (Query, r#"@http.Query(name: "x-max") limit: u64 = 20,"#),
    (
        Query,
        "@http.Query(name: \"x-max\", last_wins)\npub limit: u64,",
    ),
];

#[test]
fn the_key_that_is_read_anchors() {
    check(RENAMED, "x-max", true);
}

#[test]
fn neither_the_variable_nor_another_name_does() {
    check(RENAMED, "limit", false);
    check(RENAMED, "x-other", false);
    check(RENAMED, "x-ma", false);
}

#[test]
fn a_key_anchors_in_its_own_location_only() {
    let locations = [Header, Cookie, Query, InPath];
    for (location, text) in RENAMED {
        for other in locations.iter().filter(|other| *other != location) {
            assert!(!anchors(*other, text, "x-max"), "{other:?}: {text}");
        }
    }
}

/// These name `X-Max` without reading that parameter from the request.
const NOT_READ: &[&str] = &[
    // Setters.
    r#"http.Response.text(200, "ok").with_header("X-Max", "1")"#,
    r#"res.with_added_header("X-Max", "1")"#,
    r#"req.with_header("X-Max", "1")?"#,
    r#"req.headers.set("X-Max", "1")?"#,
    r#"headers.set("X-Max", "1")?"#,
    r#"headers.append("X-Max", "1")?"#,
    // The test kit's request builder has a setter that is called `header`.
    r#"let req = req.header("X-Max", "1")"#,
    r#"http.TestReq.get("/").header("X-Max", "1")"#,
    "let req = req.header(\"X-Max\",",
    // Another service's response, or what an outgoing request holds.
    r#"let max = res.header("X-Max")"#,
    r#"let max = response.header("X-Max")"#,
    r#"let max = http.Client.execute(req)?.header("X-Max")"#,
    r#"let max = http.reply_header(reply, "X-Max")?"#,
    r#"let max = req.headers.get("X-Max")"#,
    r#"let max = headers.get("X-Max")"#,
    // Comments and strings.
    r#"// req.header("X-Max")"#,
    r#"let n = 1 // @http.headers(max: "X-Max")"#,
    r#"log.info("X-Max")"#,
    r#"log.info("req.header(X-Max)")"#,
    r#"let s = "req.header(\"X-Max\")""#,
    r##"let s = #"req.header("X-Max")"#"##,
    r##"let s = r#"req.header("X-Max")"#"##,
    "let s = \"\"\"\n    req.header(\"X-Max\")\n    @http.headers(max: \"X-Max\")\n    \"\"\"",
    // Not the whole key, or not the key.
    r#"req.header("X-Max-Age")"#,
    r#"req.header("X-Max".to_lower())"#,
    r#"req.header(name, "X-Max")"#,
    r#"req.header(b"X-Max")"#,
    r#"http.cookie_str_opt(req, "X-Max", name)"#,
    r#"http.cookie_str("X-Max", rx, name)"#,
    r#"http.header_str("X-Max")"#,
    r#"http.header_str(req, rx, name, "X-Max")"#,
    r#"http.header_str(req, rx, "X-Max" + suffix)"#,
    r#"http.header_str(req, rx, "X-Max".to_lower())"#,
    r#"http.request_header(req, rx, "X-Max", v)"#,
    r#"http.query_str(find("X-Max"), name)"#,
    r#"http.path_str(hit, pick("X-Max"))"#,
    r#"http.Cookie.get("X-Max", name)"#,
    r#"http.Cookie.format("X-Max", value, options)"#,
    // Functions and fields of other packages.
    r#"my.cookie_str(req, rx, "X-Max")"#,
    r#"self.http.header(rx, head, "X-Max")"#,
    r#"http.query_struct(hit, "X-Max")"#,
    // Attributes that bind something else, or are cut off.
    r#"@http.get(path: "X-Max")"#,
    r#"@http.Route(path: "X-Max") max: str"#,
    r#"@http.ParamValue(name: "X-Max")"#,
    r#"@other.headers(max: "X-Max")"#,
    r#"@http.headers(max: "X-Max" + suffix)"#,
    r#"@http.headers("X-Max")"#,
    r#"http.headers(max: "X-Max")"#,
    // Positions name nothing.
    r#"let id = req.param(0) ?? "X-Max""#,
    r#"let id = req.param("X-Max")"#,
];

#[test]
fn a_name_that_is_not_read_does_not_anchor() {
    let cases: Vec<Case> = NOT_READ
        .iter()
        .flat_map(|text| [Header, Cookie, Query, InPath].map(|location| (location, *text)))
        .collect();
    check(&cases, "X-Max", false);
}

#[test]
fn a_binding_without_a_wire_name_uses_the_name_of_the_parameter() {
    for text in [
        "@http.cookies(sid: \"\", pref)",
        "@http.cookies(pref, sid)",
        "@http.cookies(sid)\nfn get(sid: str, pref: str) -> str",
    ] {
        assert!(anchors(Cookie, text, "sid"), "{text}");
    }
}

#[test]
fn only_header_names_ignore_case() {
    assert!(anchors(
        Header,
        r#"req.header("last-event-id")"#,
        "Last-Event-ID"
    ));
    assert!(anchors(
        Header,
        r#"@http.headers(a: "x-tenant")"#,
        "X-Tenant"
    ));
    assert!(!anchors(
        Cookie,
        r#"http.cookie_str(req, rx, "SID")"#,
        "sid"
    ));
    assert!(!anchors(Query, r#"http.query_str(hit, "Max")"#, "max"));
}

#[test]
fn other_names_keep_the_older_rule() {
    // A position names nothing, so the variable is still the evidence there is.
    assert!(anchors(InPath, "let id = req.param(0)", "id"));
    assert!(!anchors(InPath, "let id = req.param(0)", "job"));
    assert!(anchors(InPath, "fn get(id: u64) -> Todo", "id"));
    assert!(anchors(
        Query,
        "fn list(limit: Option<u64>) -> str",
        "limit"
    ));
    // Another statement, and the block of a `let` with an `else`.
    let text = "let limit = pick(hit)\nlet n = http.query_str(hit, \"max\")?";
    assert!(anchors(Query, text, "limit"));
    let text = "let .Some(limit) = pick(hit) else { return http.query_str(hit, \"n\")? }";
    assert!(anchors(Query, text, "limit"));
}

#[test]
fn an_api_key_may_be_bound_by_an_attribute() {
    let target = AnchorTarget::api_key("X-Passcode");
    let reads = |text| matches(&target, ElementKind::Security, text);
    assert!(reads(r#"req.header("X-Passcode")"#));
    assert!(reads(r#"@http.headers(key: "X-Passcode")"#));
    assert!(!reads(r#"@http.cookies(key: "X-Passcode")"#));
    assert!(!reads(r#"res.header("X-Passcode")"#));
}

#[test]
fn an_api_key_may_be_read_through_the_type_or_a_mounted_request() {
    let target = AnchorTarget::api_key("X-Key");
    let wrong = |cases: &[&'static str], expected: bool| {
        let read = |text: &&&str| matches(&target, ElementKind::Security, text) != expected;
        cases.iter().filter(read).copied().collect::<Vec<_>>()
    };
    let reads = [
        r#"req.header("X-Key")"#,
        r#"http.Request.header(req, "X-Key")"#,
        "http.Request.header(\n    req,\n    \"X-Key\",\n)",
        r#"http.Request.header(r.req, "X-Key")"#,
        r#"http.At.header(r, "X-Key")"#,
        r#"http.At.header(req, "X-Key")"#,
        r#"http.Request.header(self.req, "X-Key")"#,
        r#"http.request_header(req, rx, "X-Key")"#,
        r#"http.request_header(req, raw, "X-Key")"#,
        r#"http.request_header(req.wire(), req.rx.view_of(), "X-Key")"#,
        "http.request_header(\n    req.wire(),\n    req\n        .rx\n        .view_of(),\n    \"X-Key\",\n)",
        r#"request_header(req, rx, "X-Key")"#,
        r#"http.api_key_header(request, rx, "X-Key")"#,
        r#"http.api_key_header(r.req.wire(), r.req.rx, "X-Key")"#,
        r#"http.header_str(r.wire(), r.req.rx, "X-Key")?"#,
        r#"http.header_str_opt(wire, rx, "X-Key")"#,
        r#"http.header(rx, head, "X-Key")?"#,
        r#"http.header(rx, req.head, "X-Key")?"#,
        r#"http.header(req.rx, r.head(), "X-Key")?"#,
        // `At`, the parameter of a mounted handler, has the request as a field.
        r#"r.req.header("X-Key")"#,
        r#"if r.req.header("X-Key") ?? "" != key { fail .Denied }"#,
    ];
    assert_eq!(wrong(&reads, true), [""; 0]);
    let others = [
        r#"resp.req.header("X-Key")"#,
        r#"res.request.header("X-Key")"#,
        r#"client.req.header("X-Key")"#,
        r#"resp.r.req.header("X-Key")"#,
        r#"send(url).r.req.header("X-Key")"#,
        r#"R.req.header("X-Key")"#,
        r#"r.request.header("X-Key")"#,
        r#"r.Request.header("X-Key")"#,
        r#"http.Request.header(resp.req, "X-Key")"#,
        r#"http.Request.header(client.request, "X-Key")"#,
        r#"http.Request.header(resp.r.req, "X-Key")"#,
        r#"http.Request.header(client.last_req, "X-Key")"#,
        r#"http.Request.header(sent, "X-Key")"#,
        r#"http.Request.header(resp, "X-Key")"#,
        r#"http.Request.header(resp.requests[0], "X-Key")"#,
        r#"http.Request.header(req.sent, "X-Key")"#,
        r#"http.Request.header(send(req), "X-Key")"#,
        r#"http.Request.header(r, "X-Key")"#,
        r#"http.At.header(resp, "X-Key")"#,
        r#"http.At.header(resp.r, "X-Key")"#,
        r#"http.At.header(r.next, "X-Key")"#,
        r#"http.request_header(resp.req, rx, "X-Key")"#,
        r#"http.request_header(resp.req.wire(), resp.req.rx, "X-Key")"#,
        "http.request_header(\n    resp.req,\n    rx,\n    \"X-Key\",\n)",
        r#"http.request_header(upstream, rx, "X-Key")"#,
        r#"request_header(upstream, rx, "X-Key")"#,
        r#"http.api_key_header(resp.req, rx, "X-Key")"#,
        r#"http.api_key_header(req, resp.rx, "X-Key")"#,
        r#"http.header_str(resp.req, rx, "X-Key")"#,
        r#"http.header_str(sent.wire(), sent.rx, "X-Key")"#,
        r#"http.header_str(r.rx, rx, "X-Key")"#,
        r#"http.header_str_opt(resp.req, rx, "X-Key")"#,
        r#"http.header_str_opt(req, req.rx + resp.rx, "X-Key")"#,
        r#"http.header(resp.rx, resp.req.head, "X-Key")"#,
        r#"http.header(up.rx, up.head, "X-Key")"#,
        r#"http.header(rx, up.head, "X-Key")"#,
        r#"my.http.Request.header(req, "X-Key")"#,
        r#"client.Request.header(req, "X-Key")"#,
        r#"http.Request.header(req, "X-Key", value)"#,
        r#"r.req.header("X-Key", value)"#,
    ];
    assert_eq!(wrong(&others, false), [""; 0]);
}

/// Text that is cut or unbalanced must give an answer, in time.
#[test]
fn broken_text_is_answered() {
    let pieces = [
        "http.query_str(",
        "http.Cookie.get(a, ",
        "@http.headers(",
        "@http.headers(a: \"b\",",
        "@http.Query(",
        "req.header(\"é",
        "\"\"\"",
        "#\"é",
        "limit = ",
        "@",
        ")",
        "\n",
    ];
    for first in pieces {
        for second in pieces {
            anchors(Header, &format!("{first}{second}"), "limit");
            anchors(Query, &format!("{first} {second}{first}"), "limit");
        }
        let start = std::time::Instant::now();
        anchors(Query, &first.repeat(4000), "limit");
        assert!(start.elapsed().as_secs() < 5, "{first:?}");
    }
}

const GO: &str = r#"mux.HandleFunc("GET /events", events)

func events(w http.ResponseWriter, r *http.Request) {
	last := r.Header.Get("Last-Event-ID")
	w.WriteHeader(200)
}
"#;

const BLOOD: &str = r#"fn routes(mut b: http.RouterBuilder) fails { http.RouteConflict } {
    b.add(.Get, "/events", 1)?
}

fn events(mut req: http.Request) -> http.Response {
    let sub = Hub.subscribe(id, keel.stream.cursor(req.header("Last-Event-ID")))
    let last = req.header("Last-Event-ID")
    // let last = req.header("X-Comment")
    let help = """
        req.header("X-Block")
        """
    let page = http.query_str_opt(req.hit, "X-Query")
    http.Response.text(200, "ok").with_header("X-Set", "1")
}
"#;

fn nasca(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nasca"))
        .current_dir(root)
        .env("GIT_CEILING_DIRECTORIES", root)
        .args(args)
        .arg("--json")
        .output()
        .expect("nasca")
}

fn success(root: &Path, args: &[&str]) -> Value {
    let output = nasca(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).expect("json")
}

/// Drafts `GET /events` with the header `name`, cited at the `nth` line that
/// has `needle`, and assembles the contract. Returns what `submit` said.
fn contract(root: &Path, file: &str, source: &str, name: &str, needle: &str, nth: usize) -> String {
    draft(root, file, source, Drafted::Header, name, needle, nth)
}

/// What [`draft`] cites at a line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Drafted {
    Header,
    ApiKey,
    Status(u16),
}

fn draft(
    root: &Path,
    file: &str,
    source: &str,
    drafted: Drafted,
    name: &str,
    needle: &str,
    nth: usize,
) -> String {
    let find = |needle: &str, nth: usize| {
        let (at, line) = source
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains(needle))
            .nth(nth)
            .expect("line");
        (at + 1, line)
    };
    let cite = |needle: &str, nth: usize| {
        let (line, snippet) = find(needle, nth);
        json!({"file": file, "start_line": line, "end_line": line, "snippet": snippet})
    };
    fs::write(root.join(file), source).expect("source");
    success(root, &["init"]);
    let (line, snippet) = find("/events", 0);
    let line = line.to_string();
    #[rustfmt::skip]
    success(root, &[
        "register-route", "--method", "GET", "--path", "/events", "--file", file,
        "--start-line", &line, "--end-line", &line, "--snippet", snippet,
    ]);
    let claim = success(root, &["next", "--kind", "route"]);
    let mut fragment = json!({
        "kind": "route",
        "task_id": "route:GET /events",
        "method": "GET",
        "path": "/events",
        "transport": "http",
        "operation_citation": cite("/events", 0),
        "handler_citation": cite(if file == "a.go" { "func events" } else { "fn events" }, 0),
        "parameters": [{
            "name": name, "in": "header", "required": false, "schema_type": "string",
            "citation": cite(needle, nth)
        }],
        "responses": {"200": {
            "content_type": "text/plain",
            "headers": {},
            "citation": cite("200", 0)
        }}
    });
    if drafted == Drafted::ApiKey {
        fragment["parameters"] = json!([]);
        fragment["security"] = json!({
            "scheme": "api_key", "name": "key", "header_name": name,
            "citation": cite(needle, nth)
        });
    }
    if let Drafted::Status(status) = drafted {
        let response = fragment["responses"]["200"].take();
        fragment["parameters"] = json!([]);
        fragment["responses"] = json!({ status.to_string(): response });
        fragment["responses"][status.to_string()]["citation"] = cite(needle, nth);
    }
    fs::write(root.join("fragment.json"), fragment.to_string()).expect("fragment");
    let claim = claim["claim_id"].as_str().expect("claim");
    let submitted = nasca(root, &["submit", "fragment.json", "--claim-id", claim]);
    success(root, &["assemble", "--title", "t"]);
    String::from_utf8(submitted.stdout).expect("utf-8")
}

fn port_gate(from: &Path, to: &Path) -> Output {
    let path = |root: &Path, file: &str| root.join(file).display().to_string();
    #[rustfmt::skip]
    let output = nasca(to, &[
        "changes", "--profile", "port",
        "--spec-a", &path(from, "openapi.yaml"),
        "--spec-b", &path(to, "openapi.yaml"),
        "--evidence-b", &path(to, "evidence.json"),
    ]);
    output
}

#[test]
fn a_correct_port_from_go_passes_the_gate() {
    let go = tempfile::tempdir().expect("tempdir");
    let read = "r.Header.Get";
    let submitted = contract(go.path(), "a.go", GO, "Last-Event-ID", read, 0);
    assert!(!submitted.contains("anchorMismatch"), "{submitted}");
    for nth in [0, 1] {
        let blood = tempfile::tempdir().expect("tempdir");
        let read = "req.header(\"Last-Event-ID\")";
        let submitted = contract(blood.path(), "a.blood", BLOOD, "Last-Event-ID", read, nth);
        assert!(!submitted.contains("anchorMismatch"), "{submitted}");
        let output = port_gate(go.path(), blood.path());
        assert!(output.status.success(), "{output:?}");
        // The stored citation is checked by the same rule.
        let verified = success(blood.path(), &["verify"]).to_string();
        assert!(!verified.contains("anchorMismatch"), "{verified}");
    }
}

#[test]
fn a_header_that_the_port_does_not_read_is_dropped() {
    for (name, needle) in [
        ("X-Other", "let last = req.header(\"Last-Event-ID\")"),
        ("last", "let last = req.header(\"Last-Event-ID\")"),
        ("X-Comment", "X-Comment"),
        ("X-Block", "X-Block"),
        ("X-Query", "X-Query"),
        ("X-Set", "X-Set"),
    ] {
        let blood = tempfile::tempdir().expect("tempdir");
        let submitted = contract(blood.path(), "a.blood", BLOOD, name, needle, 0);
        assert!(submitted.contains("anchorMismatch"), "{name}: {submitted}");
        let spec = fs::read_to_string(blood.path().join("openapi.yaml")).expect("spec");
        assert!(!spec.contains(name), "{spec}");
    }
    let go = tempfile::tempdir().expect("tempdir");
    contract(go.path(), "a.go", GO, "Last-Event-ID", "r.Header.Get", 0);
    let blood = tempfile::tempdir().expect("tempdir");
    contract(blood.path(), "a.blood", BLOOD, "X-Set", "X-Set", 0);
    let output = port_gate(go.path(), blood.path());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains("parameter_removed"), "{report}");
}

/// Two arguments follow a raw string that ends in a backslash, and a raw string
/// spans lines.
const BLOOD_RAW: &str = r##"fn routes(mut b: http.RouterBuilder) fails { http.RouteConflict } {
    b.add(.Get, "/events", 1)?
}

fn events(mut req: http.Request) -> http.Response {
    let last = pick(r"C:\", req.header("Last-Event-ID"))
    let next = pick("${show(r"\")}", req.header("X-Next"))
    let brace = pick(r"${", req.header("X-Brace"), "}")
    let bytes = pack(b"${", req.header("X-Bytes"), "}")
    let quoted = pick(r"\", r#"req.header("X-Quoted")"#)
    let help = pick(r"C:\", "@http.headers(tenant)")
    let more = r"
        @http.headers(region)
        C:\"
    let after = req.header("X-After")
    http.Response.text(200, "ok")
}
"##;

#[test]
fn a_header_read_after_a_raw_string_is_kept() {
    for name in ["Last-Event-ID", "X-Next", "X-Brace", "X-Bytes", "X-After"] {
        let blood = tempfile::tempdir().expect("tempdir");
        let submitted = contract(blood.path(), "a.blood", BLOOD_RAW, name, name, 0);
        assert!(!submitted.contains("anchorMismatch"), "{name}: {submitted}");
        let spec = fs::read_to_string(blood.path().join("openapi.yaml")).expect("spec");
        assert!(spec.contains(name), "{spec}");
        let verified = success(blood.path(), &["verify"]).to_string();
        assert!(!verified.contains("anchorMismatch"), "{verified}");
    }
}

#[test]
fn an_api_key_read_after_a_raw_string_is_evidence() {
    let target = AnchorTarget::api_key("X-Key");
    let reads = |text| matches(&target, ElementKind::Security, text);
    assert!(reads(r#"check(r"C:\", req.header("X-Key"))"#));
    assert!(reads(r#"check("${show(r"\")}", req.header("X-Key"))"#));
    assert!(!reads(r##"check(r"C:\", r#"req.header("X-Key")"#)"##));
}

#[test]
fn text_in_or_after_a_raw_string_is_not_a_header() {
    for name in ["X-Quoted", "tenant", "region"] {
        let blood = tempfile::tempdir().expect("tempdir");
        let submitted = contract(blood.path(), "a.blood", BLOOD_RAW, name, name, 0);
        assert!(submitted.contains("anchorMismatch"), "{name}: {submitted}");
        let spec = fs::read_to_string(blood.path().join("openapi.yaml")).expect("spec");
        assert!(!spec.contains(name), "{spec}");
    }
}

/// A handler with `line` in it.
fn handler(line: &str) -> String {
    format!(
        "fn routes(mut b: http.RouterBuilder) fails {{ http.RouteConflict }} {{\n    \
         b.add(.Get, \"/events\", 1)?\n}}\n\n\
         fn events(mut req: http.Request) -> http.Response {{\n    \
         {line}\n    http.Response.text(200, \"ok\")\n}}\n"
    )
}

#[test]
fn an_api_key_of_another_request_is_dropped() {
    for (line, kept) in [
        (
            r#"let k = http.header_str(req.wire(), req.rx, "X-Key")?"#,
            true,
        ),
        (r#"let k = http.header_str(resp.req, rx, "X-Key")?"#, false),
        (
            r#"let k = http.header(resp.rx, resp.req.head, "X-Key")?"#,
            false,
        ),
        (
            r#"let k = http.Request.header(client.last_req, "X-Key")"#,
            false,
        ),
        (r#"let k = http.At.header(resp, "X-Key")"#, false),
    ] {
        let blood = tempfile::tempdir().expect("tempdir");
        let source = handler(line);
        let submitted = draft(
            blood.path(),
            "a.blood",
            &source,
            Drafted::ApiKey,
            "X-Key",
            line,
            0,
        );
        assert_eq!(
            submitted.contains("anchorMismatch"),
            !kept,
            "{line}: {submitted}"
        );
    }
}

/// The last lines of these strings end in `-r` or hold code, which is text.
#[test]
fn a_string_over_lines_does_not_hide_or_show_code() {
    let read = r#"let k = req.header("X-Key")"#;
    let usage = "let u = \"usage: serve\n  -r\"";
    let log = r#"log("@http.headers(tenant)")"#;
    let nested = "let u = \"x${f(r#\"a\nreq.header(\"X-Key\")\"#)}y\"";
    for (line, needle, drafted, name, kept) in [
        (
            format!("{usage}\n    {read}"),
            read,
            Drafted::Header,
            "X-Key",
            true,
        ),
        (
            format!("{usage}\n    {read}"),
            read,
            Drafted::ApiKey,
            "X-Key",
            true,
        ),
        (
            format!("{usage}\n    {log}"),
            log,
            Drafted::Header,
            "tenant",
            false,
        ),
        (
            nested.to_owned(),
            "req.header(",
            Drafted::ApiKey,
            "X-Key",
            false,
        ),
    ] {
        let blood = tempfile::tempdir().expect("tempdir");
        let source = handler(&line);
        let submitted = draft(blood.path(), "a.blood", &source, drafted, name, needle, 0);
        assert_eq!(
            submitted.contains("anchorMismatch"),
            !kept,
            "{line}: {submitted}"
        );
    }
}

#[test]
fn a_response_that_fixes_its_status_is_evidence_of_it() {
    let status = |text: &str, code: u16| {
        matches(
            &AnchorTarget::StatusCode(code),
            ElementKind::StatusCode,
            text,
        )
    };
    let mut failed = Vec::new();
    for (code, text) in [
        (
            200,
            r#"http.ResponseHead.ok().with_header("Content-Type", "text/event-stream")?"#,
        ),
        (200, "let head = http.ResponseHead.ok()"),
        (200, "http.ResponseHead\n    .ok()"),
        (200, "(http.ResponseHead.sse(), flight)"),
        (200, r#"http.Response.ok("pong")"#),
        (200, "http.With.ok(data).with_header(\"ETag\", tag)"),
        (200, "http.With.ok<Vec<http.With<str>>>(data)"),
        (201, "http.With.created(todo)"),
        (204, "http.Response.no_content()"),
        (405, "http.Response.wrong_method(req.allow)"),
        (405, r#"http.Response.wrong_method_json("GET")"#),
    ] {
        for other in [200, 201, 204, 404, 405] {
            if status(text, other) != (other == code) {
                failed.push((other, text));
            }
        }
    }
    for text in [
        "(try f()).ok()",
        ".Ok(http.x)",
        "Result.Ok(x)",
        "head.ok()",
        "ResponseHead.ok()",
        "my.http.ResponseHead.ok()",
        "myhttp.ResponseHead.ok()",
        "http.ClientResponse.ok()",
        "http.get(url).ok()",
        "http.Response.is_ok()",
        "http.Response.okay()",
        "http.Response.ok",
        "http.Response.ok < (2)",
        "http.ResponseHead.new(status).ok()",
        "http.Response.text(404, body).ok()",
        "http.ResponseHead { status: code, ..http.ResponseHead.ok() }",
        "http.With.ok(body).with_status(code)",
        "http.With.with_status(http.With.ok(x), 404)",
        "http.With\n    .with_status(\n        http.With.ok(x),\n        code,\n    )",
        r#"log("http.ResponseHead.ok()")"#,
        r##"log(r#"http.Response.ok("x")"#)"##,
        r#"log("${http.Response.ok("x")}")"#,
    ] {
        if status(text, 200) {
            failed.push((200, text));
        }
    }
    assert_eq!(failed, []);
    for file in ["a.go", "a.rs", "a.swift", "a.py", "a.kt"] {
        assert!(!AnchorRules::empty().matches_in(
            ElementKind::StatusCode,
            &AnchorTarget::StatusCode(200),
            "http.ResponseHead.ok()",
            anchor_language(Path::new(file)),
        ));
    }
}

#[test]
fn a_status_is_kept_only_where_a_response_fixes_it() {
    let event =
        r#"let h = http.ResponseHead.ok().with_header("Content-Type", "text/event-stream")?"#;
    for (line, code, kept) in [
        (event, 200, true),
        (event, 201, false),
        ("return http.Response.no_content()", 204, true),
        ("let w = http.With.created(x)", 201, true),
        (
            "let w = http.With.with_status(http.With.created(x), 202)",
            201,
            false,
        ),
        (
            "let w = http.With.with_status(http.With.ok(x), 404)",
            200,
            false,
        ),
        ("let h = (try head()).ok()", 200, false),
        ("let h = head() // http.ResponseHead.ok()", 200, false),
        (r#"log("http.ResponseHead.ok()")"#, 200, false),
        ("let u = \"a\n  http.ResponseHead.ok()\"", 200, false),
    ] {
        let blood = tempfile::tempdir().expect("tempdir");
        let source = handler(line);
        let needle = line.split('\n').next_back().expect("line");
        let submitted = draft(
            blood.path(),
            "a.blood",
            &source,
            Drafted::Status(code),
            "",
            needle,
            0,
        );
        assert_eq!(
            submitted.contains("anchorMismatch"),
            !kept,
            "{line}: {submitted}"
        );
    }
}
